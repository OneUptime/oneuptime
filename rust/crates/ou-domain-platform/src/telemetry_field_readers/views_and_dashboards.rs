//! Telemetry field reader discovery for saved views and dashboard widgets.

use super::monitors_and_rules::*;
use super::*;
use crate::drop_filter_impact::Signal;
use crate::slo_request_filter::{
    parse_search_query, predicate_to_wire_value, SearchToken, SearchTokenType,
    SLO_REQUEST_FILTER_EXPLORER_FIELDS, SLO_REQUEST_FILTER_NAME_FIELD,
};
use ou_db_pg::{InteractionProps, PgRow, PgService};
use ou_model_hooks::dashboard::{
    dashboard_component_entries, dashboard_component_ids, unwrap_dashboard_view_config,
    with_dashboard_arguments_read,
};
use ou_telemetry::pipelines::normalize_log_severity;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};

// ============================================================================
// Saved views
// ============================================================================

/// The scope of a saved view saved on a service's page (`SERVICE_SCOPE_PREFIX`).
pub(super) const SERVICE_SCOPE_PREFIX: &str = "service:";

/// A facet filter's key on an attribute, as the explorers write it (`ATTRIBUTE_FACET_PREFIXES`):
/// none for a column's.
pub(super) const ATTRIBUTE_FACET_PREFIXES: [&str; 2] = ["attributes.", "attributeSearches."];
pub(super) const SERVICE_FACET_KEYS: [&str; 2] = ["primaryEntityId", "serviceId"];
pub(super) const EXCLUDE_FACET_PREFIX: char = '!';

/// The Exceptions list's own search fields, which are no attribute (`EXCEPTION_SEARCH_FIELDS`).
pub(super) const EXCEPTION_SEARCH_FIELDS: [&str; 8] = [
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
pub(super) fn decode_uri_component(text: &str) -> Option<String> {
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
pub(super) fn read_scope_service_ids(scope: &Value) -> Option<Vec<String>> {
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
pub(super) fn narrower_scope(
    first: Option<Vec<String>>,
    second: Option<Vec<String>>,
) -> Option<Vec<String>> {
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
pub(super) fn filter_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

/// A list as stored, or the numbered object an older serializer left of one
/// (`readLegacySerializedArray`).
pub(super) fn legacy_serialized_array(value: &Value) -> Option<Vec<Value>> {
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
pub(super) fn read_saved_view_filters(saved: &Value) -> Vec<(String, String)> {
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
pub(super) fn facet_key(raw_key: &str) -> (bool, &str) {
    match raw_key.strip_prefix(EXCLUDE_FACET_PREFIX) {
        Some(key) => (true, key),
        None => (false, raw_key),
    }
}

/// The attribute a facet's key is of, with the prefix it is written with.
pub(super) fn facet_attribute(key: &str) -> Option<(&'static str, String)> {
    let prefix = ATTRIBUTE_FACET_PREFIXES
        .into_iter()
        .find(|prefix| key.starts_with(prefix))?;
    let attribute = key[prefix.len()..].trim().to_string();
    (!attribute.is_empty()).then_some((prefix, attribute))
}

/// A Traces or Exceptions view's facets (`readSavedViewFacets`): the services it names and its
/// attribute filters, in the order they were added.
pub(super) struct SavedViewFacets {
    pub(super) service_ids: Option<Vec<String>>,
    pub(super) attributes: Vec<(String, Vec<String>)>,
}

impl SavedViewFacets {
    pub(super) fn read(filters: &Value) -> Self {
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
    pub(super) fn attributes_map(&self) -> Value {
        Value::Object(
            self.attributes
                .iter()
                .map(|(key, values)| (key.clone(), json!(values)))
                .collect(),
        )
    }
}

/// A Logs saved view's services: those its query names, narrowed by the page it was saved on.
pub(super) fn log_view_services(query: &Map<String, Value>, scope: &Value) -> Option<Vec<String>> {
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
pub(super) fn view_search(
    state: &Map<String, Value>,
    known_field_keys: &[&str],
) -> Vec<SearchToken> {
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
pub(super) fn pinned_facet_attributes(filters: &Value) -> BTreeMap<String, Vec<String>> {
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
pub(super) fn exception_references(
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

pub(super) fn walk_log_saved_view(row: &PgRow) -> Walked {
    let query = row.get("query").unwrap_or(&Value::Null);
    let scope = row.get("scope").unwrap_or(&Value::Null);
    (
        log_saved_view_field_references(query, scope),
        log_saved_view_telemetry_queries(query, scope),
    )
}

pub(super) fn walk_trace_saved_view(row: &PgRow) -> Walked {
    let query = row.get("query").unwrap_or(&Value::Null);
    (
        trace_saved_view_field_references(query),
        trace_saved_view_telemetry_queries(query),
    )
}

pub(super) fn walk_exception_saved_view(row: &PgRow) -> Walked {
    let query = row.get("query").unwrap_or(&Value::Null);
    (
        exception_saved_view_field_references(query),
        exception_saved_view_telemetry_queries(query),
    )
}

/// The saved view tables, in the order Node reads them.
pub(super) const SAVED_VIEW_TABLES: [KindTable; 3] = [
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
pub(super) const WIDGET_TITLE_ARGUMENTS: [&str; 5] = [
    "title",
    "chartTitle",
    "widgetTitle",
    "tableTitle",
    "gaugeTitle",
];

/// The longest widget title an answer says, in characters (`MAX_WIDGET_TITLE_LENGTH`).
pub(super) const MAX_WIDGET_TITLE_LENGTH: usize = 200;

/// A dashboard variable that lists one attribute's values (`DashboardVariableType.TelemetryAttribute`).
pub(super) const TELEMETRY_ATTRIBUTE_VARIABLE: &str = "Telemetry Attribute";

/// The log search bar's field names, and the column each is (`LOG_FIELD_ALIASES`).
pub(super) const LOG_FIELD_ALIASES: [(&str, &str); 13] = [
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
pub(super) const LOG_TOP_LEVEL_FIELDS: [&str; 5] = [
    "severityText",
    "primaryEntityId",
    "traceId",
    "spanId",
    "body",
];

/// Two filters on one key of a log search, both kept (`assign`): a text already there, or a text
/// added, keeps the first.
pub(super) fn assign_filter(target: &mut Map<String, Value>, key: &str, value: Value) {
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
pub(super) fn trace_widget_filters(value: &Value) -> Value {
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
pub(super) fn log_widget_filters(arguments: &Map<String, Value>) -> Value {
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
pub(super) fn widget_references(
    widget_type: &str,
    arguments: &Map<String, Value>,
) -> Vec<FieldReference> {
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
pub(super) fn widget_severities(arguments: &Map<String, Value>) -> Option<Vec<String>> {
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
pub(super) fn widget_queries(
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
pub(super) fn variable_references(config: &Map<String, Value>) -> Vec<FieldReference> {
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
pub(super) fn dashboard_parts(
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
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor, UserType};
    use serde_json::json;
    use std::sync::Arc;
    use uuid::Uuid;

    #[tokio::test]
    async fn saved_view_and_dashboard_readers_find_fields_and_respect_rbac_in_live_pg(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let project_id = Uuid::new_v4();
        let log_view_id = Uuid::new_v4();
        let trace_view_id = Uuid::new_v4();
        let exc_view_id = Uuid::new_v4();
        let dash_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'Field Readers Test', $2, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("fr-proj-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "LogSavedView" ("_id", "version", "projectId", "name", "columns", "pageSize", "isDefault", "query", "scope", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Errors with Email', '[]'::jsonb, 50, false, $3, '{}'::jsonb, NOW(), NOW())"#,
        )
        .bind(log_view_id)
        .bind(project_id)
        .bind(json!({
            "attributes": { "user.email": "alice@example.com", "http.path": "*checkout*" },
            "body": "email"
        }))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "TraceSavedView" ("_id", "version", "projectId", "name", "isDefault", "query", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Slow Spans', false, $3, NOW(), NOW())"#,
        )
        .bind(trace_view_id)
        .bind(project_id)
        .bind(json!({
            "attributes": { "user.email": { "_type": "EqualTo", "value": "bob@example.com" } }
        }))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "ExceptionSavedView" ("_id", "version", "projectId", "name", "isDefault", "query", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Auth Crashes', false, $3, NOW(), NOW())"#,
        )
        .bind(exc_view_id)
        .bind(project_id)
        .bind(json!({ "message": "token" }))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "Dashboard" ("_id", "version", "projectId", "name", "slug", "dashboardViewConfig", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Telemetry Ops', $3, $4, NOW(), NOW())"#,
        )
        .bind(dash_id)
        .bind(project_id)
        .bind(format!("fr-dash-{}", dash_id.simple()))
        .bind(json!({
            "variables": [{
                "id": "v1",
                "name": "email",
                "type": "Telemetry Attribute",
                "attributeKey": "user.email",
                "telemetryType": "Log"
            }],
            "components": [{
                "id": "c1",
                "componentType": "Log",
                "arguments": {
                    "title": "Recent Logs",
                    "logQuery": { "attributes": { "user.email": "alice@example.com" } }
                }
            }]
        }))
        .execute(&pool)
        .await?;

        // Test pinning & partial-filter utilities in parent module
        let mut pinned = BTreeMap::new();
        pin(
            &mut pinned,
            "env",
            Some(vec!["prod".into(), "stage".into()]),
        );
        pin(&mut pinned, "env", Some(vec!["prod".into()]));
        assert_eq!(pinned.get("env"), Some(&vec!["prod".to_string()]));
        pin_attributes(&mut pinned, &json!({ "region": "us-east-1", " ": "skip" }));
        assert_eq!(
            pinned.get(&format!("{PINNED_ATTRIBUTE_PREFIX}region")),
            Some(&vec!["us-east-1".to_string()])
        );
        assert!(is_partial_filter_value(&json!("*secret*")));
        assert!(is_partial_filter_value(
            &json!({ "_type": "Search", "value": "abc" })
        ));
        assert!(!is_partial_filter_value(&json!("exact")));
        assert_eq!(
            read_text_list(&json!(["INFO", "ERROR"])),
            Some(vec!["INFO".to_string(), "ERROR".to_string()])
        );

        let root_props = InteractionProps::root();
        let pid_str = project_id.to_string();
        let matcher = |reference: &FieldReference| {
            reference.signal == Signal::Log
                && reference.part == FieldPart::Attributes
                && reference.key.as_deref() == Some("user.email")
        };
        let q = ReaderQuestion::Field(&matcher);

        let sv_readers = saved_view_readers(&service, &root_props, &pid_str, q).await;
        assert!(sv_readers.is_checked);
        assert_eq!(sv_readers.readers.len(), 1);
        assert_eq!(sv_readers.readers[0].name, "Errors with Email");

        let dash_res = dashboard_readers(&service, &root_props, &pid_str, q).await;
        assert!(dash_res.is_checked);
        assert_eq!(dash_res.readers.len(), 1);
        assert_eq!(dash_res.readers[0].name, "Telemetry Ops");

        // Restricted user without read permission gets hidden_count instead of names!
        let restricted = InteractionProps {
            tenant_id: Some(pid_str.clone()),
            user_id: Some(Uuid::new_v4().to_string()),
            user_type: UserType::User,
            ..Default::default()
        };
        let hidden_dash = dashboard_readers(&service, &restricted, &pid_str, q).await;
        assert!(hidden_dash.readers.is_empty());
        assert_eq!(hidden_dash.hidden_count, 1);

        // Cleanup
        let _ = sqlx::query(r#"DELETE FROM "Dashboard" WHERE "_id" = $1"#)
            .bind(dash_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "ExceptionSavedView" WHERE "_id" = $1"#)
            .bind(exc_view_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "TraceSavedView" WHERE "_id" = $1"#)
            .bind(trace_view_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "LogSavedView" WHERE "_id" = $1"#)
            .bind(log_view_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "Project" WHERE "_id" = $1"#)
            .bind(project_id)
            .execute(&pool)
            .await;
        Ok(())
    }
}
