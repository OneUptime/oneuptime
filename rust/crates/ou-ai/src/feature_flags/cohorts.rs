//! Each flag's cohorts, read from a project's telemetry
//! (`Common/Server/Utils/Telemetry/FeatureFlagCohortAnalyzer.ts`, #13214): the spans that carry
//! a flag in their attributes or in a `feature_flag` event, the exceptions that do (each crash
//! once), and the finalized RUM sessions, each read held to a row cap and 20 seconds; then the
//! variants of each flag of each service compared ([`compare_variants`]).
//!
//! These are raw reads of the project: who asks holds them to the services its reader may read
//! ([`Request::spans`], [`Request::rum`]) - the MCP tool to its caller's, AI Insights to none
//! but the project, as Node's detector asked.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, granules_with_any_attribute_key, ChParamType, ClickHouseClient,
    ClickHouseError, ParamOptions, QuerySettings, Statement,
};
use ou_model_hooks::js::trim as js_trim;
use ou_sandbox::js::value::{number_to_js_string, string_to_number};
use serde_json::{Map, Value};

use super::attributes::{
    compare_ascii, compare_variants, evaluations_in_attributes, evaluations_in_span,
    latency_percentile_ms, CompareInput, Comparison, Evaluation, VariantMetrics, Verdict,
    FEATURE_FLAGS_MAP_ATTRIBUTE, FEATURE_FLAG_CLICKHOUSE_ATTRIBUTE_KEYS,
    FEATURE_FLAG_KEY_ATTRIBUTE,
};

const MAX_SPAN_ROWS: u64 = 20_000;
const MAX_EXCEPTION_ROWS: u64 = 20_000;
const MAX_RUM_SESSION_ROWS: u64 = 10_000;
const MAX_COHORT_GROUPS: usize = 100;
const MAX_VARIANTS_PER_FLAG: usize = 25;
const QUERY_TIMEOUT_SECONDS: u32 = 20;
/// A span's status when it failed (`SpanStatus.Error`).
const SPAN_STATUS_ERROR: f64 = 2.0;

/// The services a read is narrowed to (`TelemetryServiceFilter`): those it keeps, when it names
/// any, and those it leaves out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServiceFilter {
    /// The resources kept; none for every one of the project.
    pub service_ids: Option<Vec<String>>,
    /// The resources left out.
    pub excluded_service_ids: Option<Vec<String>>,
}

impl ServiceFilter {
    /// Every service of the project.
    pub fn every_service() -> Self {
        Self::default()
    }

    /// ` AND column IN (...)` and ` AND column NOT IN (...)` of the lists that hold any
    /// (`TelemetryReadScopeUtil.appendServiceFilter`).
    fn append_to_statement(&self, statement: &mut Statement, column: &str) {
        if let Some(ids) = self.service_ids.as_ref().filter(|ids| !ids.is_empty()) {
            statement.push_sql(" AND ");
            statement.push_identifier(column);
            statement.push_sql(" IN ");
            statement.push_text_array_param(ids, ParamOptions::plain());
        }
        if let Some(excluded) = self
            .excluded_service_ids
            .as_ref()
            .filter(|ids| !ids.is_empty())
        {
            statement.push_sql(" AND ");
            statement.push_identifier(column);
            statement.push_sql(" NOT IN ");
            statement.push_text_array_param(excluded, ParamOptions::plain());
        }
    }
}

/// What is analyzed (`FeatureFlagCohortAnalysisRequest`).
#[derive(Debug, Clone)]
pub struct Request<'a> {
    pub project_id: &'a str,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    /// The services whose spans and exceptions are read.
    pub spans: ServiceFilter,
    /// The RUM applications whose sessions are read; none when the caller may read none.
    pub rum: Option<ServiceFilter>,
    /// The one flag asked about, exactly as it is written.
    pub flag_key: Option<&'a str>,
}

impl Request<'_> {
    /// What a read of `filter`'s services is narrowed to, at most `limit` rows of them.
    fn params<'b>(&'b self, filter: &'b ServiceFilter, limit: u64) -> ReadParams<'b> {
        ReadParams {
            project_id: self.project_id,
            start: self.start,
            end: self.end,
            filter,
            flag_key: self.flag_key.map(js_trim).filter(|key| !key.is_empty()),
            limit,
        }
    }
}

/// What one read is narrowed to (`FeatureFlagReadParams`).
#[derive(Debug, Clone, Copy)]
struct ReadParams<'a> {
    project_id: &'a str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    filter: &'a ServiceFilter,
    flag_key: Option<&'a str>,
    limit: u64,
}

/// A span that carries a flag (`FeatureFlagSpanRow`).
#[derive(Debug, Clone)]
struct SpanRow {
    trace_id: Option<String>,
    span_id: Option<String>,
    primary_entity_id: String,
    status_code: f64,
    duration_unix_nano: f64,
    has_exception: bool,
    attributes: Value,
    events: Value,
}

/// An exception that carries a flag (`FeatureFlagExceptionRow`).
#[derive(Debug, Clone)]
struct ExceptionRow {
    primary_entity_id: String,
    trace_id: Option<String>,
    span_id: Option<String>,
    attributes: Value,
}

/// A finalized RUM session that carries a flag (`FeatureFlagRumSessionRow`).
#[derive(Debug, Clone)]
struct RumSessionRow {
    primary_entity_id: String,
    error_count: f64,
    attributes: Value,
}

/// `String(value)` when JavaScript reads it as true: a value, as text.
fn text_of(row: &Map<String, Value>, key: &str) -> Option<String> {
    match row.get(key)? {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => number
            .as_f64()
            .filter(|number| *number != 0.0 && !number.is_nan())
            .map(number_to_js_string),
        Value::Bool(true) => Some("true".to_owned()),
        _ => None,
    }
}

/// `toSafeNumber`: a finite number, or the text of one; else 0.
fn safe_number(value: Option<&Value>) -> f64 {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) if !js_trim(text).is_empty() => string_to_number(text),
        _ => 0.0,
    };
    match number.is_finite() {
        true => number,
        false => 0.0,
    }
}

/// `toSafeBoolean`.
fn safe_boolean(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|number| number != 0.0),
        Some(Value::String(text)) => {
            matches!(js_trim(text).to_lowercase().as_str(), "true" | "1")
        }
        _ => false,
    }
}

fn span_row(row: &Map<String, Value>) -> SpanRow {
    SpanRow {
        trace_id: text_of(row, "traceId"),
        span_id: text_of(row, "spanId"),
        primary_entity_id: text_of(row, "primaryEntityId").unwrap_or_default(),
        status_code: safe_number(row.get("statusCode")),
        duration_unix_nano: safe_number(row.get("durationUnixNano")),
        has_exception: safe_boolean(row.get("hasException")),
        attributes: row.get("attributes").cloned().unwrap_or(Value::Null),
        events: row.get("events").cloned().unwrap_or(Value::Null),
    }
}

fn exception_row(row: &Map<String, Value>) -> ExceptionRow {
    ExceptionRow {
        primary_entity_id: text_of(row, "primaryEntityId").unwrap_or_default(),
        trace_id: text_of(row, "traceId"),
        span_id: text_of(row, "spanId"),
        attributes: row.get("attributes").cloned().unwrap_or(Value::Null),
    }
}

fn rum_session_row(row: &Map<String, Value>) -> RumSessionRow {
    RumSessionRow {
        primary_entity_id: text_of(row, "primaryEntityId").unwrap_or_default(),
        error_count: safe_number(row.get("errorCount")),
        attributes: row.get("attributes").cloned().unwrap_or(Value::Null),
    }
}

/// What every read asks of ClickHouse: at most 20 seconds (`getQuerySettings`).
fn settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(QUERY_TIMEOUT_SECONDS),
        ..QuerySettings::default()
    }
}

/// `SELECT columns FROM table WHERE projectId = … AND time between the window's ends`, narrowed to
/// the services the read may see (`appendEntityFilters`).
fn read_of(
    database: &str,
    columns: &str,
    table: &str,
    time_column: &str,
    params: &ReadParams<'_>,
) -> Statement {
    let mut statement = Statement::from_sql(format!("SELECT {columns} FROM "));
    statement.push_identifier(database);
    statement.push_sql(&format!(".{table} WHERE projectId = "));
    statement.push_param(ChParamType::String, params.project_id.to_owned());
    statement.push_sql(&format!(" AND {time_column} >= "));
    statement.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(params.start),
    );
    statement.push_sql(&format!(" AND {time_column} <= "));
    statement.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(params.end),
    );
    statement
}

/// ` AND` the record carries one of the flag attributes: the granules that hold none skipped.
fn push_carries_a_flag(statement: &mut Statement) {
    let keys: Vec<String> = FEATURE_FLAG_CLICKHOUSE_ATTRIBUTE_KEYS
        .iter()
        .map(|key| (*key).to_owned())
        .collect();
    statement.push_sql(" AND ");
    statement.append(&granules_with_any_attribute_key(&keys));
    statement.push_sql(" AND hasAny(mapKeys(attributes), ");
    statement.push_text_array_param(&keys, ParamOptions::plain());
    statement.push_sql(")");
}

/// ` AND` the record's attributes name `flag_key`: as OpenTelemetry's one flag, as a
/// `feature_flags.<key>` attribute, or in the `feature_flags` map.
fn push_names_flag(statement: &mut Statement, flag_key: &str) {
    statement.push_sql(" AND (attributes[");
    statement.push_text_param(FEATURE_FLAG_KEY_ATTRIBUTE, ParamOptions::plain());
    statement.push_sql("] = ");
    statement.push_text_param(flag_key, ParamOptions::plain());
    statement.push_sql(" OR mapContains(attributes, ");
    statement.push_text_param(&format!("feature_flags.{flag_key}"), ParamOptions::plain());
    statement.push_sql(&format!(
        ") OR positionCaseInsensitive(attributes['{FEATURE_FLAGS_MAP_ATTRIBUTE}'], "
    ));
    statement.push_text_param(flag_key, ParamOptions::plain());
    statement.push_sql(") > 0)");
}

const SPAN_COLUMNS: &str =
    "traceId, spanId, primaryEntityId, statusCode, durationUnixNano, hasException, attributes, events";

/// `buildSpanAttributeFeatureFlagStatement`: the spans whose attributes carry a flag.
fn spans_with_flag_attributes(database: &str, params: &ReadParams<'_>) -> Statement {
    let mut statement = read_of(database, SPAN_COLUMNS, "SpanItemV3", "startTime", params);
    params
        .filter
        .append_to_statement(&mut statement, "primaryEntityId");
    push_carries_a_flag(&mut statement);
    if let Some(flag_key) = params.flag_key {
        push_names_flag(&mut statement, flag_key);
    }
    statement.push_sql(&format!(" ORDER BY startTime DESC LIMIT {}", params.limit));
    statement
}

/// `buildSpanEventFeatureFlagStatement`: the spans whose events - JSON text - name a flag.
fn spans_with_flag_events(database: &str, params: &ReadParams<'_>) -> Statement {
    let mut statement = read_of(database, SPAN_COLUMNS, "SpanItemV3", "startTime", params);
    params
        .filter
        .append_to_statement(&mut statement, "primaryEntityId");
    statement.push_sql(" AND length(events) > 2 AND positionCaseInsensitive(events, ");
    statement.push_text_param("feature_flag", ParamOptions::plain());
    statement.push_sql(") > 0");
    if let Some(flag_key) = params.flag_key {
        statement.push_sql(" AND positionCaseInsensitive(events, ");
        statement.push_text_param(flag_key, ParamOptions::plain());
        statement.push_sql(") > 0");
    }
    statement.push_sql(&format!(" ORDER BY startTime DESC LIMIT {}", params.limit));
    statement
}

/// `buildExceptionFeatureFlagStatement`: the occurrences that carry a flag, each crash once
/// (`EXCEPTION_ORIGINALS_SQL`).
fn exceptions_with_flags(database: &str, params: &ReadParams<'_>) -> Statement {
    let mut statement = read_of(
        database,
        "primaryEntityId, traceId, spanId, exceptionType, attributes",
        "ExceptionItemV3",
        "time",
        params,
    );
    statement.push_sql(" AND duplicateOf = ''");
    params
        .filter
        .append_to_statement(&mut statement, "primaryEntityId");
    push_carries_a_flag(&mut statement);
    if let Some(flag_key) = params.flag_key {
        push_names_flag(&mut statement, flag_key);
    }
    statement.push_sql(&format!(" ORDER BY time DESC LIMIT {}", params.limit));
    statement
}

/// `buildRumSessionFeatureFlagStatement`: the finalized sessions that carry a flag, each at its
/// latest version.
fn rum_sessions_with_flags(database: &str, params: &ReadParams<'_>) -> Statement {
    let mut inner = read_of(
        database,
        "projectId, sessionId, primaryEntityId, errorCount, attributes, version",
        "RumSessionV1",
        "startTime",
        params,
    );
    inner.push_sql(" AND isFinalized = 1");
    params
        .filter
        .append_to_statement(&mut inner, "primaryEntityId");
    inner.push_sql(" AND arrayExists(k -> startsWith(k, ");
    inner.push_text_param("feature_flag", ParamOptions::plain());
    inner.push_sql("), attributeKeys) ORDER BY version DESC LIMIT 1 BY projectId, sessionId");
    let mut statement =
        Statement::from_sql("SELECT sessionId, primaryEntityId, errorCount, attributes FROM (");
    statement.append(&inner);
    statement.push_sql(&format!(") LIMIT {}", params.limit));
    statement
}

/// The rows `statement` reads.
async fn rows_of(
    client: &ClickHouseClient,
    statement: &Statement,
) -> Result<Vec<Map<String, Value>>, ClickHouseError> {
    let rows = client
        .query_statement_json_values(statement, &settings())
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| match row {
            Value::Object(row) => Some(row),
            _ => None,
        })
        .collect())
}

/// `deduplicateSpanRows`: a span read by both reads counted once.
fn deduplicate_spans(rows: Vec<SpanRow>) -> Vec<SpanRow> {
    let mut seen = HashSet::new();
    rows.into_iter()
        .filter(|row| match &row.span_id {
            Some(span_id) => seen.insert(format!(
                "{}:{span_id}",
                row.trace_id.as_deref().unwrap_or_default()
            )),
            None => true,
        })
        .collect()
}

/// `readDefaultSpans`: the spans of both reads; one that fails leaves the other's, and only both
/// failing fails.
async fn read_spans(
    client: &ClickHouseClient,
    params: &ReadParams<'_>,
) -> Result<Vec<SpanRow>, ClickHouseError> {
    let database = client.database();
    let (with_attributes, with_events) = (
        spans_with_flag_attributes(database, params),
        spans_with_flag_events(database, params),
    );
    let (by_attributes, by_events) = tokio::join!(
        rows_of(client, &with_attributes),
        rows_of(client, &with_events),
    );
    let rows = match (by_attributes, by_events) {
        (Err(error), Err(_)) => return Err(error),
        (Ok(mut by_attributes), Ok(by_events)) => {
            by_attributes.extend(by_events);
            by_attributes
        }
        (Ok(rows), Err(error)) => {
            tracing::debug!(%error, "spans with feature flag events were not read; reading those with feature flag attributes");
            rows
        }
        (Err(error), Ok(rows)) => {
            tracing::debug!(%error, "spans with feature flag attributes were not read; reading those with feature flag events");
            rows
        }
    };
    Ok(deduplicate_spans(rows.iter().map(span_row).collect()))
}

/// `countSpanExceptionEvents`: how many of a span's events are its exceptions.
fn exception_events(events: &Value) -> usize {
    let parsed;
    let events = match events {
        Value::String(text) => {
            let trimmed = js_trim(text);
            if !trimmed.starts_with('[') {
                return 0;
            }
            match serde_json::from_str::<Value>(trimmed) {
                Ok(value) => {
                    parsed = value;
                    &parsed
                }
                Err(_) => return 0,
            }
        }
        other => other,
    };
    let Some(events) = events.as_array() else {
        return 0;
    };
    events
        .iter()
        .filter(|event| {
            let parsed_event;
            let event = match event {
                Value::String(text) => match serde_json::from_str::<Value>(text) {
                    Ok(value) => {
                        parsed_event = value;
                        &parsed_event
                    }
                    Err(_) => return false,
                },
                other => *other,
            };
            event
                .as_object()
                .and_then(|event| event.get("name"))
                .and_then(Value::as_str)
                .is_some_and(|name| js_trim(name).to_lowercase() == "exception")
        })
        .count()
}

/// What a variant of a flag of a service gathered (`MutableVariantAccumulator`).
#[derive(Debug, Clone, Default)]
struct Accumulator {
    variant: String,
    span_count: u64,
    error_span_count: u64,
    durations_ms: Vec<f64>,
    exception_count: u64,
    attributed_exception_span_ids: HashSet<String>,
    rum_session_count: u64,
    rum_error_session_count: u64,
    sample_trace_id: Option<String>,
    provider_name: Option<String>,
}

/// A flag of a service, and its variants as they were first met (`MutableCohortGroup`).
#[derive(Debug, Clone)]
struct Group {
    service_id: String,
    flag_key: String,
    provider_name: Option<String>,
    variants: Vec<Accumulator>,
}

/// Every flag of every service read, at most [`MAX_COHORT_GROUPS`] of them.
#[derive(Debug, Clone, Default)]
pub struct Cohorts {
    groups: Vec<Group>,
    index: HashMap<(String, String), usize>,
    flag_key: Option<String>,
    /// Whether a flag was left out, as more than [`MAX_COHORT_GROUPS`] were met.
    truncated_flags: bool,
}

impl Cohorts {
    /// The variant `evaluation` names, of its flag of `service_id`; none when it is not the
    /// flag asked about, or there are as many flags or variants as are kept (`getOrCreateVariant`).
    fn variant(&mut self, service_id: &str, evaluation: &Evaluation) -> Option<&mut Accumulator> {
        if self
            .flag_key
            .as_deref()
            .is_some_and(|wanted| wanted != evaluation.flag_key)
        {
            return None;
        }
        let service_id = match js_trim(service_id) {
            "" => "unknown",
            id => id,
        };
        let key = (service_id.to_owned(), evaluation.flag_key.clone());
        let at = match self.index.get(&key) {
            Some(at) => *at,
            None if self.groups.len() >= MAX_COHORT_GROUPS => {
                self.truncated_flags = true;
                return None;
            }
            None => {
                self.groups.push(Group {
                    service_id: service_id.to_owned(),
                    flag_key: evaluation.flag_key.clone(),
                    provider_name: None,
                    variants: Vec::new(),
                });
                self.index.insert(key, self.groups.len() - 1);
                self.groups.len() - 1
            }
        };
        let group = self.groups.get_mut(at)?;
        if group.provider_name.is_none() {
            group.provider_name.clone_from(&evaluation.provider_name);
        }
        match group
            .variants
            .iter()
            .position(|accumulator| accumulator.variant == evaluation.variant)
        {
            Some(at) => {
                let accumulator = group.variants.get_mut(at)?;
                if accumulator.provider_name.is_none() {
                    accumulator
                        .provider_name
                        .clone_from(&evaluation.provider_name);
                }
                Some(accumulator)
            }
            None if group.variants.len() >= MAX_VARIANTS_PER_FLAG => None,
            None => {
                group.variants.push(Accumulator {
                    variant: evaluation.variant.clone(),
                    provider_name: evaluation.provider_name.clone(),
                    ..Accumulator::default()
                });
                group.variants.last_mut()
            }
        }
    }

    /// An exception's flags: it counts for each, its span marked so the span's own exception
    /// is not counted again.
    fn add_exception(&mut self, row: &ExceptionRow) {
        for evaluation in evaluations_in_attributes(&row.attributes) {
            let Some(accumulator) = self.variant(&row.primary_entity_id, &evaluation) else {
                continue;
            };
            accumulator.exception_count += 1;
            if let Some(span_id) = &row.span_id {
                accumulator
                    .attributed_exception_span_ids
                    .insert(span_id.clone());
            }
            if accumulator.sample_trace_id.is_none() {
                accumulator.sample_trace_id.clone_from(&row.trace_id);
            }
        }
    }

    /// A span's flags: a span, a failure and a duration of each, and its exceptions when no
    /// occurrence read counted them; a failed span's trace is the sample one.
    fn add_span(&mut self, row: &SpanRow) {
        let evaluations = evaluations_in_span(&row.attributes, &row.events);
        if evaluations.is_empty() {
            return;
        }
        let is_error = row.status_code == SPAN_STATUS_ERROR;
        let duration_ms = (row.duration_unix_nano / 1_000_000.0).max(0.0);
        let exceptions = match row.has_exception {
            true => exception_events(&row.events).max(1) as u64,
            false => 0,
        };
        for evaluation in &evaluations {
            let Some(accumulator) = self.variant(&row.primary_entity_id, evaluation) else {
                continue;
            };
            accumulator.span_count += 1;
            if is_error {
                accumulator.error_span_count += 1;
                if row.trace_id.is_some() {
                    accumulator.sample_trace_id.clone_from(&row.trace_id);
                }
            } else if accumulator.sample_trace_id.is_none() {
                accumulator.sample_trace_id.clone_from(&row.trace_id);
            }
            accumulator.durations_ms.push(duration_ms);
            let counted = row
                .span_id
                .as_ref()
                .is_some_and(|span_id| accumulator.attributed_exception_span_ids.contains(span_id));
            if exceptions > 0 && !counted {
                accumulator.exception_count += exceptions;
            }
        }
    }

    /// A RUM session's flags: a session of each, and one with an error when it had one.
    fn add_rum_session(&mut self, row: &RumSessionRow) {
        let has_error = row.error_count > 0.0;
        for evaluation in evaluations_in_attributes(&row.attributes) {
            let Some(accumulator) = self.variant(&row.primary_entity_id, &evaluation) else {
                continue;
            };
            accumulator.rum_session_count += 1;
            if has_error {
                accumulator.rum_error_session_count += 1;
            }
        }
    }

    /// The services the flags were read of, each once: those to name.
    pub fn service_ids(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        self.groups
            .iter()
            .map(|group| group.service_id.clone())
            .filter(|id| id != "unknown" && id != "project" && seen.insert(id.clone()))
            .collect()
    }

    /// Each flag of each service compared, `names` naming the services, its ratios times
    /// `sensitivity_multiplier` (a detector's tuning; 1 for the MCP tool): the regressions first,
    /// the most severe first, then the busiest flag, then by flag and service.
    pub fn compare(self, names: &HashMap<String, String>, sensitivity_multiplier: f64) -> Compared {
        let mut comparisons: Vec<Comparison> = self
            .groups
            .into_iter()
            .map(|group| {
                let variants = group.variants.into_iter().map(metrics).collect();
                compare_variants(CompareInput {
                    flag_key: group.flag_key,
                    variants,
                    provider_name: group.provider_name,
                    service_name: names.get(&group.service_id).cloned(),
                    service_id: Some(group.service_id),
                    sensitivity_multiplier,
                })
            })
            .collect();
        comparisons.sort_by(|a, b| {
            let is_not_regression = |c: &Comparison| c.verdict != Verdict::Regression;
            let score = |c: &Comparison| c.regressions.first().map_or(0.0, |r| r.severity_score);
            let volume =
                |c: &Comparison| c.variants.iter().map(VariantMetrics::volume).sum::<u64>();
            is_not_regression(a)
                .cmp(&is_not_regression(b))
                .then_with(|| score(b).partial_cmp(&score(a)).unwrap_or(Ordering::Equal))
                .then_with(|| volume(b).cmp(&volume(a)))
                .then_with(|| compare_ascii(&a.flag_key, &b.flag_key))
                .then_with(|| {
                    compare_ascii(
                        a.service_id.as_deref().unwrap_or_default(),
                        b.service_id.as_deref().unwrap_or_default(),
                    )
                })
        });
        Compared {
            comparisons,
            truncated_flags: self.truncated_flags,
        }
    }
}

/// What a variant measured: its p99 of its spans' durations, nearest-rank.
fn metrics(accumulator: Accumulator) -> VariantMetrics {
    let mut durations = accumulator.durations_ms;
    durations.sort_by(f64::total_cmp);
    let had_sessions = accumulator.rum_session_count > 0;
    VariantMetrics {
        variant: accumulator.variant,
        span_count: accumulator.span_count,
        error_span_count: accumulator.error_span_count,
        p99_latency_ms: latency_percentile_ms(&durations, 0.99),
        exception_count: accumulator.exception_count,
        rum_session_count: had_sessions.then_some(accumulator.rum_session_count),
        rum_error_session_count: had_sessions.then_some(accumulator.rum_error_session_count),
        sample_trace_id: accumulator.sample_trace_id,
        provider_name: accumulator.provider_name,
    }
}

/// Every flag compared (`FeatureFlagCohortAnalysisResult`).
#[derive(Debug, Clone)]
pub struct Compared {
    pub comparisons: Vec<Comparison>,
    /// Whether flags were left out, as more than [`MAX_COHORT_GROUPS`] were met.
    pub truncated_flags: bool,
}

/// `analyze`: the spans, exceptions and RUM sessions of the window that carry a flag, read at
/// once, as cohorts. A failed read of exceptions or of RUM sessions leaves them out; one of the
/// spans fails it.
pub async fn read(
    client: &ClickHouseClient,
    request: &Request<'_>,
) -> Result<Cohorts, ClickHouseError> {
    let span_params = request.params(&request.spans, MAX_SPAN_ROWS);
    let exception_params = request.params(&request.spans, MAX_EXCEPTION_ROWS);
    let database = client.database();
    let (spans, exceptions, rum_sessions) = tokio::join!(
        read_spans(client, &span_params),
        async {
            rows_of(client, &exceptions_with_flags(database, &exception_params))
                .await
                .unwrap_or_else(|error| {
                    tracing::debug!(%error, "exceptions with feature flags were not read; comparing the spans' signals alone");
                    Vec::new()
                })
        },
        async {
            let Some(filter) = &request.rum else {
                return Vec::new();
            };
            let rum_params = request.params(filter, MAX_RUM_SESSION_ROWS);
            rows_of(client, &rum_sessions_with_flags(database, &rum_params))
                .await
                .unwrap_or_else(|error| {
                    tracing::debug!(%error, "RUM sessions with feature flags were not read; comparing without them");
                    Vec::new()
                })
        },
    );
    let spans = spans?;
    let mut cohorts = Cohorts {
        flag_key: span_params.flag_key.map(ToOwned::to_owned),
        ..Cohorts::default()
    };
    // The exceptions first, so a span whose exception an occurrence counted is not counted again.
    for row in exceptions.iter().map(exception_row) {
        cohorts.add_exception(&row);
    }
    for row in &spans {
        cohorts.add_span(row);
    }
    for row in rum_sessions.iter().map(rum_session_row) {
        cohorts.add_rum_session(&row);
    }
    Ok(cohorts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn evaluation(flag: &str, variant: &str) -> Evaluation {
        Evaluation {
            flag_key: flag.to_owned(),
            variant: variant.to_owned(),
            provider_name: None,
        }
    }

    fn span(id: &str, variant: &str, failed: bool, ms: u64, has_exception: bool) -> SpanRow {
        SpanRow {
            trace_id: Some(format!("trace-{id}")),
            span_id: Some(id.to_owned()),
            primary_entity_id: "svc".to_owned(),
            status_code: if failed { 2.0 } else { 1.0 },
            duration_unix_nano: (ms * 1_000_000) as f64,
            has_exception,
            attributes: json!({ "feature_flag.key": "checkout-v2", "feature_flag.variant": variant }),
            events: json!("[]"),
        }
    }

    #[test]
    fn a_rows_values_are_read_as_javascript_reads_them() -> Result<(), Box<dyn std::error::Error>> {
        let row = json!({
            "traceId": "",
            "spanId": "s1",
            "primaryEntityId": "svc",
            "statusCode": 2,
            "durationUnixNano": "1500000",
            "hasException": "TRUE",
        });
        let row = span_row(row.as_object().ok_or("a row is an object")?);
        assert_eq!(row.trace_id, None);
        assert_eq!(row.span_id.as_deref(), Some("s1"));
        assert_eq!(row.duration_unix_nano, 1_500_000.0);
        assert!(row.has_exception);
        assert_eq!(safe_number(Some(&json!("not a number"))), 0.0);
        assert!(!safe_boolean(Some(&json!("yes"))));
        Ok(())
    }

    #[test]
    fn a_spans_exceptions_are_its_exception_events() {
        let events = json!(
            "[{\"name\":\"exception\"},\"{\\\"name\\\":\\\" Exception \\\"}\",{\"name\":\"feature_flag\"}]"
        );
        assert_eq!(exception_events(&events), 2);
        assert_eq!(exception_events(&json!("{\"name\":\"exception\"}")), 0);
        assert_eq!(exception_events(&Value::Null), 0);
    }

    #[test]
    fn a_span_is_counted_for_its_variant_and_an_exception_once() {
        let mut cohorts = Cohorts::default();
        cohorts.add_exception(&ExceptionRow {
            primary_entity_id: "svc".to_owned(),
            trace_id: Some("trace-a".to_owned()),
            span_id: Some("a".to_owned()),
            attributes: json!({ "feature_flag.key": "checkout-v2", "feature_flag.variant": "on" }),
        });
        // The exception its occurrence counted, and one no occurrence did.
        cohorts.add_span(&span("a", "on", true, 120, true));
        cohorts.add_span(&span("b", "on", false, 80, true));
        cohorts.add_span(&span("c", "off", false, 40, false));
        let compared = cohorts.compare(
            &HashMap::from([("svc".to_owned(), "checkout".to_owned())]),
            1.0,
        );
        let comparison = &compared.comparisons[0];
        assert_eq!(comparison.service_name.as_deref(), Some("checkout"));
        let on = comparison
            .variants
            .iter()
            .find(|v| v.variant == "on")
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            (on.span_count, on.error_span_count, on.exception_count),
            (2, 1, 2)
        );
        assert_eq!(on.p99_latency_ms, 120.0);
        assert_eq!(on.sample_trace_id.as_deref(), Some("trace-a"));
        assert!(!compared.truncated_flags);
    }

    #[test]
    fn only_the_flag_asked_about_is_gathered_and_at_most_a_hundred_flags() {
        let mut cohorts = Cohorts {
            flag_key: Some("wanted".to_owned()),
            ..Cohorts::default()
        };
        assert!(cohorts.variant("svc", &evaluation("other", "on")).is_none());
        assert!(cohorts.variant(" ", &evaluation("wanted", "on")).is_some());
        assert_eq!(cohorts.service_ids(), Vec::<String>::new());

        let mut many = Cohorts::default();
        for n in 0..101 {
            let _ = many.variant("svc", &evaluation(&format!("flag-{n}"), "on"));
        }
        assert_eq!(many.groups.len(), 100);
        assert!(many.truncated_flags);
        for n in 0..30 {
            let _ = many.variant("svc", &evaluation("flag-0", &format!("v{n}")));
        }
        assert_eq!(many.groups[0].variants.len(), 25);
    }

    #[test]
    fn a_read_names_the_window_the_services_and_the_flag() {
        let filter = ServiceFilter {
            service_ids: Some(vec!["d5555555-5555-4555-8555-555555555555".to_owned()]),
            excluded_service_ids: None,
        };
        let at = DateTime::<Utc>::from_timestamp(1_767_225_600, 0).unwrap_or_default();
        let params = ReadParams {
            project_id: "a1111111-1111-4111-8111-111111111111",
            start: at,
            end: at,
            filter: &filter,
            flag_key: Some("checkout-v2"),
            limit: 20_000,
        };
        let sql = spans_with_flag_attributes("oneuptime", &params).sql;
        for part in [
            "SpanItemV3 WHERE projectId = ",
            "hasAny(mapKeys(attributes), ",
            "positionCaseInsensitive(attributes['feature_flags'], ",
            "ORDER BY startTime DESC LIMIT 20000",
        ] {
            assert!(sql.contains(part), "{part} is not in {sql}");
        }
        let rum = rum_sessions_with_flags("oneuptime", &params).sql;
        assert!(rum.contains("ORDER BY version DESC LIMIT 1 BY projectId, sessionId) LIMIT 20000"));
    }
}

#[cfg(test)]
#[path = "cohorts_tests.rs"]
mod coverage_tests;
