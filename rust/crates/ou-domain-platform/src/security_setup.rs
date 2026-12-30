//! Security Events setup routes (`SecurityCaseAPI` `/setup/status`,
//! `/setup/turn-on-recommended`, `/setup/test` — Node's
//! `Server/Utils/SecurityEvent/SecuritySetup.ts`).
//!
//! - `POST /api/security-case/setup/status`: pipeline overview counts, recommended rule status,
//!   address-hiding scrub rules, and refused telemetry over the last 30 days — read with the
//!   caller's own permissions (any unread figure falls back to 0 / `None` / empty).
//! - `POST /api/security-case/setup/turn-on-recommended`: idempotently enables "Your logs",
//!   "Your OneUptime data" telemetry sources, all 27 recommended detection rules, and the
//!   "Enrich New Cases" playbook as the caller, reporting per-item problems without aborting
//!   remaining parts.
//! - `POST /api/security-case/setup/test`: sends 12 simulated failed sign-ins from RFC 5737
//!   `203.0.113.77`, evaluates the Brute Force rule synchronously restricted to setup-test events
//!   without alerts/incidents/findings/entity-risk/external playbooks, and returns the opened or
//!   joined case.

use crate::caller::RequestHeaders;
use crate::caller_guard::{first_refusal, Check, Envelope, Model, Permissions};
use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::detection_rule_evaluator::evaluate_rule_for_setup_test;
use crate::refused_telemetry::{
    get_refused_telemetry_between, read_live_refused_telemetry, sort_refused_telemetry_for_reading,
    RefusedTelemetry, RefusedTelemetrySource,
};
use crate::scrub_rule_helpers::{hides_addresses, RuleSignal};
use crate::security_arrivals::iso;
use crate::security_case_values::{CaseValues, HIGH_PRIORITY};
use crate::security_data::SECURITY_EVENT_READ;
use crate::security_data_hooks::common::{date_of, id_of, object, select, table, text_of};
use crate::security_event_rows::{
    build_security_event_row, insert_security_event_rows_sync, telemetry_service_from_name,
};
use crate::security_event_scope::{event_filter, push_event_filter};
use crate::security_rule_library::{
    build_detection_rule_from_library, find_rule_of_library_entry, get_recommended_rules_not_added,
    get_rules_added_by_oneuptime, is_rule_from_library_entry, library_rule_by_id,
    normalize_template_name, recommended_library_rules, ProjectDetectionRuleState,
    SecurityRuleAddedByOneUptime, SETUP_TEST_DETECTION_RULE_ID,
};
use crate::security_signals::security_case_grouping_key;
use crate::state::PlatformDomainState;
use crate::PlatformError;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, QuerySettings, Statement,
};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::unique_constraints::NUMBERS_TAKEN_NAME_KEY;
use ou_db_pg::{CreateBy, DatabaseRequestType, DbError, InteractionProps, PgRow, PgService};
use ou_security::normalized_event::NormalizedEvent;
use ou_security::telemetry_signals::SecurityTelemetrySourceKind;
/// Product name on setup test events.
pub use ou_telemetry::security_event_rows::SETUP_TEST_PRODUCT_NAME;
use ou_wire::ExceptionCode;
use ou_workers::ExecutorDeps;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// Maximum rows read per project table (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: u32 = 10_000;

/// How far back setup status reports refused telemetry (`SETUP_REFUSED_TELEMETRY_IN_DAYS`).
pub const SETUP_REFUSED_TELEMETRY_IN_DAYS: i64 = 30;

/// Service name under which setup test events are filed (`SETUP_TEST_DETECTIONS_SERVICE_NAME`).
const SETUP_TEST_DETECTIONS_SERVICE_NAME: &str = "OneUptime Detections";

/// RFC 5737 documentation IP used by the setup test (`SETUP_TEST_SOURCE_IP`).
pub const SETUP_TEST_SOURCE_IP: &str = "203.0.113.77";
/// Simulated user used by the setup test (`SETUP_TEST_USER`).
pub const SETUP_TEST_USER: &str = "setup-test-user";
/// Simulated host used by the setup test (`SETUP_TEST_HOST`).
pub const SETUP_TEST_HOST: &str = "oneuptime-setup-test";
/// Vendor name on setup test events (`SETUP_TEST_VENDOR_NAME`).
pub const SETUP_TEST_VENDOR_NAME: &str = "OneUptime";
/// Attribute key stamped on setup test events (`SETUP_TEST_ATTRIBUTE`).
pub const SETUP_TEST_ATTRIBUTE: &str = "oneuptime.setup_test";
/// Number of failed sign-ins sent by the setup test (`SETUP_TEST_EVENT_COUNT`).
pub const SETUP_TEST_EVENT_COUNT: usize = 12;
/// Lookback window in minutes for evaluating the setup test rule (`SETUP_TEST_WINDOW_IN_MINUTES`).
pub const SETUP_TEST_WINDOW_IN_MINUTES: i64 = 10;

/// Enrich New Cases template title (`SECURITY_PLAYBOOK_TEMPLATE_DEFINITIONS[0].title`).
const ENRICH_NEW_CASES_TITLE: &str = "Enrich New Cases";
const ENRICH_NEW_CASES_DESCRIPTION: &str = "As a case opens: check its entities against threat intel, count their recent activity, and leave a triage checklist on the case.";

/// Telemetry source kinds checked in order by `turnOnTelemetrySources`
/// (`SECURITY_TELEMETRY_SOURCE_KINDS`).
const TELEMETRY_SOURCE_KINDS: [SecurityTelemetrySourceKind; 5] = [
    SecurityTelemetrySourceKind::Traces,
    SecurityTelemetrySourceKind::NetworkFlows,
    SecurityTelemetrySourceKind::AuditLog,
    SecurityTelemetrySourceKind::RumSessions,
    SecurityTelemetrySourceKind::CloudAudit,
];

const STATUS_CHECKS: [Check; 3] = [
    Check::SignedIn,
    Check::Member,
    Check::CanRead(
        "SecurityCase",
        "Reading how security is set up takes a Security role, or Project Owner or Project Admin.",
    ),
];

const TURN_ON_RECOMMENDED_CHECKS: [Check; 6] = [
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Member,
    Check::CanCreateUnlessOff(
        "logs",
        "SecurityLogSource",
        "Turning on your logs as a security source takes Security Admin, or Project Owner or Project Admin.",
    ),
    Check::CanCreateUnlessOff(
        "detections",
        "DetectionRule",
        "Turning on detection rules takes a role that can create them.",
    ),
    Check::CanCreateUnlessOff(
        "playbook",
        "SecurityPlaybook",
        "Turning on a playbook takes a role that can create playbooks.",
    ),
];

const TEST_CHECKS: [Check; 6] = [
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Member,
    Check::Permitted(
        Permissions::Of(
            Model::Analytics("SecurityEventItemV1"),
            DatabaseRequestType::Create,
        ),
        "Running a test takes a role that can create security events.",
    ),
    Check::CanCreate(
        "DetectionRule",
        "Running a test takes a role that can create detection rules.",
    ),
    Check::CanRead(
        "SecurityCase",
        "Running a test takes a role that can read cases.",
    ),
];

const NO_DATABASE: &str = "The project's database is not reachable.";
const NO_CLICKHOUSE: &str = "The project's security events are not reachable.";

/// One scrub rule that hides attackers' addresses from Security Events (`SecurityAddressScrubRule`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityAddressScrubRule {
    /// `"log"` or `"trace"`.
    pub signal: String,
    /// Scrub rule UUID.
    pub rule_id: String,
    /// Scrub rule name.
    pub rule_name: String,
    /// Scrub action (`"redact"` or `"mask"`).
    pub scrub_action: String,
}

/// Response payload for `POST /api/security-case/setup/status` (`SecuritySetupStatus`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SecuritySetupStatus {
    /// Enabled security event connections.
    pub connections: u64,
    /// Whether "Your logs" is enabled.
    pub logs_source_enabled: bool,
    /// Enabled telemetry sources beyond logs.
    pub telemetry_sources_enabled: u64,
    /// Security events seen in the last 24 hours.
    pub events_last24_hours: u64,
    /// Timestamp of the latest security event, if any.
    pub last_event_at: Option<String>,
    /// Enabled detection rules.
    pub enabled_rules: usize,
    /// Total recommended rules in the Rule Library.
    pub recommended_rules: usize,
    /// Recommended rules currently enabled in the project.
    pub recommended_rules_on: usize,
    /// Library IDs of recommended rules not yet added to the project.
    pub recommended_rules_not_added: Vec<String>,
    /// Recommended rules added automatically by OneUptime within the last 30 days and still on.
    pub rules_added_by_one_uptime: Vec<SecurityRuleAddedByOneUptime>,
    /// Enabled threat intel feeds.
    pub threat_intel_feeds: u64,
    /// Currently open security cases.
    pub open_cases: u64,
    /// Enabled security playbooks.
    pub enabled_playbooks: u64,
    /// Enabled SIEM forwarding destinations.
    pub destinations: u64,
    /// First address-hiding scrub rule for each enabled signal (`log`, `trace`).
    pub address_scrub_rules: Vec<SecurityAddressScrubRule>,
    /// Refused telemetry stretches overlapping the last 30 days.
    pub refused_telemetry: Vec<RefusedTelemetry>,
}

/// Request options for `POST /api/security-case/setup/turn-on-recommended`.
#[derive(Debug, Clone, Copy)]
pub struct TurnOnRecommendedOptions {
    /// Turn on "Your logs" and telemetry sources.
    pub logs: bool,
    /// Add or re-enable recommended detection rules.
    pub detections: bool,
    /// Add or re-enable the Enrich New Cases playbook.
    pub playbook: bool,
}

/// One failure recorded by `turn-on-recommended` (`TurnOnRecommendedProblem`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnOnRecommendedProblem {
    /// `"logs"`, `"telemetry-sources"`, `"rule"`, or `"playbook"`.
    pub part: String,
    /// `"add"`, `"turn-on"`, or `"check"`.
    pub action: String,
    /// Display name of the failing item, or empty string.
    pub name: String,
    /// `"not-allowed"`, `"plan"`, `"refused"`, or `"failed"`.
    pub reason: String,
    /// Server refusal message for `"refused"` or `"plan"`; empty otherwise.
    pub detail: String,
}

/// Response payload for `POST /api/security-case/setup/turn-on-recommended`.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnOnRecommendedResult {
    /// Newly created recommended rules.
    pub rules_added: u64,
    /// Previously disabled recommended rules turned back on.
    pub rules_turned_on: u64,
    /// Whether "Your logs" was newly created or turned back on.
    pub logs_turned_on: bool,
    /// Number of telemetry sources newly created or turned back on.
    pub telemetry_sources_turned_on: u64,
    /// Whether Enrich New Cases was newly created.
    pub playbook_added: bool,
    /// Whether an existing disabled Enrich New Cases was turned back on.
    pub playbook_turned_on: bool,
    /// Failures encountered, in execution order.
    pub problems: Vec<TurnOnRecommendedProblem>,
}

/// Response payload for `POST /api/security-case/setup/test` (`SecuritySetupTestResult`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SecuritySetupTestResult {
    /// Number of simulated events inserted into ClickHouse.
    pub events_sent: usize,
    /// Opened or joined case UUID.
    pub case_id: Option<String>,
    /// Case number with prefix (e.g. `CASE-1`).
    pub case_number: Option<String>,
    /// Whether the setup test added the Brute Force detection rule.
    pub rule_added: bool,
}

/// Maps a [`DbError`] into Node's `describeTurnOnRecommendedFailure` `(reason, detail)`.
pub fn describe_turn_on_recommended_failure(error: &DbError) -> (&'static str, String) {
    match error {
        DbError::NotAuthenticated(_) | DbError::NotAuthorized(_) | DbError::Forbidden(_) => {
            ("not-allowed", String::new())
        }
        DbError::PaymentRequired(msg) => ("plan", msg.clone()),
        DbError::BadData(msg)
        | DbError::NameTaken { message: msg, .. }
        | DbError::ValueTaken { message: msg, .. }
        | DbError::ReauthenticationRequired { message: msg, .. } => ("refused", msg.clone()),
        _ => ("failed", String::new()),
    }
}

/// Builds the 12 simulated failed sign-in events for `POST /api/security-case/setup/test`
/// (`buildSetupTestEvents`), spread over the minute ending at `now`, oldest first.
pub fn build_setup_test_events(now: DateTime<Utc>) -> Vec<NormalizedEvent> {
    let mut events = Vec::with_capacity(SETUP_TEST_EVENT_COUNT);
    let now_ms = now.timestamp_millis();
    for index in 0..SETUP_TEST_EVENT_COUNT {
        let offset_secs = -((SETUP_TEST_EVENT_COUNT - index) as i64) * 5;
        let mut attributes = Map::new();
        attributes.insert(
            SETUP_TEST_ATTRIBUTE.to_string(),
            Value::String("true".to_string()),
        );
        events.push(NormalizedEvent {
            time: now + Duration::seconds(offset_secs),
            event_uid: format!("oneuptime-setup-test:{now_ms}:{index}"),
            category_uid: 3,
            category_name: "Identity & Access Management".to_string(),
            class_uid: 3002,
            class_name: "Authentication".to_string(),
            activity_name: "Logon".to_string(),
            severity_id: 2,
            severity_name: "Low".to_string(),
            status_name: "Failure".to_string(),
            message: format!(
                "Simulated failed sign-in for {SETUP_TEST_USER} from {SETUP_TEST_SOURCE_IP} (OneUptime setup test)"
            ),
            vendor_name: SETUP_TEST_VENDOR_NAME.to_string(),
            product_name: SETUP_TEST_PRODUCT_NAME.to_string(),
            principal_user: SETUP_TEST_USER.to_string(),
            principal_ip: SETUP_TEST_SOURCE_IP.to_string(),
            target_host: SETUP_TEST_HOST.to_string(),
            observables: vec![
                SETUP_TEST_USER.to_string(),
                SETUP_TEST_HOST.to_string(),
                SETUP_TEST_SOURCE_IP.to_string(),
            ],
            attributes,
            ..NormalizedEvent::default()
        });
    }
    events
}

fn parse_body(body: &Bytes) -> Value {
    serde_json::from_slice(body)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

fn service_of(state: &PlatformDomainState, pool: &PgPool) -> Arc<PgService> {
    state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)))
}

fn server_error(message: &str) -> PlatformError {
    PlatformError::Thrown {
        code: ExceptionCode::ServerException,
        message: message.to_string(),
    }
}

fn bad_data(message: &str) -> PlatformError {
    PlatformError::Thrown {
        code: ExceptionCode::BadDataException,
        message: message.to_string(),
    }
}

fn project_uuid(props: &InteractionProps) -> Result<Uuid, PlatformError> {
    props
        .normalized_tenant_id()
        .and_then(|id| Uuid::parse_str(&id).ok())
        .ok_or_else(|| bad_data("Project ID is required"))
}

/// `POST /api/security-case/setup/status`.
pub(crate) async fn post_setup_status(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let parsed_body = parse_body(&body);
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        &STATUS_CHECKS,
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

    match handle_setup_status(&state, &headers).await {
        Ok(status) => Json(status).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn count_as_caller(
    service: &PgService,
    table_name: &str,
    query: Map<String, Value>,
    props: &InteractionProps,
) -> u64 {
    let Ok(tbl) = table(table_name) else {
        return 0;
    };
    match service.count_by(tbl, query, None, props, false).await {
        Ok(result) => result.count,
        Err(error) => {
            tracing::debug!(table = table_name, %error, "SecuritySetup: count could not be read");
            0
        }
    }
}

async fn find_one_as_caller(
    service: &PgService,
    table_name: &str,
    query: Map<String, Value>,
    columns: &[&str],
    props: &InteractionProps,
) -> Option<PgRow> {
    let Ok(tbl) = table(table_name) else {
        return None;
    };
    match service
        .find_by(tbl, query, Some(&select(columns)), None, 0, 1, props, false)
        .await
    {
        Ok(found) => found.rows.into_iter().next(),
        Err(error) => {
            tracing::debug!(table = table_name, %error, "SecuritySetup: row could not be read");
            None
        }
    }
}

async fn read_address_scrub_rules(
    service: &PgService,
    project_id: &str,
    signal: RuleSignal,
    props: &InteractionProps,
) -> Vec<PgRow> {
    let Ok(tbl) = signal.table() else {
        return Vec::new();
    };
    let query = object([
        ("projectId", json!(project_id)),
        ("isEnabled", json!(true)),
        ("patternType", json!("ipAddress")),
    ]);
    let cols = select(&["_id", "name", "patternType", "scrubAction", "fieldsToScrub"]);
    let sort = object([("sortOrder", json!("ASC"))]);
    match service
        .find_by(
            tbl,
            query,
            Some(&cols),
            Some(&sort),
            0,
            LIMIT_PER_PROJECT,
            props,
            false,
        )
        .await
    {
        Ok(found) => found.rows,
        Err(error) => {
            tracing::debug!(?signal, %error, "SecuritySetup: scrub rules could not be read");
            Vec::new()
        }
    }
}

async fn read_event_stats(
    clickhouse: Option<&ClickHouseClient>,
    pool: &PgPool,
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    props: &InteractionProps,
    project_id: Uuid,
    since: DateTime<Utc>,
) -> (u64, Option<String>) {
    let Some(ch) = clickhouse else {
        return (0, None);
    };
    // Only read SecurityEventItemV1 if the caller has permission to read security events.
    let no_params = HashMap::new();
    let empty = json!({});
    static EVENT_CHECK: [Check; 1] = [Check::Permitted(
        SECURITY_EVENT_READ,
        "Reading security events takes a Security role, or Project Owner or Project Admin.",
    )];
    if first_refusal(
        &EVENT_CHECK,
        Envelope::Thrown,
        state,
        headers,
        &no_params,
        &empty,
    )
    .await
    .is_some()
    {
        return (0, None);
    }

    let filter = match event_filter(pool, props, "SecurityEventItemV1").await {
        Ok(filter) => filter,
        Err(error) => {
            tracing::debug!(
                ?error,
                "SecuritySetup: security event filter could not be read"
            );
            return (0, None);
        }
    };
    let db = ch.database();
    let project_str = project_id.to_string();

    let mut count_stmt = Statement::new();
    let count_head =
        format!("SELECT count() AS cnt FROM {db}.SecurityEventItemV1 WHERE projectId = ");
    count_stmt
        .push_sql(&count_head)
        .push_param(ChParamType::String, project_str.clone())
        .push_sql(" AND time > ")
        .push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
    push_event_filter(&mut count_stmt, &filter);

    let mut latest_stmt = Statement::new();
    let latest_head =
        format!("SELECT toString(time) AS t FROM {db}.SecurityEventItemV1 WHERE projectId = ");
    latest_stmt
        .push_sql(&latest_head)
        .push_param(ChParamType::String, project_str);
    push_event_filter(&mut latest_stmt, &filter);
    latest_stmt.push_sql(" ORDER BY time DESC LIMIT 1");

    let settings = QuerySettings::interactive();
    let (count_res, latest_res) = tokio::join!(
        ch.query_statement_json_values(&count_stmt, &settings),
        ch.query_statement_json_values(&latest_stmt, &settings),
    );

    let events_last_24h = count_res
        .ok()
        .and_then(|rows| rows.into_iter().next())
        .and_then(|row| {
            row.get("cnt").and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
            })
        })
        .unwrap_or(0);

    let last_event_at = latest_res
        .ok()
        .and_then(|rows| rows.into_iter().next())
        .and_then(|row| row.get("t").and_then(Value::as_str).map(str::to_string))
        .and_then(|raw| parse_ch_timestamp(&raw))
        .map(iso);

    (events_last_24h, last_event_at)
}

fn parse_ch_timestamp(raw: &str) -> Option<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return Some(dt.with_timezone(&Utc));
    }
    let normalized = raw.trim().replace(' ', "T");
    let with_z = if normalized.ends_with('Z') || normalized.contains('+') {
        normalized
    } else {
        format!("{normalized}Z")
    };
    DateTime::parse_from_rfc3339(&with_z)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

struct DetectionRuleSummary {
    enabled_rules: usize,
    recommended_rules: usize,
    recommended_rules_on: usize,
    recommended_rules_not_added: Vec<String>,
    rules_added_by_one_uptime: Vec<SecurityRuleAddedByOneUptime>,
}

fn collect_address_scrub_rules(
    logs_source_enabled: bool,
    traces_source_enabled: bool,
    log_scrub_rules: &[PgRow],
    trace_scrub_rules: &[PgRow],
) -> Vec<SecurityAddressScrubRule> {
    let mut address_scrub_rules = Vec::new();
    for (signal_name, signal_enum, is_read, rules) in [
        ("log", RuleSignal::Log, logs_source_enabled, log_scrub_rules),
        (
            "trace",
            RuleSignal::Trace,
            traces_source_enabled,
            trace_scrub_rules,
        ),
    ] {
        if !is_read {
            continue;
        }
        if let Some(rule) = rules.iter().find(|r| hides_addresses(signal_enum, r)) {
            address_scrub_rules.push(SecurityAddressScrubRule {
                signal: signal_name.to_string(),
                rule_id: id_of(rule, "_id").unwrap_or_default(),
                rule_name: text_of(rule, "name").unwrap_or_default().to_string(),
                scrub_action: text_of(rule, "scrubAction").unwrap_or_default().to_string(),
            });
        }
    }
    address_scrub_rules
}

async fn collect_refused_telemetry(
    state: &PlatformDomainState,
    pool: &PgPool,
    project_id: Uuid,
    logs_source_enabled: bool,
    log_source: Option<&PgRow>,
    traces_source: Option<&PgRow>,
    now: DateTime<Utc>,
) -> Vec<RefusedTelemetry> {
    let mut refused_sources: Vec<RefusedTelemetrySource<'_>> = Vec::new();
    if logs_source_enabled {
        let last_scan = log_source
            .and_then(|row| row.get("lastScanResult"))
            .and_then(Value::as_object);
        refused_sources.push(RefusedTelemetrySource {
            signal: "Logs",
            last_scan_result: last_scan,
        });
    }
    if let Some(traces) = traces_source {
        let last_scan = traces.get("lastScanResult").and_then(Value::as_object);
        refused_sources.push(RefusedTelemetrySource {
            signal: "Traces",
            last_scan_result: last_scan,
        });
    }
    if refused_sources.is_empty() {
        return Vec::new();
    }
    let cache = state.workspace_cache.as_ref();
    let live = read_live_refused_telemetry(pool, cache, project_id, &refused_sources, now).await;
    let between = get_refused_telemetry_between(
        &live,
        now - Duration::days(SETUP_REFUSED_TELEMETRY_IN_DAYS),
        now,
        now,
    );
    sort_refused_telemetry_for_reading(&between)
}

fn summarize_detection_rules(
    rules_read: Option<Vec<PgRow>>,
    now: DateTime<Utc>,
) -> DetectionRuleSummary {
    let parsed_rules: Option<Vec<ProjectDetectionRuleState>> = rules_read.map(|rows| {
        rows.iter()
            .map(|row| ProjectDetectionRuleState {
                id: id_of(row, "_id").unwrap_or_default(),
                name: text_of(row, "name").unwrap_or_default().to_string(),
                sigma_rule_yaml: text_of(row, "sigmaRuleYaml")
                    .unwrap_or_default()
                    .to_string(),
                is_enabled: row.get("isEnabled").and_then(Value::as_bool) == Some(true),
                added_by_oneuptime_at: row.get("addedByOneUptimeAt").and_then(date_of),
            })
            .collect()
    });

    let recommended = recommended_library_rules();
    let empty_rules: Vec<ProjectDetectionRuleState> = Vec::new();
    let rules_slice = parsed_rules.as_deref().unwrap_or(&empty_rules);

    let recommended_rules_on = recommended
        .iter()
        .filter(|entry| {
            rules_slice.iter().any(|rule| {
                rule.is_enabled
                    && is_rule_from_library_entry(
                        Some(&rule.name),
                        Some(&rule.sigma_rule_yaml),
                        entry,
                    )
            })
        })
        .count();

    let enabled_rules = rules_slice.iter().filter(|rule| rule.is_enabled).count();
    let recommended_rules_not_added = match &parsed_rules {
        Some(rules) => get_recommended_rules_not_added(rules)
            .into_iter()
            .map(|entry| entry.id.clone())
            .collect(),
        None => Vec::new(),
    };
    let rules_added_by_one_uptime = match &parsed_rules {
        Some(rules) => get_rules_added_by_oneuptime(rules, now),
        None => Vec::new(),
    };

    DetectionRuleSummary {
        enabled_rules,
        recommended_rules: recommended.len(),
        recommended_rules_on,
        recommended_rules_not_added,
        rules_added_by_one_uptime,
    }
}

async fn handle_setup_status(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
) -> Result<SecuritySetupStatus, PlatformError> {
    let pool = state
        .store
        .pg_pool()
        .ok_or_else(|| server_error(NO_DATABASE))?;
    let props = headers.props()?;
    let project_id = project_uuid(props)?;
    let project_str = project_id.to_string();
    let service = service_of(state, pool);
    let now = state.config.now();
    let since = now - Duration::hours(24);

    let open_status_ids: Vec<String> = match CaseValues::read(pool, project_id).await {
        Ok(values) => values
            .open_status_ids()
            .into_iter()
            .map(|id| id.to_string())
            .collect(),
        Err(_) => Vec::new(),
    };

    let rules_fut = async {
        let Ok(tbl) = table("DetectionRule") else {
            return None;
        };
        match service
            .find_by(
                tbl,
                object([("projectId", json!(&project_str))]),
                Some(&select(&[
                    "_id",
                    "name",
                    "sigmaRuleYaml",
                    "isEnabled",
                    "addedByOneUptimeAt",
                ])),
                None,
                0,
                LIMIT_PER_PROJECT,
                props,
                false,
            )
            .await
        {
            Ok(found) => Some(found.rows),
            Err(error) => {
                tracing::debug!(%error, "SecuritySetup: detection rules could not be read");
                None
            }
        }
    };

    let open_cases_fut = async {
        if open_status_ids.is_empty() {
            return 0;
        }
        count_as_caller(
            &service,
            "SecurityCase",
            object([
                ("projectId", json!(&project_str)),
                (
                    "securityCaseStatusId",
                    json!({ "_type": "Includes", "value": open_status_ids }),
                ),
            ]),
            props,
        )
        .await
    };

    let (
        connections,
        log_source,
        telemetry_sources_enabled,
        (events_last24_hours, last_event_at),
        rules_read,
        threat_intel_feeds,
        open_cases,
        enabled_playbooks,
        destinations,
        traces_source,
        log_scrub_rules,
        trace_scrub_rules,
    ) = tokio::join!(
        count_as_caller(
            &service,
            "SecurityEventConnection",
            object([
                ("projectId", json!(&project_str)),
                ("isEnabled", json!(true))
            ]),
            props,
        ),
        find_one_as_caller(
            &service,
            "SecurityLogSource",
            object([("projectId", json!(&project_str))]),
            &["_id", "isEnabled", "lastScanResult"],
            props,
        ),
        count_as_caller(
            &service,
            "SecurityTelemetrySource",
            object([
                ("projectId", json!(&project_str)),
                ("isEnabled", json!(true))
            ]),
            props,
        ),
        read_event_stats(
            state.store.clickhouse_client(),
            pool,
            state,
            headers,
            props,
            project_id,
            since,
        ),
        rules_fut,
        count_as_caller(
            &service,
            "ThreatIntelFeed",
            object([
                ("projectId", json!(&project_str)),
                ("isEnabled", json!(true))
            ]),
            props,
        ),
        open_cases_fut,
        count_as_caller(
            &service,
            "SecurityPlaybook",
            object([
                ("projectId", json!(&project_str)),
                ("isEnabled", json!(true))
            ]),
            props,
        ),
        count_as_caller(
            &service,
            "SecurityEventDestination",
            object([
                ("projectId", json!(&project_str)),
                ("isEnabled", json!(true))
            ]),
            props,
        ),
        find_one_as_caller(
            &service,
            "SecurityTelemetrySource",
            object([
                ("projectId", json!(&project_str)),
                ("kind", json!(SecurityTelemetrySourceKind::Traces.as_str())),
                ("isEnabled", json!(true)),
            ]),
            &["_id", "lastScanResult"],
            props,
        ),
        read_address_scrub_rules(&service, &project_str, RuleSignal::Log, props),
        read_address_scrub_rules(&service, &project_str, RuleSignal::Trace, props),
    );

    let logs_source_enabled = log_source
        .as_ref()
        .and_then(|row| row.get("isEnabled"))
        .and_then(Value::as_bool)
        == Some(true);

    let address_scrub_rules = collect_address_scrub_rules(
        logs_source_enabled,
        traces_source.is_some(),
        &log_scrub_rules,
        &trace_scrub_rules,
    );
    let refused_telemetry = collect_refused_telemetry(
        state,
        pool,
        project_id,
        logs_source_enabled,
        log_source.as_ref(),
        traces_source.as_ref(),
        now,
    )
    .await;
    let rules = summarize_detection_rules(rules_read, now);

    Ok(SecuritySetupStatus {
        connections,
        logs_source_enabled,
        telemetry_sources_enabled,
        events_last24_hours,
        last_event_at,
        enabled_rules: rules.enabled_rules,
        recommended_rules: rules.recommended_rules,
        recommended_rules_on: rules.recommended_rules_on,
        recommended_rules_not_added: rules.recommended_rules_not_added,
        rules_added_by_one_uptime: rules.rules_added_by_one_uptime,
        threat_intel_feeds,
        open_cases,
        enabled_playbooks,
        destinations,
        address_scrub_rules,
        refused_telemetry,
    })
}

/// `POST /api/security-case/setup/turn-on-recommended`.
pub(crate) async fn post_turn_on_recommended(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let parsed_body = parse_body(&body);
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        &TURN_ON_RECOMMENDED_CHECKS,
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

    let options = TurnOnRecommendedOptions {
        logs: parsed_body.get("logs") != Some(&Value::Bool(false)),
        detections: parsed_body.get("detections") != Some(&Value::Bool(false)),
        playbook: parsed_body.get("playbook") != Some(&Value::Bool(false)),
    };

    match handle_turn_on_recommended(&state, &headers, options).await {
        Ok(result) => Json(result).into_response(),
        Err(error) => error.into_response(),
    }
}

fn record_problem(
    result: &mut TurnOnRecommendedResult,
    project_id: Uuid,
    part: &str,
    action: &str,
    name: &str,
    error: &DbError,
) {
    let (reason, detail) = describe_turn_on_recommended_failure(error);
    if reason == "failed" {
        tracing::error!(
            %project_id,
            part,
            action,
            name,
            reason,
            %error,
            "Turn on recommended: part failed"
        );
    } else {
        tracing::warn!(
            %project_id,
            part,
            action,
            name,
            reason,
            "Turn on recommended: part could not be completed"
        );
    }
    result.problems.push(TurnOnRecommendedProblem {
        part: part.to_string(),
        action: action.to_string(),
        name: name.to_string(),
        reason: reason.to_string(),
        detail,
    });
}

async fn has_cloud_connection(pool: &PgPool, project_id: Uuid) -> bool {
    match sqlx::query_scalar::<_, i64>(
        r#"SELECT COUNT(*)::bigint FROM "CloudConnection"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    {
        Ok(count) => count > 0,
        Err(error) => {
            tracing::error!(%project_id, %error, "SecuritySetup: could not tell whether project has a cloud account connected");
            false
        }
    }
}

async fn turn_on_logs(
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    result: &mut TurnOnRecommendedResult,
) {
    let project_str = project_id.to_string();
    let tbl = match table("SecurityLogSource") {
        Ok(tbl) => tbl,
        Err(error) => {
            record_problem(result, project_id, "logs", "check", "", &error);
            return;
        }
    };
    let found = match service
        .find_by(
            tbl,
            object([("projectId", json!(&project_str))]),
            Some(&select(&["_id", "isEnabled"])),
            None,
            0,
            1,
            props,
            false,
        )
        .await
    {
        Ok(found) => found.rows.into_iter().next(),
        Err(error) => {
            record_problem(result, project_id, "logs", "check", "", &error);
            return;
        }
    };

    match found {
        None => {
            let data = object([
                ("projectId", json!(&project_str)),
                ("isEnabled", json!(true)),
            ]);
            if let Err(error) = service.create(tbl, data, props, Vec::new()).await {
                record_problem(result, project_id, "logs", "add", "", &error);
            } else {
                result.logs_turned_on = true;
            }
        }
        Some(row) if row.get("isEnabled").and_then(Value::as_bool) != Some(true) => {
            let Some(id) = id_of(&row, "_id").and_then(|s| Uuid::parse_str(&s).ok()) else {
                return;
            };
            if let Err(error) = service
                .update_one_by_id(tbl, id, object([("isEnabled", json!(true))]), None, props)
                .await
            {
                record_problem(result, project_id, "logs", "turn-on", "", &error);
            } else {
                result.logs_turned_on = true;
            }
        }
        Some(_) => {}
    }
}

async fn turn_on_telemetry_sources(
    service: &PgService,
    pool: &PgPool,
    is_enterprise_edition: bool,
    project_id: Uuid,
    props: &InteractionProps,
    result: &mut TurnOnRecommendedResult,
) {
    let project_str = project_id.to_string();
    let tbl = match table("SecurityTelemetrySource") {
        Ok(tbl) => tbl,
        Err(error) => {
            record_problem(result, project_id, "telemetry-sources", "check", "", &error);
            return;
        }
    };
    let existing = match service
        .find_by(
            tbl,
            object([("projectId", json!(&project_str))]),
            Some(&select(&["_id", "kind", "isEnabled"])),
            None,
            0,
            LIMIT_PER_PROJECT,
            props,
            false,
        )
        .await
    {
        Ok(found) => found.rows,
        Err(error) => {
            record_problem(result, project_id, "telemetry-sources", "check", "", &error);
            return;
        }
    };

    for kind in TELEMETRY_SOURCE_KINDS {
        if kind == SecurityTelemetrySourceKind::AuditLog && !is_enterprise_edition {
            continue;
        }
        if kind == SecurityTelemetrySourceKind::CloudAudit
            && !has_cloud_connection(pool, project_id).await
        {
            continue;
        }
        let kind_str = kind.as_str();
        let matched = existing
            .iter()
            .find(|row| text_of(row, "kind") == Some(kind_str));
        match matched {
            None => {
                let data = object([
                    ("projectId", json!(&project_str)),
                    ("kind", json!(kind_str)),
                    ("isEnabled", json!(true)),
                ]);
                if let Err(error) = service.create(tbl, data, props, Vec::new()).await {
                    record_problem(
                        result,
                        project_id,
                        "telemetry-sources",
                        "add",
                        kind_str,
                        &error,
                    );
                } else {
                    result.telemetry_sources_turned_on += 1;
                }
            }
            Some(row) if row.get("isEnabled").and_then(Value::as_bool) != Some(true) => {
                let Some(id) = id_of(row, "_id").and_then(|s| Uuid::parse_str(&s).ok()) else {
                    continue;
                };
                if let Err(error) = service
                    .update_one_by_id(tbl, id, object([("isEnabled", json!(true))]), None, props)
                    .await
                {
                    record_problem(
                        result,
                        project_id,
                        "telemetry-sources",
                        "turn-on",
                        kind_str,
                        &error,
                    );
                } else {
                    result.telemetry_sources_turned_on += 1;
                }
            }
            Some(_) => {}
        }
    }
}

async fn turn_on_recommended_rules(
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    result: &mut TurnOnRecommendedResult,
) {
    let project_str = project_id.to_string();
    let tbl = match table("DetectionRule") {
        Ok(tbl) => tbl,
        Err(error) => {
            record_problem(result, project_id, "rule", "check", "", &error);
            return;
        }
    };
    let rows = match service
        .find_by(
            tbl,
            object([("projectId", json!(&project_str))]),
            Some(&select(&["_id", "name", "sigmaRuleYaml", "isEnabled"])),
            None,
            0,
            LIMIT_PER_PROJECT,
            props,
            false,
        )
        .await
    {
        Ok(found) => found.rows,
        Err(error) => {
            record_problem(result, project_id, "rule", "check", "", &error);
            return;
        }
    };

    let existing_rules: Vec<ProjectDetectionRuleState> = rows
        .iter()
        .map(|row| ProjectDetectionRuleState {
            id: id_of(row, "_id").unwrap_or_default(),
            name: text_of(row, "name").unwrap_or_default().to_string(),
            sigma_rule_yaml: text_of(row, "sigmaRuleYaml")
                .unwrap_or_default()
                .to_string(),
            is_enabled: row.get("isEnabled").and_then(Value::as_bool) == Some(true),
            added_by_oneuptime_at: None,
        })
        .collect();

    for entry in recommended_library_rules() {
        let existing = find_rule_of_library_entry(&existing_rules, entry);
        if existing.is_some_and(|rule| rule.is_enabled) {
            continue;
        }
        match existing {
            None => {
                let data = build_detection_rule_from_library(project_id, entry);
                if let Err(error) = service.create(tbl, data, props, Vec::new()).await {
                    record_problem(result, project_id, "rule", "add", &entry.title, &error);
                } else {
                    result.rules_added += 1;
                }
            }
            Some(rule) => {
                let Ok(rule_id) = Uuid::parse_str(&rule.id) else {
                    continue;
                };
                let display_name = if rule.name.is_empty() {
                    entry.title.as_str()
                } else {
                    rule.name.as_str()
                };
                if let Err(error) = service
                    .update_one_by_id(
                        tbl,
                        rule_id,
                        object([("isEnabled", json!(true))]),
                        None,
                        props,
                    )
                    .await
                {
                    record_problem(result, project_id, "rule", "turn-on", display_name, &error);
                } else {
                    result.rules_turned_on += 1;
                }
            }
        }
    }
}

fn build_enrich_new_cases_playbook(project_id: Uuid, high_priority_id: Option<Uuid>) -> PgRow {
    let high_id = high_priority_id
        .map(|id| id.to_string())
        .unwrap_or_default();
    let steps = json!([
        {
            "id": Uuid::new_v4().to_string(),
            "action": "Check Threat Intel",
            "config": {
                "raisePriorityToId": high_id,
            },
            "requiresApproval": false,
            "continueOnFailure": true,
            "onlyIfThreatIntelMatched": false,
        },
        {
            "id": Uuid::new_v4().to_string(),
            "action": "Look Up Entity Activity",
            "config": {
                "lookbackInHours": 24,
            },
            "requiresApproval": false,
            "continueOnFailure": true,
            "onlyIfThreatIntelMatched": false,
        },
        {
            "id": Uuid::new_v4().to_string(),
            "action": "Add Case Tasks",
            "config": {
                "tasks": [
                    "Check that the activity is expected for these entities",
                    "Check whether any entity matched threat intel",
                    "Check what else in the project talks to them",
                    "Contain them, or close the case with a verdict",
                ],
            },
            "requiresApproval": false,
            "continueOnFailure": false,
            "onlyIfThreatIntelMatched": false,
        },
    ]);

    object([
        ("projectId", json!(project_id.to_string())),
        ("name", json!(ENRICH_NEW_CASES_TITLE)),
        ("description", json!(ENRICH_NEW_CASES_DESCRIPTION)),
        ("isEnabled", json!(true)),
        ("trigger", json!("Case Opened")),
        ("steps", steps),
    ])
}

async fn turn_on_enrich_new_cases(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    props: &InteractionProps,
    result: &mut TurnOnRecommendedResult,
) {
    let project_str = project_id.to_string();
    let tbl = match table("SecurityPlaybook") {
        Ok(tbl) => tbl,
        Err(error) => {
            record_problem(
                result,
                project_id,
                "playbook",
                "check",
                ENRICH_NEW_CASES_TITLE,
                &error,
            );
            return;
        }
    };
    let existing = match service
        .find_by(
            tbl,
            object([("projectId", json!(&project_str))]),
            Some(&select(&["_id", "name", "isEnabled"])),
            None,
            0,
            LIMIT_PER_PROJECT,
            props,
            false,
        )
        .await
    {
        Ok(found) => found.rows,
        Err(error) => {
            record_problem(
                result,
                project_id,
                "playbook",
                "check",
                ENRICH_NEW_CASES_TITLE,
                &error,
            );
            return;
        }
    };

    let target_name = normalize_template_name(Some(ENRICH_NEW_CASES_TITLE));
    let matched = existing
        .iter()
        .find(|row| normalize_template_name(text_of(row, "name")) == target_name);

    match matched {
        None => {
            let high_priority_id = match CaseValues::read(pool, project_id).await {
                Ok(values) => values.priority_of_level(HIGH_PRIORITY).map(|row| row.id),
                Err(error) => {
                    record_problem(
                        result,
                        project_id,
                        "playbook",
                        "add",
                        ENRICH_NEW_CASES_TITLE,
                        &DbError::Database(error),
                    );
                    return;
                }
            };
            let data = build_enrich_new_cases_playbook(project_id, high_priority_id);
            let mut create_by = CreateBy::new(data, props.clone());
            create_by
                .misc_data_props
                .insert(NUMBERS_TAKEN_NAME_KEY.to_string(), Value::Bool(true));
            if let Err(error) = service.create_with(tbl, create_by).await {
                record_problem(
                    result,
                    project_id,
                    "playbook",
                    "add",
                    ENRICH_NEW_CASES_TITLE,
                    &error,
                );
            } else {
                result.playbook_added = true;
            }
        }
        Some(row) if row.get("isEnabled").and_then(Value::as_bool) != Some(true) => {
            let Some(id) = id_of(row, "_id").and_then(|s| Uuid::parse_str(&s).ok()) else {
                return;
            };
            let display_name = text_of(row, "name")
                .filter(|n| !n.is_empty())
                .unwrap_or(ENRICH_NEW_CASES_TITLE);
            if let Err(error) = service
                .update_one_by_id(tbl, id, object([("isEnabled", json!(true))]), None, props)
                .await
            {
                record_problem(
                    result,
                    project_id,
                    "playbook",
                    "turn-on",
                    display_name,
                    &error,
                );
            } else {
                result.playbook_turned_on = true;
            }
        }
        Some(_) => {}
    }
}

async fn handle_turn_on_recommended(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    options: TurnOnRecommendedOptions,
) -> Result<TurnOnRecommendedResult, PlatformError> {
    let pool = state
        .store
        .pg_pool()
        .ok_or_else(|| server_error(NO_DATABASE))?;
    let props = headers.props()?;
    let project_id = project_uuid(props)?;
    let service = service_of(state, pool);
    let mut result = TurnOnRecommendedResult::default();

    if options.logs {
        turn_on_logs(&service, project_id, props, &mut result).await;
        turn_on_telemetry_sources(
            &service,
            pool,
            state.config.is_enterprise_edition,
            project_id,
            props,
            &mut result,
        )
        .await;
    }

    if options.detections {
        turn_on_recommended_rules(&service, project_id, props, &mut result).await;
    }

    if options.playbook {
        turn_on_enrich_new_cases(&service, pool, project_id, props, &mut result).await;
    }

    Ok(result)
}

/// `POST /api/security-case/setup/test`.
pub(crate) async fn post_setup_test(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let parsed_body = parse_body(&body);
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        &TEST_CHECKS,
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

    match handle_setup_test(&state, &headers).await {
        Ok(result) => Json(result).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn handle_setup_test(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
) -> Result<SecuritySetupTestResult, PlatformError> {
    let pool = state
        .store
        .pg_pool()
        .ok_or_else(|| server_error(NO_DATABASE))?;
    let clickhouse = state
        .store
        .clickhouse_client()
        .ok_or_else(|| server_error(NO_CLICKHOUSE))?;
    let props = headers.props()?;
    let project_id = project_uuid(props)?;
    let project_str = project_id.to_string();
    let service = service_of(state, pool);

    let entry = library_rule_by_id(SETUP_TEST_DETECTION_RULE_ID)
        .ok_or_else(|| bad_data("The setup test's rule is missing."))?;

    let rule_table = table("DetectionRule").map_err(map_db_error)?;
    let existing_rows = service
        .find_by(
            rule_table,
            object([("projectId", json!(&project_str))]),
            Some(&select(&["_id", "name", "sigmaRuleYaml"])),
            None,
            0,
            LIMIT_PER_PROJECT,
            props,
            false,
        )
        .await
        .map_err(map_db_error)?
        .rows;

    let mut rule_id: Option<Uuid> = existing_rows
        .iter()
        .find(|row| {
            is_rule_from_library_entry(text_of(row, "name"), text_of(row, "sigmaRuleYaml"), entry)
        })
        .and_then(|row| id_of(row, "_id"))
        .and_then(|id| Uuid::parse_str(&id).ok());
    let mut rule_added = false;

    if rule_id.is_none() {
        let data = build_detection_rule_from_library(project_id, entry);
        let created = service
            .create(rule_table, data, props, Vec::new())
            .await
            .map_err(map_db_error)?;
        rule_id = id_of(&created.record, "_id").and_then(|id| Uuid::parse_str(&id).ok());
        rule_added = true;
    }
    let rule_id = rule_id.ok_or_else(|| server_error("The setup test's rule has no ID."))?;

    let now = state.config.now();
    let events = build_setup_test_events(now);
    let service_metadata =
        telemetry_service_from_name(pool, project_id, SETUP_TEST_DETECTIONS_SERVICE_NAME)
            .await
            .map_err(|e| server_error(&e))?;
    let rows: Vec<Value> = events
        .iter()
        .map(|event| build_security_event_row(event, project_id, &service_metadata, now))
        .collect();
    let events_sent = rows.len();

    // Synchronous insert so the rule evaluation immediately sees the events.
    insert_security_event_rows_sync(clickhouse, &rows)
        .await
        .map_err(|e| server_error(&e))?;

    let milestones = service
        .milestones()
        .or_else(|| state.store.project_milestones())
        .unwrap_or_else(|| {
            Arc::new(ou_db_pg::milestones::ProjectMilestones::new(
                pool.clone(),
                ou_db_pg::AccessChangeRelay::new(),
                None,
            ))
        });
    let workspace_messaging = state
        .workspace_messaging
        .clone()
        .unwrap_or_else(|| Arc::new(ou_db_pg::WorkspaceMessagingRelay::new()));
    let deps = ExecutorDeps::for_server(
        pool.clone(),
        Arc::clone(&service),
        Arc::clone(&state.workspace_cache),
        milestones,
        workspace_messaging,
    )
    .with_clickhouse(clickhouse.clone());

    let mut restrict_to = Statement::new();
    restrict_to
        .push_sql("productName = ")
        .push_param(ChParamType::String, SETUP_TEST_PRODUCT_NAME.to_string());
    evaluate_rule_for_setup_test(
        &deps,
        project_id,
        rule_id,
        restrict_to,
        now - Duration::minutes(SETUP_TEST_WINDOW_IN_MINUTES),
        now + Duration::minutes(1),
        now,
    )
    .await
    .map_err(|e| server_error(&e))?;

    let open_status_ids: Vec<String> = CaseValues::read(pool, project_id)
        .await
        .map_err(|e| server_error(&e))?
        .open_status_ids()
        .into_iter()
        .map(|id| id.to_string())
        .collect();

    let opened = if open_status_ids.is_empty() {
        None
    } else {
        let case_table = table("SecurityCase").map_err(map_db_error)?;
        let grouping_key = security_case_grouping_key(Some(SETUP_TEST_SOURCE_IP), "");
        service
            .find_by(
                case_table,
                object([
                    ("projectId", json!(&project_str)),
                    ("groupingKey", json!(grouping_key)),
                    (
                        "securityCaseStatusId",
                        json!({ "_type": "Includes", "value": open_status_ids }),
                    ),
                ]),
                Some(&select(&["_id", "caseNumberWithPrefix"])),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await
            .map_err(map_db_error)?
            .rows
            .into_iter()
            .next()
    };

    Ok(SecuritySetupTestResult {
        events_sent,
        case_id: opened.as_ref().and_then(|row| id_of(row, "_id")),
        case_number: opened
            .as_ref()
            .and_then(|row| text_of(row, "caseNumberWithPrefix"))
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        rule_added,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_test_events_match_node_shape_and_timing() {
        let now = DateTime::parse_from_rfc3339("2026-04-01T12:00:00Z")
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        let events = build_setup_test_events(now);
        assert_eq!(events.len(), SETUP_TEST_EVENT_COUNT);
        assert_eq!(events[0].time, now - Duration::seconds(60));
        assert_eq!(events[11].time, now - Duration::seconds(5));
        assert_eq!(events[0].principal_ip, SETUP_TEST_SOURCE_IP);
        assert_eq!(events[0].principal_user, SETUP_TEST_USER);
        assert_eq!(events[0].target_host, SETUP_TEST_HOST);
        assert_eq!(events[0].product_name, SETUP_TEST_PRODUCT_NAME);
        assert_eq!(events[0].class_name, "Authentication");
        assert_eq!(events[0].status_name, "Failure");
        assert_eq!(
            events[0]
                .attributes
                .get(SETUP_TEST_ATTRIBUTE)
                .and_then(Value::as_str),
            Some("true")
        );
    }

    #[test]
    fn turn_on_failure_reason_matches_node_mapping() {
        assert_eq!(
            describe_turn_on_recommended_failure(&DbError::NotAuthorized("nope".into())),
            ("not-allowed", String::new())
        );
        assert_eq!(
            describe_turn_on_recommended_failure(&DbError::PaymentRequired("upgrade".into())),
            ("plan", "upgrade".to_string())
        );
        assert_eq!(
            describe_turn_on_recommended_failure(&DbError::BadData("bad".into())),
            ("refused", "bad".to_string())
        );
        assert_eq!(
            describe_turn_on_recommended_failure(&DbError::Database("boom".into())),
            ("failed", String::new())
        );
    }
}

#[cfg(test)]
#[path = "security_setup_tests.rs"]
mod security_setup_tests;
