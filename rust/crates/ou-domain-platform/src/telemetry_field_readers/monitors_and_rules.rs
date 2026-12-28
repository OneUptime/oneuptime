//! Telemetry field reader discovery for monitors, SLOs, and recording rules.

use super::*;
use crate::drop_filter_impact::Signal;
use crate::slo_request_filter::{
    parse_slo_request_filter, SearchValueOperator, SearchValuePredicate,
};
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService};
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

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
pub(super) struct ReadingPart {
    pub(super) references: Vec<FieldReference>,
    pub(super) queries: Vec<ReadQuery>,
    pub(super) widget: Option<ReaderWidget>,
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
pub(super) fn reading_of<'r>(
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
pub(super) fn as_reader(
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
pub(super) fn as_reader_of_parts(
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
pub(super) const fn is_permission_refusal(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_) | DbError::NotAuthenticated(_) | DbError::PaymentRequired(_)
    )
}

pub(super) fn id_of(row: &PgRow) -> Option<String> {
    row.get("_id")
        .and_then(Value::as_str)
        .map(|id| id.trim().to_lowercase())
        .filter(|id| !id.is_empty())
}

pub(super) fn selecting(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect()
}

/// The records of one table that a change reaches, named where the person asking may read them
/// and counted where they may not (`findReaders`, `findVisibleIds`). A table whose records the
/// person may not read at all names none of them; one that could not be asked is unchecked.
pub(super) async fn named_or_counted(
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
pub(super) fn sort_by_name(readers: &mut [Reader]) {
    readers.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// A kind read from several tables (`findReaders`): what the tables it could read found, by name,
/// and unchecked when one of them could not be read.
pub(super) fn merged(groups: Vec<ReadersOfKind>) -> ReadersOfKind {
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
pub(super) async fn read_project_rows(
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
pub(super) type Walked = (Vec<FieldReference>, Vec<ReadQuery>);

/// One table of a kind of reader, and how its records are walked.
pub(super) struct KindTable {
    /// The table.
    pub(super) name: &'static str,
    /// The columns its walk reads.
    pub(super) columns: &'static [&'static str],
    /// The list its records are in (`TelemetryFieldReaderList`).
    pub(super) list: &'static str,
    /// What a record reads.
    pub(super) walk: fn(&PgRow) -> Walked,
}

/// The records of one table that a change reaches, each walked into the fields it reads and the
/// queries it keeps records by: named where the person asking may read them, counted where they
/// may not.
pub(super) async fn table_readers(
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
pub(super) const REQUEST_SLI_TYPES: [&str; 2] = ["Request Success", "Request Latency"];

/// The search operators that look for part of a value, not the value.
pub(super) const PARTIAL_SEARCH_OPERATORS: [SearchValueOperator; 6] = [
    SearchValueOperator::Contains,
    SearchValueOperator::NotContains,
    SearchValueOperator::StartsWith,
    SearchValueOperator::EndsWith,
    SearchValueOperator::Wildcard,
    SearchValueOperator::NotWildcard,
];

/// The texts a parsed search term looks for (`predicateTexts`).
pub(super) fn predicate_texts(predicate: &SearchValuePredicate) -> Vec<String> {
    let mut values = vec![Value::String(predicate.value.clone())];
    values.extend(predicate.values.iter().cloned().map(Value::String));
    read_filter_texts(&Value::Array(values))
}

/// How a parsed search term reads its field: a search for part of a value, or a filter
/// (`useOfPredicate`).
pub(super) fn use_of_predicate(predicate: &SearchValuePredicate) -> FieldUse {
    if PARTIAL_SEARCH_OPERATORS.contains(&predicate.operator) {
        FieldUse::Search
    } else {
        FieldUse::Filter
    }
}

/// What a search term keeps records by exactly: `Equals` and `In`, else nothing
/// (`pinnedOfPredicate`).
pub(super) fn pinned_of_predicate(predicate: &SearchValuePredicate) -> Option<Vec<String>> {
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
pub(super) type SloRow = (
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
pub(super) const COUNT_AGGREGATION: &str = "Count";

/// A text a definition holds (`readText` of the recording rule types): a text, or a finite
/// number's; `""` for anything else.
pub(super) fn definition_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

/// A log recording rule's definition, as `LogRecordingRuleDefinitionUtil.fromJSON` reads it: none
/// for one that is no object.
pub(super) struct LogRecordingRuleDefinition {
    /// The services whose logs it reads, as stored.
    pub(super) telemetry_service_ids: Value,
    /// The severities it reads; none for every severity.
    pub(super) severity_texts: Option<Vec<String>>,
    /// The text a log's body must contain.
    pub(super) body: Value,
    /// Its attribute equality filters, as `(key, value)` rows.
    pub(super) attribute_filters: Vec<(String, String)>,
    /// How it aggregates, as stored.
    pub(super) aggregation_type: Value,
    /// The attribute whose values it aggregates.
    pub(super) value_attribute: Value,
    /// The attributes it groups by.
    pub(super) group_by_attributes: Vec<Value>,
}

pub(super) fn read_log_recording_rule(definition: &Value) -> Option<LogRecordingRuleDefinition> {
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
pub(super) fn log_rule_attributes(rule: &LogRecordingRuleDefinition) -> Value {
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
pub(super) const SPAN_COLUMN_GROUP_BYS: [&str; 4] =
    ["primaryentityid", "statuscode", "kind", "status"];

/// A group-by of spans: the span's name, a column, or an attribute (`spanGroupByReferences`).
pub(super) fn span_group_by_references(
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
pub(super) fn trace_source_attributes(source: &Map<String, Value>) -> Value {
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
pub(super) fn trace_rule_sources(stored: &Value) -> Vec<&Map<String, Value>> {
    stored
        .get("sources")
        .and_then(Value::as_array)
        .map(|sources| sources.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

/// What one source of a trace recording rule reads: its attribute filters and span name pattern,
/// of every service.
pub(super) fn trace_source_references(source: &Map<String, Value>) -> Vec<FieldReference> {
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

pub(super) fn walk_log_recording_rule(row: &PgRow) -> Walked {
    let definition = row.get("definition").unwrap_or(&Value::Null);
    (
        log_recording_rule_field_references(definition),
        log_recording_rule_telemetry_queries(definition),
    )
}

pub(super) fn walk_trace_recording_rule(row: &PgRow) -> Walked {
    let definition = row.get("definition").unwrap_or(&Value::Null);
    (
        trace_recording_rule_field_references(definition),
        trace_recording_rule_telemetry_queries(definition),
    )
}

/// The recording rule tables, in the order Node reads them.
pub(super) const RECORDING_RULE_TABLES: [KindTable; 2] = [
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

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::props::{PlanType, UserPermission, UserTenantAccessPermission};
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    #[tokio::test]
    async fn live_pg_monitor_slo_and_recording_rule_readers_name_visible_and_count_hidden(
    ) -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let project_id = Uuid::new_v4();
        let svc_id = Uuid::new_v4();
        let ms_id = Uuid::new_v4();
        let mon_id = Uuid::new_v4();
        let slo_id = Uuid::new_v4();
        let log_rule_id = Uuid::new_v4();
        let trace_rule_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Tfr Co', $2)"#,
        )
        .bind(project_id)
        .bind(format!("tfr-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'Checkout', 'checkout')"#,
        )
        .bind(svc_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority")
               VALUES ($1, 1, $2, 'Up', 'up', '#00ff00', TRUE, 1)"#,
        )
        .bind(ms_id)
        .bind(project_id)
        .execute(&pool)
        .await?;

        // 1. Logs Monitor reading log attribute `user.email`
        let monitor_steps = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [{
                    "_type": "MonitorStep",
                    "value": {
                        "logMonitor": {
                            "telemetryServiceIds": [svc_id.to_string()],
                            "bodyContains": "error",
                            "attributes": { "user.email": "alice@acme.test" }
                        }
                    }
                }]
            }
        });
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
               VALUES ($1, 1, $2, 'Email Log Monitor', 'email-log-mon', 'Logs', $3, $4)"#,
        )
        .bind(mon_id)
        .bind(project_id)
        .bind(ms_id)
        .bind(&monitor_steps)
        .execute(&pool)
        .await?;

        // 2. Request Latency SLO reading span attribute `@user.email:alice*`
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjective"
                 ("_id", "version", "projectId", "name", "slug", "sliType", "requestFilter",
                  "targetPercentage", "windowType", "windowDays", "multiMonitorMode", "sloStatus",
                  "isEnabled", "isArchived", "atRiskThresholdPercentage", "deploymentsAllowed")
               VALUES ($1, 1, $2, 'Checkout Latency', 'checkout-lat', 'Request Latency',
                       '@user.email:alice*', 99.5, 'Rolling', 30, 'AnyDown', 'Healthy',
                       TRUE, FALSE, 25.0, TRUE)"#,
        )
        .bind(slo_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjectiveService" ("serviceLevelObjectiveId", "serviceId")
               VALUES ($1, $2)"#,
        )
        .bind(slo_id)
        .bind(svc_id)
        .execute(&pool)
        .await?;

        // 3. Log & Trace recording rules reading `user.email`
        sqlx::query(
            r#"INSERT INTO "LogRecordingRule" ("_id", "version", "projectId", "name", "outputMetricName", "isEnabled", "definition")
               VALUES ($1, 1, $2, 'Log Email Count', 'log_email_cnt', TRUE, $3)"#,
        )
        .bind(log_rule_id)
        .bind(project_id)
        .bind(json!({
            "filter": {
                "serviceIds": [svc_id.to_string()],
                "attributes": [{ "key": "user.email", "value": "alice@acme.test" }]
            },
            "aggregationType": "Count",
            "groupByAttributes": ["user.email"]
        }))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TraceRecordingRule" ("_id", "version", "projectId", "name", "outputMetricName", "isEnabled", "sortOrder", "definition")
               VALUES ($1, 1, $2, 'Trace Email Count', 'trace_email_cnt', TRUE, 1, $3)"#,
        )
        .bind(trace_rule_id)
        .bind(project_id)
        .bind(json!({
            "sources": [{
                "spanKind": "SPAN_KIND_SERVER",
                "onlyErrors": true,
                "attributes": [{ "key": "user.email", "value": "alice@acme.test" }]
            }],
            "groupByAttribute": "user.email"
        }))
        .execute(&pool)
        .await?;

        let proj_str = project_id.to_string();
        let field_q =
            ReaderQuestion::Field(&|r: &FieldReference| r.key.as_deref() == Some("user.email"));
        let query_q = ReaderQuestion::Query(&|_q: &ReadQuery| true);
        assert!(format!("{field_q:?}").contains("Field"));
        assert!(format!("{query_q:?}").contains("Query"));
        assert!(is_permission_refusal(&DbError::NotAuthorized("no".into())));
        assert!(!is_permission_refusal(&DbError::Database("err".into())));

        // Owner sees every reader by name
        let mut owner =
            InteractionProps::for_user(Uuid::new_v4().to_string(), Some(proj_str.clone()));
        owner.current_plan = Some(PlanType::Enterprise);
        owner.user_tenant_access_permission.insert(
            proj_str.clone(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        // Restricted caller with no permissions gets hidden_count instead of names!
        let mut restricted =
            InteractionProps::for_user(Uuid::new_v4().to_string(), Some(proj_str.clone()));
        restricted.current_plan = Some(PlanType::Enterprise);
        restricted.user_tenant_access_permission.insert(
            proj_str.clone(),
            UserTenantAccessPermission {
                permissions: Vec::new(),
                is_sso_sign_in_awaited: false,
            },
        );

        let mons_owner = monitor_readers(&service, &owner, &proj_str, field_q).await;
        assert!(mons_owner.is_checked);
        assert_eq!(mons_owner.readers.len(), 1);
        assert_eq!(mons_owner.hidden_count, 0);
        let mons_hidden = monitor_readers(&service, &restricted, &proj_str, query_q).await;
        assert!(mons_hidden.is_checked);
        assert!(mons_hidden.readers.is_empty());
        assert_eq!(mons_hidden.hidden_count, 1);

        let slos_owner = slo_readers(&pool, &service, &owner, &proj_str, field_q).await;
        assert!(slos_owner.is_checked);
        assert_eq!(slos_owner.readers.len(), 1);
        assert!(
            !slo_readers(&pool, &service, &owner, "not-a-uuid", field_q)
                .await
                .is_checked
        );

        let rules_owner = recording_rule_readers(&service, &owner, &proj_str, field_q).await;
        assert!(rules_owner.is_checked);
        assert_eq!(rules_owner.readers.len(), 2);
        let rules_q = recording_rule_readers(&service, &restricted, &proj_str, query_q).await;
        assert!(rules_q.is_checked);
        assert_eq!(rules_q.hidden_count, 2);

        // Unknown table returns unchecked
        let unk = named_or_counted(&service, &owner, &proj_str, "NoSuchTable", Vec::new()).await;
        assert!(!unk.is_checked);
        Ok(())
    }
}
