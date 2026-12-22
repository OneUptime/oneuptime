//! LogQL line/label pipeline execution (`LogQLPipeline.ts`, `LogQLValues.ts`):
//! `or`-joined line filters, `| json`, `| logfmt`, `| drop`, `| keep`, `| decolorize`,
//! typed label filter comparisons (numbers, Go durations, go-humanize bytes),
//! `| line_format`, and `| unwrap [duration|duration_seconds|bytes](label)` with
//! post-unwrap label filters (`| __error__=""`).

use super::super::*;
use super::labels::to_logql_label_name;

pub(super) const LOGQL_ERROR_LABEL: &str = "__error__";
pub(super) const LOGQL_ERROR_DETAILS_LABEL: &str = "__error_details__";

/// LogQL line filter operator (`|=`, `!=`, `|~`, `!~`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineFilterOp {
    /// `|=`
    Contains,
    /// `!=`
    NotContains,
    /// `|~`
    Regex,
    /// `!~`
    NotRegex,
}

/// One public LogQL line filter stage (`|= "error"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLineFilter {
    /// Filter operator.
    pub op: LineFilterOp,
    /// Pattern text.
    pub pattern: String,
}

/// Public LogQL pipeline stage (retained for backwards-compatible public API).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogPipelineStage {
    /// `| json` — parse JSON object body into extracted labels.
    Json,
    /// `| logfmt` — parse `key=value` logfmt body into extracted labels.
    Logfmt,
    /// `| label <op> "val"` — filter lines by extracted or stream label values.
    LabelFilter(LabelMatcher),
    /// `| line_format "{{.label}}"` — format log body from labels.
    LineFormat(String),
    /// `| unwrap <label>` — extract a numeric value from a label for metric aggregations.
    Unwrap(String),
}

/// Rich line filter supporting Loki 3 `or`-joined values (`|= "error" or "fatal"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RichLineFilter {
    pub(super) op: LineFilterOp,
    pub(super) values: Vec<String>,
}

/// Numeric / duration / bytes comparison operator in a LogQL label filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LogQLCompareOp {
    Eq,
    Neq,
    Gt,
    Gte,
    Lt,
    Lte,
}

/// Unit interpretation of a LogQL typed label filter comparison (`LogQLValueKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LogQLValueKind {
    Number,
    Duration,
    Bytes,
}

/// Recursive boolean label-filter expression (`a="1" and (latency > 1s or size >= 1KiB)`).
#[derive(Debug, Clone, PartialEq)]
pub(super) enum LogQLLabelFilterExpr {
    And(Box<LogQLLabelFilterExpr>, Box<LogQLLabelFilterExpr>),
    Or(Box<LogQLLabelFilterExpr>, Box<LogQLLabelFilterExpr>),
    Match(LabelMatcher),
    Compare {
        label: String,
        op: LogQLCompareOp,
        value: f64,
        kind: LogQLValueKind,
    },
}

/// Conversion applied by `| unwrap duration(x)` / `duration_seconds(x)` / `bytes(x)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LogQLUnwrapConversion {
    None,
    Duration,
    Bytes,
}

/// `| unwrap [duration|bytes](label)` plus optional post-unwrap label filters (`| __error__=""`).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct LogQLUnwrap {
    pub(super) label: String,
    pub(super) conversion: LogQLUnwrapConversion,
    pub(super) post_filters: Vec<LogQLLabelFilterExpr>,
}

/// Full ordered pipeline stage in a LogQL log selector (`LogQLStage`).
#[derive(Debug, Clone, PartialEq)]
pub(super) enum RichLogStage {
    LineFilter(RichLineFilter),
    Json,
    Logfmt,
    LabelFilter(LogQLLabelFilterExpr),
    LineFormat(String),
    Drop(Vec<String>),
    Keep(Vec<String>),
    Decolorize,
}

impl RichLogStage {
    pub(super) const fn rewrites_line(&self) -> bool {
        matches!(self, Self::LineFormat(_) | Self::Decolorize)
    }
}

/// Parses a Go `time.ParseDuration` string into seconds (`LogQLValues.parseLogQLDuration`):
/// e.g. `"1.5s"`, `"250ms"`, `"1h30m"`, `"-2m"`, `"0"`.
pub(super) fn parse_logql_duration_secs(text: &str) -> Option<f64> {
    let mut rest = text.trim();
    if rest.is_empty() {
        return None;
    }
    let mut sign = 1.0_f64;
    if let Some(after) = rest.strip_prefix('-') {
        sign = -1.0;
        rest = after;
    } else if let Some(after) = rest.strip_prefix('+') {
        rest = after;
    }
    if rest == "0" {
        return Some(0.0);
    }
    if rest.is_empty() {
        return None;
    }
    let mut total = 0.0_f64;
    let mut pos = 0usize;
    while pos < rest.len() {
        let num_start = pos;
        let bytes = rest.as_bytes();
        while pos < bytes.len() && (bytes[pos].is_ascii_digit() || bytes[pos] == b'.') {
            pos += 1;
        }
        let num_str = &rest[num_start..pos];
        if num_str.is_empty() || num_str == "." {
            return None;
        }
        let num: f64 = num_str.parse().ok()?;
        let unit_start = pos;
        while pos < rest.len() {
            let ch = rest[pos..].chars().next()?;
            if ch.is_ascii_alphabetic() || ch == 'µ' || ch == 'μ' {
                pos += ch.len_utf8();
            } else {
                break;
            }
        }
        let unit = &rest[unit_start..pos];
        let mult = match unit {
            "ns" => 1e-9,
            "us" | "µs" | "μs" => 1e-6,
            "ms" => 1e-3,
            "s" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            _ => return None,
        };
        total += num * mult;
    }
    Some(sign * total)
}

/// Parses a go-humanize byte size into bytes (`LogQLValues.parseLogQLBytes`):
/// e.g. `"20MB"`, `"1.5KiB"`, `"512"`, `"4 kb"`.
pub(super) fn parse_logql_bytes(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bytes = trimmed.as_bytes();
    let mut pos = 0usize;
    let mut seen_dot = false;
    let mut seen_digit = false;
    while pos < bytes.len() {
        if bytes[pos].is_ascii_digit() {
            seen_digit = true;
            pos += 1;
        } else if bytes[pos] == b'.' && !seen_dot {
            seen_dot = true;
            pos += 1;
        } else {
            break;
        }
    }
    if !seen_digit {
        return None;
    }
    let num: f64 = trimmed[..pos].parse().ok()?;
    let unit = trimmed[pos..].trim().to_ascii_lowercase();
    let mult = match unit.as_str() {
        "" | "b" => 1.0,
        "k" | "kb" => 1e3,
        "ki" | "kib" => 1024.0,
        "m" | "mb" => 1e6,
        "mi" | "mib" => 1024.0_f64.powi(2),
        "g" | "gb" => 1e9,
        "gi" | "gib" => 1024.0_f64.powi(3),
        "t" | "tb" => 1e12,
        "ti" | "tib" => 1024.0_f64.powi(4),
        "p" | "pb" => 1e15,
        "pi" | "pib" => 1024.0_f64.powi(5),
        "e" | "eb" => 1e18,
        "ei" | "eib" => 1024.0_f64.powi(6),
        _ => return None,
    };
    Some(num * mult)
}

/// Strips ANSI CSI escape sequences (`\x1b\[[0-9;]*[A-Za-z]`) for `| decolorize`.
pub(super) fn strip_ansi_escapes(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            let mut j = i + 2;
            while j < bytes.len() && (bytes[j].is_ascii_digit() || bytes[j] == b';') {
                j += 1;
            }
            if j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                i = j + 1;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn set_pipeline_error(labels: &mut LabelMap, err: &str, details: &str) {
    if labels.get(LOGQL_ERROR_LABEL).is_some_and(|v| !v.is_empty()) {
        return;
    }
    labels.insert(LOGQL_ERROR_LABEL.to_string(), err.to_string());
    labels.insert(LOGQL_ERROR_DETAILS_LABEL.to_string(), details.to_string());
}

fn add_extracted_label(labels: &mut LabelMap, original: &LabelMap, raw_key: &str, value: String) {
    let label = to_logql_label_name(raw_key);
    if label.is_empty() {
        return;
    }
    let target = if original.contains_key(&label) {
        format!("{label}_extracted")
    } else {
        label
    };
    labels.insert(target, value);
}

fn flatten_json_into(val: &Value, prefix: &str, out: &mut Vec<(String, String)>) {
    match val {
        Value::Null | Value::Array(_) => {}
        Value::Object(map) => {
            for (k, v) in map {
                let next = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}_{k}")
                };
                flatten_json_into(v, &next, out);
            }
        }
        Value::String(s) if !prefix.is_empty() => out.push((prefix.to_string(), s.clone())),
        Value::Number(n) if !prefix.is_empty() => out.push((prefix.to_string(), n.to_string())),
        Value::Bool(b) if !prefix.is_empty() => out.push((prefix.to_string(), b.to_string())),
        _ => {}
    }
}

/// Parses a `key=value` logfmt line into `(key, value)` pairs (`LogQLPipeline.parseLogfmt`).
pub(in crate::promql_loki) fn parse_logfmt_pairs(
    line: &str,
) -> Result<Vec<(String, String)>, String> {
    let mut pairs = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        if c == '=' {
            return Err("unexpected '='".to_string());
        }
        let mut key = String::new();
        while let Some(&ch) = chars.peek() {
            if ch.is_whitespace() || ch == '=' || ch == '"' {
                break;
            }
            key.push(ch);
            chars.next();
        }
        if chars.peek() == Some(&'"') {
            return Err("unexpected '\"' in key".to_string());
        }
        if chars.peek() != Some(&'=') {
            if !key.is_empty() {
                pairs.push((key, String::new()));
            }
            continue;
        }
        chars.next(); // consume '='
        let val = if chars.peek() == Some(&'"') {
            chars.next();
            let mut s = String::new();
            let mut closed = false;
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    if let Some(esc) = chars.next() {
                        match esc {
                            'n' => s.push('\n'),
                            't' => s.push('\t'),
                            'r' => s.push('\r'),
                            other => s.push(other),
                        }
                        continue;
                    }
                }
                if ch == '"' {
                    closed = true;
                    break;
                }
                s.push(ch);
            }
            if !closed {
                return Err("unterminated quoted value".to_string());
            }
            s
        } else {
            let mut s = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() {
                    break;
                }
                s.push(ch);
                chars.next();
            }
            s
        };
        if !key.is_empty() {
            pairs.push((key, val));
        }
    }
    Ok(pairs)
}

fn eval_line_filter(lf: &RichLineFilter, line: &str) -> bool {
    let matched = lf.values.iter().any(|pat| match lf.op {
        LineFilterOp::Contains | LineFilterOp::NotContains => line.contains(pat.as_str()),
        LineFilterOp::Regex | LineFilterOp::NotRegex => {
            simple_regex_full_match(&format!(".*(?:{pat}).*"), line)
        }
    });
    match lf.op {
        LineFilterOp::Contains | LineFilterOp::Regex => matched,
        LineFilterOp::NotContains | LineFilterOp::NotRegex => !matched,
    }
}

fn eval_label_filter_expr(expr: &LogQLLabelFilterExpr, labels: &mut LabelMap) -> bool {
    match expr {
        LogQLLabelFilterExpr::And(l, r) => {
            eval_label_filter_expr(l, labels) && eval_label_filter_expr(r, labels)
        }
        LogQLLabelFilterExpr::Or(l, r) => {
            eval_label_filter_expr(l, labels) || eval_label_filter_expr(r, labels)
        }
        LogQLLabelFilterExpr::Match(m) => {
            let actual = labels.get(&m.name).map(String::as_str).unwrap_or("");
            match m.op {
                MatchOp::Eq => actual == m.value,
                MatchOp::Neq => actual != m.value,
                MatchOp::RegexEq => simple_regex_full_match(&m.value, actual),
                MatchOp::RegexNeq => !simple_regex_full_match(&m.value, actual),
            }
        }
        LogQLLabelFilterExpr::Compare {
            label,
            op,
            value,
            kind,
        } => {
            let raw = labels.get(label).map(String::as_str).unwrap_or("");
            let parsed = match kind {
                LogQLValueKind::Duration => parse_logql_duration_secs(raw),
                LogQLValueKind::Bytes => parse_logql_bytes(raw),
                LogQLValueKind::Number => {
                    let t = raw.trim();
                    (!t.is_empty())
                        .then(|| t.parse::<f64>().ok())
                        .flatten()
                        .filter(|v| !v.is_nan())
                }
            };
            let Some(left) = parsed else {
                set_pipeline_error(
                    labels,
                    "LabelFilterErr",
                    &format!("failed to parse {raw:?} for {label}"),
                );
                // Loki keeps lines with LabelFilterErr so `| __error__=""` can drop them.
                return true;
            };
            match op {
                LogQLCompareOp::Eq => left == *value,
                LogQLCompareOp::Neq => left != *value,
                LogQLCompareOp::Gt => left > *value,
                LogQLCompareOp::Gte => left >= *value,
                LogQLCompareOp::Lt => left < *value,
                LogQLCompareOp::Lte => left <= *value,
            }
        }
    }
}

fn format_line_template(tmpl: &str, body: &str, labels: &LabelMap) -> String {
    let mut formatted = String::with_capacity(tmpl.len());
    let mut rest = tmpl;
    while let Some(open) = rest.find("{{") {
        formatted.push_str(&rest[..open]);
        rest = &rest[open + 2..];
        if let Some(close) = rest.find("}}") {
            let token = rest[..close].trim();
            let key = token.strip_prefix('.').unwrap_or(token);
            if key == "__line__" {
                formatted.push_str(body);
            } else if let Some(val) = labels.get(key) {
                formatted.push_str(val);
            }
            rest = &rest[close + 2..];
        } else {
            formatted.push_str("{{");
            break;
        }
    }
    formatted.push_str(rest);
    formatted
}

/// Runs a full ordered `RichLogStage` pipeline over one log line & sanitized labels.
pub(super) fn run_rich_pipeline(
    stages: &[RichLogStage],
    mut body: String,
    mut labels: LabelMap,
) -> Option<(String, LabelMap)> {
    for stage in stages {
        match stage {
            RichLogStage::LineFilter(lf) => {
                if !eval_line_filter(lf, &body) {
                    return None;
                }
            }
            RichLogStage::Json => {
                let original = labels.clone();
                match serde_json::from_str::<Value>(&body) {
                    Ok(Value::Object(map)) => {
                        let mut fields = Vec::new();
                        flatten_json_into(&Value::Object(map), "", &mut fields);
                        for (k, v) in fields {
                            add_extracted_label(&mut labels, &original, &k, v);
                        }
                    }
                    Ok(_) => set_pipeline_error(
                        &mut labels,
                        "JSONParserErr",
                        "the line is not a JSON object",
                    ),
                    Err(e) => set_pipeline_error(&mut labels, "JSONParserErr", &e.to_string()),
                }
            }
            RichLogStage::Logfmt => {
                let original = labels.clone();
                match parse_logfmt_pairs(&body) {
                    Ok(pairs) => {
                        for (k, v) in pairs {
                            add_extracted_label(&mut labels, &original, &k, v);
                        }
                    }
                    Err(e) => set_pipeline_error(&mut labels, "LogfmtParserErr", &e),
                }
            }
            RichLogStage::LabelFilter(expr) => {
                if !eval_label_filter_expr(expr, &mut labels) {
                    return None;
                }
            }
            RichLogStage::LineFormat(tmpl) => {
                body = format_line_template(tmpl, &body, &labels);
            }
            RichLogStage::Drop(names) => {
                for n in names {
                    labels.remove(n);
                }
            }
            RichLogStage::Keep(names) => {
                labels.retain(|k, _| names.iter().any(|keep| keep == k));
            }
            RichLogStage::Decolorize => {
                body = strip_ansi_escapes(&body);
            }
        }
    }
    Some((body, labels))
}

/// Applies `| unwrap [duration|bytes](label)` and any post-unwrap label filters
/// (`LogQLUnwrapper.sample`), returning `(value, remaining_labels)` or `None` if filtered out.
pub(super) fn run_log_unwrap(
    unwrap: &LogQLUnwrap,
    mut labels: LabelMap,
) -> Option<(f64, LabelMap)> {
    let raw = labels.remove(&unwrap.label).unwrap_or_default();
    let parsed = match unwrap.conversion {
        LogQLUnwrapConversion::Duration => parse_logql_duration_secs(&raw),
        LogQLUnwrapConversion::Bytes => parse_logql_bytes(&raw),
        LogQLUnwrapConversion::None => {
            let trimmed = raw.trim();
            (!trimmed.is_empty())
                .then(|| trimmed.parse::<f64>().ok())
                .flatten()
                .filter(|v| v.is_finite())
        }
    };
    if parsed.is_none() {
        set_pipeline_error(
            &mut labels,
            "SampleExtractionErr",
            &format!("strconv.ParseFloat: parsing {raw:?}: invalid syntax"),
        );
    }
    for filter in &unwrap.post_filters {
        if !eval_label_filter_expr(filter, &mut labels) {
            return None;
        }
    }
    Some((parsed.unwrap_or(0.0), labels))
}

/// Backwards-compatible public pipeline runner (`apply_log_pipeline_stages`).
pub fn apply_log_pipeline_stages(
    stages: &[LogPipelineStage],
    mut body: String,
    mut labels: LabelMap,
) -> Option<(String, LabelMap, Option<f64>)> {
    let mut unwrapped: Option<f64> = None;
    for stage in stages {
        match stage {
            LogPipelineStage::Json => {
                let original = labels.clone();
                if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&body) {
                    let mut fields = Vec::new();
                    flatten_json_into(&Value::Object(map), "", &mut fields);
                    for (k, v) in fields {
                        add_extracted_label(&mut labels, &original, &k, v);
                    }
                }
            }
            LogPipelineStage::Logfmt => {
                let original = labels.clone();
                if let Ok(pairs) = parse_logfmt_pairs(&body) {
                    for (k, v) in pairs {
                        add_extracted_label(&mut labels, &original, &k, v);
                    }
                }
            }
            LogPipelineStage::LabelFilter(m) => {
                if !eval_label_filter_expr(&LogQLLabelFilterExpr::Match(m.clone()), &mut labels) {
                    return None;
                }
            }
            LogPipelineStage::LineFormat(tmpl) => {
                body = format_line_template(tmpl, &body, &labels);
            }
            LogPipelineStage::Unwrap(label) => {
                unwrapped = labels
                    .remove(label)
                    .and_then(|s| s.trim().parse::<f64>().ok())
                    .filter(|v| v.is_finite());
            }
        }
    }
    Some((body, labels, unwrapped))
}
