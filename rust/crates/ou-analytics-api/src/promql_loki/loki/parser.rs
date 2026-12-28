//! Full recursive-descent LogQL parser (`LogQLParser.ts`):
//! - Log queries with `or`-joined line filters (`|= "a" or "b"`), `| json`, `| logfmt`,
//!   `| drop`, `| keep`, `| decolorize`, `| line_format`, and typed boolean label filters
//!   (`and`/`or`/parens, durations, byte sizes, numeric comparisons).
//! - Metric queries with PromQL outer expressions (binary arithmetic/comparison/set ops,
//!   vector matching `on`/`ignoring`/`group_left`/`group_right`, nested aggregations,
//!   `vector(...)`, `sort*`, `label_replace`, `offset [-]dur`) over all 14 LogQL range
//!   aggregations (`count_over_time`, `rate`, `bytes_over_time`, `bytes_rate`,
//!   `absent_over_time`, `sum_over_time`, `avg_over_time`, `min_over_time`,
//!   `max_over_time`, `first_over_time`, `last_over_time`, `stddev_over_time`,
//!   `stdvar_over_time`, `quantile_over_time`) and `| unwrap [duration|bytes](label)` +
//!   post-unwrap label filters.

use super::super::quoted::{loki_refusal, QueryLanguage};
use super::super::*;
use super::labels::to_logql_label_name;
use super::pipeline::{
    parse_logql_bytes, parse_logql_duration_secs, LineFilterOp, LineTemplate, LogLineFilter,
    LogPipelineStage, LogQLCompareOp, LogQLLabelFilterExpr, LogQLUnwrap, LogQLUnwrapConversion,
    LogQLValueKind, RichLineFilter, RichLogStage,
};

pub(super) const LOGQL_RANGE_SERIES_PREFIX: &str = "__logql_range_";

/// Loki's refusal of a selector that no value of a label narrows down.
const NO_VALUE_ASKED_FOR: &str =
    "queries require at least one regexp or equality matcher that does not have an \
     empty-compatible value. For instance, app=~\".*\" does not meet this requirement, but \
     app=~\".+\" will";

/// Public parsed LogQL log pipeline (retained for backwards-compatible public API).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogPipeline {
    /// Stream label matchers (`{service="api", level="error"}`).
    pub matchers: Vec<LabelMatcher>,
    /// Line filters (`|= "timeout" != "retry"`).
    pub line_filters: Vec<LogLineFilter>,
    /// Post-filter pipeline stages (`| json`, `| logfmt`, `| label="v"`, `| line_format`, `| unwrap`).
    pub stages: Vec<LogPipelineStage>,
}

/// LogQL metric range function (`LogQLRangeOperation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogMetricFn {
    /// `rate(...)`
    Rate,
    /// `count_over_time(...)`
    CountOverTime,
    /// `bytes_over_time(...)`
    BytesOverTime,
    /// `bytes_rate(...)`
    BytesRate,
    /// `absent_over_time(...)`
    AbsentOverTime,
    /// `sum_over_time(...)`
    SumOverTime,
    /// `avg_over_time(...)`
    AvgOverTime,
    /// `min_over_time(...)`
    MinOverTime,
    /// `max_over_time(...)`
    MaxOverTime,
    /// `first_over_time(...)`
    FirstOverTime,
    /// `last_over_time(...)`
    LastOverTime,
    /// `stddev_over_time(...)`
    StddevOverTime,
    /// `stdvar_over_time(...)`
    StdvarOverTime,
    /// `quantile_over_time(...)`
    QuantileOverTime,
}

impl LogMetricFn {
    pub(super) const fn is_line_range_op(self) -> bool {
        matches!(
            self,
            Self::CountOverTime
                | Self::Rate
                | Self::BytesOverTime
                | Self::BytesRate
                | Self::AbsentOverTime
        )
    }

    fn from_ident(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "rate" => Some(Self::Rate),
            "count_over_time" => Some(Self::CountOverTime),
            "bytes_over_time" => Some(Self::BytesOverTime),
            "bytes_rate" => Some(Self::BytesRate),
            "absent_over_time" => Some(Self::AbsentOverTime),
            "sum_over_time" => Some(Self::SumOverTime),
            "avg_over_time" => Some(Self::AvgOverTime),
            "min_over_time" => Some(Self::MinOverTime),
            "max_over_time" => Some(Self::MaxOverTime),
            "first_over_time" => Some(Self::FirstOverTime),
            "last_over_time" => Some(Self::LastOverTime),
            "stddev_over_time" => Some(Self::StddevOverTime),
            "stdvar_over_time" => Some(Self::StdvarOverTime),
            "quantile_over_time" => Some(Self::QuantileOverTime),
            _ => None,
        }
    }
}

/// Parsed public LogQL query (`Logs`, simple `Metric`, or compound `MetricExpr`).
#[derive(Debug, Clone, PartialEq)]
pub enum LogQLExpr {
    /// Log lines query (`{service="api"} |= "error"`).
    Logs(LogPipeline),
    /// Simple metric query (`rate({service="api"}[5m])` or `sum by (level) (count_over_time(...))`).
    Metric {
        /// Optional outer aggregation (`sum`/`avg`/`min`/`max`/`count`/`topk`/`bottomk`).
        outer_agg: Option<(PromAggOp, Option<Grouping>, Option<usize>)>,
        /// Range function (`rate`, `count_over_time`, `bytes_rate`, `sum_over_time`, ...).
        func: LogMetricFn,
        /// Underlying log stream pipeline.
        pipeline: LogPipeline,
        /// Range duration in milliseconds.
        range_ms: i64,
    },
    /// Compound metric expression (binary arithmetic/comparisons, nested aggregations,
    /// `vector(...)`, `offset`, etc.).
    MetricExpr,
}

/// Full internal LogQL log selector with ordered rich stages.
#[derive(Debug, Clone, Default)]
pub(super) struct RichLogSelector {
    pub(super) stream: SelectorTest,
    pub(super) stages: Vec<RichLogStage>,
}

impl RichLogSelector {
    /// Line filters before any stage that rewrites the log line (`sourceLineFilters`).
    pub(super) fn source_line_filters(&self) -> Vec<&RichLineFilter> {
        let mut out = Vec::new();
        for stage in &self.stages {
            if stage.rewrites_line() {
                break;
            }
            if let RichLogStage::LineFilter(lf) = stage {
                out.push(lf);
            }
        }
        out
    }

    /// Whether the pipeline can filter out rows beyond ClickHouse matchers + source line filters.
    pub(super) fn filters_past_source(&self) -> bool {
        let mut rewritten = false;
        for stage in &self.stages {
            if stage.rewrites_line() {
                rewritten = true;
            }
            if matches!(stage, RichLogStage::LabelFilter(_)) {
                return true;
            }
            if rewritten && matches!(stage, RichLogStage::LineFilter(_)) {
                return true;
            }
        }
        false
    }

    pub(super) fn to_public_pipeline(&self) -> LogPipeline {
        let written = |matcher: &CompiledMatcher| LabelMatcher {
            name: matcher.label.clone(),
            op: matcher.op,
            value: matcher.value.clone(),
        };
        let mut line_filters = Vec::new();
        let mut stages = Vec::new();
        for st in &self.stages {
            match st {
                RichLogStage::LineFilter(lf) => {
                    for val in &lf.values {
                        line_filters.push(LogLineFilter {
                            op: lf.op,
                            pattern: val.clone(),
                        });
                    }
                }
                RichLogStage::Json => stages.push(LogPipelineStage::Json),
                RichLogStage::Logfmt => stages.push(LogPipelineStage::Logfmt),
                RichLogStage::LabelFilter(LogQLLabelFilterExpr::Match(m)) => {
                    stages.push(LogPipelineStage::LabelFilter(written(m)));
                }
                RichLogStage::LineFormat(template) => {
                    stages.push(LogPipelineStage::LineFormat(template.written.clone()));
                }
                _ => {}
            }
        }
        LogPipeline {
            matchers: self.stream.matchers.iter().map(written).collect(),
            line_filters,
            stages,
        }
    }
}

/// One range aggregation embedded inside a LogQL metric query (`LogQLRangeAggregation`).
#[derive(Debug, Clone)]
pub(super) struct LogQLRangeAgg {
    pub(super) series_name: String,
    pub(super) op: LogMetricFn,
    pub(super) selector: RichLogSelector,
    pub(super) unwrap: Option<LogQLUnwrap>,
    pub(super) range_ms: i64,
    pub(super) offset_ms: i64,
    pub(super) parameter: Option<f64>,
    pub(super) grouping: Option<Grouping>,
}

/// Full internal LogQL metric query: PromQL AST referencing synthetic `__logql_range_<i>`
/// series populated from `ranges`.
#[derive(Debug, Clone)]
pub(super) struct LogQLMetricAst {
    pub(super) expr: RichPromExpr,
    pub(super) ranges: Vec<LogQLRangeAgg>,
}

/// Full internal parsed LogQL AST.
#[derive(Debug, Clone)]
pub(super) enum LogQLAst {
    Logs(RichLogSelector),
    Metric(LogQLMetricAst),
}

/// Parses a LogQL query string into the full internal `LogQLAst`.
pub(super) fn parse_logql_ast(input: &str) -> Result<LogQLAst, String> {
    parse_logql_within(input, &mut QueryPatterns::default())
}

/// [`parse_logql_ast`], with regular expressions that count among `patterns`.
pub(super) fn parse_logql_within(
    input: &str,
    patterns: &mut QueryPatterns,
) -> Result<LogQLAst, String> {
    let mut parser = LogQLParser {
        p: PromParser::new(input, QueryLanguage::LogQl, patterns),
        ranges: Vec::new(),
    };
    parser.parse()
}

/// Parses a LogQL query string into a public `LogQLExpr`.
pub fn parse_logql(input: &str) -> Result<LogQLExpr, String> {
    match parse_logql_ast(input)? {
        LogQLAst::Logs(sel) => Ok(LogQLExpr::Logs(sel.to_public_pipeline())),
        LogQLAst::Metric(m) => {
            if m.ranges.len() == 1 {
                let r = &m.ranges[0];
                let mut pl = r.selector.to_public_pipeline();
                if let Some(ref u) = r.unwrap {
                    pl.stages.push(LogPipelineStage::Unwrap(u.label.clone()));
                }
                match &m.expr {
                    RichPromExpr::VectorSelector(_) if r.offset_ms == 0 => {
                        return Ok(LogQLExpr::Metric {
                            outer_agg: None,
                            func: r.op,
                            pipeline: pl,
                            range_ms: r.range_ms,
                        });
                    }
                    RichPromExpr::Aggregation {
                        op,
                        grouping,
                        param,
                        expr,
                    } if r.offset_ms == 0
                        && matches!(expr.as_ref(), RichPromExpr::VectorSelector(_)) =>
                    {
                        let param_k = match param.as_deref() {
                            Some(RichPromExpr::Number(n)) => Some((n.max(1.0) as usize).min(1000)),
                            _ => None,
                        };
                        return Ok(LogQLExpr::Metric {
                            outer_agg: Some((*op, grouping.clone(), param_k)),
                            func: r.op,
                            pipeline: pl,
                            range_ms: r.range_ms,
                        });
                    }
                    _ => {}
                }
            }
            Ok(LogQLExpr::MetricExpr)
        }
    }
}

struct LogQLParser<'a> {
    p: PromParser<'a>,
    ranges: Vec<LogQLRangeAgg>,
}

impl LogQLParser<'_> {
    fn parse(&mut self) -> Result<LogQLAst, String> {
        self.p.skip_ws();
        if self.p.is_eof() {
            return Err("empty LogQL query".to_string());
        }
        if self.p.peek_char() == Some('{') {
            let selector = self.parse_log_selector()?;
            self.p.skip_ws();
            if self.p.peek_char() == Some('[') {
                return Err(
                    "a range like [5m] belongs inside a range aggregation such as count_over_time({...}[5m])"
                        .to_string(),
                );
            }
            if !self.p.is_eof() {
                return Err(format!(
                    "unexpected trailing LogQL input: {:?}",
                    self.p.rest()
                ));
            }
            return Ok(LogQLAst::Logs(selector));
        }

        let expr = self.parse_metric_expr(1)?;
        self.p.skip_ws();
        if !self.p.is_eof() {
            return Err(format!(
                "unexpected trailing LogQL input: {:?}",
                self.p.rest()
            ));
        }
        Ok(LogQLAst::Metric(LogQLMetricAst {
            expr,
            ranges: std::mem::take(&mut self.ranges),
        }))
    }

    fn parse_log_selector(&mut self) -> Result<RichLogSelector, String> {
        self.p.skip_ws();
        let start = self.p.pos;
        let written = self.p.parse_label_matchers()?;
        let matchers = written.iter().map(|matcher| {
            CompiledMatcher::of(matcher, to_logql_label_name(&matcher.name), self.p.patterns)
        });
        let stream = matchers
            .collect::<Result<_, _>>()
            .map(|matchers| SelectorTest { matchers })
            .and_then(|stream| match stream.asks_for_a_value() {
                true => Ok(stream),
                false => Err(NO_VALUE_ASKED_FOR.to_string()),
            })
            .map_err(|refusal| loki_refusal(self.p.src, start, &refusal))?;
        Ok(RichLogSelector {
            stream,
            stages: self.parse_stages()?,
        })
    }

    fn parse_stages(&mut self) -> Result<Vec<RichLogStage>, String> {
        let mut stages = Vec::new();
        loop {
            self.p.skip_ws();
            let rest = self.p.rest();
            if let Some((op, len)) = if rest.starts_with("|=") {
                Some((LineFilterOp::Contains, 2))
            } else if rest.starts_with("!=") {
                Some((LineFilterOp::NotContains, 2))
            } else if rest.starts_with("|~") {
                Some((LineFilterOp::Regex, 2))
            } else if rest.starts_with("!~") {
                Some((LineFilterOp::NotRegex, 2))
            } else {
                None
            } {
                self.p.pos += len;
                stages.push(RichLogStage::LineFilter(self.parse_line_filter(op)?));
                continue;
            }

            if !rest.starts_with('|') {
                break;
            }
            // Stop before `| unwrap` so the enclosing range aggregation parses it.
            let saved = self.p.pos;
            self.p.pos += 1;
            if self.p.consume_keyword("unwrap") {
                self.p.pos = saved;
                break;
            }
            self.p.pos = saved + 1;
            stages.push(self.parse_pipe_stage()?);
        }
        Ok(stages)
    }

    fn parse_line_filter(&mut self, op: LineFilterOp) -> Result<RichLineFilter, String> {
        let mut filter = RichLineFilter::of(op);
        loop {
            self.p.skip_ws();
            let start = self.p.pos;
            if self.is_ip_next() {
                return Err(loki_refusal(
                    self.p.src,
                    start,
                    "ip() line filters are not supported yet: search for the text of the \
                     addresses, such as |= \"10.0.0.\" for 10.0.0.0/24.",
                ));
            }
            let value = self.p.parse_quoted_string()?;
            filter
                .add(value, self.p.patterns)
                .map_err(|refusal| loki_refusal(self.p.src, start, &refusal))?;
            // Loki 3 `or`-joined line filter values: `|= "error" or "fatal"`
            let saved = self.p.pos;
            if self.p.consume_keyword("or")
                && (matches!(self.p.peek_char(), Some('"' | '\'' | '`')) || self.is_ip_next())
            {
                continue;
            }
            self.p.pos = saved;
            break;
        }
        Ok(filter)
    }

    /// Whether Loki's `ip(...)`, which matches addresses, comes next.
    fn is_ip_next(&mut self) -> bool {
        let saved = self.p.pos;
        let is_ip = self.p.consume_keyword("ip") && self.p.peek_char() == Some('(');
        self.p.pos = saved;
        is_ip
    }

    /// Refuses the flags and the named fields that Loki reads after `| json` and `| logfmt`.
    fn refuse_flags_and_fields(&mut self, parser: &str) -> Result<(), String> {
        self.p.skip_ws();
        let start = self.p.pos;
        let more = if self.p.rest().starts_with("--") {
            "flags"
        } else if !self.p.consume_keyword("offset")
            && self
                .p
                .rest()
                .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        {
            "named fields"
        } else {
            self.p.pos = start;
            return Ok(());
        };
        let refusal = format!(
            "| {parser} with {more} is not supported yet: use | {parser}, which extracts every \
             field."
        );
        Err(loki_refusal(self.p.src, start, &refusal))
    }

    fn parse_label_names(&mut self, stage: &str) -> Result<Vec<String>, String> {
        let mut labels = Vec::new();
        loop {
            labels.push(self.p.parse_ident()?);
            if self.peek_label_filter_op().is_some() {
                let refusal = format!(
                    "| {stage} with a value is not supported yet: name the labels only, and \
                     write a line filter before | {stage}."
                );
                return Err(loki_refusal(self.p.src, self.p.pos, &refusal));
            }
            if !self.p.consume_str(",") {
                return Ok(labels);
            }
        }
    }

    fn parse_line_template(&mut self) -> Result<LineTemplate, String> {
        self.p.skip_ws();
        let start = self.p.pos;
        let written = self.p.parse_quoted_string()?;
        LineTemplate::of(written).map_err(|refusal| loki_refusal(self.p.src, start, &refusal))
    }

    fn parse_pipe_stage(&mut self) -> Result<RichLogStage, String> {
        self.p.skip_ws();
        if self.p.peek_char() == Some('(') {
            return Ok(RichLogStage::LabelFilter(self.parse_label_filter_or()?));
        }
        let saved = self.p.pos;
        let ident = self.p.parse_ident()?;
        match ident.as_str() {
            "json" => {
                self.refuse_flags_and_fields(&ident)?;
                Ok(RichLogStage::Json)
            }
            "logfmt" => {
                self.refuse_flags_and_fields(&ident)?;
                Ok(RichLogStage::Logfmt)
            }
            "decolorize" => Ok(RichLogStage::Decolorize),
            "line_format" => Ok(RichLogStage::LineFormat(self.parse_line_template()?)),
            "drop" => Ok(RichLogStage::Drop(self.parse_label_names(&ident)?)),
            "keep" => Ok(RichLogStage::Keep(self.parse_label_names(&ident)?)),
            "label_format" | "pattern" | "regexp" | "unpack" => {
                let refusal = format!(
                    "| {ident} is not supported yet: use | json or | logfmt to extract labels, \
                     and | line_format \"{{{{.label}}}}\" to rewrite a line."
                );
                Err(loki_refusal(self.p.src, saved, &refusal))
            }
            _ => {
                self.p.pos = saved;
                Ok(RichLogStage::LabelFilter(self.parse_label_filter_or()?))
            }
        }
    }

    fn parse_label_filter_or(&mut self) -> Result<LogQLLabelFilterExpr, String> {
        let first = self.parse_label_filter_and()?;
        let mut others = Vec::new();
        while self.p.consume_keyword("or") {
            others.push(self.parse_label_filter_and()?);
        }
        Ok(joined(first, others, LogQLLabelFilterExpr::Or))
    }

    fn parse_label_filter_and(&mut self) -> Result<LogQLLabelFilterExpr, String> {
        let first = self.parse_label_filter_primary()?;
        let mut others = Vec::new();
        loop {
            if self.p.consume_keyword("and") || self.p.consume_str(",") {
                others.push(self.parse_label_filter_primary()?);
                continue;
            }
            // Adjacent label filters `| a="1" b="2"` (implicit AND)
            let saved = self.p.pos;
            if self.p.peek_char() == Some('(') {
                others.push(self.parse_label_filter_primary()?);
                continue;
            }
            if let Ok(next_ident) = self.p.parse_ident() {
                let is_kw = next_ident.eq_ignore_ascii_case("or")
                    || next_ident.eq_ignore_ascii_case("and")
                    || next_ident.eq_ignore_ascii_case("offset")
                    || next_ident.eq_ignore_ascii_case("by")
                    || next_ident.eq_ignore_ascii_case("without");
                let has_op = self.peek_label_filter_op().is_some();
                self.p.pos = saved;
                if !is_kw && has_op {
                    others.push(self.parse_label_filter_primary()?);
                    continue;
                }
            } else {
                self.p.pos = saved;
            }
            break;
        }
        Ok(joined(first, others, LogQLLabelFilterExpr::And))
    }

    fn peek_label_filter_op(&mut self) -> Option<&'static str> {
        self.p.skip_ws();
        let rest = self.p.rest();
        ["=~", "!~", "!=", "==", ">=", "<=", "=", ">", "<"]
            .into_iter()
            .find(|&op| rest.starts_with(op))
    }

    fn parse_label_filter_primary(&mut self) -> Result<LogQLLabelFilterExpr, String> {
        if self.p.consume_str("(") {
            self.p.descend()?;
            let inner = self.parse_label_filter_or();
            self.p.depth -= 1;
            let inner = inner?;
            if !self.p.consume_str(")") {
                return Err("expected ')' in LogQL label filter".to_string());
            }
            return Ok(inner);
        }
        let label = self.p.parse_ident()?;
        let Some(op_str) = self.peek_label_filter_op() else {
            return Err(format!("expected label filter operator after {label:?}"));
        };
        self.p.pos += op_str.len();

        // String value -> Match (`=`, `==`, `!=`, `=~`, `!~`)
        if matches!(self.p.peek_char(), Some('"' | '\'' | '`')) {
            let start = self.p.pos;
            let value = self.p.parse_quoted_string()?;
            let op = match op_str {
                "=" | "==" => MatchOp::Eq,
                "!=" => MatchOp::Neq,
                "=~" => MatchOp::RegexEq,
                "!~" => MatchOp::RegexNeq,
                other => {
                    return Err(format!(
                        "{other:?} compares numbers, durations, or byte sizes — not strings"
                    ));
                }
            };
            let written = LabelMatcher {
                name: label.clone(),
                op,
                value,
            };
            return CompiledMatcher::of(&written, label, self.p.patterns)
                .map(LogQLLabelFilterExpr::Match)
                .map_err(|refusal| loki_refusal(self.p.src, start, &refusal));
        }

        if self.is_ip_next() {
            let refusal = format!(
                "ip() label filters are not supported yet: compare the label with the text of \
                 the addresses, such as {label}=~\"10[.]0[.]0[.].+\" for 10.0.0.0/24."
            );
            return Err(loki_refusal(self.p.src, self.p.pos, &refusal));
        }

        // Typed numeric / duration / byte-size value (possibly negative)
        if matches!(op_str, "=~" | "!~") {
            return Err(format!("{op_str:?} requires a quoted regular expression"));
        }
        self.p.skip_ws();
        let sign = if self.p.consume_str("-") {
            -1.0
        } else {
            let _ = self.p.consume_str("+");
            1.0
        };
        self.p.skip_ws();
        let tok_start = self.p.pos;
        while let Some(ch) = self.p.rest().chars().next() {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | 'µ' | 'μ') {
                self.p.pos += ch.len_utf8();
            } else {
                break;
            }
        }
        let raw_tok = &self.p.src[tok_start..self.p.pos];
        if raw_tok.is_empty() {
            return Err(format!(
                "expected quoted string, number, duration, or byte size after {op_str:?}"
            ));
        }
        let (val, kind) = if let Ok(num) = raw_tok.parse::<f64>() {
            (num, LogQLValueKind::Number)
        } else if let Some(secs) = parse_logql_duration_secs(raw_tok) {
            (secs, LogQLValueKind::Duration)
        } else if let Some(bytes) = parse_logql_bytes(raw_tok) {
            (bytes, LogQLValueKind::Bytes)
        } else {
            return Err(format!(
                "{raw_tok:?} is not a valid number, duration (e.g. 500ms, 1s), or byte size (e.g. 1KiB, 10MB)"
            ));
        };
        let op = match op_str {
            "=" | "==" => LogQLCompareOp::Eq,
            "!=" => LogQLCompareOp::Neq,
            ">" => LogQLCompareOp::Gt,
            ">=" => LogQLCompareOp::Gte,
            "<" => LogQLCompareOp::Lt,
            "<=" => LogQLCompareOp::Lte,
            _ => return Err(format!("unsupported comparison operator {op_str:?}")),
        };
        Ok(LogQLLabelFilterExpr::Compare {
            label,
            op,
            value: sign * val,
            kind,
        })
    }

    fn parse_optional_unwrap(&mut self) -> Result<Option<LogQLUnwrap>, String> {
        let saved = self.p.pos;
        if !self.p.consume_str("|") || !self.p.consume_keyword("unwrap") {
            self.p.pos = saved;
            return Ok(None);
        }
        let first = self.p.parse_ident()?;
        let (conversion, label) = if self.p.consume_str("(") {
            let conv = match first.as_str() {
                "duration" | "duration_seconds" => LogQLUnwrapConversion::Duration,
                "bytes" => LogQLUnwrapConversion::Bytes,
                other => {
                    return Err(format!(
                        "{other:?} is not a supported unwrap conversion; use duration(...), duration_seconds(...), or bytes(...)"
                    ));
                }
            };
            let lbl = self.p.parse_ident()?;
            if !self.p.consume_str(")") {
                return Err("expected ')' closing unwrap conversion".to_string());
            }
            (conv, lbl)
        } else {
            (LogQLUnwrapConversion::None, first)
        };

        let mut post_filters = Vec::new();
        while self.p.consume_str("|") {
            post_filters.push(self.parse_label_filter_or()?);
        }
        Ok(Some(LogQLUnwrap {
            label,
            conversion,
            post_filters,
        }))
    }

    fn parse_range_bracket(&mut self) -> Result<i64, String> {
        if !self.p.consume_str("[") {
            return Err("expected '[<duration>]' range in LogQL metric function".to_string());
        }
        self.p.skip_ws();
        let start = self.p.pos;
        while let Some(c) = self.p.rest().chars().next() {
            if c == ']' {
                break;
            }
            self.p.pos += c.len_utf8();
        }
        let written = self.p.src[start..self.p.pos].trim_end();
        if !self.p.consume_str("]") {
            return Err("unclosed '[' in LogQL range".to_string());
        }
        units_ms(written).filter(|ms| *ms > 0).ok_or_else(|| {
            let refusal =
                format!("\"{written}\" is not a duration a range can be, such as 5m or 1h.");
            loki_refusal(self.p.src, start, &refusal)
        })
    }

    fn parse_optional_offset(&mut self) -> Result<i64, String> {
        if !self.p.consume_keyword("offset") {
            return Ok(0);
        }
        self.p.skip_ws();
        let sign: i64 = if self.p.consume_str("-") {
            -1
        } else {
            let _ = self.p.consume_str("+");
            1
        };
        self.p.skip_ws();
        let start = self.p.pos;
        while let Some(c) = self.p.rest().chars().next() {
            if c.is_ascii_alphanumeric() || c == '.' {
                self.p.pos += c.len_utf8();
            } else {
                break;
            }
        }
        let written = &self.p.src[start..self.p.pos];
        let ms = units_ms(written).ok_or_else(|| {
            let refusal = format!("\"{written}\" is not a duration.");
            loki_refusal(self.p.src, start, &refusal)
        })?;
        Ok(sign.saturating_mul(ms))
    }

    fn parse_metric_expr(&mut self, min_prec: u8) -> Result<RichPromExpr, String> {
        self.p.descend()?;
        let res = self.parse_metric_expr_inner(min_prec);
        self.p.depth -= 1;
        res
    }

    fn parse_metric_expr_inner(&mut self, min_prec: u8) -> Result<RichPromExpr, String> {
        let mut lhs = self.parse_metric_unary()?;
        let mut height = self.p.height;
        while let Some((op, prec, right_assoc, op_len)) = self.p.peek_binary_op() {
            // `atan2` is PromQL's alone.
            if prec < min_prec || op == BinaryOp::Atan2 {
                break;
            }
            self.p.pos += op_len;
            let return_bool = if op.is_comparison() {
                self.p.consume_keyword("bool")
            } else {
                false
            };
            let matching = self.p.try_parse_vector_matching()?.map(Box::new);
            let rhs = if right_assoc {
                self.parse_metric_expr(prec)?
            } else {
                self.parse_metric_expr(prec + 1)?
            };
            height = self.p.over(height)?;
            lhs = RichPromExpr::Binary {
                op,
                return_bool,
                matching,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        self.p.height = height;
        Ok(lhs)
    }

    /// Loki reads a sign as part of the number after it: `-2 ^ 2` is 4 there, and -4 in PromQL.
    fn parse_metric_unary(&mut self) -> Result<RichPromExpr, String> {
        let negs = self.p.parse_signs()?;
        let expr = self.parse_metric_primary()?;
        self.p.negated(expr, negs)
    }

    fn parse_metric_primary(&mut self) -> Result<RichPromExpr, String> {
        // A leaf, unless what is read below holds more.
        self.p.height = 1;
        let Some(ch) = self.p.peek_char() else {
            return Err("unexpected end of LogQL metric expression".to_string());
        };
        if ch == '(' {
            self.p.pos += 1;
            let inner = self.parse_metric_expr(1)?;
            if !self.p.consume_str(")") {
                return Err("expected ')' in LogQL expression".to_string());
            }
            return Ok(inner);
        }
        if ch == '"' || ch == '\'' || ch == '`' {
            return Ok(RichPromExpr::String(self.p.parse_quoted_string()?));
        }
        if ch.is_ascii_digit() || ch == '.' {
            return Ok(RichPromExpr::Number(self.p.parse_number_f64()?));
        }
        if ch == '{' {
            return Err(
                "a log stream selector inside a metric expression must be wrapped in a range aggregation such as rate({...}[5m])"
                    .to_string(),
            );
        }

        let ident = self.p.parse_ident()?;
        if ident.eq_ignore_ascii_case("inf") {
            return Ok(RichPromExpr::Number(f64::INFINITY));
        }
        if ident.eq_ignore_ascii_case("nan") {
            return Ok(RichPromExpr::Number(f64::NAN));
        }
        if let Some(range_op) = LogMetricFn::from_ident(&ident) {
            return self.parse_range_aggregation(range_op);
        }
        if let Some(agg_op) = parse_agg_op(&ident) {
            return self.parse_vector_aggregation(agg_op);
        }
        if self.p.consume_str("(") {
            let mut args = Vec::new();
            let mut height = 0;
            if !self.p.consume_str(")") {
                loop {
                    args.push(self.parse_metric_expr(1)?);
                    height = height.max(self.p.height);
                    if self.p.consume_str(",") {
                        continue;
                    }
                    if self.p.consume_str(")") {
                        break;
                    }
                    return Err(format!("expected ',' or ')' in call to {ident}"));
                }
            }
            self.p.height = height;
            self.p.height = self.p.over(0)?;
            return Ok(RichPromExpr::Call { name: ident, args });
        }

        Err(format!("unsupported LogQL metric expression {ident:?}"))
    }

    fn parse_range_aggregation(&mut self, op: LogMetricFn) -> Result<RichPromExpr, String> {
        if !self.p.consume_str("(") {
            return Err(format!("expected '(' after LogQL function {op:?}"));
        }
        let parameter = if op == LogMetricFn::QuantileOverTime {
            let sign = if self.p.consume_str("-") { -1.0 } else { 1.0 };
            let phi = sign * self.p.parse_number_f64()?;
            if !phi.is_finite() {
                return Err("quantile_over_time() quantile must be a finite number".to_string());
            }
            if !self.p.consume_str(",") {
                return Err("expected ',' after quantile in quantile_over_time()".to_string());
            }
            Some(phi)
        } else {
            None
        };

        if self.p.peek_char() != Some('{') {
            return Err(format!(
                "expected LogQL stream selector '{{...}}' inside {op:?}()"
            ));
        }
        let mut selector = self.parse_log_selector()?;
        let (range_ms, unwrap) = if self.p.peek_char() == Some('[') {
            let ms = self.parse_range_bracket()?;
            selector.stages.extend(self.parse_stages()?);
            let u = self.parse_optional_unwrap()?;
            (ms, u)
        } else {
            let u = self.parse_optional_unwrap()?;
            let ms = self.parse_range_bracket()?;
            (ms, u)
        };
        let mut offset_ms = self.parse_optional_offset()?;
        if !self.p.consume_str(")") {
            return Err(format!("expected ')' closing LogQL {op:?}()"));
        }
        if offset_ms == 0 {
            offset_ms = self.parse_optional_offset()?;
        }

        if op.is_line_range_op() && unwrap.is_some() && op != LogMetricFn::Rate {
            return Err(format!(
                "{op:?}() counts lines and does not take `| unwrap`"
            ));
        }
        if !op.is_line_range_op() && unwrap.is_none() {
            return Err(format!(
                "{op:?}() requires `| unwrap <label>` before the range"
            ));
        }

        let grouping = self.p.try_parse_grouping()?;
        let series_name = format!("{LOGQL_RANGE_SERIES_PREFIX}{}", self.ranges.len());
        self.ranges.push(LogQLRangeAgg {
            series_name: series_name.clone(),
            op,
            selector,
            unwrap,
            range_ms,
            offset_ms,
            parameter,
            grouping,
        });

        Ok(RichPromExpr::VectorSelector(RichVectorSelector {
            selector: VectorSelector {
                metric_name: Some(series_name),
                matchers: Vec::new(),
                offset_ms: 0,
            },
            at: None,
        }))
    }

    fn parse_vector_aggregation(&mut self, op: PromAggOp) -> Result<RichPromExpr, String> {
        let mut grouping = self.p.try_parse_grouping()?;
        if !self.p.consume_str("(") {
            return Err("expected '(' after LogQL aggregation".to_string());
        }
        let needs_param = matches!(
            op,
            PromAggOp::Topk | PromAggOp::Bottomk | PromAggOp::Quantile | PromAggOp::CountValues
        );
        let mut param_height = 0;
        let (param, expr) = if needs_param {
            let p = self.parse_metric_expr(1)?;
            param_height = self.p.height;
            if !self.p.consume_str(",") {
                return Err(format!(
                    "expected ',' after parameter in {op:?} aggregation"
                ));
            }
            let e = self.parse_metric_expr(1)?;
            (Some(Box::new(p)), e)
        } else {
            (None, self.parse_metric_expr(1)?)
        };
        if !self.p.consume_str(")") {
            return Err("expected ')' closing LogQL aggregation".to_string());
        }
        self.p.height = self.p.over(param_height)?;
        if grouping.is_none() {
            grouping = self.p.try_parse_grouping()?;
        }
        Ok(RichPromExpr::Aggregation {
            op,
            grouping,
            param,
            expr: Box::new(expr),
        })
    }
}

/// `first` alone, or with the `others` after it as the one filter `join` makes of them.
fn joined(
    first: LogQLLabelFilterExpr,
    others: Vec<LogQLLabelFilterExpr>,
    join: fn(Vec<LogQLLabelFilterExpr>) -> LogQLLabelFilterExpr,
) -> LogQLLabelFilterExpr {
    if others.is_empty() {
        return first;
    }
    join(std::iter::once(first).chain(others).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_metric_primary_handles_function_calls_and_errors() -> Result<(), String> {
        let single_arg = parse_logql_ast(r#"abs(rate({app="web"}[5m]))"#)?;
        assert!(matches!(
            single_arg,
            LogQLAst::Metric(LogQLMetricAst {
                expr: RichPromExpr::Call { ref name, ref args },
                ..
            }) if name == "abs" && args.len() == 1
        ));

        let multi_arg = parse_logql_ast(r#"clamp_min(count_over_time({app="web"}[5m]), 1)"#)?;
        assert!(matches!(
            multi_arg,
            LogQLAst::Metric(LogQLMetricAst {
                expr: RichPromExpr::Call { ref name, ref args },
                ..
            }) if name == "clamp_min" && args.len() == 2
        ));

        let zero_arg = parse_logql_ast(r#"rate({app="web"}[5m]) + time()"#)?;
        assert!(matches!(zero_arg, LogQLAst::Metric(_)));

        let bad_args = parse_logql_ast(r#"clamp_min(count_over_time({app="web"}[5m]) 1)"#);
        assert!(
            bad_args
                .as_ref()
                .is_err_and(|e| e.contains("expected ',' or ')' in call to clamp_min")),
            "{bad_args:?}"
        );

        let unknown_ident = parse_logql_ast(r#"rate({app="web"}[5m]) + unknown_symbol"#);
        assert!(
            unknown_ident
                .as_ref()
                .is_err_and(|e| e.contains("unsupported LogQL metric expression")),
            "{unknown_ident:?}"
        );
        Ok(())
    }
}
