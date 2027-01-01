//! Shunting-yard metric formula evaluator (`MetricFormulaEvaluator.ts`):
//! [`evaluate_metric_formula`] parses and evaluates formulas such as
//! `"$A + $B * 2"`, `"(a - b) / a * 100"`, `"-a ^ 2"` point-by-point against
//! time-aligned metric series (and group-aware series when grouped attributes
//! are present).

use crate::metric_zero_fill::{name_of, ZeroFill};
use chrono::Utc;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use thiserror::Error;

/// Errors raised when parsing or evaluating a metric formula.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum FormulaError {
    #[error("{0}")]
    InvalidSyntax(String),
    #[error("Formula references unknown variable \"${0}\". Define a metric query with that alias first.")]
    UnknownVariable(String),
}

/// The attributes that tell a series apart from the others of its query, each with its value.
pub type SeriesAttributes = BTreeMap<String, String>;

/// One time-series point produced by a metric query or formula evaluation.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricPoint {
    pub timestamp: String,
    pub value: f64,
    /// Those of its series: there once for all of its points.
    pub attributes: Arc<SeriesAttributes>,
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

fn eval_rpn(rpn: &[Token], values: &HashMap<&str, f64>) -> Option<f64> {
    let mut stack: Vec<f64> = Vec::with_capacity(rpn.len());
    for tok in rpn {
        match tok {
            Token::Number(s) => {
                let n = s.parse::<f64>().ok()?;
                stack.push(n);
            }
            Token::Variable(name) => {
                let &v = values.get(name.as_str())?;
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

fn group_key_of(attrs: &SeriesAttributes) -> String {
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
type SeriesGroup<'a> = (&'a Arc<SeriesAttributes>, Vec<&'a MetricPoint>);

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
                attributes: Arc::default(),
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
            .map(|(labels, _)| Arc::clone(labels))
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
    labels: &Arc<SeriesAttributes>,
    zero_fill: &ZeroFill,
) -> Vec<MetricPoint> {
    let mut steps: BTreeMap<&str, HashMap<&str, f64>> = BTreeMap::new();
    for (name, points, _) in variables {
        for point in points {
            let values = steps.entry(&point.timestamp).or_default();
            values.insert(name, point.value);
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
            values.insert(name, 0.0);
        }
        if let Some(value) = eval_rpn(rpn, &values) {
            out.push(MetricPoint {
                timestamp: timestamp.to_string(),
                value,
                attributes: Arc::clone(labels),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(ts: &str, v: f64) -> MetricPoint {
        MetricPoint {
            timestamp: ts.to_string(),
            value: v,
            attributes: Arc::default(),
        }
    }

    fn pt_attr(ts: &str, v: f64, host: &str) -> MetricPoint {
        let mut attrs = BTreeMap::new();
        attrs.insert("host.name".to_string(), host.to_string());
        MetricPoint {
            timestamp: ts.to_string(),
            value: v,
            attributes: Arc::new(attrs),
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
    fn formula_error_and_edge_cases_are_handled_cleanly() {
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

        assert!(eval_rpn(&[Token::LeftParen], &HashMap::new()).is_none());
        assert!(eval_rpn(&[Token::Operator(Op::UnaryMinus)], &HashMap::new()).is_none());
        assert!(eval_rpn(&[Token::Operator(Op::Add)], &HashMap::new()).is_none());
        assert!(to_rpn("   ").is_ok_and(|v| v.is_empty()));
    }
}
