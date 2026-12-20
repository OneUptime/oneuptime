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
use crate::compatible_query_limit::{
    CompatibleQueryApi, CompatibleQueryRefusal, COMPATIBLE_QUERY_TOO_MANY_MESSAGE,
};
use crate::scope::TelemetryServiceFilter;
use crate::telemetry_api::authorize_guarded_read;
use crate::{attach_request_id, unexplained_failure, AnalyticsApiState};
use axum::body::Bytes;
use axum::extract::{Path, Query as AxumQuery, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Datelike, TimeZone, Timelike, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, is_mutable_metric_name,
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
        .layer(axum::middleware::from_fn(attach_request_id))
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

/// Maximum query_range resolution points per timeseries (Prometheus standard cap).
pub const PROMQL_MAX_RANGE_STEPS: usize = 11_000;
/// Maximum raw ClickHouse rows fetched per selector before refusing with an error.
pub const PROMQL_MAX_FETCH_ROWS: usize = 1_000_000;
/// Default metadata lookback window (1 hour) for `/labels` and `/label/{name}/values`.
const DEFAULT_METADATA_LOOKBACK_MS: i64 = 3_600_000;

/// PromQL aggregation operator (`sum`, `avg`, `min`, `max`, `count`, `stddev`, `stdvar`,
/// `group`, `topk`, `bottomk`, `quantile`, `count_values`).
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
    /// `stddev`
    Stddev,
    /// `stdvar`
    Stdvar,
    /// `group`
    Group,
    /// `topk`
    Topk,
    /// `bottomk`
    Bottomk,
    /// `quantile`
    Quantile,
    /// `count_values`
    CountValues,
}

/// Grouping modifier (`by (l1, ...)` or `without (l1, ...)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Grouping {
    /// Keep only listed labels.
    By(Vec<String>),
    /// Drop listed labels.
    Without(Vec<String>),
}

/// Vector matching cardinality modifier (`group_left` / `group_right`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchCardinality {
    /// Default 1:1 matching.
    OneToOne,
    /// Many-to-one (`group_left(include_labels...)`).
    ManyToOne(Vec<String>),
    /// One-to-many (`group_right(include_labels...)`).
    OneToMany(Vec<String>),
}

/// Vector matching modifier on binary operations (`on(...)` / `ignoring(...)` + `group_left`/`group_right`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VectorMatching {
    /// `true` for `on(...)`, `false` for `ignoring(...)`.
    pub on: bool,
    /// Label list for `on` or `ignoring`.
    pub labels: Vec<String>,
    /// Cardinality (`OneToOne`, `ManyToOne`, `OneToMany`).
    pub cardinality: MatchCardinality,
}

/// Binary arithmetic, comparison, and set operator.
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
    /// `^`
    Pow,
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
    /// `and`
    And,
    /// `or`
    Or,
    /// `unless`
    Unless,
}

impl BinaryOp {
    /// Whether this operator is a comparison that accepts the `bool` modifier.
    pub const fn is_comparison(self) -> bool {
        matches!(
            self,
            Self::Eq | Self::Neq | Self::Gt | Self::Gte | Self::Lt | Self::Lte
        )
    }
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
    /// Aggregation (`sum by (service) (rate(x[5m]))`, `topk(5, x)`).
    Aggregation {
        /// Aggregation operator.
        op: PromAggOp,
        /// Optional `by (...)` or `without (...)`.
        grouping: Option<Grouping>,
        /// Optional leading parameter for `topk`, `bottomk`, `quantile`, `count_values`.
        param: Option<Box<PromExpr>>,
        /// Inner expression.
        expr: Box<PromExpr>,
    },
    /// Unary negation (`-expr`).
    UnaryNeg(Box<PromExpr>),
    /// Binary expression (`lhs <op> [bool] [on/ignoring(...)] [group_left/right(...)] rhs`).
    Binary {
        /// Operator.
        op: BinaryOp,
        /// Whether `bool` modifier was supplied on a comparison operator.
        return_bool: bool,
        /// Optional vector matching modifier (`on`/`ignoring`/`group_left`/`group_right`).
        matching: Option<Box<VectorMatching>>,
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
    let expr = parser.parse_expr()?;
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

/// What follows `keyword`, in any case, at the start of `text`: `None` when `text` starts with
/// anything else, letters of more than one byte among it.
fn after_keyword<'a>(text: &'a str, keyword: &str) -> Option<&'a str> {
    let (head, after) = text.split_at_checked(keyword.len())?;
    head.eq_ignore_ascii_case(keyword).then_some(after)
}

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

    fn consume_keyword(&mut self, kw: &str) -> bool {
        self.skip_ws();
        let Some(after) = after_keyword(self.rest(), kw) else {
            return false;
        };
        if after.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
            return false;
        }
        self.pos += kw.len();
        true
    }

    fn try_parse_vector_matching(&mut self) -> Result<Option<VectorMatching>, String> {
        let on = if self.consume_keyword("on") {
            true
        } else if self.consume_keyword("ignoring") {
            false
        } else {
            return Ok(None);
        };
        let labels = self.parse_label_list()?;
        let cardinality = if self.consume_keyword("group_left") {
            let extra = if self.peek_char() == Some('(') {
                self.parse_label_list()?
            } else {
                Vec::new()
            };
            MatchCardinality::ManyToOne(extra)
        } else if self.consume_keyword("group_right") {
            let extra = if self.peek_char() == Some('(') {
                self.parse_label_list()?
            } else {
                Vec::new()
            };
            MatchCardinality::OneToMany(extra)
        } else {
            MatchCardinality::OneToOne
        };
        Ok(Some(VectorMatching {
            on,
            labels,
            cardinality,
        }))
    }

    fn parse_label_list(&mut self) -> Result<Vec<String>, String> {
        if !self.consume_str("(") {
            return Err("expected '(' before label list".to_string());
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
        Ok(labels)
    }

    fn peek_binary_op(&mut self) -> Option<(BinaryOp, u8, bool, usize)> {
        self.skip_ws();
        let rest = self.rest();
        if rest.starts_with("==") {
            return Some((BinaryOp::Eq, 3, false, 2));
        }
        if rest.starts_with("!=") {
            return Some((BinaryOp::Neq, 3, false, 2));
        }
        if rest.starts_with(">=") {
            return Some((BinaryOp::Gte, 3, false, 2));
        }
        if rest.starts_with("<=") {
            return Some((BinaryOp::Lte, 3, false, 2));
        }
        if rest.starts_with('>') {
            return Some((BinaryOp::Gt, 3, false, 1));
        }
        if rest.starts_with('<') {
            return Some((BinaryOp::Lt, 3, false, 1));
        }
        if rest.starts_with('+') {
            return Some((BinaryOp::Add, 4, false, 1));
        }
        if rest.starts_with('-') {
            return Some((BinaryOp::Sub, 4, false, 1));
        }
        if rest.starts_with('*') {
            return Some((BinaryOp::Mul, 5, false, 1));
        }
        if rest.starts_with('/') {
            return Some((BinaryOp::Div, 5, false, 1));
        }
        if rest.starts_with('%') {
            return Some((BinaryOp::Mod, 5, false, 1));
        }
        if rest.starts_with('^') {
            return Some((BinaryOp::Pow, 6, true, 1));
        }
        let is_kw = |kw: &str| {
            after_keyword(rest, kw).is_some_and(|after| {
                !after.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
            })
        };
        if is_kw("or") {
            return Some((BinaryOp::Or, 1, false, 2));
        }
        if is_kw("and") {
            return Some((BinaryOp::And, 2, false, 3));
        }
        if is_kw("unless") {
            return Some((BinaryOp::Unless, 2, false, 6));
        }
        None
    }

    fn parse_expr(&mut self) -> Result<PromExpr, String> {
        self.descend()?;
        let res = self.parse_expr_prec(1);
        self.depth -= 1;
        res
    }

    fn parse_expr_prec(&mut self, min_prec: u8) -> Result<PromExpr, String> {
        let mut lhs = self.parse_unary()?;
        let mut height = self.height;
        while let Some((op, prec, right_assoc, op_len)) = self.peek_binary_op() {
            if prec < min_prec {
                break;
            }
            self.pos += op_len;
            let return_bool = if op.is_comparison() {
                self.consume_keyword("bool")
            } else {
                false
            };
            let matching = self.try_parse_vector_matching()?.map(Box::new);
            let rhs = if right_assoc {
                self.descend()?;
                let r = self.parse_expr_prec(prec);
                self.depth -= 1;
                r?
            } else {
                self.parse_expr_prec(prec + 1)?
            };
            height = self.over(height)?;
            lhs = PromExpr::Binary {
                op,
                return_bool,
                matching,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        self.height = height;
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<PromExpr, String> {
        let mut negs = 0usize;
        loop {
            if self.consume_str("-") {
                negs += 1;
                if self.depth + negs > MAX_PROMQL_DEPTH {
                    return Err(PROMQL_TOO_DEEP.to_string());
                }
            } else if self.consume_str("+") {
                continue;
            } else {
                break;
            }
        }
        let mut expr = self.parse_primary()?;
        let mut height = self.height;
        for _ in 0..negs {
            height += 1;
            if height > MAX_PROMQL_DEPTH {
                return Err(PROMQL_TOO_DEEP.to_string());
            }
            expr = PromExpr::UnaryNeg(Box::new(expr));
        }
        self.height = height;
        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<PromExpr, String> {
        // A leaf, unless what is read below holds more.
        self.height = 1;
        let Some(ch) = self.peek_char() else {
            return Err("unexpected end of PromQL expression".to_string());
        };
        if ch == '(' {
            self.pos += 1;
            let inner = self.parse_expr()?;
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
            // Only treat as aggregation when followed by `(` or `by`/`without`.
            let saved = self.pos;
            let is_agg = self.peek_char() == Some('(')
                || self.consume_keyword("by")
                || self.consume_keyword("without");
            self.pos = saved;
            if is_agg {
                return self.parse_aggregation(agg_op);
            }
        }

        self.skip_ws();
        if self.consume_str("(") {
            let mut args = Vec::new();
            let mut height = 0;
            if !self.consume_str(")") {
                loop {
                    args.push(self.parse_expr()?);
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
        let needs_param = matches!(
            op,
            PromAggOp::Topk | PromAggOp::Bottomk | PromAggOp::Quantile | PromAggOp::CountValues
        );
        let (param, expr) = if needs_param {
            let p = self.parse_expr()?;
            if !self.consume_str(",") {
                return Err(format!(
                    "expected ',' after parameter in {op:?} aggregation"
                ));
            }
            let e = self.parse_expr()?;
            (Some(Box::new(p)), e)
        } else {
            (None, self.parse_expr()?)
        };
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
            param,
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
            // Prometheus 3 quoted UTF-8 metric name inside `{...}`: `{"http.server.request.duration", code="200"}`
            if matches!(self.peek_char(), Some('"' | '\'')) {
                let quoted_metric = self.parse_quoted_string()?;
                matchers.push(LabelMatcher {
                    name: "__name__".to_string(),
                    op: MatchOp::Eq,
                    value: quoted_metric,
                });
            } else {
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
            }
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
        "stddev" => Some(PromAggOp::Stddev),
        "stdvar" => Some(PromAggOp::Stdvar),
        "group" => Some(PromAggOp::Group),
        "topk" => Some(PromAggOp::Topk),
        "bottomk" => Some(PromAggOp::Bottomk),
        "quantile" => Some(PromAggOp::Quantile),
        "count_values" => Some(PromAggOp::CountValues),
        _ => None,
    }
}

// ============================================================================
// 2. PromQL ClickHouse Translator & Evaluator
// ============================================================================

/// Converts an OpenTelemetry dotted/hyphenated metric name into its Prometheus name
/// (`PromQLMetricNames.toPromQLMetricName`).
pub fn to_promql_metric_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | ':') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Converts an OpenTelemetry attribute key into a valid Prometheus label name
/// (`PromQLMetricNames.toPromQLLabelName`).
pub fn to_promql_label_name(key: &str) -> String {
    key.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Anchors a PromQL/LogQL label regex to full-string match (`^(?:...)$`) so
/// ClickHouse's `match()` behaves identically to Prometheus RE2 semantics.
pub fn anchor_promql_regex(pattern: &str) -> String {
    format!("^(?:{pattern})$")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PromSeriesKind {
    Value,
    Bucket,
    Count,
    Sum,
}

fn split_series_kind(metric_name: &str) -> (&str, PromSeriesKind) {
    if let Some(base) = metric_name.strip_suffix("_bucket") {
        if !base.is_empty() {
            return (base, PromSeriesKind::Bucket);
        }
    }
    if let Some(base) = metric_name.strip_suffix("_count") {
        if !base.is_empty() {
            return (base, PromSeriesKind::Count);
        }
    }
    if let Some(base) = metric_name.strip_suffix("_sum") {
        if !base.is_empty() {
            return (base, PromSeriesKind::Sum);
        }
    }
    (metric_name, PromSeriesKind::Value)
}

/// Candidate Prometheus-normalized base metric names (handling `_total`, `_bucket`,
/// `_sum`, `_count`, and common OTel unit suffixes like `_seconds`, `_bytes`, `_ratio`).
fn promql_normalized_metric_candidates(metric_name: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |s: String| {
        if !s.is_empty() && !out.contains(&s) {
            out.push(s);
        }
    };
    let norm = to_promql_metric_name(metric_name);
    push(norm.clone());
    let (base, kind) = split_series_kind(&norm);
    push(base.to_string());

    let unit_suffixes = [
        "_total",
        "_seconds",
        "_milliseconds",
        "_microseconds",
        "_nanoseconds",
        "_bytes",
        "_bits",
        "_ratio",
        "_percent",
        "_per_second",
    ];
    let mut work = vec![base.to_string()];
    if kind == PromSeriesKind::Value {
        if let Some(stripped) = norm.strip_suffix("_total") {
            work.push(stripped.to_string());
        }
    }
    for candidate in work {
        push(candidate.clone());
        for suffix in unit_suffixes {
            if let Some(stripped) = candidate.strip_suffix(suffix) {
                if !stripped.is_empty() {
                    push(stripped.to_string());
                }
            }
        }
    }
    out
}

/// Maps ClickHouse `MetricItemV3.attributes` to Prometheus labels (`job`, `instance`,
/// underscored attribute keys), matching `PromQLMetricNames.attributesToPromQLLabels`.
pub fn attributes_to_promql_labels(attrs: &Map<String, Value>) -> LabelMap {
    let mut labels = LabelMap::new();
    let raw_str = |k: &str| -> Option<String> {
        attrs
            .get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };

    // Synthesize `job` from `resource.service.name` (+ `resource.service.namespace`) if absent.
    let explicit_job = raw_str("job");
    let synth_job = if explicit_job.is_none() {
        raw_str("resource.service.name").map(|svc| match raw_str("resource.service.namespace") {
            Some(ns) => format!("{ns}/{svc}"),
            None => svc,
        })
    } else {
        None
    };

    // Synthesize `instance` from `resource.service.instance.id` or `resource.host.name` if absent.
    let explicit_instance = raw_str("instance");
    let synth_instance = if explicit_instance.is_none() {
        raw_str("resource.service.instance.id").or_else(|| raw_str("resource.host.name"))
    } else {
        None
    };

    for (k, v) in attrs {
        if matches!(
            k.as_str(),
            "scope.attributes" | "scope.droppedAttributesCount" | "scope.dropped_attributes_count"
        ) {
            continue;
        }
        let Some(val_str) = v.as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let label_name = to_promql_label_name(k);
        if label_name.is_empty() || label_name == "__name__" {
            continue;
        }
        labels
            .entry(label_name)
            .and_modify(|existing| {
                if existing != val_str {
                    existing.push(';');
                    existing.push_str(val_str);
                }
            })
            .or_insert_with(|| val_str.to_string());
    }

    if let Some(j) = synth_job {
        labels.entry("job".to_string()).or_insert(j);
    }
    if let Some(inst) = synth_instance {
        labels.entry("instance".to_string()).or_insert(inst);
    }
    labels
}

fn append_label_op_sql(stmt: &mut Statement, expr_sql: &str, op: MatchOp, value: &str) {
    match op {
        MatchOp::Eq => {
            stmt.push_sql(expr_sql);
            stmt.push_sql(" = ");
            stmt.push_text_param(value, ParamOptions::plain());
        }
        MatchOp::Neq => {
            stmt.push_sql(expr_sql);
            stmt.push_sql(" != ");
            stmt.push_text_param(value, ParamOptions::plain());
        }
        MatchOp::RegexEq => {
            stmt.push_sql("match(");
            stmt.push_sql(expr_sql);
            stmt.push_sql(", ");
            stmt.push_text_param(&anchor_promql_regex(value), ParamOptions::plain());
            stmt.push_sql(")");
        }
        MatchOp::RegexNeq => {
            stmt.push_sql("NOT match(");
            stmt.push_sql(expr_sql);
            stmt.push_sql(", ");
            stmt.push_text_param(&anchor_promql_regex(value), ParamOptions::plain());
            stmt.push_sql(")");
        }
    }
}

fn append_promql_metric_name_filter(stmt: &mut Statement, metric_name: &str) {
    let candidates = promql_normalized_metric_candidates(metric_name);
    stmt.push_sql(" AND (name = ");
    stmt.push_text_param(metric_name, ParamOptions::plain());
    stmt.push_sql(" OR replaceRegexpAll(name, '[^a-zA-Z0-9_:]', '_') IN ");
    stmt.push_text_array_param(&candidates, ParamOptions::plain());
    stmt.push_sql(")");
}

fn selector_targets_mutable_metric(selector: &VectorSelector) -> bool {
    let check = |raw: &str| {
        is_mutable_metric_name(raw)
            || raw.starts_with("oneuptime_incident_")
            || raw.starts_with("oneuptime_alert_")
            || raw.starts_with("oneuptime_scheduled_maintenance_")
    };
    if selector.metric_name.as_deref().is_some_and(check) {
        return true;
    }
    selector
        .matchers
        .iter()
        .any(|m| m.name == "__name__" && m.op == MatchOp::Eq && check(&m.value))
}

/// Builds a parameterized ClickHouse `SELECT` over `MetricItemV3` (or `MutableMetricItem`
/// with `argMax(..., version)` + `isDeleted = false` when the selector targets an incident,
/// alert, or scheduled-maintenance mutable metric) for a PromQL `VectorSelector`.
pub fn build_promql_selector_sql(
    database: &str,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    selector: &VectorSelector,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Statement {
    let use_mutable = selector_targets_mutable_metric(selector);
    let mut stmt = if use_mutable {
        let mut s = Statement::from_sql(
            "SELECT name, time, metricPointType, CAST(NULL, 'Nullable(String)') AS aggregationTemporality, \
             CAST(NULL, 'Nullable(Bool)') AS isMonotonic, \
             toFloat64(coalesce(value, 0)) AS value, \
             toFloat64(0) AS histSum, toFloat64(0) AS histCount, \
             CAST([], 'Array(Int64)') AS bucketCounts, \
             CAST([], 'Array(Float64)') AS explicitBounds, attributes \
             FROM (SELECT projectId, name, primaryEntityId, primaryEntityType, metricPointId, \
               argMax(metricPointType, version) AS metricPointType, \
               argMax(time, version) AS time, \
               argMax(attributes, version) AS attributes, \
               argMax(value, version) AS value, \
               argMax(retentionDate, version) AS retentionDate, \
               argMax(isDeleted, version) AS isDeleted FROM ",
        );
        s.push_identifier(database);
        s.push_sql(".MutableMetricItem WHERE projectId = ");
        s.push_param(ChParamType::String, project_id);
        service_filter.append_to_statement(&mut s, "primaryEntityId");
        s.push_sql(
            " GROUP BY projectId, name, primaryEntityType, primaryEntityId, metricPointId\
             ) AS mutable_metric_latest WHERE isDeleted = false AND time >= ",
        );
        s.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
        s.push_sql(" AND time <= ");
        s.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
        s.push_sql(" AND retentionDate >= now() AND isNotNull(value)");
        s
    } else {
        let mut s = Statement::from_sql(
            "SELECT name, time, metricPointType, aggregationTemporality, isMonotonic, \
             toFloat64(coalesce(value, sum, 0)) AS value, \
             toFloat64(coalesce(sum, 0)) AS histSum, \
             toFloat64(coalesce(count, 0)) AS histCount, \
             bucketCounts, explicitBounds, attributes FROM ",
        );
        s.push_identifier(database);
        s.push_sql(".MetricItemV3 WHERE projectId = ");
        s.push_param(ChParamType::String, project_id);
        s.push_sql(" AND time >= ");
        s.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
        s.push_sql(" AND time <= ");
        s.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
        s.push_sql(" AND retentionDate >= now() AND (isNotNull(value) OR isNotNull(count))");
        service_filter.append_to_statement(&mut s, "primaryEntityId");
        s
    };

    let is_bucket_selector = selector
        .metric_name
        .as_deref()
        .is_some_and(|n| split_series_kind(&to_promql_metric_name(n)).1 == PromSeriesKind::Bucket);

    if let Some(ref metric_name) = selector.metric_name {
        append_promql_metric_name_filter(&mut stmt, metric_name);
    }

    for matcher in &selector.matchers {
        if matcher.name == "__name__" {
            match matcher.op {
                MatchOp::Eq => append_promql_metric_name_filter(&mut stmt, &matcher.value),
                MatchOp::Neq => {
                    let norm = to_promql_metric_name(&matcher.value);
                    stmt.push_sql(" AND name != ");
                    stmt.push_text_param(&matcher.value, ParamOptions::plain());
                    stmt.push_sql(" AND replaceRegexpAll(name, '[^a-zA-Z0-9_:]', '_') != ");
                    stmt.push_text_param(&norm, ParamOptions::plain());
                }
                MatchOp::RegexEq => {
                    let anchored = anchor_promql_regex(&matcher.value);
                    stmt.push_sql(" AND (match(name, ");
                    stmt.push_text_param(&anchored, ParamOptions::plain());
                    stmt.push_sql(") OR match(replaceRegexpAll(name, '[^a-zA-Z0-9_:]', '_'), ");
                    stmt.push_text_param(&anchored, ParamOptions::plain());
                    stmt.push_sql("))");
                }
                MatchOp::RegexNeq => {
                    let anchored = anchor_promql_regex(&matcher.value);
                    stmt.push_sql(" AND NOT match(name, ");
                    stmt.push_text_param(&anchored, ParamOptions::plain());
                    stmt.push_sql(
                        ") AND NOT match(replaceRegexpAll(name, '[^a-zA-Z0-9_:]', '_'), ",
                    );
                    stmt.push_text_param(&anchored, ParamOptions::plain());
                    stmt.push_sql(")");
                }
            }
            continue;
        }
        // `le` is synthesized in Rust from explicitBounds for native OTLP histograms.
        if matcher.name == "le" && is_bucket_selector {
            continue;
        }
        if matcher.name == "job" {
            let job_expr = "if(attributes['job'] != '', attributes['job'], \
                if(attributes['resource.service.namespace'] != '' AND attributes['resource.service.name'] != '', \
                   concat(attributes['resource.service.namespace'], '/', attributes['resource.service.name']), \
                   attributes['resource.service.name']))";
            stmt.push_sql(" AND ");
            append_label_op_sql(&mut stmt, job_expr, matcher.op, &matcher.value);
            continue;
        }
        if matcher.name == "instance" {
            let inst_expr = "if(attributes['instance'] != '', attributes['instance'], \
                if(attributes['resource.service.instance.id'] != '', attributes['resource.service.instance.id'], \
                   attributes['resource.host.name']))";
            stmt.push_sql(" AND ");
            append_label_op_sql(&mut stmt, inst_expr, matcher.op, &matcher.value);
            continue;
        }

        // Match either exact attribute key OR any dotted/hyphenated key whose Prometheus label name matches.
        let dot_variant = matcher.name.replace('_', ".");
        let has_alt = dot_variant != matcher.name;
        if has_alt {
            let quoted_name = ou_db_ch::quote_clickhouse_string(&matcher.name);
            let quoted_dot = ou_db_ch::quote_clickhouse_string(&dot_variant);
            let expr_sql =
                format!("if(attributes[{quoted_name}] != '', attributes[{quoted_name}], attributes[{quoted_dot}])");
            stmt.push_sql(" AND ");
            append_label_op_sql(&mut stmt, &expr_sql, matcher.op, &matcher.value);
        } else {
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
                    stmt.push_text_param(
                        &anchor_promql_regex(&matcher.value),
                        ParamOptions::plain(),
                    );
                    stmt.push_sql(")");
                }
                MatchOp::RegexNeq => {
                    stmt.push_sql(" AND NOT match(attributes[");
                    stmt.push_text_param(&matcher.name, ParamOptions::plain());
                    stmt.push_sql("], ");
                    stmt.push_text_param(
                        &anchor_promql_regex(&matcher.value),
                        ParamOptions::plain(),
                    );
                    stmt.push_sql(")");
                }
            }
        }
    }

    let fetch_cap = PROMQL_MAX_FETCH_ROWS + 1;
    stmt.push_sql(&format!(" ORDER BY time ASC LIMIT {fetch_cap}"));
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

/// Internal raw fetched series carrying OTel `aggregationTemporality == "Delta"` metadata
/// so `rate()`/`increase()`/`irate()` compute delta counters properly without breaking
/// the public `EvalSeries` struct shape.
#[derive(Debug, Clone)]
struct RawSeries {
    labels: LabelMap,
    samples: Vec<SamplePoint>,
    is_delta: bool,
}

fn json_num_array(val: Option<&Value>) -> Vec<f64> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    v.as_f64()
                        .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn matches_le_filter(le: &str, matcher: &LabelMatcher) -> bool {
    match matcher.op {
        MatchOp::Eq => le == matcher.value,
        MatchOp::Neq => le != matcher.value,
        MatchOp::RegexEq => simple_regex_full_match(&matcher.value, le),
        MatchOp::RegexNeq => !simple_regex_full_match(&matcher.value, le),
    }
}

/// Lightweight full-string pattern matcher for `le` / `label_replace` when the
/// `regex` crate is not a dependency of `ou-analytics-api`.
fn simple_regex_full_match(pattern: &str, text: &str) -> bool {
    let trimmed = pattern
        .strip_prefix('^')
        .unwrap_or(pattern)
        .strip_suffix('$')
        .unwrap_or(pattern);
    if trimmed == ".*" || trimmed == ".+" {
        return trimmed == ".*" || !text.is_empty();
    }
    for alt in trimmed.split('|') {
        let unescaped = alt.replace("\\.", ".").replace("\\+", "+");
        if unescaped == text {
            return true;
        }
        if let Some((prefix, suffix)) = unescaped.split_once(".*") {
            if text.starts_with(prefix)
                && text.ends_with(suffix)
                && text.len() >= prefix.len() + suffix.len()
            {
                return true;
            }
        }
    }
    false
}

fn format_le_bound(bound: f64) -> String {
    if bound.is_infinite() {
        "+Inf".to_string()
    } else if bound == 0.0 {
        "0".to_string()
    } else {
        format!("{bound}")
    }
}

async fn fetch_selector_series_raw(
    state: &AnalyticsApiState,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    selector: &VectorSelector,
    start_ms: i64,
    end_ms: i64,
) -> Result<Vec<RawSeries>, ClickHouseError> {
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

    if rows.len() > PROMQL_MAX_FETCH_ROWS {
        return Err(ClickHouseError::BadQuery(format!(
            "query exceeded maximum of {PROMQL_MAX_FETCH_ROWS} raw samples; narrow the time range or label matchers"
        )));
    }

    let requested_kind = selector
        .metric_name
        .as_deref()
        .map(|n| split_series_kind(&to_promql_metric_name(n)).1)
        .unwrap_or(PromSeriesKind::Value);

    let le_matchers: Vec<&LabelMatcher> = selector
        .matchers
        .iter()
        .filter(|m| m.name == "le")
        .collect();

    let mut grouped: BTreeMap<String, RawSeries> = BTreeMap::new();
    for row in &rows {
        let raw_name = row.get("name").and_then(Value::as_str).unwrap_or("");
        let point_type = row
            .get("metricPointType")
            .and_then(Value::as_str)
            .unwrap_or("");
        let temporality = row
            .get("aggregationTemporality")
            .and_then(Value::as_str)
            .unwrap_or("");
        let is_delta = temporality.eq_ignore_ascii_case("Delta") || temporality == "1";

        let ts_ms = row
            .get("time")
            .and_then(Value::as_str)
            .and_then(|s| parse_datetime_str(s).ok())
            .map(|d| d.timestamp_millis())
            .unwrap_or(end_ms);

        let num_of = |k: &str| {
            row.get(k)
                .and_then(|v| {
                    v.as_f64()
                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                })
                .unwrap_or(0.0)
        };

        let base_labels = row
            .get("attributes")
            .and_then(Value::as_object)
            .map(attributes_to_promql_labels)
            .unwrap_or_default();

        let bucket_counts = json_num_array(row.get("bucketCounts"));
        let explicit_bounds = json_num_array(row.get("explicitBounds"));
        let is_native_histogram = point_type == "Histogram" && !bucket_counts.is_empty();

        // Synthesize Prometheus `_bucket` series (with `le`) from native OTLP Histogram points!
        if is_native_histogram && requested_kind == PromSeriesKind::Bucket {
            let out_name = selector
                .metric_name
                .clone()
                .unwrap_or_else(|| format!("{}_bucket", to_promql_metric_name(raw_name)));
            let mut cumulative = 0.0f64;
            for (idx, &cnt) in bucket_counts.iter().enumerate() {
                cumulative += cnt;
                let le_str = if idx < explicit_bounds.len() {
                    format_le_bound(explicit_bounds[idx])
                } else {
                    "+Inf".to_string()
                };
                if !le_matchers.iter().all(|m| matches_le_filter(&le_str, m)) {
                    continue;
                }
                let mut labels = base_labels.clone();
                labels.insert("__name__".to_string(), out_name.clone());
                labels.insert("le".to_string(), le_str);
                let key = labels_signature(&labels);
                let entry = grouped.entry(key).or_insert_with(|| RawSeries {
                    labels,
                    samples: Vec::new(),
                    is_delta,
                });
                entry.samples.push(SamplePoint {
                    ts_ms: ts_ms + selector.offset_ms,
                    value: cumulative,
                });
            }
            continue;
        }

        // Handle `_sum` and `_count` on OTLP Histogram / ExponentialHistogram / Summary points.
        let value = if matches!(point_type, "Histogram" | "ExponentialHistogram" | "Summary") {
            match requested_kind {
                PromSeriesKind::Sum => num_of("histSum"),
                PromSeriesKind::Count => num_of("histCount"),
                PromSeriesKind::Bucket | PromSeriesKind::Value => num_of("value"),
            }
        } else {
            num_of("value")
        };

        let mut labels = base_labels;
        if !raw_name.is_empty() {
            if let Some(ref req_name) = selector.metric_name {
                labels.insert("__name__".to_string(), req_name.clone());
            } else {
                labels.insert("__name__".to_string(), to_promql_metric_name(raw_name));
            }
        }

        if !le_matchers.is_empty() {
            let le_val = labels.get("le").map(String::as_str).unwrap_or("");
            if !le_matchers.iter().all(|m| matches_le_filter(le_val, m)) {
                continue;
            }
        }

        let key = labels_signature(&labels);
        let entry = grouped.entry(key).or_insert_with(|| RawSeries {
            labels,
            samples: Vec::new(),
            is_delta,
        });
        entry.samples.push(SamplePoint {
            ts_ms: ts_ms + selector.offset_ms,
            value,
        });
    }
    Ok(grouped.into_values().collect())
}

async fn fetch_selector_series(
    state: &AnalyticsApiState,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    selector: &VectorSelector,
    start_ms: i64,
    end_ms: i64,
) -> Result<Vec<EvalSeries>, ClickHouseError> {
    let raw = fetch_selector_series_raw(
        state,
        project_id,
        service_filter,
        selector,
        start_ms,
        end_ms,
    )
    .await?;
    Ok(raw
        .into_iter()
        .map(|r| EvalSeries {
            labels: r.labels,
            samples: r.samples,
        })
        .collect())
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
            PromExpr::Binary {
                op,
                return_bool,
                matching,
                lhs,
                rhs,
            } => {
                let lhs_is_scalar = is_scalar_expr(lhs);
                let rhs_is_scalar = is_scalar_expr(rhs);
                let left =
                    eval_prom_expr(state, project_id, service_filter, lhs, eval_timestamps_ms)
                        .await?;
                let right =
                    eval_prom_expr(state, project_id, service_filter, rhs, eval_timestamps_ms)
                        .await?;
                Ok(eval_binary_op(
                    *op,
                    *return_bool,
                    matching.as_deref(),
                    left,
                    lhs_is_scalar,
                    right,
                    rhs_is_scalar,
                ))
            }
            PromExpr::Aggregation {
                op,
                grouping,
                param,
                expr,
            } => {
                let input =
                    eval_prom_expr(state, project_id, service_filter, expr, eval_timestamps_ms)
                        .await?;
                Ok(eval_aggregation(
                    *op,
                    grouping.as_ref(),
                    param.as_deref(),
                    input,
                ))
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
            | "delta"
            | "idelta"
            | "deriv"
            | "changes"
            | "resets"
            | "avg_over_time"
            | "sum_over_time"
            | "min_over_time"
            | "max_over_time"
            | "count_over_time"
            | "stddev_over_time"
            | "stdvar_over_time"
            | "last_over_time"
            | "absent_over_time"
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
        let raw = fetch_selector_series_raw(
            state,
            project_id,
            service_filter,
            selector,
            min_ts - range_ms,
            max_ts,
        )
        .await?;

        if lower == "absent_over_time" {
            let mut pts = Vec::new();
            for &ts in eval_timestamps_ms {
                let any_sample = raw.iter().any(|s| {
                    s.samples
                        .iter()
                        .any(|p| p.ts_ms > ts - range_ms && p.ts_ms <= ts)
                });
                if !any_sample {
                    pts.push(SamplePoint {
                        ts_ms: ts,
                        value: 1.0,
                    });
                }
            }
            if pts.is_empty() {
                return Ok(Vec::new());
            }
            return Ok(vec![EvalSeries {
                labels: absent_labels_from_selector(selector),
                samples: pts,
            }]);
        }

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
                if let Some(val) = compute_range_fn(&lower, &window, *range_ms, s.is_delta) {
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

    if lower == "quantile_over_time" && args.len() == 2 {
        let PromExpr::Number(phi) = args[0] else {
            return Err(ClickHouseError::BadQuery(
                "quantile_over_time() first argument must be a number".to_string(),
            ));
        };
        let PromExpr::MatrixSelector { selector, range_ms } = &args[1] else {
            return Err(ClickHouseError::BadQuery(
                "quantile_over_time() second argument must be a range vector".to_string(),
            ));
        };
        let min_ts = eval_timestamps_ms.first().copied().unwrap_or(0);
        let max_ts = eval_timestamps_ms.last().copied().unwrap_or(min_ts);
        let raw = fetch_selector_series_raw(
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
                let mut vals: Vec<f64> = s
                    .samples
                    .iter()
                    .filter(|p| p.ts_ms > ts - range_ms && p.ts_ms <= ts)
                    .map(|p| p.value)
                    .collect();
                if let Some(q) = sample_quantile(phi, &mut vals) {
                    pts.push(SamplePoint {
                        ts_ms: ts,
                        value: q,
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

    if lower == "predict_linear" && args.len() == 2 {
        let PromExpr::MatrixSelector { selector, range_ms } = &args[0] else {
            return Err(ClickHouseError::BadQuery(
                "predict_linear() first argument must be a range vector".to_string(),
            ));
        };
        let PromExpr::Number(t_secs) = args[1] else {
            return Err(ClickHouseError::BadQuery(
                "predict_linear() second argument must be a number".to_string(),
            ));
        };
        let min_ts = eval_timestamps_ms.first().copied().unwrap_or(0);
        let max_ts = eval_timestamps_ms.last().copied().unwrap_or(min_ts);
        let raw = fetch_selector_series_raw(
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
                if let Some((slope, intercept)) = linear_regression(&window, ts) {
                    pts.push(SamplePoint {
                        ts_ms: ts,
                        value: slope * t_secs + intercept,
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

    if matches!(
        lower.as_str(),
        "abs" | "ceil" | "floor" | "sqrt" | "exp" | "ln" | "log2" | "log10" | "sgn"
    ) && args.len() == 1
    {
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
                    "sqrt" => p.value.sqrt(),
                    "exp" => p.value.exp(),
                    "ln" => p.value.ln(),
                    "log2" => p.value.log2(),
                    "log10" => p.value.log10(),
                    _ => {
                        if p.value > 0.0 {
                            1.0
                        } else if p.value < 0.0 {
                            -1.0
                        } else {
                            p.value
                        }
                    }
                };
            }
        }
        return Ok(series);
    }

    if lower == "round" && (args.len() == 1 || args.len() == 2) {
        let to_nearest = if args.len() == 2 {
            match args[1] {
                PromExpr::Number(v) if v != 0.0 && v.is_finite() => v.abs(),
                _ => {
                    return Err(ClickHouseError::BadQuery(
                        "round() second argument must be a non-zero number".to_string(),
                    ));
                }
            }
        } else {
            1.0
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
                p.value = (p.value / to_nearest).round() * to_nearest;
            }
        }
        return Ok(series);
    }

    if lower == "clamp" && args.len() == 3 {
        let (PromExpr::Number(min_b), PromExpr::Number(max_b)) = (&args[1], &args[2]) else {
            return Err(ClickHouseError::BadQuery(
                "clamp() min and max arguments must be numbers".to_string(),
            ));
        };
        if min_b > max_b {
            return Ok(Vec::new());
        }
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
                p.value = p.value.clamp(*min_b, *max_b);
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

    if lower == "absent" && args.len() == 1 {
        let input = eval_prom_expr(
            state,
            project_id,
            service_filter,
            &args[0],
            eval_timestamps_ms,
        )
        .await?;
        let mut pts = Vec::new();
        for &ts in eval_timestamps_ms {
            let present = input
                .iter()
                .any(|s| s.samples.iter().any(|p| p.ts_ms == ts));
            if !present {
                pts.push(SamplePoint {
                    ts_ms: ts,
                    value: 1.0,
                });
            }
        }
        if pts.is_empty() {
            return Ok(Vec::new());
        }
        let labels = match &args[0] {
            PromExpr::VectorSelector(sel) => absent_labels_from_selector(sel),
            _ => BTreeMap::new(),
        };
        return Ok(vec![EvalSeries {
            labels,
            samples: pts,
        }]);
    }

    if lower == "time" && args.is_empty() {
        return Ok(vec![EvalSeries {
            labels: BTreeMap::new(),
            samples: eval_timestamps_ms
                .iter()
                .map(|&ts| SamplePoint {
                    ts_ms: ts,
                    value: ts as f64 / 1000.0,
                })
                .collect(),
        }]);
    }

    if lower == "timestamp" && args.len() == 1 {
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
                p.value = p.ts_ms as f64 / 1000.0;
            }
        }
        return Ok(series);
    }

    if matches!(
        lower.as_str(),
        "year" | "month" | "day_of_month" | "day_of_week" | "hour" | "minute"
    ) && args.len() <= 1
    {
        let mut series = if args.is_empty() {
            vec![EvalSeries {
                labels: BTreeMap::new(),
                samples: eval_timestamps_ms
                    .iter()
                    .map(|&ts| SamplePoint {
                        ts_ms: ts,
                        value: ts as f64 / 1000.0,
                    })
                    .collect(),
            }]
        } else {
            eval_prom_expr(
                state,
                project_id,
                service_filter,
                &args[0],
                eval_timestamps_ms,
            )
            .await?
        };
        for s in &mut series {
            s.labels.remove("__name__");
            for p in &mut s.samples {
                let dt = Utc
                    .timestamp_opt(p.value.trunc() as i64, 0)
                    .single()
                    .unwrap_or_else(Utc::now);
                p.value = match lower.as_str() {
                    "year" => dt.year() as f64,
                    "month" => dt.month() as f64,
                    "day_of_month" => dt.day() as f64,
                    "day_of_week" => dt.weekday().num_days_from_sunday() as f64,
                    "hour" => dt.hour() as f64,
                    _ => dt.minute() as f64,
                };
            }
        }
        return Ok(series);
    }

    if matches!(lower.as_str(), "sort" | "sort_desc") && args.len() == 1 {
        let mut series = eval_prom_expr(
            state,
            project_id,
            service_filter,
            &args[0],
            eval_timestamps_ms,
        )
        .await?;
        let desc = lower == "sort_desc";
        series.sort_by(|a, b| {
            let av = a.samples.last().map(|p| p.value).unwrap_or(f64::NAN);
            let bv = b.samples.last().map(|p| p.value).unwrap_or(f64::NAN);
            if desc {
                bv.total_cmp(&av)
            } else {
                av.total_cmp(&bv)
            }
        });
        return Ok(series);
    }

    if lower == "label_join" && args.len() >= 4 {
        let (PromExpr::String(dst), PromExpr::String(sep)) = (&args[1], &args[2]) else {
            return Err(ClickHouseError::BadQuery(
                "label_join() expects string destination label and separator".to_string(),
            ));
        };
        let mut src_labels = Vec::new();
        for a in &args[3..] {
            let PromExpr::String(s) = a else {
                return Err(ClickHouseError::BadQuery(
                    "label_join() source label names must be strings".to_string(),
                ));
            };
            src_labels.push(s.as_str());
        }
        let mut series = eval_prom_expr(
            state,
            project_id,
            service_filter,
            &args[0],
            eval_timestamps_ms,
        )
        .await?;
        for s in &mut series {
            let joined: String = src_labels
                .iter()
                .map(|k| s.labels.get(*k).map(String::as_str).unwrap_or(""))
                .collect::<Vec<_>>()
                .join(sep);
            if joined.is_empty() {
                s.labels.remove(dst);
            } else {
                s.labels.insert(dst.clone(), joined);
            }
        }
        return Ok(series);
    }

    if lower == "label_replace" && args.len() == 5 {
        let (
            PromExpr::String(dst),
            PromExpr::String(replacement),
            PromExpr::String(src),
            PromExpr::String(pattern),
        ) = (&args[1], &args[2], &args[3], &args[4])
        else {
            return Err(ClickHouseError::BadQuery(
                "label_replace() expects string arguments for dst, replacement, src, regex"
                    .to_string(),
            ));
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
            let src_val = s.labels.get(src).map(String::as_str).unwrap_or("");
            if let Some(new_val) = apply_simple_label_replace(src_val, pattern, replacement) {
                if new_val.is_empty() {
                    s.labels.remove(dst);
                } else {
                    s.labels.insert(dst.clone(), new_val);
                }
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

fn is_scalar_expr(expr: &PromExpr) -> bool {
    match expr {
        PromExpr::Number(_) => true,
        PromExpr::UnaryNeg(inner) => is_scalar_expr(inner),
        PromExpr::Call { name, .. } => {
            matches!(name.to_ascii_lowercase().as_str(), "scalar" | "time")
        }
        PromExpr::Binary { lhs, rhs, .. } => is_scalar_expr(lhs) && is_scalar_expr(rhs),
        _ => false,
    }
}

fn absent_labels_from_selector(selector: &VectorSelector) -> LabelMap {
    let mut labels = BTreeMap::new();
    for m in &selector.matchers {
        if m.op == MatchOp::Eq && m.name != "__name__" {
            labels.insert(m.name.clone(), m.value.clone());
        }
    }
    labels
}

fn apply_simple_label_replace(src_val: &str, pattern: &str, replacement: &str) -> Option<String> {
    let trimmed = pattern
        .strip_prefix('^')
        .unwrap_or(pattern)
        .strip_suffix('$')
        .unwrap_or(pattern);
    if trimmed == "(.*)" || trimmed == "(.+)" {
        if trimmed == "(.+)" && src_val.is_empty() {
            return None;
        }
        return Some(replacement.replace("$1", src_val).replace("${1}", src_val));
    }
    if let Some((before, after)) = trimmed.split_once("(.*)") {
        if src_val.starts_with(before)
            && src_val.ends_with(after)
            && src_val.len() >= before.len() + after.len()
        {
            let cap = &src_val[before.len()..src_val.len() - after.len()];
            return Some(replacement.replace("$1", cap).replace("${1}", cap));
        }
        return None;
    }
    if simple_regex_full_match(trimmed, src_val) {
        return Some(replacement.replace("$1", src_val).replace("${1}", src_val));
    }
    None
}

fn sample_quantile(phi: f64, vals: &mut [f64]) -> Option<f64> {
    if vals.is_empty() {
        return None;
    }
    if phi.is_nan() {
        return Some(f64::NAN);
    }
    if phi < 0.0 {
        return Some(f64::NEG_INFINITY);
    }
    if phi > 1.0 {
        return Some(f64::INFINITY);
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    let n = vals.len();
    if n == 1 {
        return Some(vals[0]);
    }
    let rank = phi * (n - 1) as f64;
    let lo = rank.floor() as usize;
    let hi = rank.ceil() as usize;
    let frac = rank - lo as f64;
    Some(vals[lo] + (vals[hi] - vals[lo]) * frac)
}

fn linear_regression(window: &[&SamplePoint], intercept_ts_ms: i64) -> Option<(f64, f64)> {
    if window.len() < 2 {
        return None;
    }
    let n = window.len() as f64;
    let (mut sum_x, mut sum_y, mut sum_xy, mut sum_x2) = (0.0, 0.0, 0.0, 0.0);
    for p in window {
        let x = (p.ts_ms - intercept_ts_ms) as f64 / 1000.0;
        let y = p.value;
        sum_x += x;
        sum_y += y;
        sum_xy += x * y;
        sum_x2 += x * x;
    }
    let denom = n * sum_x2 - sum_x * sum_x;
    if denom.abs() < 1e-12 {
        return None;
    }
    let slope = (n * sum_xy - sum_x * sum_y) / denom;
    let intercept = (sum_y - slope * sum_x) / n;
    Some((slope, intercept))
}

fn compute_range_fn(
    func: &str,
    window: &[&SamplePoint],
    range_ms: i64,
    is_delta: bool,
) -> Option<f64> {
    if window.is_empty() {
        return None;
    }
    let range_secs = (range_ms as f64 / 1000.0).max(1.0);
    match func {
        "count_over_time" => Some(window.len() as f64),
        "sum_over_time" => Some(window.iter().map(|p| p.value).sum()),
        "avg_over_time" => Some(window.iter().map(|p| p.value).sum::<f64>() / window.len() as f64),
        "min_over_time" => window.iter().map(|p| p.value).reduce(f64::min),
        "max_over_time" => window.iter().map(|p| p.value).reduce(f64::max),
        "last_over_time" => window.last().map(|p| p.value),
        "stdvar_over_time" | "stddev_over_time" => {
            let n = window.len() as f64;
            let mean = window.iter().map(|p| p.value).sum::<f64>() / n;
            let var = window
                .iter()
                .map(|p| {
                    let d = p.value - mean;
                    d * d
                })
                .sum::<f64>()
                / n;
            Some(if func == "stddev_over_time" {
                var.sqrt()
            } else {
                var
            })
        }
        "changes" => {
            let count = window
                .windows(2)
                .filter(|w| (w[1].value - w[0].value).abs() > f64::EPSILON)
                .count();
            Some(count as f64)
        }
        "resets" => {
            let count = window
                .windows(2)
                .filter(|w| w[1].value < w[0].value)
                .count();
            Some(count as f64)
        }
        "delta" => {
            if window.len() < 2 {
                return None;
            }
            let first = window[0];
            let last = window[window.len() - 1];
            let dt_secs = (last.ts_ms - first.ts_ms) as f64 / 1000.0;
            if dt_secs <= 0.0 {
                return None;
            }
            let raw_delta = last.value - first.value;
            Some(raw_delta * (range_secs / dt_secs))
        }
        "idelta" => {
            if window.len() < 2 {
                return None;
            }
            let prev = window[window.len() - 2];
            let last = window[window.len() - 1];
            Some(last.value - prev.value)
        }
        "deriv" => linear_regression(window, window.last()?.ts_ms).map(|(slope, _)| slope),
        "irate" => {
            if is_delta {
                let last = window[window.len() - 1];
                let dt = if window.len() >= 2 {
                    let prev = window[window.len() - 2];
                    ((last.ts_ms - prev.ts_ms) as f64 / 1000.0).max(1.0)
                } else {
                    range_secs
                };
                return Some(last.value.max(0.0) / dt);
            }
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
        // "rate" and "increase"
        _ => {
            // OTel Delta temporality counters: each point is already a delta, so sum over window!
            if is_delta {
                let total: f64 = window.iter().map(|p| p.value.max(0.0)).sum();
                return Some(if func == "increase" {
                    total
                } else {
                    total / range_secs
                });
            }
            if window.len() < 2 {
                return None;
            }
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
                let eff_range = range_secs.max(dt_secs);
                Some(total_delta * (eff_range / dt_secs))
            } else {
                Some(total_delta / dt_secs)
            }
        }
    }
}

fn eval_aggregation(
    op: PromAggOp,
    grouping: Option<&Grouping>,
    param: Option<&PromExpr>,
    input: Vec<EvalSeries>,
) -> Vec<EvalSeries> {
    if matches!(op, PromAggOp::Topk | PromAggOp::Bottomk) {
        let k = match param {
            Some(PromExpr::Number(n)) if *n > 0.0 && n.is_finite() => (*n as usize).min(10_000),
            _ => return Vec::new(),
        };
        let is_top = op == PromAggOp::Topk;
        // Group series by `grouping` labels (or all together if None), pick top/bottom k at each ts.
        let mut by_group_ts: BTreeMap<(String, i64), Vec<(LabelMap, f64)>> = BTreeMap::new();
        for s in input {
            let gk = labels_signature(&project_group_labels(&s.labels, grouping));
            for pt in s.samples {
                by_group_ts
                    .entry((gk.clone(), pt.ts_ms))
                    .or_default()
                    .push((s.labels.clone(), pt.value));
            }
        }
        let mut out_map: BTreeMap<String, EvalSeries> = BTreeMap::new();
        for ((_, ts_ms), mut items) in by_group_ts {
            items.sort_by(|a, b| {
                if is_top {
                    b.1.total_cmp(&a.1)
                } else {
                    a.1.total_cmp(&b.1)
                }
            });
            for (labels, value) in items.into_iter().take(k) {
                let sig = labels_signature(&labels);
                out_map
                    .entry(sig)
                    .or_insert_with(|| EvalSeries {
                        labels,
                        samples: Vec::new(),
                    })
                    .samples
                    .push(SamplePoint { ts_ms, value });
            }
        }
        return out_map.into_values().collect();
    }

    if op == PromAggOp::CountValues {
        let label_name = match param {
            Some(PromExpr::String(s)) if !s.is_empty() => s.clone(),
            _ => "value".to_string(),
        };
        let mut counts: BTreeMap<(String, i64), (LabelMap, f64)> = BTreeMap::new();
        for s in input {
            let base = project_group_labels(&s.labels, grouping);
            for pt in s.samples {
                let mut labels = base.clone();
                labels.insert(label_name.clone(), format_prom_value(pt.value));
                let sig = labels_signature(&labels);
                let entry = counts
                    .entry((sig, pt.ts_ms))
                    .or_insert_with(|| (labels, 0.0));
                entry.1 += 1.0;
            }
        }
        let mut out_map: BTreeMap<String, EvalSeries> = BTreeMap::new();
        for ((sig, ts_ms), (labels, cnt)) in counts {
            out_map
                .entry(sig)
                .or_insert_with(|| EvalSeries {
                    labels,
                    samples: Vec::new(),
                })
                .samples
                .push(SamplePoint { ts_ms, value: cnt });
        }
        return out_map.into_values().collect();
    }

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

    let quantile_phi = match param {
        Some(PromExpr::Number(p)) => *p,
        _ => 0.5,
    };

    let mut out = Vec::new();
    for (_, (labels, by_ts)) in groups {
        let mut samples = Vec::new();
        for (ts_ms, mut vals) in by_ts {
            let agg = match op {
                PromAggOp::Sum => vals.iter().sum(),
                PromAggOp::Avg => vals.iter().sum::<f64>() / vals.len() as f64,
                PromAggOp::Min => vals.iter().copied().reduce(f64::min).unwrap_or(0.0),
                PromAggOp::Max => vals.iter().copied().reduce(f64::max).unwrap_or(0.0),
                PromAggOp::Count => vals.len() as f64,
                PromAggOp::Group => 1.0,
                PromAggOp::Stdvar | PromAggOp::Stddev => {
                    let n = vals.len() as f64;
                    let mean = vals.iter().sum::<f64>() / n;
                    let var = vals
                        .iter()
                        .map(|v| {
                            let d = v - mean;
                            d * d
                        })
                        .sum::<f64>()
                        / n;
                    if op == PromAggOp::Stddev {
                        var.sqrt()
                    } else {
                        var
                    }
                }
                PromAggOp::Quantile => sample_quantile(quantile_phi, &mut vals).unwrap_or(f64::NAN),
                PromAggOp::Topk | PromAggOp::Bottomk | PromAggOp::CountValues => 0.0,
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

fn match_signature(labels: &LabelMap, matching: Option<&VectorMatching>) -> String {
    match matching {
        None => {
            let mut stripped = labels.clone();
            stripped.remove("__name__");
            labels_signature(&stripped)
        }
        Some(m) if m.on => {
            let kept: LabelMap = labels
                .iter()
                .filter(|(k, _)| m.labels.iter().any(|l| l == *k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            labels_signature(&kept)
        }
        Some(m) => {
            let kept: LabelMap = labels
                .iter()
                .filter(|(k, _)| *k != "__name__" && !m.labels.iter().any(|l| l == *k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            labels_signature(&kept)
        }
    }
}

fn eval_binary_op(
    op: BinaryOp,
    return_bool: bool,
    matching: Option<&VectorMatching>,
    left: Vec<EvalSeries>,
    lhs_is_scalar: bool,
    right: Vec<EvalSeries>,
    rhs_is_scalar: bool,
) -> Vec<EvalSeries> {
    let apply = |a: f64, b: f64| -> Option<f64> {
        match op {
            BinaryOp::Add => Some(a + b),
            BinaryOp::Sub => Some(a - b),
            BinaryOp::Mul => Some(a * b),
            BinaryOp::Div => Some(a / b),
            BinaryOp::Mod => Some(a % b),
            BinaryOp::Pow => Some(a.powf(b)),
            BinaryOp::Eq => {
                let cmp = (a - b).abs() < f64::EPSILON;
                if return_bool {
                    Some(if cmp { 1.0 } else { 0.0 })
                } else {
                    cmp.then_some(a)
                }
            }
            BinaryOp::Neq => {
                let cmp = (a - b).abs() >= f64::EPSILON;
                if return_bool {
                    Some(if cmp { 1.0 } else { 0.0 })
                } else {
                    cmp.then_some(a)
                }
            }
            BinaryOp::Gt => {
                let cmp = a > b;
                if return_bool {
                    Some(if cmp { 1.0 } else { 0.0 })
                } else {
                    cmp.then_some(a)
                }
            }
            BinaryOp::Gte => {
                let cmp = a >= b;
                if return_bool {
                    Some(if cmp { 1.0 } else { 0.0 })
                } else {
                    cmp.then_some(a)
                }
            }
            BinaryOp::Lt => {
                let cmp = a < b;
                if return_bool {
                    Some(if cmp { 1.0 } else { 0.0 })
                } else {
                    cmp.then_some(a)
                }
            }
            BinaryOp::Lte => {
                let cmp = a <= b;
                if return_bool {
                    Some(if cmp { 1.0 } else { 0.0 })
                } else {
                    cmp.then_some(a)
                }
            }
            BinaryOp::And | BinaryOp::Or | BinaryOp::Unless => Some(a),
        }
    };

    // Set operators: `and`, `or`, `unless`
    if matches!(op, BinaryOp::And | BinaryOp::Or | BinaryOp::Unless) {
        let mut rhs_by_sig: BTreeMap<String, BTreeMap<i64, f64>> = BTreeMap::new();
        for s in &right {
            let sig = match_signature(&s.labels, matching);
            let entry = rhs_by_sig.entry(sig).or_default();
            for p in &s.samples {
                entry.insert(p.ts_ms, p.value);
            }
        }
        let mut lhs_sigs_by_ts: BTreeMap<(String, i64), bool> = BTreeMap::new();
        let mut out = Vec::new();
        for s in left {
            let sig = match_signature(&s.labels, matching);
            let rhs_pts = rhs_by_sig.get(&sig);
            let pts: Vec<SamplePoint> = s
                .samples
                .into_iter()
                .filter(|p| {
                    lhs_sigs_by_ts.insert((sig.clone(), p.ts_ms), true);
                    let in_rhs = rhs_pts.is_some_and(|m| m.contains_key(&p.ts_ms));
                    match op {
                        BinaryOp::And => in_rhs,
                        BinaryOp::Unless => !in_rhs,
                        BinaryOp::Or => true,
                        _ => true,
                    }
                })
                .collect();
            if !pts.is_empty() {
                out.push(EvalSeries {
                    labels: s.labels,
                    samples: pts,
                });
            }
        }
        if op == BinaryOp::Or {
            for s in right {
                let sig = match_signature(&s.labels, matching);
                let pts: Vec<SamplePoint> = s
                    .samples
                    .into_iter()
                    .filter(|p| !lhs_sigs_by_ts.contains_key(&(sig.clone(), p.ts_ms)))
                    .collect();
                if !pts.is_empty() {
                    out.push(EvalSeries {
                        labels: s.labels,
                        samples: pts,
                    });
                }
            }
        }
        return out;
    }

    // Scalar-to-scalar (`1 / 0`, `100 - 25`)
    if lhs_is_scalar && rhs_is_scalar {
        let (Some(l0), Some(r0)) = (left.first(), right.first()) else {
            return Vec::new();
        };
        let rhs_map: BTreeMap<i64, f64> = r0.samples.iter().map(|p| (p.ts_ms, p.value)).collect();
        let pts: Vec<SamplePoint> = l0
            .samples
            .iter()
            .filter_map(|p| {
                let rv = rhs_map.get(&p.ts_ms).copied()?;
                apply(p.value, rv).map(|v| SamplePoint {
                    ts_ms: p.ts_ms,
                    value: v,
                })
            })
            .collect();
        return if pts.is_empty() {
            Vec::new()
        } else {
            vec![EvalSeries {
                labels: BTreeMap::new(),
                samples: pts,
            }]
        };
    }

    // Scalar left-hand side (`100 * rate(x[5m])`, `1 - a / b`)!
    if lhs_is_scalar
        || (left.len() == 1
            && left[0].labels.is_empty()
            && !right.is_empty()
            && right.iter().any(|r| !r.labels.is_empty()))
    {
        if let Some(l0) = left.first() {
            let lhs_map: BTreeMap<i64, f64> =
                l0.samples.iter().map(|p| (p.ts_ms, p.value)).collect();
            return right
                .into_iter()
                .filter_map(|mut s| {
                    s.labels.remove("__name__");
                    let pts: Vec<SamplePoint> = s
                        .samples
                        .into_iter()
                        .filter_map(|p| {
                            let lv = lhs_map.get(&p.ts_ms).copied()?;
                            // For scalar-op-vector comparison without bool, Prometheus keeps the vector's value (p.value)!
                            if op.is_comparison() && !return_bool {
                                apply(lv, p.value).map(|_| SamplePoint {
                                    ts_ms: p.ts_ms,
                                    value: p.value,
                                })
                            } else {
                                apply(lv, p.value).map(|v| SamplePoint {
                                    ts_ms: p.ts_ms,
                                    value: v,
                                })
                            }
                        })
                        .collect();
                    (!pts.is_empty()).then_some(EvalSeries {
                        labels: s.labels,
                        samples: pts,
                    })
                })
                .collect();
        }
    }

    // Scalar right-hand side (`rate(x[5m]) * 100`)
    if rhs_is_scalar || (right.len() == 1 && right[0].labels.is_empty()) {
        if let Some(r0) = right.first() {
            let rhs_map: BTreeMap<i64, f64> =
                r0.samples.iter().map(|p| (p.ts_ms, p.value)).collect();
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
    }

    // Vector-to-vector matching (`on`/`ignoring` + `group_left`/`group_right`)
    let cardinality = matching
        .map(|m| &m.cardinality)
        .unwrap_or(&MatchCardinality::OneToOne);

    match cardinality {
        MatchCardinality::OneToMany(include_labels) => {
            // group_right: many on right match one on left; output keeps right's labels + included left labels
            let mut lhs_index: BTreeMap<String, (&LabelMap, BTreeMap<i64, f64>)> = BTreeMap::new();
            for s in &left {
                let sig = match_signature(&s.labels, matching);
                lhs_index.insert(
                    sig,
                    (
                        &s.labels,
                        s.samples.iter().map(|p| (p.ts_ms, p.value)).collect(),
                    ),
                );
            }
            right
                .into_iter()
                .filter_map(|mut s| {
                    s.labels.remove("__name__");
                    let sig = match_signature(&s.labels, matching);
                    let (lhs_labels, lhs_pts) = lhs_index.get(&sig)?;
                    for inc in include_labels {
                        if let Some(v) = lhs_labels.get(inc) {
                            s.labels.insert(inc.clone(), v.clone());
                        }
                    }
                    let pts: Vec<SamplePoint> = s
                        .samples
                        .into_iter()
                        .filter_map(|p| {
                            let lv = lhs_pts.get(&p.ts_ms).copied()?;
                            apply(lv, p.value).map(|v| SamplePoint {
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
        MatchCardinality::ManyToOne(include_labels) => {
            let mut rhs_index: BTreeMap<String, (&LabelMap, BTreeMap<i64, f64>)> = BTreeMap::new();
            for s in &right {
                let sig = match_signature(&s.labels, matching);
                rhs_index.insert(
                    sig,
                    (
                        &s.labels,
                        s.samples.iter().map(|p| (p.ts_ms, p.value)).collect(),
                    ),
                );
            }
            left.into_iter()
                .filter_map(|mut s| {
                    s.labels.remove("__name__");
                    let sig = match_signature(&s.labels, matching);
                    let (rhs_labels, rhs_pts) = rhs_index.get(&sig)?;
                    for inc in include_labels {
                        if let Some(v) = rhs_labels.get(inc) {
                            s.labels.insert(inc.clone(), v.clone());
                        }
                    }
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
        MatchCardinality::OneToOne => {
            let mut rhs_index: BTreeMap<String, BTreeMap<i64, f64>> = BTreeMap::new();
            for s in right {
                let sig = match_signature(&s.labels, matching);
                rhs_index.insert(
                    sig,
                    s.samples.into_iter().map(|p| (p.ts_ms, p.value)).collect(),
                );
            }
            left.into_iter()
                .filter_map(|mut s| {
                    s.labels.remove("__name__");
                    let sig = match_signature(&s.labels, matching);
                    let rhs_pts = rhs_index.get(&sig)?;
                    let out_labels = match matching {
                        Some(m) if m.on => s
                            .labels
                            .into_iter()
                            .filter(|(k, _)| m.labels.iter().any(|l| l == k))
                            .collect(),
                        Some(m) => s
                            .labels
                            .into_iter()
                            .filter(|(k, _)| !m.labels.iter().any(|l| l == k))
                            .collect(),
                        None => s.labels,
                    };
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
                        labels: out_labels,
                        samples: pts,
                    })
                })
                .collect()
        }
    }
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
async fn authorize_compatible_read(
    headers: &RequestCaller,
    table: &str,
) -> Result<(String, TelemetryServiceFilter), Response> {
    let (project_id, scope) = authorize_guarded_read(headers, None, table, NO_PROJECT)
        .await
        .map_err(IntoResponse::into_response)?;
    Ok((project_id, scope.to_service_filter(None, None)))
}

/// [`authorize_compatible_read`], then the project's rate: each request to the API is a query
/// too, counted for the project it reads (`CompatibleQueryRateLimit.getMiddleware`, registered
/// after the user middleware and before the handler, so a flood is refused before it reads a
/// row).
async fn authorize_counted_read(
    state: &AnalyticsApiState,
    headers: &RequestCaller,
    api: CompatibleQueryApi,
) -> Result<(String, TelemetryServiceFilter), Response> {
    let table = match api {
        CompatibleQueryApi::Prometheus => "MetricItemV3",
        CompatibleQueryApi::Loki => "LogItemV3",
    };
    let (project_id, filter) = authorize_compatible_read(headers, table).await?;
    if let Some(limit) = state.compatible_query_limit() {
        limit
            .consume(api, &project_id)
            .await
            .map_err(|refusal| compatible_query_refusal(api, &refusal))?;
    }
    Ok((project_id, filter))
}

/// A project over its rate: 429 with `Retry-After`, in the API's own shape - Prometheus' error
/// envelope, unavailable for now, or Loki's plain text (`refuseTooMany`).
fn compatible_query_refusal(api: CompatibleQueryApi, refusal: &CompatibleQueryRefusal) -> Response {
    let mut response = match api {
        CompatibleQueryApi::Prometheus => prom_error(
            StatusCode::TOO_MANY_REQUESTS,
            "unavailable",
            COMPATIBLE_QUERY_TOO_MANY_MESSAGE,
        ),
        CompatibleQueryApi::Loki => loki_text_error(
            StatusCode::TOO_MANY_REQUESTS,
            COMPATIBLE_QUERY_TOO_MANY_MESSAGE,
        ),
    };
    response.headers_mut().insert(
        header::RETRY_AFTER,
        axum::http::HeaderValue::from(refusal.retry_after_seconds.max(1)),
    );
    response
}

async fn authorize_prom_caller(
    state: &AnalyticsApiState,
    headers: &RequestCaller,
) -> Result<(String, TelemetryServiceFilter), Response> {
    authorize_counted_read(state, headers, CompatibleQueryApi::Prometheus).await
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
    let (project_id, filter) = match authorize_prom_caller(&state, &headers).await {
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
        Err(e) => return unexplained_failure(&e, None),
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
    let (project_id, filter) = match authorize_prom_caller(&state, &headers).await {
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

    let step_count = ((end_ms - start_ms) / step_ms) + 1;
    if step_count > PROMQL_MAX_RANGE_STEPS as i64 {
        return prom_error(
            StatusCode::BAD_REQUEST,
            "bad_data",
            "exceeded maximum resolution of 11,000 points per timeseries. Try decreasing the query resolution (?step=XX)",
        );
    }

    let mut timestamps = Vec::with_capacity(step_count as usize);
    let mut cur = start_ms;
    while cur <= end_ms {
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
        Err(e) => return unexplained_failure(&e, None),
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
    let (project_id, filter) = match authorize_prom_caller(&state, &headers).await {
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
        Err(e) => unexplained_failure(&e, None),
    }
}

async fn prom_labels(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    AxumQuery(query_params): AxumQuery<BTreeMap<String, String>>,
    body: Bytes,
) -> Response {
    let params = merge_query_and_body_params(query_params, &body);
    let (project_id, filter) = match authorize_prom_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let now_ms = Utc::now().timestamp_millis();
    let start_ms =
        match parse_prom_time_ms(params.get("start"), now_ms - DEFAULT_METADATA_LOOKBACK_MS) {
            Ok(t) => t,
            Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
        };
    let end_ms = match parse_prom_time_ms(params.get("end"), now_ms) {
        Ok(t) => t,
        Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
    };
    let start_dt = Utc
        .timestamp_millis_opt(start_ms)
        .single()
        .unwrap_or_else(Utc::now);
    let end_dt = Utc
        .timestamp_millis_opt(end_ms)
        .single()
        .unwrap_or_else(Utc::now);

    let mut stmt = Statement::from_sql("SELECT DISTINCT arrayJoin(attributeKeys) AS label FROM ");
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".MetricItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start_dt));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end_dt));
    stmt.push_sql(" AND retentionDate >= now()");
    if let Some(m) = params
        .get("match[]")
        .or_else(|| params.get("match"))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        if let Ok(PromExpr::VectorSelector(sel)) = parse_promql(m) {
            if let Some(ref metric_name) = sel.metric_name {
                append_promql_metric_name_filter(&mut stmt, metric_name);
            }
        }
    }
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
                    if matches!(
                        s,
                        "scope.attributes"
                            | "scope.droppedAttributesCount"
                            | "scope.dropped_attributes_count"
                    ) {
                        continue;
                    }
                    if s == "resource.service.name" {
                        labels.insert("job".to_string());
                    }
                    if s == "resource.service.instance.id" || s == "resource.host.name" {
                        labels.insert("instance".to_string());
                    }
                    let norm = to_promql_label_name(s);
                    if !norm.is_empty() {
                        labels.insert(norm);
                    }
                }
            }
            prom_success(json!(labels.into_iter().collect::<Vec<_>>()))
        }
        Err(e) => unexplained_failure(&e, None),
    }
}

async fn prom_label_values(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Path(label_name): Path<String>,
    AxumQuery(params): AxumQuery<BTreeMap<String, String>>,
) -> Response {
    let (project_id, filter) = match authorize_prom_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let now_ms = Utc::now().timestamp_millis();
    let start_ms =
        match parse_prom_time_ms(params.get("start"), now_ms - DEFAULT_METADATA_LOOKBACK_MS) {
            Ok(t) => t,
            Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
        };
    let end_ms = match parse_prom_time_ms(params.get("end"), now_ms) {
        Ok(t) => t,
        Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
    };
    let start_dt = Utc
        .timestamp_millis_opt(start_ms)
        .single()
        .unwrap_or_else(Utc::now);
    let end_dt = Utc
        .timestamp_millis_opt(end_ms)
        .single()
        .unwrap_or_else(Utc::now);

    let mut stmt = Statement::new();
    if label_name == "__name__" {
        stmt.push_sql("SELECT DISTINCT name AS val, any(metricPointType) AS pt FROM ");
    } else if label_name == "job" {
        stmt.push_sql(
            "SELECT DISTINCT if(attributes['job'] != '', attributes['job'], \
             if(attributes['resource.service.namespace'] != '' AND attributes['resource.service.name'] != '', \
                concat(attributes['resource.service.namespace'], '/', attributes['resource.service.name']), \
                attributes['resource.service.name'])) AS val FROM ",
        );
    } else if label_name == "instance" {
        stmt.push_sql(
            "SELECT DISTINCT if(attributes['instance'] != '', attributes['instance'], \
             if(attributes['resource.service.instance.id'] != '', attributes['resource.service.instance.id'], \
                attributes['resource.host.name'])) AS val FROM ",
        );
    } else {
        let dot_variant = label_name.replace('_', ".");
        if dot_variant != label_name {
            stmt.push_sql("SELECT DISTINCT if(attributes[");
            stmt.push_text_param(&label_name, ParamOptions::plain());
            stmt.push_sql("] != '', attributes[");
            stmt.push_text_param(&label_name, ParamOptions::plain());
            stmt.push_sql("], attributes[");
            stmt.push_text_param(&dot_variant, ParamOptions::plain());
            stmt.push_sql("]) AS val FROM ");
        } else {
            stmt.push_sql("SELECT DISTINCT attributes[");
            stmt.push_text_param(&label_name, ParamOptions::plain());
            stmt.push_sql("] AS val FROM ");
        }
    }
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".MetricItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start_dt));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end_dt));
    stmt.push_sql(" AND retentionDate >= now()");
    if let Some(m) = params
        .get("match[]")
        .or_else(|| params.get("match"))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        if let Ok(PromExpr::VectorSelector(sel)) = parse_promql(m) {
            if let Some(ref metric_name) = sel.metric_name {
                append_promql_metric_name_filter(&mut stmt, metric_name);
            }
        }
    }
    filter.append_to_statement(&mut stmt, "primaryEntityId");
    if label_name == "__name__" {
        stmt.push_sql(" GROUP BY name ORDER BY val ASC LIMIT 10000");
    } else {
        stmt.push_sql(" ORDER BY val ASC LIMIT 10000");
    }

    match state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await
    {
        Ok(rows) => {
            let mut vals: BTreeSet<String> = BTreeSet::new();
            for r in rows {
                if let Some(v) = r
                    .get("val")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    if label_name == "__name__" {
                        let base = to_promql_metric_name(v);
                        let pt = r.get("pt").and_then(Value::as_str).unwrap_or("");
                        match pt {
                            "Histogram" => {
                                vals.insert(format!("{base}_bucket"));
                                vals.insert(format!("{base}_count"));
                                vals.insert(format!("{base}_sum"));
                            }
                            "ExponentialHistogram" => {
                                vals.insert(format!("{base}_count"));
                                vals.insert(format!("{base}_sum"));
                            }
                            "Summary" => {
                                vals.insert(base.clone());
                                vals.insert(format!("{base}_count"));
                                vals.insert(format!("{base}_sum"));
                            }
                            _ => {
                                vals.insert(base);
                            }
                        }
                    } else {
                        vals.insert(v.to_string());
                    }
                }
            }
            prom_success(json!(vals.into_iter().collect::<Vec<_>>()))
        }
        Err(e) => unexplained_failure(&e, None),
    }
}

async fn prom_query_exemplars(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
) -> Response {
    if let Err(resp) = authorize_prom_caller(&state, &headers).await {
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
    let (project_id, filter) = match authorize_prom_caller(&state, &headers).await {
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
        Err(e) => unexplained_failure(&e, None),
    }
}

async fn prom_buildinfo(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
) -> Response {
    if let Err(resp) = authorize_prom_caller(&state, &headers).await {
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

async fn prom_rules(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
) -> Response {
    if let Err(resp) = authorize_prom_caller(&state, &headers).await {
        return resp;
    }
    prom_success(json!({ "groups": [] }))
}

async fn prom_alerts(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
) -> Response {
    if let Err(resp) = authorize_prom_caller(&state, &headers).await {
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

/// A post-selector LogQL pipeline stage (`| json`, `| logfmt`, `| label="v"`, `| line_format`, `| unwrap`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogPipelineStage {
    /// `| json`
    Json,
    /// `| logfmt`
    Logfmt,
    /// `| <label> <op> "<val>"` (post-parser label filter)
    LabelFilter(LabelMatcher),
    /// `| line_format "<template>"`
    LineFormat(String),
    /// `| unwrap <label>` (numeric metric extraction)
    Unwrap(String),
}

/// A parsed LogQL log-stream pipeline (`{k="v"} |= "err" != "health" | json | status="500"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogPipeline {
    /// Stream label matchers.
    pub matchers: Vec<LabelMatcher>,
    /// Ordered line filters.
    pub line_filters: Vec<LineFilter>,
    /// Ordered parser, label-filter, format, and unwrap stages.
    pub stages: Vec<LogPipelineStage>,
}

/// Supported LogQL metric range functions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogMetricFn {
    /// `rate(log_pipeline[5m])`
    Rate,
    /// `count_over_time(log_pipeline[5m])`
    CountOverTime,
    /// `bytes_rate(log_pipeline[5m])`
    BytesRate,
    /// `bytes_over_time(log_pipeline[5m])`
    BytesOverTime,
    /// `sum_over_time(log_pipeline | unwrap x [5m])`
    SumOverTime,
    /// `avg_over_time(log_pipeline | unwrap x [5m])`
    AvgOverTime,
    /// `min_over_time(log_pipeline | unwrap x [5m])`
    MinOverTime,
    /// `max_over_time(log_pipeline | unwrap x [5m])`
    MaxOverTime,
}

/// Top-level parsed LogQL query (either raw log stream lines or a metric query).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogQLExpr {
    /// Log lines query (`{service="api"} |= "error"`).
    Logs(LogPipeline),
    /// Metric query (`rate({service="api"} |= "error" [5m])` or `sum by (level) (count_over_time(...))`).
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
        let param_k = if matches!(agg_op, PromAggOp::Topk | PromAggOp::Bottomk) {
            let PromExpr::Number(n) = p.parse_number()? else {
                return Err("expected k in topk/bottomk".to_string());
            };
            if !p.consume_str(",") {
                return Err("expected ',' after k in topk/bottomk".to_string());
            }
            Some((n.max(1.0) as usize).min(1000))
        } else {
            None
        };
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
            outer_agg: Some((agg_op, grouping, param_k)),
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
        "bytes_rate" => LogMetricFn::BytesRate,
        "bytes_over_time" => LogMetricFn::BytesOverTime,
        "sum_over_time" => LogMetricFn::SumOverTime,
        "avg_over_time" => LogMetricFn::AvgOverTime,
        "min_over_time" => LogMetricFn::MinOverTime,
        "max_over_time" => LogMetricFn::MaxOverTime,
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
    let mut stages = Vec::new();
    loop {
        p.skip_ws();
        if p.consume_str("|=") {
            let pattern = p.parse_quoted_string()?;
            line_filters.push(LineFilter {
                op: LineFilterOp::Contains,
                pattern,
            });
            continue;
        }
        if p.consume_str("!=") {
            let pattern = p.parse_quoted_string()?;
            line_filters.push(LineFilter {
                op: LineFilterOp::NotContains,
                pattern,
            });
            continue;
        }
        if p.consume_str("|~") {
            let pattern = p.parse_quoted_string()?;
            line_filters.push(LineFilter {
                op: LineFilterOp::Regex,
                pattern,
            });
            continue;
        }
        if p.consume_str("!~") {
            let pattern = p.parse_quoted_string()?;
            line_filters.push(LineFilter {
                op: LineFilterOp::NotRegex,
                pattern,
            });
            continue;
        }
        if p.consume_str("|") {
            let kw = p.parse_ident()?;
            match kw.to_ascii_lowercase().as_str() {
                "json" => stages.push(LogPipelineStage::Json),
                "logfmt" => stages.push(LogPipelineStage::Logfmt),
                "line_format" => {
                    let tmpl = p.parse_quoted_string()?;
                    stages.push(LogPipelineStage::LineFormat(tmpl));
                }
                "unwrap" => {
                    let label = p.parse_ident()?;
                    stages.push(LogPipelineStage::Unwrap(label));
                }
                _ => {
                    // Label filter stage: `| label = "val"` / `!=` / `=~` / `!~`
                    p.skip_ws();
                    let op = if p.consume_str("=~") {
                        MatchOp::RegexEq
                    } else if p.consume_str("!~") {
                        MatchOp::RegexNeq
                    } else if p.consume_str("!=") {
                        MatchOp::Neq
                    } else if p.consume_str("=") {
                        MatchOp::Eq
                    } else {
                        return Err(format!(
                            "unexpected LogQL pipeline stage or missing operator after {kw:?}"
                        ));
                    };
                    let value = p.parse_quoted_string()?;
                    stages.push(LogPipelineStage::LabelFilter(LabelMatcher {
                        name: kw,
                        op,
                        value,
                    }));
                }
            }
            continue;
        }
        break;
    }
    Ok(LogPipeline {
        matchers,
        line_filters,
        stages,
    })
}

fn parse_logfmt_line(line: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let k_start = i;
        while i < bytes.len() && bytes[i] != b'=' && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            continue;
        }
        let key = line[k_start..i].trim();
        i += 1; // skip '='
        let val = if i < bytes.len() && bytes[i] == b'"' {
            i += 1;
            let mut buf = String::new();
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    buf.push(bytes[i + 1] as char);
                    i += 2;
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    buf.push(bytes[i] as char);
                    i += 1;
                }
            }
            buf
        } else {
            let v_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            line[v_start..i].to_string()
        };
        if !key.is_empty() {
            out.insert(key.to_string(), val);
        }
    }
    out
}

/// Applies post-selector LogQL pipeline stages (`json`, `logfmt`, label filters, `line_format`)
/// to a single log entry, returning `None` if filtered out, or `Some((body, labels, unwrapped))`.
fn apply_log_pipeline_stages(
    stages: &[LogPipelineStage],
    mut body: String,
    mut labels: LabelMap,
) -> Option<(String, LabelMap, Option<f64>)> {
    let mut unwrapped: Option<f64> = None;
    for stage in stages {
        match stage {
            LogPipelineStage::Json => {
                if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&body) {
                    for (k, v) in map {
                        let s = match v {
                            Value::String(s) => s,
                            Value::Number(n) => n.to_string(),
                            Value::Bool(b) => b.to_string(),
                            _ => continue,
                        };
                        labels.insert(k, s);
                    }
                }
            }
            LogPipelineStage::Logfmt => {
                for (k, v) in parse_logfmt_line(&body) {
                    labels.insert(k, v);
                }
            }
            LogPipelineStage::LabelFilter(m) => {
                let actual = labels.get(&m.name).map(String::as_str).unwrap_or("");
                let matched = match m.op {
                    MatchOp::Eq => actual == m.value,
                    MatchOp::Neq => actual != m.value,
                    MatchOp::RegexEq => simple_regex_full_match(&m.value, actual),
                    MatchOp::RegexNeq => !simple_regex_full_match(&m.value, actual),
                };
                if !matched {
                    return None;
                }
            }
            LogPipelineStage::LineFormat(tmpl) => {
                let mut formatted = tmpl.clone();
                for (k, v) in &labels {
                    formatted = formatted
                        .replace(&format!("{{{{ .{k} }}}}"), v)
                        .replace(&format!("{{{{.{k}}}}}"), v);
                }
                body = formatted;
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

/// Builds a parameterized ClickHouse `WHERE` filter over `LogItemV3` for a LogQL pipeline.
/// Uses case-sensitive `position()` for `|=` / `!=` and full-string anchored `^(?:...)$`
/// regexes for label matchers (`#14437`).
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
                    stmt.push_text_param(
                        &anchor_promql_regex(&matcher.value),
                        ParamOptions::plain(),
                    );
                    stmt.push_sql(")");
                }
                MatchOp::RegexNeq => {
                    stmt.push_sql(" AND NOT match(coalesce(severityText, ''), ");
                    stmt.push_text_param(
                        &anchor_promql_regex(&matcher.value),
                        ParamOptions::plain(),
                    );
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
                stmt.push_text_param(&anchor_promql_regex(&matcher.value), ParamOptions::plain());
                stmt.push_sql(")");
            }
            MatchOp::RegexNeq => {
                stmt.push_sql(" AND NOT match(attributes[");
                stmt.push_text_param(&matcher.name, ParamOptions::plain());
                stmt.push_sql("], ");
                stmt.push_text_param(&anchor_promql_regex(&matcher.value), ParamOptions::plain());
                stmt.push_sql(")");
            }
        }
    }

    for lf in &pipeline.line_filters {
        match lf.op {
            LineFilterOp::Contains => {
                // LogQL `|=` is case-sensitive substring match.
                stmt.push_sql(" AND position(coalesce(body, ''), ");
                stmt.push_text_param(&lf.pattern, ParamOptions::plain());
                stmt.push_sql(") > 0");
            }
            LineFilterOp::NotContains => {
                // LogQL `!=` is case-sensitive non-contains match.
                stmt.push_sql(" AND position(coalesce(body, ''), ");
                stmt.push_text_param(&lf.pattern, ParamOptions::plain());
                stmt.push_sql(") = 0");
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

async fn authorize_loki_caller(
    state: &AnalyticsApiState,
    headers: &RequestCaller,
) -> Result<(String, TelemetryServiceFilter), Response> {
    authorize_counted_read(state, headers, CompatibleQueryApi::Loki).await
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
    let (project_id, filter) = match authorize_loki_caller(&state, &headers).await {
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
                None,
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
    let (project_id, filter) = match authorize_loki_caller(&state, &headers).await {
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
                    return unexplained_failure(&e, None);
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
                let Some((body, stream_labels, _)) =
                    apply_log_pipeline_stages(&pipeline.stages, body, stream_labels)
                else {
                    continue;
                };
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
            let step_ms = match params.get("step").map(|s| parse_duration_ms(s)).transpose() {
                Ok(Some(ms)) if ms > 0 => Some(ms),
                Ok(None) => None,
                _ => return loki_text_error(StatusCode::BAD_REQUEST, "invalid step parameter"),
            };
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
                step_ms,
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
    outer_agg: Option<&(PromAggOp, Option<Grouping>, Option<usize>)>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    range_ms: i64,
    step_ms: Option<i64>,
    as_matrix: bool,
) -> Response {
    let range_secs = (range_ms as f64 / 1000.0).max(1.0);
    let needs_post_stages = !pipeline.stages.is_empty()
        || matches!(
            func,
            LogMetricFn::SumOverTime
                | LogMetricFn::AvgOverTime
                | LogMetricFn::MinOverTime
                | LogMetricFn::MaxOverTime
        );

    let grouping_opt = outer_agg.and_then(|(_, g, _)| g.as_ref());
    let extra_group_labels: Vec<String> = match grouping_opt {
        Some(Grouping::By(cols)) => cols
            .iter()
            .filter(|c| !matches!(c.as_str(), "detected_level" | "level" | "severity"))
            .cloned()
            .collect(),
        _ => Vec::new(),
    };

    let mut series: Vec<EvalSeries> = if needs_post_stages {
        // Fetch matching rows over [start - range_ms, end] to run pipeline stages (`| json`, `| logfmt`, `| unwrap`).
        let fetch_start = if as_matrix {
            DateTime::from_timestamp_millis(start.timestamp_millis() - range_ms).unwrap_or(start)
        } else {
            start
        };
        let mut stmt = Statement::from_sql("SELECT time, severityText, body, attributes FROM ");
        stmt.push_identifier(state.client.database());
        stmt.push_sql(".LogItemV3");
        build_logql_where_sql(&mut stmt, project_id, filter, pipeline, fetch_start, end);
        stmt.push_sql(" ORDER BY time ASC LIMIT 200000");

        let rows = match state
            .client
            .query_statement_json_values(&stmt, &QuerySettings::interactive())
            .await
        {
            Ok(r) => r,
            Err(e) if e.is_timeout() => {
                return loki_text_error(StatusCode::GATEWAY_TIMEOUT, "Request timed out");
            }
            Err(e) => return unexplained_failure(&e, None),
        };

        let eff_step = step_ms.unwrap_or_else(|| range_ms.max(1000)).max(1000);
        let eval_timestamps: Vec<i64> = if as_matrix {
            let mut ts = Vec::new();
            let mut cur = start.timestamp_millis();
            let end_ms = end.timestamp_millis();
            while cur <= end_ms && ts.len() < PROMQL_MAX_RANGE_STEPS {
                ts.push(cur);
                cur = cur.saturating_add(eff_step);
            }
            ts
        } else {
            vec![end.timestamp_millis()]
        };

        type StreamEvents = (LabelMap, Vec<(i64, usize, Option<f64>)>);
        let mut per_stream: BTreeMap<String, StreamEvents> = BTreeMap::new();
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
            let body = row
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let Some((final_body, final_labels, unwrapped)) =
                apply_log_pipeline_stages(&pipeline.stages, body, stream_labels)
            else {
                continue;
            };
            let ts_ms = row
                .get("time")
                .and_then(Value::as_str)
                .and_then(|s| parse_datetime_str(s).ok())
                .map(|d| d.timestamp_millis())
                .unwrap_or_else(|| end.timestamp_millis());
            let sig = labels_signature(&final_labels);
            per_stream
                .entry(sig)
                .or_insert_with(|| (final_labels, Vec::new()))
                .1
                .push((ts_ms, final_body.len(), unwrapped));
        }

        let mut out = Vec::new();
        for (_, (labels, events)) in per_stream {
            let mut samples = Vec::new();
            for &ts in &eval_timestamps {
                let win: Vec<&(i64, usize, Option<f64>)> = events
                    .iter()
                    .filter(|(t, _, _)| *t > ts - range_ms && *t <= ts)
                    .collect();
                if win.is_empty() {
                    continue;
                }
                let val_opt = match func {
                    LogMetricFn::CountOverTime => Some(win.len() as f64),
                    LogMetricFn::Rate => Some(win.len() as f64 / range_secs),
                    LogMetricFn::BytesOverTime => Some(win.iter().map(|(_, b, _)| *b as f64).sum()),
                    LogMetricFn::BytesRate => {
                        Some(win.iter().map(|(_, b, _)| *b as f64).sum::<f64>() / range_secs)
                    }
                    LogMetricFn::SumOverTime => {
                        let nums: Vec<f64> = win.iter().filter_map(|(_, _, u)| *u).collect();
                        (!nums.is_empty()).then(|| nums.iter().sum())
                    }
                    LogMetricFn::AvgOverTime => {
                        let nums: Vec<f64> = win.iter().filter_map(|(_, _, u)| *u).collect();
                        (!nums.is_empty()).then(|| nums.iter().sum::<f64>() / nums.len() as f64)
                    }
                    LogMetricFn::MinOverTime => {
                        win.iter().filter_map(|(_, _, u)| *u).reduce(f64::min)
                    }
                    LogMetricFn::MaxOverTime => {
                        win.iter().filter_map(|(_, _, u)| *u).reduce(f64::max)
                    }
                };
                if let Some(value) = val_opt {
                    samples.push(SamplePoint { ts_ms: ts, value });
                }
            }
            if !samples.is_empty() {
                out.push(EvalSeries { labels, samples });
            }
        }
        out
    } else {
        // Fast ClickHouse SQL path honoring `step` and any `by (...)` grouping labels!
        let bucket_secs = (step_ms.unwrap_or(range_ms) / 1000).max(1) as u64;
        let agg_expr = match func {
            LogMetricFn::BytesRate | LogMetricFn::BytesOverTime => {
                "toFloat64(sum(length(coalesce(body, ''))))"
            }
            _ => "toFloat64(count())",
        };
        let mut stmt = Statement::from_sql(format!(
            "SELECT toStartOfInterval(time, INTERVAL {bucket_secs} SECOND) AS bucket, \
             lowerUTF8(coalesce(severityText, '')) AS detected_level, {agg_expr} AS cnt"
        ));
        for (idx, lbl) in extra_group_labels.iter().enumerate() {
            stmt.push_sql(", attributes[");
            stmt.push_text_param(lbl, ParamOptions::plain());
            stmt.push_sql(&format!("] AS g{idx}"));
        }
        stmt.push_sql(" FROM ");
        stmt.push_identifier(state.client.database());
        stmt.push_sql(".LogItemV3");
        build_logql_where_sql(&mut stmt, project_id, filter, pipeline, start, end);
        let mut grp = String::from(" GROUP BY bucket, detected_level");
        for idx in 0..extra_group_labels.len() {
            grp.push_str(&format!(", g{idx}"));
        }
        stmt.push_sql(&format!("{grp} ORDER BY bucket ASC LIMIT 10000"));

        let rows = match state
            .client
            .query_statement_json_values(&stmt, &QuerySettings::interactive())
            .await
        {
            Ok(r) => r,
            Err(e) if e.is_timeout() => {
                return loki_text_error(StatusCode::GATEWAY_TIMEOUT, "Request timed out");
            }
            Err(e) => return unexplained_failure(&e, None),
        };

        let eff_window_secs = if step_ms.is_some() {
            bucket_secs as f64
        } else {
            range_secs
        };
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
                LogMetricFn::CountOverTime | LogMetricFn::BytesOverTime => cnt,
                LogMetricFn::Rate | LogMetricFn::BytesRate => cnt / eff_window_secs,
                _ => cnt,
            };
            let mut labels = BTreeMap::new();
            if !level.is_empty() {
                labels.insert("detected_level".to_string(), level);
            }
            for (idx, lbl) in extra_group_labels.iter().enumerate() {
                if let Some(gv) = row
                    .get(format!("g{idx}"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    labels.insert(lbl.clone(), gv.to_string());
                }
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
        series_map.into_values().collect()
    };

    if let Some((agg_op, grouping, param_k)) = outer_agg {
        let param_expr = param_k.map(|k| PromExpr::Number(k as f64));
        series = eval_aggregation(*agg_op, grouping.as_ref(), param_expr.as_ref(), series);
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
    AxumQuery(query_params): AxumQuery<BTreeMap<String, String>>,
    body: Bytes,
) -> Response {
    let params = merge_query_and_body_params(query_params, &body);
    let (project_id, filter) = match authorize_loki_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let now_ns = i128::from(Utc::now().timestamp_millis()) * 1_000_000;
    let end = ns_to_utc(parse_loki_time_ns(params.get("end"), now_ns).unwrap_or(now_ns));
    let start = ns_to_utc(
        parse_loki_time_ns(params.get("start"), now_ns - 3_600_000_000_000)
            .unwrap_or(now_ns - 3_600_000_000_000),
    );

    let mut stmt = Statement::from_sql("SELECT DISTINCT arrayJoin(attributeKeys) AS label FROM ");
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".LogItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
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
        Err(e) => unexplained_failure(&e, None),
    }
}

async fn loki_label_values(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Path(label_name): Path<String>,
    AxumQuery(params): AxumQuery<BTreeMap<String, String>>,
) -> Response {
    let (project_id, filter) = match authorize_loki_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let now_ns = i128::from(Utc::now().timestamp_millis()) * 1_000_000;
    let end = ns_to_utc(parse_loki_time_ns(params.get("end"), now_ns).unwrap_or(now_ns));
    let start = ns_to_utc(
        parse_loki_time_ns(params.get("start"), now_ns - 3_600_000_000_000)
            .unwrap_or(now_ns - 3_600_000_000_000),
    );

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
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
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
        Err(e) => unexplained_failure(&e, None),
    }
}

async fn loki_series(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    AxumQuery(query_params): AxumQuery<BTreeMap<String, String>>,
    body: Bytes,
) -> Response {
    let params = merge_query_and_body_params(query_params, &body);
    let (project_id, filter) = match authorize_loki_caller(&state, &headers).await {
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
            stages: Vec::new(),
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
        Err(e) => unexplained_failure(&e, None),
    }
}

async fn loki_buildinfo(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
) -> Response {
    if let Err(resp) = authorize_loki_caller(&state, &headers).await {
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
