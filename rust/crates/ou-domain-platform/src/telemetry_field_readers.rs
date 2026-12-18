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

use crate::drop_filter_impact::Signal;
use crate::slo_request_filter::{
    parse_search_query, parse_slo_request_filter, predicate_to_wire_value, SearchToken,
    SearchTokenType, SearchValueOperator, SearchValuePredicate, SLO_REQUEST_FILTER_EXPLORER_FIELDS,
    SLO_REQUEST_FILTER_NAME_FIELD,
};
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService};
use ou_model_hooks::dashboard::{
    dashboard_component_entries, dashboard_component_ids, unwrap_dashboard_view_config,
    with_dashboard_arguments_read,
};
use ou_telemetry::pipelines::{normalize_log_severity, CompiledFilter, FilterComparison, FilterOp};
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use uuid::Uuid;

/// How deep, and how many values, a stored query is walked.
const MAX_DEPTH: usize = 32;
const MAX_VALUES: usize = 10_000;
/// The most texts one filter is read as, and the longest of each, in characters.
const MAX_TEXTS_PER_FILTER: usize = 50;
const MAX_TEXT_LENGTH: usize = 2_000;

/// The most of one reader's readings an answer says (`MAX_READS_PER_READER`).
pub const MAX_READS_PER_READER: usize = 3;

/// The most records of a kind a project keeps that are read (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: u32 = 10_000;

/// The pinned field of an attribute, as a filter's query names it (`PINNED_ATTRIBUTE_PREFIX`).
pub const PINNED_ATTRIBUTE_PREFIX: &str = "attributes.";

/// The stored operators that keep exactly the records whose value is one of theirs.
const EXACT_OPERATOR_TYPES: [&str; 2] = ["EqualTo", "Includes"];

/// The stored operators that keep a record whose value holds the text anywhere, or at one end,
/// rather than is it.
const PARTIAL_OPERATOR_TYPES: [&str; 7] = [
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
fn as_stored(value: &Value) -> Value {
    match value {
        Value::String(text) => serde_json::from_str(text).unwrap_or(Value::Null),
        other => other.clone(),
    }
}

fn read_text(value: &Value) -> String {
    value
        .as_str()
        .map(str::trim)
        .unwrap_or_default()
        .to_string()
}

/// An id as JSON writes one: its text, or `ObjectID`'s `{ _type, value }`.
fn read_id(value: &Value) -> String {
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

fn is_uuid(text: &str) -> bool {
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
fn primitive_text(value: &Value) -> Option<String> {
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
fn pin(pinned: &mut BTreeMap<String, Vec<String>>, field: &str, values: Option<Vec<String>>) {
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
fn pin_attributes(pinned: &mut BTreeMap<String, Vec<String>>, attributes: &Value) {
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
fn read_text_list(value: &Value) -> Option<Vec<String>> {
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

fn reference(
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
fn attribute_filter_references(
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

fn key_references(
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

fn search_reference(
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

fn step_value<'a>(step: &'a Map<String, Value>, key: &str) -> &'a Value {
    step.get(key).unwrap_or(&Value::Null)
}

/// A Logs step: its attribute filters, its body search, its groups and what resolves them. The
/// log that resolves a group is a query of its own: read only on a grouped monitor, and kept by
/// its own attributes.
fn log_monitor_queries(step: &Map<String, Value>) -> Vec<ReadQuery> {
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
fn trace_monitor_queries(step: &Map<String, Value>) -> Vec<ReadQuery> {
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
fn exception_monitor_queries(step: &Map<String, Value>) -> Vec<ReadQuery> {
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
type StepWalker = fn(&Map<String, Value>) -> Vec<ReadQuery>;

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
enum Truth {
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
fn pinned_values_of<'q>(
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
fn compare_value(op: &FilterOp, value: &str) -> bool {
    match op {
        FilterOp::Eq(expected) => value == expected.as_str(),
        FilterOp::Ne(expected) => value != expected.as_str(),
        FilterOp::In(values) => values.contains(value),
        FilterOp::LikeSubstring(lowered) => value.to_lowercase().contains(lowered.as_str()),
        FilterOp::LikeRegex(pattern, _) => pattern.is_match(value),
    }
}

fn compare_under_query(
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

fn evaluate_under_query(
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
fn keeps_no_record(query: &ReadQuery) -> bool {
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

// ============================================================================
// The readers of a kind (`findTelemetryQueryReaders`)
// ============================================================================

/// One way a record reads a field, as an answer says it (`TelemetryFieldRead`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldRead {
    /// The part of the record.
    pub part: FieldPart,
    /// An attribute's key, as the record names it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// How it reads it.
    #[serde(rename = "use")]
    pub field_use: FieldUse,
}

/// A record that reads what the change takes (`TelemetryFieldReader`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reader {
    /// Its id.
    pub id: String,
    /// As its person named it; `""` when it has none.
    pub name: String,
    /// Which list a saved view or a recording rule is in (`TelemetryFieldReaderList`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub list: Option<&'static str>,
    /// A dashboard's: the widgets on it that read the field, in their order on it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub widgets: Option<Vec<ReaderWidget>>,
    /// What of the field it reads: the first few, each once.
    pub reads: Vec<FieldRead>,
}

/// A dashboard's widget, as its dashboard names it (`TelemetryFieldReaderWidget`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReaderWidget {
    /// The id the board draws it under: a link opens the dashboard at it.
    pub id: String,
    /// Its title; `""` when it has none.
    pub title: String,
    /// Its component type.
    #[serde(rename = "type")]
    pub widget_type: String,
}

/// A part of a record that reads fields (`ReadingPart`): the fields it reads, the queries it keeps
/// records by, and the widget it is, for a dashboard's.
#[derive(Debug, Clone, Default)]
struct ReadingPart {
    references: Vec<FieldReference>,
    queries: Vec<ReadQuery>,
    widget: Option<ReaderWidget>,
}

/// The readers of one kind of record (`TelemetryFieldReadersOfKind`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadersOfKind {
    /// Those the person asking may read, by name.
    pub readers: Vec<Reader>,
    /// How many more read it that they may not read: counted, never named.
    pub hidden_count: u64,
    /// False when the records could not be read just now: nothing is known of them.
    pub is_checked: bool,
}

impl ReadersOfKind {
    /// What could not be read: nothing is known.
    pub const fn unchecked() -> Self {
        Self {
            readers: Vec::new(),
            hidden_count: 0,
            is_checked: false,
        }
    }
}

/// What a caller asks of the records (`ReaderQuestion`): of each field they read (a scrub rule),
/// or of each query they keep records by (a drop filter, which takes whole records rather than a
/// field of them).
#[derive(Clone, Copy)]
pub enum ReaderQuestion<'a> {
    /// Whether the change takes away what a field reference reads.
    Field(&'a (dyn Fn(&FieldReference) -> bool + Sync)),
    /// Whether the change takes records a query keeps.
    Query(&'a (dyn Fn(&ReadQuery) -> bool + Sync)),
}

impl std::fmt::Debug for ReaderQuestion<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Field(_) => "ReaderQuestion::Field",
            Self::Query(_) => "ReaderQuestion::Query",
        })
    }
}

/// What of a record reads what is asked about (`readingOfPart`): the fields it reads that the
/// change takes, or every field of the queries whose records it takes. `None` when nothing of it
/// does; none when a query the change reaches reads no field (a monitor counting every log of a
/// service).
fn reading_of<'r>(
    references: &'r [FieldReference],
    queries: &'r [ReadQuery],
    question: ReaderQuestion<'_>,
) -> Option<Vec<&'r FieldReference>> {
    let reading: Vec<&FieldReference> = match question {
        ReaderQuestion::Field(reads) => {
            let reading: Vec<&FieldReference> = references
                .iter()
                .filter(|reference| reads(reference))
                .collect();
            if reading.is_empty() {
                return None;
            }
            reading
        }
        ReaderQuestion::Query(reaches) => {
            let reached: Vec<&ReadQuery> = queries.iter().filter(|query| reaches(query)).collect();
            if reached.is_empty() {
                return None;
            }
            reached
                .into_iter()
                .flat_map(|query| &query.references)
                .collect()
        }
    };
    Some(reading)
}

/// A record read whole as a reader of what is asked about (`asReader` of `wholeRecord`): what of
/// it reads what the change takes, the first few, each once - or `None` when nothing of it does.
/// `references` are every field the record reads, `queries` the queries it keeps records by.
fn as_reader(
    id: String,
    name: String,
    references: &[FieldReference],
    queries: &[ReadQuery],
    question: ReaderQuestion<'_>,
) -> Option<Reader> {
    let whole = ReadingPart {
        references: references.to_vec(),
        queries: queries.to_vec(),
        widget: None,
    };
    as_reader_of_parts(id, name, std::slice::from_ref(&whole), question)
}

/// A record as a reader of what is asked about (`asReader`): its parts that read it, with the
/// widgets among them and what each reads, the first few fields each once - or `None` when none
/// does.
fn as_reader_of_parts(
    id: String,
    name: String,
    parts: &[ReadingPart],
    question: ReaderQuestion<'_>,
) -> Option<Reader> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut reads: Vec<FieldRead> = Vec::new();
    let mut widgets: Vec<ReaderWidget> = Vec::new();
    let mut is_reading = false;
    let reading = parts.iter().filter_map(|part| {
        let reading = reading_of(&part.references, &part.queries, question)?;
        Some((part, reading))
    });
    for (part, reading) in reading {
        is_reading = true;
        widgets.extend(part.widget.iter().cloned());
        for reference in reading {
            let read = FieldRead {
                part: reference.part,
                key: reference.key.clone(),
                field_use: reference.field_use,
            };
            let key = format!(
                "{:?}|{}|{:?}",
                read.part,
                read.key.as_deref().unwrap_or_default().to_lowercase(),
                read.field_use
            );
            if seen.insert(key) {
                reads.push(read);
            }
        }
    }
    if !is_reading {
        return None;
    }
    reads.truncate(MAX_READS_PER_READER);
    Some(Reader {
        id,
        name,
        list: None,
        widgets: (!widgets.is_empty()).then_some(widgets),
        reads,
    })
}

/// A refusal of the person's own permissions: what they may not read, not what failed.
const fn is_permission_refusal(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_) | DbError::NotAuthenticated(_) | DbError::PaymentRequired(_)
    )
}

fn id_of(row: &PgRow) -> Option<String> {
    row.get("_id")
        .and_then(Value::as_str)
        .map(|id| id.trim().to_lowercase())
        .filter(|id| !id.is_empty())
}

fn selecting(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect()
}

/// The records of one table that a change reaches, named where the person asking may read them
/// and counted where they may not (`findReaders`, `findVisibleIds`). A table whose records the
/// person may not read at all names none of them; one that could not be asked is unchecked.
async fn named_or_counted(
    service: &PgService,
    props: &InteractionProps,
    project_id: &str,
    table_name: &str,
    found: Vec<Reader>,
) -> ReadersOfKind {
    let Some(table) = find_table(table_name) else {
        return ReadersOfKind::unchecked();
    };
    let mut visible: HashSet<String> = HashSet::new();
    if !found.is_empty() {
        let ids: Vec<&str> = found.iter().map(|reader| reader.id.as_str()).collect();
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(project_id));
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": ids }),
        );
        let limit = u32::try_from(ids.len()).unwrap_or(LIMIT_PER_PROJECT);
        match service
            .find_by(
                table,
                query,
                Some(&selecting(&["_id"])),
                None,
                0,
                limit,
                props,
                false,
            )
            .await
        {
            Ok(rows) => visible = rows.rows.iter().filter_map(id_of).collect(),
            Err(error) if is_permission_refusal(&error) => {}
            Err(error) => {
                tracing::warn!(%project_id, table = table_name, %error, "telemetry field readers: which records the person asking may read could not be told");
                return ReadersOfKind::unchecked();
            }
        }
    }
    let mut readers: Vec<Reader> = Vec::new();
    let mut hidden_count = 0u64;
    for reader in found {
        if visible.contains(&reader.id) {
            readers.push(reader);
        } else {
            hidden_count += 1;
        }
    }
    sort_by_name(&mut readers);
    ReadersOfKind {
        readers,
        hidden_count,
        is_checked: true,
    }
}

/// By name, as `localeCompare` orders them: without regard to case first.
fn sort_by_name(readers: &mut [Reader]) {
    readers.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// A kind read from several tables (`findReaders`): what the tables it could read found, by name,
/// and unchecked when one of them could not be read.
fn merged(groups: Vec<ReadersOfKind>) -> ReadersOfKind {
    let mut kind = ReadersOfKind {
        readers: Vec::new(),
        hidden_count: 0,
        is_checked: true,
    };
    for group in groups {
        kind.readers.extend(group.readers);
        kind.hidden_count += group.hidden_count;
        kind.is_checked &= group.is_checked;
    }
    sort_by_name(&mut kind.readers);
    kind
}

/// The project's records of one table, read as the server (`readRecords`): `None` when they could
/// not be read.
async fn read_project_rows(
    service: &PgService,
    project_id: &str,
    table_name: &str,
    columns: &[&str],
) -> Option<Vec<PgRow>> {
    let table = find_table(table_name)?;
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id));
    match service
        .find_by(
            table,
            query,
            Some(&selecting(columns)),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await
    {
        Ok(found) => Some(found.rows),
        Err(error) => {
            tracing::warn!(%project_id, table = table_name, %error, "telemetry field readers: the project's records could not be read");
            None
        }
    }
}

/// What one table's record reads: every field, and the queries it keeps records by.
type Walked = (Vec<FieldReference>, Vec<ReadQuery>);

/// One table of a kind of reader, and how its records are walked.
struct KindTable {
    /// The table.
    name: &'static str,
    /// The columns its walk reads.
    columns: &'static [&'static str],
    /// The list its records are in (`TelemetryFieldReaderList`).
    list: &'static str,
    /// What a record reads.
    walk: fn(&PgRow) -> Walked,
}

/// The records of one table that a change reaches, each walked into the fields it reads and the
/// queries it keeps records by: named where the person asking may read them, counted where they
/// may not.
async fn table_readers(
    service: &PgService,
    props: &InteractionProps,
    project_id: &str,
    table: &KindTable,
    question: ReaderQuestion<'_>,
) -> ReadersOfKind {
    let Some(rows) = read_project_rows(service, project_id, table.name, table.columns).await else {
        return ReadersOfKind::unchecked();
    };
    let list = table.list;
    let walk = table.walk;
    let found: Vec<Reader> = rows
        .iter()
        .filter_map(|row| {
            let id = id_of(row)?;
            let name = row
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let (references, queries) = walk(row);
            as_reader(id, name, &references, &queries, question).map(|reader| Reader {
                list: Some(list),
                ..reader
            })
        })
        .collect();
    named_or_counted(service, props, project_id, table.name, found).await
}

/// The project's monitors whose queries a change reaches, named where the person asking may read
/// them and counted where they may not (`findReaders` of the Monitor kind). Read as the server:
/// a monitor turned off still reads what it reads, and breaks when it is turned on.
pub async fn monitor_readers(
    service: &PgService,
    props: &InteractionProps,
    project_id: &str,
    question: ReaderQuestion<'_>,
) -> ReadersOfKind {
    let Some(table) = find_table("Monitor") else {
        return ReadersOfKind::unchecked();
    };
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id));
    let monitors = match service
        .find_by(
            table,
            query,
            Some(&selecting(&["_id", "name", "monitorSteps"])),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await
    {
        Ok(found) => found.rows,
        Err(error) => {
            tracing::warn!(%project_id, %error, "telemetry field readers: the project's monitors could not be read");
            return ReadersOfKind::unchecked();
        }
    };
    let found: Vec<Reader> = monitors
        .iter()
        .filter_map(|monitor| {
            let id = id_of(monitor)?;
            let name = monitor
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let queries =
                find_monitor_telemetry_queries(monitor.get("monitorSteps").unwrap_or(&Value::Null));
            // Every field its steps read: the references of each of its queries, in order
            // (`findMonitorFieldReferences`).
            let references: Vec<FieldReference> = queries
                .iter()
                .flat_map(|query| query.references.iter().cloned())
                .collect();
            as_reader(id, name, &references, &queries, question)
        })
        .collect();
    named_or_counted(service, props, project_id, "Monitor", found).await
}

// ============================================================================
// Request SLOs
// ============================================================================

/// The kinds of SLO that read spans (`SliType.RequestSuccess`, `SliType.RequestLatency`).
const REQUEST_SLI_TYPES: [&str; 2] = ["Request Success", "Request Latency"];

/// The search operators that look for part of a value, not the value.
const PARTIAL_SEARCH_OPERATORS: [SearchValueOperator; 6] = [
    SearchValueOperator::Contains,
    SearchValueOperator::NotContains,
    SearchValueOperator::StartsWith,
    SearchValueOperator::EndsWith,
    SearchValueOperator::Wildcard,
    SearchValueOperator::NotWildcard,
];

/// The texts a parsed search term looks for (`predicateTexts`).
fn predicate_texts(predicate: &SearchValuePredicate) -> Vec<String> {
    let mut values = vec![Value::String(predicate.value.clone())];
    values.extend(predicate.values.iter().cloned().map(Value::String));
    read_filter_texts(&Value::Array(values))
}

/// How a parsed search term reads its field: a search for part of a value, or a filter
/// (`useOfPredicate`).
fn use_of_predicate(predicate: &SearchValuePredicate) -> FieldUse {
    if PARTIAL_SEARCH_OPERATORS.contains(&predicate.operator) {
        FieldUse::Search
    } else {
        FieldUse::Filter
    }
}

/// What a search term keeps records by exactly: `Equals` and `In`, else nothing
/// (`pinnedOfPredicate`).
fn pinned_of_predicate(predicate: &SearchValuePredicate) -> Option<Vec<String>> {
    match predicate.operator {
        SearchValueOperator::Equals => read_pinned_values(&Value::String(predicate.value.clone())),
        SearchValueOperator::In => read_text_list(&json!(predicate.values)),
        _ => None,
    }
}

/// A request SLO, as its walk reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestSlo {
    /// Its SLI type, as stored.
    pub sli_type: String,
    /// Its request filter, as stored.
    pub request_filter: Option<String>,
    /// The services it measures.
    pub service_ids: Vec<String>,
}

/// What a request SLO reads of its services' entry spans (`findSloFieldReferences`): each term of
/// its filter, `@k:v` an attribute filter and `name:` the span's name. An SLO of another kind reads
/// no span, and one of no service counts nothing.
pub fn slo_field_references(slo: &RequestSlo) -> Vec<FieldReference> {
    let ids: Vec<Value> = slo.service_ids.iter().cloned().map(Value::String).collect();
    let service_ids = read_service_scope(&Value::Array(ids));
    if !REQUEST_SLI_TYPES.contains(&slo.sli_type.as_str()) || service_ids.is_none() {
        return Vec::new();
    }
    parse_slo_request_filter(slo.request_filter.as_deref())
        .unwrap_or_default()
        .iter()
        .map(|term| {
            reference(
                Signal::Trace,
                &service_ids,
                if term.is_attribute {
                    FieldPart::Attributes
                } else {
                    FieldPart::SpanName
                },
                term.is_attribute.then(|| term.key.clone()),
                use_of_predicate(&term.predicate),
                predicate_texts(&term.predicate),
            )
        })
        .collect()
}

/// A request SLO's query (`findSloTelemetryQueries`): the entry spans of its services, by its
/// filter's terms. None for an SLO that reads no span.
pub fn slo_telemetry_queries(slo: &RequestSlo) -> Vec<ReadQuery> {
    let ids: Vec<Value> = slo.service_ids.iter().cloned().map(Value::String).collect();
    let service_ids = read_service_scope(&Value::Array(ids));
    if !REQUEST_SLI_TYPES.contains(&slo.sli_type.as_str()) || service_ids.is_none() {
        return Vec::new();
    }
    let mut pinned = BTreeMap::new();
    pinned.insert("isEntrySpan".to_string(), vec!["true".to_string()]);
    for term in parse_slo_request_filter(slo.request_filter.as_deref()).unwrap_or_default() {
        let field = if term.is_attribute {
            format!("{PINNED_ATTRIBUTE_PREFIX}{}", term.key)
        } else {
            "name".to_string()
        };
        pin(&mut pinned, &field, pinned_of_predicate(&term.predicate));
    }
    vec![ReadQuery {
        signal: Signal::Trace,
        service_ids,
        pinned,
        references: slo_field_references(slo),
    }]
}

/// An SLO as read: its id, name, SLI type, request filter and services.
type SloRow = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Vec<String>,
);

/// The project's request SLOs whose spans a change reaches (`findReaders` of the
/// ServiceLevelObjective kind): an archived SLO is measured no more, and is left out.
pub async fn slo_readers(
    pool: &PgPool,
    service: &PgService,
    props: &InteractionProps,
    project_id: &str,
    question: ReaderQuestion<'_>,
) -> ReadersOfKind {
    let Ok(project) = Uuid::try_parse(project_id) else {
        return ReadersOfKind::unchecked();
    };
    let read: Result<Vec<SloRow>, sqlx::Error> =
        sqlx::query_as(
            r#"SELECT s."_id"::text, s."name", s."sliType", s."requestFilter",
                      COALESCE(array_agg(j."serviceId"::text) FILTER (WHERE j."serviceId" IS NOT NULL), '{}')
               FROM "ServiceLevelObjective" s
               LEFT JOIN "ServiceLevelObjectiveService" j ON j."serviceLevelObjectiveId" = s."_id"
               WHERE s."projectId" = $1 AND s."deletedAt" IS NULL AND s."isArchived" = FALSE
                 AND s."sliType" = ANY($2)
               GROUP BY s."_id"
               LIMIT 10000"#,
        )
        .bind(project)
        .bind(REQUEST_SLI_TYPES.map(str::to_string).to_vec())
        .fetch_all(pool)
        .await;
    let slos = match read {
        Ok(slos) => slos,
        Err(error) => {
            tracing::warn!(%project_id, %error, "telemetry field readers: the project's SLOs could not be read");
            return ReadersOfKind::unchecked();
        }
    };
    let found: Vec<Reader> = slos
        .into_iter()
        .filter_map(|(id, name, sli_type, request_filter, service_ids)| {
            let slo = RequestSlo {
                sli_type: sli_type.unwrap_or_default(),
                request_filter,
                service_ids,
            };
            as_reader(
                id.to_lowercase(),
                name.unwrap_or_default(),
                &slo_field_references(&slo),
                &slo_telemetry_queries(&slo),
                question,
            )
        })
        .collect();
    named_or_counted(service, props, project_id, "ServiceLevelObjective", found).await
}

// ============================================================================
// Recording rules
// ============================================================================

/// The aggregation of a log recording rule that reads no attribute's value (`AggregationType.Count`).
const COUNT_AGGREGATION: &str = "Count";

/// A text a definition holds (`readText` of the recording rule types): a text, or a finite
/// number's; `""` for anything else.
fn definition_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

/// A log recording rule's definition, as `LogRecordingRuleDefinitionUtil.fromJSON` reads it: none
/// for one that is no object.
struct LogRecordingRuleDefinition {
    /// The services whose logs it reads, as stored.
    telemetry_service_ids: Value,
    /// The severities it reads; none for every severity.
    severity_texts: Option<Vec<String>>,
    /// The text a log's body must contain.
    body: Value,
    /// Its attribute equality filters, as `(key, value)` rows.
    attribute_filters: Vec<(String, String)>,
    /// How it aggregates, as stored.
    aggregation_type: Value,
    /// The attribute whose values it aggregates.
    value_attribute: Value,
    /// The attributes it groups by.
    group_by_attributes: Vec<Value>,
}

fn read_log_recording_rule(definition: &Value) -> Option<LogRecordingRuleDefinition> {
    let stored = as_stored(definition);
    let json = stored.as_object()?;
    let empty = Map::new();
    let filter = json
        .get("filter")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let ids: Vec<Value> = filter
        .get("telemetryServiceIds")
        .and_then(Value::as_array)
        .map(|ids| {
            ids.iter()
                .filter_map(|id| match id {
                    Value::String(_) => Some(id.clone()),
                    Value::Object(record) => record
                        .get("value")
                        .filter(|value| value.is_string())
                        .cloned(),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    Some(LogRecordingRuleDefinition {
        telemetry_service_ids: Value::Array(ids),
        severity_texts: filter
            .get("severityTexts")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            }),
        body: filter
            .get("body")
            .filter(|body| body.is_string())
            .cloned()
            .unwrap_or(Value::Null),
        attribute_filters: filter
            .get("attributeFilters")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(Value::as_object)
                    .map(|row| {
                        (
                            definition_text(row.get("key").unwrap_or(&Value::Null)),
                            definition_text(row.get("value").unwrap_or(&Value::Null)),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default(),
        aggregation_type: json.get("aggregationType").cloned().unwrap_or(Value::Null),
        value_attribute: json
            .get("valueAttribute")
            .filter(|value| value.is_string())
            .cloned()
            .unwrap_or(Value::Null),
        group_by_attributes: json
            .get("groupByAttributes")
            .and_then(Value::as_array)
            .map(|keys| {
                keys.iter()
                    .map(|key| {
                        if key.is_string() {
                            key.clone()
                        } else {
                            json!("")
                        }
                    })
                    .collect()
            })
            .unwrap_or_default(),
    })
}

/// A log recording rule's attribute filters, as an attributes map (`rowsAsAttributes`).
fn log_rule_attributes(rule: &LogRecordingRuleDefinition) -> Value {
    let mut attributes = Map::new();
    for (key, value) in &rule.attribute_filters {
        let key = key.trim();
        if !key.is_empty() {
            attributes.insert(key.to_string(), json!(value));
        }
    }
    Value::Object(attributes)
}

/// What a log recording rule reads (`findLogRecordingRuleFieldReferences`): its attribute filters
/// and body search, the attribute it aggregates and the ones it groups by, of its services.
pub fn log_recording_rule_field_references(definition: &Value) -> Vec<FieldReference> {
    let Some(rule) = read_log_recording_rule(definition) else {
        return Vec::new();
    };
    let service_ids = read_service_scope(&rule.telemetry_service_ids);
    let mut references = attribute_filter_references(
        Signal::Log,
        &service_ids,
        FieldPart::Attributes,
        &log_rule_attributes(&rule),
    );
    references.extend(search_reference(
        Signal::Log,
        &service_ids,
        FieldPart::Body,
        &rule.body,
    ));
    if rule.aggregation_type != json!(COUNT_AGGREGATION) {
        references.extend(key_references(
            Signal::Log,
            &service_ids,
            &rule.value_attribute,
            FieldUse::Value,
        ));
    }
    references.extend(key_references(
        Signal::Log,
        &service_ids,
        &Value::Array(rule.group_by_attributes.clone()),
        FieldUse::GroupBy,
    ));
    references
}

/// A log recording rule's query (`findLogRecordingRuleTelemetryQueries`): the logs of its
/// services, severities and attribute filters.
pub fn log_recording_rule_telemetry_queries(definition: &Value) -> Vec<ReadQuery> {
    let Some(rule) = read_log_recording_rule(definition) else {
        return Vec::new();
    };
    let mut pinned = BTreeMap::new();
    pin_attributes(&mut pinned, &log_rule_attributes(&rule));
    pin(
        &mut pinned,
        "severityText",
        rule.severity_texts
            .as_ref()
            .and_then(|severities| read_text_list(&json!(severities))),
    );
    vec![ReadQuery {
        signal: Signal::Log,
        service_ids: read_service_scope(&rule.telemetry_service_ids),
        pinned,
        references: log_recording_rule_field_references(definition),
    }]
}

/// The span columns a trace rule or widget may group by, which are no attribute
/// (`SPAN_COLUMN_GROUP_BYS`).
const SPAN_COLUMN_GROUP_BYS: [&str; 4] = ["primaryentityid", "statuscode", "kind", "status"];

/// A group-by of spans: the span's name, a column, or an attribute (`spanGroupByReferences`).
fn span_group_by_references(
    group_by: &Value,
    service_ids: &Option<Vec<String>>,
) -> Vec<FieldReference> {
    let key = read_text(group_by);
    let lower = key.to_lowercase();
    if key.is_empty() || SPAN_COLUMN_GROUP_BYS.contains(&lower.as_str()) {
        return Vec::new();
    }
    if lower == "name" {
        return vec![reference(
            Signal::Trace,
            service_ids,
            FieldPart::SpanName,
            None,
            FieldUse::GroupBy,
            Vec::new(),
        )];
    }
    key_references(Signal::Trace, service_ids, &json!(key), FieldUse::GroupBy)
}

/// A trace recording rule source's attribute filters, each key once, the older single filter
/// last (`TraceRecordingRuleDefinitionUtil.getSourceAttributeFilters`), as an attributes map.
fn trace_source_attributes(source: &Map<String, Value>) -> Value {
    let text = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string()
    };
    let mut attributes = Map::new();
    let mut seen: HashSet<String> = HashSet::new();
    let rows = source
        .get("filterAttributes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let legacy = [(
        text(source.get("filterAttributeKey")),
        text(source.get("filterAttributeValue")),
    )];
    let filters = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|row| (text(row.get("key")), text(row.get("value"))))
        .chain(legacy);
    for (key, value) in filters {
        if key.is_empty() || value.is_empty() || !seen.insert(key.clone()) {
            continue;
        }
        attributes.insert(key, json!(value));
    }
    Value::Object(attributes)
}

/// A trace recording rule's sources, as stored.
fn trace_rule_sources(stored: &Value) -> Vec<&Map<String, Value>> {
    stored
        .get("sources")
        .and_then(Value::as_array)
        .map(|sources| sources.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

/// What one source of a trace recording rule reads: its attribute filters and span name pattern,
/// of every service.
fn trace_source_references(source: &Map<String, Value>) -> Vec<FieldReference> {
    let mut references = attribute_filter_references(
        Signal::Trace,
        &None,
        FieldPart::Attributes,
        &trace_source_attributes(source),
    );
    references.extend(search_reference(
        Signal::Trace,
        &None,
        FieldPart::SpanName,
        source.get("spanNameRegex").unwrap_or(&Value::Null),
    ));
    references
}

/// What a trace recording rule reads (`findTraceRecordingRuleFieldReferences`): each source's
/// attribute filters and span name pattern, and the attribute it groups by. It reads the spans of
/// every service.
pub fn trace_recording_rule_field_references(definition: &Value) -> Vec<FieldReference> {
    let stored = as_stored(definition);
    if !stored.is_object() {
        return Vec::new();
    }
    let mut references: Vec<FieldReference> = trace_rule_sources(&stored)
        .into_iter()
        .flat_map(trace_source_references)
        .collect();
    references.extend(span_group_by_references(
        stored.get("groupByAttribute").unwrap_or(&Value::Null),
        &None,
    ));
    references
}

/// A trace recording rule's queries (`findTraceRecordingRuleTelemetryQueries`): each source a query
/// of every service's spans, by its kind, its errors and its attribute filters.
pub fn trace_recording_rule_telemetry_queries(definition: &Value) -> Vec<ReadQuery> {
    let stored = as_stored(definition);
    if !stored.is_object() {
        return Vec::new();
    }
    let group_by = span_group_by_references(
        stored.get("groupByAttribute").unwrap_or(&Value::Null),
        &None,
    );
    trace_rule_sources(&stored)
        .into_iter()
        .map(|source| {
            let mut pinned = BTreeMap::new();
            pin_attributes(&mut pinned, &trace_source_attributes(source));
            let kind = read_text(source.get("spanKind").unwrap_or(&Value::Null));
            let kind = if kind.is_empty() {
                Value::Null
            } else {
                Value::String(kind)
            };
            pin(&mut pinned, "kind", read_pinned_values(&kind));
            if source.get("onlyErrors") == Some(&Value::Bool(true)) {
                pin(&mut pinned, "statusCode", Some(vec!["2".to_string()]));
            }
            let mut references = trace_source_references(source);
            references.extend(group_by.iter().cloned());
            ReadQuery {
                signal: Signal::Trace,
                service_ids: None,
                pinned,
                references,
            }
        })
        .collect()
}

fn walk_log_recording_rule(row: &PgRow) -> Walked {
    let definition = row.get("definition").unwrap_or(&Value::Null);
    (
        log_recording_rule_field_references(definition),
        log_recording_rule_telemetry_queries(definition),
    )
}

fn walk_trace_recording_rule(row: &PgRow) -> Walked {
    let definition = row.get("definition").unwrap_or(&Value::Null);
    (
        trace_recording_rule_field_references(definition),
        trace_recording_rule_telemetry_queries(definition),
    )
}

/// The recording rule tables, in the order Node reads them.
const RECORDING_RULE_TABLES: [KindTable; 2] = [
    KindTable {
        name: "LogRecordingRule",
        columns: &["_id", "name", "definition"],
        list: "logs",
        walk: walk_log_recording_rule,
    },
    KindTable {
        name: "TraceRecordingRule",
        columns: &["_id", "name", "definition"],
        list: "traces",
        walk: walk_trace_recording_rule,
    },
];

/// The project's log and trace recording rules that read what a change takes (`findReaders` of
/// the RecordingRule kind), each with the list it is in.
pub async fn recording_rule_readers(
    service: &PgService,
    props: &InteractionProps,
    project_id: &str,
    question: ReaderQuestion<'_>,
) -> ReadersOfKind {
    let [logs, traces] = &RECORDING_RULE_TABLES;
    let (logs, traces) = tokio::join!(
        table_readers(service, props, project_id, logs, question),
        table_readers(service, props, project_id, traces, question),
    );
    merged(vec![logs, traces])
}

// ============================================================================
// Saved views
// ============================================================================

/// The scope of a saved view saved on a service's page (`SERVICE_SCOPE_PREFIX`).
const SERVICE_SCOPE_PREFIX: &str = "service:";

/// A facet filter's key on an attribute, as the explorers write it (`ATTRIBUTE_FACET_PREFIXES`):
/// none for a column's.
const ATTRIBUTE_FACET_PREFIXES: [&str; 2] = ["attributes.", "attributeSearches."];
const SERVICE_FACET_KEYS: [&str; 2] = ["primaryEntityId", "serviceId"];
const EXCLUDE_FACET_PREFIX: char = '!';

/// The Exceptions list's own search fields, which are no attribute (`EXCEPTION_SEARCH_FIELDS`).
const EXCEPTION_SEARCH_FIELDS: [&str; 8] = [
    "type",
    "exceptiontype",
    "service",
    "primaryentityid",
    "env",
    "environment",
    "class",
    "errorclass",
];

/// `decodeURIComponent`: `None` for a text it refuses (a `%` with no two hex digits after it, or
/// bytes that are no UTF-8).
fn decode_uri_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'%'
            && !bytes
                .get(index + 1..index + 3)
                .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
        {
            return None;
        }
    }
    percent_encoding::percent_decode_str(text)
        .decode_utf8()
        .ok()
        .map(|decoded| decoded.into_owned())
}

/// The service a saved view's page is, when it is a service's page (`readScopeServiceIds`).
fn read_scope_service_ids(scope: &Value) -> Option<Vec<String>> {
    let text = read_text(scope);
    let prefix = text.get(..SERVICE_SCOPE_PREFIX.len())?;
    if !prefix.eq_ignore_ascii_case(SERVICE_SCOPE_PREFIX) {
        return None;
    }
    let id = decode_uri_component(&text[SERVICE_SCOPE_PREFIX.len()..])?;
    read_service_scope(&json!([id]))
}

/// Two scopes on one view (`narrowerScope`): the records both name, or the one that names any. Two
/// that share none read nothing: the first is kept, on the safe side.
fn narrower_scope(first: Option<Vec<String>>, second: Option<Vec<String>>) -> Option<Vec<String>> {
    match (first, second) {
        (None, second) => second,
        (first, None) => first,
        (Some(first), Some(second)) => {
            let both: Vec<String> = first
                .iter()
                .filter(|id| second.contains(id))
                .cloned()
                .collect();
            Some(if both.is_empty() { first } else { both })
        }
    }
}

/// A saved filter's text (`readFilterString`): a text, a finite number's or a boolean's.
fn filter_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

/// A list as stored, or the numbered object an older serializer left of one
/// (`readLegacySerializedArray`).
fn legacy_serialized_array(value: &Value) -> Option<Vec<Value>> {
    match value {
        Value::Array(items) => Some(items.clone()),
        Value::Object(record) => (0..record.len())
            .map(|index| record.get(&index.to_string()).cloned())
            .collect(),
        _ => None,
    }
}

/// A Traces or Exceptions view's facet filters, as `[facetKey, value]` tuples, either shape kept
/// (`readSavedViewFilters`).
fn read_saved_view_filters(saved: &Value) -> Vec<(String, String)> {
    let Some(entries) = saved.as_array() else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            let tuple = legacy_serialized_array(entry)?;
            let key = filter_string(tuple.first().unwrap_or(&Value::Null))
                .filter(|key| !key.is_empty())?;
            let value = filter_string(tuple.get(1).unwrap_or(&Value::Null)).unwrap_or_default();
            Some((key, value))
        })
        .collect()
}

/// A facet's key read apart: whether it excludes, and the key it is of.
fn facet_key(raw_key: &str) -> (bool, &str) {
    match raw_key.strip_prefix(EXCLUDE_FACET_PREFIX) {
        Some(key) => (true, key),
        None => (false, raw_key),
    }
}

/// The attribute a facet's key is of, with the prefix it is written with.
fn facet_attribute(key: &str) -> Option<(&'static str, String)> {
    let prefix = ATTRIBUTE_FACET_PREFIXES
        .into_iter()
        .find(|prefix| key.starts_with(prefix))?;
    let attribute = key[prefix.len()..].trim().to_string();
    (!attribute.is_empty()).then_some((prefix, attribute))
}

/// A Traces or Exceptions view's facets (`readSavedViewFacets`): the services it names and its
/// attribute filters, in the order they were added.
struct SavedViewFacets {
    service_ids: Option<Vec<String>>,
    attributes: Vec<(String, Vec<String>)>,
}

impl SavedViewFacets {
    fn read(filters: &Value) -> Self {
        let mut services: Vec<Value> = Vec::new();
        let mut attributes: Vec<(String, Vec<String>)> = Vec::new();
        for (raw_key, value) in read_saved_view_filters(filters) {
            let (is_excluded, key) = facet_key(&raw_key);
            if SERVICE_FACET_KEYS.contains(&key) {
                // An excluded service narrows nothing a rule's scope is read against.
                if !is_excluded {
                    services.push(json!(value));
                }
                continue;
            }
            let Some((_, attribute)) = facet_attribute(key) else {
                continue;
            };
            match attributes.iter_mut().find(|(known, _)| *known == attribute) {
                Some((_, values)) => values.push(value),
                None => attributes.push((attribute, vec![value])),
            }
        }
        Self {
            service_ids: read_service_scope(&Value::Array(services)),
            attributes,
        }
    }

    /// Its attribute filters, as an attributes map.
    fn attributes_map(&self) -> Value {
        Value::Object(
            self.attributes
                .iter()
                .map(|(key, values)| (key.clone(), json!(values)))
                .collect(),
        )
    }
}

/// A Logs saved view's services: those its query names, narrowed by the page it was saved on.
fn log_view_services(query: &Map<String, Value>, scope: &Value) -> Option<Vec<String>> {
    narrower_scope(
        read_service_scope(query.get("primaryEntityId").unwrap_or(&Value::Null)),
        read_scope_service_ids(scope),
    )
}

/// What a Logs saved view reads (`findLogSavedViewFieldReferences`): its query's attribute filters
/// and body search, of the services it names and of the page it was saved on.
pub fn log_saved_view_field_references(query: &Value, scope: &Value) -> Vec<FieldReference> {
    let stored = as_stored(query);
    let Some(query) = stored.as_object() else {
        return Vec::new();
    };
    let service_ids = log_view_services(query, scope);
    let mut references = attribute_filter_references(
        Signal::Log,
        &service_ids,
        FieldPart::Attributes,
        query.get("attributes").unwrap_or(&Value::Null),
    );
    references.extend(search_reference(
        Signal::Log,
        &service_ids,
        FieldPart::Body,
        query.get("body").unwrap_or(&Value::Null),
    ));
    references
}

/// A Logs saved view's query (`findLogSavedViewTelemetryQueries`): its services, severities and
/// attribute filters.
pub fn log_saved_view_telemetry_queries(query: &Value, scope: &Value) -> Vec<ReadQuery> {
    let stored = as_stored(query);
    let Some(query) = stored.as_object() else {
        return Vec::new();
    };
    let mut pinned = BTreeMap::new();
    pin_attributes(&mut pinned, query.get("attributes").unwrap_or(&Value::Null));
    let severity = query.get("severityText").unwrap_or(&Value::Null);
    pin(
        &mut pinned,
        "severityText",
        if severity.is_array() {
            read_text_list(severity)
        } else {
            read_pinned_values(severity)
        },
    );
    vec![ReadQuery {
        signal: Signal::Log,
        service_ids: log_view_services(query, scope),
        pinned,
        references: log_saved_view_field_references(&stored, scope),
    }]
}

/// A saved view's search, parsed as its explorer parses it.
fn view_search(state: &Map<String, Value>, known_field_keys: &[&str]) -> Vec<SearchToken> {
    parse_search_query(
        &read_text(state.get("search").unwrap_or(&Value::Null)),
        known_field_keys,
    )
}

/// What a Traces saved view reads (`findTraceSavedViewFieldReferences`): its facet filters and its
/// search - `@k:v` and any other `k:v` an attribute filter, `name:` and free text a search of the
/// span's name, `statusmessage:` of its status message - of the services it names.
pub fn trace_saved_view_field_references(query: &Value) -> Vec<FieldReference> {
    let stored = as_stored(query);
    let Some(state) = stored.as_object() else {
        return Vec::new();
    };
    let facets = SavedViewFacets::read(state.get("filters").unwrap_or(&Value::Null));
    let services = &facets.service_ids;
    let mut references = attribute_filter_references(
        Signal::Trace,
        services,
        FieldPart::Attributes,
        &facets.attributes_map(),
    );
    for token in view_search(state, &SLO_REQUEST_FILTER_EXPLORER_FIELDS) {
        let field_key = if token.token_type == SearchTokenType::Field {
            token.key.to_lowercase()
        } else {
            String::new()
        };
        let of_part = |part: FieldPart| {
            reference(
                Signal::Trace,
                services,
                part,
                None,
                use_of_predicate(&token.predicate),
                predicate_texts(&token.predicate),
            )
        };
        if token.token_type == SearchTokenType::FreeText {
            references.extend(search_reference(
                Signal::Trace,
                services,
                FieldPart::SpanName,
                &json!(token.predicate.value),
            ));
        } else if field_key == SLO_REQUEST_FILTER_NAME_FIELD {
            references.push(of_part(FieldPart::SpanName));
        } else if field_key == "statusmessage" {
            references.push(of_part(FieldPart::StatusMessage));
        } else if field_key.is_empty()
            || !SLO_REQUEST_FILTER_EXPLORER_FIELDS.contains(&field_key.as_str())
        {
            // Another of the explorer's columns is none a scrub rule reads; anything else is an
            // attribute.
            references.push(reference(
                Signal::Trace,
                services,
                FieldPart::Attributes,
                Some(token.key.clone()),
                use_of_predicate(&token.predicate),
                predicate_texts(&token.predicate),
            ));
        }
    }
    references
}

/// A Traces view's facets a record must hold a value of (`pinnedFacetAttributes`). A facet that
/// excludes or searches a value pins nothing of its attribute.
fn pinned_facet_attributes(filters: &Value) -> BTreeMap<String, Vec<String>> {
    let mut values: Vec<(String, Vec<String>)> = Vec::new();
    let mut unpinned: HashSet<String> = HashSet::new();
    for (raw_key, value) in read_saved_view_filters(filters) {
        let (is_excluded, key) = facet_key(&raw_key);
        let Some((prefix, attribute)) = facet_attribute(key) else {
            continue;
        };
        if is_excluded || prefix != ATTRIBUTE_FACET_PREFIXES[0] || value.is_empty() {
            unpinned.insert(attribute);
            continue;
        }
        match values.iter_mut().find(|(known, _)| *known == attribute) {
            Some((_, list)) => list.push(value),
            None => values.push((attribute, vec![value])),
        }
    }
    let mut pinned = BTreeMap::new();
    for (attribute, list) in values {
        if !unpinned.contains(&attribute) {
            pin(
                &mut pinned,
                &format!("{PINNED_ATTRIBUTE_PREFIX}{attribute}"),
                Some(list),
            );
        }
    }
    pinned
}

/// A Traces saved view's query (`findTraceSavedViewTelemetryQueries`): its services, its facets and
/// its search's exact terms.
pub fn trace_saved_view_telemetry_queries(query: &Value) -> Vec<ReadQuery> {
    let stored = as_stored(query);
    let Some(state) = stored.as_object() else {
        return Vec::new();
    };
    let filters = state.get("filters").unwrap_or(&Value::Null);
    let mut pinned = pinned_facet_attributes(filters);
    for token in view_search(state, &SLO_REQUEST_FILTER_EXPLORER_FIELDS) {
        // Free text searches; a term with a "-" before it keeps what it is not.
        if token.token_type == SearchTokenType::FreeText || token.negated {
            continue;
        }
        let field_key = if token.token_type == SearchTokenType::Field {
            token.key.to_lowercase()
        } else {
            String::new()
        };
        if field_key == SLO_REQUEST_FILTER_NAME_FIELD {
            pin(&mut pinned, "name", pinned_of_predicate(&token.predicate));
        } else if field_key.is_empty()
            || !SLO_REQUEST_FILTER_EXPLORER_FIELDS.contains(&field_key.as_str())
        {
            pin(
                &mut pinned,
                &format!("{PINNED_ATTRIBUTE_PREFIX}{}", token.key),
                pinned_of_predicate(&token.predicate),
            );
        }
    }
    vec![ReadQuery {
        signal: Signal::Trace,
        service_ids: SavedViewFacets::read(filters).service_ids,
        pinned,
        references: trace_saved_view_field_references(&stored),
    }]
}

/// An exception's attribute or message, as both its records keep them (`exceptionReferences`): a
/// span's exception event, and a log line it was found in.
fn exception_references(
    service_ids: &Option<Vec<String>>,
    key: Option<&str>,
    field_use: FieldUse,
    values: &[String],
) -> Vec<FieldReference> {
    let (span_part, log_part) = if key.is_some() {
        (FieldPart::Events, FieldPart::Attributes)
    } else {
        (FieldPart::Events, FieldPart::Body)
    };
    [(Signal::Trace, span_part), (Signal::Log, log_part)]
        .into_iter()
        .map(|(signal, part)| {
            reference(
                signal,
                service_ids,
                part,
                key.map(str::to_string),
                field_use,
                values.to_vec(),
            )
        })
        .collect()
}

/// What an Exceptions saved view reads (`findExceptionSavedViewFieldReferences`): its attribute
/// facets, and its search - free text the exception's message, any field the list does not own an
/// attribute filter - of the services it names.
pub fn exception_saved_view_field_references(query: &Value) -> Vec<FieldReference> {
    let stored = as_stored(query);
    let Some(state) = stored.as_object() else {
        return Vec::new();
    };
    let facets = SavedViewFacets::read(state.get("filters").unwrap_or(&Value::Null));
    let services = &facets.service_ids;
    let mut references: Vec<FieldReference> = facets
        .attributes
        .iter()
        .flat_map(|(key, values)| {
            exception_references(services, Some(key.as_str()), FieldUse::Filter, values)
        })
        .collect();
    for token in view_search(state, &EXCEPTION_SEARCH_FIELDS) {
        match token.token_type {
            SearchTokenType::FreeText => {
                let text = token.predicate.value.trim();
                if !text.is_empty() {
                    references.extend(exception_references(
                        services,
                        None,
                        FieldUse::Search,
                        &[text.to_string()],
                    ));
                }
            }
            SearchTokenType::Field
                if EXCEPTION_SEARCH_FIELDS.contains(&token.key.to_lowercase().as_str()) => {}
            _ => references.extend(exception_references(
                services,
                Some(token.key.as_str()),
                use_of_predicate(&token.predicate),
                &predicate_texts(&token.predicate),
            )),
        }
    }
    references
}

/// An Exceptions saved view's queries (`findExceptionSavedViewTelemetryQueries`): the spans and the
/// logs its exceptions come from, of its services. An exception's own fields are no span's or
/// log's, so they pin nothing.
pub fn exception_saved_view_telemetry_queries(query: &Value) -> Vec<ReadQuery> {
    let stored = as_stored(query);
    let Some(state) = stored.as_object() else {
        return Vec::new();
    };
    let service_ids =
        SavedViewFacets::read(state.get("filters").unwrap_or(&Value::Null)).service_ids;
    let references = exception_saved_view_field_references(&stored);
    [Signal::Trace, Signal::Log]
        .into_iter()
        .map(|signal| ReadQuery {
            signal,
            service_ids: service_ids.clone(),
            pinned: BTreeMap::new(),
            references: references
                .iter()
                .filter(|reference| reference.signal == signal)
                .cloned()
                .collect(),
        })
        .collect()
}

fn walk_log_saved_view(row: &PgRow) -> Walked {
    let query = row.get("query").unwrap_or(&Value::Null);
    let scope = row.get("scope").unwrap_or(&Value::Null);
    (
        log_saved_view_field_references(query, scope),
        log_saved_view_telemetry_queries(query, scope),
    )
}

fn walk_trace_saved_view(row: &PgRow) -> Walked {
    let query = row.get("query").unwrap_or(&Value::Null);
    (
        trace_saved_view_field_references(query),
        trace_saved_view_telemetry_queries(query),
    )
}

fn walk_exception_saved_view(row: &PgRow) -> Walked {
    let query = row.get("query").unwrap_or(&Value::Null);
    (
        exception_saved_view_field_references(query),
        exception_saved_view_telemetry_queries(query),
    )
}

/// The saved view tables, in the order Node reads them.
const SAVED_VIEW_TABLES: [KindTable; 3] = [
    KindTable {
        name: "LogSavedView",
        columns: &["_id", "name", "query", "scope"],
        list: "logs",
        walk: walk_log_saved_view,
    },
    KindTable {
        name: "TraceSavedView",
        columns: &["_id", "name", "query"],
        list: "traces",
        walk: walk_trace_saved_view,
    },
    KindTable {
        name: "ExceptionSavedView",
        columns: &["_id", "name", "query"],
        list: "exceptions",
        walk: walk_exception_saved_view,
    },
];

/// The project's Logs, Traces and Exceptions saved views that read what a change takes
/// (`findReaders` of the SavedView kind), each with the list it is in.
pub async fn saved_view_readers(
    service: &PgService,
    props: &InteractionProps,
    project_id: &str,
    question: ReaderQuestion<'_>,
) -> ReadersOfKind {
    let [logs, traces, exceptions] = &SAVED_VIEW_TABLES;
    let (logs, traces, exceptions) = tokio::join!(
        table_readers(service, props, project_id, logs, question),
        table_readers(service, props, project_id, traces, question),
        table_readers(service, props, project_id, exceptions, question),
    );
    merged(vec![logs, traces, exceptions])
}

// ============================================================================
// Dashboards
// ============================================================================

/// What a widget is titled by, by kind (`WIDGET_TITLE_ARGUMENTS`).
const WIDGET_TITLE_ARGUMENTS: [&str; 5] = [
    "title",
    "chartTitle",
    "widgetTitle",
    "tableTitle",
    "gaugeTitle",
];

/// The longest widget title an answer says, in characters (`MAX_WIDGET_TITLE_LENGTH`).
const MAX_WIDGET_TITLE_LENGTH: usize = 200;

/// A dashboard variable that lists one attribute's values (`DashboardVariableType.TelemetryAttribute`).
const TELEMETRY_ATTRIBUTE_VARIABLE: &str = "Telemetry Attribute";

/// The log search bar's field names, and the column each is (`LOG_FIELD_ALIASES`).
const LOG_FIELD_ALIASES: [(&str, &str); 13] = [
    ("severity", "severityText"),
    ("severitytext", "severityText"),
    ("level", "severityText"),
    ("service", "primaryEntityId"),
    ("primaryentityid", "primaryEntityId"),
    ("trace", "traceId"),
    ("traceid", "traceId"),
    ("span", "spanId"),
    ("spanid", "spanId"),
    ("message", "body"),
    ("msg", "body"),
    ("log", "body"),
    ("body", "body"),
];

/// The log columns a bare `field:value` names; anything else is an attribute (`TOP_LEVEL_FIELDS`).
const LOG_TOP_LEVEL_FIELDS: [&str; 5] = [
    "severityText",
    "primaryEntityId",
    "traceId",
    "spanId",
    "body",
];

/// Two filters on one key of a log search, both kept (`assign`): a text already there, or a text
/// added, keeps the first.
fn assign_filter(target: &mut Map<String, Value>, key: &str, value: Value) {
    match target.get_mut(key) {
        None => {
            target.insert(key.to_string(), value);
        }
        Some(Value::String(_)) => {}
        Some(_) if value.is_string() => {}
        Some(Value::Array(existing)) => existing.push(value),
        Some(existing) => {
            let first = existing.take();
            *existing = Value::Array(vec![first, value]);
        }
    }
}

/// The attribute filters of a log search (`queryStringToFilter(...).attributes`): every `@k:v`,
/// and every `k:v` whose key names no column. `Null` when it filters none.
pub(crate) fn log_query_attributes(query: &str) -> Value {
    let known: Vec<&str> = LOG_FIELD_ALIASES.iter().map(|(name, _)| *name).collect();
    let mut attributes = Map::new();
    for token in parse_search_query(query, &known) {
        if token.token_type == SearchTokenType::FreeText {
            continue;
        }
        let key = if token.token_type == SearchTokenType::Field {
            let lower = token.key.to_lowercase();
            LOG_FIELD_ALIASES
                .iter()
                .find(|(name, _)| *name == lower)
                .map_or(token.key.clone(), |(_, column)| (*column).to_string())
        } else {
            token.key.clone()
        };
        // An `@`-prefixed token is always an attribute, even one that spells a column.
        if token.token_type == SearchTokenType::Field
            && LOG_TOP_LEVEL_FIELDS.contains(&key.as_str())
        {
            continue;
        }
        let mut predicate = token.predicate.clone();
        // Severity is matched as ingest reads a level (`canonicalizeToken`).
        if key == "severityText" {
            let normalize = |value: &str| {
                normalize_log_severity(value)
                    .map_or_else(|| value.to_string(), |(text, _)| text.to_string())
            };
            predicate.value = normalize(&predicate.value);
            predicate.values = predicate
                .values
                .iter()
                .map(|value| normalize(value))
                .collect();
        }
        assign_filter(&mut attributes, &key, predicate_to_wire_value(&predicate));
    }
    if attributes.is_empty() {
        Value::Null
    } else {
        Value::Object(attributes)
    }
}

/// A trace widget's attribute filters (`readTraceWidgetFilters`): a map, or the older
/// `k=v; k2=v2` text.
fn trace_widget_filters(value: &Value) -> Value {
    let Some(text) = value.as_str() else {
        return if value.is_object() {
            value.clone()
        } else {
            Value::Object(Map::new())
        };
    };
    let mut filters = Map::new();
    for pair in text.split(';') {
        let Some(equals) = pair.find('=').filter(|equals| *equals > 0) else {
            continue;
        };
        let key = pair[..equals].trim();
        let filter_value = pair[equals + 1..].trim();
        if !key.is_empty() && !filter_value.is_empty() {
            filters.insert(key.to_string(), json!(filter_value));
        }
    }
    Value::Object(filters)
}

/// A log widget's attribute filters (`readLogWidgetFilters`): the map, or the search text it was
/// saved with.
fn log_widget_filters(arguments: &Map<String, Value>) -> Value {
    if let Some(filters) = arguments
        .get("attributeFilters")
        .and_then(Value::as_object)
        .filter(|filters| !filters.is_empty())
    {
        return Value::Object(filters.clone());
    }
    let query = read_text(
        arguments
            .get("attributeFilterQuery")
            .unwrap_or(&Value::Null),
    );
    if query.is_empty() {
        return Value::Null;
    }
    log_query_attributes(&query)
}

/// What a widget reads (`widgetReferences`): a Log Stream's or Log Chart's body search and
/// attribute filters, a Trace Chart's or Trace Table's span name search, attribute filters and
/// group. Another widget reads no log or span.
fn widget_references(widget_type: &str, arguments: &Map<String, Value>) -> Vec<FieldReference> {
    let argument = |key: &str| arguments.get(key).unwrap_or(&Value::Null);
    match widget_type {
        "LogStream" | "LogChart" => {
            let mut references = search_reference(
                Signal::Log,
                &None,
                FieldPart::Body,
                argument("bodyContains"),
            );
            references.extend(attribute_filter_references(
                Signal::Log,
                &None,
                FieldPart::Attributes,
                &log_widget_filters(arguments),
            ));
            references
        }
        "TraceChart" | "TraceTable" => {
            let mut references = search_reference(
                Signal::Trace,
                &None,
                FieldPart::SpanName,
                argument("spanNameContains"),
            );
            references.extend(attribute_filter_references(
                Signal::Trace,
                &None,
                FieldPart::Attributes,
                &trace_widget_filters(argument("attributeFilters")),
            ));
            references.extend(span_group_by_references(
                argument("groupByAttribute"),
                &None,
            ));
            references
        }
        _ => Vec::new(),
    }
}

/// A log widget's severities (`readWidgetSeverities`): none for every severity.
fn widget_severities(arguments: &Map<String, Value>) -> Option<Vec<String>> {
    read_text_list(arguments.get("severityFilters").unwrap_or(&Value::Null)).or_else(|| {
        let severity = read_text(arguments.get("severityFilter").unwrap_or(&Value::Null));
        if severity.is_empty() {
            None
        } else {
            read_pinned_values(&Value::String(severity))
        }
    })
}

/// The query a widget reads by (`widgetQueries`): a log widget's of its severities, a trace
/// widget's of every span. A widget's attribute filters pin nothing: a board's variables fill them
/// in when it is viewed.
fn widget_queries(
    widget_type: &str,
    arguments: &Map<String, Value>,
    references: &[FieldReference],
) -> Vec<ReadQuery> {
    let query = |signal: Signal, pinned: BTreeMap<String, Vec<String>>| ReadQuery {
        signal,
        service_ids: None,
        pinned,
        references: references.to_vec(),
    };
    match widget_type {
        "LogStream" | "LogChart" => {
            let mut pinned = BTreeMap::new();
            pin(&mut pinned, "severityText", widget_severities(arguments));
            vec![query(Signal::Log, pinned)]
        }
        "TraceChart" | "TraceTable" => vec![query(Signal::Trace, BTreeMap::new())],
        _ => Vec::new(),
    }
}

/// A dashboard's telemetry attribute variables (`variableReferences`): each lists the values of
/// one attribute, and filters the board's log and trace widgets by the one a viewer picks.
fn variable_references(config: &Map<String, Value>) -> Vec<FieldReference> {
    let variables = config
        .get("variables")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    variables
        .iter()
        .filter_map(Value::as_object)
        .filter(|variable| {
            variable.get("type").and_then(Value::as_str) == Some(TELEMETRY_ATTRIBUTE_VARIABLE)
        })
        .map(|variable| read_text(variable.get("attributeKey").unwrap_or(&Value::Null)))
        .filter(|key| !key.is_empty())
        .flat_map(|key| {
            [Signal::Log, Signal::Trace].map(|signal| {
                reference(
                    signal,
                    &None,
                    FieldPart::Attributes,
                    Some(key.clone()),
                    FieldUse::Filter,
                    Vec::new(),
                )
            })
        })
        .collect()
}

/// A dashboard's log and trace readings, widget by widget, as the board draws its widgets
/// (`findDashboardFieldReferences`, `findDashboardTelemetryQueries`): each Log Stream, Log Chart,
/// Trace Chart and Trace Table with the fields it reads and the query it reads by, named by the id
/// the board draws it under, and the fields its variables read apart.
#[derive(Debug, Default)]
pub struct DashboardReadings {
    /// Each widget that reads logs or spans, in its order on the dashboard.
    pub widgets: Vec<WidgetReading>,
    /// What the dashboard reads outside its widgets: its telemetry attribute variables.
    pub variables: Vec<FieldReference>,
}

/// One widget of a dashboard that reads logs or spans.
#[derive(Debug)]
pub struct WidgetReading {
    /// The widget, as its dashboard names it.
    pub widget: ReaderWidget,
    /// The fields it reads.
    pub references: Vec<FieldReference>,
    /// The query it reads by.
    pub queries: Vec<ReadQuery>,
}

/// What a dashboard reads, from its config in whatever shape it was stored.
pub fn dashboard_readings(dashboard_view_config: &Value) -> DashboardReadings {
    let config = unwrap_dashboard_view_config(&as_stored(dashboard_view_config));
    let entries = dashboard_component_entries(&config);
    let ids = dashboard_component_ids(&entries);
    let mut readings = DashboardReadings {
        widgets: Vec::new(),
        variables: variable_references(&config),
    };
    for (entry, id) in entries.iter().zip(ids) {
        let (Some(id), Some(entry)) = (id, entry.as_object()) else {
            continue;
        };
        let component = with_dashboard_arguments_read(entry);
        let widget_type = read_text(component.get("componentType").unwrap_or(&Value::Null));
        let empty = Map::new();
        let arguments = component
            .get("arguments")
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        let references = widget_references(&widget_type, arguments);
        let queries = widget_queries(&widget_type, arguments, &references);
        if queries.is_empty() {
            continue;
        }
        let title = WIDGET_TITLE_ARGUMENTS
            .iter()
            .map(|key| read_text(arguments.get(*key).unwrap_or(&Value::Null)))
            .find(|title| !title.is_empty())
            .unwrap_or_default();
        readings.widgets.push(WidgetReading {
            widget: ReaderWidget {
                id: id.to_lowercase(),
                title: title.chars().take(MAX_WIDGET_TITLE_LENGTH).collect(),
                widget_type,
            },
            references,
            queries,
        });
    }
    readings
}

/// A dashboard's parts, as the question reads them (`dashboardRecord`): of fields, each widget
/// that reads one and the variables; of queries, every log and trace widget, one that filters
/// nothing too - it reads every record of its signal.
fn dashboard_parts(
    dashboard_view_config: &Value,
    question: ReaderQuestion<'_>,
) -> Vec<ReadingPart> {
    let readings = dashboard_readings(dashboard_view_config);
    match question {
        ReaderQuestion::Field(_) => readings
            .widgets
            .into_iter()
            .filter(|reading| !reading.references.is_empty())
            .map(|reading| ReadingPart {
                references: reading.references,
                queries: Vec::new(),
                widget: Some(reading.widget),
            })
            .chain([ReadingPart {
                references: readings.variables,
                queries: Vec::new(),
                widget: None,
            }])
            .collect(),
        ReaderQuestion::Query(_) => readings
            .widgets
            .into_iter()
            .map(|reading| ReadingPart {
                references: reading.references,
                queries: reading.queries,
                widget: Some(reading.widget),
            })
            .collect(),
    }
}

/// The project's dashboards whose widgets or variables read what a change takes (`findReaders` of
/// the Dashboard kind), each with the widgets that read it.
pub async fn dashboard_readers(
    service: &PgService,
    props: &InteractionProps,
    project_id: &str,
    question: ReaderQuestion<'_>,
) -> ReadersOfKind {
    let Some(rows) = read_project_rows(
        service,
        project_id,
        "Dashboard",
        &["_id", "name", "dashboardViewConfig"],
    )
    .await
    else {
        return ReadersOfKind::unchecked();
    };
    let found: Vec<Reader> = rows
        .iter()
        .filter_map(|row| {
            let id = id_of(row)?;
            let name = row
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let parts = dashboard_parts(
                row.get("dashboardViewConfig").unwrap_or(&Value::Null),
                question,
            );
            as_reader_of_parts(id, name, &parts, question)
        })
        .collect();
    named_or_counted(service, props, project_id, "Dashboard", found).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_telemetry::pipelines::compile_filter;

    const SERVICE: &str = "0192f1a0-0000-7000-8000-000000000001";
    const OTHER: &str = "0192f1a0-0000-7000-8000-000000000002";

    fn steps(step: &str, value: Value) -> Value {
        json!({
            "_type": "MonitorSteps",
            "value": { "monitorStepsInstanceArray": [
                { "_type": "MonitorStep", "value": { "id": "s1", step: value } }
            ] }
        })
    }

    #[test]
    fn a_stored_value_is_read_as_node_reads_it() {
        assert_eq!(
            read_service_scope(
                &json!([{ "_type": "ObjectID", "value": SERVICE.to_uppercase() }, SERVICE, "x"])
            ),
            Some(vec![SERVICE.to_string()])
        );
        assert_eq!(read_service_scope(&json!([])), None);
        assert_eq!(
            read_filter_texts(&json!({ "_type": "Includes", "value": ["a", 2, true, "a", ""] })),
            vec!["a", "2", "true"]
        );
        assert_eq!(
            read_pinned_values(&json!({ "_type": "EqualTo", "value": "prod" })),
            Some(vec!["prod".to_string()])
        );
        assert_eq!(read_pinned_values(&json!("{{env}}")), None);
        assert_eq!(
            read_pinned_values(&json!({ "_type": "Search", "value": "x" })),
            None
        );
        assert!(is_partial_filter_value(&json!("api-*")));
        assert!(is_partial_filter_value(
            &json!({ "_type": "StartsWith", "value": "a" })
        ));
        assert!(!is_partial_filter_value(&json!(["a", "b"])));
    }

    #[test]
    fn a_monitor_s_steps_are_walked_into_their_queries() {
        let logs = steps(
            "logMonitor",
            json!({
                "attributes": { "env": "prod", "user.email": { "_type": "Search", "value": "acme" } },
                "body": "timeout",
                "severityTexts": ["Error", "Fatal"],
                "telemetryServiceIds": [{ "_type": "ObjectID", "value": SERVICE }],
                "groupByAttributes": ["host.name"],
                "resolvedByAttributes": { "state": "ok" },
            }),
        );
        let queries = find_monitor_telemetry_queries(&logs);
        assert_eq!(queries.len(), 2);
        let first = &queries[0];
        assert_eq!(first.signal, Signal::Log);
        assert_eq!(first.service_ids, Some(vec![SERVICE.to_string()]));
        assert_eq!(
            first.pinned.get("severityText"),
            Some(&vec!["Error".to_string(), "Fatal".to_string()])
        );
        assert_eq!(
            first.pinned.get("attributes.env"),
            Some(&vec!["prod".to_string()])
        );
        assert!(!first.pinned.contains_key("attributes.user.email"));
        let uses: Vec<(FieldPart, Option<&str>, FieldUse)> = first
            .references
            .iter()
            .map(|r| (r.part, r.key.as_deref(), r.field_use))
            .collect();
        assert!(uses.contains(&(FieldPart::Attributes, Some("env"), FieldUse::Filter)));
        assert!(uses.contains(&(FieldPart::Attributes, Some("user.email"), FieldUse::Search)));
        assert!(uses.contains(&(FieldPart::Body, None, FieldUse::Search)));
        assert!(uses.contains(&(FieldPart::Attributes, Some("host.name"), FieldUse::GroupBy)));
        assert_eq!(
            queries[1].pinned.get("attributes.state"),
            Some(&vec!["ok".to_string()])
        );

        // Kept as text, an exceptions step reads both the spans and the logs it comes from.
        let exceptions = Value::String(
            steps("exceptionMonitor", json!({ "message": "NullPointer" })).to_string(),
        );
        let queries = find_monitor_telemetry_queries(&exceptions);
        assert_eq!(
            queries.iter().map(|q| q.signal).collect::<Vec<_>>(),
            vec![Signal::Trace, Signal::Log]
        );
        assert_eq!(
            find_monitor_telemetry_queries(&json!("not json")),
            Vec::new()
        );
    }

    #[test]
    fn a_filter_leaves_alone_only_the_queries_it_cannot_match() {
        let row_fields: BTreeSet<&'static str> = ["severityText", "body", "primaryEntityId"]
            .into_iter()
            .collect();
        let errors_of_prod = find_monitor_telemetry_queries(&steps(
            "logMonitor",
            json!({
                "attributes": { "env": "prod" },
                "severityTexts": ["Error"],
                "telemetryServiceIds": [SERVICE],
            }),
        ));
        let reaches = |query: &str| {
            let filter = compile_filter(query, false);
            let reading = DropFilterReading {
                signal: Signal::Log,
                filter: &filter,
                row_fields: &row_fields,
            };
            does_drop_filter_reach_query(&reading, &errors_of_prod[0])
        };
        assert!(!reaches("severityText = 'Debug'"));
        assert!(reaches("severityText = 'Error'"));
        assert!(!reaches("env = 'staging'"));
        assert!(!reaches("attributes.env IN ('dev', 'staging')"));
        assert!(reaches("attributes.env LIKE 'PR%'"));
        assert!(!reaches(&format!("primaryEntityId = '{OTHER}'")));
        assert!(reaches(&format!("primaryEntityId = '{SERVICE}'")));
        // The body is not pinned: not known, so it reaches.
        assert!(reaches("body LIKE 'timeout'"));
        assert!(!reaches("severityText = 'Debug' AND body LIKE 'x'"));
        assert!(reaches("severityText = 'Debug' OR body LIKE 'x'"));
        assert!(!reaches("NOT severityText = 'Error'"));
        // A log filter takes no span.
        let filter = compile_filter("severityText = 'Error'", false);
        let spans = DropFilterReading {
            signal: Signal::Trace,
            filter: &filter,
            row_fields: &row_fields,
        };
        assert!(!does_drop_filter_reach_query(&spans, &errors_of_prod[0]));
    }

    #[test]
    fn a_request_slo_reads_its_services_entry_spans_by_its_filter() {
        let slo = |sli_type: &str, filter: Option<&str>, services: &[&str]| RequestSlo {
            sli_type: sli_type.to_string(),
            request_filter: filter.map(str::to_string),
            service_ids: services.iter().map(|id| (*id).to_string()).collect(),
        };
        let checkout = slo(
            "Request Success",
            Some(r#"@http.route:/checkout* name:"POST /checkout""#),
            &[SERVICE],
        );
        let queries = slo_telemetry_queries(&checkout);
        assert_eq!(queries.len(), 1);
        let query = &queries[0];
        assert_eq!(query.signal, Signal::Trace);
        assert_eq!(query.service_ids, Some(vec![SERVICE.to_string()]));
        assert_eq!(
            query.pinned.get("isEntrySpan"),
            Some(&vec!["true".to_string()])
        );
        assert_eq!(
            query.pinned.get("name"),
            Some(&vec!["POST /checkout".to_string()])
        );
        assert!(!query.pinned.contains_key("attributes.http.route"));
        let reads: Vec<(FieldPart, Option<&str>, FieldUse)> = query
            .references
            .iter()
            .map(|r| (r.part, r.key.as_deref(), r.field_use))
            .collect();
        assert_eq!(
            reads,
            vec![
                (FieldPart::Attributes, Some("http.route"), FieldUse::Search),
                (FieldPart::SpanName, None, FieldUse::Filter),
            ]
        );
        // Another kind of SLO, or one of no service, reads no span.
        assert!(slo_telemetry_queries(&slo("Metric", None, &[SERVICE])).is_empty());
        assert!(slo_telemetry_queries(&slo("Request Latency", None, &[])).is_empty());

        let row_fields: BTreeSet<&'static str> = ["name", "isEntrySpan", "primaryEntityId"]
            .into_iter()
            .collect();
        let reaches = |filter: &str| {
            let filter = ou_telemetry::pipelines::compile_filter(filter, false);
            let reading = DropFilterReading {
                signal: Signal::Trace,
                filter: &filter,
                row_fields: &row_fields,
            };
            does_drop_filter_reach_query(&reading, query)
        };
        assert!(!reaches("name = 'GET /health'"));
        assert!(reaches("name = 'POST /checkout'"));
        assert!(!reaches("isEntrySpan = 'false'"));
    }

    /// What references read, sorted: an attributes map's order is no reader's.
    fn reads_of(references: &[FieldReference]) -> Vec<(Signal, FieldPart, Option<&str>, FieldUse)> {
        let mut reads: Vec<(Signal, FieldPart, Option<&str>, FieldUse)> = references
            .iter()
            .map(|r| (r.signal, r.part, r.key.as_deref(), r.field_use))
            .collect();
        reads.sort_by_key(|read| format!("{read:?}"));
        reads
    }

    fn sorted(
        mut reads: Vec<(Signal, FieldPart, Option<&'static str>, FieldUse)>,
    ) -> Vec<(Signal, FieldPart, Option<&'static str>, FieldUse)> {
        reads.sort_by_key(|read| format!("{read:?}"));
        reads
    }

    #[test]
    fn a_log_recording_rule_reads_its_filters_its_value_and_its_groups() {
        let definition = json!({
            "filter": {
                "telemetryServiceIds": [{ "_type": "ObjectID", "value": SERVICE }, 7],
                "severityTexts": ["Error", 3],
                "body": "payment failed",
                "attributeFilters": [
                    { "key": " env ", "value": "prod" },
                    { "key": "", "value": "x" },
                    "junk",
                ],
            },
            "aggregationType": "Avg",
            "valueAttribute": "latency_ms",
            "groupByAttributes": ["region", 5],
        });
        let references = log_recording_rule_field_references(&definition);
        assert_eq!(
            reads_of(&references),
            sorted(vec![
                (
                    Signal::Log,
                    FieldPart::Attributes,
                    Some("env"),
                    FieldUse::Filter
                ),
                (Signal::Log, FieldPart::Body, None, FieldUse::Search),
                (
                    Signal::Log,
                    FieldPart::Attributes,
                    Some("latency_ms"),
                    FieldUse::Value
                ),
                (
                    Signal::Log,
                    FieldPart::Attributes,
                    Some("region"),
                    FieldUse::GroupBy
                ),
            ])
        );
        assert!(references
            .iter()
            .all(|r| r.service_ids == Some(vec![SERVICE.to_string()])));
        let queries = log_recording_rule_telemetry_queries(&definition);
        assert_eq!(queries.len(), 1);
        assert_eq!(
            queries[0].pinned.get("severityText"),
            Some(&vec!["Error".to_string()])
        );
        assert_eq!(
            queries[0].pinned.get("attributes.env"),
            Some(&vec!["prod".to_string()])
        );
        // A count reads no attribute's value; a definition kept as text is read too.
        let counting =
            json!({ "aggregationType": "Count", "valueAttribute": "latency_ms" }).to_string();
        assert!(log_recording_rule_field_references(&json!(counting)).is_empty());
        assert_eq!(
            log_recording_rule_telemetry_queries(&json!(counting)).len(),
            1
        );
        assert!(log_recording_rule_telemetry_queries(&json!([1])).is_empty());
    }

    #[test]
    fn a_trace_recording_rule_reads_each_source_and_what_it_groups_by() {
        let definition = json!({
            "sources": [
                {
                    "spanKind": "SpanKindServer", "onlyErrors": true, "spanNameRegex": "^GET ",
                    "filterAttributes": [
                        { "key": "http.route", "value": "/checkout" },
                        { "key": "http.route", "value": "/other" },
                        { "key": "tenant", "value": " " },
                    ],
                    "filterAttributeKey": "env", "filterAttributeValue": "prod",
                },
                "junk",
            ],
            "groupByAttribute": "name",
        });
        assert_eq!(
            reads_of(&trace_recording_rule_field_references(&definition)),
            sorted(vec![
                (
                    Signal::Trace,
                    FieldPart::Attributes,
                    Some("env"),
                    FieldUse::Filter
                ),
                (
                    Signal::Trace,
                    FieldPart::Attributes,
                    Some("http.route"),
                    FieldUse::Filter
                ),
                (Signal::Trace, FieldPart::SpanName, None, FieldUse::Search),
                (Signal::Trace, FieldPart::SpanName, None, FieldUse::GroupBy),
            ])
        );
        let queries = trace_recording_rule_telemetry_queries(&definition);
        assert_eq!(queries.len(), 1);
        let query = &queries[0];
        assert_eq!(query.service_ids, None);
        for (field, value) in [
            ("kind", "SpanKindServer"),
            ("statusCode", "2"),
            ("attributes.http.route", "/checkout"),
            ("attributes.env", "prod"),
        ] {
            assert_eq!(
                query.pinned.get(field),
                Some(&vec![value.to_string()]),
                "{field}"
            );
        }
        assert!(!query.pinned.contains_key("attributes.tenant"));
        // A column it groups by is no attribute; another key is.
        let by_status = json!({ "sources": [{}], "groupByAttribute": "statusCode" });
        assert!(trace_recording_rule_field_references(&by_status).is_empty());
        assert_eq!(trace_recording_rule_telemetry_queries(&by_status).len(), 1);
        assert_eq!(
            reads_of(&trace_recording_rule_field_references(
                &json!({ "groupByAttribute": "tenant" })
            )),
            vec![(
                Signal::Trace,
                FieldPart::Attributes,
                Some("tenant"),
                FieldUse::GroupBy
            )]
        );
    }

    #[test]
    fn a_saved_filter_is_read_from_either_shape_it_was_stored_in() {
        assert_eq!(
            read_saved_view_filters(&json!([
                ["a", 1],
                { "0": "b", "1": true },
                { "0": "c", "2": "x" },
                ["", "y"],
                [null, "z"],
                ["d"],
                "junk",
                {},
            ])),
            vec![
                ("a".to_string(), "1".to_string()),
                ("b".to_string(), "true".to_string()),
                ("d".to_string(), String::new()),
            ]
        );
        assert!(read_saved_view_filters(&json!({ "0": ["a", "b"] })).is_empty());
    }

    #[test]
    fn a_logs_saved_view_reads_its_filters_of_its_page_service() {
        let scope = json!(format!("Service:{SERVICE}"));
        let view = json!({
            "attributes": { "user.email": "alice@example.com" },
            "body": "timeout",
            "severityText": "Error",
            "primaryEntityId": [SERVICE, OTHER],
        });
        let references = log_saved_view_field_references(&view, &scope);
        assert_eq!(
            reads_of(&references),
            sorted(vec![
                (
                    Signal::Log,
                    FieldPart::Attributes,
                    Some("user.email"),
                    FieldUse::Filter
                ),
                (Signal::Log, FieldPart::Body, None, FieldUse::Search),
            ])
        );
        // The page's service narrows the two the query names.
        assert!(references
            .iter()
            .all(|r| r.service_ids == Some(vec![SERVICE.to_string()])));
        let queries = log_saved_view_telemetry_queries(&view, &scope);
        assert_eq!(
            queries[0].pinned.get("severityText"),
            Some(&vec!["Error".to_string()])
        );
        assert_eq!(
            queries[0].pinned.get("attributes.user.email"),
            Some(&vec!["alice@example.com".to_string()])
        );
        // A page that is no service's, or a scope that cannot be read, narrows nothing.
        let home = log_saved_view_field_references(&view, &json!("home"));
        assert_eq!(
            home[0].service_ids,
            Some(vec![SERVICE.to_string(), OTHER.to_string()])
        );
        assert_eq!(read_scope_service_ids(&json!("service:%E0%A4%A")), None);
        assert_eq!(read_scope_service_ids(&json!("service:%zz")), None);
        // Two scopes that share none: the first is kept.
        assert_eq!(
            narrower_scope(
                Some(vec![OTHER.to_string()]),
                Some(vec![SERVICE.to_string()])
            ),
            Some(vec![OTHER.to_string()])
        );
    }

    #[test]
    fn a_traces_saved_view_reads_its_facets_and_its_search() {
        let view = json!({
            "filters": [
                ["serviceId", SERVICE],
                ["!serviceId", OTHER],
                { "0": "attributes.http.route", "1": "/checkout" },
                ["!attributes.env", "staging"],
                ["attributeSearches.user.id", "42"],
                ["kind", "server"],
            ],
            "search": "name:\"GET /checkout\" @tenant:acme statusmessage:timeout status:error slow",
        });
        let references = trace_saved_view_field_references(&view);
        assert_eq!(
            reads_of(&references),
            sorted(vec![
                (
                    Signal::Trace,
                    FieldPart::Attributes,
                    Some("env"),
                    FieldUse::Filter
                ),
                (
                    Signal::Trace,
                    FieldPart::Attributes,
                    Some("http.route"),
                    FieldUse::Filter
                ),
                (
                    Signal::Trace,
                    FieldPart::Attributes,
                    Some("user.id"),
                    FieldUse::Filter
                ),
                (Signal::Trace, FieldPart::SpanName, None, FieldUse::Filter),
                (
                    Signal::Trace,
                    FieldPart::Attributes,
                    Some("tenant"),
                    FieldUse::Filter
                ),
                (
                    Signal::Trace,
                    FieldPart::StatusMessage,
                    None,
                    FieldUse::Filter
                ),
                (Signal::Trace, FieldPart::SpanName, None, FieldUse::Search),
            ])
        );
        assert!(references
            .iter()
            .all(|r| r.service_ids == Some(vec![SERVICE.to_string()])));
        let queries = trace_saved_view_telemetry_queries(&view);
        assert_eq!(queries.len(), 1);
        let pinned = &queries[0].pinned;
        assert_eq!(
            pinned.get("attributes.http.route"),
            Some(&vec!["/checkout".to_string()])
        );
        assert_eq!(pinned.get("name"), Some(&vec!["GET /checkout".to_string()]));
        assert_eq!(
            pinned.get("attributes.tenant"),
            Some(&vec!["acme".to_string()])
        );
        // An excluded facet, a searched one, and the explorer's own fields pin nothing.
        for unpinned in [
            "attributes.env",
            "attributes.user.id",
            "statusmessage",
            "status",
        ] {
            assert!(!pinned.contains_key(unpinned), "{unpinned}");
        }
        assert_eq!(queries[0].service_ids, Some(vec![SERVICE.to_string()]));
        // A term with a "-" before it keeps what it is not.
        let negated = trace_saved_view_telemetry_queries(&json!({ "search": "-@tenant:acme" }));
        assert!(negated[0].pinned.is_empty());
    }

    #[test]
    fn an_exceptions_saved_view_reads_spans_events_and_the_logs_they_came_from() {
        let view = json!({
            "filters": [["attributes.user.email", "alice@example.com"], ["serviceId", SERVICE]],
            "search": "type:TypeError checkout @order.id:42",
        });
        let references = exception_saved_view_field_references(&view);
        assert_eq!(
            reads_of(&references),
            sorted(vec![
                (
                    Signal::Trace,
                    FieldPart::Events,
                    Some("user.email"),
                    FieldUse::Filter
                ),
                (
                    Signal::Log,
                    FieldPart::Attributes,
                    Some("user.email"),
                    FieldUse::Filter
                ),
                (Signal::Trace, FieldPart::Events, None, FieldUse::Search),
                (Signal::Log, FieldPart::Body, None, FieldUse::Search),
                (
                    Signal::Trace,
                    FieldPart::Events,
                    Some("order.id"),
                    FieldUse::Filter
                ),
                (
                    Signal::Log,
                    FieldPart::Attributes,
                    Some("order.id"),
                    FieldUse::Filter
                ),
            ])
        );
        let queries = exception_saved_view_telemetry_queries(&view);
        assert_eq!(
            queries.iter().map(|q| q.signal).collect::<Vec<_>>(),
            vec![Signal::Trace, Signal::Log]
        );
        for query in &queries {
            assert!(query.pinned.is_empty());
            assert_eq!(query.service_ids, Some(vec![SERVICE.to_string()]));
            assert_eq!(query.references.len(), 3);
            assert!(query.references.iter().all(|r| r.signal == query.signal));
        }
    }

    #[test]
    fn a_kind_of_several_tables_keeps_what_it_could_read() {
        let reader = |name: &str| Reader {
            id: name.to_lowercase(),
            name: name.to_string(),
            list: Some("logs"),
            widgets: None,
            reads: Vec::new(),
        };
        let kind = merged(vec![
            ReadersOfKind {
                readers: vec![reader("b")],
                hidden_count: 1,
                is_checked: true,
            },
            ReadersOfKind::unchecked(),
            ReadersOfKind {
                readers: vec![reader("A")],
                hidden_count: 2,
                is_checked: true,
            },
        ]);
        assert_eq!(kind.readers, vec![reader("A"), reader("b")]);
        assert_eq!((kind.hidden_count, kind.is_checked), (3, false));
        assert_eq!(
            serde_json::to_value(&kind.readers[0]).ok(),
            Some(json!({ "id": "a", "name": "A", "list": "logs", "reads": [] }))
        );
    }

    /// A dashboard of a log stream, a trace table, a text widget and a variable of an attribute.
    fn a_dashboard() -> Value {
        json!({
            "_type": "DashboardViewConfig",
            "value": {
                "components": [
                    {
                        "componentType": "LogStream", "componentId": "LOGS",
                        "arguments": {
                            "title": "Failed payments", "bodyContains": "timeout",
                            "attributeFilterQuery": "@user.email:alice* severity:error env:prod",
                            "severityFilters": ["Error"],
                        },
                    },
                    {
                        "componentType": "TraceTable",
                        "arguments": "{\"tableTitle\":\"Checkout\",\"attributeFilters\":\"http.route=/checkout; env = prod; =x; bare\",\"groupByAttribute\":\"name\"}",
                    },
                    { "componentType": "Text", "arguments": { "text": "hello" } },
                ],
                "variables": [
                    { "type": "Telemetry Attribute", "attributeKey": " tenant " },
                    { "type": "Custom", "attributeKey": "region" },
                ],
            },
        })
    }

    #[test]
    fn a_dashboard_reads_its_log_and_trace_widgets_and_its_variables() {
        let readings = dashboard_readings(&json!(a_dashboard().to_string()));
        let widgets: Vec<&ReaderWidget> = readings.widgets.iter().map(|w| &w.widget).collect();
        assert_eq!(
            widgets,
            vec![
                &ReaderWidget {
                    id: "logs".to_string(),
                    title: "Failed payments".to_string(),
                    widget_type: "LogStream".to_string(),
                },
                &ReaderWidget {
                    id: "00000000-0000-4000-8000-000000000001".to_string(),
                    title: "Checkout".to_string(),
                    widget_type: "TraceTable".to_string(),
                },
            ]
        );
        // The search text's attributes, not its columns.
        assert_eq!(
            reads_of(&readings.widgets[0].references),
            sorted(vec![
                (Signal::Log, FieldPart::Body, None, FieldUse::Search),
                (
                    Signal::Log,
                    FieldPart::Attributes,
                    Some("user.email"),
                    FieldUse::Search
                ),
                (
                    Signal::Log,
                    FieldPart::Attributes,
                    Some("env"),
                    FieldUse::Filter
                ),
            ])
        );
        assert_eq!(
            readings.widgets[0].queries[0].pinned.get("severityText"),
            Some(&vec!["Error".to_string()])
        );
        assert_eq!(
            reads_of(&readings.widgets[1].references),
            sorted(vec![
                (
                    Signal::Trace,
                    FieldPart::Attributes,
                    Some("http.route"),
                    FieldUse::Filter
                ),
                (
                    Signal::Trace,
                    FieldPart::Attributes,
                    Some("env"),
                    FieldUse::Filter
                ),
                (Signal::Trace, FieldPart::SpanName, None, FieldUse::GroupBy),
            ])
        );
        // A trace widget's filters pin nothing: the board's variables fill them in.
        assert!(readings.widgets[1].queries[0].pinned.is_empty());
        assert_eq!(
            reads_of(&readings.variables),
            sorted(vec![
                (
                    Signal::Log,
                    FieldPart::Attributes,
                    Some("tenant"),
                    FieldUse::Filter
                ),
                (
                    Signal::Trace,
                    FieldPart::Attributes,
                    Some("tenant"),
                    FieldUse::Filter
                ),
            ])
        );
        assert!(dashboard_readings(&json!("not json")).widgets.is_empty());
    }

    #[test]
    fn two_filters_of_one_key_in_a_log_search_are_both_kept() {
        let both = log_query_attributes("@k:a* @k:*b");
        assert_eq!(both["k"].as_array().map(Vec::len), Some(2), "{both}");
        assert!(is_partial_filter_value(&both["k"]));
        // A text already there, or one added, keeps the first.
        assert_eq!(log_query_attributes("k:v @k:w*"), json!({ "k": "v" }));
        assert_eq!(log_query_attributes("@k:w* k:v")["k"].as_str(), None);
        assert_eq!(
            log_query_attributes("severity:error trace:abc words"),
            Value::Null
        );
        assert_eq!(
            log_query_attributes("@severityText:crit"),
            json!({ "severityText": "Error" })
        );
    }

    #[test]
    fn a_dashboard_names_the_widgets_that_read_what_a_change_takes() {
        let config = a_dashboard();
        let of_env = |reference: &FieldReference| reference.key.as_deref() == Some("env");
        let parts = dashboard_parts(&config, ReaderQuestion::Field(&of_env));
        let reader = as_reader_of_parts(
            "d".to_string(),
            "Board".to_string(),
            &parts,
            ReaderQuestion::Field(&of_env),
        );
        let reader = reader.map(|reader| (reader.widgets, reader.reads));
        let widgets = |ids: &[&str]| {
            dashboard_readings(&config)
                .widgets
                .into_iter()
                .map(|reading| reading.widget)
                .filter(|widget| ids.contains(&widget.widget_type.as_str()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            reader,
            Some((
                Some(widgets(&["LogStream", "TraceTable"])),
                vec![FieldRead {
                    part: FieldPart::Attributes,
                    key: Some("env".to_string()),
                    field_use: FieldUse::Filter,
                }],
            ))
        );
        // A variable reads its attribute outside every widget: the board is named, no widget.
        let of_tenant = |reference: &FieldReference| reference.key.as_deref() == Some("tenant");
        let parts = dashboard_parts(&config, ReaderQuestion::Field(&of_tenant));
        let reader = as_reader_of_parts(
            "d".to_string(),
            "Board".to_string(),
            &parts,
            ReaderQuestion::Field(&of_tenant),
        );
        assert_eq!(reader.map(|reader| reader.widgets), Some(None));
        // Of queries: the widgets whose query is reached, one with no filter too.
        let of_spans = |query: &ReadQuery| query.signal == Signal::Trace;
        let parts = dashboard_parts(&config, ReaderQuestion::Query(&of_spans));
        assert_eq!(parts.len(), 2);
        let reader = as_reader_of_parts(
            "d".to_string(),
            "Board".to_string(),
            &parts,
            ReaderQuestion::Query(&of_spans),
        );
        assert_eq!(
            reader.and_then(|reader| reader.widgets),
            Some(widgets(&["TraceTable"]))
        );
    }

    #[test]
    fn a_reader_says_the_first_few_fields_once() {
        let queries = find_monitor_telemetry_queries(&steps(
            "logMonitor",
            json!({
                "attributes": { "a": "1", "A": "2", "b": "3", "c": "4" },
                "body": "x",
            }),
        ));
        let references: Vec<FieldReference> = queries
            .iter()
            .flat_map(|query| query.references.iter().cloned())
            .collect();
        let ask = |question: ReaderQuestion<'_>| {
            as_reader(
                "id".to_string(),
                "Mine".to_string(),
                &references,
                &queries,
                question,
            )
        };
        let every_query = |_: &ReadQuery| true;
        let reads = ask(ReaderQuestion::Query(&every_query))
            .map(|reader| reader.reads)
            .unwrap_or_default();
        assert_eq!(reads.len(), MAX_READS_PER_READER);
        assert_eq!(
            serde_json::to_value(&reads[0]).ok(),
            Some(json!({ "part": "attributes", "key": "A", "use": "filter" }))
        );
        let no_query = |_: &ReadQuery| false;
        assert!(ask(ReaderQuestion::Query(&no_query)).is_none());

        // Asked of fields, only the fields the change takes are said.
        let of_b = |reference: &FieldReference| reference.key.as_deref() == Some("b");
        assert_eq!(
            ask(ReaderQuestion::Field(&of_b)).map(|reader| reader.reads),
            Some(vec![FieldRead {
                part: FieldPart::Attributes,
                key: Some("b".to_string()),
                field_use: FieldUse::Filter,
            }])
        );
        let no_field = |_: &FieldReference| false;
        assert!(ask(ReaderQuestion::Field(&no_field)).is_none());
    }
}
