//! Which saved records read a log's or a span's fields, and whether a drop or sample filter takes
//! records they keep (Node's `Utils/Telemetry/TelemetryFieldReferences`,
//! `Server/Utils/Telemetry/TelemetryFieldReaders` and `Utils/Telemetry/DropFilterQueryReads`).
//!
//! A drop filter takes whole records, so it asks of each query a saved record keeps records by
//! whether the two can keep the same record. A query is the signal it reads, the services it is
//! limited to, the values it pins a field to (a severity, a span status, an attribute's exact
//! values) and the fields it reads, which the answer names. The filter's query is read under what
//! the reader's query pins, one condition at a time - true, false or not known - and joined as
//! AND, OR and NOT join them: only a filter that is false under the reader's query leaves it
//! alone. A condition on anything the reader does not pin is not known, so the two are said to
//! overlap: the form would rather name a monitor that may lose records than miss one that does.
//!
//! The records are read as the server, so every reader is counted, and named only where the
//! person asking may read them; the rest are a count, never a name. A kind that cannot be read is
//! said to be unchecked, never empty.
//!
//! Walked here: monitors (their Logs, Traces and Exceptions steps), dashboards (their Log Stream,
//! Log Chart, Trace Chart and Trace Table widgets and their telemetry attribute variables), saved
//! views (Logs, Traces and Exceptions), log and trace recording rules, and request SLOs (their
//! services' entry spans, by their request filters).
//!
//! Every walker reads its query as it is stored, defensively - JSON a person or the API wrote, an
//! older shape, a value of the wrong type - and never fails: a part it cannot read is left out,
//! not guessed. (Attributes are read in the order of their keys, where Node read them in the order
//! they were written: the first few a reader is said to read may differ, never whether it reads.)

mod monitors_and_rules;
#[cfg(test)]
mod tests;
mod views_and_dashboards;

pub use monitors_and_rules::*;
pub use views_and_dashboards::*;

use crate::drop_filter_impact::Signal;
use ou_telemetry::pipelines::{CompiledFilter, FilterComparison, FilterOp};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// How deep, and how many values, a stored query is walked.
pub(super) const MAX_DEPTH: usize = 32;
pub(super) const MAX_VALUES: usize = 10_000;
/// The most texts one filter is read as, and the longest of each, in characters.
pub(super) const MAX_TEXTS_PER_FILTER: usize = 50;
pub(super) const MAX_TEXT_LENGTH: usize = 2_000;

/// The most of one reader's readings an answer says (`MAX_READS_PER_READER`).
pub const MAX_READS_PER_READER: usize = 3;

/// The most records of a kind a project keeps that are read (`LIMIT_PER_PROJECT`).
pub(super) const LIMIT_PER_PROJECT: u32 = 10_000;

/// The pinned field of an attribute, as a filter's query names it (`PINNED_ATTRIBUTE_PREFIX`).
pub const PINNED_ATTRIBUTE_PREFIX: &str = "attributes.";

/// The stored operators that keep exactly the records whose value is one of theirs.
pub(super) const EXACT_OPERATOR_TYPES: [&str; 2] = ["EqualTo", "Includes"];

/// The stored operators that keep a record whose value holds the text anywhere, or at one end,
/// rather than is it.
pub(super) const PARTIAL_OPERATOR_TYPES: [&str; 7] = [
    "Search",
    "StartsWith",
    "EndsWith",
    "NotContains",
    "Wildcard",
    "NotWildcard",
    "MultiSearch",
];

/// The part of a record a query reads (`TelemetryFieldPart`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FieldPart {
    /// A log's message.
    Body,
    /// A log's or a span's attributes.
    Attributes,
    /// A span's name.
    SpanName,
    /// A span's status message.
    StatusMessage,
    /// A span's events: an exception's message, type and attributes are copies of one.
    Events,
}

/// How a query reads it (`TelemetryFieldUse`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FieldUse {
    /// Keeps the records whose field is, or is not, a value.
    Filter,
    /// Keeps the records whose text contains a value.
    Search,
    /// Splits the records by the field's values.
    GroupBy,
    /// Adds up, averages or ranks the field's numbers.
    Value,
}

/// One place a saved query reads a field (`TelemetryFieldReference`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldReference {
    /// Whose records.
    pub signal: Signal,
    /// The services the query reads, in lower case; `None` for every service.
    pub service_ids: Option<Vec<String>>,
    /// The part of the record.
    pub part: FieldPart,
    /// An attribute's key, as the query names it.
    pub key: Option<String>,
    /// How it reads it.
    pub field_use: FieldUse,
    /// The texts a filter or a search looks for.
    pub values: Vec<String>,
}

/// A query a saved record keeps records by (`TelemetryReadQuery`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadQuery {
    /// Whose records.
    pub signal: Signal,
    /// The services the query reads, in lower case; `None` for every service.
    pub service_ids: Option<Vec<String>>,
    /// The values a field holds in every record the query keeps, by the field as a drop filter's
    /// query names it (`severityText`, `statusCode`, `attributes.<key>`).
    pub pinned: BTreeMap<String, Vec<String>>,
    /// The fields it reads.
    pub references: Vec<FieldReference>,
}

// ============================================================================
// Reading what is stored
// ============================================================================

/// A value as it is stored: a row kept as text is its JSON read back (`asStored`).
pub(super) fn as_stored(value: &Value) -> Value {
    match value {
        Value::String(text) => serde_json::from_str(text).unwrap_or(Value::Null),
        other => other.clone(),
    }
}

pub(super) fn read_text(value: &Value) -> String {
    value
        .as_str()
        .map(str::trim)
        .unwrap_or_default()
        .to_string()
}

/// An id as JSON writes one: its text, or `ObjectID`'s `{ _type, value }`.
pub(super) fn read_id(value: &Value) -> String {
    match value {
        Value::String(text) => text.trim().to_lowercase(),
        Value::Object(record) => record
            .get("value")
            .and_then(Value::as_str)
            .map(|text| text.trim().to_lowercase())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

pub(super) fn is_uuid(text: &str) -> bool {
    text.len() == 36 && Uuid::try_parse(text).is_ok()
}

/// The services a query is limited to: `None` when it names none (`readServiceScope`).
pub fn read_service_scope(value: &Value) -> Option<Vec<String>> {
    let items: Vec<Value> = match value {
        Value::Array(items) => items.clone(),
        Value::Object(record) => match record.get("value") {
            Some(Value::Array(items)) => items.clone(),
            _ => Vec::new(),
        },
        Value::String(_) => vec![value.clone()],
        _ => Vec::new(),
    };
    let mut ids: Vec<String> = Vec::new();
    for id in items.iter().map(read_id).filter(|id| is_uuid(id)) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    (!ids.is_empty()).then_some(ids)
}

/// A JSON number or `true`/`false`, as JavaScript's `String` writes it.
pub(super) fn primitive_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

/// The texts a stored filter value looks for (`readFilterTexts`): a plain value as text, an
/// operator's value(s) each text inside it. Numbers and `true`/`false` as their text.
pub fn read_filter_texts(value: &Value) -> Vec<String> {
    fn walk(node: &Value, depth: usize, visited: &mut usize, texts: &mut Vec<String>) {
        let seen = *visited;
        *visited += 1;
        if seen >= MAX_VALUES || depth > MAX_DEPTH || texts.len() >= MAX_TEXTS_PER_FILTER {
            return;
        }
        match node {
            Value::Null => {}
            Value::String(text) => {
                if !text.is_empty() {
                    texts.push(text.chars().take(MAX_TEXT_LENGTH).collect());
                }
            }
            Value::Number(_) | Value::Bool(_) => texts.extend(primitive_text(node)),
            Value::Array(items) => {
                for item in items {
                    walk(item, depth + 1, visited, texts);
                }
            }
            // An operator's own name is no value it looks for.
            Value::Object(entries) => {
                for (key, child) in entries {
                    if key != "_type" {
                        walk(child, depth + 1, visited, texts);
                    }
                }
            }
        }
    }
    let mut texts = Vec::new();
    walk(value, 0, &mut 0, &mut texts);
    let mut unique: Vec<String> = Vec::new();
    for text in texts {
        if !unique.contains(&text) {
            unique.push(text);
        }
    }
    unique
}

/// The values a stored filter value keeps a record by, exactly (`readPinnedValues`): a plain value
/// is itself, an `EqualTo` or an `Includes` its value(s). `None` for one it keeps records by
/// otherwise, or that names no value - a text left empty, a dashboard's `{{variable}}`.
pub fn read_pinned_values(value: &Value) -> Option<Vec<String>> {
    fn as_texts(items: &[Value]) -> Option<Vec<String>> {
        let mut texts: Vec<String> = Vec::new();
        for item in items.iter().take(MAX_TEXTS_PER_FILTER) {
            let text = primitive_text(item)?;
            if text.is_empty() || text.contains("{{") {
                return None;
            }
            if !texts.contains(&text) {
                texts.push(text);
            }
        }
        (!texts.is_empty()).then_some(texts)
    }
    match value {
        Value::String(_) | Value::Number(_) | Value::Bool(_) => {
            as_texts(std::slice::from_ref(value))
        }
        Value::Object(record) => {
            let kind = record.get("_type").and_then(Value::as_str)?;
            if !EXACT_OPERATOR_TYPES.contains(&kind) {
                return None;
            }
            match record.get("value") {
                Some(Value::Array(items)) => as_texts(items),
                Some(inner) => as_texts(std::slice::from_ref(inner)),
                None => as_texts(&[Value::Null]),
            }
        }
        _ => None,
    }
}

/// Pins a field to values (`pin`). Pinned twice - two conditions on one field, both kept - it holds
/// what both allow: none in common pins it to nothing, and the query keeps no record.
pub(super) fn pin(
    pinned: &mut BTreeMap<String, Vec<String>>,
    field: &str,
    values: Option<Vec<String>>,
) {
    let Some(values) = values else {
        return;
    };
    if field.is_empty() {
        return;
    }
    match pinned.get_mut(field) {
        Some(existing) => existing.retain(|value| values.contains(value)),
        None => {
            pinned.insert(field.to_string(), values);
        }
    }
}

/// Each attribute a stored filter keeps exactly by, pinned (`pinAttributes`).
pub(super) fn pin_attributes(pinned: &mut BTreeMap<String, Vec<String>>, attributes: &Value) {
    let Some(record) = attributes.as_object() else {
        return;
    };
    for (key, value) in record {
        let key = key.trim();
        if !key.is_empty() {
            pin(
                pinned,
                &format!("{PINNED_ATTRIBUTE_PREFIX}{key}"),
                read_pinned_values(value),
            );
        }
    }
}

/// A list of texts a query keeps records by, as stored (`readTextList`).
pub(super) fn read_text_list(value: &Value) -> Option<Vec<String>> {
    match value {
        Value::Array(items) if !items.is_empty() => {
            read_pinned_values(&json!({ "_type": "Includes", "value": items }))
        }
        _ => None,
    }
}

/// Whether a stored filter value looks for part of a value - contains, starts or ends with, a
/// glob (`isPartialFilterValue`).
pub fn is_partial_filter_value(value: &Value) -> bool {
    match value {
        Value::String(text) => text.contains('*'),
        Value::Array(items) => items
            .iter()
            .take(MAX_TEXTS_PER_FILTER)
            .any(is_partial_filter_value),
        Value::Object(record) => record
            .get("_type")
            .and_then(Value::as_str)
            .is_some_and(|kind| PARTIAL_OPERATOR_TYPES.contains(&kind)),
        _ => false,
    }
}

pub(super) fn reference(
    signal: Signal,
    service_ids: &Option<Vec<String>>,
    part: FieldPart,
    key: Option<String>,
    field_use: FieldUse,
    values: Vec<String>,
) -> FieldReference {
    FieldReference {
        signal,
        service_ids: service_ids.clone(),
        part,
        key,
        field_use,
        values,
    }
}

/// An attribute filter's references: a filter of each key, with the texts it looks for.
pub(super) fn attribute_filter_references(
    signal: Signal,
    service_ids: &Option<Vec<String>>,
    part: FieldPart,
    attributes: &Value,
) -> Vec<FieldReference> {
    let Some(record) = attributes.as_object() else {
        return Vec::new();
    };
    record
        .iter()
        .filter(|(key, _)| !key.trim().is_empty())
        .map(|(key, value)| {
            // A filter for part of a value searches it.
            let field_use = if is_partial_filter_value(value) {
                FieldUse::Search
            } else {
                FieldUse::Filter
            };
            reference(
                signal,
                service_ids,
                part,
                Some(key.trim().to_string()),
                field_use,
                read_filter_texts(value),
            )
        })
        .collect()
}

pub(super) fn key_references(
    signal: Signal,
    service_ids: &Option<Vec<String>>,
    keys: &Value,
    field_use: FieldUse,
) -> Vec<FieldReference> {
    let keys: Vec<Value> = match keys {
        Value::Array(items) => items.clone(),
        other => vec![other.clone()],
    };
    keys.iter()
        .map(read_text)
        .filter(|key| !key.is_empty())
        .map(|key| {
            reference(
                signal,
                service_ids,
                FieldPart::Attributes,
                Some(key),
                field_use,
                Vec::new(),
            )
        })
        .collect()
}

pub(super) fn search_reference(
    signal: Signal,
    service_ids: &Option<Vec<String>>,
    part: FieldPart,
    text: &Value,
) -> Vec<FieldReference> {
    let texts: Vec<String> = read_filter_texts(text)
        .into_iter()
        .filter(|text| !text.trim().is_empty())
        .collect();
    if texts.is_empty() {
        return Vec::new();
    }
    vec![reference(
        signal,
        service_ids,
        part,
        None,
        FieldUse::Search,
        texts,
    )]
}

// ============================================================================
// Monitors
// ============================================================================

pub(super) fn step_value<'a>(step: &'a Map<String, Value>, key: &str) -> &'a Value {
    step.get(key).unwrap_or(&Value::Null)
}

/// A Logs step: its attribute filters, its body search, its groups and what resolves them. The
/// log that resolves a group is a query of its own: read only on a grouped monitor, and kept by
/// its own attributes.
pub(super) fn log_monitor_queries(step: &Map<String, Value>) -> Vec<ReadQuery> {
    let signal = Signal::Log;
    let service_ids = read_service_scope(step_value(step, "telemetryServiceIds"));
    let group_by = key_references(
        signal,
        &service_ids,
        step_value(step, "groupByAttributes"),
        FieldUse::GroupBy,
    );
    let mut pinned = BTreeMap::new();
    pin_attributes(&mut pinned, step_value(step, "attributes"));
    pin(
        &mut pinned,
        "severityText",
        read_text_list(step_value(step, "severityTexts")),
    );
    let mut references = attribute_filter_references(
        signal,
        &service_ids,
        FieldPart::Attributes,
        step_value(step, "attributes"),
    );
    references.extend(search_reference(
        signal,
        &service_ids,
        FieldPart::Body,
        step_value(step, "body"),
    ));
    let is_grouped = !group_by.is_empty();
    references.extend(group_by);
    let mut queries = vec![ReadQuery {
        signal,
        service_ids: service_ids.clone(),
        pinned,
        references,
    }];
    // The log that resolves a group: read only on a grouped monitor.
    if is_grouped {
        let resolved_by = attribute_filter_references(
            signal,
            &service_ids,
            FieldPart::Attributes,
            step_value(step, "resolvedByAttributes"),
        );
        if !resolved_by.is_empty() {
            let mut resolved_pinned = BTreeMap::new();
            pin_attributes(
                &mut resolved_pinned,
                step_value(step, "resolvedByAttributes"),
            );
            queries.push(ReadQuery {
                signal,
                service_ids,
                pinned: resolved_pinned,
                references: resolved_by,
            });
        }
    }
    queries
}

/// A Traces step: its attribute filters, its span name search and its groups.
pub(super) fn trace_monitor_queries(step: &Map<String, Value>) -> Vec<ReadQuery> {
    let signal = Signal::Trace;
    let service_ids = read_service_scope(step_value(step, "telemetryServiceIds"));
    let mut pinned = BTreeMap::new();
    pin_attributes(&mut pinned, step_value(step, "attributes"));
    pin(
        &mut pinned,
        "statusCode",
        read_text_list(step_value(step, "spanStatuses")),
    );
    let mut references = attribute_filter_references(
        signal,
        &service_ids,
        FieldPart::Attributes,
        step_value(step, "attributes"),
    );
    references.extend(search_reference(
        signal,
        &service_ids,
        FieldPart::SpanName,
        step_value(step, "spanName"),
    ));
    references.extend(key_references(
        signal,
        &service_ids,
        step_value(step, "groupByAttributes"),
        FieldUse::GroupBy,
    ));
    vec![ReadQuery {
        signal,
        service_ids,
        pinned,
        references,
    }]
}

/// An Exceptions step: its message search. An exception is a copy of a span's exception event, or
/// found in a log line, so the search reads both, and the step reads the spans and the logs its
/// exceptions come from: a filter that drops one drops its exception too.
pub(super) fn exception_monitor_queries(step: &Map<String, Value>) -> Vec<ReadQuery> {
    let service_ids = read_service_scope(step_value(step, "telemetryServiceIds"));
    let message = step_value(step, "message");
    vec![
        ReadQuery {
            signal: Signal::Trace,
            service_ids: service_ids.clone(),
            pinned: BTreeMap::new(),
            references: search_reference(Signal::Trace, &service_ids, FieldPart::Events, message),
        },
        ReadQuery {
            signal: Signal::Log,
            service_ids: service_ids.clone(),
            pinned: BTreeMap::new(),
            references: search_reference(Signal::Log, &service_ids, FieldPart::Body, message),
        },
    ]
}

/// What reads the queries of one kind of monitor step.
pub(super) type StepWalker = fn(&Map<String, Value>) -> Vec<ReadQuery>;

/// Every query a monitor's steps keep records by (`findMonitorTelemetryQueries`): each Logs, Traces
/// and Exceptions step, wherever the steps keep it - the whole value is walked, so a step kept in an
/// older shape is read too.
pub fn find_monitor_telemetry_queries(monitor_steps: &Value) -> Vec<ReadQuery> {
    fn walk(node: &Value, depth: usize, visited: &mut usize, queries: &mut Vec<ReadQuery>) {
        let seen = *visited;
        *visited += 1;
        let is_falsy = match node {
            Value::Null => true,
            Value::Bool(flag) => !flag,
            Value::String(text) => text.is_empty(),
            Value::Number(number) => number.as_f64() == Some(0.0),
            _ => false,
        };
        if seen >= MAX_VALUES || depth > MAX_DEPTH || is_falsy {
            return;
        }
        match node {
            Value::Array(items) => {
                for item in items {
                    walk(item, depth + 1, visited, queries);
                }
            }
            Value::Object(entries) => {
                for (key, child) in entries {
                    let read_step: Option<StepWalker> = match key.as_str() {
                        "logMonitor" => Some(log_monitor_queries),
                        "traceMonitor" => Some(trace_monitor_queries),
                        "exceptionMonitor" => Some(exception_monitor_queries),
                        _ => None,
                    };
                    if let (Some(read_step), Some(step)) = (read_step, child.as_object()) {
                        queries.extend(read_step(step));
                        continue;
                    }
                    walk(child, depth + 1, visited, queries);
                }
            }
            _ => {}
        }
    }
    let mut queries = Vec::new();
    walk(&as_stored(monitor_steps), 0, &mut 0, &mut queries);
    queries
}

// ============================================================================
// Whether a drop filter reaches a query (`DropFilterQueryReads`)
// ============================================================================

/// A condition's truth under a query: true, false, or not known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Truth {
    True,
    False,
    Unknown,
}

/// A drop or sample filter, as a reader's query is asked about it (`DropFilterReading`).
#[derive(Debug, Clone, Copy)]
pub struct DropFilterReading<'a> {
    /// Whose records it takes.
    pub signal: Signal,
    /// Its query, compiled as ingest compiles it.
    pub filter: &'a CompiledFilter,
    /// The fields a record of the signal holds itself: any other a filter names is an attribute.
    pub row_fields: &'a BTreeSet<&'static str>,
}

/// The values the reader's query pins the field a filter names to: the services for
/// `primaryEntityId`, an attribute's for `attributes.<key>` and for a bare key the row has no
/// field of. `None` when it pins none.
pub(super) fn pinned_values_of<'q>(
    field: &str,
    query: &'q ReadQuery,
    row_fields: &BTreeSet<&'static str>,
) -> Option<&'q [String]> {
    if let Some(key) = field.strip_prefix("attributes.") {
        return query
            .pinned
            .get(&format!("{PINNED_ATTRIBUTE_PREFIX}{key}"))
            .map(Vec::as_slice);
    }
    if !row_fields.contains(field) {
        // The engine reads a field the row does not hold as the attribute.
        return query
            .pinned
            .get(&format!("{PINNED_ATTRIBUTE_PREFIX}{field}"))
            .map(Vec::as_slice);
    }
    if field == "primaryEntityId" {
        return query.service_ids.as_deref();
    }
    query.pinned.get(field).map(Vec::as_slice)
}

/// One condition on one value, as the engine compares them.
pub(super) fn compare_value(op: &FilterOp, value: &str) -> bool {
    match op {
        FilterOp::Eq(expected) => value == expected.as_str(),
        FilterOp::Ne(expected) => value != expected.as_str(),
        FilterOp::In(values) => values.contains(value),
        FilterOp::LikeSubstring(lowered) => value.to_lowercase().contains(lowered.as_str()),
        FilterOp::LikeRegex(pattern, _) => pattern.is_match(value),
    }
}

pub(super) fn compare_under_query(
    comparison: &FilterComparison,
    query: &ReadQuery,
    row_fields: &BTreeSet<&'static str>,
) -> Truth {
    let Some(values) =
        pinned_values_of(&comparison.field, query, row_fields).filter(|values| !values.is_empty())
    else {
        return Truth::Unknown;
    };
    let any_true = values
        .iter()
        .any(|value| compare_value(&comparison.op, value));
    let any_false = values
        .iter()
        .any(|value| !compare_value(&comparison.op, value));
    match (any_true, any_false) {
        (true, true) => Truth::Unknown,
        (true, false) => Truth::True,
        _ => Truth::False,
    }
}

pub(super) fn evaluate_under_query(
    filter: &CompiledFilter,
    query: &ReadQuery,
    row_fields: &BTreeSet<&'static str>,
) -> Truth {
    match filter {
        CompiledFilter::AlwaysTrue => Truth::True,
        CompiledFilter::AlwaysFalse => Truth::False,
        CompiledFilter::Comparison(comparison) => {
            compare_under_query(comparison, query, row_fields)
        }
        CompiledFilter::And(left, right) => {
            let (left, right) = (
                evaluate_under_query(left, query, row_fields),
                evaluate_under_query(right, query, row_fields),
            );
            if left == Truth::False || right == Truth::False {
                Truth::False
            } else if left == Truth::True && right == Truth::True {
                Truth::True
            } else {
                Truth::Unknown
            }
        }
        CompiledFilter::Or(left, right) => {
            let (left, right) = (
                evaluate_under_query(left, query, row_fields),
                evaluate_under_query(right, query, row_fields),
            );
            if left == Truth::True || right == Truth::True {
                Truth::True
            } else if left == Truth::False && right == Truth::False {
                Truth::False
            } else {
                Truth::Unknown
            }
        }
        CompiledFilter::Not(inner) => match evaluate_under_query(inner, query, row_fields) {
            Truth::True => Truth::False,
            Truth::False => Truth::True,
            Truth::Unknown => Truth::Unknown,
        },
    }
}

/// Whether a reader's query keeps no record at all: two conditions on one field with no value in
/// common.
pub(super) fn keeps_no_record(query: &ReadQuery) -> bool {
    query.service_ids.as_ref().is_some_and(Vec::is_empty)
        || query.pinned.values().any(Vec::is_empty)
}

/// Whether the filter can take a record the reader's query keeps (`doesDropFilterReachQuery`):
/// only a filter that is false under the query leaves it alone.
pub fn does_drop_filter_reach_query(filter: &DropFilterReading<'_>, query: &ReadQuery) -> bool {
    if query.signal != filter.signal || keeps_no_record(query) {
        return false;
    }
    evaluate_under_query(filter.filter, query, filter.row_fields) != Truth::False
}

#[cfg(test)]
mod extra_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn monitor_telemetry_queries_cover_logs_traces_and_exceptions_and_drop_filter_reach() {
        let steps = json!({
            "monitorStepsInstanceArray": [
                {
                    "data": {
                        "logMonitor": {
                            "telemetryServiceIds": ["svc-1"],
                            "attributes": { "env": "prod", "path": "*api*" },
                            "severityTexts": ["ERROR"],
                            "body": "timeout",
                            "groupByAttributes": ["host"]
                        }
                    }
                },
                {
                    "data": {
                        "traceMonitor": {
                            "telemetryServiceIds": ["svc-2"],
                            "attributes": { "http.method": "POST" },
                            "spanStatuses": ["ERROR"],
                            "spanName": "checkout",
                            "groupByAttributes": ["region"]
                        }
                    }
                },
                {
                    "data": {
                        "exceptionMonitor": {
                            "telemetryServiceIds": ["svc-3"],
                            "message": "NullPointerException"
                        }
                    }
                }
            ]
        });

        let queries = find_monitor_telemetry_queries(&steps);
        assert!(queries.iter().any(|q| q.signal == Signal::Log));
        assert!(queries.iter().any(|q| q.signal == Signal::Trace));
        let trace_q = queries
            .iter()
            .find(|q| q.signal == Signal::Trace && q.pinned.contains_key("statusCode"));
        assert!(trace_q.is_some());
        if let Some(tq) = trace_q {
            assert_eq!(
                tq.pinned.get("statusCode"),
                Some(&vec!["ERROR".to_string()])
            );
            assert!(tq.references.iter().any(|r| r.part == FieldPart::SpanName));
            assert!(tq
                .references
                .iter()
                .any(|r| r.field_use == FieldUse::GroupBy));
        }

        // Test does_drop_filter_reach_query across AlwaysTrue, AlwaysFalse, And, Or, Not, and keeps_no_record
        let mut row_fields = BTreeSet::new();
        row_fields.insert("severityText");
        let mut q = ReadQuery {
            signal: Signal::Log,
            service_ids: Some(vec!["svc-1".into()]),
            pinned: BTreeMap::from([("severityText".into(), vec!["ERROR".into()])]),
            references: Vec::new(),
        };
        let t_filter = DropFilterReading {
            signal: Signal::Log,
            filter: &CompiledFilter::AlwaysTrue,
            row_fields: &row_fields,
        };
        assert!(does_drop_filter_reach_query(&t_filter, &q));

        let f_filter = DropFilterReading {
            signal: Signal::Log,
            filter: &CompiledFilter::AlwaysFalse,
            row_fields: &row_fields,
        };
        assert!(!does_drop_filter_reach_query(&f_filter, &q));

        let and_f = CompiledFilter::And(
            Box::new(CompiledFilter::AlwaysTrue),
            Box::new(CompiledFilter::AlwaysFalse),
        );
        assert!(!does_drop_filter_reach_query(
            &DropFilterReading {
                signal: Signal::Log,
                filter: &and_f,
                row_fields: &row_fields,
            },
            &q,
        ));

        let or_f = CompiledFilter::Or(
            Box::new(CompiledFilter::AlwaysFalse),
            Box::new(CompiledFilter::Not(Box::new(CompiledFilter::AlwaysFalse))),
        );
        assert!(does_drop_filter_reach_query(
            &DropFilterReading {
                signal: Signal::Log,
                filter: &or_f,
                row_fields: &row_fields,
            },
            &q,
        ));

        let eq_info = CompiledFilter::Comparison(FilterComparison {
            field: "severityText".into(),
            op: FilterOp::Eq("INFO".into()),
        });
        assert!(!does_drop_filter_reach_query(
            &DropFilterReading {
                signal: Signal::Log,
                filter: &eq_info,
                row_fields: &row_fields,
            },
            &q,
        ));

        // Signal mismatch & contradictory pins return false
        q.pinned.insert("severityText".into(), Vec::new());
        assert!(!does_drop_filter_reach_query(&t_filter, &q));
    }
}
