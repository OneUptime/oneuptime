//! A database's health from its engine's latest readings, as Node's
//! `Common/Types/DatabaseServer/DatabaseHealth.ts` judged it for the verdict the server stores:
//! each of its engine's alert templates against the fresh readings, and the worst line crossed.

use crate::engine_readings::{
    fold_reading, fresh_instances, parse_readings, reading_key, templates_of, AlertTemplate,
    ReadingsInstance,
};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::BTreeMap;

/// `DatabaseEngineHealthVerdict`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineHealthVerdict {
    /// The readings were judged and no line is crossed.
    Healthy,
    /// A Warning line is crossed.
    Degraded,
    /// A Critical line is crossed.
    Unhealthy,
}

impl EngineHealthVerdict {
    /// The `engineHealth` column's value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Degraded => "degraded",
            Self::Unhealthy => "unhealthy",
        }
    }
}

/// One template judged (`DatabaseHealthJudgement`, without its words).
#[derive(Debug, Clone, PartialEq)]
pub struct Judgement {
    /// The template.
    pub template: &'static AlertTemplate,
    /// What its criteria compare.
    pub value: f64,
    /// Whether that crosses its line.
    pub is_breached: bool,
}

/// `judgeDatabaseEngineReadings`, as far as the verdict reads it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EngineJudgement {
    /// Some instance reported within fifteen minutes.
    pub has_fresh_readings: bool,
    /// Every template that could be judged.
    pub judgements: Vec<Judgement>,
}

impl EngineJudgement {
    /// `getDatabaseEngineHealthVerdict`: Unhealthy when a Critical line is crossed, Degraded
    /// for any other, Healthy when the readings were judged and none was; None when nothing
    /// could be judged.
    pub fn verdict(&self) -> Option<EngineHealthVerdict> {
        let breached = || self.judgements.iter().filter(|judged| judged.is_breached);
        if breached().next().is_some() {
            return Some(if breached().any(|judged| judged.template.is_critical) {
                EngineHealthVerdict::Unhealthy
            } else {
                EngineHealthVerdict::Degraded
            });
        }
        (!self.judgements.is_empty()).then_some(EngineHealthVerdict::Healthy)
    }
}

/// `judgeDatabaseEngineReadings`: the engine's readings against every template its engine is
/// offered.
pub fn judge_readings(
    engine: Option<&str>,
    readings: &Value,
    now: DateTime<Utc>,
) -> EngineJudgement {
    let readings = parse_readings(readings);
    let instances = fresh_instances(readings.as_ref(), now);
    if instances.is_empty() {
        return EngineJudgement::default();
    }
    let judgements = templates_of(engine)
        .into_iter()
        .filter_map(|template| {
            let (value, is_breached) = judge_template(template, &instances)?;
            Some(Judgement {
                template,
                value,
                is_breached,
            })
        })
        .collect();
    EngineJudgement {
        has_fresh_readings: true,
        judgements,
    }
}

/// `compare`: None for a comparison these rules cannot make.
fn compare(value: f64, filter_type: &str, threshold: f64) -> Option<bool> {
    Some(match filter_type {
        "Greater Than" => value > threshold,
        "Greater Than Or Equal To" => value >= threshold,
        "Less Than" => value < threshold,
        "Less Than Or Equal To" => value <= threshold,
        "Equal To" => value == threshold,
        "Not Equal To" => value != threshold,
        _ => return None,
    })
}

/// `aliasValue`: a query's value, or the formula's when the alias is the formula's.
fn alias_value(
    template: &AlertTemplate,
    alias: &str,
    values: &BTreeMap<String, f64>,
) -> Option<f64> {
    if let Some(formula) = template
        .formula
        .as_ref()
        .filter(|formula| formula.alias == alias)
    {
        return evaluate_formula(&formula.expression, values);
    }
    values.get(alias).copied().filter(|value| value.is_finite())
}

/// `judgeDatabaseAlertTemplate`: what a template's criteria compare and whether that crosses its
/// line. None when it cannot be judged: a query nobody reported, a formula with no answer (a
/// Redis with no maxmemory divides by zero), or an Engine Metrics Stopped template, whose line
/// is the engine's silence.
pub fn judge_template(
    template: &AlertTemplate,
    instances: &[&ReadingsInstance],
) -> Option<(f64, bool)> {
    let criteria = &template.criteria;
    if criteria.trigger_on_no_data {
        return None;
    }
    let mut values = BTreeMap::new();
    for query in &template.queries {
        let value = fold_reading(instances, &reading_key(query), query.aggregation)?;
        values.insert(query.alias.clone(), value);
    }
    let value = alias_value(template, &criteria.metric_alias, &values)?;
    let crossed = compare(value, &criteria.filter_type, criteria.threshold)?;
    let Some(second) = criteria.additional_filter.as_ref().filter(|_| crossed) else {
        return Some((value, crossed));
    };
    // A two-condition breach: the second must hold too.
    let second_crossed = alias_value(template, &second.metric_alias, &values)
        .and_then(|other| compare(other, &second.filter_type, second.value));
    Some((value, second_crossed == Some(true)))
}

/// The value of a template's formula for one point of each query, as Node's
/// `MetricFormulaEvaluator` works it out: `+ - * / % ^` and parentheses over the query aliases
/// and numbers. None when it has no finite answer (a division by zero is none) or cannot be
/// read.
pub fn evaluate_formula(expression: &str, values: &BTreeMap<String, f64>) -> Option<f64> {
    let tokens = tokenize(expression)?;
    let mut parser = Parser {
        tokens: &tokens,
        at: 0,
        values,
    };
    let value = parser.sum()?;
    (parser.at == tokens.len() && value.is_finite()).then_some(value)
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    Name(String),
    Operator(char),
    Open,
    Close,
}

fn tokenize(expression: &str) -> Option<Vec<Token>> {
    let chars: Vec<char> = expression.chars().collect();
    let mut tokens = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let c = chars[at];
        if c.is_whitespace() {
            at += 1;
        } else if c == '(' {
            tokens.push(Token::Open);
            at += 1;
        } else if c == ')' {
            tokens.push(Token::Close);
            at += 1;
        } else if matches!(c, '+' | '-' | '*' | '/' | '%' | '^') {
            tokens.push(Token::Operator(c));
            at += 1;
        } else if c.is_ascii_digit() || c == '.' {
            let start = at;
            while at < chars.len() && (chars[at].is_ascii_digit() || chars[at] == '.') {
                at += 1;
            }
            let text: String = chars[start..at].iter().collect();
            tokens.push(Token::Number(text.parse().ok()?));
        } else if c.is_alphabetic() || c == '_' || c == '$' {
            let start = at;
            while at < chars.len()
                && (chars[at].is_alphanumeric() || chars[at] == '_' || chars[at] == '$')
            {
                at += 1;
            }
            let name: String = chars[start..at].iter().collect();
            tokens.push(Token::Name(name.trim_start_matches('$').to_string()));
        } else {
            return None;
        }
    }
    Some(tokens)
}

struct Parser<'a> {
    tokens: &'a [Token],
    at: usize,
    values: &'a BTreeMap<String, f64>,
}

impl Parser<'_> {
    fn peek_operator(&self) -> Option<char> {
        match self.tokens.get(self.at) {
            Some(Token::Operator(operator)) => Some(*operator),
            _ => None,
        }
    }

    /// `a + b - c`, left to right.
    fn sum(&mut self) -> Option<f64> {
        let mut value = self.product()?;
        while let Some(operator) = self.peek_operator().filter(|op| matches!(op, '+' | '-')) {
            self.at += 1;
            let right = self.product()?;
            value = if operator == '+' {
                value + right
            } else {
                value - right
            };
        }
        Some(value)
    }

    /// `a * b / c % d`, left to right; dividing by zero has no answer.
    fn product(&mut self) -> Option<f64> {
        let mut value = self.power()?;
        while let Some(operator) = self
            .peek_operator()
            .filter(|op| matches!(op, '*' | '/' | '%'))
        {
            self.at += 1;
            let right = self.power()?;
            value = match operator {
                '*' => value * right,
                _ if right == 0.0 => f64::NAN,
                '/' => value / right,
                _ => value % right,
            };
        }
        Some(value)
    }

    /// `a ^ b ^ c`, right to left.
    fn power(&mut self) -> Option<f64> {
        let base = self.unary()?;
        if self.peek_operator() == Some('^') {
            self.at += 1;
            let exponent = self.power()?;
            return Some(base.powf(exponent));
        }
        Some(base)
    }

    fn unary(&mut self) -> Option<f64> {
        if self.peek_operator() == Some('-') {
            self.at += 1;
            return Some(-self.unary()?);
        }
        if self.peek_operator() == Some('+') {
            self.at += 1;
            return self.unary();
        }
        self.atom()
    }

    fn atom(&mut self) -> Option<f64> {
        let token = self.tokens.get(self.at)?.clone();
        self.at += 1;
        match token {
            Token::Number(value) => Some(value),
            Token::Name(name) => self.values.get(&name).copied(),
            Token::Open => {
                let value = self.sum()?;
                (self.tokens.get(self.at) == Some(&Token::Close)).then_some(())?;
                self.at += 1;
                Some(value)
            }
            Token::Operator(_) | Token::Close => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare_handles_every_filter_type_and_rejects_unknown() {
        assert_eq!(compare(5.0, "Greater Than", 3.0), Some(true));
        assert_eq!(compare(5.0, "Greater Than", 5.0), Some(false));
        assert_eq!(compare(5.0, "Greater Than Or Equal To", 5.0), Some(true));
        assert_eq!(compare(3.0, "Less Than", 5.0), Some(true));
        assert_eq!(compare(5.0, "Less Than Or Equal To", 5.0), Some(true));
        assert_eq!(compare(5.0, "Equal To", 5.0), Some(true));
        assert_eq!(compare(4.0, "Not Equal To", 5.0), Some(true));
        assert_eq!(compare(4.0, "Between", 5.0), None);
    }

    #[test]
    fn evaluate_formula_covers_operators_unary_power_and_syntax_errors() {
        let vars = BTreeMap::from([("a".to_string(), 10.0), ("b".to_string(), 3.0)]);
        assert_eq!(evaluate_formula("a - b", &vars), Some(7.0));
        assert_eq!(evaluate_formula("a % b", &vars), Some(1.0));
        assert_eq!(evaluate_formula("2 ^ 3 ^ 2", &vars), Some(512.0));
        assert_eq!(evaluate_formula("-a + +b", &vars), Some(-7.0));
        assert_eq!(evaluate_formula("($a - $b) * 2", &vars), Some(14.0));
        assert_eq!(evaluate_formula("a % 0", &vars), None);
        assert_eq!(evaluate_formula("a @ b", &vars), None);
        assert_eq!(evaluate_formula(")", &vars), None);
        assert_eq!(evaluate_formula("* 2", &vars), None);
        assert_eq!(evaluate_formula("(a + b", &vars), None);
        assert_eq!(evaluate_formula("a b", &vars), None);
    }
}
