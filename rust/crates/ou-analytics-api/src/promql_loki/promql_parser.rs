//! PromQL AST and recursive-descent parser.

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
pub(super) const DEFAULT_METADATA_LOOKBACK_MS: i64 = 3_600_000;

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
pub(super) const MAX_PROMQL_DEPTH: usize = 128;

/// What follows `keyword`, in any case, at the start of `text`: `None` when `text` starts with
/// anything else, letters of more than one byte among it.
pub(super) fn after_keyword<'a>(text: &'a str, keyword: &str) -> Option<&'a str> {
    let (head, after) = text.split_at_checked(keyword.len())?;
    head.eq_ignore_ascii_case(keyword).then_some(after)
}

/// The refusal of an expression nested deeper than [`MAX_PROMQL_DEPTH`].
pub(super) const PROMQL_TOO_DEEP: &str = "PromQL expression is nested too deeply";

pub(super) struct PromParser<'a> {
    pub(super) src: &'a str,
    pub(super) pos: usize,
    /// How many expressions the one being read is nested in.
    pub(super) depth: usize,
    /// How many levels the expression read last holds, itself included.
    pub(super) height: usize,
}

impl<'a> PromParser<'a> {
    pub(super) fn new(src: &'a str) -> Self {
        Self {
            src,
            pos: 0,
            depth: 0,
            height: 0,
        }
    }

    /// Steps into a nested expression, refusing one nested too deeply.
    pub(super) fn descend(&mut self) -> Result<(), String> {
        if self.depth >= MAX_PROMQL_DEPTH {
            return Err(PROMQL_TOO_DEEP.to_string());
        }
        self.depth += 1;
        Ok(())
    }

    /// The height of an expression over one of `lhs_height` and the one read
    /// last, refused past [`MAX_PROMQL_DEPTH`].
    pub(super) fn over(&self, lhs_height: usize) -> Result<usize, String> {
        let height = lhs_height.max(self.height) + 1;
        if height > MAX_PROMQL_DEPTH {
            return Err(PROMQL_TOO_DEEP.to_string());
        }
        Ok(height)
    }

    pub(super) fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    pub(super) fn is_eof(&self) -> bool {
        self.pos >= self.src.len()
    }

    pub(super) fn skip_ws(&mut self) {
        while let Some(ch) = self.rest().chars().next() {
            if ch.is_whitespace() {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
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

    pub(super) fn parse_label_list(&mut self) -> Result<Vec<String>, String> {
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

    pub(super) fn parse_expr(&mut self) -> Result<PromExpr, String> {
        self.descend()?;
        let res = self.parse_expr_prec(1);
        self.depth -= 1;
        res
    }

    pub(super) fn parse_expr_prec(&mut self, min_prec: u8) -> Result<PromExpr, String> {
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

    pub(super) fn parse_unary(&mut self) -> Result<PromExpr, String> {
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

    pub(super) fn parse_primary(&mut self) -> Result<PromExpr, String> {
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

    pub(super) fn parse_selector_suffix(
        &mut self,
        mut sel: VectorSelector,
    ) -> Result<PromExpr, String> {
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

    pub(super) fn parse_aggregation(&mut self, op: PromAggOp) -> Result<PromExpr, String> {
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

    pub(super) fn try_parse_grouping(&mut self) -> Result<Option<Grouping>, String> {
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

    pub(super) fn parse_label_matchers(&mut self) -> Result<Vec<LabelMatcher>, String> {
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

    pub(super) fn parse_quoted_string(&mut self) -> Result<String, String> {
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

    pub(super) fn parse_ident(&mut self) -> Result<String, String> {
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

    pub(super) fn parse_number(&mut self) -> Result<PromExpr, String> {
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
    pub(super) fn named_by_matchers(mut matchers: Vec<LabelMatcher>) -> Self {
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
