//! How much telemetry a check may ask for.
//!
//! One ClickHouse reads the telemetry of every project. It compares a text that a filter looks
//! for place by place, and looks at the time only after each block of rows: one that is long
//! enough keeps it busy long after the check was given up. What the queries and formulas of a
//! metric monitor give is in the server's memory until the check is judged. So a step that asks
//! for more than this is not saved, and a check of one that was saved before says why it judges
//! nothing.

use super::metric_names::view_of;
use crate::js;
use ou_db_pg::MAX_WILDCARD_PATTERNS;
use serde_json::{Map, Value};

/// The longest text that a filter looks for, in UTF-16 units: as long as one that the Logs, Traces
/// and Exceptions pages ask about.
const MAX_TEXT_LENGTH: usize = 2_000;
/// How long the texts are together that one query looks for.
const MAX_TEXTS_LENGTH: usize = 5_000;
/// The most filters on attributes that one query has: as many as a rule has criteria.
const MAX_ATTRIBUTE_FILTERS: usize = 50;
/// The most queries of a step, and the most formulas. The form has names for 26 of both together.
const MAX_QUERIES: usize = 50;
const MAX_FORMULAS: usize = 50;
/// How long the formulas of a step are together, in UTF-16 units.
const MAX_FORMULAS_LENGTH: usize = 5_000;

/// The monitor types that look for texts: where each keeps the settings of its step, and what in
/// them is such a text.
const SEARCHES_BY_TYPE: [(&str, &str, &[&str]); 5] = [
    ("Logs", "logMonitor", &["body"]),
    ("Traces", "traceMonitor", &["spanName"]),
    ("Exceptions", "exceptionMonitor", &["message"]),
    (
        "Profiles",
        "profileMonitor",
        &["profileType", "functionName"],
    ),
    (
        "Security Events",
        "securityEventsMonitor",
        &["messageContains"],
    ),
];

/// The filters on one attribute: one, or a list of them.
fn filters_on_one(saved: &Value) -> &[Value] {
    match saved.as_array() {
        Some(several) if several.iter().any(Value::is_object) => several,
        _ => std::slice::from_ref(saved),
    }
}

/// The texts that a filter looks for within a value. One that is compared with a whole value is
/// none of them: that costs the same however long it is.
fn looked_for_by(filter: &Value) -> Vec<String> {
    let value = filter.get("value").filter(|value| !value.is_null());
    match (filter.get("_type").and_then(Value::as_str), value) {
        (Some("Wildcard" | "NotWildcard"), Some(Value::Array(patterns))) => {
            patterns.iter().map(js::to_string).collect()
        }
        (
            Some("Search" | "NotContains" | "StartsWith" | "EndsWith" | "Wildcard" | "NotWildcard"),
            Some(text),
        ) => vec![js::to_string(text)],
        _ => Vec::new(),
    }
}

/// Why one query asks for too much that looks for the texts `typed` and filters by `attributes`.
fn query_problem<'a>(
    typed: impl Iterator<Item = &'a str>,
    attributes: Option<&Value>,
) -> Option<String> {
    let attributes = attributes.and_then(Value::as_object);
    let filters: Vec<&Value> = attributes
        .into_iter()
        .flat_map(Map::values)
        .flat_map(filters_on_one)
        .collect();
    if filters.len() > MAX_ATTRIBUTE_FILTERS {
        return Some(format!(
            "A query of a monitor can have at most {MAX_ATTRIBUTE_FILTERS} filters on attributes, and this one has {}. Use fewer, or split the checks across more monitors.",
            filters.len()
        ));
    }
    let mut lengths: Vec<usize> = typed.map(js::length).collect();
    for filter in filters {
        let texts = looked_for_by(filter);
        if texts.len() > MAX_WILDCARD_PATTERNS {
            return Some(format!(
                "A wildcard filter can hold at most {MAX_WILDCARD_PATTERNS} patterns, and one of this monitor holds {}. Filter by fewer at once.",
                texts.len()
            ));
        }
        lengths.extend(texts.iter().map(|text| js::length(text)));
    }
    let longest = lengths.iter().copied().max().unwrap_or_default();
    if longest > MAX_TEXT_LENGTH {
        return Some(format!(
            "A monitor can look for a text of at most {MAX_TEXT_LENGTH} characters, and this one looks for one of {longest}. Look for a shorter part of it."
        ));
    }
    let together: usize = lengths.iter().sum();
    (together > MAX_TEXTS_LENGTH).then(|| {
        format!(
            "The texts that a query of a monitor looks for can have at most {MAX_TEXTS_LENGTH} characters together, and those of this one have {together}. Look for shorter parts of them."
        )
    })
}

/// Why a check may not look for what the step of a Logs, Traces, Exceptions, Profiles or Security
/// Events monitor names; nothing when it may.
pub fn search_problem(monitor_type: Option<&str>, step: &Map<String, Value>) -> Option<String> {
    let (_, settings, texts) = SEARCHES_BY_TYPE
        .iter()
        .find(|(name, ..)| Some(*name) == monitor_type)?;
    let settings = step.get(*settings)?;
    let typed = texts.iter().filter_map(|key| settings.get(*key)?.as_str());
    query_problem(typed, settings.get("attributes"))
        // What ends the record of a log is another query.
        .or_else(|| query_problem(std::iter::empty(), settings.get("resolvedByAttributes")))
}

/// Why a check may not read these queries, each by the `filterData` it is saved with, and work out
/// these formulas; nothing when it may.
pub fn queries_problem(
    queries: &[Option<&Map<String, Value>>],
    formulas: &[&str],
) -> Option<String> {
    for (kind, count, most) in [
        ("queries", queries.len(), MAX_QUERIES),
        ("formulas", formulas.len(), MAX_FORMULAS),
    ] {
        if count > most {
            return Some(format!(
                "A step of a monitor can have at most {most} {kind}, and this one has {count}. Split the checks across more monitors."
            ));
        }
    }
    let together: usize = formulas.iter().map(|formula| js::length(formula)).sum();
    if together > MAX_FORMULAS_LENGTH {
        return Some(format!(
            "The formulas of a monitor's step can have at most {MAX_FORMULAS_LENGTH} characters together, and these have {together}. Write shorter ones, or split the checks across more monitors."
        ));
    }
    queries.iter().find_map(|filters| {
        let attributes = filters.and_then(|filters| filters.get("attributes"));
        query_problem(std::iter::empty(), attributes)
    })
}

/// Why a step of this monitor type asks for too much; nothing when it does not.
pub(super) fn step_problem(
    monitor_type: Option<&str>,
    step: &Map<String, Value>,
) -> Option<String> {
    search_problem(monitor_type, step).or_else(|| {
        let view = view_of(monitor_type, step)?;
        let listed = |key: &str| {
            view.get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        };
        let queries: Vec<_> = listed("queryConfigs")
            .map(|query| query.pointer("/metricQueryData/filterData")?.as_object())
            .collect();
        let formulas: Vec<&str> = listed("formulaConfigs")
            .map(|config| {
                let formula = config.pointer("/metricFormulaData/metricFormula");
                let formula = formula.or_else(|| config.get("metricFormula"));
                formula.and_then(Value::as_str).unwrap_or_default()
            })
            .collect();
        queries_problem(&queries, &formulas)
    })
}
