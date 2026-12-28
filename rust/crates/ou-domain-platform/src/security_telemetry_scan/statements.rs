//! The reads of the telemetry scan (`TelemetryScanStatements.ts`): what arrived in a window of
//! each kind of telemetry, and of it only what can be an attack. Every value a person or a
//! machine wrote is bound, and what the scan looks for is kept out of the query's plan and text,
//! so a scan never finds its own searches in the database's logs.

use crate::security_arrivals::{push_after_arrival_place, push_arrival_order, ArrivalPlace};
use chrono::{DateTime, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, ChParamType, ParamOptions,
    QuerySettings, Statement, TimeoutOverflowMode,
};
use ou_security::telemetry_signals::audit::AUDIT_SECURITY_RESOURCE_TYPES;
use ou_security::telemetry_signals::flow::{
    NetworkSweepRow, PortScanRow, EPHEMERAL_PORT_START, SWEEP_IGNORED_PORTS,
};
use ou_security::telemetry_signals::trace::{
    trace_scan_attributes_read, trace_scan_secret_file_words, trace_scan_sensitive_file_words,
    trace_scan_url_markers, PROMPT_INJECTION_PHRASES, STATUS_CODE_KEYS, TRACE_SCAN_URL_ATTRIBUTES,
};
use uuid::Uuid;

const SPANS: &str = ".SpanItemV3";
const FLOWS: &str = ".NetworkFlowV1";
const AUDIT_LOG: &str = ".AuditLogV2";
const RUM_SESSIONS: &str = ".RumSessionV1";

/// How long one read may take.
pub const TELEMETRY_SCAN_QUERY_TIME_LIMIT_IN_SECONDS: u32 = 60;

/// The columns a page of spans is ordered by after its arrival.
pub const TRACE_SCAN_ORDER_COLUMNS: [&str; 2] = ["traceId", "spanId"];
/// Those of a page of audit records.
pub const AUDIT_SCAN_ORDER_COLUMNS: [&str; 1] = ["_id"];

/// A window of what arrived in a project (`TelemetryScanWindow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TelemetryScanWindow {
    /// The project.
    pub project_id: Uuid,
    /// After this.
    pub arrived_after: DateTime<Utc>,
    /// Until this, included.
    pub arrived_until: DateTime<Utc>,
    /// What happened longer before it arrived than this is not read.
    pub happened_after: DateTime<Utc>,
}

/// A page of a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page<'a> {
    /// Its size.
    pub limit: usize,
    /// The row it goes on from.
    pub after: Option<&'a ArrivalPlace>,
    /// How many rows to skip, when no place is known.
    pub offset: u64,
}

/// The settings of every read of the scan: a minute, then it fails rather than answer in part.
pub fn settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(TELEMETRY_SCAN_QUERY_TIME_LIMIT_IN_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    }
}

fn push_text(stmt: &mut Statement, value: &str) {
    stmt.push_param(ChParamType::String, value);
}

fn push_number(stmt: &mut Statement, value: i64) {
    stmt.push_param(ChParamType::Int64, value.to_string());
}

fn push_limit(stmt: &mut Statement, limit: usize) {
    push_number(stmt, i64::try_from(limit.max(1)).unwrap_or(i64::MAX));
}

fn push_hidden_words(stmt: &mut Statement, words: &[String]) {
    stmt.push_text_array_param(words, ParamOptions::keep_out_of_plan());
}

fn push_table(stmt: &mut Statement, database: &str, table: &str) {
    stmt.push_identifier(database);
    stmt.push_sql(table);
}

fn push_project(stmt: &mut Statement, window: &TelemetryScanWindow) {
    stmt.push_sql(" WHERE projectId = ");
    push_text(stmt, &window.project_id.to_string());
}

fn push_created_in(stmt: &mut Statement, window: &TelemetryScanWindow) {
    stmt.push_sql(" AND createdAt > ");
    stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(window.arrived_after),
    );
    stmt.push_sql(" AND createdAt <= ");
    stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(window.arrived_until),
    );
}

fn push_page_end(stmt: &mut Statement, columns: &[&str], page: &Page<'_>) {
    push_arrival_order(stmt, columns);
    stmt.push_sql(" LIMIT ");
    push_limit(stmt, page.limit);
    if page.offset > 0 {
        stmt.push_sql(" OFFSET ");
        stmt.push_param(ChParamType::Int64, page.offset.to_string());
    }
}

fn push_span_url_text(stmt: &mut Statement) {
    stmt.push_sql("concat(");
    for (index, key) in TRACE_SCAN_URL_ATTRIBUTES.iter().enumerate() {
        if index > 0 {
            stmt.push_sql(", ' ', ");
        }
        stmt.push_sql("attributes[");
        push_text(stmt, key);
        stmt.push_sql("]");
    }
    stmt.push_sql(")");
}

fn push_span_status_starts_with(stmt: &mut Statement, digit: char) {
    stmt.push_sql("(");
    for (index, key) in STATUS_CODE_KEYS.iter().enumerate() {
        if index > 0 {
            stmt.push_sql(" OR ");
        }
        stmt.push_sql("startsWith(attributes[");
        push_text(stmt, key);
        stmt.push_sql(&format!("], '{digit}')"));
    }
    stmt.push_sql(")");
}

/// A span that can hold an attack (`appendTraceScanCandidateCondition`): a request whose URL has
/// an attack string or a metadata address, one for a sensitive path the app refused, one for a
/// file that holds secrets it answered, or a prompt with an injection's phrase.
pub fn push_trace_candidate_condition(stmt: &mut Statement) {
    let asks_for = |stmt: &mut Statement, words: &[String]| {
        stmt.push_sql("(kind = 'SPAN_KIND_SERVER' AND multiSearchAnyCaseInsensitive(");
        push_span_url_text(stmt);
        stmt.push_sql(", ");
        push_hidden_words(stmt, words);
        stmt.push_sql(")");
    };
    stmt.push_sql("(");
    asks_for(stmt, &trace_scan_url_markers());
    stmt.push_sql(") OR ");
    asks_for(stmt, &trace_scan_sensitive_file_words());
    stmt.push_sql(" AND ");
    push_span_status_starts_with(stmt, '4');
    stmt.push_sql(") OR ");
    asks_for(stmt, &trace_scan_secret_file_words());
    stmt.push_sql(" AND ");
    push_span_status_starts_with(stmt, '2');
    stmt.push_sql(") OR (isLlmSpan = 1 AND multiSearchAnyCaseInsensitive(llmUserMessagePreview, ");
    push_hidden_words(stmt, &PROMPT_INJECTION_PHRASES.map(str::to_string));
    stmt.push_sql(")))");
}

fn push_read_attributes(stmt: &mut Statement) {
    stmt.push_sql("mapFilter((key, value) -> has(");
    stmt.push_text_array_param(&trace_scan_attributes_read(), ParamOptions::plain());
    stmt.push_sql(", key), attributes) AS attributes");
}

/// A page of the spans worth reading (`buildTraceCandidatesStatement`).
pub fn trace_candidates(
    database: &str,
    window: &TelemetryScanWindow,
    page: &Page<'_>,
) -> Statement {
    let mut stmt = Statement::from_sql(
        "SELECT traceId, spanId, parentSpanId, sessionId, name, kind, durationUnixNano, startTime, createdAt, primaryEntityId, primaryEntityType, isLlmSpan, llmUserMessagePreview, llmUserId, llmSystem, llmRequestModel, llmOperation, ",
    );
    push_read_attributes(&mut stmt);
    stmt.push_sql(" FROM ");
    push_table(&mut stmt, database, SPANS);
    push_project(&mut stmt, window);
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(window.happened_after),
    );
    push_created_in(&mut stmt, window);
    if let Some(after) = page.after {
        push_after_arrival_place(&mut stmt, &TRACE_SCAN_ORDER_COLUMNS, after);
    }
    stmt.push_sql(" AND retentionDate >= now() AND ");
    push_trace_candidate_condition(&mut stmt);
    push_page_end(&mut stmt, &TRACE_SCAN_ORDER_COLUMNS, page);
    stmt
}

/// The spans of some traces (`SpanService.findSpansOfTraces`), at most `per_trace` of each.
pub fn spans_of_traces(
    database: &str,
    project_id: Uuid,
    trace_ids: &[String],
    started: (DateTime<Utc>, DateTime<Utc>),
    per_trace: usize,
) -> Statement {
    let mut stmt = Statement::from_sql("SELECT traceId, spanId, name, kind, ");
    push_read_attributes(&mut stmt);
    stmt.push_sql(" FROM ");
    push_table(&mut stmt, database, SPANS);
    stmt.push_sql(" WHERE projectId = ");
    push_text(&mut stmt, &project_id.to_string());
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(started.0),
    );
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(started.1),
    );
    stmt.push_sql(" AND traceId IN ");
    stmt.push_text_array_param(trace_ids, ParamOptions::plain());
    stmt.push_sql(" AND retentionDate >= now() ORDER BY traceId ASC, startTime ASC LIMIT ");
    push_limit(&mut stmt, per_trace);
    stmt.push_sql(" BY traceId LIMIT ");
    push_limit(&mut stmt, per_trace.saturating_mul(trace_ids.len()));
    stmt
}

/// The requests other products' security events already say, of some traces: what the logs said
/// of them is not said again from their spans.
pub fn events_of_traces(
    database: &str,
    project_id: Uuid,
    trace_ids: &[String],
    happened: (DateTime<Utc>, DateTime<Utc>),
    but_for_product: &str,
    limit: usize,
) -> Statement {
    let mut stmt = Statement::from_sql("SELECT DISTINCT traceId FROM ");
    push_table(&mut stmt, database, ".SecurityEventItemV1");
    stmt.push_sql(" WHERE projectId = ");
    push_text(&mut stmt, &project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(happened.0),
    );
    stmt.push_sql(" AND time <= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(happened.1),
    );
    stmt.push_sql(" AND traceId IN ");
    stmt.push_text_array_param(trace_ids, ParamOptions::plain());
    stmt.push_sql(" AND className = 'HTTP Activity' AND productName != ");
    push_text(&mut stmt, but_for_product);
    stmt.push_sql(" LIMIT ");
    push_limit(&mut stmt, limit);
    stmt
}

fn push_flow_where(stmt: &mut Statement, window: &TelemetryScanWindow) {
    push_project(stmt, window);
    for (condition, at) in [
        (" AND flowStartAt >= ", window.happened_after),
        (" AND ingestedAt > ", window.arrived_after),
        (" AND ingestedAt <= ", window.arrived_until),
    ] {
        stmt.push_sql(condition);
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(at));
    }
}

fn service_port_condition() -> String {
    format!("dstPort > 0 AND dstPort < {EPHEMERAL_PORT_START}")
}

/// ClickHouse predicate matching private, loopback, link-local, or ULA addresses: internal hosts
/// initiating outbound traffic or scans.
fn private_ip_condition(column: &str) -> String {
    format!(
        "((isIPv4String({column}) AND (\
           isIPAddressInRange({column}, '10.0.0.0/8') \
           OR isIPAddressInRange({column}, '172.16.0.0/12') \
           OR isIPAddressInRange({column}, '192.168.0.0/16') \
           OR isIPAddressInRange({column}, '100.64.0.0/10') \
           OR isIPAddressInRange({column}, '169.254.0.0/16') \
           OR isIPAddressInRange({column}, '127.0.0.0/8')\
         )) OR (isIPv6String({column}) AND (\
           isIPAddressInRange({column}, 'fc00::/7') \
           OR isIPAddressInRange({column}, 'fe80::/10') \
           OR isIPAddressInRange({column}, '::1/128')\
         )))"
    )
}

fn push_is_probe_source(stmt: &mut Statement, probe_addresses: &[String]) {
    if probe_addresses.is_empty() {
        stmt.push_sql("0");
        return;
    }
    stmt.push_sql("srcIp IN ");
    stmt.push_text_array_param(probe_addresses, ParamOptions::plain());
}

/// The signal a pair of addresses is read for: a port scan.
pub const PAIR_PORT_SCAN: &str = "portScan";
/// One from a OneUptime probe's address.
pub const PAIR_PROBE_PORT_SCAN: &str = "probePortScan";
/// A large transfer.
pub const PAIR_LARGE_TRANSFER: &str = "largeTransfer";

/// The pairs of addresses of a window that are a port scan or a large transfer
/// (`buildFlowPairsStatement`), at most `limit` of each signal, plus `totalRows` before the limit
/// so omitted signals are counted. What comes from a probe's address is its own signal, so a
/// probe's scans never push anyone's out of the limit. Internal sources scanning ports are
/// prioritized ahead of external scanner noise.
pub fn flow_pairs(
    database: &str,
    window: &TelemetryScanWindow,
    min_ports: i64,
    min_bytes: f64,
    limit: usize,
    probe_addresses: &[String],
) -> Statement {
    let ports = service_port_condition();
    let is_internal_src = private_ip_condition("srcIp");
    let mut stmt = Statement::from_sql(
        "SELECT srcIp, dstIp, signal, ports, samplePorts, flows, bytes, packets, topPort, topProtocol, firstSeen, lastSeen, deviceId, count() OVER (PARTITION BY signal) AS totalRows FROM (SELECT srcIp, dstIp, ",
    );
    push_is_probe_source(&mut stmt, probe_addresses);
    stmt.push_sql(&format!(
        " AS isProbe, uniqExactIf(dstPort, {ports}) AS ports, groupUniqArrayIf(10)(dstPort, {ports}) AS samplePorts, count() AS flows, sum(octets) AS bytes, sum(packets) AS packets, argMax(dstPort, octets) AS topPort, argMax(protocol, octets) AS topProtocol, min(flowStartAt) AS firstSeen, max(flowEndAt) AS lastSeen, any(toString(networkDeviceId)) AS deviceId, ports >= "
    ));
    push_number(&mut stmt, min_ports);
    stmt.push_sql(" AS isPortScan, bytes >= ");
    push_number(&mut stmt, min_bytes as i64);
    stmt.push_sql(" AS isLargeTransfer FROM ");
    push_table(&mut stmt, database, FLOWS);
    push_flow_where(&mut stmt, window);
    stmt.push_sql(&format!(
        " GROUP BY srcIp, dstIp HAVING isPortScan OR isLargeTransfer) ARRAY JOIN arrayConcat(if(isPortScan, [if(isProbe, '{PAIR_PROBE_PORT_SCAN}', '{PAIR_PORT_SCAN}')], []), if(isLargeTransfer, ['{PAIR_LARGE_TRANSFER}'], [])) AS signal ORDER BY signal ASC, if(signal = '{PAIR_PORT_SCAN}', toUInt8({is_internal_src}), toUInt8(0)) DESC, if(signal = '{PAIR_LARGE_TRANSFER}', bytes, ports) DESC, srcIp ASC, dstIp ASC LIMIT "
    ));
    push_limit(&mut stmt, limit);
    stmt.push_sql(" BY signal");
    stmt
}

/// The addresses of a window that threat intel is asked about (`buildFlowAddressesStatement`):
/// destinations contacted from an internal/private address come first (so low-volume outbound
/// beacons are never displaced by noisy inbound scanners), followed by the busiest addresses.
pub fn flow_addresses(database: &str, window: &TelemetryScanWindow, limit: usize) -> Statement {
    let is_internal_src = private_ip_condition("srcIp");
    let mut stmt = Statement::from_sql(format!(
        "SELECT address, max(isOutbound) AS isOutbound, count() AS flows FROM (SELECT pair.1 AS address, pair.2 AS isOutbound FROM (SELECT arrayJoin([(dstIp, toUInt8({is_internal_src})), (srcIp, toUInt8(0))]) AS pair FROM "
    ));
    push_table(&mut stmt, database, FLOWS);
    push_flow_where(&mut stmt, window);
    stmt.push_sql(")) GROUP BY address ORDER BY isOutbound DESC, flows DESC, address ASC LIMIT ");
    push_limit(&mut stmt, limit);
    stmt
}

/// The window's traffic with `addresses`, one row per pair and port
/// (`buildFlowsOfAddressesStatement`). Outbound traffic from an internal host to a known-bad
/// destination is ordered first regardless of byte count, followed by the largest transfers, plus
/// `totalRows` before `LIMIT` so omitted rows are counted.
pub fn flows_of_addresses(
    database: &str,
    window: &TelemetryScanWindow,
    addresses: &[String],
    limit: usize,
) -> Statement {
    let is_internal_src = private_ip_condition("srcIp");
    let mut stmt = Statement::from_sql(
        "SELECT srcIp, dstIp, topPort, topProtocol, bytes, packets, flows, firstSeen, lastSeen, deviceId, count() OVER () AS totalRows FROM (SELECT srcIp, dstIp, dstPort AS topPort, protocol AS topProtocol, sum(octets) AS bytes, sum(packets) AS packets, count() AS flows, min(flowStartAt) AS firstSeen, max(flowEndAt) AS lastSeen, any(toString(networkDeviceId)) AS deviceId, toUInt8(dstIp IN ",
    );
    stmt.push_text_in_list(addresses, true);
    stmt.push_sql(&format!(" AND {is_internal_src}) AS isOutbound FROM "));
    push_table(&mut stmt, database, FLOWS);
    push_flow_where(&mut stmt, window);
    stmt.push_sql(" AND (srcIp IN ");
    stmt.push_text_in_list(addresses, true);
    stmt.push_sql(" OR dstIp IN ");
    stmt.push_text_in_list(addresses, true);
    stmt.push_sql(
        ") GROUP BY srcIp, dstIp, dstPort, protocol) ORDER BY isOutbound DESC, bytes DESC, srcIp ASC, dstIp ASC LIMIT ",
    );
    push_limit(&mut stmt, limit);
    stmt
}

/// The addresses of a window that reached one service port on many hosts
/// (`buildNetworkSweepsStatement`), at most `limit` of the probes' and of everyone else's, plus
/// `totalRows` before `LIMIT BY` so omitted sweeps are counted.
pub fn network_sweeps(
    database: &str,
    window: &TelemetryScanWindow,
    min_hosts: i64,
    limit: usize,
    probe_addresses: &[String],
) -> Statement {
    let ignored = SWEEP_IGNORED_PORTS
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let mut stmt = Statement::from_sql(
        "SELECT srcIp, dstPort, isProbe, hosts, sampleHosts, flows, bytes, packets, firstSeen, lastSeen, deviceId, count() OVER (PARTITION BY isProbe) AS totalRows FROM (SELECT srcIp, dstPort, ",
    );
    push_is_probe_source(&mut stmt, probe_addresses);
    stmt.push_sql(" AS isProbe, uniqExact(dstIp) AS hosts, groupUniqArray(10)(dstIp) AS sampleHosts, count() AS flows, sum(octets) AS bytes, sum(packets) AS packets, min(flowStartAt) AS firstSeen, max(flowEndAt) AS lastSeen, any(toString(networkDeviceId)) AS deviceId FROM ");
    push_table(&mut stmt, database, FLOWS);
    push_flow_where(&mut stmt, window);
    stmt.push_sql(&format!(
        " AND {} AND dstPort NOT IN ({ignored}) GROUP BY srcIp, dstPort HAVING hosts >= ",
        service_port_condition()
    ));
    push_number(&mut stmt, min_hosts);
    stmt.push_sql(") ORDER BY isProbe ASC, hosts DESC, srcIp ASC, dstPort ASC LIMIT ");
    push_limit(&mut stmt, limit);
    stmt.push_sql(" BY isProbe");
    stmt
}

/// What names a sweep in [`probe_destinations`].
pub fn sweep_key(src_ip: &str, dst_port: i64) -> String {
    format!("{src_ip} {dst_port}")
}

/// What names a port scan in it.
pub fn scan_key(src_ip: &str, dst_ip: &str) -> String {
    format!("{src_ip} {dst_ip}")
}

fn each_once(values: impl Iterator<Item = String>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for value in values {
        if !kept.contains(&value) {
            kept.push(value);
        }
    }
    kept
}

/// What each sweep and port scan from a probe's address reached, flow by flow
/// (`buildProbeDestinationsStatement`); `None` when there is none.
pub fn probe_destinations(
    database: &str,
    window: &TelemetryScanWindow,
    sweeps: &[&NetworkSweepRow],
    scans: &[&PortScanRow],
    limit: usize,
) -> Option<Statement> {
    const COLUMNS: &str = " AS examined, srcIp, dstPort, dstIp, protocol, any(dstName) AS dstName, count() AS flows FROM ";
    let mut reads: Vec<Statement> = Vec::new();
    if !sweeps.is_empty() {
        let mut read = Statement::from_sql("(SELECT 'sweep'");
        read.push_sql(COLUMNS);
        push_table(&mut read, database, FLOWS);
        push_flow_where(&mut read, window);
        read.push_sql(" AND srcIp IN ");
        read.push_text_in_list(
            &each_once(sweeps.iter().map(|row| row.src_ip.clone())),
            true,
        );
        read.push_sql(" AND concat(srcIp, ' ', toString(dstPort)) IN ");
        read.push_text_in_list(
            &each_once(
                sweeps
                    .iter()
                    .map(|row| sweep_key(&row.src_ip, row.dst_port)),
            ),
            true,
        );
        read.push_sql(" GROUP BY srcIp, dstPort, dstIp, protocol ORDER BY srcIp ASC, dstPort ASC, dstIp ASC, protocol ASC LIMIT ");
        push_limit(&mut read, limit);
        read.push_sql(" BY srcIp, dstPort)");
        reads.push(read);
    }
    if !scans.is_empty() {
        let mut read = Statement::from_sql("(SELECT 'scan'");
        read.push_sql(COLUMNS);
        push_table(&mut read, database, FLOWS);
        push_flow_where(&mut read, window);
        read.push_sql(" AND srcIp IN ");
        read.push_text_in_list(&each_once(scans.iter().map(|row| row.src_ip.clone())), true);
        read.push_sql(" AND dstIp IN ");
        read.push_text_in_list(&each_once(scans.iter().map(|row| row.dst_ip.clone())), true);
        read.push_sql(" AND concat(srcIp, ' ', dstIp) IN ");
        read.push_text_in_list(
            &each_once(scans.iter().map(|row| scan_key(&row.src_ip, &row.dst_ip))),
            true,
        );
        read.push_sql(&format!(
            " AND {} GROUP BY srcIp, dstIp, dstPort, protocol ORDER BY srcIp ASC, dstIp ASC, dstPort ASC, protocol ASC LIMIT ",
            service_port_condition()
        ));
        push_limit(&mut read, limit);
        read.push_sql(" BY srcIp, dstIp)");
        reads.push(read);
    }
    if reads.is_empty() {
        return None;
    }
    let mut stmt = Statement::from_sql(
        "SELECT examined, srcIp, dstPort, dstIp, protocol, dstName, flows FROM (",
    );
    for (index, read) in reads.iter().enumerate() {
        if index > 0 {
            stmt.push_sql(" UNION ALL ");
        }
        stmt.append(read);
    }
    stmt.push_sql(") ORDER BY examined ASC, srcIp ASC, dstIp ASC, dstPort ASC, protocol ASC");
    Some(stmt)
}

/// A page of the audit records the scan reads (`buildAuditRecordsStatement`).
pub fn audit_records(database: &str, window: &TelemetryScanWindow, page: &Page<'_>) -> Statement {
    let mut stmt = Statement::from_sql("SELECT _id, createdAt, resourceType, resourceId, resourceName, action, userId, userName, userEmail, userType, apiKeyId, apiKeyName, mcpClientName, workflowId, workflowName, workflowRunAs, workflowRunAsCustomRoleName, workflowRunAsGiverApiKeyId, workflowRunAsGiverName FROM ");
    push_table(&mut stmt, database, AUDIT_LOG);
    push_project(&mut stmt, window);
    push_created_in(&mut stmt, window);
    if let Some(after) = page.after {
        push_after_arrival_place(&mut stmt, &AUDIT_SCAN_ORDER_COLUMNS, after);
    }
    stmt.push_sql(" AND resourceType IN ");
    stmt.push_text_array_param(
        &AUDIT_SECURITY_RESOURCE_TYPES.map(str::to_string),
        ParamOptions::plain(),
    );
    stmt.push_sql(" AND retentionDate >= now()");
    push_page_end(&mut stmt, &AUDIT_SCAN_ORDER_COLUMNS, page);
    stmt
}

/// The actors who deleted a lot in a window (`buildMassDeleteStatement`).
pub fn mass_deletes(
    database: &str,
    window: &TelemetryScanWindow,
    min_deletes: i64,
    limit: usize,
) -> Statement {
    let mut stmt = Statement::from_sql("SELECT ifNull(userType, '') AS actorUserType, toString(userId) AS actorUserId, any(userName) AS actorUserName, any(userEmail) AS actorUserEmail, toString(apiKeyId) AS actorApiKeyId, any(apiKeyName) AS actorApiKeyName, toString(workflowId) AS actorWorkflowId, argMax(ifNull(workflowName, ''), createdAt) AS actorWorkflowName, argMax(ifNull(workflowRunAs, ''), createdAt) AS actorWorkflowRunAs, argMax(ifNull(workflowRunAsCustomRoleName, ''), createdAt) AS actorWorkflowRunAsRole, argMax(ifNull(workflowRunAsGiverName, ''), createdAt) AS actorWorkflowRunAsGivenBy, argMax(ifNull(toString(workflowRunAsGiverApiKeyId), ''), createdAt) AS actorWorkflowRunAsGiverApiKeyId, count() AS deletes, groupUniqArray(5)(resourceType) AS sampleResourceTypes, min(createdAt) AS firstAt, max(createdAt) AS lastAt FROM ");
    push_table(&mut stmt, database, AUDIT_LOG);
    push_project(&mut stmt, window);
    push_created_in(&mut stmt, window);
    stmt.push_sql(" AND action = 'Delete' AND retentionDate >= now() GROUP BY userType, userId, apiKeyId, workflowId HAVING deletes >= ");
    push_number(&mut stmt, min_deletes);
    stmt.push_sql(" ORDER BY deletes DESC LIMIT ");
    push_limit(&mut stmt, limit);
    stmt
}

/// The signed-in users whose sessions came from two countries or more
/// (`buildRumUserCountriesStatement`), one of which arrived in the window.
pub fn rum_user_countries(
    database: &str,
    window: &TelemetryScanWindow,
    started_after: DateTime<Utc>,
    sessions_per_user: usize,
    limit: usize,
) -> Statement {
    let sessions = sessions_per_user.max(2);
    let mut stmt = Statement::from_sql(format!(
        "SELECT userKey, groupArray({sessions})([sessionId, applicationId, country, toString(sessionStart), browser, os]) AS sessions FROM (SELECT sessionId, toString(rumApplicationId) AS applicationId, argMax(identifiedUserKey, version) AS userKey, toString(argMax(countryCode, version)) AS country, min(startTime) AS sessionStart, toString(argMax(browserName, version)) AS browser, toString(argMax(osName, version)) AS os, max(createdAt) AS arrivedAt FROM "
    ));
    push_table(&mut stmt, database, RUM_SESSIONS);
    push_project(&mut stmt, window);
    for (condition, at) in [
        (" AND startTime >= ", started_after),
        (" AND startTime <= ", window.arrived_until),
    ] {
        stmt.push_sql(condition);
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(at));
    }
    stmt.push_sql(" AND retentionDate >= now() GROUP BY rumApplicationId, sessionId) WHERE userKey != '' AND country != '' GROUP BY userKey HAVING uniqExact(country) >= 2 AND max(arrivedAt) > ");
    stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(window.arrived_after),
    );
    stmt.push_sql(" ORDER BY max(arrivedAt) DESC LIMIT ");
    push_limit(&mut stmt, limit);
    stmt
}
