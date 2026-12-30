//! What a code fix of a telemetry leak is proven on (Node's `TelemetryLeakFixReads.ts`, #10368,
//! #10832, #10926, at `9d77202ce4e`).
//!
//! - The values the scrub rules that contain the leak changed, by service and version, from
//!   `ScrubRuleValueCountV1`.
//! - How many of the store's records the owner sent in a window — in one version when asked —
//!   the traffic silence is weighed against.
//! - The newest records at each place no rule covers (or hidden by a metric `RedactAttribute` rule),
//!   read with the scanner's own matchers, returning only counts and versions (never a value).

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, NaiveDateTime, Utc};
use ou_database_agent::js::is_js_uuid;
use ou_db_ch::{
    format_clickhouse_datetime, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement, TimeoutOverflowMode,
};
use ou_telemetry::otlp_codec::TABLE_SCRUB_RULE_VALUE_COUNT_V1;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::data_security::content_scan::model_files::{
    model_rereads_read_async, server_model_rereads_for_setup,
};
use crate::data_security::content_scan::setup::ScanSetup;
use crate::data_security::kinds::kind;
use crate::data_security::telemetry::occurrences::{
    append_record_version, build_occurrence_matcher_with_model,
    build_telemetry_occurrence_statement, get_occurrence_prefilter, get_occurrence_read_limit,
    occurrence_query_settings, plan_occurrence_read, read_values_at_location,
    OccurrenceStatementInput,
};
use crate::data_security::telemetry::scanner::{
    append_owners_in, append_where, read_telemetry_record_values, TelemetryReadWindow,
    TelemetrySampleCaps, TelemetrySampleSource,
};
use crate::data_security::telemetry::scrub_it::METRIC_REDACT_REPLACEMENT;
use ou_data_classifier::field_classifier::ModelRecognitions;

/// How long a count of a store's records may run, in seconds (`LEAK_RECORD_COUNT_SECONDS`).
pub const LEAK_RECORD_COUNT_SECONDS: u32 = 30;
/// Maximum rules read in one `ScrubRuleValueCountV1` query (`MAX_RULES_PER_VALUE_COUNT_READ`).
const MAX_RULES_PER_VALUE_COUNT_READ: usize = 500;
/// ClickHouse timeout for value count reads (`VALUE_COUNT_READ_TIME_LIMIT_IN_SECONDS`).
const VALUE_COUNT_READ_TIME_LIMIT_SECS: u32 = 15;
/// Maximum rows returned from one value count read (`MAX_VALUE_COUNT_ROWS`).
const MAX_VALUE_COUNT_ROWS: u64 = 10_000;

/// Metric pipeline rule type constants matching Node's `MetricPipelineRuleType`.
pub const METRIC_RULE_REDACT_ATTRIBUTE: &str = "RedactAttribute";

/// The stores whose records a code fix can be proven on (`PROVABLE_LEAK_STORE_KINDS`).
pub const PROVABLE_LEAK_STORE_KINDS: [&str; 6] = [
    kind::TELEMETRY_LOGS,
    kind::TELEMETRY_TRACES,
    kind::TELEMETRY_AI_CONVERSATIONS,
    kind::TELEMETRY_EXCEPTIONS,
    kind::TELEMETRY_METRICS,
    kind::TELEMETRY_SESSION_REPLAYS,
];

/// A session replay store's kinds of record, in the order a tie between them is broken.
const SESSION_REPLAY_SOURCES: [TelemetrySampleSource; 3] = [
    TelemetrySampleSource::RumLogs,
    TelemetrySampleSource::RumSpans,
    TelemetrySampleSource::RumSessions,
];

/// The metric pipeline rule that hid a metric's place at ingest (`TelemetryLeakFixMetricRule`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryLeakFixMetricRule {
    pub id: String,
    pub rule_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement: Option<String>,
}

/// One place a Data Security telemetry issue found its data (`TelemetryLeakFixPlace`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryLeakFixPlace {
    pub finding_id: String,
    pub data_type_id: String,
    pub location: String,
    pub scrub_rule_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric_rule: Option<TelemetryLeakFixMetricRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_found_by_model: Option<bool>,
}

/// One place to read (`LeakPlaceToRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeakPlaceToRead {
    pub data_type_id: String,
    pub location: String,
    pub redacted_as: Option<String>,
    pub is_found_by_model: bool,
}

/// One hourly row from `ScrubRuleValueCountV1` (`ScrubRuleValueCountRow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrubRuleValueCountRow {
    pub scrub_rule_id: String,
    pub service_id: String,
    pub service_version: String,
    pub hour: Option<DateTime<Utc>>,
    pub value_count: u64,
    pub last_changed_at: Option<DateTime<Utc>>,
}

/// The values a set of rules changed in one service, and the versions they were changed in
/// (`LeakValuesChanged`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LeakValuesChanged {
    pub values_changed: u64,
    pub versions: Vec<String>,
}

/// What a read of the records at places no rule covers found (`LeakDataFound`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LeakDataFound {
    pub records_read: u64,
    pub records_with_data: u64,
    pub versions: Vec<String>,
}

/// Whether `kind` is a provable telemetry store kind (`isProvableLeakStoreKind`).
pub fn is_provable_leak_store_kind(store_kind: Option<&str>) -> bool {
    store_kind.is_some_and(|k| PROVABLE_LEAK_STORE_KINDS.contains(&k))
}

fn source_of_single_kind(store_kind: &str) -> Option<TelemetrySampleSource> {
    match store_kind {
        kind::TELEMETRY_LOGS => Some(TelemetrySampleSource::Logs),
        kind::TELEMETRY_TRACES => Some(TelemetrySampleSource::Traces),
        kind::TELEMETRY_AI_CONVERSATIONS => Some(TelemetrySampleSource::AiConversations),
        kind::TELEMETRY_EXCEPTIONS => Some(TelemetrySampleSource::Exceptions),
        kind::TELEMETRY_METRICS => Some(TelemetrySampleSource::Metrics),
        _ => None,
    }
}

/// The kind of record a store's traffic is counted in (`getLeakTrafficSource`).
pub fn leak_traffic_source(
    store_kind: Option<&str>,
    locations: &[String],
) -> Option<TelemetrySampleSource> {
    let store_kind = store_kind?;
    if let Some(one) = source_of_single_kind(store_kind) {
        return Some(one);
    }
    if store_kind != kind::TELEMETRY_SESSION_REPLAYS {
        return None;
    }
    let mut counts: HashMap<TelemetrySampleSource, usize> = HashMap::new();
    for location in locations {
        if let Some(plan) = plan_occurrence_read(Some(store_kind), Some(location)) {
            *counts.entry(plan.source).or_insert(0) += 1;
        }
    }
    let mut best: Option<TelemetrySampleSource> = None;
    let mut best_count = 0usize;
    for source in SESSION_REPLAY_SOURCES {
        let count = counts.get(&source).copied().unwrap_or(0);
        if count > best_count {
            best_count = count;
            best = Some(source);
        }
    }
    best
}

/// What a source's records are called in a verdict summary (`getLeakSourceNoun`).
pub const fn leak_source_noun(source: TelemetrySampleSource) -> &'static str {
    match source {
        TelemetrySampleSource::Logs => "logs",
        TelemetrySampleSource::Traces => "spans",
        TelemetrySampleSource::AiConversations => "AI calls",
        TelemetrySampleSource::Exceptions => "exceptions",
        TelemetrySampleSource::Metrics => "data points",
        TelemetrySampleSource::RumLogs => "browser logs",
        TelemetrySampleSource::RumSpans => "browser spans",
        TelemetrySampleSource::RumSessions => "sessions",
    }
}

/// What a store's records are called in a verdict summary (`getLeakStoreNoun`).
pub fn leak_store_noun(store_kind: Option<&str>, locations: &[String]) -> &'static str {
    leak_traffic_source(store_kind, locations).map_or("records", leak_source_noun)
}

/// The kind of record a place is read from (`getLeakPlaceSource`). Every `TelemetrySampleSource`
/// carries a version column (`VERSIONED_OCCURRENCE_SOURCES`).
pub fn leak_place_source(
    store_kind: Option<&str>,
    location: &str,
) -> Option<TelemetrySampleSource> {
    plan_occurrence_read(store_kind, Some(location)).map(|plan| plan.source)
}

/// Whether the new version's records can tell about a place (`isReadableLeakPlace`).
pub fn is_readable_leak_place(store_kind: Option<&str>, place: &TelemetryLeakFixPlace) -> bool {
    if !is_provable_leak_store_kind(store_kind)
        || leak_place_source(store_kind, &place.location).is_none()
    {
        return false;
    }
    place
        .metric_rule
        .as_ref()
        .is_none_or(|rule| rule.rule_type == METRIC_RULE_REDACT_ATTRIBUTE)
}

/// Converts a baseline place into a read request (`toLeakPlaceToRead`).
pub fn to_leak_place_to_read(place: &TelemetryLeakFixPlace) -> LeakPlaceToRead {
    let redacted_as = place
        .metric_rule
        .as_ref()
        .filter(|rule| rule.rule_type == METRIC_RULE_REDACT_ATTRIBUTE)
        .map(|rule| {
            rule.replacement
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(METRIC_REDACT_REPLACEMENT)
                .to_string()
        });
    LeakPlaceToRead {
        data_type_id: place.data_type_id.clone(),
        location: place.location.clone(),
        redacted_as,
        is_found_by_model: place.is_found_by_model == Some(true),
    }
}

/// Filters hourly value-count rows to one service, version (when asked), and window start
/// (`pickValueCountRows`).
pub fn pick_value_count_rows<'a>(
    rows: &'a [ScrubRuleValueCountRow],
    service_id: &str,
    since: DateTime<Utc>,
    version: Option<&str>,
) -> Vec<&'a ScrubRuleValueCountRow> {
    let service_lower = service_id.to_lowercase();
    rows.iter()
        .filter(|row| {
            if row.service_id.to_lowercase() != service_lower || row.value_count == 0 {
                return false;
            }
            if let Some(version) = version {
                if row.service_version != version {
                    return false;
                }
            }
            // The hour the window starts in counts only for what it changed after the start.
            if let Some(hour) = row.hour {
                if hour < since {
                    return row.last_changed_at.is_some_and(|at| at >= since);
                }
            }
            true
        })
        .collect()
}

/// Sums filtered rows into total values changed and versions ordered most-changed first
/// (`sumValueCountRows`).
pub fn sum_value_count_rows(rows: &[&ScrubRuleValueCountRow]) -> LeakValuesChanged {
    let mut by_version: HashMap<String, u64> = HashMap::new();
    let mut values_changed = 0u64;
    for row in rows {
        values_changed = values_changed.saturating_add(row.value_count);
        *by_version.entry(row.service_version.clone()).or_insert(0) += row.value_count;
    }
    let mut entries: Vec<(String, u64)> = by_version
        .into_iter()
        .filter(|(version, _)| !version.is_empty())
        .collect();
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    LeakValuesChanged {
        values_changed,
        versions: entries.into_iter().map(|(v, _)| v).collect(),
    }
}

fn parse_ch_time(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains('T') {
        DateTime::parse_from_rfc3339(trimmed)
            .ok()
            .map(|dt| dt.with_timezone(&Utc))
    } else {
        NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S%.f")
            .ok()
            .map(|dt| dt.and_utc())
    }
}

fn read_ch_count(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Number(n)) => n.as_u64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && *f > 0.0)
                .map(|f| f.trunc() as u64)
        }),
        Some(Value::String(s)) => s
            .trim()
            .parse::<f64>()
            .ok()
            .and_then(|f| (f.is_finite() && f > 0.0).then_some(f.trunc() as u64)),
        _ => None,
    }
    .unwrap_or(0)
}

/// Reads hourly scrub-rule value counts from `ScrubRuleValueCountV1`
/// (`TelemetryLeakFixReads.readValuesChanged`).
pub async fn read_values_changed(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    service_id: &str,
    scrub_rule_ids: &[String],
    since: DateTime<Utc>,
    until: Option<DateTime<Utc>>,
    version: Option<&str>,
) -> Result<LeakValuesChanged, String> {
    let mut seen: HashSet<String> = HashSet::new();
    let ids: Vec<String> = scrub_rule_ids
        .iter()
        .filter(|id| is_js_uuid(id))
        .map(|id| id.to_lowercase())
        .filter(|id| seen.insert(id.clone()))
        .take(MAX_RULES_PER_VALUE_COUNT_READ)
        .collect();
    if ids.is_empty() {
        return Ok(LeakValuesChanged::default());
    }

    let hour_ms = 60 * 60 * 1000_i64;
    let floored_ms = since.timestamp_millis().div_euclid(hour_ms) * hour_ms;
    let hour_start = DateTime::from_timestamp_millis(floored_ms).unwrap_or(since);

    let mut statement = Statement::from_sql(
        "SELECT scrubRuleId AS readRuleId, serviceId AS readServiceId, serviceVersion AS readServiceVersion, \
         toString(hour) AS readHour, sum(valueCount) AS readValueCount, toString(max(lastChangedAt)) AS readLastChangedAt FROM ",
    );
    statement.push_identifier(clickhouse.database());
    statement.push_sql(".");
    statement.push_identifier(TABLE_SCRUB_RULE_VALUE_COUNT_V1);
    statement.push_sql(" WHERE projectId = ");
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND scrubRuleId IN ");
    statement.push_text_array_param(&ids, ParamOptions::plain());
    statement.push_sql(" AND hour >= ");
    statement.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(hour_start),
    );
    if let Some(until) = until {
        statement.push_sql(" AND hour < ");
        statement.push_param(ChParamType::DateTime, format_clickhouse_datetime(until));
    }
    statement.push_sql(
        " GROUP BY scrubRuleId, serviceId, serviceVersion, hour ORDER BY readValueCount DESC LIMIT ",
    );
    statement.push_param(ChParamType::UInt64, MAX_VALUE_COUNT_ROWS.to_string());

    let settings = QuerySettings {
        max_execution_time_secs: Some(VALUE_COUNT_READ_TIME_LIMIT_SECS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let raw_rows = clickhouse
        .query_statement_json_values(&statement, &settings)
        .await
        .map_err(|e| e.to_string())?;

    let mut parsed_rows = Vec::with_capacity(raw_rows.len());
    for row in raw_rows {
        let rule_id = row
            .get("readRuleId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_lowercase();
        if !seen.contains(&rule_id) {
            continue;
        }
        let hour = row
            .get("readHour")
            .and_then(Value::as_str)
            .and_then(parse_ch_time);
        if hour.is_none() {
            continue;
        }
        parsed_rows.push(ScrubRuleValueCountRow {
            scrub_rule_id: rule_id,
            service_id: row
                .get("readServiceId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            service_version: row
                .get("readServiceVersion")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            hour,
            value_count: read_ch_count(row.get("readValueCount")),
            last_changed_at: row
                .get("readLastChangedAt")
                .and_then(Value::as_str)
                .and_then(parse_ch_time),
        });
    }

    let picked = pick_value_count_rows(&parsed_rows, service_id, since, version);
    Ok(sum_value_count_rows(&picked))
}

/// Builds the ClickHouse statement counting a telemetry store's records in a window
/// (`TelemetryLeakFixReads.buildRecordCountStatement`).
pub fn build_record_count_statement(
    project_id: Uuid,
    store_kind: &str,
    source: Option<TelemetrySampleSource>,
    service_id: &str,
    since: DateTime<Utc>,
    until: DateTime<Utc>,
    version: Option<&str>,
) -> Option<Statement> {
    let source_name = source.or_else(|| leak_traffic_source(Some(store_kind), &[]))?;
    let def = source_name.definition();
    let mut statement = Statement::from_sql("SELECT ");
    statement.push_sql(def.count_expression);
    statement.push_sql(" AS records FROM ");
    statement.push_sql(def.table);
    append_where(
        &mut statement,
        def,
        TelemetryReadWindow {
            project_id,
            since,
            until,
        },
    );
    append_owners_in(&mut statement, def, &[service_id.to_string()]);
    if let Some(version) = version.filter(|v| !v.is_empty()) {
        statement.push_sql(" AND ");
        append_record_version(&mut statement, source_name);
        statement.push_sql(" = ");
        statement.push_text_param(version, ParamOptions::plain());
    }
    Some(statement)
}

/// Counts a telemetry store's records in `[since, until]` (`TelemetryLeakFixReads.countRecords`).
#[allow(clippy::too_many_arguments)]
pub async fn count_records(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    store_kind: &str,
    source: Option<TelemetrySampleSource>,
    service_id: &str,
    since: DateTime<Utc>,
    until: DateTime<Utc>,
    version: Option<&str>,
) -> Result<u64, String> {
    if until <= since {
        return Ok(0);
    }
    let Some(statement) = build_record_count_statement(
        project_id, store_kind, source, service_id, since, until, version,
    ) else {
        return Ok(0);
    };
    let settings = QuerySettings {
        max_execution_time_secs: Some(LEAK_RECORD_COUNT_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        bound_scan_memory: true,
        ..QuerySettings::default()
    };
    let rows = clickhouse
        .query_statement_json_values(&statement, &settings)
        .await
        .map_err(|e| e.to_string())?;
    Ok(read_ch_count(rows.first().and_then(|r| r.get("records"))))
}

/// Reads the newest records at each place in `[since, until]` and counts how many still hold
/// the data (`TelemetryLeakFixReads.findDataAtPlaces`).
#[allow(clippy::too_many_arguments)]
pub async fn find_data_at_places(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    store_kind: &str,
    service_id: &str,
    places: &[LeakPlaceToRead],
    since: DateTime<Utc>,
    until: DateTime<Utc>,
    version: Option<&str>,
    setup: &ScanSetup,
) -> Result<LeakDataFound, String> {
    let mut found = LeakDataFound::default();
    if !is_provable_leak_store_kind(Some(store_kind)) || until <= since {
        return Ok(found);
    }

    let settings = occurrence_query_settings();
    let mut versions: Vec<String> = Vec::new();

    for place in places {
        let Some(plan) = plan_occurrence_read(Some(store_kind), Some(&place.location)) else {
            continue;
        };
        let mut model = server_model_rereads_for_setup(place.is_found_by_model, setup).await;
        if let Some(reason) = model.as_ref().filter(|m| !m.is_available()).map(|m| {
            m.unavailable_reason()
                .unwrap_or("the model could not start on this server")
        }) {
            return Err(format!(
                "The names-and-addresses model cannot read the records at {}: {reason}.",
                place.location
            ));
        }

        let caps =
            TelemetrySampleCaps::for_source(plan.source, Some(setup.limits.max_bytes_per_object));
        let redacted_as = place.redacted_as.as_deref().unwrap_or_default();
        let prefilter = if model.is_some() || !redacted_as.is_empty() {
            None
        } else {
            get_occurrence_prefilter(&place.data_type_id, &place.location, setup)
        };
        let statement = build_telemetry_occurrence_statement(&OccurrenceStatementInput {
            window: TelemetryReadWindow {
                project_id,
                since,
                until,
            },
            plan: &plan,
            owner_id: service_id,
            limit: get_occurrence_read_limit(&plan, &[]),
            caps,
            records: &[],
            prefilter: prefilter.as_deref(),
            service_version: version,
            reads_service_version: true,
        });
        let raw_rows = clickhouse
            .query_statement_json_values(&statement, &settings)
            .await
            .map_err(|e| e.to_string())?;
        let rows: Vec<Map<String, Value>> = raw_rows
            .into_iter()
            .filter_map(|v| match v {
                Value::Object(map) => Some(map),
                _ => None,
            })
            .collect();

        if let Some(m) = model.take() {
            let values = read_values_at_location(plan.source, &rows, &place.location, caps);
            model = Some(model_rereads_read_async(m, values).await);
        }

        let matcher = build_occurrence_matcher_with_model(
            &place.data_type_id,
            &place.location,
            setup,
            model.as_ref().map(|m| m as &dyn ModelRecognitions),
        );

        for row in rows {
            let values = read_telemetry_record_values(plan.source, &row, caps);
            // A record whose value there the model had no time for is not counted.
            if model.as_ref().is_some_and(|m| {
                values.iter().any(|val| {
                    val.location == place.location
                        && !val.value.trim().is_empty()
                        && !m.is_read(&val.value)
                })
            }) {
                continue;
            }
            found.records_read += 1;
            let holds_data = values.iter().any(|val| {
                val.location == place.location
                    && ((!redacted_as.is_empty() && val.value == redacted_as)
                        || matcher(&val.value).is_some())
            });
            if holds_data {
                found.records_with_data += 1;
                if let Some(ver) = read_row_version(&row) {
                    if !versions.contains(&ver) {
                        versions.push(ver);
                    }
                }
            }
        }
    }

    found.versions = versions;
    Ok(found)
}

fn read_row_version(row: &Map<String, Value>) -> Option<String> {
    row.get("readServiceVersion")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    #[test]
    fn picks_and_sums_value_count_rows_respecting_hour_boundary_and_version() {
        let hour = Utc
            .with_ymd_and_hms(2026, 12, 1, 10, 0, 0)
            .single()
            .unwrap_or_default();
        let since = Utc
            .with_ymd_and_hms(2026, 12, 1, 10, 30, 0)
            .single()
            .unwrap_or_default();
        let rows = vec![
            // Same hour, last changed BEFORE since -> excluded.
            ScrubRuleValueCountRow {
                scrub_rule_id: "r1".to_string(),
                service_id: "svc-1".to_string(),
                service_version: "2.0.0".to_string(),
                hour: Some(hour),
                value_count: 5,
                last_changed_at: Some(
                    Utc.with_ymd_and_hms(2026, 12, 1, 10, 10, 0)
                        .single()
                        .unwrap_or_default(),
                ),
            },
            // Same hour, last changed AFTER since -> included.
            ScrubRuleValueCountRow {
                scrub_rule_id: "r1".to_string(),
                service_id: "SVC-1".to_string(),
                service_version: "2.0.0".to_string(),
                hour: Some(hour),
                value_count: 3,
                last_changed_at: Some(
                    Utc.with_ymd_and_hms(2026, 12, 1, 10, 45, 0)
                        .single()
                        .unwrap_or_default(),
                ),
            },
            // Next hour, higher count on 2.1.0.
            ScrubRuleValueCountRow {
                scrub_rule_id: "r1".to_string(),
                service_id: "svc-1".to_string(),
                service_version: "2.1.0".to_string(),
                hour: Some(
                    Utc.with_ymd_and_hms(2026, 12, 1, 11, 0, 0)
                        .single()
                        .unwrap_or_default(),
                ),
                value_count: 9,
                last_changed_at: None,
            },
        ];

        let all = sum_value_count_rows(&pick_value_count_rows(&rows, "svc-1", since, None));
        assert_eq!(all.values_changed, 12);
        assert_eq!(all.versions, vec!["2.1.0".to_string(), "2.0.0".to_string()]);

        let only_v2 =
            sum_value_count_rows(&pick_value_count_rows(&rows, "svc-1", since, Some("2.0.0")));
        assert_eq!(only_v2.values_changed, 3);
        assert_eq!(only_v2.versions, vec!["2.0.0".to_string()]);
    }

    #[test]
    fn session_replay_traffic_source_breaks_ties_logs_spans_sessions() {
        assert_eq!(
            leak_traffic_source(
                Some(kind::TELEMETRY_SESSION_REPLAYS),
                &[
                    "logs.attributes.email".to_string(),
                    "spans.attributes.ssn".to_string(),
                ]
            ),
            Some(TelemetrySampleSource::RumLogs)
        );
        assert_eq!(
            leak_traffic_source(
                Some(kind::TELEMETRY_SESSION_REPLAYS),
                &[
                    "sessions.identifiedUserLabel".to_string(),
                    "sessions.tags.phone".to_string(),
                ]
            ),
            Some(TelemetrySampleSource::RumSessions)
        );
        assert_eq!(
            leak_store_noun(Some(kind::TELEMETRY_METRICS), &[]),
            "data points"
        );
    }

    #[test]
    fn readable_place_allows_redact_attribute_and_rejects_remove_or_drop() {
        let base = TelemetryLeakFixPlace {
            finding_id: Uuid::nil().to_string(),
            data_type_id: "email-address".to_string(),
            location: "attributes.user.email".to_string(),
            scrub_rule_ids: Vec::new(),
            last_seen_at: None,
            metric_rule: None,
            is_found_by_model: None,
        };
        assert!(is_readable_leak_place(Some(kind::TELEMETRY_METRICS), &base));

        let redact = TelemetryLeakFixPlace {
            metric_rule: Some(TelemetryLeakFixMetricRule {
                id: Uuid::nil().to_string(),
                rule_type: "RedactAttribute".to_string(),
                replacement: Some("[MASKED]".to_string()),
            }),
            ..base.clone()
        };
        assert!(is_readable_leak_place(
            Some(kind::TELEMETRY_METRICS),
            &redact
        ));
        assert_eq!(
            to_leak_place_to_read(&redact).redacted_as.as_deref(),
            Some("[MASKED]")
        );

        let remove = TelemetryLeakFixPlace {
            metric_rule: Some(TelemetryLeakFixMetricRule {
                id: Uuid::nil().to_string(),
                rule_type: "RemoveAttribute".to_string(),
                replacement: None,
            }),
            ..base
        };
        assert!(!is_readable_leak_place(
            Some(kind::TELEMETRY_METRICS),
            &remove
        ));
    }

    #[test]
    fn read_ch_count_parses_numbers_and_strings_and_clamps_invalid_to_zero() {
        assert_eq!(read_ch_count(None), 0);
        assert_eq!(read_ch_count(Some(&serde_json::json!(null))), 0);
        assert_eq!(read_ch_count(Some(&serde_json::json!(15u64))), 15);
        assert_eq!(read_ch_count(Some(&serde_json::json!(-4))), 0);
        assert_eq!(read_ch_count(Some(&serde_json::json!(9.75))), 9);
        assert_eq!(read_ch_count(Some(&serde_json::json!(" 24 "))), 24);
        assert_eq!(read_ch_count(Some(&serde_json::json!(" 8.9 "))), 8);
        assert_eq!(read_ch_count(Some(&serde_json::json!("-1.5"))), 0);
        assert_eq!(read_ch_count(Some(&serde_json::json!("inf"))), 0);
        assert_eq!(read_ch_count(Some(&serde_json::json!("bad"))), 0);
    }
}
