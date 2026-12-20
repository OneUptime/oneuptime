//! Locates where in a service's or RUM application's code each telemetry finding is written
//! (Node's `Server/Utils/DataSecurity/Telemetry/TelemetryLeakLocator.ts` at `9d77202ce4e`).
//!
//! Reads the finding's kept `sampleRecords` (or falls back to `find_telemetry_finding_occurrences`)
//! from ClickHouse, selects ONLY the code-location attributes, instrumentation scope, stack
//! frames, scrubbed page path, metric name, and templates, resolves RUM JavaScript stacks through
//! uploaded source maps, and drops all raw values inside OneUptime.

use super::leak_places::{read_leak_places, resolve_rum_stacks};
use super::leak_template::build_telemetry_leak_template;
use super::leak_types::{
    TelemetryLeakPlace, MAX_TELEMETRY_LEAK_NAME_LENGTH, MAX_TELEMETRY_LEAK_PATH_LENGTH,
};
use super::occurrences::{
    find_telemetry_finding_occurrences, plan_occurrence_read, OccurrencePlan,
};
use super::sample_record::{to_finding_sample_record, SampleRecordInput};
use super::scanner::{
    append_owners_in, append_where, SourceDefinition, TelemetryReadWindow, TelemetrySampleSource,
};
use crate::data_security::content_scan::setup::ScanSetup;
use chrono::{DateTime, Duration, Utc};
use ou_data_classifier::content_fields::FindingSampleRecord;
use ou_database_agent::js::is_js_uuid;
use ou_database_agent::rows::js_date_parse;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    SettingValue, Statement, TimeoutOverflowMode,
};
use ou_telemetry::source_maps::{
    max_bytes_per_resolve, resolve_frames_for_service, MinifiedStackFrame, ResolvedStackFrame,
};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

/// Rows read per kept sample record (`LEAK_ROWS_PER_RECORD`).
pub const LEAK_ROWS_PER_RECORD: usize = 4;
/// Most rows one locator read takes (`MAX_LEAK_ROWS_PER_READ`).
pub const MAX_LEAK_ROWS_PER_READ: usize = 40;
/// ClickHouse query time limit in seconds (`LEAK_READ_TIME_LIMIT_IN_SECONDS`).
pub const LEAK_READ_TIME_LIMIT_IN_SECONDS: u32 = 20;
/// Maximum UTF-8 characters read of a body/message/metric name (`LEAK_TEXT_READ_LENGTH`).
pub const LEAK_TEXT_READ_LENGTH: usize = 4_096;
/// Maximum UTF-8 characters read of stack frames (`LEAK_FRAMES_READ_LENGTH`).
pub const LEAK_FRAMES_READ_LENGTH: usize = 16_384;
/// Maximum UTF-8 characters read of a RUM page URL (`LEAK_PAGE_READ_LENGTH`).
pub const LEAK_PAGE_READ_LENGTH: usize = 2_048;
/// Maximum UTF-8 characters read of a RUM service version (`LEAK_VERSION_READ_LENGTH`).
pub const LEAK_VERSION_READ_LENGTH: usize = 100;
const LEAK_MAX_RESULT_BYTES: u64 = 16 * 1024 * 1024;

const CODE_ATTRIBUTE_ALIASES: &[(&str, &str)] = &[
    ("code.filepath", "readFile1"),
    ("code.file.path", "readFile2"),
    ("code.function", "readFunction1"),
    ("code.function.name", "readFunction2"),
    ("code.lineno", "readLine1"),
    ("code.line.number", "readLine2"),
    ("code.namespace", "readNamespace"),
    ("scope.name", "readScope"),
];

const RUM_ATTRIBUTE_ALIASES: &[(&str, &str, usize)] = &[
    ("url.path", "readUrlPath", LEAK_PAGE_READ_LENGTH),
    ("url.full", "readUrlFull", LEAK_PAGE_READ_LENGTH),
    ("http.url", "readHttpUrl", LEAK_PAGE_READ_LENGTH),
    (
        "exception.stacktrace",
        "readStackTrace",
        LEAK_FRAMES_READ_LENGTH,
    ),
    (
        "resource.service.version",
        "readServiceVersion",
        LEAK_VERSION_READ_LENGTH,
    ),
];

/// Input describing one telemetry finding to locate (`TelemetryLeakFindingToLocate`).
#[derive(Debug, Clone)]
pub struct TelemetryLeakFindingToLocate {
    pub finding_id: String,
    pub store_kind: String,
    pub owner_id: String,
    pub source_map_service_id: Option<String>,
    pub location: String,
    pub data_type_id: String,
    pub sample_records: Vec<FindingSampleRecord>,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub is_found_by_model: bool,
}

/// Result of locating one finding (`TelemetryLeakLocation`).
#[derive(Debug, Clone)]
pub struct TelemetryLeakLocation {
    pub finding_id: String,
    pub places: Vec<TelemetryLeakPlace>,
    pub records_read: usize,
}

fn append_number(statement: &mut Statement, value: usize) {
    statement.push_param(ChParamType::UInt64, value.max(1).to_string());
}

fn append_text(statement: &mut Statement, column: &str, length: usize, alias: &str) {
    statement.push_sql(&format!(", substringUTF8({column}, 1, "));
    append_number(statement, length);
    statement.push_sql(&format!(") AS {alias}"));
}

fn append_code_attributes(statement: &mut Statement) {
    for &(key, alias) in CODE_ATTRIBUTE_ALIASES {
        statement.push_sql(", substringUTF8(attributes[");
        statement.push_text_param(key, ParamOptions::plain());
        statement.push_sql("], 1, ");
        append_number(statement, MAX_TELEMETRY_LEAK_PATH_LENGTH);
        statement.push_sql(&format!(") AS {alias}"));
    }
}

fn append_rum_attributes(statement: &mut Statement) {
    for &(key, alias, length) in RUM_ATTRIBUTE_ALIASES {
        statement.push_sql(", substringUTF8(attributes[");
        statement.push_text_param(key, ParamOptions::plain());
        statement.push_sql("], 1, ");
        append_number(statement, length);
        statement.push_sql(&format!(") AS {alias}"));
    }
}

fn parse_record_time(value: &str) -> Option<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(value) {
        return Some(dt.with_timezone(&Utc));
    }
    js_date_parse(value).and_then(DateTime::from_timestamp_millis)
}

fn append_leak_records(
    statement: &mut Statement,
    def: SourceDefinition,
    records: &[(DateTime<Utc>, &FindingSampleRecord)],
) {
    let is_log_line = matches!(
        def.source,
        TelemetrySampleSource::Logs | TelemetrySampleSource::RumLogs
    );
    let is_metric = def.source == TelemetrySampleSource::Metrics;
    let is_session = def.source == TelemetrySampleSource::RumSessions;

    statement.push_sql(" AND (");
    for (index, &(time, record)) in records.iter().enumerate() {
        statement.push_sql(if index == 0 { "(" } else { " OR (" });
        if is_log_line {
            if let Some(log_id) = record.log_id.as_deref().filter(|s| !s.is_empty()) {
                statement.push_sql("_id = ");
                statement.push_text_param(log_id, ParamOptions::plain());
                statement.push_sql(" AND ");
            }
        }
        if is_metric {
            if let Some(metric_name) = record.metric_name.as_deref().filter(|s| !s.is_empty()) {
                statement.push_sql("name = ");
                statement.push_text_param(metric_name, ParamOptions::plain());
                statement.push_sql(" AND ");
            }
        }
        if is_session {
            if let Some(session_id) = record.session_id.as_deref().filter(|s| !s.is_empty()) {
                statement.push_sql("sessionId = ");
                statement.push_text_param(session_id, ParamOptions::plain());
                statement.push_sql(" AND ");
            }
        }
        if !is_metric && !is_session {
            if let Some(trace_id) = record.trace_id.as_deref().filter(|s| !s.is_empty()) {
                statement.push_sql("traceId = ");
                statement.push_text_param(trace_id, ParamOptions::plain());
                statement.push_sql(" AND ");
            }
            if let Some(span_id) = record.span_id.as_deref().filter(|s| !s.is_empty()) {
                statement.push_sql("spanId = ");
                statement.push_text_param(span_id, ParamOptions::plain());
                statement.push_sql(" AND ");
            }
        }
        statement.push_sql(def.time_column);
        statement.push_sql(" >= ");
        statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(time));
        statement.push_sql(" AND ");
        statement.push_sql(def.time_column);
        statement.push_sql(" < ");
        statement.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(time + Duration::milliseconds(1)),
        );
        statement.push_sql(")");
    }
    statement.push_sql(")");
}

/// Builds the ClickHouse query selecting only code-location and template fields for `records`
/// (`buildLeakRecordStatement`). Returns `None` if no valid timestamped record is given.
pub fn build_leak_record_statement(
    project_id: Uuid,
    source: TelemetrySampleSource,
    with_message: bool,
    owner_id: &str,
    records: &[FindingSampleRecord],
) -> Option<Statement> {
    let parsed: Vec<(DateTime<Utc>, &FindingSampleRecord)> = records
        .iter()
        .filter_map(|r| parse_record_time(&r.time).map(|t| (t, r)))
        .collect();
    let min_time = parsed.iter().map(|(t, _)| *t).min()?;
    let max_time = parsed.iter().map(|(t, _)| *t).max()?;

    let def = source.definition();
    let mut statement = Statement::new();
    statement.push_sql("SELECT toUnixTimestamp64Milli(toDateTime64(");
    statement.push_sql(def.time_column);
    statement.push_sql(", 3)) AS recordTime");

    match source {
        TelemetrySampleSource::Logs => {
            append_code_attributes(&mut statement);
            append_text(&mut statement, "body", LEAK_TEXT_READ_LENGTH, "readBody");
        }
        TelemetrySampleSource::Traces | TelemetrySampleSource::AiConversations => {
            append_code_attributes(&mut statement);
            append_text(
                &mut statement,
                "name",
                MAX_TELEMETRY_LEAK_NAME_LENGTH,
                "readName",
            );
        }
        TelemetrySampleSource::Exceptions => {
            append_code_attributes(&mut statement);
            append_text(
                &mut statement,
                "parsedFrames",
                LEAK_FRAMES_READ_LENGTH,
                "readFrames",
            );
            append_text(
                &mut statement,
                "stackTrace",
                LEAK_FRAMES_READ_LENGTH,
                "readStackTrace",
            );
            append_text(
                &mut statement,
                "exceptionType",
                MAX_TELEMETRY_LEAK_NAME_LENGTH,
                "readExceptionType",
            );
            if with_message {
                append_text(
                    &mut statement,
                    "message",
                    LEAK_TEXT_READ_LENGTH,
                    "readMessage",
                );
            }
        }
        TelemetrySampleSource::Metrics => {
            append_text(
                &mut statement,
                "name",
                LEAK_TEXT_READ_LENGTH,
                "readMetricName",
            );
        }
        TelemetrySampleSource::RumLogs => {
            append_code_attributes(&mut statement);
            append_text(&mut statement, "body", LEAK_TEXT_READ_LENGTH, "readBody");
            append_rum_attributes(&mut statement);
        }
        TelemetrySampleSource::RumSpans => {
            append_code_attributes(&mut statement);
            append_text(
                &mut statement,
                "name",
                MAX_TELEMETRY_LEAK_NAME_LENGTH,
                "readName",
            );
            append_rum_attributes(&mut statement);
        }
        TelemetrySampleSource::RumSessions => {
            append_text(
                &mut statement,
                "entryUrl",
                LEAK_PAGE_READ_LENGTH,
                "readPage",
            );
        }
    }

    statement.push_sql(" FROM ");
    statement.push_sql(def.table);
    append_where(
        &mut statement,
        def,
        TelemetryReadWindow {
            project_id,
            since: min_time,
            until: max_time + Duration::milliseconds(1),
        },
    );
    append_owners_in(&mut statement, def, &[owner_id.to_string()]);
    append_leak_records(&mut statement, def, &parsed);
    statement.push_sql(" LIMIT ");
    append_number(
        &mut statement,
        MAX_LEAK_ROWS_PER_READ.min(parsed.len().saturating_mul(LEAK_ROWS_PER_RECORD)),
    );
    Some(statement)
}

async fn find_records(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    finding: &TelemetryLeakFindingToLocate,
    plan: &OccurrencePlan,
    setup: &ScanSetup,
    now: DateTime<Utc>,
) -> Vec<FindingSampleRecord> {
    if !finding.sample_records.is_empty() {
        return finding.sample_records.clone();
    }
    let Ok(found) = find_telemetry_finding_occurrences(
        clickhouse,
        project_id,
        plan,
        &finding.owner_id,
        &finding.location,
        &finding.data_type_id,
        setup,
        &[],
        finding.last_seen_at,
        now,
        finding.is_found_by_model,
    )
    .await
    else {
        return Vec::new();
    };
    found
        .occurrences
        .into_iter()
        .filter_map(|occ| {
            to_finding_sample_record(SampleRecordInput {
                time_ms: None,
                time_text: Some(&occ.time),
                trace_id: occ.trace_id.as_deref(),
                span_id: occ.span_id.as_deref(),
                session_id: occ.session_id.as_deref(),
                log_id: occ.log_id.as_deref(),
                metric_name: occ.metric_name.as_deref(),
            })
        })
        .collect()
}

/// Locates where one telemetry finding is written in code (`TelemetryLeakLocator.locateFinding`).
#[allow(clippy::too_many_arguments)]
pub async fn locate_finding<F>(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    finding: &TelemetryLeakFindingToLocate,
    setup: &ScanSetup,
    name_of: &F,
    now: DateTime<Utc>,
) -> TelemetryLeakLocation
where
    F: Fn(&str) -> String,
{
    let none = TelemetryLeakLocation {
        finding_id: finding.finding_id.clone(),
        places: Vec::new(),
        records_read: 0,
    };
    let Some(ch) = clickhouse else {
        return none;
    };
    let Some(plan) = plan_occurrence_read(Some(&finding.store_kind), Some(&finding.location))
    else {
        return none;
    };
    if !is_js_uuid(&finding.owner_id) {
        return none;
    }

    let records = find_records(ch, project_id, finding, &plan, setup, now).await;
    if records.is_empty() {
        return none;
    }

    let with_message = plan.source == TelemetrySampleSource::Exceptions
        && (finding.location == "message" || finding.location == "stackTrace");
    let Some(statement) = build_leak_record_statement(
        project_id,
        plan.source,
        with_message,
        &finding.owner_id,
        &records,
    ) else {
        return none;
    };

    let mut settings = QuerySettings {
        max_execution_time_secs: Some(LEAK_READ_TIME_LIMIT_IN_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::background()
    };
    settings.additional_settings.insert(
        "max_result_bytes".to_string(),
        SettingValue::Int(LEAK_MAX_RESULT_BYTES),
    );

    let raw_rows = match ch.query_statement_json_values(&statement, &settings).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                %project_id,
                finding_id = %finding.finding_id,
                %error,
                "DataSecurity: could not read where telemetry finding is written"
            );
            return none;
        }
    };

    let mut rows: Vec<Map<String, Value>> = raw_rows
        .into_iter()
        .filter_map(|v| match v {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .collect();

    if matches!(
        plan.source,
        TelemetrySampleSource::RumLogs | TelemetrySampleSource::RumSpans
    ) {
        let project_str = project_id.to_string();
        let source_map_service_id = finding
            .source_map_service_id
            .as_deref()
            .filter(|id| is_js_uuid(id))
            .map(str::to_string);
        let budget = max_bytes_per_resolve();
        resolve_rum_stacks(
            &mut rows,
            |service_version: String, frames: Vec<MinifiedStackFrame>| {
                let project_str = project_str.clone();
                let source_map_service_id = source_map_service_id.clone();
                async move {
                    let Some(service_id) = source_map_service_id else {
                        return Vec::<ResolvedStackFrame>::new();
                    };
                    let res = resolve_frames_for_service(
                        Some(pool),
                        &project_str,
                        &service_id,
                        &service_version,
                        &frames,
                        budget,
                    )
                    .await;
                    res.frames
                }
            },
        )
        .await;
    }

    let custom_detectors = &setup.custom_detectors;
    let template_of = |text: &str| build_telemetry_leak_template(text, custom_detectors, name_of);
    let places = read_leak_places(
        plan.source,
        &rows,
        &finding.location,
        &template_of,
        custom_detectors,
    );

    TelemetryLeakLocation {
        finding_id: finding.finding_id.clone(),
        places,
        records_read: rows.len(),
    }
}

/// Locates every finding in `findings`, one by one, in order (`TelemetryLeakLocator.locate`).
#[allow(clippy::too_many_arguments)]
pub async fn locate_findings<F>(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    findings: &[TelemetryLeakFindingToLocate],
    setup: &ScanSetup,
    name_of: &F,
    now: DateTime<Utc>,
) -> HashMap<String, TelemetryLeakLocation>
where
    F: Fn(&str) -> String,
{
    let mut located = HashMap::with_capacity(findings.len());
    for finding in findings {
        let loc = locate_finding(pool, clickhouse, project_id, finding, setup, name_of, now).await;
        located.insert(finding.finding_id.clone(), loc);
    }
    located
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_bounded_clickhouse_statement_for_logs_and_rum() {
        let project_id = Uuid::new_v4();
        let owner_id = Uuid::new_v4().to_string();
        let record = FindingSampleRecord {
            time: "2026-06-01T10:00:00.123Z".to_string(),
            trace_id: Some("trace-1".to_string()),
            span_id: Some("span-1".to_string()),
            log_id: Some("log-1".to_string()),
            session_id: None,
            metric_name: None,
        };
        let stmt = build_leak_record_statement(
            project_id,
            TelemetrySampleSource::Logs,
            false,
            &owner_id,
            &[record],
        );
        assert!(stmt.is_some());
        if let Some(stmt) = stmt {
            assert!(stmt.sql.contains("readFile1"));
            assert!(stmt.sql.contains("readBody"));
            assert!(stmt.sql.contains("FROM LogItemV3"));
            assert!(stmt.sql.contains("_id ="));
            assert!(stmt.sql.contains("LIMIT"));
        }
    }
}
