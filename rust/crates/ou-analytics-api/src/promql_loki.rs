//! Recursive-descent PromQL (`/prometheus/api/v1/*`) and LogQL
//! (`/loki/loki/api/v1/*`) query parsers, parameterized ClickHouse translators,
//! evaluators, and Axum HTTP routers (`PrometheusAPI.ts`, `LokiAPI.ts`).
//!
//! The routes, and the refusals of a caller, are Node's. The engine is this
//! port's own, not a port of Node's (`Utils/PromQL`, `Utils/LogQL`):
//! - its grammar is a subset (no set operators, subqueries or `@`);
//! - its parse errors are worded its own way;
//! - a query it cannot evaluate, or a ClickHouse failure, is answered 500 in
//!   the API's envelope, where Node answers its `execution` errors 422 and
//!   passes other failures to its error handler;
//! - an instant query always answers a vector, where Node answers a range
//!   selector with a matrix;
//! - only one `match[]` selector is read.
//!
//! Porting Node's engine is follow-up work.

use crate::caller::RequestCaller;
use crate::scope::TelemetryServiceFilter;
use crate::telemetry_api::authorize_guarded_read;
use crate::AnalyticsApiState;
use axum::body::Bytes;
use axum::extract::{Path, Query as AxumQuery, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, TimeZone, Utc};
use ou_db_ch::{
    escape_ilike_pattern, format_clickhouse_datetime, format_clickhouse_datetime64,
    parse_datetime_str, ChParamType, ClickHouseError, ParamOptions, QuerySettings, Statement,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Prometheus HTTP API v1 mount prefix.
pub const PROMETHEUS_API_PATH: &str = "/prometheus/api/v1";
/// Loki HTTP API v1 mount prefix.
pub const LOKI_API_PATH: &str = "/loki/loki/api/v1";

/// Loki default line limit.
pub const LOKI_DEFAULT_LIMIT: usize = 100;
/// Loki max line limit (`max_entries_limit_per_query`).
pub const LOKI_MAX_LIMIT: usize = 5_000;

/// Builds the combined PromQL and LogQL Axum router.
pub fn build_promql_loki_router(state: Arc<AnalyticsApiState>) -> Router {
    Router::new()
        // Prometheus API v1
        .route("/prometheus/api/v1/query", get(prom_query).post(prom_query))
        .route(
            "/prometheus/api/v1/query_range",
            get(prom_query_range).post(prom_query_range),
        )
        .route(
            "/prometheus/api/v1/series",
            get(prom_series).post(prom_series),
        )
        .route(
            "/prometheus/api/v1/labels",
            get(prom_labels).post(prom_labels),
        )
        .route(
            "/prometheus/api/v1/label/{labelName}/values",
            get(prom_label_values),
        )
        .route(
            "/prometheus/api/v1/query_exemplars",
            get(prom_query_exemplars).post(prom_query_exemplars),
        )
        .route("/prometheus/api/v1/metadata", get(prom_metadata))
        .route("/prometheus/api/v1/status/buildinfo", get(prom_buildinfo))
        .route("/prometheus/api/v1/rules", get(prom_rules))
        .route("/prometheus/api/v1/alerts", get(prom_alerts))
        // Loki API v1
        .route("/loki/loki/api/v1/query", get(loki_query).post(loki_query))
        .route(
            "/loki/loki/api/v1/query_range",
            get(loki_query_range).post(loki_query_range),
        )
        .route(
            "/loki/loki/api/v1/labels",
            get(loki_labels).post(loki_labels),
        )
        .route("/loki/loki/api/v1/label", get(loki_labels))
        .route(
            "/loki/loki/api/v1/label/{labelName}/values",
            get(loki_label_values),
        )
        .route(
            "/loki/loki/api/v1/series",
            get(loki_series).post(loki_series),
        )
        .route("/loki/loki/api/v1/status/buildinfo", get(loki_buildinfo))
        .with_state(state)
}

// ============================================================================
// 1. PromQL AST & Recursive-Descent Parser
// ============================================================================

/// Label matching operator (`=`, `!=`, `=~`, `!~`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchOp {
    /// `=`
    Eq,
    /// `!=`
    Neq,
    /// `=~`
    RegexEq,
    /// `!~`
    RegexNeq,
}

/// One `{label <op> "value"}` matcher shared by PromQL and LogQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelMatcher {
    /// Label name (e.g. `__name__`, `service`, `job`).
    pub name: String,
    /// Match operator.
    pub op: MatchOp,
    /// Match value or regular expression.
    pub value: String,
}

/// PromQL vector selector (`metric{k="v"}`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VectorSelector {
    /// Optional bare metric name (also represented as `__name__="metric"`).
    pub metric_name: Option<String>,
    /// Label matchers.
    pub matchers: Vec<LabelMatcher>,
    /// Optional `offset` duration in milliseconds.
    pub offset_ms: i64,
}

/// PromQL aggregation operator (`sum`, `avg`, `min`, `max`, `count`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromAggOp {
    /// `sum`
    Sum,
    /// `avg`
    Avg,
    /// `min`
    Min,
    /// `max`
    Max,
    /// `count`
    Count,
}

/// Grouping modifier (`by (l1, ...)` or `without (l1, ...)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Grouping {
    /// Keep only listed labels.
    By(Vec<String>),
    /// Drop listed labels.
    Without(Vec<String>),
}

/// Binary arithmetic/comparison operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    /// `+`
    Add,
    /// `-`
    Sub,
    /// `*`
    Mul,
    /// `/`
    Div,
    /// `%`
    Mod,
    /// `==`
    Eq,
    /// `!=`
    Neq,
    /// `>`
    Gt,
    /// `>=`
    Gte,
    /// `<`
    Lt,
    /// `<=`
    Lte,
}

/// Parsed PromQL AST expression.
#[derive(Debug, Clone, PartialEq)]
pub enum PromExpr {
    /// Numeric literal.
    Number(f64),
    /// String literal.
    String(String),
    /// Instant vector selector (`http_requests_total{code="200"}`).
    VectorSelector(VectorSelector),
    /// Range matrix selector (`http_requests_total[5m]`).
    MatrixSelector {
        /// Underlying vector selector.
        selector: VectorSelector,
        /// Range duration in milliseconds.
        range_ms: i64,
    },
    /// Function call (`rate(...)`, `irate(...)`, `increase(...)`, `histogram_quantile(...)`, ...).
    Call {
        /// Function name.
        name: String,
        /// Argument expressions.
        args: Vec<PromExpr>,
    },
    /// Aggregation (`sum by (service) (rate(x[5m]))`).
    Aggregation {
        /// Aggregation operator.
        op: PromAggOp,
        /// Optional `by (...)` or `without (...)`.
        grouping: Option<Grouping>,
        /// Inner expression.
        expr: Box<PromExpr>,
    },
    /// Unary negation (`-expr`).
    UnaryNeg(Box<PromExpr>),
    /// Binary expression (`lhs <op> rhs`).
    Binary {
        /// Operator.
        op: BinaryOp,
        /// Left-hand side.
        lhs: Box<PromExpr>,
        /// Right-hand side.
        rhs: Box<PromExpr>,
    },
}

/// Parses a PromQL/LogQL duration string (`15s`, `5m`, `1h30m`, `500ms`, `7d`, `2w`, `1y`) into ms.
pub fn parse_duration_ms(raw: &str) -> Result<i64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty duration".to_string());
    }
    // Plain float seconds (e.g. "15", "0.5")
    if trimmed.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        let secs = trimmed
            .parse::<f64>()
            .map_err(|_| format!("invalid duration {raw:?}"))?;
        if secs.is_finite() && secs >= 0.0 {
            return Ok((secs * 1000.0).round() as i64);
        }
    }

    let bytes = trimmed.as_bytes();
    let mut pos = 0usize;
    let mut total_ms: i64 = 0;
    while pos < bytes.len() {
        let num_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos == num_start {
            return Err(format!("invalid duration {raw:?}"));
        }
        let val = trimmed[num_start..pos]
            .parse::<i64>()
            .map_err(|_| format!("invalid duration number in {raw:?}"))?;
        let unit_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_alphabetic() {
            pos += 1;
        }
        let mult: i64 = match &trimmed[unit_start..pos] {
            "ms" => 1,
            "s" => 1_000,
            "m" => 60_000,
            "h" => 3_600_000,
            "d" => 86_400_000,
            "w" => 7 * 86_400_000,
            "y" => 365 * 86_400_000,
            unit => return Err(format!("unknown duration unit {unit:?} in {raw:?}")),
        };
        total_ms = total_ms.saturating_add(val.saturating_mul(mult));
    }
    Ok(total_ms)
}

/// Parses a PromQL expression string into a `PromExpr` AST.
pub fn parse_promql(input: &str) -> Result<PromExpr, String> {
    let mut parser = PromParser::new(input);
    let expr = parser.parse_comparison()?;
    parser.skip_ws();
    if !parser.is_eof() {
        return Err(format!(
            "unexpected trailing PromQL input at: {:?}",
            parser.rest()
        ));
    }
    Ok(expr)
}

/// How deep a PromQL expression may nest: in parentheses, calls,
/// aggregations and signs, and in the operators that hold other operators.
/// Every expression is read, evaluated and freed one level at a time, so one
/// nested deeper would exhaust the stack and abort the process; no real query
/// comes near it.
const MAX_PROMQL_DEPTH: usize = 128;

/// The refusal of an expression nested deeper than [`MAX_PROMQL_DEPTH`].
const PROMQL_TOO_DEEP: &str = "PromQL expression is nested too deeply";

struct PromParser<'a> {
    src: &'a str,
    pos: usize,
    /// How many expressions the one being read is nested in.
    depth: usize,
    /// How many levels the expression read last holds, itself included.
    height: usize,
}

impl<'a> PromParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            pos: 0,
            depth: 0,
            height: 0,
        }
    }

    /// Steps into a nested expression, refusing one nested too deeply.
    fn descend(&mut self) -> Result<(), String> {
        if self.depth >= MAX_PROMQL_DEPTH {
            return Err(PROMQL_TOO_DEEP.to_string());
        }
        self.depth += 1;
        Ok(())
    }

    /// The height of an expression over one of `lhs_height` and the one read
    /// last, refused past [`MAX_PROMQL_DEPTH`].
    fn over(&self, lhs_height: usize) -> Result<usize, String> {
        let height = lhs_height.max(self.height) + 1;
        if height > MAX_PROMQL_DEPTH {
            return Err(PROMQL_TOO_DEEP.to_string());
        }
        Ok(height)
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.src.len()
    }

    fn skip_ws(&mut self) {
        while let Some(ch) = self.rest().chars().next() {
            if ch.is_whitespace() {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
    }

    fn peek_char(&mut self) -> Option<char> {
        self.skip_ws();
        self.rest().chars().next()
    }

    fn consume_str(&mut self, lit: &str) -> bool {
        self.skip_ws();
        if self.rest().starts_with(lit) {
            self.pos += lit.len();
            true
        } else {
            false
        }
    }

    fn parse_comparison(&mut self) -> Result<PromExpr, String> {
        self.descend()?;
        let mut lhs = self.parse_additive()?;
        let mut height = self.height;
        loop {
            self.skip_ws();
            let op = if self.consume_str("==") {
                BinaryOp::Eq
            } else if self.consume_str("!=") {
                BinaryOp::Neq
            } else if self.consume_str(">=") {
                BinaryOp::Gte
            } else if self.consume_str("<=") {
                BinaryOp::Lte
            } else if self.consume_str(">") {
                BinaryOp::Gt
            } else if self.consume_str("<") {
                BinaryOp::Lt
            } else {
                break;
            };
            let rhs = self.parse_additive()?;
            height = self.over(height)?;
            lhs = PromExpr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        self.height = height;
        self.depth -= 1;
        Ok(lhs)
    }

    fn parse_additive(&mut self) -> Result<PromExpr, String> {
        let mut lhs = self.parse_multiplicative()?;
        let mut height = self.height;
        loop {
            let op = if self.consume_str("+") {
                BinaryOp::Add
            } else if self.consume_str("-") {
                BinaryOp::Sub
            } else {
                break;
            };
            let rhs = self.parse_multiplicative()?;
            height = self.over(height)?;
            lhs = PromExpr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        self.height = height;
        Ok(lhs)
    }

    fn parse_multiplicative(&mut self) -> Result<PromExpr, String> {
        let mut lhs = self.parse_unary()?;
        let mut height = self.height;
        loop {
            let op = if self.consume_str("*") {
                BinaryOp::Mul
            } else if self.consume_str("/") {
                BinaryOp::Div
            } else if self.consume_str("%") {
                BinaryOp::Mod
            } else {
                break;
            };
            let rhs = self.parse_unary()?;
            height = self.over(height)?;
            lhs = PromExpr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        self.height = height;
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<PromExpr, String> {
        if self.consume_str("-") {
            self.descend()?;
            let inner = self.parse_unary()?;
            self.height = self.over(0)?;
            self.depth -= 1;
            return Ok(PromExpr::UnaryNeg(Box::new(inner)));
        }
        let _ = self.consume_str("+");
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<PromExpr, String> {
        // A leaf, unless what is read below holds more.
        self.height = 1;
        let Some(ch) = self.peek_char() else {
            return Err("unexpected end of PromQL expression".to_string());
        };
        if ch == '(' {
            self.pos += 1;
            let inner = self.parse_comparison()?;
            if !self.consume_str(")") {
                return Err("expected ')' in PromQL expression".to_string());
            }
            return Ok(inner);
        }
        if ch == '"' || ch == '\'' {
            return Ok(PromExpr::String(self.parse_quoted_string()?));
        }
        if ch.is_ascii_digit() || ch == '.' {
            return self.parse_number();
        }
        if ch == '{' {
            let matchers = self.parse_label_matchers()?;
            return self.parse_selector_suffix(VectorSelector::named_by_matchers(matchers));
        }

        let ident = self.parse_ident()?;
        if let Some(agg_op) = parse_agg_op(&ident) {
            return self.parse_aggregation(agg_op);
        }

        self.skip_ws();
        if self.consume_str("(") {
            let mut args = Vec::new();
            let mut height = 0;
            if !self.consume_str(")") {
                loop {
                    args.push(self.parse_comparison()?);
                    height = height.max(self.height);
                    if self.consume_str(",") {
                        continue;
                    }
                    if self.consume_str(")") {
                        break;
                    }
                    return Err(format!("expected ',' or ')' in call to {ident}"));
                }
            }
            self.height = height;
            self.height = self.over(0)?;
            return Ok(PromExpr::Call { name: ident, args });
        }

        let matchers = if self.peek_char() == Some('{') {
            self.parse_label_matchers()?
        } else {
            Vec::new()
        };
        let sel = VectorSelector {
            metric_name: Some(ident),
            matchers,
            offset_ms: 0,
        };
        self.parse_selector_suffix(sel)
    }

    fn parse_selector_suffix(&mut self, mut sel: VectorSelector) -> Result<PromExpr, String> {
        self.skip_ws();
        let range_ms = if self.consume_str("[") {
            let start = self.pos;
            while let Some(c) = self.rest().chars().next() {
                if c == ']' {
                    break;
                }
                self.pos += c.len_utf8();
            }
            let dur_str = &self.src[start..self.pos];
            if !self.consume_str("]") {
                return Err("unclosed '[' in matrix selector".to_string());
            }
            Some(parse_duration_ms(dur_str)?)
        } else {
            None
        };

        // Optional `offset <dur>`
        let saved = self.pos;
        if let Ok(kw) = self.parse_ident() {
            if kw.eq_ignore_ascii_case("offset") {
                self.skip_ws();
                let dur_start = self.pos;
                while let Some(c) = self.rest().chars().next() {
                    if c.is_ascii_alphanumeric() {
                        self.pos += c.len_utf8();
                    } else {
                        break;
                    }
                }
                sel.offset_ms = parse_duration_ms(&self.src[dur_start..self.pos])?;
            } else {
                self.pos = saved;
            }
        } else {
            self.pos = saved;
        }

        match range_ms {
            Some(ms) => Ok(PromExpr::MatrixSelector {
                selector: sel,
                range_ms: ms,
            }),
            None => Ok(PromExpr::VectorSelector(sel)),
        }
    }

    fn parse_aggregation(&mut self, op: PromAggOp) -> Result<PromExpr, String> {
        let mut grouping = self.try_parse_grouping()?;
        if !self.consume_str("(") {
            return Err("expected '(' after aggregation operator".to_string());
        }
        let expr = self.parse_comparison()?;
        if !self.consume_str(")") {
            return Err("expected ')' closing aggregation expression".to_string());
        }
        let height = self.over(0)?;
        if grouping.is_none() {
            grouping = self.try_parse_grouping()?;
        }
        self.height = height;
        Ok(PromExpr::Aggregation {
            op,
            grouping,
            expr: Box::new(expr),
        })
    }

    fn try_parse_grouping(&mut self) -> Result<Option<Grouping>, String> {
        let saved = self.pos;
        let Ok(kw) = self.parse_ident() else {
            self.pos = saved;
            return Ok(None);
        };
        let is_by = kw.eq_ignore_ascii_case("by");
        let is_without = kw.eq_ignore_ascii_case("without");
        if !is_by && !is_without {
            self.pos = saved;
            return Ok(None);
        }
        if !self.consume_str("(") {
            return Err(format!("expected '(' after {kw}"));
        }
        let mut labels = Vec::new();
        if !self.consume_str(")") {
            loop {
                labels.push(self.parse_ident()?);
                if self.consume_str(",") {
                    if self.consume_str(")") {
                        break;
                    }
                    continue;
                }
                if self.consume_str(")") {
                    break;
                }
                return Err("expected ',' or ')' in label list".to_string());
            }
        }
        Ok(Some(if is_by {
            Grouping::By(labels)
        } else {
            Grouping::Without(labels)
        }))
    }

    fn parse_label_matchers(&mut self) -> Result<Vec<LabelMatcher>, String> {
        if !self.consume_str("{") {
            return Err("expected '{'".to_string());
        }
        let mut matchers = Vec::new();
        if self.consume_str("}") {
            return Ok(matchers);
        }
        loop {
            let name = self.parse_ident()?;
            self.skip_ws();
            let op = if self.consume_str("=~") {
                MatchOp::RegexEq
            } else if self.consume_str("!~") {
                MatchOp::RegexNeq
            } else if self.consume_str("!=") {
                MatchOp::Neq
            } else if self.consume_str("=") {
                MatchOp::Eq
            } else {
                return Err(format!("expected label match operator after {name:?}"));
            };
            let value = self.parse_quoted_string()?;
            matchers.push(LabelMatcher { name, op, value });
            if self.consume_str(",") {
                if self.consume_str("}") {
                    break;
                }
                continue;
            }
            if self.consume_str("}") {
                break;
            }
            return Err("expected ',' or '}' in label selector".to_string());
        }
        Ok(matchers)
    }

    fn parse_quoted_string(&mut self) -> Result<String, String> {
        self.skip_ws();
        let Some(quote) = self.rest().chars().next() else {
            return Err("expected quoted string".to_string());
        };
        if quote != '"' && quote != '\'' && quote != '`' {
            return Err(format!("expected quote, found {quote:?}"));
        }
        self.pos += 1;
        let mut out = String::new();
        while let Some(ch) = self.rest().chars().next() {
            self.pos += ch.len_utf8();
            if ch == quote {
                return Ok(out);
            }
            if ch == '\\' && quote != '`' {
                if let Some(esc) = self.rest().chars().next() {
                    self.pos += esc.len_utf8();
                    match esc {
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'r' => out.push('\r'),
                        other => out.push(other),
                    }
                    continue;
                }
            }
            out.push(ch);
        }
        Err("unterminated quoted string".to_string())
    }

    fn parse_ident(&mut self) -> Result<String, String> {
        self.skip_ws();
        let start = self.pos;
        while let Some(ch) = self.rest().chars().next() {
            if ch.is_ascii_alphanumeric() || matches!(ch, '_' | ':' | '.') {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(format!("expected identifier at {:?}", self.rest()));
        }
        Ok(self.src[start..self.pos].to_string())
    }

    fn parse_number(&mut self) -> Result<PromExpr, String> {
        self.skip_ws();
        let start = self.pos;
        while let Some(ch) = self.rest().chars().next() {
            if ch.is_ascii_digit() || matches!(ch, '.' | 'e' | 'E' | '+' | '-') {
                if matches!(ch, '+' | '-')
                    && self.pos > start
                    && !matches!(self.src.as_bytes()[self.pos - 1], b'e' | b'E')
                {
                    break;
                }
                self.pos += 1;
            } else {
                break;
            }
        }
        let text = &self.src[start..self.pos];
        let num = text
            .parse::<f64>()
            .map_err(|_| format!("invalid numeric literal {text:?}"))?;
        Ok(PromExpr::Number(num))
    }
}

impl VectorSelector {
    /// A selector written with no name before its braces, named by its first
    /// `__name__="..."` matcher, if it has one.
    fn named_by_matchers(mut matchers: Vec<LabelMatcher>) -> Self {
        let metric_name = matchers
            .iter()
            .position(|m| m.name == "__name__" && m.op == MatchOp::Eq)
            .map(|pos| matchers.remove(pos).value);
        Self {
            metric_name,
            matchers,
            offset_ms: 0,
        }
    }
}

fn parse_agg_op(ident: &str) -> Option<PromAggOp> {
    match ident.to_ascii_lowercase().as_str() {
        "sum" => Some(PromAggOp::Sum),
        "avg" => Some(PromAggOp::Avg),
        "min" => Some(PromAggOp::Min),
        "max" => Some(PromAggOp::Max),
        "count" => Some(PromAggOp::Count),
        _ => None,
    }
}

// ============================================================================
// 2. PromQL ClickHouse Translator & Evaluator
// ============================================================================

/// Builds a parameterized ClickHouse `SELECT` over `MetricItemV3` for a PromQL `VectorSelector`.
pub fn build_promql_selector_sql(
    database: &str,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    selector: &VectorSelector,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Statement {
    let mut stmt = Statement::from_sql(
        "SELECT name, time, toFloat64(coalesce(value, sum, 0)) AS value, attributes FROM ",
    );
    stmt.push_identifier(database);
    stmt.push_sql(".MetricItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    stmt.push_sql(" AND retentionDate >= now() AND (isNotNull(value) OR isNotNull(count))");
    service_filter.append_to_statement(&mut stmt, "primaryEntityId");

    if let Some(ref metric_name) = selector.metric_name {
        stmt.push_sql(" AND name = ");
        stmt.push_text_param(metric_name, ParamOptions::plain());
    }

    for matcher in &selector.matchers {
        if matcher.name == "__name__" {
            match matcher.op {
                MatchOp::Eq => {
                    stmt.push_sql(" AND name = ");
                    stmt.push_text_param(&matcher.value, ParamOptions::plain());
                }
                MatchOp::Neq => {
                    stmt.push_sql(" AND name != ");
                    stmt.push_text_param(&matcher.value, ParamOptions::plain());
                }
                MatchOp::RegexEq => {
                    stmt.push_sql(" AND match(name, ");
                    stmt.push_text_param(&matcher.value, ParamOptions::plain());
                    stmt.push_sql(")");
                }
                MatchOp::RegexNeq => {
                    stmt.push_sql(" AND NOT match(name, ");
                    stmt.push_text_param(&matcher.value, ParamOptions::plain());
                    stmt.push_sql(")");
                }
            }
            continue;
        }
        match matcher.op {
            MatchOp::Eq => {
                stmt.push_sql(" AND attributes[");
                stmt.push_text_param(&matcher.name, ParamOptions::plain());
                stmt.push_sql("] = ");
                stmt.push_text_param(&matcher.value, ParamOptions::plain());
            }
            MatchOp::Neq => {
                stmt.push_sql(" AND attributes[");
                stmt.push_text_param(&matcher.name, ParamOptions::plain());
                stmt.push_sql("] != ");
                stmt.push_text_param(&matcher.value, ParamOptions::plain());
            }
            MatchOp::RegexEq => {
                stmt.push_sql(" AND match(attributes[");
                stmt.push_text_param(&matcher.name, ParamOptions::plain());
                stmt.push_sql("], ");
                stmt.push_text_param(&matcher.value, ParamOptions::plain());
                stmt.push_sql(")");
            }
            MatchOp::RegexNeq => {
                stmt.push_sql(" AND NOT match(attributes[");
                stmt.push_text_param(&matcher.name, ParamOptions::plain());
                stmt.push_sql("], ");
                stmt.push_text_param(&matcher.value, ParamOptions::plain());
                stmt.push_sql(")");
            }
        }
    }

    stmt.push_sql(" ORDER BY time ASC LIMIT 100000");
    stmt
}

/// Map of metric/log label key-value pairs.
pub type LabelMap = BTreeMap<String, String>;
type AggGroupMap = BTreeMap<String, (LabelMap, BTreeMap<i64, Vec<f64>>)>;
type HistogramGroupMap = BTreeMap<String, (LabelMap, BTreeMap<i64, Vec<(f64, f64)>>)>;
type LogStreamMap = BTreeMap<String, (LabelMap, Vec<[String; 2]>)>;

/// A single evaluated time-series sample point.
#[derive(Debug, Clone)]
pub struct SamplePoint {
    /// Timestamp in Unix epoch milliseconds.
    pub ts_ms: i64,
    /// Numeric sample value.
    pub value: f64,
}

/// An evaluated time series with its label set and ordered samples.
#[derive(Debug, Clone)]
pub struct EvalSeries {
    /// Metric/stream labels.
    pub labels: LabelMap,
    /// Ordered sample points.
    pub samples: Vec<SamplePoint>,
}

async fn fetch_selector_series(
    state: &AnalyticsApiState,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    selector: &VectorSelector,
    start_ms: i64,
    end_ms: i64,
) -> Result<Vec<EvalSeries>, ClickHouseError> {
    let eff_start = Utc
        .timestamp_millis_opt(start_ms - selector.offset_ms)
        .single()
        .unwrap_or_else(Utc::now);
    let eff_end = Utc
        .timestamp_millis_opt(end_ms - selector.offset_ms)
        .single()
        .unwrap_or_else(Utc::now);
    let stmt = build_promql_selector_sql(
        state.client.database(),
        project_id,
        service_filter,
        selector,
        eff_start,
        eff_end,
    );
    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;

    let mut grouped: BTreeMap<String, EvalSeries> = BTreeMap::new();
    for row in &rows {
        let name = row.get("name").and_then(Value::as_str).unwrap_or("");
        let ts_ms = row
            .get("time")
            .and_then(Value::as_str)
            .and_then(|s| parse_datetime_str(s).ok())
            .map(|d| d.timestamp_millis())
            .unwrap_or(end_ms);
        let value = row
            .get("value")
            .and_then(|v| {
                v.as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
            .unwrap_or(0.0);

        let mut labels = BTreeMap::new();
        if !name.is_empty() {
            labels.insert("__name__".to_string(), name.to_string());
        }
        if let Some(attrs) = row.get("attributes").and_then(Value::as_object) {
            for (k, v) in attrs {
                if let Some(s) = v.as_str() {
                    labels.insert(k.clone(), s.to_string());
                }
            }
        }
        let key = labels_signature(&labels);
        let entry = grouped.entry(key).or_insert_with(|| EvalSeries {
            labels,
            samples: Vec::new(),
        });
        entry.samples.push(SamplePoint {
            ts_ms: ts_ms + selector.offset_ms,
            value,
        });
    }
    Ok(grouped.into_values().collect())
}

fn labels_signature(labels: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    for (k, v) in labels {
        out.push_str(k);
        out.push('=');
        out.push_str(v);
        out.push('\x1f');
    }
    out
}

/// Evaluates a `PromExpr` at a list of step timestamps `eval_timestamps_ms`.
fn eval_prom_expr<'a>(
    state: &'a AnalyticsApiState,
    project_id: &'a str,
    service_filter: &'a TelemetryServiceFilter,
    expr: &'a PromExpr,
    eval_timestamps_ms: &'a [i64],
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<Vec<EvalSeries>, ClickHouseError>> + Send + 'a>,
> {
    Box::pin(async move {
        let min_ts = eval_timestamps_ms.first().copied().unwrap_or(0);
        let max_ts = eval_timestamps_ms.last().copied().unwrap_or(min_ts);

        match expr {
            PromExpr::Number(n) => Ok(vec![EvalSeries {
                labels: BTreeMap::new(),
                samples: eval_timestamps_ms
                    .iter()
                    .map(|&ts| SamplePoint {
                        ts_ms: ts,
                        value: *n,
                    })
                    .collect(),
            }]),
            PromExpr::String(_) => Err(ClickHouseError::BadQuery(
                "bare string literal cannot be evaluated as a metric vector".to_string(),
            )),
            PromExpr::VectorSelector(sel) => {
                // Default Prometheus 5-minute staleness lookback
                let lookback_ms = 5 * 60_000;
                let raw = fetch_selector_series(
                    state,
                    project_id,
                    service_filter,
                    sel,
                    min_ts - lookback_ms,
                    max_ts,
                )
                .await?;
                let mut result = Vec::new();
                for s in raw {
                    let mut pts = Vec::new();
                    for &ts in eval_timestamps_ms {
                        if let Some(p) = s
                            .samples
                            .iter()
                            .rev()
                            .find(|p| p.ts_ms <= ts && p.ts_ms >= ts - lookback_ms)
                        {
                            pts.push(SamplePoint {
                                ts_ms: ts,
                                value: p.value,
                            });
                        }
                    }
                    if !pts.is_empty() {
                        result.push(EvalSeries {
                            labels: s.labels,
                            samples: pts,
                        });
                    }
                }
                Ok(result)
            }
            PromExpr::MatrixSelector { selector, range_ms } => {
                fetch_selector_series(
                    state,
                    project_id,
                    service_filter,
                    selector,
                    min_ts - range_ms,
                    max_ts,
                )
                .await
            }
            PromExpr::UnaryNeg(inner) => {
                let mut series =
                    eval_prom_expr(state, project_id, service_filter, inner, eval_timestamps_ms)
                        .await?;
                for s in &mut series {
                    for p in &mut s.samples {
                        p.value = -p.value;
                    }
                }
                Ok(series)
            }
            PromExpr::Binary { op, lhs, rhs } => {
                let left =
                    eval_prom_expr(state, project_id, service_filter, lhs, eval_timestamps_ms)
                        .await?;
                let right =
                    eval_prom_expr(state, project_id, service_filter, rhs, eval_timestamps_ms)
                        .await?;
                Ok(eval_binary_op(*op, left, right))
            }
            PromExpr::Aggregation { op, grouping, expr } => {
                let input =
                    eval_prom_expr(state, project_id, service_filter, expr, eval_timestamps_ms)
                        .await?;
                Ok(eval_aggregation(*op, grouping.as_ref(), input))
            }
            PromExpr::Call { name, args } => {
                eval_prom_call(
                    state,
                    project_id,
                    service_filter,
                    name,
                    args,
                    eval_timestamps_ms,
                )
                .await
            }
        }
    })
}

async fn eval_prom_call(
    state: &AnalyticsApiState,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    name: &str,
    args: &[PromExpr],
    eval_timestamps_ms: &[i64],
) -> Result<Vec<EvalSeries>, ClickHouseError> {
    let lower = name.to_ascii_lowercase();
    if lower == "histogram_quantile" {
        if args.len() != 2 {
            return Err(ClickHouseError::BadQuery(
                "histogram_quantile requires 2 arguments (phi, vector)".to_string(),
            ));
        }
        let phi = match args[0] {
            PromExpr::Number(v) => v,
            _ => {
                return Err(ClickHouseError::BadQuery(
                    "histogram_quantile first argument must be a number".to_string(),
                ));
            }
        };
        let input = eval_prom_expr(
            state,
            project_id,
            service_filter,
            &args[1],
            eval_timestamps_ms,
        )
        .await?;
        return Ok(compute_histogram_quantile(phi, input));
    }

    if matches!(
        lower.as_str(),
        "rate"
            | "irate"
            | "increase"
            | "avg_over_time"
            | "sum_over_time"
            | "min_over_time"
            | "max_over_time"
            | "count_over_time"
    ) {
        if args.len() != 1 {
            return Err(ClickHouseError::BadQuery(format!(
                "{name}() requires exactly 1 range-vector argument"
            )));
        }
        let PromExpr::MatrixSelector { selector, range_ms } = &args[0] else {
            return Err(ClickHouseError::BadQuery(format!(
                "{name}() expects a range vector selector such as metric[5m]"
            )));
        };
        let min_ts = eval_timestamps_ms.first().copied().unwrap_or(0);
        let max_ts = eval_timestamps_ms.last().copied().unwrap_or(min_ts);
        let raw = fetch_selector_series(
            state,
            project_id,
            service_filter,
            selector,
            min_ts - range_ms,
            max_ts,
        )
        .await?;

        let mut out = Vec::new();
        for mut s in raw {
            s.labels.remove("__name__");
            let mut pts = Vec::new();
            for &ts in eval_timestamps_ms {
                let window: Vec<&SamplePoint> = s
                    .samples
                    .iter()
                    .filter(|p| p.ts_ms > ts - range_ms && p.ts_ms <= ts)
                    .collect();
                if let Some(val) = compute_range_fn(&lower, &window, *range_ms) {
                    pts.push(SamplePoint {
                        ts_ms: ts,
                        value: val,
                    });
                }
            }
            if !pts.is_empty() {
                out.push(EvalSeries {
                    labels: s.labels,
                    samples: pts,
                });
            }
        }
        return Ok(out);
    }

    if matches!(lower.as_str(), "abs" | "ceil" | "floor" | "round") && args.len() == 1 {
        let mut series = eval_prom_expr(
            state,
            project_id,
            service_filter,
            &args[0],
            eval_timestamps_ms,
        )
        .await?;
        for s in &mut series {
            s.labels.remove("__name__");
            for p in &mut s.samples {
                p.value = match lower.as_str() {
                    "abs" => p.value.abs(),
                    "ceil" => p.value.ceil(),
                    "floor" => p.value.floor(),
                    _ => p.value.round(),
                };
            }
        }
        return Ok(series);
    }

    if matches!(lower.as_str(), "clamp_min" | "clamp_max") && args.len() == 2 {
        let PromExpr::Number(bound) = args[1] else {
            return Err(ClickHouseError::BadQuery(format!(
                "{name}() second argument must be a number"
            )));
        };
        let mut series = eval_prom_expr(
            state,
            project_id,
            service_filter,
            &args[0],
            eval_timestamps_ms,
        )
        .await?;
        for s in &mut series {
            s.labels.remove("__name__");
            for p in &mut s.samples {
                p.value = if lower == "clamp_min" {
                    p.value.max(bound)
                } else {
                    p.value.min(bound)
                };
            }
        }
        return Ok(series);
    }

    if lower == "vector" && args.len() == 1 {
        let PromExpr::Number(v) = args[0] else {
            return Err(ClickHouseError::BadQuery(
                "vector() argument must be a scalar number".to_string(),
            ));
        };
        return Ok(vec![EvalSeries {
            labels: BTreeMap::new(),
            samples: eval_timestamps_ms
                .iter()
                .map(|&ts| SamplePoint {
                    ts_ms: ts,
                    value: v,
                })
                .collect(),
        }]);
    }

    if lower == "scalar" && args.len() == 1 {
        let input = eval_prom_expr(
            state,
            project_id,
            service_filter,
            &args[0],
            eval_timestamps_ms,
        )
        .await?;
        let samples = eval_timestamps_ms
            .iter()
            .map(|&ts| {
                let vals: Vec<f64> = input
                    .iter()
                    .filter_map(|s| s.samples.iter().find(|p| p.ts_ms == ts).map(|p| p.value))
                    .collect();
                let value = if vals.len() == 1 { vals[0] } else { f64::NAN };
                SamplePoint { ts_ms: ts, value }
            })
            .collect();
        return Ok(vec![EvalSeries {
            labels: BTreeMap::new(),
            samples,
        }]);
    }

    Err(ClickHouseError::BadQuery(format!(
        "Unsupported PromQL function: {name}"
    )))
}

fn compute_range_fn(func: &str, window: &[&SamplePoint], range_ms: i64) -> Option<f64> {
    if window.is_empty() {
        return None;
    }
    match func {
        "count_over_time" => Some(window.len() as f64),
        "sum_over_time" => Some(window.iter().map(|p| p.value).sum()),
        "avg_over_time" => Some(window.iter().map(|p| p.value).sum::<f64>() / window.len() as f64),
        "min_over_time" => window.iter().map(|p| p.value).reduce(f64::min),
        "max_over_time" => window.iter().map(|p| p.value).reduce(f64::max),
        "irate" => {
            if window.len() < 2 {
                return None;
            }
            let prev = window[window.len() - 2];
            let last = window[window.len() - 1];
            let dt = (last.ts_ms - prev.ts_ms) as f64 / 1000.0;
            if dt <= 0.0 {
                return None;
            }
            let dv = if last.value >= prev.value {
                last.value - prev.value
            } else {
                last.value
            };
            Some(dv / dt)
        }
        // "rate" and "increase": the call site passes no other name.
        _ => {
            if window.len() < 2 {
                return None;
            }
            // Handle counter resets cleanly across samples
            let mut total_delta = 0.0f64;
            for pair in window.windows(2) {
                let delta = if pair[1].value >= pair[0].value {
                    pair[1].value - pair[0].value
                } else {
                    pair[1].value
                };
                total_delta += delta;
            }
            let first = window[0];
            let last = window[window.len() - 1];
            let dt_secs = (last.ts_ms - first.ts_ms) as f64 / 1000.0;
            if dt_secs <= 0.0 {
                return None;
            }
            if func == "increase" {
                let range_secs = (range_ms as f64 / 1000.0).max(dt_secs);
                Some(total_delta * (range_secs / dt_secs))
            } else {
                Some(total_delta / dt_secs)
            }
        }
    }
}

fn eval_aggregation(
    op: PromAggOp,
    grouping: Option<&Grouping>,
    input: Vec<EvalSeries>,
) -> Vec<EvalSeries> {
    // Group by (group_labels, ts_ms)
    let mut groups: AggGroupMap = BTreeMap::new();
    for series in input {
        let group_labels = project_group_labels(&series.labels, grouping);
        let key = labels_signature(&group_labels);
        let entry = groups
            .entry(key)
            .or_insert_with(|| (group_labels, BTreeMap::new()));
        for pt in series.samples {
            entry.1.entry(pt.ts_ms).or_default().push(pt.value);
        }
    }

    let mut out = Vec::new();
    for (_, (labels, by_ts)) in groups {
        let mut samples = Vec::new();
        for (ts_ms, vals) in by_ts {
            let agg = match op {
                PromAggOp::Sum => vals.iter().sum(),
                PromAggOp::Avg => vals.iter().sum::<f64>() / vals.len() as f64,
                PromAggOp::Min => vals.iter().copied().reduce(f64::min).unwrap_or(0.0),
                PromAggOp::Max => vals.iter().copied().reduce(f64::max).unwrap_or(0.0),
                PromAggOp::Count => vals.len() as f64,
            };
            samples.push(SamplePoint { ts_ms, value: agg });
        }
        out.push(EvalSeries { labels, samples });
    }
    out
}

fn project_group_labels(
    labels: &BTreeMap<String, String>,
    grouping: Option<&Grouping>,
) -> BTreeMap<String, String> {
    match grouping {
        None => BTreeMap::new(),
        Some(Grouping::By(keep)) => labels
            .iter()
            .filter(|(k, _)| keep.iter().any(|allowed| allowed == *k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        Some(Grouping::Without(drop)) => labels
            .iter()
            .filter(|(k, _)| *k != "__name__" && !drop.iter().any(|d| d == *k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    }
}

fn eval_binary_op(op: BinaryOp, left: Vec<EvalSeries>, right: Vec<EvalSeries>) -> Vec<EvalSeries> {
    let apply = |a: f64, b: f64| -> Option<f64> {
        match op {
            BinaryOp::Add => Some(a + b),
            BinaryOp::Sub => Some(a - b),
            BinaryOp::Mul => Some(a * b),
            BinaryOp::Div => Some(a / b),
            BinaryOp::Mod => Some(a % b),
            BinaryOp::Eq => ((a - b).abs() < f64::EPSILON).then_some(a),
            BinaryOp::Neq => ((a - b).abs() >= f64::EPSILON).then_some(a),
            BinaryOp::Gt => (a > b).then_some(a),
            BinaryOp::Gte => (a >= b).then_some(a),
            BinaryOp::Lt => (a < b).then_some(a),
            BinaryOp::Lte => (a <= b).then_some(a),
        }
    };

    // Scalar right-hand side
    if right.len() == 1 && right[0].labels.is_empty() {
        let rhs_map: BTreeMap<i64, f64> = right[0]
            .samples
            .iter()
            .map(|p| (p.ts_ms, p.value))
            .collect();
        return left
            .into_iter()
            .filter_map(|mut s| {
                s.labels.remove("__name__");
                let pts: Vec<SamplePoint> = s
                    .samples
                    .into_iter()
                    .filter_map(|p| {
                        let rv = rhs_map.get(&p.ts_ms).copied()?;
                        apply(p.value, rv).map(|v| SamplePoint {
                            ts_ms: p.ts_ms,
                            value: v,
                        })
                    })
                    .collect();
                (!pts.is_empty()).then_some(EvalSeries {
                    labels: s.labels,
                    samples: pts,
                })
            })
            .collect();
    }

    // Vector-to-vector matching on label set (ignoring __name__)
    let mut rhs_index: BTreeMap<String, BTreeMap<i64, f64>> = BTreeMap::new();
    for mut s in right {
        s.labels.remove("__name__");
        let sig = labels_signature(&s.labels);
        rhs_index.insert(
            sig,
            s.samples.into_iter().map(|p| (p.ts_ms, p.value)).collect(),
        );
    }

    left.into_iter()
        .filter_map(|mut s| {
            s.labels.remove("__name__");
            let sig = labels_signature(&s.labels);
            let rhs_pts = rhs_index.get(&sig)?;
            let pts: Vec<SamplePoint> = s
                .samples
                .into_iter()
                .filter_map(|p| {
                    let rv = rhs_pts.get(&p.ts_ms).copied()?;
                    apply(p.value, rv).map(|v| SamplePoint {
                        ts_ms: p.ts_ms,
                        value: v,
                    })
                })
                .collect();
            (!pts.is_empty()).then_some(EvalSeries {
                labels: s.labels,
                samples: pts,
            })
        })
        .collect()
}

/// Prometheus `histogram_quantile(phi, vector)` bucket interpolation over `le`.
pub fn compute_histogram_quantile(phi: f64, input: Vec<EvalSeries>) -> Vec<EvalSeries> {
    let mut groups: HistogramGroupMap = BTreeMap::new();

    for mut series in input {
        let Some(le_str) = series.labels.remove("le") else {
            continue;
        };
        let bound = match le_str.as_str() {
            "+Inf" | "Inf" => f64::INFINITY,
            other => match other.parse::<f64>() {
                Ok(v) => v,
                Err(_) => continue,
            },
        };
        series.labels.remove("__name__");
        let sig = labels_signature(&series.labels);
        let entry = groups
            .entry(sig)
            .or_insert_with(|| (series.labels, BTreeMap::new()));
        for pt in series.samples {
            entry.1.entry(pt.ts_ms).or_default().push((bound, pt.value));
        }
    }

    let mut out = Vec::new();
    for (_, (labels, by_ts)) in groups {
        let mut samples = Vec::new();
        for (ts_ms, mut buckets) in by_ts {
            buckets.sort_by(|a, b| a.0.total_cmp(&b.0));
            if let Some(q) = interpolate_buckets(phi, &buckets) {
                samples.push(SamplePoint { ts_ms, value: q });
            }
        }
        if !samples.is_empty() {
            out.push(EvalSeries { labels, samples });
        }
    }
    out
}

fn interpolate_buckets(phi: f64, buckets: &[(f64, f64)]) -> Option<f64> {
    if phi.is_nan() {
        return Some(f64::NAN);
    }
    if phi < 0.0 {
        return Some(f64::NEG_INFINITY);
    }
    if phi > 1.0 {
        return Some(f64::INFINITY);
    }
    if buckets.len() < 2 {
        return None;
    }
    let total = buckets.last()?.1;
    if total <= 0.0 {
        return None;
    }
    let rank = phi * total;
    for (idx, &(upper, count)) in buckets.iter().enumerate() {
        if count >= rank {
            if upper.is_infinite() {
                return (idx > 0).then(|| buckets[idx - 1].0);
            }
            let (lower, prev_count) = if idx == 0 {
                (0.0, 0.0)
            } else {
                buckets[idx - 1]
            };
            let bucket_count = count - prev_count;
            if bucket_count <= 0.0 {
                return Some(lower);
            }
            return Some(lower + (upper - lower) * ((rank - prev_count) / bucket_count));
        }
    }
    buckets.last().map(|b| b.0)
}

// ============================================================================
// 3. Prometheus HTTP API v1 Handlers
// ============================================================================

fn prom_success(data: Value) -> Response {
    (
        StatusCode::OK,
        Json(json!({ "status": "success", "data": data })),
    )
        .into_response()
}

fn prom_error(status: StatusCode, error_type: &str, msg: &str) -> Response {
    (
        status,
        Json(json!({ "status": "error", "errorType": error_type, "error": msg })),
    )
        .into_response()
}

fn parse_prom_time_ms(raw: Option<&String>, default_ms: i64) -> Result<i64, String> {
    let Some(s) = raw.map(|v| v.trim()).filter(|v| !v.is_empty()) else {
        return Ok(default_ms);
    };
    if let Ok(secs) = s.parse::<f64>() {
        if secs.is_finite() {
            return Ok((secs * 1000.0).round() as i64);
        }
    }
    parse_datetime_str(s)
        .map(|d| d.timestamp_millis())
        .map_err(|_| format!("invalid timestamp {s:?}"))
}

/// What Node's Prometheus and Loki handlers tell a master admin whose request
/// names no project.
const NO_PROJECT: &str = "This request names no project. Use a project API key, or send the project's ID in the ProjectID header.";

/// The project a Prometheus or Loki read names, and the services the caller
/// may read in it. A caller is refused as Node's route guard and handler
/// refuse it, in OneUptime's error envelope (`{"message": ...}`), not the
/// API's: Node passes those refusals on to its error handler.
fn authorize_compatible_read(
    headers: &RequestCaller,
    table: &str,
) -> Result<(String, TelemetryServiceFilter), Response> {
    let (project_id, scope) =
        authorize_guarded_read(headers, table, NO_PROJECT).map_err(IntoResponse::into_response)?;
    Ok((project_id, scope.to_service_filter(None, None)))
}

fn authorize_prom_caller(
    headers: &RequestCaller,
) -> Result<(String, TelemetryServiceFilter), Response> {
    authorize_compatible_read(headers, "MetricItemV3")
}

fn format_prom_value(v: f64) -> String {
    if v.is_nan() {
        "NaN".to_string()
    } else if v.is_infinite() {
        if v.is_sign_positive() {
            "+Inf".to_string()
        } else {
            "-Inf".to_string()
        }
    } else {
        v.to_string()
    }
}

fn decode_form_component(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (
                    (bytes[i + 1] as char).to_digit(16),
                    (bytes[i + 2] as char).to_digit(16),
                ) {
                    out.push(((hi << 4) | lo) as u8);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A request's parameters: the query string's, then the body's, a JSON object
/// or a form, over them, as Node's `readParams` spreads the body over the
/// query. Within the body the first of a repeated name is kept.
fn merge_query_and_body_params(
    mut params: BTreeMap<String, String>,
    body: &Bytes,
) -> BTreeMap<String, String> {
    params.extend(read_body_params(body));
    params
}

fn read_body_params(body: &Bytes) -> BTreeMap<String, String> {
    let mut params = BTreeMap::new();
    if body.is_empty() {
        return params;
    }
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim();
    if trimmed.starts_with('{') {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) {
            for (k, v) in map {
                let s = match v {
                    Value::String(s) => s,
                    Value::Number(n) => n.to_string(),
                    Value::Bool(b) => b.to_string(),
                    _ => continue,
                };
                params.entry(k).or_insert(s);
            }
        }
        return params;
    }
    for pair in trimmed.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (raw_k, raw_v) = pair.split_once('=').unwrap_or((pair, ""));
        let k = decode_form_component(raw_k);
        let v = decode_form_component(raw_v);
        params.entry(k).or_insert(v);
    }
    params
}

async fn prom_query(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    AxumQuery(query_params): AxumQuery<BTreeMap<String, String>>,
    body: Bytes,
) -> Response {
    let params = merge_query_and_body_params(query_params, &body);
    let (project_id, filter) = match authorize_prom_caller(&headers) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(query_str) = params
        .get("query")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    else {
        return prom_error(
            StatusCode::BAD_REQUEST,
            "bad_data",
            "query parameter is required",
        );
    };
    let now_ms = Utc::now().timestamp_millis();
    let eval_ms = match parse_prom_time_ms(params.get("time"), now_ms) {
        Ok(t) => t,
        Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
    };
    let expr = match parse_promql(query_str) {
        Ok(e) => e,
        Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
    };
    let series = match eval_prom_expr(&state, &project_id, &filter, &expr, &[eval_ms]).await {
        Ok(s) => s,
        Err(e) if e.is_timeout() => {
            return prom_error(StatusCode::GATEWAY_TIMEOUT, "timeout", &e.to_string());
        }
        Err(ClickHouseError::BadQuery(m)) => {
            return prom_error(StatusCode::BAD_REQUEST, "bad_data", &m);
        }
        Err(e) => {
            return prom_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "execution",
                &e.to_string(),
            )
        }
    };

    let result: Vec<Value> = series
        .into_iter()
        .filter_map(|s| {
            let pt = s.samples.first()?;
            Some(json!({
                "metric": s.labels,
                "value": [pt.ts_ms as f64 / 1000.0, format_prom_value(pt.value)],
            }))
        })
        .collect();
    prom_success(json!({ "resultType": "vector", "result": result }))
}

async fn prom_query_range(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    AxumQuery(query_params): AxumQuery<BTreeMap<String, String>>,
    body: Bytes,
) -> Response {
    let params = merge_query_and_body_params(query_params, &body);
    let (project_id, filter) = match authorize_prom_caller(&headers) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(query_str) = params
        .get("query")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    else {
        return prom_error(
            StatusCode::BAD_REQUEST,
            "bad_data",
            "query parameter is required",
        );
    };
    let now_ms = Utc::now().timestamp_millis();
    let start_ms = match parse_prom_time_ms(params.get("start"), now_ms - 3_600_000) {
        Ok(t) => t,
        Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
    };
    let end_ms = match parse_prom_time_ms(params.get("end"), now_ms) {
        Ok(t) => t,
        Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
    };
    if end_ms < start_ms {
        return prom_error(
            StatusCode::BAD_REQUEST,
            "bad_data",
            "end timestamp must not be before start timestamp",
        );
    }
    let step_ms = match params.get("step").map(|s| parse_duration_ms(s)).transpose() {
        Ok(Some(ms)) if ms > 0 => ms,
        Ok(None) => 60_000,
        _ => {
            return prom_error(
                StatusCode::BAD_REQUEST,
                "bad_data",
                "invalid step parameter",
            )
        }
    };

    let mut timestamps = Vec::new();
    let mut cur = start_ms;
    while cur <= end_ms && timestamps.len() < 11_000 {
        timestamps.push(cur);
        cur = cur.saturating_add(step_ms);
    }

    let expr = match parse_promql(query_str) {
        Ok(e) => e,
        Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
    };
    let series = match eval_prom_expr(&state, &project_id, &filter, &expr, &timestamps).await {
        Ok(s) => s,
        Err(e) if e.is_timeout() => {
            return prom_error(StatusCode::GATEWAY_TIMEOUT, "timeout", &e.to_string());
        }
        Err(ClickHouseError::BadQuery(m)) => {
            return prom_error(StatusCode::BAD_REQUEST, "bad_data", &m);
        }
        Err(e) => {
            return prom_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "execution",
                &e.to_string(),
            )
        }
    };

    let result: Vec<Value> = series
        .into_iter()
        .map(|s| {
            let values: Vec<Value> = s
                .samples
                .into_iter()
                .map(|p| json!([p.ts_ms as f64 / 1000.0, format_prom_value(p.value)]))
                .collect();
            json!({ "metric": s.labels, "values": values })
        })
        .collect();
    prom_success(json!({ "resultType": "matrix", "result": result }))
}

async fn prom_series(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    AxumQuery(query_params): AxumQuery<BTreeMap<String, String>>,
    body: Bytes,
) -> Response {
    let params = merge_query_and_body_params(query_params, &body);
    let (project_id, filter) = match authorize_prom_caller(&headers) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(match_str) = params
        .get("match[]")
        .or_else(|| params.get("match"))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    else {
        return prom_error(
            StatusCode::BAD_REQUEST,
            "bad_data",
            "Send at least one match[] selector, such as match[]=up{job=\"api\"}.",
        );
    };
    let selector = match parse_promql(match_str) {
        Ok(PromExpr::VectorSelector(sel)) => sel,
        _ => {
            return prom_error(
                StatusCode::BAD_REQUEST,
                "bad_data",
                "match[] must be a valid series selector",
            );
        }
    };
    let now_ms = Utc::now().timestamp_millis();
    let start_ms =
        parse_prom_time_ms(params.get("start"), now_ms - 3_600_000).unwrap_or(now_ms - 3_600_000);
    let end_ms = parse_prom_time_ms(params.get("end"), now_ms).unwrap_or(now_ms);

    match fetch_selector_series(&state, &project_id, &filter, &selector, start_ms, end_ms).await {
        Ok(series) => {
            let label_sets: Vec<BTreeMap<String, String>> =
                series.into_iter().map(|s| s.labels).collect();
            prom_success(json!(label_sets))
        }
        Err(e) => prom_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "execution",
            &e.to_string(),
        ),
    }
}

async fn prom_labels(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
) -> Response {
    let (project_id, filter) = match authorize_prom_caller(&headers) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let mut stmt = Statement::from_sql("SELECT DISTINCT arrayJoin(attributeKeys) AS label FROM ");
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".MetricItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND retentionDate >= now()");
    filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" ORDER BY label ASC LIMIT 10000");

    match state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await
    {
        Ok(rows) => {
            let mut labels: BTreeSet<String> = BTreeSet::new();
            labels.insert("__name__".to_string());
            for r in rows {
                if let Some(s) = r.get("label").and_then(Value::as_str) {
                    labels.insert(s.to_string());
                }
            }
            prom_success(json!(labels.into_iter().collect::<Vec<_>>()))
        }
        Err(e) => prom_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "execution",
            &e.to_string(),
        ),
    }
}

async fn prom_label_values(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Path(label_name): Path<String>,
) -> Response {
    let (project_id, filter) = match authorize_prom_caller(&headers) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let mut stmt = Statement::new();
    if label_name == "__name__" {
        stmt.push_sql("SELECT DISTINCT name AS val FROM ");
    } else {
        stmt.push_sql("SELECT DISTINCT attributes[");
        stmt.push_text_param(&label_name, ParamOptions::plain());
        stmt.push_sql("] AS val FROM ");
    }
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".MetricItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND retentionDate >= now()");
    if label_name != "__name__" {
        stmt.push_sql(" AND mapContains(attributes, ");
        stmt.push_text_param(&label_name, ParamOptions::plain());
        stmt.push_sql(")");
    }
    filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" ORDER BY val ASC LIMIT 10000");

    match state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await
    {
        Ok(rows) => {
            let vals: Vec<String> = rows
                .into_iter()
                .filter_map(|r| {
                    r.get("val")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                })
                .collect();
            prom_success(json!(vals))
        }
        Err(e) => prom_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "execution",
            &e.to_string(),
        ),
    }
}

async fn prom_query_exemplars(headers: RequestCaller) -> Response {
    if let Err(resp) = authorize_prom_caller(&headers) {
        return resp;
    }
    prom_success(json!([]))
}

/// Each metric's type, from the points ClickHouse holds.
///
/// Node answers `/metadata` from its metric catalog in Postgres
/// (`listPromQLMetricMetadata`): help from each metric type's description,
/// Prometheus' unit and family name, and "counter" or "unknown" from
/// whether the metric is monotonic. This crate does not read Postgres, and
/// the metric table holds no description or unit, so help and unit are
/// empty here and the names and types are the table's. Porting the catalog
/// is follow-up work.
async fn prom_metadata(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    AxumQuery(params): AxumQuery<BTreeMap<String, String>>,
) -> Response {
    let (project_id, filter) = match authorize_prom_caller(&headers) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let mut stmt = Statement::from_sql("SELECT name, any(metricPointType) AS pointType FROM ");
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".MetricItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND retentionDate >= now()");
    if let Some(m) = params.get("metric").filter(|s| !s.is_empty()) {
        stmt.push_sql(" AND name = ");
        stmt.push_text_param(m, ParamOptions::plain());
    }
    filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" GROUP BY name LIMIT 1000");

    match state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await
    {
        Ok(rows) => {
            let mut meta = Map::new();
            for row in rows {
                if let Some(name) = row.get("name").and_then(Value::as_str) {
                    let mtype = match row.get("pointType").and_then(Value::as_str).unwrap_or("") {
                        "Sum" => "counter",
                        "Histogram" | "ExponentialHistogram" => "histogram",
                        "Summary" => "summary",
                        _ => "gauge",
                    };
                    meta.insert(
                        name.to_string(),
                        json!([{
                            "type": mtype,
                            "help": "",
                            "unit": "",
                        }]),
                    );
                }
            }
            prom_success(Value::Object(meta))
        }
        Err(e) => prom_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "execution",
            &e.to_string(),
        ),
    }
}

async fn prom_buildinfo(headers: RequestCaller) -> Response {
    if let Err(resp) = authorize_prom_caller(&headers) {
        return resp;
    }
    prom_success(json!({
        "version": "3.0.0",
        "revision": "oneuptime",
        "branch": "",
        "buildUser": "",
        "buildDate": "",
        "goVersion": "",
    }))
}

async fn prom_rules(headers: RequestCaller) -> Response {
    if let Err(resp) = authorize_prom_caller(&headers) {
        return resp;
    }
    prom_success(json!({ "groups": [] }))
}

async fn prom_alerts(headers: RequestCaller) -> Response {
    if let Err(resp) = authorize_prom_caller(&headers) {
        return resp;
    }
    prom_success(json!({ "alerts": [] }))
}

// ============================================================================
// 4. LogQL Parser, ClickHouse Translator & Loki HTTP API v1 Handlers
// ============================================================================

/// LogQL line filter operator (`|=`, `!=`, `|~`, `!~`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineFilterOp {
    /// `|=` (contains substring)
    Contains,
    /// `!=` (does not contain substring)
    NotContains,
    /// `|~` (matches regex)
    Regex,
    /// `!~` (does not match regex)
    NotRegex,
}

/// One LogQL line filter stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineFilter {
    /// Filter operator.
    pub op: LineFilterOp,
    /// Pattern text.
    pub pattern: String,
}

/// A parsed LogQL log-stream pipeline (`{k="v"} |= "err" != "health"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogPipeline {
    /// Stream label matchers.
    pub matchers: Vec<LabelMatcher>,
    /// Ordered line filters.
    pub line_filters: Vec<LineFilter>,
}

/// Supported LogQL metric range functions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogMetricFn {
    /// `rate(log_pipeline[5m])`
    Rate,
    /// `count_over_time(log_pipeline[5m])`
    CountOverTime,
}

/// Top-level parsed LogQL query (either raw log stream lines or a metric query).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogQLExpr {
    /// Log lines query (`{service="api"} |= "error"`).
    Logs(LogPipeline),
    /// Metric query (`rate({service="api"} |= "error" [5m])` or `sum by (level) (count_over_time(...))`).
    Metric {
        /// Optional outer aggregation (`sum`/`avg`/`min`/`max`/`count`).
        outer_agg: Option<(PromAggOp, Option<Grouping>)>,
        /// Range function (`rate` or `count_over_time`).
        func: LogMetricFn,
        /// Underlying log stream pipeline.
        pipeline: LogPipeline,
        /// Range duration in milliseconds.
        range_ms: i64,
    },
}

/// Parses a LogQL query string into a `LogQLExpr`.
pub fn parse_logql(input: &str) -> Result<LogQLExpr, String> {
    let mut p = PromParser::new(input);
    p.skip_ws();
    if p.peek_char() == Some('{') {
        let pipeline = parse_log_pipeline(&mut p)?;
        p.skip_ws();
        if !p.is_eof() {
            return Err(format!("unexpected trailing LogQL input: {:?}", p.rest()));
        }
        return Ok(LogQLExpr::Logs(pipeline));
    }

    let first_ident = p.parse_ident()?;
    if let Some(agg_op) = parse_agg_op(&first_ident) {
        let mut grouping = p.try_parse_grouping()?;
        if !p.consume_str("(") {
            return Err("expected '(' after LogQL aggregation".to_string());
        }
        let inner_fn = p.parse_ident()?;
        let (func, pipeline, range_ms) = parse_log_metric_call(&mut p, &inner_fn)?;
        if !p.consume_str(")") {
            return Err("expected ')' closing LogQL aggregation".to_string());
        }
        if grouping.is_none() {
            grouping = p.try_parse_grouping()?;
        }
        p.skip_ws();
        if !p.is_eof() {
            return Err(format!("unexpected trailing LogQL input: {:?}", p.rest()));
        }
        return Ok(LogQLExpr::Metric {
            outer_agg: Some((agg_op, grouping)),
            func,
            pipeline,
            range_ms,
        });
    }

    let (func, pipeline, range_ms) = parse_log_metric_call(&mut p, &first_ident)?;
    p.skip_ws();
    if !p.is_eof() {
        return Err(format!("unexpected trailing LogQL input: {:?}", p.rest()));
    }
    Ok(LogQLExpr::Metric {
        outer_agg: None,
        func,
        pipeline,
        range_ms,
    })
}

fn parse_log_metric_call(
    p: &mut PromParser<'_>,
    func_name: &str,
) -> Result<(LogMetricFn, LogPipeline, i64), String> {
    let func = match func_name.to_ascii_lowercase().as_str() {
        "rate" => LogMetricFn::Rate,
        "count_over_time" => LogMetricFn::CountOverTime,
        other => return Err(format!("unsupported LogQL function: {other}")),
    };
    if !p.consume_str("(") {
        return Err(format!("expected '(' after {func_name}"));
    }
    let pipeline = parse_log_pipeline(p)?;
    if !p.consume_str("[") {
        return Err(format!("expected '[<range>]' inside {func_name}(...)"));
    }
    let dur_start = p.pos;
    while let Some(ch) = p.rest().chars().next() {
        if ch == ']' {
            break;
        }
        p.pos += ch.len_utf8();
    }
    let dur_str = &p.src[dur_start..p.pos];
    if !p.consume_str("]") {
        return Err("unclosed '[' in LogQL range".to_string());
    }
    let range_ms = parse_duration_ms(dur_str)?;
    if !p.consume_str(")") {
        return Err(format!("expected ')' closing {func_name}"));
    }
    Ok((func, pipeline, range_ms))
}

fn parse_log_pipeline(p: &mut PromParser<'_>) -> Result<LogPipeline, String> {
    let matchers = p.parse_label_matchers()?;
    let mut line_filters = Vec::new();
    loop {
        p.skip_ws();
        let op = if p.consume_str("|=") {
            LineFilterOp::Contains
        } else if p.consume_str("!=") {
            LineFilterOp::NotContains
        } else if p.consume_str("|~") {
            LineFilterOp::Regex
        } else if p.consume_str("!~") {
            LineFilterOp::NotRegex
        } else {
            break;
        };
        let pattern = p.parse_quoted_string()?;
        line_filters.push(LineFilter { op, pattern });
    }
    Ok(LogPipeline {
        matchers,
        line_filters,
    })
}

/// Builds a parameterized ClickHouse `WHERE` filter over `LogItemV3` for a LogQL pipeline.
pub fn build_logql_where_sql(
    stmt: &mut Statement,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    pipeline: &LogPipeline,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) {
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
    stmt.push_sql(" AND retentionDate >= now()");
    service_filter.append_to_statement(stmt, "primaryEntityId");

    for matcher in &pipeline.matchers {
        let is_level = matches!(
            matcher.name.as_str(),
            "detected_level" | "level" | "severity"
        );
        if is_level {
            match matcher.op {
                MatchOp::Eq => {
                    stmt.push_sql(" AND lowerUTF8(coalesce(severityText, '')) = lowerUTF8(");
                    stmt.push_text_param(&matcher.value, ParamOptions::plain());
                    stmt.push_sql(")");
                }
                MatchOp::Neq => {
                    stmt.push_sql(" AND lowerUTF8(coalesce(severityText, '')) != lowerUTF8(");
                    stmt.push_text_param(&matcher.value, ParamOptions::plain());
                    stmt.push_sql(")");
                }
                MatchOp::RegexEq => {
                    stmt.push_sql(" AND match(coalesce(severityText, ''), ");
                    stmt.push_text_param(&matcher.value, ParamOptions::plain());
                    stmt.push_sql(")");
                }
                MatchOp::RegexNeq => {
                    stmt.push_sql(" AND NOT match(coalesce(severityText, ''), ");
                    stmt.push_text_param(&matcher.value, ParamOptions::plain());
                    stmt.push_sql(")");
                }
            }
            continue;
        }
        match matcher.op {
            MatchOp::Eq => {
                stmt.push_sql(" AND attributes[");
                stmt.push_text_param(&matcher.name, ParamOptions::plain());
                stmt.push_sql("] = ");
                stmt.push_text_param(&matcher.value, ParamOptions::plain());
            }
            MatchOp::Neq => {
                stmt.push_sql(" AND attributes[");
                stmt.push_text_param(&matcher.name, ParamOptions::plain());
                stmt.push_sql("] != ");
                stmt.push_text_param(&matcher.value, ParamOptions::plain());
            }
            MatchOp::RegexEq => {
                stmt.push_sql(" AND match(attributes[");
                stmt.push_text_param(&matcher.name, ParamOptions::plain());
                stmt.push_sql("], ");
                stmt.push_text_param(&matcher.value, ParamOptions::plain());
                stmt.push_sql(")");
            }
            MatchOp::RegexNeq => {
                stmt.push_sql(" AND NOT match(attributes[");
                stmt.push_text_param(&matcher.name, ParamOptions::plain());
                stmt.push_sql("], ");
                stmt.push_text_param(&matcher.value, ParamOptions::plain());
                stmt.push_sql(")");
            }
        }
    }

    for lf in &pipeline.line_filters {
        match lf.op {
            LineFilterOp::Contains => {
                stmt.push_sql(" AND coalesce(body, '') ILIKE ");
                stmt.push_text_param(
                    &format!("%{}%", escape_ilike_pattern(&lf.pattern)),
                    ParamOptions::plain(),
                );
            }
            LineFilterOp::NotContains => {
                stmt.push_sql(" AND NOT (coalesce(body, '') ILIKE ");
                stmt.push_text_param(
                    &format!("%{}%", escape_ilike_pattern(&lf.pattern)),
                    ParamOptions::plain(),
                );
                stmt.push_sql(")");
            }
            LineFilterOp::Regex => {
                stmt.push_sql(" AND match(coalesce(body, ''), ");
                stmt.push_text_param(&lf.pattern, ParamOptions::plain());
                stmt.push_sql(")");
            }
            LineFilterOp::NotRegex => {
                stmt.push_sql(" AND NOT match(coalesce(body, ''), ");
                stmt.push_text_param(&lf.pattern, ParamOptions::plain());
                stmt.push_sql(")");
            }
        }
    }
}

fn loki_text_error(status: StatusCode, msg: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        format!("{msg}\n"),
    )
        .into_response()
}

fn authorize_loki_caller(
    headers: &RequestCaller,
) -> Result<(String, TelemetryServiceFilter), Response> {
    authorize_compatible_read(headers, "LogItemV3")
}

fn parse_loki_time_ns(raw: Option<&String>, default_ns: i128) -> Result<i128, String> {
    let Some(s) = raw.map(|v| v.trim()).filter(|v| !v.is_empty()) else {
        return Ok(default_ns);
    };
    if let Ok(int_val) = s.parse::<i128>() {
        return Ok(if s.len() <= 10 {
            int_val * 1_000_000_000
        } else {
            int_val
        });
    }
    if let Ok(secs) = s.parse::<f64>() {
        if secs.is_finite() {
            return Ok((secs * 1_000_000_000.0).round() as i128);
        }
    }
    parse_datetime_str(s)
        .map(|dt| i128::from(dt.timestamp_nanos_opt().unwrap_or(0)))
        .map_err(|_| format!("could not parse Loki timestamp {s:?}"))
}

fn ns_to_utc(ns: i128) -> DateTime<Utc> {
    let secs = (ns / 1_000_000_000) as i64;
    let nanos = (ns % 1_000_000_000).unsigned_abs() as u32;
    Utc.timestamp_opt(secs, nanos)
        .single()
        .unwrap_or_else(Utc::now)
}

async fn loki_query(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    AxumQuery(query_params): AxumQuery<BTreeMap<String, String>>,
    body: Bytes,
) -> Response {
    let params = merge_query_and_body_params(query_params, &body);
    let (project_id, filter) = match authorize_loki_caller(&headers) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(query_str) = params
        .get("query")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    else {
        return loki_text_error(StatusCode::BAD_REQUEST, "query parameter is required");
    };
    let parsed = match parse_logql(query_str) {
        Ok(q) => q,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };
    let now_ns = i128::from(Utc::now().timestamp_millis()) * 1_000_000;
    let eval_ns = match parse_loki_time_ns(params.get("time"), now_ns) {
        Ok(t) => t,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };

    match parsed {
        LogQLExpr::Logs(_) => loki_text_error(
            StatusCode::BAD_REQUEST,
            "log queries are only supported on /query_range; use rate() or count_over_time() for /query",
        ),
        LogQLExpr::Metric {
            outer_agg,
            func,
            pipeline,
            range_ms,
        } => {
            let start = ns_to_utc(eval_ns - i128::from(range_ms) * 1_000_000);
            let end = ns_to_utc(eval_ns);
            run_loki_metric_query(
                &state,
                &project_id,
                &filter,
                &pipeline,
                func,
                outer_agg.as_ref(),
                start,
                end,
                range_ms,
                false,
            )
            .await
        }
    }
}

async fn loki_query_range(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    AxumQuery(query_params): AxumQuery<BTreeMap<String, String>>,
    body: Bytes,
) -> Response {
    let params = merge_query_and_body_params(query_params, &body);
    let (project_id, filter) = match authorize_loki_caller(&headers) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(query_str) = params
        .get("query")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    else {
        return loki_text_error(StatusCode::BAD_REQUEST, "query parameter is required");
    };
    let parsed = match parse_logql(query_str) {
        Ok(q) => q,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };

    let now_ns = i128::from(Utc::now().timestamp_millis()) * 1_000_000;
    let end_ns = match parse_loki_time_ns(params.get("end"), now_ns) {
        Ok(t) => t,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };
    let start_ns = match parse_loki_time_ns(params.get("start"), end_ns - 3_600_000_000_000) {
        Ok(t) => t,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };
    let start = ns_to_utc(start_ns);
    let end = ns_to_utc(end_ns);

    match parsed {
        LogQLExpr::Logs(pipeline) => {
            let limit = params
                .get("limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(LOKI_DEFAULT_LIMIT)
                .clamp(1, LOKI_MAX_LIMIT);
            let forward = params
                .get("direction")
                .is_some_and(|d| d.eq_ignore_ascii_case("forward"));
            let order = if forward { "ASC" } else { "DESC" };

            let mut stmt = Statement::from_sql(
                "SELECT time, timeUnixNano, severityText, body, attributes FROM ",
            );
            stmt.push_identifier(state.client.database());
            stmt.push_sql(".LogItemV3");
            build_logql_where_sql(&mut stmt, &project_id, &filter, &pipeline, start, end);
            stmt.push_sql(&format!(" ORDER BY time {order} LIMIT {limit}"));

            let rows = match state
                .client
                .query_statement_json_values(&stmt, &QuerySettings::interactive())
                .await
            {
                Ok(r) => r,
                Err(e) if e.is_timeout() => {
                    return loki_text_error(StatusCode::GATEWAY_TIMEOUT, "Request timed out");
                }
                Err(e) => {
                    return loki_text_error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
                }
            };

            let mut streams: LogStreamMap = BTreeMap::new();
            for row in &rows {
                let mut stream_labels = BTreeMap::new();
                if let Some(sev) = row.get("severityText").and_then(Value::as_str) {
                    if !sev.is_empty() {
                        stream_labels.insert("detected_level".to_string(), sev.to_lowercase());
                    }
                }
                if let Some(attrs) = row.get("attributes").and_then(Value::as_object) {
                    for (k, v) in attrs {
                        if let Some(s) = v.as_str() {
                            stream_labels.insert(k.clone(), s.to_string());
                        }
                    }
                }
                let ts_ns = row
                    .get("timeUnixNano")
                    .and_then(|v| {
                        v.as_str()
                            .map(ToString::to_string)
                            .or_else(|| v.as_u64().map(|n| n.to_string()))
                    })
                    .unwrap_or_else(|| end_ns.to_string());
                let body = row
                    .get("body")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let sig = labels_signature(&stream_labels);
                streams
                    .entry(sig)
                    .or_insert_with(|| (stream_labels, Vec::new()))
                    .1
                    .push([ts_ns, body]);
            }

            let result: Vec<Value> = streams
                .into_values()
                .map(|(labels, values)| json!({ "stream": labels, "values": values }))
                .collect();
            (
                StatusCode::OK,
                Json(json!({ "status": "success", "data": { "resultType": "streams", "result": result } })),
            )
                .into_response()
        }
        LogQLExpr::Metric {
            outer_agg,
            func,
            pipeline,
            range_ms,
        } => {
            run_loki_metric_query(
                &state,
                &project_id,
                &filter,
                &pipeline,
                func,
                outer_agg.as_ref(),
                start,
                end,
                range_ms,
                true,
            )
            .await
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_loki_metric_query(
    state: &AnalyticsApiState,
    project_id: &str,
    filter: &TelemetryServiceFilter,
    pipeline: &LogPipeline,
    func: LogMetricFn,
    outer_agg: Option<&(PromAggOp, Option<Grouping>)>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    range_ms: i64,
    as_matrix: bool,
) -> Response {
    let bucket_secs = ((range_ms / 1000).max(1)) as u64;
    let mut stmt = Statement::from_sql(format!(
        "SELECT toStartOfInterval(time, INTERVAL {bucket_secs} SECOND) AS bucket, \
        lowerUTF8(coalesce(severityText, '')) AS detected_level, count() AS cnt FROM "
    ));
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".LogItemV3");
    build_logql_where_sql(&mut stmt, project_id, filter, pipeline, start, end);
    stmt.push_sql(" GROUP BY bucket, detected_level ORDER BY bucket ASC LIMIT 10000");

    let rows = match state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await
    {
        Ok(r) => r,
        Err(e) if e.is_timeout() => {
            return loki_text_error(StatusCode::GATEWAY_TIMEOUT, "Request timed out");
        }
        Err(e) => return loki_text_error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };

    let range_secs = (range_ms as f64 / 1000.0).max(1.0);
    let mut series_map: BTreeMap<String, EvalSeries> = BTreeMap::new();
    for row in &rows {
        let level = row
            .get("detected_level")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let ts_ms = row
            .get("bucket")
            .and_then(Value::as_str)
            .and_then(|s| parse_datetime_str(s).ok())
            .map(|d| d.timestamp_millis())
            .unwrap_or_else(|| end.timestamp_millis());
        let cnt = row
            .get("cnt")
            .and_then(|v| {
                v.as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
            .unwrap_or(0.0);
        let value = match func {
            LogMetricFn::CountOverTime => cnt,
            LogMetricFn::Rate => cnt / range_secs,
        };
        let mut labels = BTreeMap::new();
        if !level.is_empty() {
            labels.insert("detected_level".to_string(), level);
        }
        let sig = labels_signature(&labels);
        series_map
            .entry(sig)
            .or_insert_with(|| EvalSeries {
                labels,
                samples: Vec::new(),
            })
            .samples
            .push(SamplePoint { ts_ms, value });
    }

    let mut series: Vec<EvalSeries> = series_map.into_values().collect();
    if let Some((agg_op, grouping)) = outer_agg {
        series = eval_aggregation(*agg_op, grouping.as_ref(), series);
    }

    if as_matrix {
        let result: Vec<Value> = series
            .into_iter()
            .map(|s| {
                let values: Vec<Value> = s
                    .samples
                    .into_iter()
                    .map(|p| json!([p.ts_ms as f64 / 1000.0, format_prom_value(p.value)]))
                    .collect();
                json!({ "metric": s.labels, "values": values })
            })
            .collect();
        (
            StatusCode::OK,
            Json(json!({ "status": "success", "data": { "resultType": "matrix", "result": result } })),
        )
            .into_response()
    } else {
        let result: Vec<Value> = series
            .into_iter()
            .filter_map(|s| {
                let pt = s.samples.last()?;
                Some(json!({
                    "metric": s.labels,
                    "value": [pt.ts_ms as f64 / 1000.0, format_prom_value(pt.value)],
                }))
            })
            .collect();
        (
            StatusCode::OK,
            Json(json!({ "status": "success", "data": { "resultType": "vector", "result": result } })),
        )
            .into_response()
    }
}

async fn loki_labels(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
) -> Response {
    let (project_id, filter) = match authorize_loki_caller(&headers) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let mut stmt = Statement::from_sql("SELECT DISTINCT arrayJoin(attributeKeys) AS label FROM ");
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".LogItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND retentionDate >= now()");
    filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" ORDER BY label ASC LIMIT 10000");

    match state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await
    {
        Ok(rows) => {
            let mut names: BTreeSet<String> = BTreeSet::new();
            names.insert("detected_level".to_string());
            for r in rows {
                if let Some(s) = r.get("label").and_then(Value::as_str) {
                    names.insert(s.to_string());
                }
            }
            (
                StatusCode::OK,
                Json(json!({ "status": "success", "data": names.into_iter().collect::<Vec<_>>() })),
            )
                .into_response()
        }
        Err(e) => loki_text_error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn loki_label_values(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Path(label_name): Path<String>,
) -> Response {
    let (project_id, filter) = match authorize_loki_caller(&headers) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let mut stmt = Statement::new();
    if matches!(label_name.as_str(), "detected_level" | "level") {
        stmt.push_sql("SELECT DISTINCT lowerUTF8(coalesce(severityText, '')) AS val FROM ");
    } else {
        stmt.push_sql("SELECT DISTINCT attributes[");
        stmt.push_text_param(&label_name, ParamOptions::plain());
        stmt.push_sql("] AS val FROM ");
    }
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".LogItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND retentionDate >= now()");
    filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" ORDER BY val ASC LIMIT 10000");

    match state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await
    {
        Ok(rows) => {
            let vals: Vec<String> = rows
                .into_iter()
                .filter_map(|r| {
                    r.get("val")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                })
                .collect();
            (
                StatusCode::OK,
                Json(json!({ "status": "success", "data": vals })),
            )
                .into_response()
        }
        Err(e) => loki_text_error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn loki_series(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    AxumQuery(query_params): AxumQuery<BTreeMap<String, String>>,
    body: Bytes,
) -> Response {
    let params = merge_query_and_body_params(query_params, &body);
    let (project_id, filter) = match authorize_loki_caller(&headers) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let now_ns = i128::from(Utc::now().timestamp_millis()) * 1_000_000;
    let end = ns_to_utc(parse_loki_time_ns(params.get("end"), now_ns).unwrap_or(now_ns));
    let start = ns_to_utc(
        parse_loki_time_ns(params.get("start"), now_ns - 3_600_000_000_000)
            .unwrap_or(now_ns - 3_600_000_000_000),
    );
    let pipeline = match params.get("match[]").or_else(|| params.get("match")) {
        Some(m) if !m.trim().is_empty() => match parse_logql(m) {
            Ok(LogQLExpr::Logs(pl)) => pl,
            _ => {
                return loki_text_error(
                    StatusCode::BAD_REQUEST,
                    "match[] must be a valid LogQL stream selector",
                );
            }
        },
        _ => LogPipeline {
            matchers: Vec::new(),
            line_filters: Vec::new(),
        },
    };
    let mut stmt = Statement::from_sql("SELECT DISTINCT severityText, attributes FROM ");
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".LogItemV3");
    build_logql_where_sql(&mut stmt, &project_id, &filter, &pipeline, start, end);
    stmt.push_sql(" LIMIT 1000");

    match state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await
    {
        Ok(rows) => {
            let mut sets = Vec::new();
            for row in rows {
                let mut map = BTreeMap::new();
                if let Some(sev) = row.get("severityText").and_then(Value::as_str) {
                    if !sev.is_empty() {
                        map.insert("detected_level".to_string(), sev.to_lowercase());
                    }
                }
                if let Some(attrs) = row.get("attributes").and_then(Value::as_object) {
                    for (k, v) in attrs {
                        if let Some(s) = v.as_str() {
                            map.insert(k.clone(), s.to_string());
                        }
                    }
                }
                sets.push(map);
            }
            (
                StatusCode::OK,
                Json(json!({ "status": "success", "data": sets })),
            )
                .into_response()
        }
        Err(e) => loki_text_error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn loki_buildinfo(headers: RequestCaller) -> Response {
    if let Err(resp) = authorize_loki_caller(&headers) {
        return resp;
    }
    (
        StatusCode::OK,
        Json(json!({
            "version": "3.0.0",
            "revision": "oneuptime",
            "branch": "",
            "buildUser": "",
            "buildDate": "",
            "goVersion": "",
        })),
    )
        .into_response()
}
