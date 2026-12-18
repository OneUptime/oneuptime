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
//! Walked here so far: monitors (their Logs, Traces and Exceptions steps) and request SLOs (their
//! services' entry spans, by their request filters). Dashboards, saved views and recording rules
//! are not walked yet (#14411): their kinds are answered as not checked.
//!
//! Every walker reads its query as it is stored, defensively - JSON a person or the API wrote, an
//! older shape, a value of the wrong type - and never fails: a part it cannot read is left out,
//! not guessed. (Attributes are read in the order of their keys, where Node read them in the order
//! they were written: the first few a reader is said to read may differ, never whether it reads.)

use crate::drop_filter_impact::Signal;
use crate::slo_request_filter::{
    parse_slo_request_filter, SearchValueOperator, SearchValuePredicate,
};
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService};
use ou_telemetry::pipelines::{CompiledFilter, FilterComparison, FilterOp};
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
    /// What of the field it reads: the first few, each once.
    pub reads: Vec<FieldRead>,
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

/// A record as a reader of what is asked about (`asReader`): what of it reads what the change
/// takes, the first few, each once - or `None` when nothing of it does. `references` are every
/// field the record reads, `queries` the queries it keeps records by.
fn as_reader(
    id: String,
    name: String,
    references: &[FieldReference],
    queries: &[ReadQuery],
    question: ReaderQuestion<'_>,
) -> Option<Reader> {
    let reading = reading_of(references, queries, question)?;
    let mut seen: HashSet<String> = HashSet::new();
    let mut reads: Vec<FieldRead> = Vec::new();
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
    reads.truncate(MAX_READS_PER_READER);
    Some(Reader { id, name, reads })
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
    // By name, as `localeCompare` orders them: without regard to case first.
    readers.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    ReadersOfKind {
        readers,
        hidden_count,
        is_checked: true,
    }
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
