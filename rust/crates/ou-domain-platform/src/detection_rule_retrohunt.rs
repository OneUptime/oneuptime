//! Retrohunt: a detection rule run over past security events to see what it would have found
//! (`DetectionRuleAPI.ts` `POST /detection-rule/retrohunt`, `DetectionRuleRetrohunt.ts`,
//! `Types/SecurityEvent/DetectionRetrohunt.ts`).

use crate::caller::RequestHeaders;
use crate::caller_guard::{first_refusal, Check, Envelope};
use crate::dashboards_integrations::dashboard_pg_service;
use crate::detection_reads::{
    check_read_fits, push_second, read_date, read_number, read_text, DetectionMatchGroup,
};
use crate::detection_rule_exceptions::{
    and_restrictions, exceptions_filter, exceptions_match, load_exceptions_for_project,
};
use crate::detection_rule_routes::{attribute_is, hidden_value_marker};
use crate::refused_telemetry::{
    get_refused_telemetry_between, read_refused_telemetry_for_project, RefusedTelemetry,
};
use crate::security_arrivals::iso;
use crate::security_data::SECURITY_EVENT_READ;
use crate::security_data_hooks::common::{id_of, object, select, table, text_of};
use crate::security_event_rows::project_retention_days;
use crate::security_event_scope::{event_filter, push_event_filter};
use crate::security_signals::entities::{
    entity_as_actionable, infer_security_entity_type, security_entity_type_for_field,
    SecurityEntity, ENTITY_OTHER,
};
use crate::sigma_clickhouse::{
    compile, distinct_count_expression, field_expression, field_has_value,
    holds_shared_scrub_placeholder,
};
use crate::sigma_correlations::{
    Correlation, CorrelationMatches, CorrelationRead, TEMPORAL_CANDIDATE_LIMIT,
};
use crate::state::PlatformDomainState;
use crate::PlatformError;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_cache::ValkeyCacheBackend;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ClickHouseError, QuerySettings,
    Statement, READ_TOOK_TOO_LONG,
};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{InteractionProps, PgRow, PgService};
use ou_security::log_parsers::scrubbed::USER_HIDDEN_BY_SCRUB_RULE;
use ou_security::sigma::{DetectionRuleDefinition, SigmaCorrelationType};
use ou_security_rules::reader::RuleReader;
use ou_wire::ExceptionCode;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// The periods a retrohunt reads, in hours: the last day, week, and month.
pub const DETECTION_RETROHUNT_PERIODS_IN_HOURS: [i64; 3] = [24, 24 * 7, 24 * 30];
/// Default retrohunt period in hours (7 days).
pub const DETECTION_RETROHUNT_DEFAULT_PERIOD_IN_HOURS: i64 = 24 * 7;
/// Maximum groups listed in a retrohunt response.
pub const DETECTION_RETROHUNT_MAX_GROUPS: usize = 50;

const MATCH_COUNT_THRESHOLD_MIN: i64 = 1;
const MATCH_COUNT_THRESHOLD_MAX: i64 = 1_000_000;
const EVALUATION_INTERVAL_MIN_IN_MINUTES: i64 = 1;
const EVALUATION_INTERVAL_MAX_IN_MINUTES: i64 = 1_440;
const SECONDS_IN_A_DAY: i64 = 24 * 60 * 60;

static RETROHUNT_CHECKS: [Check; 5] = [
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Member,
    Check::CanRead(
        "DetectionRule",
        "Running a rule on past events takes a role that can read detection rules.",
    ),
    Check::Permitted(
        SECURITY_EVENT_READ,
        "Running a rule on past events takes a role that can read security events.",
    ),
];

fn thrown_db_error(error: ou_db_pg::DbError) -> PlatformError {
    PlatformError::Thrown {
        code: error.exception_code(),
        message: error.to_string(),
    }
}

fn bad_data(message: impl Into<String>) -> PlatformError {
    PlatformError::Thrown {
        code: ExceptionCode::BadDataException,
        message: message.into(),
    }
}

/// Whether `hours` is one of the allowed retrohunt periods (`isDetectionRetrohuntPeriod`).
pub fn is_detection_retrohunt_period(hours: f64) -> Option<i64> {
    if !hours.is_finite() || hours.fract() != 0.0 {
        return None;
    }
    let whole = hours as i64;
    DETECTION_RETROHUNT_PERIODS_IN_HOURS
        .contains(&whole)
        .then_some(whole)
}

/// What a retrohunt is asked: the rule, as saved or as the form holds it.
#[derive(Debug, Clone, Default)]
pub struct DetectionRetrohuntRule {
    /// A saved rule's id: its exceptions apply, and a correlation never reads the rule itself.
    pub id: Option<Uuid>,
    /// Rule Sigma YAML.
    pub sigma_rule_yaml: String,
    /// Optional group-by field.
    pub group_by_field: Option<String>,
    /// Optional distinct-count field.
    pub distinct_count_field: Option<String>,
    /// Optional match-count threshold.
    pub match_count_threshold: Option<f64>,
    /// Optional evaluation interval in minutes.
    pub evaluation_interval_in_minutes: Option<f64>,
}

/// How a single rule is counted, read from the request and checked (`DetectionRetrohuntCounting`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectionRetrohuntCounting {
    /// Counting window in minutes.
    pub window_in_minutes: i64,
    /// Match-count threshold.
    pub threshold: i64,
    /// Group-by field (trimmed; empty when ungrouped).
    pub group_by_field: String,
    /// Distinct-count field (trimmed; empty when counting events).
    pub distinct_count_field: String,
}

/// A First seen rule's history before the period (`DetectionRetrohuntFirstSeenHistory`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetectionRetrohuntFirstSeenHistory {
    /// How far back the rule needed to look.
    pub lookback_in_seconds: i64,
    /// How much of that history the project still keeps.
    pub kept_lookback_in_seconds: i64,
}

/// What the answer says of the events the project keeps (`DetectionRetrohuntKept`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DetectionRetrohuntKept {
    /// Project retention in days.
    pub retention_in_days: Option<i64>,
    /// Where kept events start when the period starts before them.
    pub kept_from: Option<DateTime<Utc>>,
    /// For a First seen rule whose lookback reaches past kept events.
    pub first_seen_history: Option<DetectionRetrohuntFirstSeenHistory>,
}

/// What a single rule that counts per value could not count (`DetectionRetrohuntUncounted`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectionRetrohuntUncounted {
    /// The rule's Group By Field.
    pub field: String,
    /// Uncounted matching events (excluding skipped).
    pub event_count: i64,
    /// Uncounted events whose value was hidden by a scrub rule in logs.
    pub hidden_in_logs_count: i64,
    /// Uncounted events whose value was hidden by a scrub rule in traces.
    pub hidden_in_traces_count: i64,
}

/// One group returned by a retrohunt (`DetectionRetrohuntGroup`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectionRetrohuntGroup {
    /// Group value (empty for ungrouped rules).
    pub value: String,
    /// Entity type (`User`, `Host`, `IP Address`, etc.), or empty.
    pub entity_type: String,
    /// Windows fired in; 1 for correlation groups.
    pub fired_count: i64,
    /// Events behind those firings.
    pub event_count: i64,
    /// Start of the first firing window; `None` for correlations.
    pub first_fired_at: Option<DateTime<Utc>>,
    /// Start of the last firing window; `None` for correlations.
    pub last_fired_at: Option<DateTime<Utc>>,
    /// Sample message.
    pub sample_message: String,
    /// Correlation summary sentence (empty for single rules).
    pub summary: String,
}

/// Complete retrohunt result (`DetectionRetrohuntResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectionRetrohuntResult {
    /// Period start.
    pub start_time: DateTime<Utc>,
    /// Period end.
    pub end_time: DateTime<Utc>,
    /// Requested period in hours.
    pub period_in_hours: i64,
    /// Kept-events metadata.
    pub kept: DetectionRetrohuntKept,
    /// Whether the rule is a correlation.
    pub is_correlation: bool,
    /// Counting window in minutes (0 for correlations).
    pub window_in_minutes: i64,
    /// Counting threshold (`None` for correlations).
    pub threshold: Option<i64>,
    /// Total firings.
    pub fired_count: i64,
    /// Distinct firing groups.
    pub group_count: i64,
    /// Events behind firings.
    pub event_count: i64,
    /// Total matching events left by exceptions (`None` for correlations).
    pub matched_event_count: Option<i64>,
    /// Active exceptions that applied.
    pub exception_count: usize,
    /// Matching events skipped by exceptions (`None` for correlations).
    pub skipped_event_count: Option<i64>,
    /// Firings prevented by exceptions (`None` for correlations).
    pub prevented_fired_count: Option<i64>,
    /// Top firing groups, capped at `DETECTION_RETROHUNT_MAX_GROUPS`.
    pub groups: Vec<DetectionRetrohuntGroup>,
    /// Whether more groups fired than are listed.
    pub has_more_groups: bool,
    /// Candidate limit if a temporal correlation was capped.
    pub candidate_limit: Option<usize>,
    /// Uncounted events when counting per value leaves out empty values.
    pub uncounted: Option<DetectionRetrohuntUncounted>,
    /// Refused telemetry stretches overlapping the period.
    pub refused_telemetry: Vec<RefusedTelemetry>,
}

/// One row from the single-rule retrohunt query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SingleRuleRow {
    /// Group value.
    pub group_value: String,
    /// Windows fired.
    pub fired_count: i64,
    /// Events in firing windows.
    pub event_count: i64,
    /// First firing window.
    pub first_fired_at: Option<DateTime<Utc>>,
    /// Last firing window.
    pub last_fired_at: Option<DateTime<Utc>>,
    /// Sample message.
    pub sample_message: String,
    /// Firings prevented by exceptions.
    pub prevented_count: i64,
    /// Matching events skipped by exceptions.
    pub skipped_count: i64,
    /// Matching events not skipped.
    pub matched_count: i64,
    /// Total firings across all groups.
    pub total_fired: i64,
    /// Total distinct firing groups.
    pub total_groups: i64,
    /// Total events behind firings across all groups.
    pub total_events: i64,
    /// Total firings prevented across all groups.
    pub total_prevented: i64,
    /// Total skipped events across all groups.
    pub total_skipped: i64,
    /// Total kept matched events across all groups.
    pub total_matched: i64,
}

/// Whether a single rule leaves out events with no value for its group field
/// (`leavesOutEventsWithNoValue`).
pub fn leaves_out_events_with_no_value(counting: &DetectionRetrohuntCounting) -> bool {
    if counting.group_by_field.trim().is_empty() {
        return false;
    }
    if !counting.distinct_count_field.trim().is_empty() {
        return true;
    }
    counting.threshold > 1
}

fn read_whole_number(
    value: Option<f64>,
    default_value: i64,
    min: i64,
    max: i64,
    message: &str,
) -> Result<i64, PlatformError> {
    let Some(value) = value else {
        return Ok(default_value);
    };
    if !value.is_finite() || value.fract() != 0.0 {
        return Err(bad_data(message));
    }
    let whole = value as i64;
    if whole < min || whole > max {
        return Err(bad_data(message));
    }
    Ok(whole)
}

/// Reads and validates a single rule's counting parameters (`readDetectionRetrohuntCounting`).
///
/// # Errors
///
/// Returns `BadDataException` when interval or threshold is out of range.
pub fn read_detection_retrohunt_counting(
    rule: &DetectionRetrohuntRule,
) -> Result<DetectionRetrohuntCounting, PlatformError> {
    let window_in_minutes = read_whole_number(
        rule.evaluation_interval_in_minutes,
        1,
        EVALUATION_INTERVAL_MIN_IN_MINUTES,
        EVALUATION_INTERVAL_MAX_IN_MINUTES,
        &format!(
            "Evaluation interval must be a whole number of minutes between {EVALUATION_INTERVAL_MIN_IN_MINUTES} and {EVALUATION_INTERVAL_MAX_IN_MINUTES}."
        ),
    )?;
    let threshold = read_whole_number(
        rule.match_count_threshold,
        1,
        MATCH_COUNT_THRESHOLD_MIN,
        MATCH_COUNT_THRESHOLD_MAX,
        &format!(
            "Match count threshold must be a whole number between {MATCH_COUNT_THRESHOLD_MIN} and {MATCH_COUNT_THRESHOLD_MAX}."
        ),
    )?;
    Ok(DetectionRetrohuntCounting {
        window_in_minutes,
        threshold,
        group_by_field: rule
            .group_by_field
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_string(),
        distinct_count_field: rule
            .distinct_count_field
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_string(),
    })
}

/// Computes what the retrohunt reports about kept events and First seen history
/// (`getDetectionRetrohuntKept`).
pub fn get_detection_retrohunt_kept(
    retention_in_days: i64,
    start_time: DateTime<Utc>,
    end_time: DateTime<Utc>,
    definition: &DetectionRuleDefinition,
) -> DetectionRetrohuntKept {
    let kept_from = end_time - Duration::seconds(retention_in_days * SECONDS_IN_A_DAY);
    let mut first_seen_history = None;

    if let DetectionRuleDefinition::Correlation { correlation, .. } = definition {
        if correlation.correlation_type == SigmaCorrelationType::NewValue {
            let lookback_in_seconds = correlation.timespan_in_seconds;
            let available =
                (start_time.timestamp_millis() - kept_from.timestamp_millis()).div_euclid(1000);
            let kept_lookback_in_seconds = available.clamp(0, lookback_in_seconds);
            if kept_lookback_in_seconds < lookback_in_seconds {
                first_seen_history = Some(DetectionRetrohuntFirstSeenHistory {
                    lookback_in_seconds,
                    kept_lookback_in_seconds,
                });
            }
        }
    }

    DetectionRetrohuntKept {
        retention_in_days: Some(retention_in_days),
        kept_from: (start_time < kept_from).then_some(kept_from),
        first_seen_history,
    }
}

/// Entity type of a retrohunt group's value (`getRetrohuntEntityType`).
pub fn get_retrohunt_entity_type(group_by_field: Option<&str>, value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    let entity_type = security_entity_type_for_field(group_by_field)
        .unwrap_or_else(|| infer_security_entity_type(value));
    let actionable = entity_as_actionable(&SecurityEntity::new(entity_type, value));
    match actionable {
        Some(entity) if entity.entity_type != ENTITY_OTHER => entity.entity_type,
        _ => String::new(),
    }
}

fn append_kept_at(stmt: &mut Statement, kept_at: Option<DateTime<Utc>>) {
    if let Some(at) = kept_at {
        stmt.push_sql(" AND retentionDate >= ");
        push_second(stmt, at);
    }
}

/// Inputs for building ClickHouse single-rule and uncounted retrohunt statements.
#[derive(Debug, Clone, Copy)]
pub struct SingleRuleRetrohuntQuery<'a> {
    /// Target ClickHouse database name.
    pub database: &'a str,
    /// Project owning the detection rule.
    pub project_id: Uuid,
    /// Compiled Sigma WHERE predicate for the rule.
    pub rule_where: &'a Statement,
    /// Window and grouping parameters for the retrohunt.
    pub counting: &'a DetectionRetrohuntCounting,
    /// Optional compiled exception predicate for skipped events.
    pub skipped: Option<&'a Statement>,
    /// Telemetry service visibility filter for the caller.
    pub service_filter: &'a TelemetryServiceFilter,
    /// Inclusive start of the retrohunt window.
    pub start_time: DateTime<Utc>,
    /// Exclusive end of the retrohunt window.
    pub end_time: DateTime<Utc>,
    /// Maximum number of groups to return (used by single-rule retrohunt queries).
    pub max_groups: usize,
    /// Optional retention watermark.
    pub kept_at: Option<DateTime<Utc>>,
}

/// Builds the ClickHouse query for a single-rule retrohunt (`buildSingleRuleRetrohuntStatement`).
pub fn build_single_rule_retrohunt_statement(query: &SingleRuleRetrohuntQuery<'_>) -> Statement {
    let &SingleRuleRetrohuntQuery {
        database,
        project_id,
        rule_where,
        counting,
        skipped,
        service_filter,
        start_time,
        end_time,
        max_groups,
        kept_at,
    } = query;
    let mut windows = Statement::from_sql("WITH ");
    if let Some(skipped) = skipped {
        windows.push_sql("(");
        windows.append(skipped);
        windows.push_sql(")");
    } else {
        windows.push_sql("false");
    }
    windows.push_sql(" AS __skipped SELECT toStartOfInterval(time, toIntervalMinute(");
    windows.push_param(ChParamType::Int64, counting.window_in_minutes.to_string());
    windows.push_sql(")) AS __window, ");

    if !counting.group_by_field.is_empty() {
        windows.push_sql("toString(");
        windows.append(&field_expression(&counting.group_by_field));
        windows.push_sql(")");
    } else {
        windows.push_sql("''");
    }

    windows.push_sql(
        " AS __group, countIf(NOT __skipped) AS __kept, count() AS __all, anyIf(message, NOT __skipped) AS __sample, ",
    );

    if !counting.distinct_count_field.is_empty() {
        let distinct = distinct_count_expression(&counting.distinct_count_field);
        windows.push_sql("uniqExactIf(nullIf(");
        windows.append(&distinct);
        windows.push_sql(", ''), NOT __skipped) AS __keptDistinct, uniqExact(nullIf(");
        windows.append(&distinct);
        windows.push_sql(", '')) AS __allDistinct, ");
    } else {
        windows.push_sql("__kept AS __keptDistinct, __all AS __allDistinct, ");
    }

    windows.push_sql("(__kept > 0 AND __keptDistinct >= ");
    windows.push_param(ChParamType::Int64, counting.threshold.to_string());
    windows.push_sql(") AS __fired, (__all > 0 AND __allDistinct >= ");
    windows.push_param(ChParamType::Int64, counting.threshold.to_string());
    windows.push_sql(") AS __firedWithout FROM ");
    windows.push_identifier(database);
    windows.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    windows.push_param(ChParamType::String, project_id.to_string());
    windows.push_sql(" AND time >= ");
    windows.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(start_time),
    );
    windows.push_sql(" AND time < ");
    windows.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(end_time),
    );
    windows.push_sql(" AND (");
    windows.append(rule_where);
    windows.push_sql(")");
    append_kept_at(&mut windows, kept_at);

    if leaves_out_events_with_no_value(counting) {
        windows.push_sql(" AND (");
        windows.append(&field_has_value(&counting.group_by_field));
        windows.push_sql(")");
    }

    push_event_filter(&mut windows, service_filter);
    windows.push_sql(" GROUP BY __window, __group");

    let mut groups = Statement::from_sql(
        "SELECT __group AS groupValue, countIf(__fired) AS firedCount, sumIf(__kept, __fired) AS eventCount, minIf(__window, __fired) AS firstFiredAt, maxIf(__window, __fired) AS lastFiredAt, argMaxIf(__sample, __window, __fired) AS sampleMessage, countIf(__firedWithout AND NOT __fired) AS preventedCount, sum(__all - __kept) AS skippedCount, sum(__kept) AS matchedCount FROM (",
    );
    groups.append(&windows);
    groups.push_sql(") GROUP BY __group");

    let mut stmt = Statement::from_sql(
        "SELECT groupValue, firedCount, eventCount, firstFiredAt, lastFiredAt, sampleMessage, preventedCount, skippedCount, matchedCount, sum(firedCount) OVER () AS totalFired, countIf(firedCount > 0) OVER () AS totalGroups, sum(eventCount) OVER () AS totalEvents, sum(preventedCount) OVER () AS totalPrevented, sum(skippedCount) OVER () AS totalSkipped, sum(matchedCount) OVER () AS totalMatched FROM (",
    );
    stmt.append(&groups);
    stmt.push_sql(") ORDER BY firedCount DESC, eventCount DESC, groupValue ASC LIMIT ");
    stmt.push_param(ChParamType::Int64, max_groups.to_string());
    stmt
}

/// Builds the ClickHouse query for events a single rule that counts per value left out
/// (`buildUncountedRetrohuntStatement`).
pub fn build_uncounted_retrohunt_statement(
    query: &SingleRuleRetrohuntQuery<'_>,
) -> Option<Statement> {
    let &SingleRuleRetrohuntQuery {
        database,
        project_id,
        rule_where,
        counting,
        skipped,
        service_filter,
        start_time,
        end_time,
        kept_at,
        ..
    } = query;
    if !leaves_out_events_with_no_value(counting) {
        return None;
    }

    let marker = hidden_value_marker(&counting.group_by_field);
    let mut stmt = Statement::from_sql("WITH ");
    if let Some(skipped) = skipped {
        stmt.push_sql("(");
        stmt.append(skipped);
        stmt.push_sql(")");
    } else {
        stmt.push_sql("false");
    }
    stmt.push_sql(" AS __skipped, (");
    attribute_is(&mut stmt, marker.hidden_key, USER_HIDDEN_BY_SCRUB_RULE);
    if let Some(column) = marker.stored_in {
        stmt.push_sql(" OR ");
        stmt.append(&holds_shared_scrub_placeholder(column));
    }
    stmt.push_sql(") AS __hidden, ");
    attribute_is(&mut stmt, marker.in_key, marker.in_traces);
    stmt.push_sql(
        " AS __inTraces SELECT countIf(NOT __skipped) AS eventCount, countIf(NOT __skipped AND __hidden AND NOT __inTraces) AS hiddenInLogsCount, countIf(NOT __skipped AND __hidden AND __inTraces) AS hiddenInTracesCount FROM ",
    );
    stmt.push_identifier(database);
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(start_time),
    );
    stmt.push_sql(" AND time < ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(end_time),
    );
    stmt.push_sql(" AND (");
    stmt.append(rule_where);
    stmt.push_sql(") AND NOT (");
    stmt.append(&field_has_value(&counting.group_by_field));
    stmt.push_sql(")");
    append_kept_at(&mut stmt, kept_at);
    push_event_filter(&mut stmt, service_filter);
    Some(stmt)
}

fn read_retrohunt_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    read_date(value).filter(|dt| dt.timestamp_millis() > 0)
}

/// Parses rows returned by [`build_single_rule_retrohunt_statement`].
pub fn read_single_rule_retrohunt_rows(rows: &[Value]) -> Vec<SingleRuleRow> {
    rows.iter()
        .map(|row| SingleRuleRow {
            group_value: read_text(row.get("groupValue")),
            fired_count: read_number(row.get("firedCount")),
            event_count: read_number(row.get("eventCount")),
            first_fired_at: read_retrohunt_date(row.get("firstFiredAt")),
            last_fired_at: read_retrohunt_date(row.get("lastFiredAt")),
            sample_message: read_text(row.get("sampleMessage")),
            prevented_count: read_number(row.get("preventedCount")),
            skipped_count: read_number(row.get("skippedCount")),
            matched_count: read_number(row.get("matchedCount")),
            total_fired: read_number(row.get("totalFired")),
            total_groups: read_number(row.get("totalGroups")),
            total_events: read_number(row.get("totalEvents")),
            total_prevented: read_number(row.get("totalPrevented")),
            total_skipped: read_number(row.get("totalSkipped")),
            total_matched: read_number(row.get("totalMatched")),
        })
        .collect()
}

/// Parses the row returned by [`build_uncounted_retrohunt_statement`].
pub fn read_uncounted_retrohunt_row(
    row: Option<&Value>,
    counting: &DetectionRetrohuntCounting,
) -> Option<DetectionRetrohuntUncounted> {
    let row = row?;
    let event_count = read_number(row.get("eventCount"));
    if event_count <= 0 {
        return None;
    }
    Some(DetectionRetrohuntUncounted {
        field: counting.group_by_field.clone(),
        event_count,
        hidden_in_logs_count: read_number(row.get("hiddenInLogsCount")),
        hidden_in_traces_count: read_number(row.get("hiddenInTracesCount")),
    })
}

/// Time window, exception count, group limit, and retention metadata for summarizing a retrohunt.
#[derive(Debug, Clone)]
pub struct RetrohuntSummaryWindow {
    /// Number of rule exceptions active during the retrohunt.
    pub exception_count: usize,
    /// Inclusive start of the retrohunt window.
    pub start_time: DateTime<Utc>,
    /// Exclusive end of the retrohunt window.
    pub end_time: DateTime<Utc>,
    /// Requested lookback period in hours.
    pub period_in_hours: i64,
    /// Maximum number of groups included in the summary.
    pub max_groups: usize,
    /// Retention metadata for the project's events.
    pub kept: DetectionRetrohuntKept,
}

/// Summarizes single-rule retrohunt rows (`summarizeSingleRuleRetrohunt`).
pub fn summarize_single_rule_retrohunt(
    rows: &[SingleRuleRow],
    counting: &DetectionRetrohuntCounting,
    window: RetrohuntSummaryWindow,
    uncounted: Option<DetectionRetrohuntUncounted>,
) -> DetectionRetrohuntResult {
    let RetrohuntSummaryWindow {
        exception_count,
        start_time,
        end_time,
        period_in_hours,
        max_groups,
        kept,
    } = window;
    let first = rows.first();
    let fired: Vec<&SingleRuleRow> = rows.iter().filter(|row| row.fired_count > 0).collect();
    let total_groups = first.map_or(0, |row| row.total_groups);
    let shown = fired.len().min(max_groups);

    DetectionRetrohuntResult {
        start_time,
        end_time,
        period_in_hours,
        kept,
        is_correlation: false,
        window_in_minutes: counting.window_in_minutes,
        threshold: Some(counting.threshold),
        fired_count: first.map_or(0, |row| row.total_fired),
        group_count: total_groups,
        event_count: first.map_or(0, |row| row.total_events),
        matched_event_count: Some(first.map_or(0, |row| row.total_matched)),
        exception_count,
        skipped_event_count: Some(first.map_or(0, |row| row.total_skipped)),
        prevented_fired_count: Some(first.map_or(0, |row| row.total_prevented)),
        groups: fired
            .into_iter()
            .take(max_groups)
            .map(|row| DetectionRetrohuntGroup {
                value: row.group_value.clone(),
                entity_type: get_retrohunt_entity_type(
                    Some(&counting.group_by_field),
                    &row.group_value,
                ),
                fired_count: row.fired_count,
                event_count: row.event_count,
                first_fired_at: row.first_fired_at,
                last_fired_at: row.last_fired_at,
                sample_message: row.sample_message.clone(),
                summary: String::new(),
            })
            .collect(),
        has_more_groups: total_groups > i64::try_from(shown).unwrap_or(i64::MAX),
        candidate_limit: None,
        uncounted,
        refused_telemetry: Vec::new(),
    }
}

/// Summarizes correlation retrohunt matches (`summarizeCorrelationRetrohunt`).
pub fn summarize_correlation_retrohunt(
    matched: &CorrelationMatches,
    window: RetrohuntSummaryWindow,
    group_by_fields: &[String],
) -> DetectionRetrohuntResult {
    let RetrohuntSummaryWindow {
        exception_count,
        start_time,
        end_time,
        period_in_hours,
        max_groups,
        kept,
    } = window;
    let groups: &[DetectionMatchGroup] = &matched.groups;
    let event_count: i64 = groups.iter().map(|group| group.match_count).sum();
    let capped_count = i64::try_from(groups.len().min(max_groups)).unwrap_or(i64::MAX);

    DetectionRetrohuntResult {
        start_time,
        end_time,
        period_in_hours,
        kept,
        is_correlation: true,
        window_in_minutes: 0,
        threshold: None,
        fired_count: capped_count,
        group_count: capped_count,
        event_count,
        matched_event_count: None,
        exception_count,
        skipped_event_count: None,
        prevented_fired_count: None,
        groups: groups
            .iter()
            .take(max_groups)
            .map(|group| {
                let entity_type = match group.group_fields.as_deref() {
                    Some([(field, value)]) => get_retrohunt_entity_type(Some(field), value),
                    _ => get_retrohunt_entity_type(
                        (group_by_fields.len() == 1).then(|| group_by_fields[0].as_str()),
                        &group.group_value,
                    ),
                };
                DetectionRetrohuntGroup {
                    value: group.group_value.clone(),
                    entity_type,
                    fired_count: 1,
                    event_count: group.match_count,
                    first_fired_at: None,
                    last_fired_at: None,
                    sample_message: group.sample_message.clone(),
                    summary: group.summary.clone().unwrap_or_default(),
                }
            })
            .collect(),
        has_more_groups: groups.len() > max_groups,
        candidate_limit: matched.is_capped.then_some(TEMPORAL_CANDIDATE_LIMIT),
        uncounted: None,
        refused_telemetry: Vec::new(),
    }
}

/// Serializes [`DetectionRetrohuntResult`] to exact wire JSON (`detectionRetrohuntResultToJSON`).
pub fn retrohunt_result_to_json(result: &DetectionRetrohuntResult) -> Value {
    json!({
        "startTime": iso(result.start_time),
        "endTime": iso(result.end_time),
        "periodInHours": result.period_in_hours,
        "retentionInDays": result.kept.retention_in_days,
        "keptFrom": result.kept.kept_from.map(iso),
        "firstSeenHistory": result.kept.first_seen_history.map(|history| json!({
            "lookbackInSeconds": history.lookback_in_seconds,
            "keptLookbackInSeconds": history.kept_lookback_in_seconds,
        })),
        "isCorrelation": result.is_correlation,
        "windowInMinutes": result.window_in_minutes,
        "threshold": result.threshold,
        "firedCount": result.fired_count,
        "groupCount": result.group_count,
        "eventCount": result.event_count,
        "matchedEventCount": result.matched_event_count,
        "exceptionCount": result.exception_count,
        "skippedEventCount": result.skipped_event_count,
        "preventedFiredCount": result.prevented_fired_count,
        "hasMoreGroups": result.has_more_groups,
        "candidateLimit": result.candidate_limit,
        "uncounted": result.uncounted.as_ref().map(|uncounted| json!({
            "field": uncounted.field,
            "eventCount": uncounted.event_count,
            "hiddenInLogsCount": uncounted.hidden_in_logs_count,
            "hiddenInTracesCount": uncounted.hidden_in_traces_count,
        })),
        "refusedTelemetry": result.refused_telemetry,
        "groups": result.groups.iter().map(|group| json!({
            "value": group.value,
            "entityType": group.entity_type,
            "firedCount": group.fired_count,
            "eventCount": group.event_count,
            "firstFiredAt": group.first_fired_at.map(iso),
            "lastFiredAt": group.last_fired_at.map(iso),
            "sampleMessage": group.sample_message,
            "summary": group.summary,
        })).collect::<Vec<_>>(),
    })
}

fn source_restriction(filter: &TelemetryServiceFilter) -> Option<Statement> {
    let has_filter = filter
        .service_ids
        .as_ref()
        .is_some_and(|ids| !ids.is_empty())
        || filter
            .excluded_service_ids
            .as_ref()
            .is_some_and(|ids| !ids.is_empty());
    if !has_filter {
        return None;
    }
    let mut stmt = Statement::from_sql("1 = 1");
    push_event_filter(&mut stmt, filter);
    Some(stmt)
}

/// A hunt whose read ran out of time. Why is for the log: it names where ClickHouse runs.
fn hunt_took_too_long(detail: &str) -> PlatformError {
    tracing::warn!(error = detail, "the read of a retro-hunt ran out of time");
    PlatformError::Thrown {
        code: ExceptionCode::QueryTimeoutException,
        message: format!("{READ_TOOK_TOO_LONG} {detail}"),
    }
}

fn map_clickhouse_error(error: ClickHouseError) -> PlatformError {
    match error {
        ClickHouseError::Timeout(detail) => hunt_took_too_long(&detail),
        ClickHouseError::BadQuery(message) => bad_data(message),
        other => PlatformError::Internal(other.to_string()),
    }
}

fn map_correlation_error(message: String) -> PlatformError {
    let lower = message.to_lowercase();
    if lower.contains("timeout_exceeded") || lower.contains("query timeout") {
        return hunt_took_too_long(&message);
    }
    if message.contains("more values than one read can send")
        || message.contains("more watchlist values than one read can send")
    {
        return bad_data(message);
    }
    PlatformError::Internal(message)
}

/// Parses, resolves project references, binds watchlists, and compiles every Sigma rule
/// (`DetectionRuleRetrohunt.loadDefinition`).
///
/// # Errors
///
/// Returns `BadDataException` for invalid YAML, unresolved references, unknown watchlists, or
/// uncompilable Sigma rules; `Internal` on database read failures.
pub async fn load_retrohunt_definition(
    pool: &PgPool,
    project_id: Uuid,
    rule: &DetectionRetrohuntRule,
) -> Result<DetectionRuleDefinition, PlatformError> {
    if rule.sigma_rule_yaml.trim().is_empty() {
        return Err(bad_data("Sigma rule YAML is required."));
    }
    let mut reader = RuleReader::new(pool, project_id);
    let definition = reader
        .parse(rule.id, &rule.sigma_rule_yaml)
        .await
        .map_err(|error| {
            if error.starts_with("The project's other detection rules could not be read:") {
                PlatformError::Internal(error)
            } else {
                bad_data(error)
            }
        })?;
    let definition = reader.bind(definition).await.map_err(|error| {
        if error.starts_with("The watchlists could not be read:") {
            PlatformError::Internal(error)
        } else {
            bad_data(error)
        }
    })?;
    for sigma_rule in definition.rules() {
        compile(sigma_rule).map_err(bad_data)?;
    }
    Ok(definition)
}

/// Runs a retrohunt over past security events (`DetectionRuleRetrohunt.run`).
///
/// Parameters for executing a detection retrohunt against ClickHouse.
#[derive(Debug, Clone, Copy)]
pub struct DetectionRetrohuntInput<'a> {
    /// Project owning the detection rule.
    pub project_id: Uuid,
    /// Rule payload to evaluate.
    pub rule: &'a DetectionRetrohuntRule,
    /// Requested lookback period in hours (validated to 24, 168, or 720).
    pub period_in_hours_raw: f64,
    /// Telemetry service visibility filter for the caller.
    pub service_filter: &'a TelemetryServiceFilter,
    /// Reference timestamp for the end of the retrohunt window.
    pub now: DateTime<Utc>,
}

/// # Errors
///
/// Returns `BadDataException` for invalid inputs/YAML, `QueryTimeoutException` (504) on
/// ClickHouse query timeout, or `Internal` on backing store failures.
pub async fn run_detection_retrohunt(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    valkey: Option<&ValkeyCacheBackend>,
    input: &DetectionRetrohuntInput<'_>,
) -> Result<DetectionRetrohuntResult, PlatformError> {
    let &DetectionRetrohuntInput {
        project_id,
        rule,
        period_in_hours_raw,
        service_filter,
        now,
    } = input;
    let period_in_hours = is_detection_retrohunt_period(period_in_hours_raw)
        .ok_or_else(|| bad_data("Choose the last day, the last 7 days or the last 30 days."))?;
    let counting = read_detection_retrohunt_counting(rule)?;
    let definition = load_retrohunt_definition(pool, project_id, rule).await?;

    let end_time = now;
    let start_time = end_time - Duration::hours(period_in_hours);

    let retention_in_days = project_retention_days(pool, project_id)
        .await
        .map_err(PlatformError::Internal)?;
    let kept = get_detection_retrohunt_kept(retention_in_days, start_time, end_time, &definition);

    let exceptions = match rule.id {
        Some(rule_id) => load_exceptions_for_project(
            pool,
            project_id,
            &[rule_id],
            start_time,
            end_time,
            end_time,
        )
        .await
        .map_err(PlatformError::Internal)?
        .remove(&rule_id)
        .unwrap_or_default(),
        None => Vec::new(),
    };
    let skipped = exceptions_match(&exceptions);
    let exception_count = if skipped.is_some() {
        exceptions.len()
    } else {
        0
    };

    let mut result = match &definition {
        DetectionRuleDefinition::Correlation {
            correlation, steps, ..
        } => {
            let source_rest = source_restriction(service_filter);
            let exc_filter = exceptions_filter(&exceptions);
            let restrict_to = and_restrictions(source_rest.as_ref(), exc_filter.as_ref());
            let read = CorrelationRead {
                project_id,
                start: start_time,
                end: end_time,
                restrict_to: restrict_to.as_ref(),
                arrival: None,
                kept_at: end_time,
                retention_in_days,
                max_groups: DETECTION_RETROHUNT_MAX_GROUPS + 1,
            };
            let matched = read
                .find_matches(&Correlation { correlation, steps }, clickhouse)
                .await
                .map_err(map_correlation_error)?;
            summarize_correlation_retrohunt(
                &matched,
                RetrohuntSummaryWindow {
                    exception_count,
                    start_time,
                    end_time,
                    period_in_hours,
                    max_groups: DETECTION_RETROHUNT_MAX_GROUPS,
                    kept,
                },
                &correlation.group_by,
            )
        }
        DetectionRuleDefinition::Single {
            rule: parsed_rule, ..
        } => {
            let rule_where = compile(parsed_rule).map_err(bad_data)?;
            let query = SingleRuleRetrohuntQuery {
                database: clickhouse.database(),
                project_id,
                rule_where: &rule_where,
                counting: &counting,
                skipped: skipped.as_ref(),
                service_filter,
                start_time,
                end_time,
                max_groups: DETECTION_RETROHUNT_MAX_GROUPS + 1,
                kept_at: Some(end_time),
            };
            let statement = build_single_rule_retrohunt_statement(&query);
            check_read_fits(&statement).map_err(bad_data)?;
            let rows = clickhouse
                .query_statement_json_values(&statement, &QuerySettings::interactive())
                .await
                .map_err(map_clickhouse_error)?;

            let uncounted =
                if let Some(uncounted_stmt) = build_uncounted_retrohunt_statement(&query) {
                    check_read_fits(&uncounted_stmt).map_err(bad_data)?;
                    let uncounted_rows = clickhouse
                        .query_statement_json_values(&uncounted_stmt, &QuerySettings::interactive())
                        .await
                        .map_err(map_clickhouse_error)?;
                    read_uncounted_retrohunt_row(uncounted_rows.first(), &counting)
                } else {
                    None
                };

            summarize_single_rule_retrohunt(
                &read_single_rule_retrohunt_rows(&rows),
                &counting,
                RetrohuntSummaryWindow {
                    exception_count,
                    start_time,
                    end_time,
                    period_in_hours,
                    max_groups: DETECTION_RETROHUNT_MAX_GROUPS,
                    kept,
                },
                uncounted,
            )
        }
    };

    let all_refusals = read_refused_telemetry_for_project(pool, valkey, project_id, end_time).await;
    result.refused_telemetry =
        get_refused_telemetry_between(&all_refusals, start_time, end_time, end_time);
    Ok(result)
}

fn read_optional_number(
    body: &Value,
    key: &str,
    label: &str,
) -> Result<Option<f64>, PlatformError> {
    let Some(value) = body.get(key) else {
        return Ok(None);
    };
    match value {
        Value::Null => Ok(None),
        Value::String(text) if text.is_empty() => Ok(None),
        Value::Number(num) => num
            .as_f64()
            .filter(|n| n.is_finite())
            .map(Some)
            .ok_or_else(|| bad_data(format!("{label} must be a number."))),
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Ok(Some(0.0));
            }
            trimmed
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .map(Some)
                .ok_or_else(|| bad_data(format!("{label} must be a number.")))
        }
        Value::Bool(flag) => Ok(Some(if *flag { 1.0 } else { 0.0 })),
        _ => Err(bad_data(format!("{label} must be a number."))),
    }
}

fn read_optional_text(body: &Value, key: &str) -> Option<String> {
    let value = body.get(key)?;
    Some(value.as_str().unwrap_or("").to_string())
}

fn row_f64(row: &PgRow, column: &str) -> Option<f64> {
    row.get(column).and_then(|value| match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    })
}

async fn read_retrohunt_rule(
    service: &PgService,
    body: &Value,
    project_id: Uuid,
    props: &InteractionProps,
) -> Result<DetectionRetrohuntRule, PlatformError> {
    let mut saved: Option<PgRow> = None;
    let mut saved_id: Option<Uuid> = None;

    if let Some(rule_id_text) = body
        .get("detectionRuleId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let parsed_id = Uuid::parse_str(rule_id_text).map_err(|_| bad_data("Invalid ObjectID."))?;
        let found = service
            .find_by(
                table("DetectionRule").map_err(thrown_db_error)?,
                object([("_id", json!(parsed_id)), ("projectId", json!(project_id))]),
                Some(&select(&[
                    "_id",
                    "projectId",
                    "sigmaRuleYaml",
                    "groupByField",
                    "distinctCountField",
                    "matchCountThreshold",
                    "evaluationIntervalInMinutes",
                ])),
                None,
                0,
                1,
                props,
                false,
            )
            .await
            .map_err(thrown_db_error)?
            .rows
            .into_iter()
            .next();
        let Some(row) = found else {
            return Err(bad_data(
                "This detection rule was not found. It may have been deleted.",
            ));
        };
        let row_project = id_of(&row, "projectId");
        if row_project.as_deref() != Some(project_id.to_string().as_str()) {
            return Err(PlatformError::Thrown {
                code: ExceptionCode::NotAuthorizedException,
                message: "Resource does not belong to this project.".to_string(),
            });
        }
        saved_id = id_of(&row, "_id").and_then(|id| Uuid::parse_str(&id).ok());
        saved = Some(row);
    }

    let sigma_rule_yaml = read_optional_text(body, "sigmaRuleYaml");
    let group_by_field = read_optional_text(body, "groupByField");
    let distinct_count_field = read_optional_text(body, "distinctCountField");
    let match_count_threshold =
        read_optional_number(body, "matchCountThreshold", "Match count threshold")?;
    let evaluation_interval_in_minutes =
        read_optional_number(body, "evaluationIntervalInMinutes", "Evaluation interval")?;

    let saved_ref = saved.as_ref();
    Ok(DetectionRetrohuntRule {
        id: saved_id,
        sigma_rule_yaml: match sigma_rule_yaml {
            Some(yaml) if !yaml.trim().is_empty() => yaml,
            _ => saved_ref
                .and_then(|row| text_of(row, "sigmaRuleYaml"))
                .unwrap_or("")
                .to_string(),
        },
        group_by_field: match group_by_field {
            Some(field) => Some(field),
            None => saved_ref
                .and_then(|row| text_of(row, "groupByField"))
                .filter(|s| !s.is_empty())
                .map(str::to_string),
        },
        distinct_count_field: match distinct_count_field {
            Some(field) => Some(field),
            None => saved_ref
                .and_then(|row| text_of(row, "distinctCountField"))
                .filter(|s| !s.is_empty())
                .map(str::to_string),
        },
        match_count_threshold: match_count_threshold
            .or_else(|| saved_ref.and_then(|row| row_f64(row, "matchCountThreshold"))),
        evaluation_interval_in_minutes: evaluation_interval_in_minutes
            .or_else(|| saved_ref.and_then(|row| row_f64(row, "evaluationIntervalInMinutes"))),
    })
}

/// `POST /detection-rule/retrohunt`: runs a saved or unsaved detection rule over past security
/// events and reports what it would have found.
pub(crate) async fn post_retrohunt(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let no_params = HashMap::new();
    let parsed_body: Value = serde_json::from_slice(&body)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));

    if let Some(refused) = first_refusal(
        &RETROHUNT_CHECKS,
        Envelope::Thrown,
        &state,
        &headers,
        &no_params,
        &parsed_body,
    )
    .await
    {
        return refused;
    }

    match handle_retrohunt(&state, &headers, &parsed_body).await {
        Ok(answer) => Json(answer).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn handle_retrohunt(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    body: &Value,
) -> Result<Value, PlatformError> {
    let pool = state.store.pg_pool().ok_or_else(|| PlatformError::Thrown {
        code: ExceptionCode::ServerException,
        message: "The project's database is not reachable.".to_string(),
    })?;
    let clickhouse = state
        .store
        .clickhouse_client()
        .ok_or_else(|| PlatformError::Thrown {
            code: ExceptionCode::ServerException,
            message: "The project's security events are not reachable.".to_string(),
        })?;
    let props = headers.props()?;
    let project_id = props
        .normalized_tenant_id()
        .and_then(|id| Uuid::parse_str(&id).ok())
        .ok_or_else(|| bad_data("Project ID is required"))?;

    let service = state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)));
    let rule = read_retrohunt_rule(&service, body, project_id, props).await?;
    let period_in_hours = read_optional_number(body, "periodInHours", "The period")?
        .unwrap_or(DETECTION_RETROHUNT_DEFAULT_PERIOD_IN_HOURS as f64);
    let service_filter = event_filter(pool, props, "SecurityEventItemV1").await?;
    let valkey = state.workspace_cache.as_valkey();

    let result = run_detection_retrohunt(
        pool,
        clickhouse,
        valkey,
        &DetectionRetrohuntInput {
            project_id,
            rule: &rule,
            period_in_hours_raw: period_in_hours,
            service_filter: &service_filter,
            now: Utc::now(),
        },
    )
    .await?;

    Ok(retrohunt_result_to_json(&result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_security::sigma::parse_definition;

    fn dt(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
    }

    /// Whether ClickHouse stopped the read or the client gave up on it (#17227).
    #[test]
    fn a_hunt_that_ran_out_of_time_says_nothing_of_the_server() {
        let detail =
            "error sending request for url (http://clickhouse:8123/?database=oneuptime&param_p0=x)";
        let by_the_client = ClickHouseError::Timeout(detail.to_string());
        let correlated = map_correlation_error(by_the_client.to_string());
        for error in [map_clickhouse_error(by_the_client), correlated] {
            assert!(matches!(
                error,
                PlatformError::Thrown {
                    code: ExceptionCode::QueryTimeoutException,
                    message,
                } if message == READ_TOOK_TOO_LONG
            ));
        }
    }

    #[test]
    fn counting_defaults_and_bounds_match_node() {
        let defaults = read_detection_retrohunt_counting(&DetectionRetrohuntRule::default());
        assert_eq!(
            defaults.ok(),
            Some(DetectionRetrohuntCounting {
                window_in_minutes: 1,
                threshold: 1,
                group_by_field: String::new(),
                distinct_count_field: String::new(),
            })
        );
        assert!(read_detection_retrohunt_counting(&DetectionRetrohuntRule {
            evaluation_interval_in_minutes: Some(0.0),
            ..DetectionRetrohuntRule::default()
        })
        .is_err());
        assert!(read_detection_retrohunt_counting(&DetectionRetrohuntRule {
            match_count_threshold: Some(1_000_001.0),
            ..DetectionRetrohuntRule::default()
        })
        .is_err());
        assert!(read_detection_retrohunt_counting(&DetectionRetrohuntRule {
            match_count_threshold: Some(1.5),
            ..DetectionRetrohuntRule::default()
        })
        .is_err());
    }

    #[test]
    fn leaves_out_empty_values_only_when_counting_per_value() {
        assert!(!leaves_out_events_with_no_value(
            &DetectionRetrohuntCounting {
                window_in_minutes: 5,
                threshold: 1,
                group_by_field: "principalIp".to_string(),
                distinct_count_field: String::new(),
            }
        ));
        assert!(leaves_out_events_with_no_value(
            &DetectionRetrohuntCounting {
                window_in_minutes: 5,
                threshold: 2,
                group_by_field: "principalIp".to_string(),
                distinct_count_field: String::new(),
            }
        ));
        assert!(leaves_out_events_with_no_value(
            &DetectionRetrohuntCounting {
                window_in_minutes: 5,
                threshold: 1,
                group_by_field: "principalIp".to_string(),
                distinct_count_field: "targetUser".to_string(),
            }
        ));
        assert!(!leaves_out_events_with_no_value(
            &DetectionRetrohuntCounting {
                window_in_minutes: 5,
                threshold: 10,
                group_by_field: String::new(),
                distinct_count_field: "targetUser".to_string(),
            }
        ));
    }

    #[test]
    fn kept_reports_first_seen_history_when_retention_is_shorter() {
        let yaml = r#"
title: Base
id: base-rule
detection:
  sel:
    activityName: login
  condition: sel
---
title: First country
correlation:
  type: new_value
  rules:
    - base-rule
  group-by:
    - principalUser
  timespan: 14d
  condition:
    field: principalIp
"#;
        let parsed = parse_definition(yaml, None);
        assert!(parsed.is_ok(), "unexpected error: {:?}", parsed.err());
        if let Ok(def) = parsed {
            let end = dt("2026-10-20T00:00:00Z");
            let start = end - Duration::days(7);
            // Retention 15d: keptFrom = Oct 5; start = Oct 13 -> 8 days before start < 14d lookback.
            let kept = get_detection_retrohunt_kept(15, start, end, &def);
            assert_eq!(kept.retention_in_days, Some(15));
            assert_eq!(kept.kept_from, None);
            assert_eq!(
                kept.first_seen_history,
                Some(DetectionRetrohuntFirstSeenHistory {
                    lookback_in_seconds: 14 * SECONDS_IN_A_DAY,
                    kept_lookback_in_seconds: 8 * SECONDS_IN_A_DAY,
                })
            );

            // Period 30d with 15d retention -> keptFrom is Oct 5, keptLookback = 0.
            let start_30 = end - Duration::days(30);
            let kept_30 = get_detection_retrohunt_kept(15, start_30, end, &def);
            assert_eq!(kept_30.kept_from, Some(dt("2026-10-05T00:00:00Z")));
            assert_eq!(
                kept_30.first_seen_history,
                Some(DetectionRetrohuntFirstSeenHistory {
                    lookback_in_seconds: 14 * SECONDS_IN_A_DAY,
                    kept_lookback_in_seconds: 0,
                })
            );
        }
    }

    #[test]
    fn entity_type_rejects_scrubbed_and_oneuptime_actors() {
        assert_eq!(
            get_retrohunt_entity_type(Some("principalIp"), "203.0.113.5"),
            "IP Address"
        );
        assert_eq!(
            get_retrohunt_entity_type(Some("principalUser"), "[REDACTED]"),
            ""
        );
        assert_eq!(
            get_retrohunt_entity_type(Some("principalUser"), "oneuptime"),
            ""
        );
        assert_eq!(
            get_retrohunt_entity_type(Some("principalUser"), "alice@example.com"),
            "User"
        );
    }

    #[test]
    fn summarize_single_rule_excludes_unfired_groups_but_keeps_totals() {
        let rows = vec![
            SingleRuleRow {
                group_value: "203.0.113.1".to_string(),
                fired_count: 2,
                event_count: 12,
                first_fired_at: Some(dt("2026-10-19T10:00:00Z")),
                last_fired_at: Some(dt("2026-10-19T12:00:00Z")),
                sample_message: "failed".to_string(),
                prevented_count: 0,
                skipped_count: 0,
                matched_count: 15,
                total_fired: 2,
                total_groups: 1,
                total_events: 12,
                total_prevented: 1,
                total_skipped: 5,
                total_matched: 18,
            },
            SingleRuleRow {
                group_value: "203.0.113.2".to_string(),
                fired_count: 0,
                event_count: 0,
                first_fired_at: None,
                last_fired_at: None,
                sample_message: String::new(),
                prevented_count: 1,
                skipped_count: 5,
                matched_count: 3,
                total_fired: 2,
                total_groups: 1,
                total_events: 12,
                total_prevented: 1,
                total_skipped: 5,
                total_matched: 18,
            },
        ];
        let counting = DetectionRetrohuntCounting {
            window_in_minutes: 5,
            threshold: 5,
            group_by_field: "principalIp".to_string(),
            distinct_count_field: String::new(),
        };
        let summary = summarize_single_rule_retrohunt(
            &rows,
            &counting,
            RetrohuntSummaryWindow {
                exception_count: 1,
                start_time: dt("2026-10-19T00:00:00Z"),
                end_time: dt("2026-10-20T00:00:00Z"),
                period_in_hours: 24,
                max_groups: 50,
                kept: DetectionRetrohuntKept::default(),
            },
            None,
        );
        assert_eq!(summary.fired_count, 2);
        assert_eq!(summary.group_count, 1);
        assert_eq!(summary.matched_event_count, Some(18));
        assert_eq!(summary.skipped_event_count, Some(5));
        assert_eq!(summary.prevented_fired_count, Some(1));
        assert_eq!(summary.groups.len(), 1);
        assert_eq!(summary.groups[0].entity_type, "IP Address");
        assert!(!summary.has_more_groups);
    }
}
