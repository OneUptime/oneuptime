//! "Your OneUptime data" (`SecurityEvents:ScanTelemetryForSecurityEvents`), as Node's
//! `SecurityEvent/TelemetryScan/SecurityTelemetryScanner.ts` scans it: every minute, for each
//! kind of telemetry a project turned on, what ARRIVED since the last scan is read for attacks -
//! requests in its traces ([`traces`]), scans, sweeps, large transfers in its network flows
//! ([`probes`] holds OneUptime's own apart), changes to who may do what in its audit log, one
//! user in two countries in its session replay - and each is stored once as a security event, so
//! the detection rules run on data OneUptime already has.
//!
//! A scan reads a window at a time, some seconds behind the clock so a window's last rows have
//! landed; a kind that is counted is read only in whole windows. It reads at most twenty thousand
//! records, for as long as its turn has time, and one that stops part way through a window keeps
//! its place there for the next. A project that fell more than a day behind starts again from
//! there, and its result says what it skipped. The events keep the time they happened and are
//! filed under one service a kind ("OneUptime Traces").
//!
//! Each event an indicator of the project's threat intel feeds names is stamped with it
//! (`crate::threat_intel::enricher`) before it is stored, and a window's traffic with an address
//! a feed knows is a finding of its own.
//!
//! Cloud audit logs are read as a cloud account's logs are collected, not by this scan.

mod missing_audit_log;
pub mod probes;
pub mod rows;
pub mod statements;
pub mod traces;

use crate::refused_telemetry::{
    observe_refused_telemetry, REFUSED_TELEMETRY_OBSERVATION_RESULT_KEY,
    REFUSED_TELEMETRY_RESULT_KEY,
};
use crate::security_arrivals::{
    iso, may_wait_for_details, read_page_end, read_storing, ArrivalPlace, PartialWindow,
    ReadsSince, Skipped, MAX_SCAN_BACKLOG,
};
use crate::security_data_arrivals::{Pipeline, AUDIT_LOG, NETWORK_FLOWS, RUM_SESSIONS, SPANS};
use crate::security_event_dedupe::{
    find_existing_event_uids, lookup_of, DedupeSource, LookupOptions, TimeRange,
};
use crate::security_event_rows::{
    build_security_event_row, insert_security_event_rows, telemetry_service_from_name,
    TelemetryServiceMetadata,
};
use crate::security_project_turns::Turn;
use crate::security_sensitive_files::{SensitiveFileScan, SensitiveFileSites};
use crate::security_threat_intel_lookup::find_active_indicators_by_values;
use crate::security_trusted_proxies::{read_trusted_proxies, PROXIES_NOT_READ};
use crate::threat_intel::enricher::has_indicators_for_project;
use chrono::{DateTime, Duration, NaiveTime, Utc};
use ou_db_ch::ClickHouseClient;
use ou_runtime::job_failures::one_failed;
use ou_security::log_parsers::js::js_trim;
use ou_security::log_parsers::TrustedProxies;
use ou_security::normalized_event::NormalizedEvent;
use ou_security::telemetry_signals::audit::{
    build_audit_record_event, build_mass_delete_event, AuditActor, AuditRecordNameReaders,
    AuditScanRecord, MassDeleteRow, AUDIT_SECURITY_RESOURCE_TYPES, MASS_DELETE_MIN_DELETES,
};
use ou_security::telemetry_signals::flow::{
    build_large_transfer_event, build_threat_intel_overflow_event,
    build_threat_intel_traffic_event, select_threat_intel_candidates, FlowPairRow, FlowRowBase,
    FlowWindow, NetworkSweepRow, PortScanRow, LARGE_TRANSFER_MIN_BYTES, MAX_FLOW_ROWS_PER_SIGNAL,
    NETWORK_SWEEP_MIN_HOSTS, PORT_SCAN_MIN_PORTS,
};
use ou_security::telemetry_signals::rum::{
    build_user_in_two_countries_event, RumScanSession, RumUserCountriesRow,
    RUM_COUNTRY_WINDOW_IN_MINUTES,
};
use ou_security::telemetry_signals::{
    is_set_aside_signal, signal_of, SecurityTelemetrySignal, SecurityTelemetrySourceKind,
    SECURITY_TELEMETRY_VENDOR_NAME,
};
use ou_security_rules::real_time;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::Row;
use statements::{Page, TelemetryScanWindow, AUDIT_SCAN_ORDER_COLUMNS};
use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;
use tokio::time::Instant;
use uuid::Uuid;

/// Records one read takes.
pub const TELEMETRY_SCAN_PAGE_SIZE: usize = 1000;
/// The most records one scan of a source reads.
pub const TELEMETRY_SCAN_MAX_RECORDS_PER_RUN: u64 = 20_000;
const MAX_MASS_DELETE_ACTORS: usize = 20;
const MAX_RUM_USERS_PER_WINDOW: usize = 50;
const MAX_RUM_SESSIONS_PER_USER: usize = 20;

/// The default of `CLICKHOUSE_CLUSTER_NAME`.
const DEFAULT_CLICKHOUSE_CLUSTER_NAME: &str = "oneuptime";

/// How a kind of telemetry is scanned (`TelemetryScanPlan`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Plan {
    /// Rows younger than this wait for the next scan.
    settle: Duration,
    /// The longest window one read covers.
    window: Duration,
    /// What happened longer before it arrived than this is not read.
    late: Duration,
    /// Whether only whole windows are read: what a window counts would be cut in two.
    whole_windows_only: bool,
}

fn plan_of(kind: SecurityTelemetrySourceKind) -> Plan {
    let (settle_seconds, late_minutes, whole_windows_only) = match kind {
        SecurityTelemetrySourceKind::Traces => (60, 60, false),
        SecurityTelemetrySourceKind::NetworkFlows => (60, 60, true),
        SecurityTelemetrySourceKind::RumSessions => (2 * 60, 0, true),
        // An entry is in the audit log within half a minute of its time
        // (`store_audit_log_entries`).
        SecurityTelemetrySourceKind::AuditLog => (60, 0, true),
        SecurityTelemetrySourceKind::CloudAudit => (15, 0, true),
    };
    Plan {
        settle: Duration::seconds(settle_seconds),
        window: Duration::minutes(5),
        late: Duration::minutes(late_minutes),
        whole_windows_only,
    }
}

/// What a read of a window, or of a page of it, found (`TelemetryWindowRead`).
#[derive(Debug, Default)]
pub struct WindowRead {
    /// The events.
    pub events: Vec<NormalizedEvent>,
    /// How many records were read for them.
    pub records_read: u64,
    /// How many of the window's rows the page took.
    pub page_rows: u64,
    /// Whether the window has more.
    pub has_more: bool,
    /// The last of the page's rows, when it has.
    pub last: Option<ArrivalPlace>,
    /// How many matches per signal were above the per-window cap and left out.
    pub omitted_by_signal: BTreeMap<String, u64>,
}

fn flow_base(row: &Value) -> FlowRowBase {
    FlowRowBase {
        bytes: rows::number(row, "bytes"),
        packets: rows::number(row, "packets"),
        flows: rows::number(row, "flows"),
        first_seen: rows::date(row, "firstSeen"),
        last_seen: rows::date(row, "lastSeen"),
        device_id: rows::text(row, "deviceId"),
    }
}

/// A whole window of a project's network flows (`FlowSecurityScan.readWindow`).
async fn read_flows(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    window: &TelemetryScanWindow,
) -> Result<WindowRead, String> {
    let flow_window = FlowWindow {
        from: window.arrived_after,
        to: window.arrived_until,
    };
    let sources = probes::read_sources(
        &deps.pool,
        &deps.env.get_non_empty("IP_WHITELIST").unwrap_or_default(),
        window.project_id,
        &flow_window,
    )
    .await;
    let probe_addresses = sources.addresses();
    let failed = |e| format!("The project's network flows could not be read: {e}");
    let pairs = clickhouse
        .query_statement_json_values(
            &statements::flow_pairs(
                clickhouse.database(),
                window,
                PORT_SCAN_MIN_PORTS,
                LARGE_TRANSFER_MIN_BYTES,
                MAX_FLOW_ROWS_PER_SIGNAL,
                &probe_addresses,
            ),
            &statements::settings(),
        )
        .await
        .map_err(failed)?;
    let sweeps = clickhouse
        .query_statement_json_values(
            &statements::network_sweeps(
                clickhouse.database(),
                window,
                NETWORK_SWEEP_MIN_HOSTS,
                MAX_FLOW_ROWS_PER_SIGNAL,
                &probe_addresses,
            ),
            &statements::settings(),
        )
        .await
        .map_err(failed)?;
    let pairs_of = |signal: &'static str| {
        pairs
            .iter()
            .filter(move |row| rows::text(row, "signal") == signal)
    };
    let scans: Vec<PortScanRow> = pairs_of(statements::PAIR_PORT_SCAN)
        .chain(pairs_of(statements::PAIR_PROBE_PORT_SCAN))
        .map(|row| PortScanRow {
            base: flow_base(row),
            src_ip: rows::text(row, "srcIp"),
            dst_ip: rows::text(row, "dstIp"),
            ports: rows::whole(row, "ports"),
            sample_ports: rows::wholes(row, "samplePorts"),
        })
        .collect();
    // In the read's order: everyone else's sweeps, then the probes'.
    let swept: Vec<NetworkSweepRow> = sweeps
        .iter()
        .map(|row| NetworkSweepRow {
            base: flow_base(row),
            src_ip: rows::text(row, "srcIp"),
            dst_port: rows::whole(row, "dstPort"),
            hosts: rows::whole(row, "hosts"),
            sample_hosts: rows::texts(row, "sampleHosts"),
        })
        .collect();
    let mut omitted_by_signal: BTreeMap<String, u64> = BTreeMap::new();
    let note_omitted =
        |map: &mut BTreeMap<String, u64>, signal: SecurityTelemetrySignal, count: u64| {
            if count > 0 {
                *map.entry(signal.as_str().to_string()).or_insert(0) += count;
            }
        };
    let omitted_from_rows = |subset: &[&Value]| -> u64 {
        let total = subset
            .first()
            .map(|row| u64::try_from(rows::whole(row, "totalRows")).unwrap_or(0))
            .unwrap_or(0);
        total.saturating_sub(subset.len() as u64)
    };
    let port_scan_rows: Vec<&Value> = pairs_of(statements::PAIR_PORT_SCAN).collect();
    note_omitted(
        &mut omitted_by_signal,
        SecurityTelemetrySignal::PortScan,
        omitted_from_rows(&port_scan_rows),
    );
    let large_transfer_rows: Vec<&Value> = pairs_of(statements::PAIR_LARGE_TRANSFER).collect();
    note_omitted(
        &mut omitted_by_signal,
        SecurityTelemetrySignal::LargeOutboundTransfer,
        omitted_from_rows(&large_transfer_rows),
    );
    let non_probe_sweeps: Vec<&Value> = sweeps
        .iter()
        .filter(|row| rows::whole(row, "isProbe") == 0)
        .collect();
    note_omitted(
        &mut omitted_by_signal,
        SecurityTelemetrySignal::NetworkSweep,
        omitted_from_rows(&non_probe_sweeps),
    );

    let (mut events, read_again) = probes::examine(
        deps,
        clickhouse,
        window,
        &flow_window,
        &sources,
        &scans,
        &swept,
    )
    .await;
    events.extend(
        pairs_of(statements::PAIR_LARGE_TRANSFER)
            .filter_map(|row| build_large_transfer_event(&flow_pair(row), &flow_window)),
    );
    let (known_bad, threat_intel_rows, omitted_threat_intel) =
        read_threat_intel_traffic(clickhouse, window, &flow_window).await;
    note_omitted(
        &mut omitted_by_signal,
        SecurityTelemetrySignal::ThreatIntelTraffic,
        omitted_threat_intel,
    );
    events.extend(known_bad);
    Ok(WindowRead {
        events,
        records_read: (pairs.len() + sweeps.len()) as u64 + read_again + threat_intel_rows,
        omitted_by_signal,
        ..WindowRead::default()
    })
}

/// A pair of addresses' row (`toFlowPairRow`).
fn flow_pair(row: &Value) -> FlowPairRow {
    FlowPairRow {
        base: flow_base(row),
        src_ip: rows::text(row, "srcIp"),
        dst_ip: rows::text(row, "dstIp"),
        dst_port: rows::whole(row, "topPort"),
        protocol: rows::whole(row, "topProtocol"),
    }
}

/// The busiest public addresses of a window threat intel is asked about
/// (`MAX_THREAT_INTEL_ADDRESSES`).
const MAX_THREAT_INTEL_ADDRESSES: usize = 2000;
/// The addresses of a window the database is asked for, before the public ones are kept
/// (`MAX_FLOW_ADDRESSES_READ`).
const MAX_FLOW_ADDRESSES_READ: usize = 5000;

/// `readThreatIntelTraffic`: traffic with an address a feed knows - the window's busiest public
/// addresses looked up among the project's active indicators (by themselves or by a range that
/// holds them), then the traffic of each one found. Nothing is read for a project with no threat
/// intel, and a lookup that fails is logged: the window's other findings are stored. The events,
/// and the records read.
async fn read_threat_intel_traffic(
    clickhouse: &ClickHouseClient,
    window: &TelemetryScanWindow,
    flow_window: &FlowWindow,
) -> (Vec<NormalizedEvent>, u64, u64) {
    let mut events: Vec<NormalizedEvent> = Vec::new();
    let mut read = 0;
    let mut omitted = 0;
    if let Err(error) = threat_intel_traffic(
        clickhouse,
        window,
        flow_window,
        &mut events,
        &mut read,
        &mut omitted,
    )
    .await
    {
        tracing::warn!(project_id = %window.project_id, error = %error, "FlowSecurityScan: could not check the project's network flows against threat intel; the window's other findings are stored.");
    }
    (events, read, omitted)
}

async fn threat_intel_traffic(
    clickhouse: &ClickHouseClient,
    window: &TelemetryScanWindow,
    flow_window: &FlowWindow,
    events: &mut Vec<NormalizedEvent>,
    read: &mut u64,
    omitted: &mut u64,
) -> Result<(), String> {
    if !has_indicators_for_project(clickhouse, window.project_id).await? {
        return Ok(());
    }
    let address_rows = clickhouse
        .query_statement_json_values(
            &statements::flow_addresses(clickhouse.database(), window, MAX_FLOW_ADDRESSES_READ),
            &statements::settings(),
        )
        .await
        .map_err(|error| error.to_string())?;
    *read += address_rows.len() as u64;
    let addresses: Vec<String> = address_rows
        .iter()
        .map(|row| rows::text(row, "address"))
        .collect();
    let candidates = select_threat_intel_candidates(&addresses, MAX_THREAT_INTEL_ADDRESSES);
    if candidates.is_empty() {
        return Ok(());
    }
    let indicators = find_active_indicators_by_values(
        clickhouse,
        &window.project_id.to_string(),
        &candidates,
        Utc::now(),
    )
    .await?;
    // Keep candidates' priority order (outbound-called addresses first, then busiest) instead of
    // arbitrary ClickHouse indicator return order.
    let matched: HashSet<String> = indicators
        .iter()
        .map(|indicator| js_trim(indicator.matched_value()).to_string())
        .collect();
    let known: Vec<String> = candidates
        .iter()
        .filter(|candidate| matched.contains(candidate.as_str()))
        .cloned()
        .collect();
    if known.is_empty() {
        return Ok(());
    }
    let asked: Vec<String> = known
        .iter()
        .take(MAX_FLOW_ROWS_PER_SIGNAL)
        .cloned()
        .collect();
    let omitted_addresses: Vec<String> = known
        .iter()
        .skip(MAX_FLOW_ROWS_PER_SIGNAL)
        .cloned()
        .collect();
    let traffic = clickhouse
        .query_statement_json_values(
            &statements::flows_of_addresses(
                clickhouse.database(),
                window,
                &asked,
                MAX_FLOW_ROWS_PER_SIGNAL,
            ),
            &statements::settings(),
        )
        .await
        .map_err(|error| error.to_string())?;
    *read += traffic.len() as u64;
    let total_rows = traffic
        .first()
        .map(|row| u64::try_from(rows::whole(row, "totalRows")).unwrap_or(0))
        .unwrap_or(0);
    let omitted_rows = total_rows.saturating_sub(traffic.len() as u64);
    for row in &traffic {
        let pair = flow_pair(row);
        let known_address = if known.contains(&pair.dst_ip) {
            pair.dst_ip.clone()
        } else if known.contains(&pair.src_ip) {
            pair.src_ip.clone()
        } else {
            String::new()
        };
        events.extend(build_threat_intel_traffic_event(
            &pair,
            flow_window,
            &known_address,
        ));
    }
    if !omitted_addresses.is_empty() || omitted_rows > 0 {
        *omitted = (omitted_addresses.len() as u64).max(omitted_rows);
        events.extend(build_threat_intel_overflow_event(
            flow_window,
            &omitted_addresses,
            omitted_rows,
        ));
    }
    Ok(())
}

/// Who reads security events, and who reads each kind of record the audit log names
/// (`AuditRecordNameReaders.ts`): an event names a record only when everyone who reads the event
/// may read the record.
static NAME_READERS: LazyLock<AuditRecordNameReaders> = LazyLock::new(|| {
    let owned = |permissions: &[&str]| permissions.iter().map(|p| (*p).to_string()).collect();
    let record_readers = AUDIT_SECURITY_RESOURCE_TYPES
        .iter()
        .map(|resource_type| {
            // The models of that kind of record: a reader reads every one of them.
            let mut readers: Option<Vec<String>> = None;
            for table in ou_schema_ir::pg_tables().iter().filter(|table| {
                table.singular_name == *resource_type
                    || table.former_singular_name == Some(*resource_type)
            }) {
                let of_table = table.read_permissions();
                readers = Some(match readers {
                    None => owned(of_table),
                    Some(readers) => readers
                        .into_iter()
                        .filter(|reader| of_table.contains(&reader.as_str()))
                        .collect(),
                });
            }
            ((*resource_type).to_string(), readers.unwrap_or_default())
        })
        .collect();
    AuditRecordNameReaders {
        event_readers: ou_schema_ir::find_ch_table("SecurityEventItemV1")
            .map(|table| owned(table.read_permissions()))
            .unwrap_or_default(),
        record_readers,
    }
});

/// One page of a window's audit records (`AuditLogSecurityScan.readWindow`), and with the first
/// the actors who deleted a lot in it.
async fn read_audit_log(
    clickhouse: &ClickHouseClient,
    window: &TelemetryScanWindow,
    page: &Page<'_>,
) -> Result<WindowRead, String> {
    let failed = |e| format!("The project's audit log could not be read: {e}");
    let found = clickhouse
        .query_statement_json_values(
            &statements::audit_records(clickhouse.database(), window, page),
            &statements::settings(),
        )
        .await
        .map_err(failed)?;
    let mut events: Vec<NormalizedEvent> = found
        .iter()
        .filter_map(|row| {
            let text = |key: &str| rows::text(row, key);
            build_audit_record_event(
                &AuditScanRecord {
                    id: text("_id"),
                    created_at: rows::date(row, "createdAt").unwrap_or_default(),
                    resource_type: text("resourceType"),
                    resource_id: text("resourceId"),
                    resource_name: text("resourceName"),
                    action: text("action"),
                    actor: AuditActor {
                        user_id: text("userId"),
                        user_name: text("userName"),
                        user_email: text("userEmail"),
                        user_type: text("userType"),
                        api_key_id: text("apiKeyId"),
                        api_key_name: text("apiKeyName"),
                        mcp_client_name: text("mcpClientName"),
                        workflow_id: text("workflowId"),
                        workflow_name: text("workflowName"),
                        workflow_run_as: text("workflowRunAs"),
                        workflow_run_as_custom_role_name: text("workflowRunAsCustomRoleName"),
                        workflow_run_as_giver_name: text("workflowRunAsGiverName"),
                        workflow_run_as_giver_api_key_id: text("workflowRunAsGiverApiKeyId"),
                    },
                },
                &NAME_READERS,
            )
        })
        .collect();
    let mut records_read = found.len() as u64;
    if page.after.is_none() && page.offset == 0 {
        let deletes = clickhouse
            .query_statement_json_values(
                &statements::mass_deletes(
                    clickhouse.database(),
                    window,
                    MASS_DELETE_MIN_DELETES,
                    MAX_MASS_DELETE_ACTORS,
                ),
                &statements::settings(),
            )
            .await
            .map_err(failed)?;
        records_read += deletes.len() as u64;
        events.extend(deletes.iter().filter_map(|row| {
            let text = |key: &str| rows::text(row, key);
            build_mass_delete_event(
                &MassDeleteRow {
                    actor: AuditActor {
                        user_id: text("actorUserId"),
                        user_name: text("actorUserName"),
                        user_email: text("actorUserEmail"),
                        user_type: text("actorUserType"),
                        api_key_id: text("actorApiKeyId"),
                        api_key_name: text("actorApiKeyName"),
                        mcp_client_name: String::new(),
                        workflow_id: text("actorWorkflowId"),
                        workflow_name: text("actorWorkflowName"),
                        workflow_run_as: text("actorWorkflowRunAs"),
                        workflow_run_as_custom_role_name: text("actorWorkflowRunAsRole"),
                        workflow_run_as_giver_name: text("actorWorkflowRunAsGivenBy"),
                        workflow_run_as_giver_api_key_id: text("actorWorkflowRunAsGiverApiKeyId"),
                    },
                    deletes: rows::whole(row, "deletes"),
                    sample_resource_types: rows::texts(row, "sampleResourceTypes"),
                    first_at: rows::date(row, "firstAt").unwrap_or_default(),
                    last_at: rows::date(row, "lastAt").unwrap_or_default(),
                },
                window.arrived_after,
            )
        }));
    }
    let has_more = found.len() >= page.limit;
    Ok(WindowRead {
        events,
        records_read,
        page_rows: found.len() as u64,
        has_more,
        last: if has_more {
            read_page_end(&found, &AUDIT_SCAN_ORDER_COLUMNS, "audit record")?
        } else {
            None
        },
        ..WindowRead::default()
    })
}

fn rum_session_of(value: &Value) -> Option<RumScanSession> {
    let fields: Vec<&str> = value
        .as_array()?
        .iter()
        .map(|field| field.as_str().unwrap_or(""))
        .collect();
    let [session_id, application_id, country, start, browser, os] = fields.as_slice() else {
        return None;
    };
    Some(RumScanSession {
        session_id: (*session_id).to_string(),
        rum_application_id: (*application_id).to_string(),
        country_code: (*country).to_string(),
        start_time: ou_db_ch::parse_datetime_str(start).ok()?,
        browser_name: (*browser).to_string(),
        os_name: (*os).to_string(),
    })
}

/// A whole window of a project's session replay (`RumSecurityScan.readWindow`).
async fn read_rum_sessions(
    clickhouse: &ClickHouseClient,
    window: &TelemetryScanWindow,
) -> Result<WindowRead, String> {
    let found = clickhouse
        .query_statement_json_values(
            &statements::rum_user_countries(
                clickhouse.database(),
                window,
                window.arrived_until - Duration::minutes(RUM_COUNTRY_WINDOW_IN_MINUTES * 2),
                MAX_RUM_SESSIONS_PER_USER,
                MAX_RUM_USERS_PER_WINDOW,
            ),
            &statements::settings(),
        )
        .await
        .map_err(|e| format!("The project's session replay could not be read: {e}"))?;
    Ok(WindowRead {
        events: found
            .iter()
            .filter_map(|row| {
                build_user_in_two_countries_event(&RumUserCountriesRow {
                    user_key: rows::text(row, "userKey"),
                    sessions: row
                        .get("sessions")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(rum_session_of)
                        .collect(),
                })
            })
            .collect(),
        records_read: found.len() as u64,
        ..WindowRead::default()
    })
}

/// Where a copy of an event read before can be stored, beside its own time
/// (`getTelemetryStoredTimeRange`): an event a window counted is stamped with the window's first
/// record, which another read of the window may order otherwise; one a day's id is for, any time
/// of that day.
fn also_stored_between(
    kind: SecurityTelemetrySourceKind,
    event: &NormalizedEvent,
    window: &TelemetryScanWindow,
    now: DateTime<Utc>,
) -> Option<TimeRange> {
    match kind {
        SecurityTelemetrySourceKind::NetworkFlows | SecurityTelemetrySourceKind::AuditLog => {
            Some(TimeRange {
                start: window.happened_after,
                end: window.arrived_until,
            })
        }
        SecurityTelemetrySourceKind::RumSessions => {
            let start = event.time.date_naive().and_time(NaiveTime::MIN).and_utc();
            let end = start + Duration::days(1) - Duration::milliseconds(1);
            Some(TimeRange {
                start,
                end: end.min(now).max(event.time),
            })
        }
        _ => None,
    }
}

/// What a scan stores its events with.
struct Store<'a> {
    deps: &'a ExecutorDeps,
    clickhouse: &'a ClickHouseClient,
    project_id: Uuid,
    kind: SecurityTelemetrySourceKind,
    cluster: String,
    service: Option<TelemetryServiceMetadata>,
    sites: SensitiveFileSites,
    /// What time it is for the scan: behind the real time while the storing of records is.
    clock: DateTime<Utc>,
}

impl Store<'_> {
    /// Stores the events of a page that are not stored yet (`storeEvents`), and answers them.
    async fn store(
        &mut self,
        events: Vec<NormalizedEvent>,
        window: &TelemetryScanWindow,
    ) -> Result<Vec<NormalizedEvent>, String> {
        let mut events = if self.kind == SecurityTelemetrySourceKind::Traces {
            let (events, unread) = traces::prepare_events(
                self.deps,
                self.clickhouse,
                self.project_id,
                &mut self.sites,
                events,
            )
            .await;
            if let Some(error) = unread {
                if may_wait_for_details(window.arrived_after, self.clock) {
                    return Err(error);
                }
                tracing::warn!(project_id = %self.project_id, %error, "SecurityTelemetryScanner: events are stored without what could not be read about them for an hour");
            }
            events
        } else {
            events
        };
        let mut seen: HashSet<String> = HashSet::new();
        events.retain(|event| !event.event_uid.is_empty() && seen.insert(event.event_uid.clone()));
        if events.is_empty() {
            return Ok(events);
        }
        let now = Utc::now();
        let also = |event: &NormalizedEvent| also_stored_between(self.kind, event, window, now);
        let lookup = lookup_of(
            &events,
            &LookupOptions {
                also_stored_between: Some(&also),
                ..LookupOptions::at(now)
            },
        );
        let existing = find_existing_event_uids(
            self.clickhouse,
            &DedupeSource {
                project_id: self.project_id,
                vendor_name: SECURITY_TELEMETRY_VENDOR_NAME,
                product_name: self.kind.product_name(),
                cluster: &self.cluster,
            },
            &lookup,
            None,
            false,
        )
        .await
        .map_err(|e| e.to_string())?;
        events.retain(|event| !existing.ids.contains(&event.event_uid));
        if events.is_empty() {
            return Ok(events);
        }
        if self.service.is_none() {
            self.service = Some(
                telemetry_service_from_name(
                    &self.deps.pool,
                    self.project_id,
                    self.kind.product_name(),
                )
                .await?,
            );
        }
        let Some(service) = &self.service else {
            return Ok(Vec::new());
        };
        crate::threat_intel::enricher::enrich_normalized_events(
            self.clickhouse,
            self.project_id,
            &mut events,
        )
        .await;
        let arrived_at = Utc::now();
        let rows: Vec<Value> = events
            .iter()
            .map(|event| build_security_event_row(event, self.project_id, service, arrived_at))
            .collect();
        // The rules that run in real time judge them once they can be read.
        real_time::screen(&self.deps.pool, self.project_id, &rows).await?;
        insert_security_event_rows(self.clickhouse, &rows).await?;
        Ok(events)
    }
}

/// An enabled source, as a scan reads it.
#[derive(Debug, Clone)]
struct TelemetrySource {
    id: Uuid,
    project_id: Uuid,
    kind: SecurityTelemetrySourceKind,
    cursor: Option<String>,
    last_scan_result: Map<String, Value>,
}

/// What one source's scan read and found.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct SourceScan {
    records_read: u64,
    events_found: u64,
    /// Whether it stopped part way since its time was over.
    is_out_of_time: bool,
}

/// One source's scan (`scanSource`): the windows since its cursor read, what they hold stored,
/// its cursor and result written.
async fn scan_source(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    source: &TelemetrySource,
    deadline: Instant,
    now: DateTime<Utc>,
) -> Result<SourceScan, String> {
    let kind = source.kind;
    let plan = plan_of(kind);
    let storing = read_storing(&deps.pool).await?;
    let clock = storing.clock(now, plan.settle);
    let until = clock - plan.settle;
    let mut cursor = source
        .cursor
        .as_deref()
        .and_then(|cursor| DateTime::parse_from_rfc3339(cursor).ok())
        .map_or(until, |cursor| cursor.with_timezone(&Utc));
    let previous = &source.last_scan_result;
    let reads_since = ReadsSince::read(previous, cursor);
    let order_columns = match kind {
        SecurityTelemetrySourceKind::Traces => statements::TRACE_SCAN_ORDER_COLUMNS.len(),
        _ => AUDIT_SCAN_ORDER_COLUMNS.len(),
    };
    let mut resume = PartialWindow::read(previous, cursor, order_columns);
    let skipped = Skipped::at(cursor, clock);
    if let Some(Skipped { from, to }) = skipped {
        cursor = to;
        resume = PartialWindow::default();
        tracing::warn!(project_id = %source.project_id, kind = kind.as_str(), "SecurityTelemetryScanner: the project fell more than {} hours behind; what arrived between {} and {} was not read", MAX_SCAN_BACKLOG.num_hours(), iso(from), iso(to));
    }
    let scanned_from = cursor;
    let mut scan = SourceScan::default();
    let mut by_signal: BTreeMap<String, u64> = BTreeMap::new();
    let mut set_aside_by_signal: BTreeMap<String, u64> = BTreeMap::new();
    let mut omitted_by_signal: BTreeMap<String, u64> = BTreeMap::new();
    let mut windows = 0u64;
    let mut partial = PartialWindow::default();
    let proxies = if kind == SecurityTelemetrySourceKind::Traces {
        let (proxies, are_all_read) = read_trusted_proxies(deps, source.project_id).await;
        if !are_all_read && may_wait_for_details(cursor, clock) {
            return Err(PROXIES_NOT_READ.to_string());
        }
        proxies
    } else {
        TrustedProxies::default()
    };
    let mut store = Store {
        deps,
        clickhouse,
        project_id: source.project_id,
        kind,
        cluster: deps
            .env
            .get_non_empty("CLICKHOUSE_CLUSTER_NAME")
            .unwrap_or_else(|| DEFAULT_CLICKHOUSE_CLUSTER_NAME.to_string()),
        service: None,
        sites: SensitiveFileSites::for_scan(
            deps.cache.clone(),
            source.project_id,
            SensitiveFileScan::Traces,
            now.timestamp_millis(),
        ),
        clock,
    };
    'windows: while if plan.whole_windows_only {
        cursor + plan.window <= until
    } else {
        cursor < until
    } {
        let window_end = (cursor + plan.window).min(until);
        let window = TelemetryScanWindow {
            project_id: source.project_id,
            arrived_after: cursor,
            arrived_until: window_end,
            happened_after: cursor - plan.late,
        };
        let resumed = std::mem::take(&mut resume);
        let mut processed = resumed.processed;
        let mut offset = if resumed.after.is_some() {
            0
        } else {
            processed
        };
        let mut after = resumed.after;
        loop {
            scan.is_out_of_time = Instant::now() >= deadline;
            if scan.records_read >= TELEMETRY_SCAN_MAX_RECORDS_PER_RUN || scan.is_out_of_time {
                partial = PartialWindow {
                    start: Some(cursor),
                    processed,
                    after,
                };
                break 'windows;
            }
            let page = Page {
                limit: TELEMETRY_SCAN_PAGE_SIZE,
                after: after.as_ref(),
                offset,
            };
            let read = match kind {
                SecurityTelemetrySourceKind::Traces => {
                    traces::read_window(clickhouse, &proxies, &window, &page).await?
                }
                SecurityTelemetrySourceKind::NetworkFlows => {
                    read_flows(deps, clickhouse, &window).await?
                }
                SecurityTelemetrySourceKind::RumSessions => {
                    read_rum_sessions(clickhouse, &window).await?
                }
                SecurityTelemetrySourceKind::AuditLog | SecurityTelemetrySourceKind::CloudAudit => {
                    read_audit_log(clickhouse, &window, &page).await?
                }
            };
            scan.records_read += read.records_read;
            for (signal, count) in read.omitted_by_signal {
                *omitted_by_signal.entry(signal).or_insert(0) += count;
            }
            for event in store.store(read.events, &window).await? {
                let signal = signal_of(&event).to_string();
                if is_set_aside_signal(&signal) {
                    *set_aside_by_signal.entry(signal).or_insert(0) += 1;
                } else {
                    *by_signal.entry(signal).or_insert(0) += 1;
                    scan.events_found += 1;
                }
            }
            processed += read.page_rows;
            offset = 0;
            if !read.has_more {
                break;
            }
            after = read.last;
        }
        cursor = window_end;
        windows += 1;
    }
    store.sites.save().await;

    let mut result = Map::new();
    for (key, value) in [
        ("recordsRead", json!(scan.records_read)),
        ("eventsFound", json!(scan.events_found)),
        ("bySignal", json!(by_signal)),
        ("setAsideBySignal", json!(set_aside_by_signal)),
        ("windows", json!(windows)),
        ("scannedFrom", json!(iso(scanned_from))),
        ("scannedTo", json!(iso(cursor))),
    ] {
        result.insert(key.to_string(), value);
    }
    if !omitted_by_signal.is_empty() {
        result.insert("omittedBySignal".to_string(), json!(omitted_by_signal));
    }
    let skipped = Skipped::and(skipped, reads_since.of(storing.passed(cursor)));
    Skipped::write(skipped, previous, now, &mut result);
    reads_since.write(cursor, &mut result);
    partial.write(&mut result);
    if kind == SecurityTelemetrySourceKind::Traces {
        let refused = observe_refused_telemetry(
            &deps.pool,
            deps.cache.as_ref(),
            source.project_id,
            "Traces",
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
    }
    sqlx::query(
        r#"UPDATE "SecurityTelemetrySource"
           SET "cursor" = $2, "lastScannedAt" = $3, "lastError" = NULL, "lastScanResult" = $4,
               "lastEventFoundAt" = CASE WHEN $5 THEN $3 ELSE "lastEventFoundAt" END,
               "updatedAt" = $3
           WHERE "_id" = $1"#,
    )
    .bind(source.id)
    .bind(iso(cursor))
    .bind(now)
    .bind(Value::Object(result))
    .bind(scan.events_found > 0)
    .execute(&deps.pool)
    .await
    .map_err(|e| format!("Where the scan got to could not be written: {e}"))?;
    Ok(scan)
}

/// What one sweep did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TelemetryScanSummary {
    /// Sources scanned.
    pub sources_scanned: u64,
    /// Sources whose scan failed, recorded on the source.
    pub sources_failed: u64,
    /// Records read.
    pub records_read: u64,
    /// Security events stored.
    pub events_found: u64,
}

/// Records a scan that failed on its source: its cursor stays, so the next reads the same again.
async fn record_failure(deps: &ExecutorDeps, source: &TelemetrySource, error: &str) {
    tracing::error!(project_id = %source.project_id, kind = source.kind.as_str(), error = %error, "SecurityTelemetryScanner: a scan failed");
    let message: String = error.chars().take(1000).collect();
    let written = sqlx::query(
        r#"UPDATE "SecurityTelemetrySource" SET "lastScannedAt" = $2, "lastError" = $3, "updatedAt" = $2
           WHERE "_id" = $1"#,
    )
    .bind(source.id)
    .bind(Utc::now())
    .bind(message)
    .execute(&deps.pool)
    .await;
    if let Err(error) = written {
        tracing::error!(source_id = %source.id, error = %error, "SecurityTelemetryScanner: the scan's failure could not be recorded");
    }
}

/// The projects that turned a kind of telemetry on.
const PIPELINE: Pipeline = Pipeline {
    name: "SecurityTelemetryScanner",
    turned_on: r#"SELECT "projectId", COALESCE("kind", ''), "cursor", "lastScannedAt"
        FROM "SecurityTelemetrySource"
        WHERE "isEnabled" = true AND "deletedAt" IS NULL
        ORDER BY "lastScannedAt" ASC NULLS FIRST, "_id" ASC"#,
    table_of: |kind| match SecurityTelemetrySourceKind::parse_scanned(kind)? {
        SecurityTelemetrySourceKind::Traces => Some(SPANS),
        SecurityTelemetrySourceKind::NetworkFlows => Some(NETWORK_FLOWS),
        SecurityTelemetrySourceKind::AuditLog => Some(AUDIT_LOG),
        SecurityTelemetrySourceKind::RumSessions => Some(RUM_SESSIONS),
        SecurityTelemetrySourceKind::CloudAudit => None,
    },
};

/// Scans the telemetry of every project that turned a kind of it on and got any since its last
/// scan, until the budget runs out (`enqueueProjectsWithEnabledSources`, `scanProject`).
///
/// # Errors
///
/// When the projects cannot be read, or ClickHouse is not reachable.
pub async fn scan_telemetry_for_security_events(
    deps: &ExecutorDeps,
    budget: std::time::Duration,
) -> Result<TelemetryScanSummary, String> {
    let clickhouse = deps
        .clickhouse
        .as_ref()
        .ok_or("ClickHouse is not reachable; the telemetry cannot be scanned.")?;
    let given =
        missing_audit_log::give_source_once(&deps.pool, deps.is_enterprise_edition, Utc::now());
    if let Err(error) = given.await {
        tracing::error!(error = %error, "SecurityTelemetryScanner: the projects made without the audit log among their sources could not be given it; the next scan tries again");
    }
    let turns = PIPELINE
        .run_round(deps, budget, |project_id, until| {
            scan_project(deps, clickhouse, project_id, until)
        })
        .await?;
    let mut all = TelemetryScanSummary::default();
    for one in turns {
        all.sources_scanned += one.sources_scanned;
        all.sources_failed += one.sources_failed;
        all.records_read += one.records_read;
        all.events_found += one.events_found;
    }
    Ok(all)
}

/// One project's turn, until `until`: a scan of each of its enabled sources, one after another.
async fn scan_project(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    until: Instant,
) -> Turn<TelemetryScanSummary> {
    let mut turn = Turn::<TelemetryScanSummary>::default();
    let done = &mut turn.done;
    let sources = match sources_of(deps, project_id).await {
        Ok(sources) => sources,
        Err(error) => {
            done.sources_failed += 1;
            tracing::error!(%project_id, %error, "SecurityTelemetryScanner: the project's sources could not be read");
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
        match scan_source(deps, clickhouse, source, until, Utc::now()).await {
            Ok(scan) => {
                done.records_read += scan.records_read;
                done.events_found += scan.events_found;
                turn.has_more |= scan.is_out_of_time;
            }
            Err(error) => {
                done.sources_failed += 1;
                record_failure(deps, source, &error).await;
            }
        }
    }
    turn
}

/// A project's enabled sources this scan reads, the longest unscanned first.
async fn sources_of(
    deps: &ExecutorDeps,
    project_id: Uuid,
) -> Result<Vec<TelemetrySource>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "kind", "cursor", "lastScanResult"
           FROM "SecurityTelemetrySource"
           WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL
           ORDER BY "lastScannedAt" ASC NULLS FIRST, "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(&deps.pool)
    .await?;
    rows.iter()
        .filter_map(|row| {
            let kind: Option<String> = row.try_get("kind").ok().flatten();
            let kind = SecurityTelemetrySourceKind::parse_scanned(&kind?)?;
            Some(row.try_get("_id").map(|id| {
                TelemetrySource {
                    id,
                    project_id,
                    kind,
                    cursor: row.try_get("cursor").ok().flatten(),
                    last_scan_result: row
                        .try_get::<Option<Value>, _>("lastScanResult")
                        .ok()
                        .flatten()
                        .and_then(|result| result.as_object().cloned())
                        .unwrap_or_default(),
                }
            }))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_audit_record_is_named_only_where_every_reader_of_events_may_read_it() {
        // Read Project API Key is no permission of the Security tiers, who read security events.
        assert!(!NAME_READERS.event_readers.is_empty());
        assert!(!NAME_READERS.may_name("API Key"));
        // Every kind the scan reads is a record some model has.
        for (kind, readers) in &NAME_READERS.record_readers {
            assert!(!readers.is_empty(), "{kind}");
        }
    }

    #[test]
    fn a_copy_of_a_counted_event_is_looked_for_in_its_window_and_a_days_in_its_day() {
        let at = |hours: i64| DateTime::<Utc>::UNIX_EPOCH + Duration::hours(hours);
        let window = TelemetryScanWindow {
            project_id: Uuid::nil(),
            arrived_after: at(10),
            arrived_until: at(11),
            happened_after: at(9),
        };
        let event = NormalizedEvent {
            time: at(10),
            ..NormalizedEvent::default()
        };
        let between =
            |kind| also_stored_between(kind, &event, &window, at(12)).map(|r| (r.start, r.end));
        assert_eq!(
            between(SecurityTelemetrySourceKind::NetworkFlows),
            Some((at(9), at(11)))
        );
        assert_eq!(
            between(SecurityTelemetrySourceKind::RumSessions),
            Some((at(0), at(12)))
        );
        assert_eq!(between(SecurityTelemetrySourceKind::Traces), None);
    }
}
