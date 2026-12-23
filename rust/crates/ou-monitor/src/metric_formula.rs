//! Shunting-yard metric formula evaluator (`MetricFormulaEvaluator.ts`) and
//! PromQL metric monitor evaluator over ClickHouse `MetricItemV3`
//! (`PromQLMetricMonitor.ts`).
//!
//! - [`evaluate_metric_formula`]: parses and evaluates formulas such as
//!   `"$A + $B * 2"`, `"(a - b) / a * 100"`, `"-a ^ 2"` point-by-point against
//!   time-aligned metric series (and group-aware series when grouped attributes
//!   are present).
//! - [`evaluate_promql_query`]: parses and evaluates PromQL expressions for
//!   metric monitors over ClickHouse `MetricItemV3` across the rolling window
//!   (selectors with `=`, `!=`, `=~`, `!~`, range vectors `[5m]`, range
//!   functions `rate`/`increase`/`irate`/`avg_over_time`/`sum_over_time`/
//!   `min_over_time`/`max_over_time`/`count_over_time`/`delta`, aggregations
//!   `sum`/`avg`/`min`/`max`/`count` with `by`/`without`, binary arithmetic,
//!   and scalar constants).

use crate::infra_scoping::{ch_quote, ch_ts};
use crate::metric_zero_fill::{name_of, ZeroFill};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::ClickHouseClient;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use thiserror::Error;
use uuid::Uuid;

/// Maximum evaluation steps per PromQL monitor check (`PROMQL_MONITOR_MAX_EVALUATIONS`).
pub const PROMQL_MONITOR_MAX_EVALUATIONS: usize = 60;
/// Base step interval for PromQL monitor evaluations in milliseconds (`PROMQL_MONITOR_STEP_MS`).
pub const PROMQL_MONITOR_STEP_MS: i64 = 60_000;
/// How many series of a PromQL expression a check judges (`PROMQL_MONITOR_MAX_SERIES`).
pub const PROMQL_MONITOR_MAX_SERIES: usize = 100;
/// Maximum raw rows fetched per PromQL selector query.
const MAX_PROMQL_RAW_ROWS: usize = 100_000;

/// Errors raised when parsing or evaluating a metric formula or PromQL expression.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum FormulaError {
    #[error("{0}")]
    InvalidSyntax(String),
    #[error("Formula references unknown variable \"${0}\". Define a metric query with that alias first.")]
    UnknownVariable(String),
    #[error("PromQL query failed: {0}")]
    QueryFailed(String),
}

/// One time-series point produced by a metric query or formula evaluation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricPoint {
    pub timestamp: String,
    pub value: f64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attributes: BTreeMap<String, String>,
}

/// One named metric series (`alias` + ordered points).
#[derive(Debug, Clone, PartialEq)]
pub struct NamedMetricSeries {
    pub alias: String,
    pub points: Vec<MetricPoint>,
    pub is_grouped: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Number(String),
    Variable(String),
    Operator(Op),
    LeftParen,
    RightParen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    UnaryMinus,
    UnaryPlus,
    Pow,
    Mul,
    Div,
    Rem,
    Add,
    Sub,
}

impl Op {
    const fn precedence(self) -> u8 {
        match self {
            Self::UnaryMinus | Self::UnaryPlus => 4,
            Self::Pow => 3,
            Self::Mul | Self::Div | Self::Rem => 2,
            Self::Add | Self::Sub => 1,
        }
    }

    const fn is_right_associative(self) -> bool {
        matches!(self, Self::Pow | Self::UnaryMinus | Self::UnaryPlus)
    }

    const fn is_unary(self) -> bool {
        matches!(self, Self::UnaryMinus | Self::UnaryPlus)
    }
}

fn tokenize_formula(input: &str) -> Result<Vec<Token>, FormulaError> {
    let chars: Vec<char> = input.chars().collect();
    let mut tokens: Vec<Token> = Vec::new();
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if ch == '(' {
            tokens.push(Token::LeftParen);
            i += 1;
            continue;
        }
        if ch == ')' {
            tokens.push(Token::RightParen);
            i += 1;
            continue;
        }
        if ch.is_ascii_digit()
            || (ch == '.' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit())
        {
            let start = i;
            let mut has_dot = ch == '.';
            i += 1;
            while i < chars.len() {
                let c = chars[i];
                if c.is_ascii_digit() {
                    i += 1;
                } else if c == '.' && !has_dot {
                    has_dot = true;
                    i += 1;
                } else if (c == 'e' || c == 'E') && i + 1 < chars.len() {
                    i += 1;
                    if i < chars.len() && (chars[i] == '+' || chars[i] == '-') {
                        i += 1;
                    }
                } else {
                    break;
                }
            }
            let num: String = chars[start..i].iter().collect();
            if num.parse::<f64>().is_err() {
                return Err(FormulaError::InvalidSyntax(format!(
                    "Invalid numeric literal \"{num}\" in formula."
                )));
            }
            tokens.push(Token::Number(num));
            continue;
        }
        if ch == '$' || ch.is_ascii_alphabetic() || ch == '_' {
            if ch == '$' {
                i += 1;
            }
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            if i == start {
                return Err(FormulaError::InvalidSyntax(
                    "Expected variable name after \"$\".".to_string(),
                ));
            }
            let name: String = chars[start..i].iter().collect();
            tokens.push(Token::Variable(name.to_ascii_lowercase()));
            continue;
        }
        let prev_expects_operand = matches!(
            tokens.last(),
            None | Some(Token::Operator(_) | Token::LeftParen)
        );
        let op = match ch {
            '+' => {
                if prev_expects_operand {
                    Op::UnaryPlus
                } else {
                    Op::Add
                }
            }
            '-' => {
                if prev_expects_operand {
                    Op::UnaryMinus
                } else {
                    Op::Sub
                }
            }
            '*' => Op::Mul,
            '/' => Op::Div,
            '%' => Op::Rem,
            '^' => Op::Pow,
            other => {
                return Err(FormulaError::InvalidSyntax(format!(
                    "Unexpected character \"{other}\" in formula."
                )));
            }
        };
        tokens.push(Token::Operator(op));
        i += 1;
    }

    Ok(tokens)
}

fn to_rpn(formula: &str) -> Result<Vec<Token>, FormulaError> {
    let tokens = tokenize_formula(formula)?;
    if tokens.is_empty() {
        return Ok(Vec::new());
    }

    let mut output: Vec<Token> = Vec::with_capacity(tokens.len());
    let mut stack: Vec<Token> = Vec::new();

    for token in tokens {
        match token {
            Token::Number(_) | Token::Variable(_) => output.push(token),
            Token::Operator(op) => {
                while let Some(&Token::Operator(top)) = stack.last() {
                    let higher = top.precedence() > op.precedence();
                    let equal_left =
                        top.precedence() == op.precedence() && !op.is_right_associative();
                    if higher || equal_left {
                        if let Some(popped) = stack.pop() {
                            output.push(popped);
                        }
                    } else {
                        break;
                    }
                }
                stack.push(Token::Operator(op));
            }
            Token::LeftParen => stack.push(Token::LeftParen),
            Token::RightParen => {
                let mut matched = false;
                while let Some(top) = stack.pop() {
                    if top == Token::LeftParen {
                        matched = true;
                        break;
                    }
                    output.push(top);
                }
                if !matched {
                    return Err(FormulaError::InvalidSyntax(
                        "Mismatched closing parenthesis in formula.".to_string(),
                    ));
                }
            }
        }
    }

    while let Some(top) = stack.pop() {
        if top == Token::LeftParen {
            return Err(FormulaError::InvalidSyntax(
                "Unclosed parenthesis in formula.".to_string(),
            ));
        }
        output.push(top);
    }

    // Validate stack arity statically.
    let mut depth: i32 = 0;
    for tok in &output {
        match tok {
            Token::Number(_) | Token::Variable(_) => depth += 1,
            Token::Operator(op) => {
                if op.is_unary() {
                    if depth < 1 {
                        return Err(FormulaError::InvalidSyntax(
                            "Unary operator missing operand.".to_string(),
                        ));
                    }
                } else {
                    if depth < 2 {
                        return Err(FormulaError::InvalidSyntax(
                            "Binary operator missing operand.".to_string(),
                        ));
                    }
                    depth -= 1;
                }
            }
            Token::LeftParen | Token::RightParen => {}
        }
    }
    if depth != 1 {
        return Err(FormulaError::InvalidSyntax(
            "Malformed formula expression.".to_string(),
        ));
    }

    Ok(output)
}

fn eval_rpn(rpn: &[Token], values: &HashMap<String, f64>) -> Option<f64> {
    let mut stack: Vec<f64> = Vec::with_capacity(rpn.len());
    for tok in rpn {
        match tok {
            Token::Number(s) => {
                let n = s.parse::<f64>().ok()?;
                stack.push(n);
            }
            Token::Variable(name) => {
                let &v = values.get(name)?;
                stack.push(v);
            }
            Token::Operator(op) => {
                if op.is_unary() {
                    let a = stack.pop()?;
                    let res = match op {
                        Op::UnaryMinus => -a,
                        Op::UnaryPlus => a,
                        _ => return None,
                    };
                    stack.push(res);
                } else {
                    let b = stack.pop()?;
                    let a = stack.pop()?;
                    let res = match op {
                        Op::Add => a + b,
                        Op::Sub => a - b,
                        Op::Mul => a * b,
                        Op::Div => {
                            if b == 0.0 {
                                return None;
                            }
                            a / b
                        }
                        Op::Rem => {
                            if b == 0.0 {
                                return None;
                            }
                            a % b
                        }
                        Op::Pow => a.powf(b),
                        Op::UnaryMinus | Op::UnaryPlus => return None,
                    };
                    if !res.is_finite() {
                        return None;
                    }
                    stack.push(res);
                }
            }
            Token::LeftParen | Token::RightParen => return None,
        }
    }
    stack.pop().filter(|v| v.is_finite())
}

fn group_key_of(attrs: &BTreeMap<String, String>) -> String {
    if attrs.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for (idx, (k, v)) in attrs.iter().enumerate() {
        if idx > 0 {
            out.push('\x1f');
        }
        out.push_str(k);
        out.push('=');
        out.push_str(v);
    }
    out
}

/// The variables a formula reads, or none when it cannot be read.
pub(crate) fn formula_variables(formula: &str) -> Vec<String> {
    let tokens = to_rpn(formula).unwrap_or_default();
    tokens
        .into_iter()
        .filter_map(|token| match token {
            Token::Variable(name) => Some(name),
            _ => None,
        })
        .collect()
}

/// A series group of one variable: its labels and its points.
type SeriesGroup<'a> = (&'a BTreeMap<String, String>, Vec<&'a MetricPoint>);

/// The series groups of each variable of a formula, by the group's key.
type GroupsByVariable<'a> = HashMap<&'a str, BTreeMap<String, SeriesGroup<'a>>>;

/// Evaluates `formula` against `series` (matched by case-insensitive alias, with or without a
/// leading `$`): a point in each step that every variable has one in, and one series for each
/// group that the grouped variables have in common.
///
/// A variable that counts what happened has no point where nothing did, and `zero_fill` says
/// where it is read as 0 instead.
pub fn evaluate_metric_formula(
    formula: &str,
    series: &[NamedMetricSeries],
    zero_fill: &ZeroFill,
) -> Result<Vec<MetricPoint>, FormulaError> {
    let trimmed = formula.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let rpn = to_rpn(trimmed)?;
    if rpn.is_empty() {
        return Ok(Vec::new());
    }

    let by_name: HashMap<String, &NamedMetricSeries> = series
        .iter()
        .map(|series| (name_of(&series.alias), series))
        .filter(|(name, _)| !name.is_empty())
        .collect();
    let mut referenced: Vec<&str> = Vec::new();
    for token in &rpn {
        if let Token::Variable(name) = token {
            if !by_name.contains_key(name) {
                return Err(FormulaError::UnknownVariable(name.clone()));
            }
            if !referenced.contains(&name.as_str()) {
                referenced.push(name);
            }
        }
    }

    // Constant formula with no variable references.
    if referenced.is_empty() {
        return match eval_rpn(&rpn, &HashMap::new()) {
            Some(v) => Ok(vec![MetricPoint {
                timestamp: Utc::now().to_rfc3339(),
                value: v,
                attributes: BTreeMap::new(),
            }]),
            None => Ok(Vec::new()),
        };
    }

    let mut groups: GroupsByVariable<'_> = HashMap::new();
    for name in &referenced {
        let mut of_variable: BTreeMap<String, SeriesGroup<'_>> = BTreeMap::new();
        for point in by_name
            .get(*name)
            .into_iter()
            .flat_map(|series| &series.points)
        {
            let (_, points) = of_variable
                .entry(group_key_of(&point.attributes))
                .or_insert_with(|| (&point.attributes, Vec::new()));
            points.push(point);
        }
        groups.insert(name, of_variable);
    }
    let points_of = |name: &str| {
        let series = by_name.get(name);
        series.map_or_else(Vec::new, |series| series.points.iter().collect())
    };

    // A single series of every variable: joined by time alone, whatever its labels are.
    if groups.values().all(|groups| groups.len() < 2) {
        let labels = referenced
            .iter()
            .filter_map(|name| Some(&points_of(name).first()?.attributes))
            .find(|labels| !labels.is_empty())
            .cloned()
            .unwrap_or_default();
        let variables = referenced
            .iter()
            .map(|name| (*name, points_of(name), zero_fill.is_counting(name)))
            .collect::<Vec<_>>();
        return Ok(evaluate_pointwise(&rpn, &variables, &labels, zero_fill));
    }

    // Once a variable has several series, one whose query is grouped is matched by group even
    // with a single one. The others are the same for every group.
    let grouped: Vec<&str> = referenced
        .iter()
        .copied()
        .filter(|name| {
            let is_declared = by_name.get(*name).is_some_and(|series| series.is_grouped);
            match groups.get(name).map_or(0, BTreeMap::len) {
                0 => false,
                1 => is_declared,
                _ => true,
            }
        })
        .collect();
    let filled = filled_across_groups(&grouped, &groups, zero_fill);
    let required: Vec<&str> = grouped
        .iter()
        .copied()
        .filter(|name| !filled.contains(name))
        .collect();
    let keys_of = |name: &str| -> BTreeSet<&String> {
        let groups = groups.get(name).into_iter();
        groups.flat_map(BTreeMap::keys).collect()
    };
    // The groups that every variable has which must have a point, or any of the counts' own.
    let common_keys: BTreeSet<&String> = match required.split_first() {
        Some((first, others)) => others.iter().fold(keys_of(first), |common, name| {
            common.intersection(&keys_of(name)).copied().collect()
        }),
        None => filled.iter().flat_map(|name| keys_of(name)).collect(),
    };

    let mut out = Vec::new();
    for key in common_keys {
        let group_of = |name: &str| groups.get(name)?.get(key);
        let labels = required
            .iter()
            .chain(&filled)
            .find_map(|name| group_of(name))
            .map(|(labels, _)| (*labels).clone())
            .unwrap_or_default();
        let variables = referenced
            .iter()
            .map(|name| {
                let is_counting = zero_fill.is_counting(name);
                if grouped.contains(name) {
                    let points = group_of(name).map(|(_, points)| points.clone());
                    let is_filled = is_counting && filled.contains(name);
                    (*name, points.unwrap_or_default(), is_filled)
                } else {
                    (*name, points_of(name), is_counting)
                }
            })
            .collect::<Vec<_>>();
        out.extend(evaluate_pointwise(&rpn, &variables, &labels, zero_fill));
    }
    Ok(out)
}

/// The grouped counts that are 0 in a group they have no series of: a service with requests and
/// no failure has no series of failures. Only those that are grouped by the same attributes as
/// the groups are: counts by service and by region are never filled into each other's.
fn filled_across_groups<'a>(
    grouped: &[&'a str],
    groups: &GroupsByVariable<'_>,
    zero_fill: &ZeroFill,
) -> Vec<&'a str> {
    let attributes_of = |name: &str| -> Vec<&String> {
        let first = groups.get(name).and_then(|groups| groups.values().next());
        first.map_or_else(Vec::new, |(labels, _)| labels.keys().collect())
    };
    let (counts, others): (Vec<&str>, Vec<&str>) = grouped
        .iter()
        .copied()
        .partition(|name| zero_fill.is_counting(name) && !attributes_of(name).is_empty());
    let attributes = match others.first().or(counts.first()) {
        Some(name) => attributes_of(name),
        None => return Vec::new(),
    };
    let alike: Vec<&str> = counts
        .iter()
        .copied()
        .filter(|name| attributes_of(name) == attributes)
        .collect();
    if others.is_empty() && alike.len() < counts.len() {
        return Vec::new();
    }
    alike
}

/// The formula in each step that every variable has a point in, or is read as 0 in: a variable
/// with `true` is, where the step's points are in. Each has its name and its points.
fn evaluate_pointwise(
    rpn: &[Token],
    variables: &[(&str, Vec<&MetricPoint>, bool)],
    labels: &BTreeMap<String, String>,
    zero_fill: &ZeroFill,
) -> Vec<MetricPoint> {
    let mut steps: BTreeMap<&str, HashMap<String, f64>> = BTreeMap::new();
    for (name, points, _) in variables {
        for point in points {
            let values = steps.entry(&point.timestamp).or_default();
            values.insert((*name).to_string(), point.value);
        }
    }
    let mut out = Vec::new();
    for (timestamp, mut values) in steps {
        let missing: Vec<_> = variables
            .iter()
            .filter(|(name, ..)| !values.contains_key(*name))
            .collect();
        let is_filled = || {
            missing.iter().all(|(.., is_counting)| *is_counting) && zero_fill.is_settled(timestamp)
        };
        if !missing.is_empty() && !is_filled() {
            continue;
        }
        for (name, ..) in missing {
            values.insert((*name).to_string(), 0.0);
        }
        if let Some(value) = eval_rpn(rpn, &values) {
            out.push(MetricPoint {
                timestamp: timestamp.to_string(),
                value,
                attributes: labels.clone(),
            });
        }
    }
    out
}

// ============================================================================
// PromQL Query Parser & ClickHouse MetricItemV3 Evaluator
// ============================================================================

/// PromQL evaluation schedule matching `getPromQLMonitorEvaluationTimes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromQLEvaluationTimes {
    pub start_ms: i64,
    pub end_ms: i64,
    pub step_ms: i64,
}

/// Computes evaluation timestamps over `[start, end]`, matching `PromQLMetricMonitor.ts`.
pub fn promql_evaluation_times(start: DateTime<Utc>, end: DateTime<Utc>) -> PromQLEvaluationTimes {
    let end_ms = end.timestamp_millis();
    let window_ms = (end_ms - start.timestamp_millis()).max(0);
    let mut step_ms = PROMQL_MONITOR_STEP_MS;
    let max_evals = PROMQL_MONITOR_MAX_EVALUATIONS as i64;
    if window_ms > step_ms * max_evals {
        let raw_mins = ((window_ms as f64) / (max_evals as f64) / 60_000.0).ceil() as i64;
        step_ms = raw_mins.max(1) * 60_000;
    }
    let evaluations = (window_ms / step_ms).max(1);
    PromQLEvaluationTimes {
        start_ms: end_ms - (evaluations - 1) * step_ms,
        end_ms,
        step_ms,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LabelMatchOp {
    Eq,
    Neq,
    Regex,
    NotRegex,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LabelMatcher {
    name: String,
    op: LabelMatchOp,
    value: String,
}

#[derive(Debug, Clone, PartialEq)]
enum PromExpr {
    Number(f64),
    Selector {
        metric_name: Option<String>,
        matchers: Vec<LabelMatcher>,
        range_secs: Option<i64>,
    },
    RangeFunc {
        func: String,
        selector: Box<PromExpr>,
    },
    Aggregation {
        op: String,
        grouping: Option<(bool, Vec<String>)>, // Some((is_without, labels))
        inner: Box<PromExpr>,
    },
    Unary {
        neg: bool,
        inner: Box<PromExpr>,
    },
    Binary {
        op: char,
        left: Box<PromExpr>,
        right: Box<PromExpr>,
    },
}

/// How deep a monitor's PromQL may nest: in parentheses, calls, aggregations and signs, and in the
/// operators that hold other operators. Every expression is read, evaluated and freed one level at
/// a time, so one nested deeper would exhaust the stack, which ends the process; the metrics
/// explorer holds its queries to the same depth.
const MAX_PROMQL_DEPTH: usize = 128;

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

    fn too_deep() -> FormulaError {
        FormulaError::InvalidSyntax("The PromQL expression is nested too deeply.".to_string())
    }

    /// Reads an expression nested in the one being read, refusing one nested too deeply.
    fn nested(
        &mut self,
        read: impl FnOnce(&mut Self) -> Result<PromExpr, FormulaError>,
    ) -> Result<PromExpr, FormulaError> {
        if self.depth >= MAX_PROMQL_DEPTH {
            return Err(Self::too_deep());
        }
        self.depth += 1;
        let expr = read(self);
        self.depth -= 1;
        expr
    }

    /// Notes an expression over one of `left_height` and the one read last.
    fn over(&mut self, left_height: usize) -> Result<(), FormulaError> {
        self.height = left_height.max(self.height) + 1;
        if self.height > MAX_PROMQL_DEPTH {
            return Err(Self::too_deep());
        }
        Ok(())
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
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

    fn peek(&mut self) -> Option<char> {
        self.skip_ws();
        self.rest().chars().next()
    }

    fn consume_char(&mut self, expected: char) -> bool {
        self.skip_ws();
        if self.rest().starts_with(expected) {
            self.pos += expected.len_utf8();
            true
        } else {
            false
        }
    }

    fn parse_ident(&mut self) -> Option<String> {
        self.skip_ws();
        let start = self.pos;
        for (idx, ch) in self.rest().char_indices() {
            let valid = if idx == 0 {
                ch.is_ascii_alphabetic() || ch == '_' || ch == ':'
            } else {
                ch.is_ascii_alphanumeric() || ch == '_' || ch == ':' || ch == '.'
            };
            if valid {
                self.pos = start + idx + ch.len_utf8();
            } else {
                break;
            }
        }
        (self.pos > start).then(|| self.src[start..self.pos].to_string())
    }

    fn parse_quoted_string(&mut self) -> Result<String, FormulaError> {
        self.skip_ws();
        let Some(quote) = self
            .rest()
            .chars()
            .next()
            .filter(|&c| c == '"' || c == '\'' || c == '`')
        else {
            return Err(FormulaError::InvalidSyntax(
                "Expected quoted label value in PromQL matcher.".to_string(),
            ));
        };
        self.pos += quote.len_utf8();
        let mut out = String::new();
        let mut chars = self.rest().chars().peekable();
        while let Some(ch) = chars.next() {
            self.pos += ch.len_utf8();
            if ch == quote {
                return Ok(out);
            }
            if ch == '\\' && quote != '`' {
                if let Some(esc) = chars.next() {
                    self.pos += esc.len_utf8();
                    match esc {
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'r' => out.push('\r'),
                        other => out.push(other),
                    }
                }
            } else {
                out.push(ch);
            }
        }
        Err(FormulaError::InvalidSyntax(
            "Unterminated string literal in PromQL.".to_string(),
        ))
    }

    fn parse_expr(&mut self) -> Result<PromExpr, FormulaError> {
        self.nested(Self::parse_add_sub)
    }

    fn parse_add_sub(&mut self) -> Result<PromExpr, FormulaError> {
        let mut left = self.parse_mul_div()?;
        loop {
            let left_height = self.height;
            match self.peek() {
                Some('+') => {
                    self.pos += 1;
                    let right = self.parse_mul_div()?;
                    self.over(left_height)?;
                    left = PromExpr::Binary {
                        op: '+',
                        left: Box::new(left),
                        right: Box::new(right),
                    };
                }
                Some('-') => {
                    self.pos += 1;
                    let right = self.parse_mul_div()?;
                    self.over(left_height)?;
                    left = PromExpr::Binary {
                        op: '-',
                        left: Box::new(left),
                        right: Box::new(right),
                    };
                }
                _ => break,
            }
        }
        Ok(left)
    }

    fn parse_mul_div(&mut self) -> Result<PromExpr, FormulaError> {
        let mut left = self.parse_pow()?;
        while let Some(op @ ('*' | '/' | '%')) = self.peek() {
            self.pos += 1;
            let left_height = self.height;
            let right = self.parse_pow()?;
            self.over(left_height)?;
            left = PromExpr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_pow(&mut self) -> Result<PromExpr, FormulaError> {
        let left = self.parse_unary()?;
        if self.consume_char('^') {
            let left_height = self.height;
            let right = self.nested(Self::parse_pow)?;
            self.over(left_height)?;
            return Ok(PromExpr::Binary {
                op: '^',
                left: Box::new(left),
                right: Box::new(right),
            });
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<PromExpr, FormulaError> {
        if self.consume_char('-') {
            let inner = self.nested(Self::parse_unary)?;
            self.over(0)?;
            return Ok(PromExpr::Unary {
                neg: true,
                inner: Box::new(inner),
            });
        }
        if self.consume_char('+') {
            let inner = self.nested(Self::parse_unary)?;
            self.over(0)?;
            return Ok(PromExpr::Unary {
                neg: false,
                inner: Box::new(inner),
            });
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<PromExpr, FormulaError> {
        // A leaf, unless what is read below holds more.
        self.height = 1;
        self.skip_ws();
        if self.consume_char('(') {
            let expr = self.parse_expr()?;
            if !self.consume_char(')') {
                return Err(FormulaError::InvalidSyntax(
                    "Unclosed '(' in PromQL expression.".to_string(),
                ));
            }
            return Ok(expr);
        }

        if let Some(ch) = self.peek() {
            if ch.is_ascii_digit() || ch == '.' {
                let start = self.pos;
                while let Some(c) = self.rest().chars().next() {
                    if c.is_ascii_digit() || c == '.' || c == 'e' || c == 'E' {
                        self.pos += c.len_utf8();
                    } else {
                        break;
                    }
                }
                let raw = &self.src[start..self.pos];
                let num = raw.parse::<f64>().map_err(|_| {
                    FormulaError::InvalidSyntax(format!("Invalid number \"{raw}\" in PromQL."))
                })?;
                return Ok(PromExpr::Number(num));
            }
            if ch == '{' {
                let matchers = self.parse_label_matchers()?;
                let range_secs = self.parse_optional_range()?;
                return Ok(PromExpr::Selector {
                    metric_name: None,
                    matchers,
                    range_secs,
                });
            }
        }

        let ident = self.parse_ident().ok_or_else(|| {
            FormulaError::InvalidSyntax(format!(
                "Unexpected token near \"{}\" in PromQL.",
                self.rest().chars().take(24).collect::<String>()
            ))
        })?;
        let lower = ident.to_ascii_lowercase();

        // Aggregation operator: sum / avg / min / max / count / stddev
        if matches!(
            lower.as_str(),
            "sum" | "avg" | "min" | "max" | "count" | "stddev"
        ) {
            let saved = self.pos;
            let pre_group = self.try_parse_grouping()?;
            if self.consume_char('(') {
                let inner = self.parse_expr()?;
                if !self.consume_char(')') {
                    return Err(FormulaError::InvalidSyntax(format!(
                        "Unclosed '(' in {lower}(...) aggregation."
                    )));
                }
                let post_group = if pre_group.is_none() {
                    self.try_parse_grouping()?
                } else {
                    None
                };
                self.over(0)?;
                return Ok(PromExpr::Aggregation {
                    op: lower,
                    grouping: pre_group.or(post_group),
                    inner: Box::new(inner),
                });
            }
            self.pos = saved;
        }

        // Range or instant function call: rate(metric[5m]), avg_over_time(metric[5m]), etc.
        if self.consume_char('(') {
            let inner = self.parse_expr()?;
            if !self.consume_char(')') {
                return Err(FormulaError::InvalidSyntax(format!(
                    "Unclosed '(' in {ident}(...)."
                )));
            }
            self.over(0)?;
            return Ok(PromExpr::RangeFunc {
                func: lower,
                selector: Box::new(inner),
            });
        }

        // Metric selector: metric_name{...}[5m]
        let matchers = if self.peek() == Some('{') {
            self.parse_label_matchers()?
        } else {
            Vec::new()
        };
        let range_secs = self.parse_optional_range()?;
        Ok(PromExpr::Selector {
            metric_name: Some(ident),
            matchers,
            range_secs,
        })
    }

    fn try_parse_grouping(&mut self) -> Result<Option<(bool, Vec<String>)>, FormulaError> {
        let saved = self.pos;
        let Some(kw) = self.parse_ident() else {
            self.pos = saved;
            return Ok(None);
        };
        let is_without = match kw.to_ascii_lowercase().as_str() {
            "by" => false,
            "without" => true,
            _ => {
                self.pos = saved;
                return Ok(None);
            }
        };
        if !self.consume_char('(') {
            return Err(FormulaError::InvalidSyntax(format!(
                "Expected '(' after \"{kw}\" in PromQL."
            )));
        }
        let mut labels = Vec::new();
        while self.peek() != Some(')') {
            let label = self.parse_ident().ok_or_else(|| {
                FormulaError::InvalidSyntax("Expected label name in grouping clause.".to_string())
            })?;
            labels.push(label);
            if !self.consume_char(',') {
                break;
            }
        }
        if !self.consume_char(')') {
            return Err(FormulaError::InvalidSyntax(
                "Unclosed ')' in grouping clause.".to_string(),
            ));
        }
        Ok(Some((is_without, labels)))
    }

    fn parse_label_matchers(&mut self) -> Result<Vec<LabelMatcher>, FormulaError> {
        if !self.consume_char('{') {
            return Ok(Vec::new());
        }
        let mut matchers = Vec::new();
        while self.peek() != Some('}') {
            let name = self.parse_ident().ok_or_else(|| {
                FormulaError::InvalidSyntax("Expected label name inside '{...}'.".to_string())
            })?;
            self.skip_ws();
            let op = if self.rest().starts_with("=~") {
                self.pos += 2;
                LabelMatchOp::Regex
            } else if self.rest().starts_with("!~") {
                self.pos += 2;
                LabelMatchOp::NotRegex
            } else if self.rest().starts_with("!=") {
                self.pos += 2;
                LabelMatchOp::Neq
            } else if self.rest().starts_with('=') {
                self.pos += 1;
                LabelMatchOp::Eq
            } else {
                return Err(FormulaError::InvalidSyntax(format!(
                    "Expected matcher operator (=, !=, =~, !~) after \"{name}\"."
                )));
            };
            let value = self.parse_quoted_string()?;
            matchers.push(LabelMatcher { name, op, value });
            if !self.consume_char(',') {
                break;
            }
        }
        if !self.consume_char('}') {
            return Err(FormulaError::InvalidSyntax(
                "Unclosed '{' in PromQL label matcher.".to_string(),
            ));
        }
        Ok(matchers)
    }

    fn parse_optional_range(&mut self) -> Result<Option<i64>, FormulaError> {
        if !self.consume_char('[') {
            return Ok(None);
        }
        self.skip_ws();
        let start = self.pos;
        while let Some(c) = self.rest().chars().next() {
            if c == ']' {
                break;
            }
            self.pos += c.len_utf8();
        }
        let raw = self.src[start..self.pos].trim().to_string();
        if !self.consume_char(']') {
            return Err(FormulaError::InvalidSyntax(
                "Unclosed '[' in PromQL range selector.".to_string(),
            ));
        }
        let secs = parse_promql_duration_secs(&raw).ok_or_else(|| {
            FormulaError::InvalidSyntax(format!("Invalid PromQL duration \"{raw}\"."))
        })?;
        Ok(Some(secs))
    }
}

/// Parses a PromQL duration literal (e.g. `"30s"`, `"5m"`, `"1h"`, `"1h30m"`, `"2d"`) into seconds.
pub fn parse_promql_duration_secs(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut total: i64 = 0;
    let mut parsed_any = false;
    while i < bytes.len() {
        let num_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == num_start {
            return None;
        }
        let amount = s[num_start..i].parse::<i64>().ok()?;
        let unit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        let unit = &s[unit_start..i];
        let mult = match unit {
            "ms" => {
                total = total.saturating_add((amount / 1000).max(1));
                parsed_any = true;
                continue;
            }
            "s" => 1,
            "m" => 60,
            "h" => 3600,
            "d" => 86_400,
            "w" => 7 * 86_400,
            "y" => 365 * 86_400,
            _ => return None,
        };
        total = total.saturating_add(amount.saturating_mul(mult));
        parsed_any = true;
    }
    (parsed_any && (1..=MAX_PROMQL_DURATION_SECS).contains(&total)).then_some(total)
}

/// The longest duration PromQL holds, in seconds: 292 years, Prometheus's own (Go's
/// `time.Duration`). A longer one is refused, as Prometheus refuses it.
const MAX_PROMQL_DURATION_SECS: i64 = i64::MAX / 1_000_000_000;

/// One series produced by a PromQL evaluation.
#[derive(Debug, Clone, PartialEq)]
pub struct PromQLSeriesOutput {
    pub labels: BTreeMap<String, String>,
    pub points: Vec<MetricPoint>,
}

impl PromQLSeriesOutput {
    /// The labels its records carry, which leave out the metric's name, and their fingerprint.
    fn identity(&self) -> (Map<String, Value>, String) {
        let labels: Map<String, Value> = self
            .labels
            .iter()
            .filter(|(name, _)| *name != "__name__")
            .map(|(name, value)| (name.clone(), Value::String(value.clone())))
            .collect();
        let fingerprint = crate::grouping::compute_series_fingerprint(&labels);
        (labels, fingerprint)
    }
}

/// Result of evaluating a PromQL query over ClickHouse `MetricItemV3`.
#[derive(Debug, Clone, PartialEq)]
pub struct PromQLResult {
    pub series: Vec<PromQLSeriesOutput>,
}

impl PromQLResult {
    /// Keeps the series a check judges, [`PROMQL_MONITOR_MAX_SERIES`] of them
    /// (`limitPromQLMonitorSeries`): first those an open incident or alert is about - `open`, by
    /// fingerprint - which would else be resolved as if they had recovered, and then the rest by
    /// their labels, so that the same ones are judged check after check.
    pub(crate) fn keep_judged_series(&mut self, open: &HashSet<String>) {
        let is_open = |series: &PromQLSeriesOutput| open.contains(&series.identity().1);
        let (mut judged, mut rest): (Vec<_>, Vec<_>) = self.series.drain(..).partition(is_open);
        rest.sort_by(|a, b| a.labels.cmp(&b.labels));
        judged.append(&mut rest);
        judged.truncate(PROMQL_MONITOR_MAX_SERIES);
        self.series = judged;
    }
}

/// Evaluates a PromQL expression against ClickHouse `MetricItemV3` for `project_id`
/// over `[start, end]`, optionally scoped to `service_ids`.
pub async fn evaluate_promql_query(
    client: &ClickHouseClient,
    project_id: Uuid,
    query: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    service_ids: &[String],
) -> Result<PromQLResult, FormulaError> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err(FormulaError::InvalidSyntax(
            "PromQL query cannot be empty.".to_string(),
        ));
    }
    let mut parser = PromParser::new(trimmed);
    let expr = parser.parse_expr()?;
    parser.skip_ws();
    if !parser.rest().is_empty() {
        return Err(FormulaError::InvalidSyntax(format!(
            "Unexpected trailing input \"{}\" in PromQL expression.",
            parser.rest()
        )));
    }

    let times = promql_evaluation_times(start, end);
    let mut eval_timestamps: Vec<i64> = Vec::new();
    let mut t = times.start_ms;
    while t <= times.end_ms {
        eval_timestamps.push(t);
        if times.step_ms <= 0 {
            break;
        }
        t += times.step_ms;
    }

    let series = eval_prom_expr(client, project_id, service_ids, &expr, &eval_timestamps).await?;
    Ok(PromQLResult { series })
}

fn eval_prom_expr<'a>(
    client: &'a ClickHouseClient,
    project_id: Uuid,
    service_ids: &'a [String],
    expr: &'a PromExpr,
    eval_timestamps: &'a [i64],
) -> Pin<Box<dyn Future<Output = Result<Vec<PromQLSeriesOutput>, FormulaError>> + Send + 'a>> {
    Box::pin(async move {
        match expr {
            PromExpr::Number(n) => {
                let points = eval_timestamps
                    .iter()
                    .map(|&ms| MetricPoint {
                        timestamp: ms_to_rfc3339(ms),
                        value: *n,
                        attributes: BTreeMap::new(),
                    })
                    .collect();
                Ok(vec![PromQLSeriesOutput {
                    labels: BTreeMap::new(),
                    points,
                }])
            }
            PromExpr::Selector {
                metric_name,
                matchers,
                range_secs,
            } => {
                let lookback = range_secs.unwrap_or(60).max(60);
                let raw = fetch_selector_series(
                    client,
                    project_id,
                    service_ids,
                    metric_name.as_deref(),
                    matchers,
                    eval_timestamps,
                    lookback,
                )
                .await?;
                let mut out = Vec::new();
                for (labels, samples) in raw {
                    let mut points = Vec::new();
                    for &eval_ms in eval_timestamps {
                        let min_ms = eval_ms - lookback * 1000;
                        // Instant selector picks latest sample in lookback window (staleness).
                        if let Some(&(_, v)) = samples
                            .iter()
                            .rev()
                            .find(|&&(ts_ms, _)| ts_ms <= eval_ms && ts_ms >= min_ms)
                        {
                            points.push(MetricPoint {
                                timestamp: ms_to_rfc3339(eval_ms),
                                value: v,
                                attributes: labels.clone(),
                            });
                        }
                    }
                    if !points.is_empty() {
                        out.push(PromQLSeriesOutput { labels, points });
                    }
                }
                Ok(out)
            }
            PromExpr::RangeFunc { func, selector } => {
                let is_instant_scalar_func =
                    matches!(func.as_str(), "abs" | "ceil" | "floor" | "round" | "sqrt");
                if !is_instant_scalar_func {
                    if let PromExpr::Selector {
                        metric_name,
                        matchers,
                        range_secs,
                    } = selector.as_ref()
                    {
                        let range = range_secs.unwrap_or(300).max(1);
                        let raw = fetch_selector_series(
                            client,
                            project_id,
                            service_ids,
                            metric_name.as_deref(),
                            matchers,
                            eval_timestamps,
                            range,
                        )
                        .await?;
                        let mut out = Vec::new();
                        for (labels, samples) in raw {
                            let mut points = Vec::new();
                            for &eval_ms in eval_timestamps {
                                let win_start = eval_ms - range * 1000;
                                let in_win: Vec<(i64, f64)> = samples
                                    .iter()
                                    .copied()
                                    .filter(|&(ts_ms, _)| ts_ms >= win_start && ts_ms <= eval_ms)
                                    .collect();
                                if let Some(val) = compute_range_func(func, &in_win, range) {
                                    points.push(MetricPoint {
                                        timestamp: ms_to_rfc3339(eval_ms),
                                        value: val,
                                        attributes: labels.clone(),
                                    });
                                }
                            }
                            if !points.is_empty() {
                                out.push(PromQLSeriesOutput { labels, points });
                            }
                        }
                        return Ok(out);
                    }
                }
                // Scalar/instant function like abs(), ceil(), floor(), round(), sqrt()
                let inner_series =
                    eval_prom_expr(client, project_id, service_ids, selector, eval_timestamps)
                        .await?;
                let out = inner_series
                    .into_iter()
                    .map(|mut s| {
                        for pt in &mut s.points {
                            pt.value = match func.as_str() {
                                "abs" => pt.value.abs(),
                                "ceil" => pt.value.ceil(),
                                "floor" => pt.value.floor(),
                                "round" => pt.value.round(),
                                "sqrt" => pt.value.sqrt(),
                                _ => pt.value,
                            };
                        }
                        s.points.retain(|p| p.value.is_finite());
                        s
                    })
                    .filter(|s| !s.points.is_empty())
                    .collect();
                Ok(out)
            }
            PromExpr::Aggregation {
                op,
                grouping,
                inner,
            } => {
                let inner_series =
                    eval_prom_expr(client, project_id, service_ids, inner, eval_timestamps).await?;
                Ok(aggregate_prom_series(op, grouping.as_ref(), &inner_series))
            }
            PromExpr::Unary { neg, inner } => {
                let mut series =
                    eval_prom_expr(client, project_id, service_ids, inner, eval_timestamps).await?;
                if *neg {
                    for s in &mut series {
                        for pt in &mut s.points {
                            pt.value = -pt.value;
                        }
                    }
                }
                Ok(series)
            }
            PromExpr::Binary { op, left, right } => {
                let lhs =
                    eval_prom_expr(client, project_id, service_ids, left, eval_timestamps).await?;
                let rhs =
                    eval_prom_expr(client, project_id, service_ids, right, eval_timestamps).await?;
                Ok(combine_prom_binary(*op, &lhs, &rhs))
            }
        }
    })
}

fn compute_range_func(func: &str, samples: &[(i64, f64)], range_secs: i64) -> Option<f64> {
    if samples.is_empty() {
        return None;
    }
    let val = match func {
        "avg_over_time" => samples.iter().map(|&(_, v)| v).sum::<f64>() / (samples.len() as f64),
        "sum_over_time" => samples.iter().map(|&(_, v)| v).sum::<f64>(),
        "min_over_time" => samples
            .iter()
            .map(|&(_, v)| v)
            .fold(f64::INFINITY, f64::min),
        "max_over_time" => samples
            .iter()
            .map(|&(_, v)| v)
            .fold(f64::NEG_INFINITY, f64::max),
        "count_over_time" => samples.len() as f64,
        "last_over_time" => samples.last()?.1,
        "delta" => {
            if samples.len() < 2 {
                return None;
            }
            samples.last()?.1 - samples.first()?.1
        }
        "changes" => {
            let mut count = 0u64;
            for w in samples.windows(2) {
                if (w[1].1 - w[0].1).abs() > f64::EPSILON {
                    count += 1;
                }
            }
            count as f64
        }
        "increase" | "rate" => {
            if samples.len() < 2 {
                return None;
            }
            let mut inc = 0.0;
            for w in samples.windows(2) {
                if w[1].1 >= w[0].1 {
                    inc += w[1].1 - w[0].1;
                } else {
                    // Counter reset
                    inc += w[1].1;
                }
            }
            if func == "increase" {
                inc
            } else {
                let dt_secs = ((samples.last()?.0 - samples.first()?.0) as f64 / 1000.0)
                    .max(1.0)
                    .min(range_secs.max(1) as f64);
                inc / dt_secs
            }
        }
        "irate" => {
            if samples.len() < 2 {
                return None;
            }
            let prev = samples[samples.len() - 2];
            let curr = samples[samples.len() - 1];
            let dt = ((curr.0 - prev.0) as f64 / 1000.0).max(1.0);
            let diff = if curr.1 >= prev.1 {
                curr.1 - prev.1
            } else {
                curr.1
            };
            diff / dt
        }
        _ => return None,
    };
    val.is_finite().then_some(val)
}

fn aggregate_prom_series(
    op: &str,
    grouping: Option<&(bool, Vec<String>)>,
    series: &[PromQLSeriesOutput],
) -> Vec<PromQLSeriesOutput> {
    // Group series by projected label set, then aggregate values per timestamp.
    let mut groups: BTreeMap<BTreeMap<String, String>, BTreeMap<String, Vec<f64>>> =
        BTreeMap::new();
    for s in series {
        let proj = match grouping {
            None => BTreeMap::new(),
            Some((false, by_labels)) => {
                let mut m = BTreeMap::new();
                for k in by_labels {
                    if let Some(v) = s.labels.get(k) {
                        m.insert(k.clone(), v.clone());
                    }
                }
                m
            }
            Some((true, without_labels)) => {
                let mut m = s.labels.clone();
                for k in without_labels {
                    m.remove(k);
                }
                m
            }
        };
        let ts_entry = groups.entry(proj).or_default();
        for pt in &s.points {
            ts_entry
                .entry(pt.timestamp.clone())
                .or_default()
                .push(pt.value);
        }
    }

    let mut out = Vec::new();
    for (labels, by_ts) in groups {
        let mut points = Vec::new();
        for (ts, vals) in by_ts {
            if vals.is_empty() {
                continue;
            }
            let agg = match op {
                "sum" => vals.iter().sum::<f64>(),
                "avg" => vals.iter().sum::<f64>() / (vals.len() as f64),
                "min" => vals.iter().copied().fold(f64::INFINITY, f64::min),
                "max" => vals.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                "count" => vals.len() as f64,
                "stddev" => {
                    let mean = vals.iter().sum::<f64>() / (vals.len() as f64);
                    let var =
                        vals.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (vals.len() as f64);
                    var.sqrt()
                }
                _ => continue,
            };
            if agg.is_finite() {
                points.push(MetricPoint {
                    timestamp: ts,
                    value: agg,
                    attributes: labels.clone(),
                });
            }
        }
        if !points.is_empty() {
            out.push(PromQLSeriesOutput { labels, points });
        }
    }
    out
}

fn combine_prom_binary(
    op: char,
    lhs: &[PromQLSeriesOutput],
    rhs: &[PromQLSeriesOutput],
) -> Vec<PromQLSeriesOutput> {
    let apply = |a: f64, b: f64| -> Option<f64> {
        let res = match op {
            '+' => a + b,
            '-' => a - b,
            '*' => a * b,
            '/' => {
                if b == 0.0 {
                    return None;
                }
                a / b
            }
            '%' => {
                if b == 0.0 {
                    return None;
                }
                a % b
            }
            '^' => a.powf(b),
            _ => return None,
        };
        res.is_finite().then_some(res)
    };

    let lhs_is_scalar = lhs.len() == 1 && lhs[0].labels.is_empty();
    let rhs_is_scalar = rhs.len() == 1 && rhs[0].labels.is_empty();

    let mut out = Vec::new();
    if rhs_is_scalar {
        let rhs_by_ts: HashMap<&str, f64> = rhs[0]
            .points
            .iter()
            .map(|p| (p.timestamp.as_str(), p.value))
            .collect();
        for l in lhs {
            let mut pts = Vec::new();
            for lp in &l.points {
                if let Some(&rv) = rhs_by_ts.get(lp.timestamp.as_str()) {
                    if let Some(v) = apply(lp.value, rv) {
                        pts.push(MetricPoint {
                            timestamp: lp.timestamp.clone(),
                            value: v,
                            attributes: l.labels.clone(),
                        });
                    }
                }
            }
            if !pts.is_empty() {
                out.push(PromQLSeriesOutput {
                    labels: l.labels.clone(),
                    points: pts,
                });
            }
        }
        return out;
    }

    if lhs_is_scalar {
        let lhs_by_ts: HashMap<&str, f64> = lhs[0]
            .points
            .iter()
            .map(|p| (p.timestamp.as_str(), p.value))
            .collect();
        for r in rhs {
            let mut pts = Vec::new();
            for rp in &r.points {
                if let Some(&lv) = lhs_by_ts.get(rp.timestamp.as_str()) {
                    if let Some(v) = apply(lv, rp.value) {
                        pts.push(MetricPoint {
                            timestamp: rp.timestamp.clone(),
                            value: v,
                            attributes: r.labels.clone(),
                        });
                    }
                }
            }
            if !pts.is_empty() {
                out.push(PromQLSeriesOutput {
                    labels: r.labels.clone(),
                    points: pts,
                });
            }
        }
        return out;
    }

    // Vector-to-vector matching on identical label sets.
    let rhs_map: HashMap<&BTreeMap<String, String>, &PromQLSeriesOutput> =
        rhs.iter().map(|s| (&s.labels, s)).collect();
    for l in lhs {
        let Some(r) = rhs_map.get(&l.labels) else {
            continue;
        };
        let rhs_by_ts: HashMap<&str, f64> = r
            .points
            .iter()
            .map(|p| (p.timestamp.as_str(), p.value))
            .collect();
        let mut pts = Vec::new();
        for lp in &l.points {
            if let Some(&rv) = rhs_by_ts.get(lp.timestamp.as_str()) {
                if let Some(v) = apply(lp.value, rv) {
                    pts.push(MetricPoint {
                        timestamp: lp.timestamp.clone(),
                        value: v,
                        attributes: l.labels.clone(),
                    });
                }
            }
        }
        if !pts.is_empty() {
            out.push(PromQLSeriesOutput {
                labels: l.labels.clone(),
                points: pts,
            });
        }
    }
    out
}

fn anchor_promql_regex(pattern: &str) -> String {
    format!("^(?:{pattern})$")
}

fn promql_matcher_clauses(metric_name: Option<&str>, matchers: &[LabelMatcher]) -> Vec<String> {
    let mut clauses = Vec::new();
    let mut effective_name = metric_name.map(ToString::to_string);
    for m in matchers {
        if m.name == "__name__" {
            match m.op {
                LabelMatchOp::Eq => effective_name = Some(m.value.clone()),
                LabelMatchOp::Neq => clauses.push(format!("name != {}", ch_quote(&m.value))),
                LabelMatchOp::Regex => clauses.push(format!(
                    "match(name, {})",
                    ch_quote(&anchor_promql_regex(&m.value))
                )),
                LabelMatchOp::NotRegex => clauses.push(format!(
                    "NOT match(name, {})",
                    ch_quote(&anchor_promql_regex(&m.value))
                )),
            }
            continue;
        }
        let col = format!("attributes[{}]", ch_quote(&m.name));
        let clause = match m.op {
            LabelMatchOp::Eq => format!("{col} = {}", ch_quote(&m.value)),
            LabelMatchOp::Neq => format!("{col} != {}", ch_quote(&m.value)),
            LabelMatchOp::Regex => {
                format!("match({col}, {})", ch_quote(&anchor_promql_regex(&m.value)))
            }
            LabelMatchOp::NotRegex => format!(
                "NOT match({col}, {})",
                ch_quote(&anchor_promql_regex(&m.value))
            ),
        };
        clauses.push(clause);
    }

    if let Some(name) = effective_name {
        clauses.push(format!("name = {}", ch_quote(&name)));
    }
    clauses
}

async fn fetch_selector_series(
    client: &ClickHouseClient,
    project_id: Uuid,
    service_ids: &[String],
    metric_name: Option<&str>,
    matchers: &[LabelMatcher],
    eval_timestamps: &[i64],
    lookback_secs: i64,
) -> Result<BTreeMap<BTreeMap<String, String>, Vec<(i64, f64)>>, FormulaError> {
    let first_ms = eval_timestamps.first().copied().unwrap_or(0);
    let last_ms = eval_timestamps.last().copied().unwrap_or(0);
    let query_start = ou_tz::earlier(
        DateTime::from_timestamp_millis(first_ms).unwrap_or_else(Utc::now),
        ChronoDuration::try_seconds(lookback_secs),
    );
    let query_end = DateTime::from_timestamp_millis(last_ms).unwrap_or_else(Utc::now);

    let mut clauses = vec![
        format!("projectId = {}", ch_quote(&project_id.to_string())),
        format!("time >= {}", ch_ts(query_start)),
        format!("time <= {}", ch_ts(query_end)),
        "value IS NOT NULL".to_string(),
    ];
    if !service_ids.is_empty() {
        let in_list = service_ids
            .iter()
            .map(|s| ch_quote(s))
            .collect::<Vec<_>>()
            .join(", ");
        clauses.push(format!("primaryEntityId IN ({in_list})"));
    }

    clauses.extend(promql_matcher_clauses(metric_name, matchers));

    let sql = format!(
        "SELECT toUnixTimestamp64Milli(time) AS tsMs, value, attributes \
         FROM MetricItemV3 WHERE {} ORDER BY time ASC LIMIT {MAX_PROMQL_RAW_ROWS}",
        clauses.join(" AND ")
    );
    let rows = client
        .query_json_rows::<Value>(&sql)
        .await
        .map_err(|err| FormulaError::QueryFailed(err.to_string()))?;

    let mut grouped: BTreeMap<BTreeMap<String, String>, Vec<(i64, f64)>> = BTreeMap::new();
    for row in rows {
        let Some(ts_ms) = row
            .get("tsMs")
            .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse::<i64>().ok()))
        else {
            continue;
        };
        let Some(val) = row
            .get("value")
            .and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse::<f64>().ok()))
            .filter(|v| v.is_finite())
        else {
            continue;
        };
        let mut labels = BTreeMap::new();
        if let Some(obj) = row.get("attributes").and_then(Value::as_object) {
            for (k, v) in obj {
                let s = match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    Value::Bool(b) => b.to_string(),
                    Value::Null => continue,
                    other => other.to_string(),
                };
                labels.insert(k.clone(), s);
            }
        }
        grouped.entry(labels).or_default().push((ts_ms, val));
    }
    Ok(grouped)
}

/// Converts a [`PromQLResult`] into the `metricResult` and `seriesBreakdown` JSON shapes
/// expected by `MetricMonitorResponse` and `judge_metric_filter`.
pub fn promql_result_to_payload(result: &PromQLResult, query: &str, now: DateTime<Utc>) -> Value {
    let all_data: Vec<Value> = result
        .series
        .iter()
        .flat_map(|series| &series.points)
        .map(|p| {
            let mut obj = Map::new();
            obj.insert("timestamp".to_string(), Value::String(p.timestamp.clone()));
            obj.insert("value".to_string(), json!(p.value));
            if !p.attributes.is_empty() {
                obj.insert("attributes".to_string(), json!(p.attributes));
            }
            Value::Object(obj)
        })
        .collect();

    let series_breakdown: Vec<Value> = result
        .series
        .iter()
        .map(|s| {
            let pts: Vec<Value> = s
                .points
                .iter()
                .map(|p| {
                    json!({
                        "timestamp": p.timestamp,
                        "value": p.value,
                    })
                })
                .collect();
            let (labels, fingerprint) = s.identity();
            json!({
                "fingerprint": fingerprint,
                "labels": labels,
                "aggregatedResults": [{ "alias": "a", "data": pts }],
            })
        })
        .collect();

    json!({
        "metricResult": [{
            "alias": "a",
            "data": all_data,
        }],
        "seriesBreakdown": series_breakdown,
        "metricViewConfig": {
            "promQLQuery": query,
            "queryConfigs": [{
                "metricAliasData": { "metricVariable": "a" },
            }],
        },
        "evaluatedAt": now.to_rfc3339(),
    })
}

fn ms_to_rfc3339(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms)
        .unwrap_or_else(Utc::now)
        .to_rfc3339()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(ts: &str, v: f64) -> MetricPoint {
        MetricPoint {
            timestamp: ts.to_string(),
            value: v,
            attributes: BTreeMap::new(),
        }
    }

    fn pt_attr(ts: &str, v: f64, host: &str) -> MetricPoint {
        let mut attrs = BTreeMap::new();
        attrs.insert("host.name".to_string(), host.to_string());
        MetricPoint {
            timestamp: ts.to_string(),
            value: v,
            attributes: attrs,
        }
    }

    #[test]
    fn evaluates_arithmetic_and_precedence_with_dollar_and_bare_aliases() {
        let a = NamedMetricSeries {
            alias: "a".to_string(),
            points: vec![
                pt("2026-01-01T00:00:00Z", 10.0),
                pt("2026-01-01T00:01:00Z", 20.0),
            ],
            is_grouped: false,
        };
        let b = NamedMetricSeries {
            alias: "B".to_string(),
            points: vec![
                pt("2026-01-01T00:00:00Z", 4.0),
                pt("2026-01-01T00:01:00Z", 5.0),
            ],
            is_grouped: false,
        };
        let res = evaluate_metric_formula("($A - b) / $a * 100", &[a, b], &ZeroFill::default());
        assert!(res.is_ok());
        if let Ok(pts) = res {
            assert_eq!(pts.len(), 2);
            assert!((pts[0].value - 60.0).abs() < 1e-9);
            assert!((pts[1].value - 75.0).abs() < 1e-9);
        }
    }

    #[test]
    fn evaluates_unary_minus_and_right_associative_power() {
        let a = NamedMetricSeries {
            alias: "a".to_string(),
            points: vec![pt("2026-01-01T00:00:00Z", 3.0)],
            is_grouped: false,
        };
        let res = evaluate_metric_formula("-a + 2 ^ 3 ^ 2", &[a], &ZeroFill::default());
        assert!(res.is_ok());
        if let Ok(pts) = res {
            // -3 + 2^(3^2) = -3 + 512 = 509
            assert_eq!(pts.len(), 1);
            assert!((pts[0].value - 509.0).abs() < 1e-9);
        }
    }

    #[test]
    fn rejects_unknown_variable_and_skips_divide_by_zero() {
        let a = NamedMetricSeries {
            alias: "a".to_string(),
            points: vec![pt("2026-01-01T00:00:00Z", 10.0)],
            is_grouped: false,
        };
        let b = NamedMetricSeries {
            alias: "b".to_string(),
            points: vec![pt("2026-01-01T00:00:00Z", 0.0)],
            is_grouped: false,
        };
        assert!(matches!(
            evaluate_metric_formula("$a + $z", std::slice::from_ref(&a), &ZeroFill::default()),
            Err(FormulaError::UnknownVariable(_))
        ));
        let div0 = evaluate_metric_formula("a / b", &[a, b], &ZeroFill::default());
        assert_eq!(div0, Ok(Vec::new()));
    }

    #[test]
    fn evaluates_grouped_series_with_ungrouped_broadcast() {
        let grouped = NamedMetricSeries {
            alias: "a".to_string(),
            points: vec![
                pt_attr("2026-01-01T00:00:00Z", 50.0, "web-1"),
                pt_attr("2026-01-01T00:00:00Z", 80.0, "web-2"),
            ],
            is_grouped: true,
        };
        let total = NamedMetricSeries {
            alias: "b".to_string(),
            points: vec![pt("2026-01-01T00:00:00Z", 100.0)],
            is_grouped: false,
        };
        let res = evaluate_metric_formula("a / b * 100", &[grouped, total], &ZeroFill::default());
        assert!(res.is_ok());
        if let Ok(pts) = res {
            assert_eq!(pts.len(), 2);
            assert_eq!(
                pts[0].attributes.get("host.name").map(String::as_str),
                Some("web-1")
            );
            assert!((pts[0].value - 50.0).abs() < 1e-9);
            assert_eq!(
                pts[1].attributes.get("host.name").map(String::as_str),
                Some("web-2")
            );
            assert!((pts[1].value - 80.0).abs() < 1e-9);
        }
    }

    #[test]
    fn parses_promql_expressions_and_durations() {
        assert_eq!(parse_promql_duration_secs("30s"), Some(30));
        assert_eq!(parse_promql_duration_secs("5m"), Some(300));
        assert_eq!(parse_promql_duration_secs("1h30m"), Some(5400));
        assert_eq!(parse_promql_duration_secs("bad"), None);

        let mut p = PromParser::new(
            r#"sum by (service, env) (rate(http_requests_total{status=~"5..", env!="dev"}[5m])) * 100"#,
        );
        let parsed = p.parse_expr();
        assert!(parsed.is_ok());
    }

    fn parse_whole(query: &str) -> Result<PromExpr, FormulaError> {
        PromParser::new(query).parse_expr()
    }

    /// Each level is read, evaluated and freed on the one above it: a query nested deeper than any
    /// person writes is refused where it is read.
    #[test]
    fn promql_nested_too_deeply_is_refused() {
        let levels = 50_000;
        for query in [
            format!("{}up{}", "(".repeat(levels), ")".repeat(levels)),
            format!("{}up", "-".repeat(levels)),
            format!("up{}", " + up".repeat(levels)),
            format!("up{}", " * up".repeat(levels)),
            format!("up{}", "^2".repeat(levels)),
            format!("{}up{}", "sum(".repeat(levels), ")".repeat(levels)),
            format!("{}up{}", "abs(".repeat(levels), ")".repeat(levels)),
        ] {
            let refused = parse_whole(&query);
            assert!(
                matches!(&refused, Err(FormulaError::InvalidSyntax(why)) if why.contains("nested too deeply")),
                "{}: {:?}",
                query.chars().take(12).collect::<String>(),
                refused.err()
            );
        }
        for query in [
            format!("{}up{}", "(".repeat(100), ")".repeat(100)),
            format!("up{}", " + up".repeat(100)),
            "sum by (job) (rate(http_requests_total[5m])) / -2 ^ 3 * 100".to_string(),
        ] {
            assert!(parse_whole(&query).is_ok(), "{query}");
        }
    }

    /// Prometheus holds no duration past 292 years, and says so.
    #[test]
    fn a_range_longer_than_prometheus_holds_is_refused() {
        for range in ["300000y", "9223372036854775807w", "9999999999999999999y"] {
            assert_eq!(parse_promql_duration_secs(range), None, "{range}");
            assert!(
                parse_whole(&format!("rate(up[{range}])")).is_err(),
                "{range}"
            );
        }
        assert_eq!(parse_promql_duration_secs("290y"), Some(290 * 365 * 86_400));
    }

    #[test]
    fn promql_regex_matchers_are_full_string_anchored_in_sql_clauses() {
        let matchers = vec![
            LabelMatcher {
                name: "__name__".to_string(),
                op: LabelMatchOp::Regex,
                value: "http_requests_total".to_string(),
            },
            LabelMatcher {
                name: "env".to_string(),
                op: LabelMatchOp::Regex,
                value: "prod|staging".to_string(),
            },
            LabelMatcher {
                name: "status".to_string(),
                op: LabelMatchOp::NotRegex,
                value: "2..".to_string(),
            },
            LabelMatcher {
                name: "empty".to_string(),
                op: LabelMatchOp::Regex,
                value: String::new(),
            },
        ];
        let clauses = promql_matcher_clauses(None, &matchers);
        assert_eq!(
            clauses,
            vec![
                "match(name, '^(?:http_requests_total)$')".to_string(),
                "match(attributes['env'], '^(?:prod|staging)$')".to_string(),
                "NOT match(attributes['status'], '^(?:2..)$')".to_string(),
                "match(attributes['empty'], '^(?:)$')".to_string(),
            ]
        );
    }

    #[test]
    fn formula_and_promql_error_and_edge_cases_are_handled_cleanly() {
        for bad in [
            "1.2.3", "$", "1e+", "((1 + 2)", "1 + 2)", "1 +", "+", "1 2", "()", "1 @ 2",
        ] {
            assert!(
                evaluate_metric_formula(bad, &[], &ZeroFill::default()).is_err(),
                "expected error: {bad}"
            );
        }
        // Division / modulo by zero yields empty output (non-finite filtered out)
        let div0 = evaluate_metric_formula("1 / 0", &[], &ZeroFill::default()).unwrap_or_default();
        assert!(div0.is_empty());
        let mod0 = evaluate_metric_formula("1 % 0", &[], &ZeroFill::default()).unwrap_or_default();
        assert!(mod0.is_empty());
        // Scientific notation & unary plus/minus
        let sci = evaluate_metric_formula("+1.5e2 + -2e-1", &[], &ZeroFill::default())
            .unwrap_or_default();
        assert_eq!(sci.len(), 1);

        // PromQL parser errors
        for bad_pql in [
            "",
            "metric{a=\"unterminated",
            "metric{a??\"b\"}",
            "metric[bad]",
            "metric[0s]",
            "sum by (a) (",
            "rate()",
            "(metric",
            "metric + ",
            "{a=}",
        ] {
            assert!(
                parse_whole(bad_pql).is_err(),
                "expected PromQL error: {bad_pql}"
            );
        }
        // Range function helpers
        let w = vec![(1_000, 10.0), (2_000, 5.0), (3_000, 20.0)];
        for f in [
            "rate",
            "irate",
            "increase",
            "avg_over_time",
            "sum_over_time",
            "min_over_time",
            "max_over_time",
            "count_over_time",
            "last_over_time",
            "delta",
            "changes",
        ] {
            assert!(
                compute_range_func(f, &w, 60).is_some(),
                "range func failed: {f}"
            );
        }
        assert!(compute_range_func("unknown_fn", &w, 60).is_none());
        assert!(compute_range_func("rate", &[], 60).is_none());
        assert!(compute_range_func("rate", &[(1_000, 10.0)], 60).is_none());

        // Additional PromQL parser syntax/escape branches & RPN edge branches
        assert!(parse_whole("m{a=\"x\\ry\"}").is_ok());
        assert!(parse_whole("sum(m) without (a)").is_ok());
        assert!(parse_whole("sum by (a) m").is_ok());
        for bad in [
            "1.2.3",
            "sum(x",
            "rate(x[5m]",
            "sum by x (m)",
            "sum by (1) (m)",
            "sum by (a",
            "sum without x (m)",
            "rate(m[bad])",
            "m[5m",
            "m{a=\"x\"",
            "m{1=\"x\"}",
            "sum()",
            "absent(",
        ] {
            assert!(parse_whole(bad).is_err(), "expected error for {bad}");
        }
        assert!(eval_rpn(&[Token::LeftParen], &HashMap::new()).is_none());
        assert!(eval_rpn(&[Token::Operator(Op::UnaryMinus)], &HashMap::new()).is_none());
        assert!(eval_rpn(&[Token::Operator(Op::Add)], &HashMap::new()).is_none());
        assert!(to_rpn("   ").is_ok_and(|v| v.is_empty()));
    }
}
