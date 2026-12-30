//! Whether a PromQL query is one this server runs as written, and what is
//! wrong with it when it is not: Node's check of an imported query
//! (`findPromQLImportProblem`, packages/Common/Utils/ObservabilityImport/
//! PromQLImportQuery.ts), with the type rules of Node's parser
//! (`PromQLParser`, `PromQLFunctions`), the interval macros of Grafana's
//! queries (`PromQLGrafanaMacros`) and the value a chart draws and a monitor
//! compares (`PromQLMonitorExpression`).
//!
//! What is checked is what [`crate::promql_loki`] runs: its parser, and the
//! functions its evaluator has, which are listed here.

use self::PromValueType::{
    InstantVector as VECTOR, RangeVector as MATRIX, Scalar as SCALAR, String as TEXT,
};
use crate::promql_loki::{parse_promql, BinaryOp, PromAggOp, PromExpr};
use chrono::{DateTime, Utc};

/// What a PromQL expression evaluates to (`PromQLValueType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromValueType {
    /// A number.
    Scalar,
    /// One value per series.
    InstantVector,
    /// A window of values per series (`metric[5m]`).
    RangeVector,
    /// Text.
    String,
}

impl PromValueType {
    /// The type as a sentence names it (`PROMQL_VALUE_TYPE_WITH_ARTICLE`).
    pub fn with_article(self) -> &'static str {
        match self {
            Self::Scalar => "a scalar",
            Self::InstantVector => "an instant vector",
            Self::RangeVector => "a range vector",
            Self::String => "a string",
        }
    }
}

/// Node's `PROMQL_NATIVE_HISTOGRAM_FUNCTIONS`: functions over native
/// histograms, which OneUptime does not store.
const NATIVE_HISTOGRAM_FUNCTIONS: &[&str] = &[
    "histogram_avg",
    "histogram_count",
    "histogram_fraction",
    "histogram_stddev",
    "histogram_stdvar",
    "histogram_sum",
];

/// How a call to a function is read (`PromQLFunctionSignature`): the types
/// of its arguments, how many more it may take (`variadic`: 0 none, -1 any,
/// else that many), and what it returns.
#[derive(Debug, Clone, Copy)]
pub struct PromFunctionSignature {
    /// The type of each argument; one past the last takes the last's type.
    pub arg_types: &'static [PromValueType],
    /// 0: exactly `arg_types`; -1: the last may repeat; n: up to n more.
    pub variadic: i8,
    /// What a call returns.
    pub return_type: PromValueType,
}

const fn signature(
    arg_types: &'static [PromValueType],
    variadic: i8,
    return_type: PromValueType,
) -> PromFunctionSignature {
    PromFunctionSignature {
        arg_types,
        variadic,
        return_type,
    }
}

/// A value for each series, of one value each.
const OF_VECTOR: PromFunctionSignature = signature(&[VECTOR], 0, VECTOR);
/// A value for each series, of a window of values each.
const OF_RANGE: PromFunctionSignature = signature(&[MATRIX], 0, VECTOR);
/// A part of the time that each value is, or of the time that is asked about.
const OF_TIME: PromFunctionSignature = signature(&[VECTOR], 1, VECTOR);

/// The functions [`crate::promql_loki`]'s evaluator runs, in the order
/// JavaScript's `sort()` puts them, with the signature Node's
/// `PROMQL_FUNCTIONS` gives each. The evaluator runs none that is not here.
const PROMQL_FUNCTIONS: &[(&str, PromFunctionSignature)] = &[
    ("abs", OF_VECTOR),
    ("absent", OF_VECTOR),
    ("absent_over_time", OF_RANGE),
    ("acos", OF_VECTOR),
    ("acosh", OF_VECTOR),
    ("asin", OF_VECTOR),
    ("asinh", OF_VECTOR),
    ("atan", OF_VECTOR),
    ("atanh", OF_VECTOR),
    ("avg_over_time", OF_RANGE),
    ("ceil", OF_VECTOR),
    ("changes", OF_RANGE),
    ("clamp", signature(&[VECTOR, SCALAR, SCALAR], 0, VECTOR)),
    ("clamp_max", signature(&[VECTOR, SCALAR], 0, VECTOR)),
    ("clamp_min", signature(&[VECTOR, SCALAR], 0, VECTOR)),
    ("cos", OF_VECTOR),
    ("cosh", OF_VECTOR),
    ("count_over_time", OF_RANGE),
    ("day_of_month", OF_TIME),
    ("day_of_week", OF_TIME),
    ("day_of_year", OF_TIME),
    ("days_in_month", OF_TIME),
    ("deg", OF_VECTOR),
    ("delta", OF_RANGE),
    ("deriv", OF_RANGE),
    (
        "double_exponential_smoothing",
        signature(&[MATRIX, SCALAR, SCALAR], 0, VECTOR),
    ),
    ("exp", OF_VECTOR),
    ("floor", OF_VECTOR),
    (
        "histogram_quantile",
        signature(&[SCALAR, VECTOR], 0, VECTOR),
    ),
    (
        "holt_winters",
        signature(&[MATRIX, SCALAR, SCALAR], 0, VECTOR),
    ),
    ("hour", OF_TIME),
    ("idelta", OF_RANGE),
    ("increase", OF_RANGE),
    ("irate", OF_RANGE),
    (
        "label_join",
        signature(&[VECTOR, TEXT, TEXT, TEXT], -1, VECTOR),
    ),
    (
        "label_replace",
        signature(&[VECTOR, TEXT, TEXT, TEXT, TEXT], 0, VECTOR),
    ),
    ("last_over_time", OF_RANGE),
    ("ln", OF_VECTOR),
    ("log10", OF_VECTOR),
    ("log2", OF_VECTOR),
    ("mad_over_time", OF_RANGE),
    ("max_over_time", OF_RANGE),
    ("min_over_time", OF_RANGE),
    ("minute", OF_TIME),
    ("month", OF_TIME),
    ("pi", signature(&[], 0, SCALAR)),
    ("predict_linear", signature(&[MATRIX, SCALAR], 0, VECTOR)),
    ("present_over_time", OF_RANGE),
    (
        "quantile_over_time",
        signature(&[SCALAR, MATRIX], 0, VECTOR),
    ),
    ("rad", OF_VECTOR),
    ("rate", OF_RANGE),
    ("resets", OF_RANGE),
    ("round", signature(&[VECTOR, SCALAR], 1, VECTOR)),
    ("scalar", signature(&[VECTOR], 0, SCALAR)),
    ("sgn", OF_VECTOR),
    ("sin", OF_VECTOR),
    ("sinh", OF_VECTOR),
    ("sort", OF_VECTOR),
    ("sort_by_label", signature(&[VECTOR, TEXT], -1, VECTOR)),
    ("sort_by_label_desc", signature(&[VECTOR, TEXT], -1, VECTOR)),
    ("sort_desc", OF_VECTOR),
    ("sqrt", OF_VECTOR),
    ("stddev_over_time", OF_RANGE),
    ("stdvar_over_time", OF_RANGE),
    ("sum_over_time", OF_RANGE),
    ("tan", OF_VECTOR),
    ("tanh", OF_VECTOR),
    ("time", signature(&[], 0, SCALAR)),
    ("timestamp", OF_VECTOR),
    ("vector", signature(&[SCALAR], 0, VECTOR)),
    ("year", OF_TIME),
];

/// The names of [`PROMQL_FUNCTIONS`]: what a model converting a query is told
/// it may use.
pub const PROMQL_FUNCTION_NAMES: &[&str] = &{
    let mut names = [""; PROMQL_FUNCTIONS.len()];
    let mut place = 0;
    while place < names.len() {
        names[place] = PROMQL_FUNCTIONS[place].0;
        place += 1;
    }
    names
};

/// The signature of a function; none for one this server does not run.
pub fn promql_function(name: &str) -> Option<PromFunctionSignature> {
    let place = PROMQL_FUNCTIONS.binary_search_by_key(&name, |(known, _)| *known);
    Some(PROMQL_FUNCTIONS[place.ok()?].1)
}

/// What Grafana's interval macros stand for (`GrafanaIntervalValues`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrafanaIntervalValues {
    /// `$__interval`.
    pub interval_in_seconds: u64,
    /// `$__rate_interval`.
    pub rate_interval_in_seconds: u64,
    /// `$__range`.
    pub range_in_seconds: u64,
}

/// The values a query is checked with (`GRAFANA_MACRO_CHECK_VALUES`).
pub const GRAFANA_MACRO_CHECK_VALUES: GrafanaIntervalValues = GrafanaIntervalValues {
    interval_in_seconds: 15,
    rate_interval_in_seconds: 60,
    range_in_seconds: 3600,
};

/// The macros, in the order Node's pattern tries them.
const GRAFANA_INTERVAL_MACROS: &[&str] = &[
    "rate_interval_ms",
    "rate_interval",
    "interval_ms",
    "interval",
    "range_ms",
    "range_s",
    "range",
];

/// What one macro is replaced with (`macroText`).
fn macro_text(name: &str, values: &GrafanaIntervalValues) -> String {
    match name {
        "interval" => format!("{}s", values.interval_in_seconds),
        "interval_ms" => values.interval_in_seconds.saturating_mul(1000).to_string(),
        "rate_interval" => format!("{}s", values.rate_interval_in_seconds),
        "rate_interval_ms" => values
            .rate_interval_in_seconds
            .saturating_mul(1000)
            .to_string(),
        "range" => format!("{}s", values.range_in_seconds),
        "range_s" => values.range_in_seconds.to_string(),
        "range_ms" => values.range_in_seconds.saturating_mul(1000).to_string(),
        _ => String::new(),
    }
}

/// The macro written at the start of `rest`, and how long it is:
/// `$__name` not followed by a letter, digit or `_`, or `${__name}`.
fn macro_at(rest: &str) -> Option<(&'static str, usize)> {
    if let Some(after) = rest.strip_prefix("$__") {
        for name in GRAFANA_INTERVAL_MACROS {
            if let Some(tail) = after.strip_prefix(name) {
                let continues = tail
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
                if !continues {
                    return Some((name, 3 + name.len()));
                }
            }
        }
        return None;
    }
    let after = rest.strip_prefix("${__")?;
    GRAFANA_INTERVAL_MACROS.iter().find_map(|name| {
        after
            .strip_prefix(name)
            .filter(|tail| tail.starts_with('}'))
            .map(|_| (*name, 5 + name.len()))
    })
}

/// A query with Grafana's interval macros filled in from `values`
/// (`fillGrafanaIntervalMacros`).
pub fn fill_grafana_interval_macros(query: &str, values: &GrafanaIntervalValues) -> String {
    if !query.contains('$') {
        return query.to_string();
    }
    let mut filled = String::with_capacity(query.len());
    let mut index = 0;
    while let Some(offset) = query[index..].find('$') {
        let at = index + offset;
        filled.push_str(&query[index..at]);
        match macro_at(&query[at..]) {
            Some((name, length)) => {
                filled.push_str(&macro_text(name, values));
                index = at + length;
            }
            None => {
                filled.push('$');
                index = at + 1;
            }
        }
    }
    filled.push_str(&query[index..]);
    filled
}

/// How often Grafana takes a metric to be read, in seconds, where a data source does not say. None
/// is taken to be read more often.
const SCRAPE_INTERVAL: u64 = 15;

/// Fills in Grafana's interval macros, `$__rate_interval` and the others, for the window and the
/// step that a PromQL query runs at (`applyGrafanaIntervalMacros`), as Grafana does where a data
/// source does not say how often its metrics are read.
pub fn apply_grafana_interval_macros(
    query: &str,
    start_date: DateTime<Utc>,
    end_date: DateTime<Utc>,
    step_in_seconds: u64,
) -> String {
    let time = (start_date, end_date);
    fill_in_macros_at_pace(query, time, step_in_seconds, SCRAPE_INTERVAL)
}

/// [`apply_grafana_interval_macros`] for metrics that have a point every `pace` seconds. `rate()`
/// needs two points in its window: `$__rate_interval` is long enough for four, so that one may be
/// late or missing, and reaches one further back than a step does, so that none falls between two.
pub(crate) fn fill_in_macros_at_pace(
    query: &str,
    (start, end): (DateTime<Utc>, DateTime<Utc>),
    step_in_seconds: u64,
    pace: u64,
) -> String {
    let interval = step_in_seconds.max(SCRAPE_INTERVAL);
    let pace = pace.max(SCRAPE_INTERVAL);
    let range = (end - start).num_milliseconds().max(0);
    let values = GrafanaIntervalValues {
        interval_in_seconds: interval,
        rate_interval_in_seconds: interval.saturating_add(pace).max(pace.saturating_mul(4)),
        // To the nearest second.
        range_in_seconds: (range.unsigned_abs() + 500).div_euclid(1000).max(1),
    };
    fill_grafana_interval_macros(query, &values)
}

/// Whether a query is written with `$__rate_interval`, the one macro whose length depends on how
/// often its metrics are sent.
pub(crate) fn names_rate_interval(query: &str) -> bool {
    query.match_indices('$').any(|(at, _)| {
        macro_at(&query[at..]).is_some_and(|(name, _)| name.starts_with("rate_interval"))
    })
}

/// The step of a chart of about 250 points, of ten seconds to a day
/// (`DataSourceLimitsUtil.getStepInSeconds`).
pub fn default_step_in_seconds(start: DateTime<Utc>, end: DateTime<Utc>) -> u64 {
    let range = u64::try_from((end - start).num_seconds()).unwrap_or_default();
    range.div_ceil(250).clamp(10, 24 * 60 * 60)
}

/// Whether a sample value is a duration, as `5m` or `30s` start
/// (`DURATION_START`).
fn starts_as_duration(value: &str) -> bool {
    let digits = value.chars().take_while(char::is_ascii_digit).count();
    digits > 0
        && value[digits..]
            .chars()
            .next()
            .is_some_and(|unit| matches!(unit, 's' | 'm' | 'h' | 'd' | 'w' | 'y'))
}

/// A query's dashboard variables (`{{name}}` outside quotes) written as a
/// value they could take, so the parser can read it (`withSampleValues`):
/// the variable's sample when one is given, else `5m` in a range and `1`
/// elsewhere. Text in quotes stays as written.
pub fn with_sample_values(text: &str, sample_value: &dyn Fn(&str) -> Option<String>) -> String {
    let mut result = String::with_capacity(text.len());
    let mut quote: Option<char> = None;
    // Where the last "}}" is: a "{{" after it is no variable.
    let last_close = text.rfind("}}").unwrap_or(0);
    let mut chars = text.char_indices().peekable();
    while let Some((index, c)) = chars.next() {
        if let Some(open) = quote {
            result.push(c);
            if c == '\\' && open != '`' {
                if let Some((_, escaped)) = chars.next() {
                    result.push(escaped);
                }
            } else if c == open {
                quote = None;
            }
            continue;
        }
        if matches!(c, '"' | '\'' | '`') {
            quote = Some(c);
            result.push(c);
            continue;
        }
        if c == '{' && index < last_close && text[index + 1..].starts_with('{') {
            if let Some(end) = text[index + 2..].find("}}").map(|end| index + 2 + end) {
                let name = text[index + 2..end].trim();
                let before = result.trim_end();
                let in_brackets = before.ends_with('[') || before.ends_with(':');
                let sample = sample_value(name).filter(|sample| !sample.is_empty());
                let value = match sample {
                    Some(sample) if !in_brackets || starts_as_duration(&sample) => sample,
                    _ if in_brackets => "5m".to_string(),
                    _ => "1".to_string(),
                };
                result.push_str(&value);
                while chars.peek().is_some_and(|(next, _)| *next <= end + 1) {
                    chars.next();
                }
                continue;
            }
        }
        result.push(c);
    }
    result
}

/// What Node's import says of a query its parser does not read
/// (`QUERY_DOES_NOT_PARSE`), with the parser's words.
pub fn query_does_not_parse(error: &str) -> String {
    format!("OneUptime's PromQL does not read this query: {error}")
}

/// What Node's import says of a query that returns a range vector or text
/// (`QUERY_IS_RANGE_VECTOR`).
pub const QUERY_IS_RANGE_VECTOR: &str =
    "The query returns a range vector or text, which this cannot draw or compare.";

/// Why a query OneUptime AI wrote cannot be used, or none when it can
/// (`findPromQLImportProblem`, worded as `checkImportQueryDraft` words it):
/// with its variables and macros filled with a value they could take, it
/// parses, follows the type rules, and returns numbers per series.
pub fn find_promql_import_problem(promql: &str) -> Option<String> {
    let check = fill_grafana_interval_macros(
        &with_sample_values(promql, &|_| None),
        &GRAFANA_MACRO_CHECK_VALUES,
    );
    let expression = match parse_promql(&check) {
        Ok(expression) => expression,
        Err(error) => return Some(query_does_not_parse(&error)),
    };
    match checked_type(&expression) {
        Err(error) => Some(query_does_not_parse(&error)),
        Ok(PromValueType::RangeVector | PromValueType::String) => {
            Some(QUERY_IS_RANGE_VECTOR.to_string())
        }
        Ok(_) => None,
    }
}

/// What an expression evaluates to (`getPromQLValueType`), with the type
/// rules Node's parser refuses an expression by, in its words.
pub fn checked_type(expression: &PromExpr) -> Result<PromValueType, String> {
    match expression {
        PromExpr::Number(_) => Ok(SCALAR),
        PromExpr::String(_) => Ok(PromValueType::String),
        PromExpr::VectorSelector(_) => Ok(VECTOR),
        PromExpr::MatrixSelector { .. } => Ok(MATRIX),
        PromExpr::Subquery { expr, .. } => match checked_type(expr)? {
            VECTOR => Ok(MATRIX),
            other => Err(format!(
                "A subquery ([range:step]) needs an instant vector before it, not {}.",
                other.with_article()
            )),
        },
        PromExpr::Call { name, args } => checked_call(name, args),
        PromExpr::Aggregation {
            op, param, expr, ..
        } => {
            let parameter_type = param.as_deref().map(checked_type).transpose()?;
            let expression_type = checked_type(expr)?;
            let name = aggregation_name(*op);
            expect_type(
                expr,
                expression_type,
                VECTOR,
                &format!("the expression in {name}(...)"),
            )?;
            if let (Some(parameter), Some(actual)) = (param.as_deref(), parameter_type) {
                let expected = if *op == PromAggOp::CountValues {
                    PromValueType::String
                } else {
                    SCALAR
                };
                expect_type(
                    parameter,
                    actual,
                    expected,
                    &format!("the first argument of {name}(...)"),
                )?;
            }
            Ok(VECTOR)
        }
        PromExpr::UnaryNeg(operand) => {
            let operand_type = checked_type(operand)?;
            if !matches!(operand_type, SCALAR | VECTOR) {
                return Err(format!(
                    "A unary \"-\" works on a number or an instant vector, not on {}.",
                    operand_type.with_article()
                ));
            }
            Ok(operand_type)
        }
        PromExpr::Binary {
            op,
            return_bool,
            lhs,
            rhs,
            ..
        } => {
            let lhs_type = checked_type(lhs)?;
            let rhs_type = checked_type(rhs)?;
            let operator = binary_operator(*op);
            if is_comparison(*op) && !return_bool && lhs_type == SCALAR && rhs_type == SCALAR {
                return Err(format!(
                    "A comparison between two numbers needs the bool modifier: write \"{operator} bool\"."
                ));
            }
            for side in [lhs_type, rhs_type] {
                if !matches!(side, SCALAR | VECTOR) {
                    return Err(format!(
                        "\"{operator}\" works on numbers and instant vectors, not on {}.",
                        side.with_article()
                    ));
                }
            }
            if matches!(op, BinaryOp::And | BinaryOp::Or | BinaryOp::Unless)
                && (lhs_type == SCALAR || rhs_type == SCALAR)
            {
                return Err(format!(
                    "\"{operator}\" works between two instant vectors, not with a number."
                ));
            }
            Ok(if lhs_type == SCALAR && rhs_type == SCALAR {
                SCALAR
            } else {
                VECTOR
            })
        }
    }
}

/// A call's type: the function is one this server runs, it is given as
/// many arguments as it takes, each of its type (`parseCall`).
fn checked_call(name: &str, args: &[PromExpr]) -> Result<PromValueType, String> {
    if NATIVE_HISTOGRAM_FUNCTIONS.contains(&name) {
        return Err(format!(
            "{name}() reads Prometheus native histograms, which OneUptime does not store. Read the histogram's _count, _sum and _bucket series instead, for example with histogram_quantile()."
        ));
    }
    let Some(signature) = promql_function(name) else {
        return Err(format!(
            "Unknown function \"{name}\". The docs list every function OneUptime evaluates."
        ));
    };
    let arg_types = args
        .iter()
        .map(checked_type)
        .collect::<Result<Vec<_>, _>>()?;
    let fixed = signature.arg_types.len();
    let given = args.len();
    if signature.variadic == 0 && given != fixed {
        return Err(format!(
            "{name}() takes {fixed} {}, but the query gives it {given}.",
            arguments(fixed)
        ));
    }
    if signature.variadic != 0 {
        let minimum = fixed.saturating_sub(1);
        if given < minimum {
            return Err(format!(
                "{name}() takes at least {minimum} {}, but the query gives it {given}.",
                arguments(minimum)
            ));
        }
        if let Ok(more) = usize::try_from(signature.variadic) {
            let maximum = minimum + more;
            if given > maximum {
                return Err(format!(
                    "{name}() takes at most {maximum} {}, but the query gives it {given}.",
                    arguments(maximum)
                ));
            }
        }
    }
    for (index, (arg, actual)) in args.iter().zip(arg_types).enumerate() {
        let Some(expected) = signature
            .arg_types
            .get(index.min(fixed.saturating_sub(1)))
            .copied()
        else {
            continue;
        };
        expect_type(
            arg,
            actual,
            expected,
            &format!("argument {} of {name}()", index + 1),
        )?;
    }
    Ok(signature.return_type)
}

/// "argument" or "arguments".
fn arguments(count: usize) -> &'static str {
    if count == 1 {
        "argument"
    } else {
        "arguments"
    }
}

/// An expression of the type a place takes (`expectType`).
fn expect_type(
    expression: &PromExpr,
    actual: PromValueType,
    expected: PromValueType,
    context: &str,
) -> Result<(), String> {
    if actual == expected {
        return Ok(());
    }
    let hint = if expected == MATRIX && matches!(expression, PromExpr::VectorSelector(_)) {
        " Add a range, such as [5m], after the selector."
    } else {
        ""
    };
    Err(format!(
        "{} must be {}, but it is {}.{hint}",
        capitalize(context),
        expected.with_article(),
        actual.with_article()
    ))
}

/// `capitalize`.
fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Whether an operator compares.
fn is_comparison(op: BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Eq | BinaryOp::Neq | BinaryOp::Gt | BinaryOp::Gte | BinaryOp::Lt | BinaryOp::Lte
    )
}

/// An operator as a query writes it.
fn binary_operator(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
        BinaryOp::Mod => "%",
        BinaryOp::Pow => "^",
        BinaryOp::Atan2 => "atan2",
        BinaryOp::Eq => "==",
        BinaryOp::Neq => "!=",
        BinaryOp::Gt => ">",
        BinaryOp::Gte => ">=",
        BinaryOp::Lt => "<",
        BinaryOp::Lte => "<=",
        BinaryOp::And => "and",
        BinaryOp::Or => "or",
        BinaryOp::Unless => "unless",
    }
}

/// An aggregation as a query writes it.
fn aggregation_name(op: PromAggOp) -> &'static str {
    match op {
        PromAggOp::Sum => "sum",
        PromAggOp::Avg => "avg",
        PromAggOp::Min => "min",
        PromAggOp::Max => "max",
        PromAggOp::Count => "count",
        PromAggOp::Stddev => "stddev",
        PromAggOp::Stdvar => "stdvar",
        PromAggOp::Group => "group",
        PromAggOp::Topk => "topk",
        PromAggOp::Bottomk => "bottomk",
        PromAggOp::Quantile => "quantile",
        PromAggOp::CountValues => "count_values",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rate_interval_holds_four_points_of_a_metric() {
        let end = DateTime::<Utc>::UNIX_EPOCH + chrono::Duration::hours(1);
        let time = (DateTime::<Utc>::UNIX_EPOCH, end);
        let query = "$__rate_interval ${__rate_interval_ms} $__interval $__range";
        for (pace, step, filled) in [
            // Grafana's own numbers for its 15 seconds, and for a metric that is sent more often.
            (15, 15, "60s 60000 15s 3600s"),
            (1, 15, "60s 60000 15s 3600s"),
            (0, 10, "60s 60000 15s 3600s"),
            (15, 300, "315s 315000 300s 3600s"),
            (30, 15, "120s 120000 15s 3600s"),
            (60, 15, "240s 240000 15s 3600s"),
            (60, 300, "360s 360000 300s 3600s"),
            (300, 15, "1200s 1200000 15s 3600s"),
        ] {
            let told = fill_in_macros_at_pace(query, time, step, pace);
            assert_eq!(told, filled, "a point each {pace} s, a step of {step} s");
        }

        for (query, is_named) in [
            ("rate(up[$__rate_interval])", true),
            ("rate(up[${__rate_interval}]) + $__interval", true),
            ("$1 + $__rate_interval_ms", true),
            (
                "rate(up[$__interval]) + $__rate_intervals + $__range",
                false,
            ),
            ("${__rate_interval", false),
            ("up", false),
        ] {
            assert_eq!(names_rate_interval(query), is_named, "{query}");
        }
    }

    #[test]
    fn grafana_macros_sample_values_and_import_checks_cover_all_branches() {
        assert_eq!(
            fill_grafana_interval_macros("up", &GRAFANA_MACRO_CHECK_VALUES),
            "up"
        );
        let filled = fill_grafana_interval_macros(
            "rate(http_total[$__rate_interval]) + avg_over_time(x[${__interval}]) + $__interval_ms + $unknown + $__interval_extra",
            &GRAFANA_MACRO_CHECK_VALUES,
        );
        assert!(!filled.contains("$__rate_interval"));
        assert!(!filled.contains("${__interval}"));
        assert!(filled.contains("$unknown"));
        assert!(filled.contains("$__interval_extra"));

        let sampled = with_sample_values(
            r#"rate(m{a="\"{{keep}}\"", b=`{{raw}}`}[{{win}}]) + m[{{bad_win}}] + m[{{none_win}}] + {{scale}} + {{missing}}"#,
            &|name| match name {
                "win" => Some("30s".into()),
                "bad_win" => Some("notadur".into()),
                "scale" => Some("42".into()),
                _ => None,
            },
        );
        assert!(sampled.contains(r#"a="\"{{keep}}\"""#));
        assert!(sampled.contains("`{{raw}}`"));
        assert!(sampled.contains("[30s]"));
        assert!(sampled.contains("[5m]"));
        assert!(sampled.contains("+ 42 + 1"));

        assert!(
            find_promql_import_problem("rate(http_requests_total[$__rate_interval])").is_none()
        );
        assert!(
            find_promql_import_problem("http_requests_total[5m]").as_deref()
                == Some(QUERY_IS_RANGE_VECTOR)
        );
        assert!(find_promql_import_problem("-http_requests_total[5m]").is_some());
        assert!(find_promql_import_problem("(((bad").is_some());

        for op in [
            BinaryOp::Add,
            BinaryOp::Sub,
            BinaryOp::Mul,
            BinaryOp::Div,
            BinaryOp::Mod,
            BinaryOp::Pow,
            BinaryOp::Atan2,
            BinaryOp::Eq,
            BinaryOp::Neq,
            BinaryOp::Gt,
            BinaryOp::Gte,
            BinaryOp::Lt,
            BinaryOp::Lte,
            BinaryOp::And,
            BinaryOp::Or,
            BinaryOp::Unless,
        ] {
            assert!(!binary_operator(op).is_empty());
        }
        for agg in [
            PromAggOp::Sum,
            PromAggOp::Avg,
            PromAggOp::Min,
            PromAggOp::Max,
            PromAggOp::Count,
            PromAggOp::Stddev,
            PromAggOp::Stdvar,
            PromAggOp::Group,
            PromAggOp::Topk,
            PromAggOp::Bottomk,
            PromAggOp::Quantile,
            PromAggOp::CountValues,
        ] {
            assert!(!aggregation_name(agg).is_empty());
        }
    }
}
