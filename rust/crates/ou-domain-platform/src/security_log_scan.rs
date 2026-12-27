//! "Your logs" (`SecurityEvents:ScanLogsForSecurityEvents`), as Node's
//! `SecurityEvent/LogScan/SecurityLogScanner.ts` scans them: every minute, for each project that
//! turned it on and got logs, read those that ARRIVED since the last scan (`createdAt`), keep the
//! lines that hold a security record (`ou_security::log_parsers`) and store each record as a
//! security event, so the detection rules run on data the project already sends.
//!
//! Logs are read a window at a time (five minutes), fifteen seconds behind the clock so a
//! window's last seconds have landed, in a fixed order, a page of a thousand lines at a time,
//! each page from the line after the last one the page before read - never from an offset into
//! the window (#12358). A scan reads at most fifty thousand lines, for as long as its turn has
//! time: one that stops part way through a window keeps its place there - the window, how many of
//! its lines it read and the last of them - and the next scan goes on from the line after. A
//! project that fell more than a day behind starts again from there, and its result says which
//! logs it skipped. Only lines that hold a security record's words leave the database.
//!
//! A scan that fails part way has stored the events of some pages, and the next one reads the
//! same lines again: it stores those events that are not stored yet, so a line is one event
//! however often its scan is tried (#18796).
//!
//! The events keep the time the log line was written, are filed under one "OneUptime Logs"
//! service per project, and name the log record they came from, its service, and the trace, span
//! and session it was written in. Each page runs through the full `SecurityLogScanner.storeEvents`
//! pipeline: sensitive-file answer judgement, OneUptime AWS session marking, OpenStack inventory
//! and user enrichment, traced-request follow-up, address & user vault token resolution (with
//! fail-closed erased-token enforcement), IP scrub-rule naming, threat-intel enrichment,
//! store-once deduplication under per-product locks for shared cloud/Entra records, real-time
//! detection rule screening, and the cases that the threats of security devices open and the risk
//! they add to who they name. A page is stored only once its threats are in line for their cases
//! ([`crate::security_threats_waiting`]); a scan that cannot put them there fails, and the next one
//! reads the page again.

use crate::openstack_audit_join;
use crate::refused_telemetry::{
    observe_refused_telemetry, REFUSED_TELEMETRY_OBSERVATION_RESULT_KEY,
    REFUSED_TELEMETRY_RESULT_KEY,
};
use crate::security_arrivals::{
    iso, may_wait_for_details, push_after_arrival_place, push_arrival_order, read_ch_date,
    read_iso, read_page_end, read_storing, ArrivalPlace, PartialWindow, ReadsSince, Skipped,
    MAX_SCAN_BACKLOG,
};
use crate::security_case_ingest::{SecurityDetectionSignal, SOURCE_CONNECTED_PRODUCT};
use crate::security_data_arrivals::{Pipeline, LOGS};
use crate::security_entity_risk::recorder::{EntityRisk, RiskFinding};
use crate::security_entity_risk::score::Observation;
use crate::security_event_dedupe::{
    find_existing_event_uids, lookup_of, stored_time_range, DedupeSource, LookupOptions,
};
use crate::security_event_rows::{
    build_security_event_row, insert_security_event_rows, insert_security_event_rows_sync,
    telemetry_service_from_name, TelemetryServiceMetadata,
};
use crate::security_event_store_once::{split, store_new, SplitEvents};
use crate::security_project_turns::Turn;
use crate::security_request_trace;
use crate::security_sensitive_files::{SensitiveFileScan, SensitiveFileSites};
use crate::security_signals::entities::{
    entities_from_observables, merge_security_entities, SecurityEntity, ENTITY_HOST,
    ENTITY_IP_ADDRESS, ENTITY_USER,
};
use crate::security_signals::imported_alerts::{
    case_minimum_severity, is_at_least_severity, product_alert_risk, risk_of_alerts,
};
use crate::security_signals::matched_events::{build_matched_event, MatchedEvents};
use crate::security_threats_waiting::{ThreatLine, ThreatSource, WAITING_FOR_CASE_KEY};
use crate::security_trusted_proxies::{read_trusted_proxies, PROXIES_NOT_READ};
use crate::security_vault_lookups;
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, ChParamType, ClickHouseClient,
    ParamOptions, QuerySettings, Statement,
};
use ou_domain_core::cloud_reads::oneuptime_aws_sessions;
use ou_runtime::job_failures::one_failed;
use ou_security::log_parsers::sensitive_file_answers::keep_sensitive_file_outcomes;
use ou_security::log_parsers::{
    parse_security_log_line, security_log_prefilter, SecurityLogLine, SecurityLogPrefilter,
    TrustedProxies, SECURITY_LOG_FORMAT_ATTRIBUTE,
};
use ou_security::normalized_event::NormalizedEvent;
use ou_security_rules::real_time;
use ou_telemetry::service_resolution::SERVICE_ENTITY_TYPE;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{BTreeMap, HashMap};
use tokio::time::Instant;
use uuid::Uuid;

/// Default ClickHouse cluster name when `CLICKHOUSE_CLUSTER_NAME` is unset.
const DEFAULT_CLICKHOUSE_CLUSTER_NAME: &str = "oneuptime";

/// The service every project's log events are filed under (`SECURITY_LOGS_SERVICE_NAME`).
pub const SECURITY_LOGS_SERVICE_NAME: &str = "OneUptime Logs";
/// Logs younger than this wait for the next scan, so a window is complete.
pub const LOG_SCAN_SETTLE_IN_SECONDS: i64 = 15;
/// The longest window one read covers.
pub const LOG_SCAN_WINDOW_IN_SECONDS: i64 = 5 * 60;
/// Candidate lines one query reads.
pub const LOG_SCAN_PAGE_SIZE: usize = 1000;
/// The most candidate lines one scan reads.
pub const LOG_SCAN_MAX_LINES_PER_RUN: usize = 50_000;
/// Logs written this long before they arrived are not read.
pub const LOG_SCAN_LATE_LOG_WINDOW_IN_MINUTES: i64 = 60;
/// The most of a log's body the scan reads (`SECURITY_LOG_SCAN_MAX_BODY_LENGTH`).
pub const SECURITY_LOG_SCAN_MAX_BODY_LENGTH: i64 = 256 * 1024;
/// Says in a source's result that a scan began to store events and has not ended well since.
const UNFINISHED_KEY: &str = "isUnfinished";

/// The formats a security device writes: the threats among their events open cases
/// (`SECURITY_DEVICE_LOG_FORMATS`).
const SECURITY_DEVICE_LOG_FORMATS: [&str; 5] =
    ["cef", "leef", "palo-alto", "fortigate", "cisco-asa"];
/// The OCSF classes of an alert a product raised (`IMPORTED_ALERT_CLASS_UIDS`).
const IMPORTED_ALERT_CLASS_UIDS: [i32; 2] = [2004, 2005];

/// A format's title, as the Connections page names it (`SECURITY_LOG_FORMATS`).
fn format_title(format: &str) -> Option<&'static str> {
    Some(match format {
        "ssh-sign-in" => "SSH sign-ins",
        "sudo" => "sudo",
        "windows-events" => "Windows events",
        "aws-cloudtrail" => "AWS CloudTrail",
        "google-cloud-audit" => "Google Cloud audit logs",
        "azure-activity" => "Azure activity and Entra ID logs",
        "azure-resource-logs" => "Azure Key Vault, Storage and SQL logs",
        "openstack-audit" => "OpenStack audit trail",
        "cef" => "CEF",
        "leef" => "LEEF",
        "palo-alto" => "Palo Alto Networks",
        "fortigate" => "Fortinet FortiGate",
        "cisco-asa" => "Cisco ASA",
        "kubernetes-audit" => "Kubernetes audit logs",
        "web-attack" => "Web attacks",
        _ => return None,
    })
}

/// What one sweep did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LogScanSummary {
    /// Sources scanned.
    pub sources_scanned: u64,
    /// Sources whose scan failed, recorded on the source.
    pub sources_failed: u64,
    /// Candidate lines read.
    pub logs_read: u64,
    /// Security events stored.
    pub events_found: u64,
    /// Cases the threats opened.
    pub cases_opened: u64,
}

/// The columns a page of lines is ordered by after its arrival.
const LOG_SCAN_ORDER_COLUMNS: [&str; 1] = ["_id"];

/// The prefilter as a condition on the body, each list of words one parameter, kept out of the
/// query's plan (`LogService.buildSecurityLogPrefilter`).
pub(crate) fn prefilter_condition(prefilter: &SecurityLogPrefilter) -> Statement {
    let keep_out = ParamOptions::keep_out_of_plan();
    let mut stmt = Statement::from_sql("(multiSearchAnyCaseInsensitive(body, ");
    stmt.push_text_array_param(&prefilter.any_of, keep_out);
    stmt.push_sql(")");
    for group in &prefilter.groups {
        stmt.push_sql(" OR (positionCaseInsensitive(body, ");
        stmt.push_text_param(&group.requires, keep_out);
        stmt.push_sql(") > 0");
        if !group.requires_any_of.is_empty() {
            stmt.push_sql(" AND multiSearchAnyCaseInsensitive(body, ");
            stmt.push_text_array_param(&group.requires_any_of, keep_out);
            stmt.push_sql(")");
        }
        stmt.push_sql(" AND multiSearchAnyCaseInsensitive(body, ");
        stmt.push_text_array_param(&group.any_of, keep_out);
        stmt.push_sql(")");
        if !group.none_of.is_empty() {
            stmt.push_sql(" AND (NOT multiSearchAnyCaseInsensitive(body, ");
            stmt.push_text_array_param(&group.none_of, keep_out);
            stmt.push_sql(")");
            if !group.unless_any_of.is_empty() {
                stmt.push_sql(" OR multiSearchAnyCaseInsensitive(body, ");
                stmt.push_text_array_param(&group.unless_any_of, keep_out);
                stmt.push_sql(")");
            }
            stmt.push_sql(")");
        }
        stmt.push_sql(")");
    }
    stmt.push_sql(")");
    stmt
}

/// One page of a project's logs that arrived in a window and hold a security record's words
/// (`LogService.findSecurityLogCandidates`): in arrival order, after `after`.
#[allow(clippy::too_many_arguments)]
async fn find_candidates(
    clickhouse: &ClickHouseClient,
    prefilter: &Statement,
    project_id: Uuid,
    arrived_after: DateTime<Utc>,
    arrived_until: DateTime<Utc>,
    happened_after: DateTime<Utc>,
    after: Option<&ArrivalPlace>,
    offset: u64,
) -> Result<Vec<Value>, String> {
    let mut stmt = Statement::from_sql(
        "SELECT _id, time, createdAt, primaryEntityId, primaryEntityType, traceId, spanId, sessionId, attributes, substring(body, 1, ",
    );
    stmt.push_param(
        ChParamType::Int64,
        SECURITY_LOG_SCAN_MAX_BODY_LENGTH.to_string(),
    );
    stmt.push_sql(") AS body FROM ");
    stmt.push_identifier(clickhouse.database());
    stmt.push_sql(".LogItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(happened_after),
    );
    stmt.push_sql(" AND createdAt > ");
    stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(arrived_after),
    );
    stmt.push_sql(" AND createdAt <= ");
    stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(arrived_until),
    );
    if let Some(after) = after {
        push_after_arrival_place(&mut stmt, &LOG_SCAN_ORDER_COLUMNS, after);
    }
    stmt.push_sql(" AND ");
    stmt.append(prefilter);
    push_arrival_order(&mut stmt, &LOG_SCAN_ORDER_COLUMNS);
    stmt.push_sql(" LIMIT ");
    stmt.push_param(ChParamType::Int64, LOG_SCAN_PAGE_SIZE.to_string());
    if offset > 0 {
        stmt.push_sql(" OFFSET ");
        stmt.push_param(ChParamType::Int64, offset.to_string());
    }
    clickhouse
        .query_statement_json_values(&stmt, &QuerySettings::background())
        .await
        .map_err(|e| format!("The project's logs could not be read: {e}"))
}

fn text_of(row: &Value, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// The service a log row was sent under; `None` for one sent under a host, a cluster or the like.
fn service_of(row: &Value) -> Option<Uuid> {
    if text_of(row, "primaryEntityType")? != SERVICE_ENTITY_TYPE {
        return None;
    }
    Uuid::parse_str(&text_of(row, "primaryEntityId")?).ok()
}

/// The names of the services that a project's lines were sent under, as a scan comes across them;
/// `None` for one that the project does not have.
#[derive(Default)]
struct ServiceNames(HashMap<Uuid, Option<String>>);

impl ServiceNames {
    /// Reads the names it does not know yet of the services of `rows`.
    ///
    /// # Errors
    ///
    /// When PostgreSQL cannot be read.
    async fn read(
        &mut self,
        deps: &ExecutorDeps,
        project_id: Uuid,
        rows: &[Value],
    ) -> Result<(), String> {
        let mut ids: Vec<Uuid> = rows
            .iter()
            .filter_map(service_of)
            .filter(|id| !self.0.contains_key(id))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            return Ok(());
        }
        let named: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT "_id", "name" FROM "Service" WHERE "projectId" = $1 AND "_id" = ANY($2)"#,
        )
        .bind(project_id)
        .bind(&ids)
        .fetch_all(&deps.pool)
        .await
        .map_err(|error| format!("The names of the logs' services could not be read: {error}"))?;
        self.0.extend(ids.into_iter().map(|id| (id, None)));
        self.0
            .extend(named.into_iter().map(|(id, name)| (id, Some(name))));
        Ok(())
    }

    /// The name of the service `row` was sent under.
    fn of(&self, row: &Value) -> Option<String> {
        self.0.get(&service_of(row)?).cloned().flatten()
    }
}

/// A log row as the parsers read it (`SecurityLogLine`), with the name of its service and the
/// proxies the project trusts to say where a request came from.
fn log_line_of(
    row: &Value,
    now: DateTime<Utc>,
    services: &ServiceNames,
    proxies: &TrustedProxies,
) -> SecurityLogLine {
    let attributes = row
        .get("attributes")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    SecurityLogLine {
        body: row
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        attributes,
        time: read_ch_date(row.get("time")).unwrap_or(now),
        log_id: text_of(row, "_id"),
        service_name: services.of(row),
        resource_id: text_of(row, "primaryEntityId"),
        resource_type: text_of(row, "primaryEntityType"),
        trace_id: text_of(row, "traceId"),
        span_id: text_of(row, "spanId"),
        session_id: text_of(row, "sessionId"),
        trusted_proxies: Some(proxies.clone()),
    }
}

fn format_of(event: &NormalizedEvent) -> String {
    event
        .attributes
        .get(SECURITY_LOG_FORMAT_ATTRIBUTE)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// Whether `event` is a threat a security product wrote: a security device's format, an alert's
/// class and an id (`isSecurityDeviceThreat`).
fn is_security_device_threat(event: &NormalizedEvent) -> bool {
    SECURITY_DEVICE_LOG_FORMATS.contains(&format_of(event).as_str())
        && IMPORTED_ALERT_CLASS_UIDS.contains(&event.class_uid)
        && !event.event_uid.is_empty()
}

/// The product a threat came from, as its case names it (`getLogThreatProductName`).
fn threat_product_name(event: &NormalizedEvent) -> String {
    let vendor = event.vendor_name.trim();
    let product = event.product_name.trim();
    let named = if !vendor.is_empty() && product.to_lowercase().starts_with(&vendor.to_lowercase())
    {
        product.to_string()
    } else {
        [vendor, product]
            .iter()
            .filter(|part| !part.is_empty())
            .copied()
            .collect::<Vec<&str>>()
            .join(" ")
    };
    if !named.is_empty() {
        return named;
    }
    format_title(&format_of(event))
        .unwrap_or("Security product")
        .to_string()
}

/// A threat's case description (`logThreatMarkdown`).
fn threat_markdown(event: &NormalizedEvent) -> String {
    use ou_markdown::FeedMarkdown;
    let format = format_of(event);
    let format_title = format_title(&format).map_or(format.clone(), str::to_string);
    let product = threat_product_name(event);
    let is_format_in_name = format_title.is_empty()
        || product
            .to_lowercase()
            .contains(&format_title.to_lowercase());
    let mut parts = vec![if is_format_in_name {
        FeedMarkdown::builder()
            .lit("A threat reported by **")
            .text(&product)
            .lit("** in the project's logs, read by **Your logs**.")
            .build()
            .into_string()
    } else {
        FeedMarkdown::builder()
            .lit("A threat reported by **")
            .text(&product)
            .lit("** in the project's logs (")
            .text(&format_title)
            .lit("), read by **Your logs**.")
            .build()
            .into_string()
    }];
    if !event.rule_name.is_empty() {
        parts.push(format!(
            "Rule: {}",
            FeedMarkdown::code(&event.rule_name).into_string()
        ));
    }
    if !event.message.is_empty() {
        parts.push(FeedMarkdown::code(&event.message).into_string());
    }
    parts.join("\n\n")
}

/// What an imported alert is about: its principal and target, and its observables
/// (`importedAlertEntities`).
fn imported_alert_entities(event: &NormalizedEvent) -> Vec<SecurityEntity> {
    let mut typed: Vec<SecurityEntity> = Vec::new();
    for (entity_type, value) in [
        (ENTITY_USER, &event.principal_user),
        (ENTITY_HOST, &event.principal_host),
        (ENTITY_IP_ADDRESS, &event.principal_ip),
        (ENTITY_USER, &event.target_user),
        (ENTITY_HOST, &event.target_host),
        (ENTITY_IP_ADDRESS, &event.target_ip),
    ] {
        if !value.trim().is_empty() {
            typed.push(SecurityEntity::new(entity_type, value.trim()));
        }
    }
    let observed = entities_from_observables(&event.observables);
    merge_security_entities(&[&typed, &observed])
}

/// The entity an imported alert groups on (`importedAlertGroupValue`).
fn imported_alert_group_value(event: &NormalizedEvent) -> Option<String> {
    [
        &event.principal_host,
        &event.target_host,
        &event.principal_user,
        &event.target_user,
        &event.principal_ip,
        &event.target_ip,
    ]
    .into_iter()
    .find(|value| !value.is_empty())
    .cloned()
}

/// A threat as a case signal (`logThreatSignal`).
fn threat_signal(
    project_id: Uuid,
    event: &NormalizedEvent,
    row: Option<&Value>,
) -> SecurityDetectionSignal {
    let product = threat_product_name(event);
    let title = if !event.rule_name.is_empty() {
        event.rule_name.clone()
    } else if !event.message.is_empty() {
        event.message.clone()
    } else {
        format!("{product} threat")
    };
    let group_value = imported_alert_group_value(event);
    let matched_events = row
        .and_then(Value::as_object)
        .and_then(build_matched_event)
        .map(|kept| MatchedEvents {
            events: vec![kept],
            outcomes: BTreeMap::new(),
        });
    SecurityDetectionSignal {
        project_id,
        source: SOURCE_CONNECTED_PRODUCT.to_string(),
        fingerprint: threat_key(event),
        title: match &group_value {
            Some(group) if !title.contains(group.as_str()) => format!("{title} — {group}"),
            _ => title,
        },
        description: Some(threat_markdown(event)),
        severity: event.severity_name.clone(),
        event_count: 1,
        group_value,
        entities: imported_alert_entities(event),
        mitre_tactics: event.mitre_tactics.clone(),
        mitre_techniques: event.mitre_techniques.clone(),
        rule_name: Some(if event.rule_name.is_empty() {
            product
        } else {
            event.rule_name.clone()
        }),
        sample_message: (!event.message.is_empty()).then(|| event.message.clone()),
        event_uid: Some(event.event_uid.clone()),
        matched_events,
        seen_at: event.time,
        firing_key: Some(threat_key(event)),
        ..SecurityDetectionSignal::default()
    }
}

/// What a threat is known by: the same however often its window is read.
fn threat_key(event: &NormalizedEvent) -> String {
    format!("logs:{}", event.event_uid)
}

/// What a threat adds to the risk of who it names (`riskFindingsForLogThreats`); `None` for one
/// that adds nothing.
fn threat_risk(event: &NormalizedEvent) -> Option<Observation> {
    let product = threat_product_name(event);
    let come_from = format!("logs:{}", product.to_lowercase());
    Some(Observation {
        firing_key: Some(threat_key(event)),
        ..product_alert_risk(&come_from, &product, event)?
    })
}

/// The threats that security products wrote in the logs of a source, as a scan finds them: those
/// at or above its Open Cases From open cases as a connected product's alerts do, the most severe
/// of the scan first. Every one of them, whatever its severity, adds to the risk of who it names
/// (`SecurityLogCases.recordThreats`).
struct FoundThreats<'a> {
    deps: &'a ExecutorDeps,
    source: &'a LogSource,
    line: ThreatLine<'a>,
    /// What those of each page add to the risk.
    risks: Vec<Vec<RiskFinding>>,
}

impl<'a> FoundThreats<'a> {
    fn of(deps: &'a ExecutorDeps, source: &'a LogSource) -> Self {
        Self {
            deps,
            source,
            line: ThreatLine::of(deps, source.project_id, ThreatSource::Logs(source.id)),
            risks: Vec::new(),
        }
    }

    /// Takes in the threats among the `events` of a page, which are about to be stored as `rows`.
    ///
    /// # Errors
    ///
    /// When they cannot be put in line for their cases: `events` must not be stored then.
    async fn add(&mut self, events: &[NormalizedEvent], rows: &[Value]) -> Result<(), String> {
        let project_id = self.source.project_id;
        let threats: Vec<&NormalizedEvent> = events
            .iter()
            .filter(|event| is_security_device_threat(event))
            .collect();
        if threats.is_empty() {
            return Ok(());
        }
        let mut stored: BTreeMap<String, &Value> = BTreeMap::new();
        for row in rows {
            if let Some(uid) = row.get("eventUid").and_then(Value::as_str) {
                stored.entry(uid.to_string()).or_insert(row);
            }
        }
        let minimum = case_minimum_severity(self.source.case_minimum_severity.as_deref());
        let signals = threats
            .iter()
            .filter(|event| {
                minimum.is_some_and(|minimum| is_at_least_severity(&event.severity_name, minimum))
            })
            .map(|event| threat_signal(project_id, event, stored.get(&event.event_uid).copied()))
            .collect();
        self.line.add(signals).await?;
        self.risks
            .push(risk_of_alerts(project_id, threats, threat_risk));
        Ok(())
    }

    /// Opens the cases of the most severe, until `until`, and records the risk. Returns how many
    /// cases it opened.
    async fn open_cases(&mut self, until: Instant) -> u64 {
        let opened = self.line.open_cases(until).await;
        // After the cases, so a risk that reaches the threshold joins theirs.
        for risk in std::mem::take(&mut self.risks) {
            EntityRisk::new(self.deps.clone()).record(risk).await;
        }
        opened
    }
}

/// The projects that turned "Your logs" on.
const PIPELINE: Pipeline = Pipeline {
    name: "SecurityLogScanner",
    turned_on: r#"SELECT "projectId", '', "cursor", "lastScannedAt"
        FROM "SecurityLogSource"
        WHERE "isEnabled" = true AND "deletedAt" IS NULL
        ORDER BY "lastScannedAt" ASC NULLS FIRST, "_id" ASC"#,
    table_of: |_| Some(LOGS),
};

/// An enabled source, as a scan reads it.
#[derive(Debug, Clone)]
struct LogSource {
    id: Uuid,
    project_id: Uuid,
    cursor: Option<String>,
    last_scan_result: Map<String, Value>,
    case_minimum_severity: Option<String>,
}

impl LogSource {
    /// Whether the scan before this one stored events and did not end well: this one reads the
    /// same lines again.
    fn is_tried_again(&self) -> bool {
        self.last_scan_result.get(UNFINISHED_KEY) == Some(&Value::Bool(true))
    }

    /// Notes that a scan begins to store events. Its end writes a result without the note.
    async fn note_unfinished(&self, deps: &ExecutorDeps) -> Result<(), String> {
        if self.is_tried_again() {
            return Ok(());
        }
        sqlx::query(
            r#"UPDATE "SecurityLogSource"
               SET "lastScanResult" =
                   COALESCE("lastScanResult", '{}') || jsonb_build_object($2::text, true)
               WHERE "_id" = $1"#,
        )
        .bind(self.id)
        .bind(UNFINISHED_KEY)
        .execute(&deps.pool)
        .await
        .map_err(|error| format!("That the scan stores events could not be written: {error}"))?;
        Ok(())
    }
}

/// Scans the logs of every project that turned "Your logs" on and got any since its last scan,
/// until the budget runs out (`SecurityLogScanner`'s cron and project turns, taken in one run).
///
/// # Errors
///
/// When the projects cannot be read, or ClickHouse is not reachable.
pub async fn scan_logs_for_security_events(
    deps: &ExecutorDeps,
    budget: std::time::Duration,
) -> Result<LogScanSummary, String> {
    let clickhouse = deps
        .clickhouse
        .as_ref()
        .ok_or("ClickHouse is not reachable; the logs cannot be scanned.")?;
    let prefilter = prefilter_condition(&security_log_prefilter());
    let turns = PIPELINE
        .run_round(deps, budget, |project_id, until| {
            scan_project(deps, clickhouse, &prefilter, project_id, until)
        })
        .await?;
    let mut all = LogScanSummary::default();
    for one in turns {
        all.sources_scanned += one.sources_scanned;
        all.sources_failed += one.sources_failed;
        all.logs_read += one.logs_read;
        all.events_found += one.events_found;
        all.cases_opened += one.cases_opened;
    }
    Ok(all)
}

/// One project's turn, until `until`: a scan of each of its enabled sources (`scanProject`).
async fn scan_project(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    prefilter: &Statement,
    project_id: Uuid,
    until: Instant,
) -> Turn<LogScanSummary> {
    let mut turn = Turn::<LogScanSummary>::default();
    let done = &mut turn.done;
    let sources = match sources_of(deps, project_id).await {
        Ok(sources) => sources,
        Err(error) => {
            done.sources_failed += 1;
            tracing::error!(%project_id, %error, "SecurityLogScanner: the project's log sources could not be read");
            one_failed("projects", &error);
            return turn;
        }
    };
    for source in &sources {
        if done.sources_scanned > 0 && Instant::now() >= until {
            turn.has_more = true;
            break;
        }
        done.sources_scanned += 1;
        let mut found = FoundThreats::of(deps, source);
        let now = Utc::now();
        match scan_source(deps, clickhouse, prefilter, source, until, now, &mut found).await {
            Ok(scan) => {
                done.logs_read += scan.logs_read;
                done.events_found += scan.events_found;
                done.cases_opened += scan.cases_opened;
                turn.has_more |= scan.is_out_of_time;
            }
            Err(error) => {
                done.sources_failed += 1;
                // The threats it put in line open their cases all the same.
                done.cases_opened += found.open_cases(until).await;
                record_failure(deps, source, &error).await;
            }
        }
    }
    turn
}

/// A project's enabled sources, the longest unscanned first.
async fn sources_of(deps: &ExecutorDeps, project_id: Uuid) -> Result<Vec<LogSource>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "cursor", "lastScanResult", "caseMinimumSeverity"
           FROM "SecurityLogSource"
           WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL
           ORDER BY "lastScannedAt" ASC NULLS FIRST, "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(&deps.pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(LogSource {
                id: row.try_get("_id")?,
                project_id,
                cursor: row.try_get("cursor").ok().flatten(),
                last_scan_result: row
                    .try_get::<Option<Value>, _>("lastScanResult")
                    .ok()
                    .flatten()
                    .and_then(|v| v.as_object().cloned())
                    .unwrap_or_default(),
                case_minimum_severity: row.try_get("caseMinimumSeverity").ok().flatten(),
            })
        })
        .collect()
}

/// Records a scan that failed on its source: its cursor stays, so the next reads the same again,
/// and stores what is not stored yet.
async fn record_failure(deps: &ExecutorDeps, source: &LogSource, error: &str) {
    tracing::error!(project_id = %source.project_id, error = %error, "SecurityLogScanner: scan of project failed");
    let message: String = error.chars().take(1000).collect();
    let written = sqlx::query(
        r#"UPDATE "SecurityLogSource" SET "lastScannedAt" = $2, "lastError" = $3, "updatedAt" = $2
           WHERE "_id" = $1"#,
    )
    .bind(source.id)
    .bind(Utc::now())
    .bind(message)
    .execute(&deps.pool)
    .await;
    if let Err(error) = written {
        tracing::error!(source_id = %source.id, error = %error, "SecurityLogScanner: the scan's failure could not be recorded");
    }
}

/// What one source's scan read and found (`SecurityLogScanResult`'s counts).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SourceScanCounts {
    /// Candidate lines read.
    pub logs_read: u64,
    /// Events stored.
    pub events_found: u64,
    /// Cases the threats opened.
    pub cases_opened: u64,
    /// Whether it stopped part way since its time was over.
    pub is_out_of_time: bool,
}

/// Which of `events` are stored, and which are not. One is stored when its id is, with its time:
/// some devices give one id to several records.
async fn stored_and_new(
    clickhouse: &ClickHouseClient,
    cluster: &str,
    project_id: Uuid,
    events: Vec<NormalizedEvent>,
    now: DateTime<Utc>,
) -> Result<(Vec<NormalizedEvent>, Vec<NormalizedEvent>), String> {
    let mut by_product: BTreeMap<(String, String), Vec<NormalizedEvent>> = BTreeMap::new();
    for event in events {
        let product = (event.vendor_name.clone(), event.product_name.clone());
        by_product.entry(product).or_default().push(event);
    }
    let options = LookupOptions::at(now);
    let (mut stored, mut new) = (Vec::new(), Vec::new());
    for ((vendor_name, product_name), events) in by_product {
        let source = DedupeSource {
            project_id,
            vendor_name: &vendor_name,
            product_name: &product_name,
            cluster,
        };
        let lookup = lookup_of(&events, &options);
        let existing = find_existing_event_uids(clickhouse, &source, &lookup, None, true)
            .await
            .map_err(|error| error.to_string())?;
        for event in events {
            let at = event.time.timestamp_millis();
            let is_stored = existing
                .stored_at
                .get(&event.event_uid)
                .is_some_and(|times| {
                    stored_time_range(&event, &options).is_none()
                        || times.iter().any(|time| time.timestamp_millis() == at)
                });
            if is_stored {
                stored.push(event);
            } else {
                new.push(event);
            }
        }
    }
    Ok((stored, new))
}

/// Enriches parsed security log events, as far as it can: an error says what could not be read.
async fn enrich_log_events(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    events: &mut [NormalizedEvent],
) -> Result<(), String> {
    // 1. Mark OneUptime's own AWS CloudTrail sessions (#10427).
    let _ = oneuptime_aws_sessions::mark_security_events(
        Some(deps.cache.as_ref()),
        &project_id.to_string(),
        events,
    )
    .await;

    // 2. Enrich OpenStack audit events with same-request context, inventory names,
    //    and cached user names (`OpenStackAuditJoin`).
    openstack_audit_join::enrich_events(&deps.pool, deps.cache.as_ref(), project_id, events).await;

    // 3. Follow lines written inside a traced request into that trace (`SecurityRequestTrace`).
    let followed =
        security_request_trace::follow_events(deps, clickhouse, project_id, events).await;

    // 4. Keep sensitive-file outcomes decided by the site's own page (#10912).
    keep_sensitive_file_outcomes(events);

    // 5. Name Hash-rule addresses and users from the vaults (#10395, #10632, #10908),
    //    then name the IP scrub rule behind any address that stays hidden (#10397).
    let addresses =
        security_vault_lookups::name_hashed_addresses(deps, clickhouse, project_id, events).await;
    let users =
        security_vault_lookups::name_hashed_users(&deps.pool, clickhouse, project_id, events).await;
    security_vault_lookups::name_scrub_rules(&deps.pool, project_id, events).await;

    // 6. Stamp Threat Intel indicator matches before rows are built.
    crate::threat_intel::enricher::enrich_normalized_events(clickhouse, project_id, events).await;
    followed.and(addresses).and(users).map(|_| ())
}

/// Puts the threats among security log events in line for their cases, queues the events for the
/// rules that run in real time, and stores both direct and shared-product records in ClickHouse.
/// Returns the events that were stored.
async fn store_log_events(
    found: &mut FoundThreats<'_>,
    clickhouse: &ClickHouseClient,
    cluster: &str,
    service: &TelemetryServiceMetadata,
    events: Vec<NormalizedEvent>,
    now: DateTime<Utc>,
) -> Result<Vec<NormalizedEvent>, String> {
    let (deps, source) = (found.deps, found.source);
    let project_id = source.project_id;
    // Shared-product records are stored once under per-product locks (`SecurityEventStoreOnce`);
    // all other log events insert directly, but for those that a scan which failed has stored. The
    // cases and the real-time rules hear of them before they are stored.
    let SplitEvents { shared, rest } = split(events);
    let mut stored_events: Vec<NormalizedEvent> = Vec::new();

    if !rest.is_empty() {
        let row_of =
            |event: &NormalizedEvent| build_security_event_row(event, project_id, service, now);
        let rest_rows: Vec<Value> = rest.iter().map(row_of).collect();
        found.add(&rest, &rest_rows).await?;
        let (stored, new) = if source.is_tried_again() {
            stored_and_new(clickhouse, cluster, project_id, rest, now).await?
        } else {
            (Vec::new(), rest)
        };
        let new_rows: Vec<Value> = new.iter().map(row_of).collect();
        real_time::screen(&deps.pool, project_id, &new_rows).await?;
        insert_security_event_rows(clickhouse, &new_rows).await?;
        stored_events.extend(new);
        stored_events.extend(stored);
    }

    for group in shared {
        let found = &mut *found;
        let kept = store_new(
            clickhouse,
            cluster,
            deps.valkey.as_deref(),
            project_id,
            group,
            move |fresh| async move {
                let group_rows: Vec<Value> = fresh
                    .iter()
                    .map(|event| build_security_event_row(event, project_id, service, now))
                    .collect();
                found.add(&fresh, &group_rows).await?;
                real_time::screen(&deps.pool, project_id, &group_rows).await?;
                insert_security_event_rows_sync(clickhouse, &group_rows).await
            },
        )
        .await?;
        stored_events.extend(kept);
    }

    Ok(stored_events)
}

/// One source's scan: the windows since its cursor read, what they hold stored, its cursor and
/// result written (`scanSource`).
async fn scan_source(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    prefilter: &Statement,
    source: &LogSource,
    deadline: Instant,
    now: DateTime<Utc>,
    found: &mut FoundThreats<'_>,
) -> Result<SourceScanCounts, String> {
    let settle = Duration::seconds(LOG_SCAN_SETTLE_IN_SECONDS);
    let storing = read_storing(&deps.pool).await?;
    let clock = storing.clock(now, settle);
    let until = clock - settle;
    let mut cursor = source
        .cursor
        .as_deref()
        .and_then(|c| DateTime::parse_from_rfc3339(c).ok())
        .map_or(until, |c| c.with_timezone(&Utc));
    let previous = &source.last_scan_result;
    let reads_since = ReadsSince::read(previous, cursor);
    let mut resume = PartialWindow::read(previous, cursor, LOG_SCAN_ORDER_COLUMNS.len());
    let skipped = Skipped::at(cursor, clock);
    if let Some(skipped) = skipped {
        cursor = skipped.to;
        resume = PartialWindow::default();
    }
    let mut last_found_by_format: Map<String, Value> = previous
        .get("lastFoundAtByFormat")
        .and_then(Value::as_object)
        .map(|found| {
            found
                .iter()
                .filter(|(format, at)| {
                    format_title(format).is_some() && read_iso(Some(at)).is_some()
                })
                .map(|(format, at)| (format.clone(), at.clone()))
                .collect()
        })
        .unwrap_or_default();
    let mut by_format: BTreeMap<String, u64> = BTreeMap::new();
    let mut counts = SourceScanCounts::default();
    let mut windows = 0u64;
    let mut scanned_to = cursor;
    let scanned_from = cursor;
    let mut partial = PartialWindow::default();
    let mut service: Option<TelemetryServiceMetadata> = None;
    let mut names = ServiceNames::default();
    let mut last_event_found_at: Option<DateTime<Utc>> = None;
    let mut unread: Option<String> = None;
    let cluster = deps
        .env
        .get_non_empty("CLICKHOUSE_CLUSTER_NAME")
        .unwrap_or_else(|| DEFAULT_CLICKHOUSE_CLUSTER_NAME.to_string());
    let (proxies, are_all_read) = read_trusted_proxies(deps, source.project_id).await;
    if !are_all_read && may_wait_for_details(cursor, clock) {
        return Err(PROXIES_NOT_READ.to_string());
    }
    let mut sites = SensitiveFileSites::for_scan(
        deps.cache.clone(),
        source.project_id,
        SensitiveFileScan::Logs,
        now.timestamp_millis(),
    );

    'windows: while cursor < until {
        let window_end = (cursor + Duration::seconds(LOG_SCAN_WINDOW_IN_SECONDS)).min(until);
        let resumed = std::mem::take(&mut resume);
        let mut processed = resumed.processed;
        let mut offset = if resumed.after.is_some() {
            0
        } else {
            processed
        };
        let mut after = resumed.after;
        loop {
            counts.is_out_of_time = Instant::now() >= deadline;
            if counts.logs_read >= LOG_SCAN_MAX_LINES_PER_RUN as u64 || counts.is_out_of_time {
                partial = PartialWindow {
                    start: Some(cursor),
                    processed,
                    after,
                };
                break 'windows;
            }
            let rows = find_candidates(
                clickhouse,
                prefilter,
                source.project_id,
                cursor,
                window_end,
                cursor - Duration::minutes(LOG_SCAN_LATE_LOG_WINDOW_IN_MINUTES),
                after.as_ref(),
                offset,
            )
            .await?;
            counts.logs_read += rows.len() as u64;
            names.read(deps, source.project_id, &rows).await?;
            let parsed: Vec<NormalizedEvent> = rows
                .iter()
                .flat_map(|row| parse_security_log_line(&log_line_of(row, now, &names, &proxies)))
                .collect();
            let mut events = sites.judge(parsed).await;
            if !events.is_empty() {
                let enriched =
                    enrich_log_events(deps, clickhouse, source.project_id, &mut events).await;
                if let Err(error) = enriched {
                    if may_wait_for_details(cursor, clock) {
                        // Nothing of this page is stored: the next scan begins with it.
                        tracing::warn!(project_id = %source.project_id, %error, "SecurityLogScanner: the next scan reads the last lines again");
                        unread = Some(error.chars().take(1000).collect());
                        partial = PartialWindow {
                            start: Some(cursor),
                            processed,
                            after,
                        };
                        break 'windows;
                    }
                    tracing::warn!(project_id = %source.project_id, %error, "SecurityLogScanner: events are stored without what could not be read about them for an hour");
                }
                if service.is_none() {
                    source.note_unfinished(deps).await?;
                    service = Some(
                        telemetry_service_from_name(
                            &deps.pool,
                            source.project_id,
                            SECURITY_LOGS_SERVICE_NAME,
                        )
                        .await?,
                    );
                }
                // They arrive now: rules read by that, and a scan may take minutes.
                let now = Utc::now();
                let Some(service) = service.as_ref() else {
                    break 'windows;
                };
                let stored_events =
                    store_log_events(found, clickhouse, &cluster, service, events, now).await?;
                for event in &stored_events {
                    let format = format_of(event);
                    *by_format.entry(format.clone()).or_insert(0) += 1;
                    last_found_by_format.insert(format, json!(iso(now)));
                }
                counts.events_found += stored_events.len() as u64;
                if !stored_events.is_empty() {
                    last_event_found_at = Some(now);
                }
            }
            processed += rows.len() as u64;
            offset = 0;
            if rows.len() < LOG_SCAN_PAGE_SIZE {
                break;
            }
            after = read_page_end(&rows, &LOG_SCAN_ORDER_COLUMNS, "log line")?;
        }
        cursor = window_end;
        windows += 1;
        scanned_to = cursor;
    }

    if let Some(Skipped { from, to }) = skipped {
        tracing::warn!(
            project_id = %source.project_id,
            "SecurityLogScanner: the project fell more than {} hours behind; the logs that arrived between {} and {} were not read",
            MAX_SCAN_BACKLOG.num_hours(),
            iso(from),
            iso(to)
        );
    }
    sites.save().await;
    counts.cases_opened = found.open_cases(deadline).await;
    let mut result = Map::new();
    for (key, value) in [
        ("logsRead", json!(counts.logs_read)),
        ("eventsFound", json!(counts.events_found)),
        ("byFormat", json!(by_format)),
        ("lastFoundAtByFormat", json!(last_found_by_format)),
        ("windows", json!(windows)),
        ("casesOpened", json!(counts.cases_opened)),
        ("scannedFrom", json!(iso(scanned_from))),
        ("scannedTo", json!(iso(scanned_to))),
    ] {
        result.insert(key.to_string(), value);
    }
    let skipped = Skipped::and(skipped, reads_since.of(storing.passed(scanned_to)));
    Skipped::write(skipped, previous, now, &mut result);
    reads_since.write(cursor, &mut result);
    partial.write(&mut result);
    let refused = observe_refused_telemetry(
        &deps.pool,
        deps.cache.as_ref(),
        source.project_id,
        "Logs",
        Some(previous),
        now,
    )
    .await;
    result.insert(
        REFUSED_TELEMETRY_RESULT_KEY.to_string(),
        json!(refused.refusals),
    );
    result.insert(
        REFUSED_TELEMETRY_OBSERVATION_RESULT_KEY.to_string(),
        json!(refused.observation),
    );
    sqlx::query(
        r#"UPDATE "SecurityLogSource"
           SET "cursor" = $2, "lastScannedAt" = $3, "lastError" = $7,
               "lastScanResult" = $4 || jsonb_strip_nulls(jsonb_build_object(
                   $6::text, "lastScanResult"->$6)),
               "lastEventFoundAt" = COALESCE($5, "lastEventFoundAt"), "updatedAt" = $3
           WHERE "_id" = $1"#,
    )
    .bind(source.id)
    .bind(iso(cursor))
    .bind(now)
    .bind(Value::Object(result))
    .bind(last_event_found_at)
    // How many threats wait for their cases is written with the cases.
    .bind(WAITING_FOR_CASE_KEY)
    .bind(&unread)
    .execute(&deps.pool)
    .await
    .map_err(|e| format!("Where the scan got to could not be written: {e}"))?;
    Ok(counts)
}
