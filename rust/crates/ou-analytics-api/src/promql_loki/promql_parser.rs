//! PromQL AST and recursive-descent parser.

use std::collections::BTreeSet;

use ou_config::each_once;

use super::label_matchers::{QueryPatterns, SelectorTest};
use super::metric_names::{to_promql_label_name, METRIC_NAME_LABEL};
use super::quoted::{read_quoted, QueryLanguage, QUOTES};

// ============================================================================
// 1. PromQL AST & Recursive-Descent Parser
// ============================================================================

/// Label matching operator (`=`, `!=`, `=~`, `!~`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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

impl MatchOp {
    /// Whether it matches a pattern.
    pub(super) fn is_regex(self) -> bool {
        matches!(self, Self::RegexEq | Self::RegexNeq)
    }
}

/// One `{label <op> "value"}` matcher shared by PromQL and LogQL.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct LabelMatcher {
    /// Label name (e.g. `__name__`, `service`, `job`).
    pub name: String,
    /// Match operator.
    pub op: MatchOp,
    /// Match value or regular expression.
    pub value: String,
}

/// PromQL vector selector (`metric{k="v"}`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct VectorSelector {
    /// Optional bare metric name (also represented as `__name__="metric"`).
    pub metric_name: Option<String>,
    /// Label matchers.
    pub matchers: Vec<LabelMatcher>,
    /// Optional `offset` duration in milliseconds (signed; negative offsets look forward).
    pub offset_ms: i64,
}

/// `@` modifier pinned timestamp (`@ 1700000000`, `@ start()`, `@ end()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AtModifier {
    Start,
    End,
    TimestampMs(i64),
}

/// Internal vector selector carrying `@` modifier metadata alongside `VectorSelector`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RichVectorSelector {
    pub(super) selector: VectorSelector,
    pub(super) at: Option<AtModifier>,
}

/// Maximum query_range resolution points per timeseries (Prometheus standard cap).
pub const PROMQL_MAX_RANGE_STEPS: usize = 11_000;
/// Maximum raw ClickHouse rows fetched per selector before refusing with an error.
pub const PROMQL_MAX_FETCH_ROWS: usize = 1_000_000;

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

/// The labels that a query lists after `by`, `on`, `group_left` and the like, or after a log
/// query's `keep`: each once, as they are written. A request has room for more than a hundred
/// thousand of them, and each label of each series is looked up in them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LabelNames {
    written: Vec<String>,
    known: BTreeSet<String>,
}

impl LabelNames {
    /// The names as they are written, repeats among them.
    pub fn of(written: Vec<String>) -> Self {
        let written = each_once(written);
        Self {
            known: written.iter().cloned().collect(),
            written,
        }
    }

    /// Whether `name` is listed.
    pub fn contains(&self, name: &str) -> bool {
        self.known.contains(name)
    }

    /// Each name, in the order they are written in.
    pub fn iter(&self) -> std::slice::Iter<'_, String> {
        self.written.iter()
    }
}

/// Grouping modifier (`by (l1, ...)` or `without (l1, ...)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Grouping {
    /// Keep only listed labels.
    By(LabelNames),
    /// Drop listed labels.
    Without(LabelNames),
}

/// Vector matching cardinality modifier (`group_left` / `group_right`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchCardinality {
    /// Default 1:1 matching.
    OneToOne,
    /// Many-to-one (`group_left(include_labels...)`).
    ManyToOne(LabelNames),
    /// One-to-many (`group_right(include_labels...)`).
    OneToMany(LabelNames),
}

/// Vector matching modifier on binary operations (`on(...)` / `ignoring(...)` + `group_left`/`group_right`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VectorMatching {
    /// `true` for `on(...)`, `false` for `ignoring(...)`.
    pub on: bool,
    /// Label list for `on` or `ignoring`.
    pub labels: LabelNames,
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
    /// `atan2`
    Atan2,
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
    /// Subquery: an expression worked out again and again over a range (`rate(x[5m])[1h:1m]`).
    Subquery {
        /// Inner expression.
        expr: Box<PromExpr>,
        /// Range duration in milliseconds.
        range_ms: i64,
        /// Milliseconds between two of its times, when the query names them.
        step_ms: Option<i64>,
        /// Offset in milliseconds.
        offset_ms: i64,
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

/// What is evaluated: a [`PromExpr`] with its `@` modifiers.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum RichPromExpr {
    Number(f64),
    String(String),
    VectorSelector(RichVectorSelector),
    MatrixSelector {
        selector: RichVectorSelector,
        range_ms: i64,
    },
    Subquery {
        expr: Box<RichPromExpr>,
        range_ms: i64,
        step_ms: Option<i64>,
        offset_ms: i64,
        at: Option<AtModifier>,
    },
    Call {
        name: String,
        args: Vec<RichPromExpr>,
    },
    Aggregation {
        op: PromAggOp,
        grouping: Option<Grouping>,
        param: Option<Box<RichPromExpr>>,
        expr: Box<RichPromExpr>,
    },
    UnaryNeg(Box<RichPromExpr>),
    Binary {
        op: BinaryOp,
        return_bool: bool,
        matching: Option<Box<VectorMatching>>,
        lhs: Box<RichPromExpr>,
        rhs: Box<RichPromExpr>,
    },
}

impl RichPromExpr {
    fn into_public(self) -> PromExpr {
        match self {
            Self::Number(n) => PromExpr::Number(n),
            Self::String(s) => PromExpr::String(s),
            Self::VectorSelector(vs) => PromExpr::VectorSelector(vs.selector),
            Self::MatrixSelector { selector, range_ms } => PromExpr::MatrixSelector {
                selector: selector.selector,
                range_ms,
            },
            Self::Subquery {
                expr,
                range_ms,
                step_ms,
                offset_ms,
                at: _,
            } => PromExpr::Subquery {
                expr: Box::new(expr.into_public()),
                range_ms,
                step_ms,
                offset_ms,
            },
            Self::Call { name, args } => PromExpr::Call {
                name,
                args: args.into_iter().map(Self::into_public).collect(),
            },
            Self::Aggregation {
                op,
                grouping,
                param,
                expr,
            } => PromExpr::Aggregation {
                op,
                grouping,
                param: param.map(|p| Box::new(p.into_public())),
                expr: Box::new(expr.into_public()),
            },
            Self::UnaryNeg(inner) => PromExpr::UnaryNeg(Box::new(inner.into_public())),
            Self::Binary {
                op,
                return_bool,
                matching,
                lhs,
                rhs,
            } => PromExpr::Binary {
                op,
                return_bool,
                matching,
                lhs: Box::new(lhs.into_public()),
                rhs: Box::new(rhs.into_public()),
            },
        }
    }
}

/// The units a duration may be written with and their milliseconds, the largest first.
const DURATION_UNITS: [(&str, i64); 7] = [
    ("y", 365 * 86_400_000),
    ("w", 7 * 86_400_000),
    ("d", 86_400_000),
    ("h", 3_600_000),
    ("m", 60_000),
    ("s", 1_000),
    ("ms", 1),
];

/// A duration as a query is written with it: 90,000 milliseconds are `1m30s`.
pub(super) fn written_duration(ms: i64) -> String {
    let mut written = String::new();
    let mut left = ms;
    for (unit, unit_ms) in DURATION_UNITS {
        let amount = left / unit_ms;
        if amount > 0 {
            written.push_str(&format!("{amount}{unit}"));
            left %= unit_ms;
        }
    }
    if written.is_empty() {
        return "0s".to_string();
    }
    written
}

/// The milliseconds of a duration such as `1h30m`: whole numbers with their units, the largest
/// first and each at most once, as Prometheus reads it. `None` for any other text.
pub(super) fn units_ms(text: &str) -> Option<i64> {
    let mut rest = text.trim();
    let mut units = DURATION_UNITS.iter();
    let mut total_ms: Option<i64> = None;
    while !rest.is_empty() {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let (amount, after) = rest.split_at(digits);
        let letters = after.bytes().take_while(u8::is_ascii_alphabetic).count();
        let (unit, after) = after.split_at(letters);
        let (_, unit_ms) = units.find(|(name, _)| *name == unit)?;
        let ms = amount.parse::<i64>().ok()?.saturating_mul(*unit_ms);
        total_ms = Some(total_ms.unwrap_or(0).saturating_add(ms));
        rest = after;
    }
    total_ms
}

/// The milliseconds of a duration such as `1h30m`, or of a number of seconds such as `300` or
/// `0.5`. `None` for any other text.
pub fn parse_duration_ms(text: &str) -> Option<i64> {
    let text = text.trim();
    let is_number = text.starts_with(|c: char| c.is_ascii_digit() || c == '.');
    match text.parse::<f64>() {
        Ok(seconds) if is_number => {
            let ms = (seconds * 1000.0).round();
            ms.is_finite().then_some(ms as i64)
        }
        _ => units_ms(text),
    }
}

/// The milliseconds of a duration that a query is written with as its `what`, such as its range.
fn written_ms(what: &str, text: &str) -> Result<i64, String> {
    let text = text.trim();
    parse_duration_ms(text).ok_or_else(|| {
        format!("\"{text}\" is not a duration. Write the {what} as 30s, 5m, 1h or 1h30m.")
    })
}

/// As [`written_ms`], for a duration that cannot be zero.
fn written_length_ms(what: &str, text: &str) -> Result<i64, String> {
    match written_ms(what, text)? {
        0 => Err(format!("The {what} must be longer than zero.")),
        ms => Ok(ms),
    }
}

/// Parses a PromQL expression string into the full internal `RichPromExpr` AST
/// (supporting `@` modifiers, subqueries, and negative offsets).
pub(super) fn parse_promql_rich(input: &str) -> Result<RichPromExpr, String> {
    parse_promql_within(input, &mut QueryPatterns::default())
}

/// [`parse_promql_rich`], with regular expressions that count among `patterns`.
fn parse_promql_within(input: &str, patterns: &mut QueryPatterns) -> Result<RichPromExpr, String> {
    let mut parser = PromParser::new(input, QueryLanguage::PromQl, patterns);
    let expr = parser.parse_rich_expr()?;
    parser.skip_ws();
    if !parser.is_eof() {
        return Err(format!(
            "unexpected trailing PromQL input at: {:?}",
            parser.rest()
        ));
    }
    Ok(expr)
}

/// Parses a PromQL expression string into a `PromExpr` AST.
pub fn parse_promql(input: &str) -> Result<PromExpr, String> {
    parse_promql_rich(input).map(RichPromExpr::into_public)
}

/// The series selector that `input` is, none for any other expression. Its regular expressions
/// count among `patterns`, which are those of all selectors of a request.
pub(super) fn parse_series_selector(
    input: &str,
    patterns: &mut QueryPatterns,
) -> Result<Option<VectorSelector>, String> {
    match parse_promql_within(input, patterns)? {
        RichPromExpr::VectorSelector(picked) => Ok(Some(picked.selector)),
        _ => Ok(None),
    }
}

/// How deep a PromQL expression may nest: in parentheses, calls,
/// aggregations and signs, and in the operators that hold other operators.
/// Every expression is read, evaluated and freed one level at a time, so one
/// nested deeper would exhaust the stack and abort the process; no real query
/// comes near it.
pub(super) const MAX_PROMQL_DEPTH: usize = 128;

/// How tightly `^` binds: more than any other operator, and more than a sign.
const POWER_PRECEDENCE: u8 = 6;

fn named_twice(first: &str, again: &str) -> String {
    format!("The metric name is written twice: \"{first}\" and \"{again}\". Keep one.")
}

/// What follows `keyword`, in any case, at the start of `text`: `None` when `text` starts with
/// anything else, letters of more than one byte among it.
pub(super) fn after_keyword<'a>(text: &'a str, keyword: &str) -> Option<&'a str> {
    let (head, after) = text.split_at_checked(keyword.len())?;
    head.eq_ignore_ascii_case(keyword).then_some(after)
}

pub(super) struct PromParser<'a> {
    pub(super) src: &'a str,
    pub(super) pos: usize,
    /// How many expressions the one being read is nested in.
    pub(super) depth: usize,
    /// How many levels the expression read last holds, itself included.
    pub(super) height: usize,
    /// Which names are read in quotes, and how a refusal is worded.
    pub(super) language: QueryLanguage,
    pub(super) patterns: &'a mut QueryPatterns,
}

impl<'a> PromParser<'a> {
    pub(super) fn new(
        src: &'a str,
        language: QueryLanguage,
        patterns: &'a mut QueryPatterns,
    ) -> Self {
        Self {
            src,
            pos: 0,
            depth: 0,
            height: 0,
            language,
            patterns,
        }
    }

    /// The refusal of an expression nested deeper than [`MAX_PROMQL_DEPTH`].
    fn too_deep(&self) -> String {
        let written = match self.language {
            QueryLanguage::PromQl => "PromQL expression",
            QueryLanguage::LogQl => "LogQL query",
        };
        format!("{written} is nested too deeply")
    }

    /// Steps into a nested expression, refusing one nested too deeply.
    pub(super) fn descend(&mut self) -> Result<(), String> {
        if self.depth >= MAX_PROMQL_DEPTH {
            return Err(self.too_deep());
        }
        self.depth += 1;
        Ok(())
    }

    /// The height of an expression over one of `lhs_height` and the one read
    /// last, refused past [`MAX_PROMQL_DEPTH`].
    pub(super) fn over(&self, lhs_height: usize) -> Result<usize, String> {
        let height = lhs_height.max(self.height) + 1;
        if height > MAX_PROMQL_DEPTH {
            return Err(self.too_deep());
        }
        Ok(height)
    }

    /// The signs before an operand: how many of them turn it around, refused
    /// past [`MAX_PROMQL_DEPTH`].
    pub(super) fn parse_signs(&mut self) -> Result<usize, String> {
        let mut negs = 0usize;
        loop {
            if self.consume_str("-") {
                negs += 1;
                if self.depth + negs > MAX_PROMQL_DEPTH {
                    return Err(self.too_deep());
                }
            } else if !self.consume_str("+") {
                return Ok(negs);
            }
        }
    }

    /// `expr`, the one read last, turned around `negs` times.
    pub(super) fn negated(
        &mut self,
        mut expr: RichPromExpr,
        negs: usize,
    ) -> Result<RichPromExpr, String> {
        for _ in 0..negs {
            self.height = self.over(0)?;
            expr = RichPromExpr::UnaryNeg(Box::new(expr));
        }
        Ok(expr)
    }

    pub(super) fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    pub(super) fn is_eof(&self) -> bool {
        self.pos >= self.src.len()
    }

    pub(super) fn skip_ws(&mut self) {
        loop {
            while let Some(ch) = self.rest().chars().next() {
                if ch.is_whitespace() {
                    self.pos += ch.len_utf8();
                } else {
                    break;
                }
            }
            if self.rest().starts_with('#') {
                while let Some(ch) = self.rest().chars().next() {
                    self.pos += ch.len_utf8();
                    if ch == '\n' {
                        break;
                    }
                }
                continue;
            }
            break;
        }
    }

    pub(super) fn peek_char(&mut self) -> Option<char> {
        self.skip_ws();
        self.rest().chars().next()
    }

    pub(super) fn consume_str(&mut self, lit: &str) -> bool {
        self.skip_ws();
        if self.rest().starts_with(lit) {
            self.pos += lit.len();
            true
        } else {
            false
        }
    }

    pub(super) fn consume_keyword(&mut self, kw: &str) -> bool {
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

    pub(super) fn try_parse_vector_matching(&mut self) -> Result<Option<VectorMatching>, String> {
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
                LabelNames::default()
            };
            MatchCardinality::ManyToOne(extra)
        } else if self.consume_keyword("group_right") {
            let extra = if self.peek_char() == Some('(') {
                self.parse_label_list()?
            } else {
                LabelNames::default()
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

    /// Whether a name in quotes comes next: a label's or a metric's, with characters that no name
    /// has without them. LogQL has none.
    fn at_quoted_name(&mut self) -> bool {
        self.language == QueryLanguage::PromQl
            && self.peek_char().is_some_and(|next| QUOTES.contains(&next))
    }

    /// The labels in brackets after `by`, `without`, `on`, `ignoring`, `group_left` or
    /// `group_right`.
    fn parse_label_list(&mut self) -> Result<LabelNames, String> {
        if !self.consume_str("(") {
            return Err("expected '(' before label list".to_string());
        }
        let mut labels = Vec::new();
        if !self.consume_str(")") {
            loop {
                if self.at_quoted_name() {
                    let name = self.parse_quoted_string()?;
                    // The attribute `http.route` is the label `http_route` of a series.
                    let label = to_promql_label_name(&name);
                    if label != name {
                        labels.push(label);
                    }
                    labels.push(name);
                } else {
                    labels.push(self.parse_ident()?);
                }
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
        Ok(LabelNames::of(labels))
    }

    pub(super) fn peek_binary_op(&mut self) -> Option<(BinaryOp, u8, bool, usize)> {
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
            return Some((BinaryOp::Pow, POWER_PRECEDENCE, true, 1));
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
        if is_kw("atan2") {
            return Some((BinaryOp::Atan2, 5, false, 5));
        }
        None
    }

    pub(super) fn parse_rich_expr(&mut self) -> Result<RichPromExpr, String> {
        self.descend()?;
        let res = self.parse_rich_expr_prec(1);
        self.depth -= 1;
        res
    }

    fn parse_rich_expr_prec(&mut self, min_prec: u8) -> Result<RichPromExpr, String> {
        // A sign binds as `*` does: `-2 * 3` is `(-2) * 3`, but `-2 ^ 2` is `-(2 ^ 2)`.
        let negs = self.parse_signs()?;
        let mut lhs = if negs == 0 {
            self.parse_rich_primary()?
        } else {
            let operand = self.parse_rich_expr_prec(POWER_PRECEDENCE)?;
            self.negated(operand, negs)?
        };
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
                let r = self.parse_rich_expr_prec(prec);
                self.depth -= 1;
                r?
            } else {
                self.parse_rich_expr_prec(prec + 1)?
            };
            height = self.over(height)?;
            lhs = RichPromExpr::Binary {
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

    fn parse_rich_primary(&mut self) -> Result<RichPromExpr, String> {
        // A leaf, unless what is read below holds more.
        self.height = 1;
        let Some(ch) = self.peek_char() else {
            return Err("unexpected end of PromQL expression".to_string());
        };
        let base = if ch == '(' {
            self.pos += 1;
            let inner = self.parse_rich_expr()?;
            if !self.consume_str(")") {
                return Err("expected ')' in PromQL expression".to_string());
            }
            inner
        } else if ch == '"' || ch == '\'' || ch == '`' {
            RichPromExpr::String(self.parse_quoted_string()?)
        } else if ch.is_ascii_digit() || ch == '.' {
            RichPromExpr::Number(self.parse_number_f64()?)
        } else if ch == '{' {
            let matchers = self.parse_label_matchers()?;
            RichPromExpr::VectorSelector(RichVectorSelector {
                selector: VectorSelector::named_by_matchers(matchers).checked(self.patterns)?,
                at: None,
            })
        } else {
            let ident = self.parse_ident()?;
            if ident.eq_ignore_ascii_case("inf") && !matches!(self.peek_char(), Some('(' | '{')) {
                RichPromExpr::Number(f64::INFINITY)
            } else if ident.eq_ignore_ascii_case("nan")
                && !matches!(self.peek_char(), Some('(' | '{'))
            {
                RichPromExpr::Number(f64::NAN)
            } else if let Some(agg_op) = parse_agg_op(&ident) {
                // Only treat as aggregation when followed by `(` or `by`/`without`.
                let saved = self.pos;
                let is_agg = self.peek_char() == Some('(')
                    || self.consume_keyword("by")
                    || self.consume_keyword("without");
                self.pos = saved;
                if is_agg {
                    self.parse_rich_aggregation(agg_op)?
                } else {
                    self.parse_ident_or_call(ident)?
                }
            } else {
                self.parse_ident_or_call(ident)?
            }
        };

        self.parse_rich_postfix(base)
    }

    fn parse_ident_or_call(&mut self, ident: String) -> Result<RichPromExpr, String> {
        self.skip_ws();
        if self.consume_str("(") {
            let mut args = Vec::new();
            let mut height = 0;
            if !self.consume_str(")") {
                loop {
                    args.push(self.parse_rich_expr()?);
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
            return Ok(RichPromExpr::Call { name: ident, args });
        }

        let matchers = if self.peek_char() == Some('{') {
            self.parse_label_matchers()?
        } else {
            Vec::new()
        };
        if let Some(again) = matchers.iter().find(|m| m.name == METRIC_NAME_LABEL) {
            return Err(named_twice(&ident, &again.value));
        }
        let selector = VectorSelector {
            metric_name: Some(ident),
            matchers,
            offset_ms: 0,
        };
        Ok(RichPromExpr::VectorSelector(RichVectorSelector {
            selector: selector.checked(self.patterns)?,
            at: None,
        }))
    }

    /// Parses postfix `[range]`, `[range:step]`, `offset [-]dur`, and `@ ts|start()|end()`
    /// modifiers in any valid Prometheus 3 order.
    fn parse_rich_postfix(&mut self, mut expr: RichPromExpr) -> Result<RichPromExpr, String> {
        let mut offset_written = false;
        let mut at_written = false;
        loop {
            self.skip_ws();
            if self.consume_str("[") {
                let start = self.pos;
                while let Some(c) = self.rest().chars().next() {
                    if c == ']' {
                        break;
                    }
                    self.pos += c.len_utf8();
                }
                let inner = self.src[start..self.pos].trim();
                if !self.consume_str("]") {
                    return Err("unclosed '[' in matrix selector or subquery".to_string());
                }
                if let Some((range_raw, step_raw)) = inner.split_once(':') {
                    let range_ms = written_length_ms("range", range_raw)?;
                    let step_ms = if step_raw.trim().is_empty() {
                        None
                    } else {
                        Some(written_length_ms("subquery step", step_raw)?)
                    };
                    self.height = self.over(0)?;
                    expr = RichPromExpr::Subquery {
                        expr: Box::new(expr),
                        range_ms,
                        step_ms,
                        offset_ms: 0,
                        at: None,
                    };
                    offset_written = false;
                    at_written = false;
                    continue;
                }

                let range_ms = written_length_ms("range", inner)?;
                if offset_written {
                    return Err(
                        "Write the offset after the range: up[5m] offset 1h, not up offset 1h[5m]."
                            .to_string(),
                    );
                }
                if at_written {
                    return Err(
                        "Write @ after the range: up[5m] @ 1700000000, not up @ 1700000000[5m]."
                            .to_string(),
                    );
                }
                let RichPromExpr::VectorSelector(sel) = expr else {
                    return Err(
                        "a range like [5m] only goes after a selector; for an expression write a subquery [5m:1m]"
                            .to_string(),
                    );
                };
                expr = RichPromExpr::MatrixSelector {
                    selector: sel,
                    range_ms,
                };
                continue;
            }

            if self.consume_keyword("offset") {
                if offset_written {
                    return Err("offset modifier specified more than once".to_string());
                }
                self.skip_ws();
                let sign: i64 = if self.consume_str("-") {
                    -1
                } else {
                    let _ = self.consume_str("+");
                    1
                };
                self.skip_ws();
                let dur_start = self.pos;
                while let Some(c) = self.rest().chars().next() {
                    if c.is_ascii_alphanumeric() || c == '.' {
                        self.pos += c.len_utf8();
                    } else {
                        break;
                    }
                }
                let raw_ms = written_ms("offset", &self.src[dur_start..self.pos])?;
                let signed_ms = sign.saturating_mul(raw_ms);
                match &mut expr {
                    RichPromExpr::VectorSelector(vs) => vs.selector.offset_ms = signed_ms,
                    RichPromExpr::MatrixSelector { selector, .. } => {
                        selector.selector.offset_ms = signed_ms;
                    }
                    RichPromExpr::Subquery { offset_ms, .. } => *offset_ms = signed_ms,
                    _ => {
                        return Err(
                            "offset modifier is only allowed on a selector, range, or subquery"
                                .to_string(),
                        );
                    }
                }
                offset_written = true;
                continue;
            }

            if self.consume_str("@") {
                if at_written {
                    return Err("@ modifier specified more than once".to_string());
                }
                let at_val = self.parse_at_modifier()?;
                match &mut expr {
                    RichPromExpr::VectorSelector(vs) => vs.at = Some(at_val),
                    RichPromExpr::MatrixSelector { selector, .. } => selector.at = Some(at_val),
                    RichPromExpr::Subquery { at, .. } => *at = Some(at_val),
                    _ => {
                        return Err(
                            "@ modifier is only allowed on a selector, range, or subquery"
                                .to_string(),
                        );
                    }
                }
                at_written = true;
                continue;
            }

            return Ok(expr);
        }
    }

    fn parse_at_modifier(&mut self) -> Result<AtModifier, String> {
        self.skip_ws();
        let saved = self.pos;
        if let Some(ident) = self.next_ident() {
            if ident.eq_ignore_ascii_case("start") && self.consume_str("(") {
                if !self.consume_str(")") {
                    return Err("expected ')' after '@ start('".to_string());
                }
                return Ok(AtModifier::Start);
            }
            if ident.eq_ignore_ascii_case("end") && self.consume_str("(") {
                if !self.consume_str(")") {
                    return Err("expected ')' after '@ end('".to_string());
                }
                return Ok(AtModifier::End);
            }
        }
        self.pos = saved;

        let sign = if self.consume_str("-") {
            -1.0
        } else {
            let _ = self.consume_str("+");
            1.0
        };
        let secs = sign * self.parse_number_f64()?;
        if !secs.is_finite() {
            return Err(
                "timestamp after '@' must be a finite Unix timestamp in seconds".to_string(),
            );
        }
        Ok(AtModifier::TimestampMs((secs * 1000.0).round() as i64))
    }

    fn parse_rich_aggregation(&mut self, op: PromAggOp) -> Result<RichPromExpr, String> {
        let mut grouping = self.try_parse_grouping()?;
        if !self.consume_str("(") {
            return Err("expected '(' after aggregation operator".to_string());
        }
        let needs_param = matches!(
            op,
            PromAggOp::Topk | PromAggOp::Bottomk | PromAggOp::Quantile | PromAggOp::CountValues
        );
        let mut param_height = 0;
        let (param, expr) = if needs_param {
            let p = self.parse_rich_expr()?;
            param_height = self.height;
            if !self.consume_str(",") {
                return Err(format!(
                    "expected ',' after parameter in {op:?} aggregation"
                ));
            }
            let e = self.parse_rich_expr()?;
            (Some(Box::new(p)), e)
        } else {
            (None, self.parse_rich_expr()?)
        };
        if !self.consume_str(")") {
            return Err("expected ')' closing aggregation expression".to_string());
        }
        let height = self.over(param_height)?;
        if grouping.is_none() {
            grouping = self.try_parse_grouping()?;
        }
        self.height = height;
        Ok(RichPromExpr::Aggregation {
            op,
            grouping,
            param,
            expr: Box::new(expr),
        })
    }

    pub(super) fn try_parse_grouping(&mut self) -> Result<Option<Grouping>, String> {
        let saved = self.pos;
        let Some(kw) = self.next_ident() else {
            self.pos = saved;
            return Ok(None);
        };
        let is_by = kw.eq_ignore_ascii_case("by");
        let is_without = kw.eq_ignore_ascii_case("without");
        if !is_by && !is_without {
            self.pos = saved;
            return Ok(None);
        }
        let labels = self.parse_label_list()?;
        Ok(Some(if is_by {
            Grouping::By(labels)
        } else {
            Grouping::Without(labels)
        }))
    }

    pub(super) fn parse_label_matchers(&mut self) -> Result<Vec<LabelMatcher>, String> {
        if !self.consume_str("{") {
            return Err("expected '{'".to_string());
        }
        let mut matchers = Vec::new();
        if self.consume_str("}") {
            return Ok(matchers);
        }
        loop {
            let is_quoted = self.at_quoted_name();
            let name = if is_quoted {
                self.parse_quoted_string()?
            } else {
                self.parse_ident()?
            };
            if let Some(op) = self.consume_match_op() {
                let value = self.parse_quoted_string()?;
                matchers.push(LabelMatcher { name, op, value });
            } else if is_quoted {
                // `{"http.requests"}`: the metric's name, as Prometheus 3 has it.
                matchers.push(LabelMatcher {
                    name: METRIC_NAME_LABEL.to_string(),
                    op: MatchOp::Eq,
                    value: name,
                });
            } else {
                return Err(format!("expected label match operator after {name:?}"));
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

    fn consume_match_op(&mut self) -> Option<MatchOp> {
        [
            ("=~", MatchOp::RegexEq),
            ("!~", MatchOp::RegexNeq),
            ("!=", MatchOp::Neq),
            ("=", MatchOp::Eq),
        ]
        .into_iter()
        .find_map(|(written, op)| self.consume_str(written).then_some(op))
    }

    pub(super) fn parse_quoted_string(&mut self) -> Result<String, String> {
        let Some(quote) = self.peek_char() else {
            return Err("expected quoted string".to_string());
        };
        if !QUOTES.contains(&quote) {
            return Err(format!("expected quote, found {quote:?}"));
        }
        let (text, end) = read_quoted(self.src, self.pos, self.language)?;
        self.pos = end;
        Ok(text)
    }

    pub(super) fn parse_ident(&mut self) -> Result<String, String> {
        let ident = self.next_ident();
        ident.ok_or_else(|| format!("expected identifier at {:?}", self.rest()))
    }

    /// The name that comes next, where there may be another thing as well: the refusal of
    /// [`Self::parse_ident`] repeats the rest of the query, however long it is.
    pub(super) fn next_ident(&mut self) -> Option<String> {
        self.skip_ws();
        let start = self.pos;
        while let Some(ch) = self.rest().chars().next() {
            if ch.is_ascii_alphanumeric() || matches!(ch, '_' | ':' | '.') {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
        (self.pos > start).then(|| self.src[start..self.pos].to_string())
    }

    pub(super) fn parse_number_f64(&mut self) -> Result<f64, String> {
        self.skip_ws();
        let start = self.pos;
        if self.rest().starts_with("0x") || self.rest().starts_with("0X") {
            self.pos += 2;
            let hex_start = self.pos;
            while let Some(ch) = self.rest().chars().next() {
                if ch.is_ascii_hexdigit() || ch == '_' {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            let raw_hex = &self.src[hex_start..self.pos];
            let cleaned: String = raw_hex.chars().filter(|&c| c != '_').collect();
            if cleaned.is_empty() {
                return Err(format!(
                    "invalid hexadecimal literal {:?}",
                    &self.src[start..self.pos]
                ));
            }
            let value = u128::from_str_radix(&cleaned, 16).map_err(|_| {
                format!(
                    "invalid hexadecimal literal {:?}",
                    &self.src[start..self.pos]
                )
            })?;
            return Ok(value as f64);
        }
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
        text.parse::<f64>()
            .map_err(|_| format!("invalid numeric literal {text:?}"))
    }
}

impl VectorSelector {
    /// A selector written with no name before its braces, named by its first
    /// `__name__="..."` matcher, if it has one.
    pub(super) fn named_by_matchers(mut matchers: Vec<LabelMatcher>) -> Self {
        let metric_name = matchers
            .iter()
            .position(|m| m.name == METRIC_NAME_LABEL && m.op == MatchOp::Eq)
            .map(|pos| matchers.remove(pos).value);
        Self {
            metric_name,
            matchers,
            offset_ms: 0,
        }
    }

    /// The selector, refused as Prometheus refuses it when it names two metrics, when one of its
    /// patterns is not a regular expression, or when it would select every series of every metric.
    fn checked(self, patterns: &mut QueryPatterns) -> Result<Self, String> {
        let is_name = |m: &&LabelMatcher| m.name == METRIC_NAME_LABEL && m.op == MatchOp::Eq;
        if let (Some(first), Some(again)) = (&self.metric_name, self.matchers.iter().find(is_name))
        {
            return Err(named_twice(first, &again.value));
        }
        if SelectorTest::within(&self, patterns)?.accepts_anything() {
            return Err(
                "A selector needs a metric name or a label matcher that does not match an empty \
                 value, such as {job=\"api\"}."
                    .to_string(),
            );
        }
        Ok(self)
    }
}

pub(super) fn parse_agg_op(ident: &str) -> Option<PromAggOp> {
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
