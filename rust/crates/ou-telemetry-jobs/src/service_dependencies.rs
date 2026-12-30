//! The service map's `depends-on` edges (Node's `ServiceDependencyDiscovery.ts`, and
//! `computeDependenciesForProject` of `ComputeServiceDependencies.ts`). Three sources say which
//! service calls what in a window:
//!
//! 1. the trace-linked calls between services: a SERVER / CONSUMER span whose parent span is
//!    another service's;
//! 2. the calls into something that reported no span of its own: a CLIENT / PRODUCER span that
//!    is a leaf among call spans, its target summarized to the semantic-convention attributes
//!    that name it - a database by its engine, host and logical database, anything else by
//!    the service its caller named, its broker, its host or its RPC service;
//! 3. an eBPF service graph's counters (`traces_service_graph_request_*`).
//!
//! The same call can be seen by more than one source, so they are never added up: for each
//! edge the first source that saw it wins. A database node also says which server its calls
//! reached - descriptive only, never part of its identity - so the Service Map can open that
//! database.

use crate::database_discovery::{
    caller_context_sql, database_instance_sql, escape_sql, first_non_empty_attribute_sql,
};
use crate::entity_jobs::{coarse_last_seen_day, compute_entity_key};
use chrono::{DateTime, Utc};
use ou_databases::catalog::DATABASE_SYSTEMS;
use ou_databases::endpoint::{
    parse_host_and_port, CallerContext, EPHEMERAL_PORT_RANGE_START, INSTANCE_NAME_ATTRIBUTE,
};
use ou_databases::resolver::{call_target, ADDRESS_ATTRIBUTES, PORT_ATTRIBUTES};
use ou_db_ch::{QueryGuardrailTier, QuerySettings, TimeoutOverflowMode};
use ou_db_pg::inventory_items::{bring_back, IS_BACK_WITH_TELEMETRY_SQL};
use ou_runtime::job_failures::one_failed;
use serde_json::{Map, Value};
use sqlx::types::Uuid;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};

/// `SERVICE_GRAPH_REQUEST_TOTAL_METRIC`.
pub const SERVICE_GRAPH_REQUEST_TOTAL_METRIC: &str = "traces_service_graph_request_total";
/// `SERVICE_GRAPH_REQUEST_FAILED_METRIC`.
pub const SERVICE_GRAPH_REQUEST_FAILED_METRIC: &str = "traces_service_graph_request_failed_total";
/// `PARENT_LOOKBACK_MINUTES`: a parent starts before its child, so its side looks this much
/// further back.
pub const PARENT_LOOKBACK_MINUTES: i64 = 5;
/// `MAX_DATABASE_TARGETS_PER_ROW`: the distinct servers one client-span row keeps.
pub const MAX_DATABASE_TARGETS_PER_ROW: usize = 16;
/// `MAX_ENTRY_SPANS`: the entry spans one run considers per project.
pub const MAX_ENTRY_SPANS: usize = 500_000;
/// `MAX_ROWS_PER_SOURCE`: the grouped rows read per source per project per run.
pub const MAX_ROWS_PER_SOURCE: usize = 1000;
/// `DATABASE_ENDPOINT_DESCRIPTIVE_ATTRIBUTE`: the server a database node's calls reached.
pub const DATABASE_ENDPOINT_DESCRIPTIVE_ATTRIBUTE: &str = "oneuptime.database.endpoint";
/// `DATABASE_PORT_DESCRIPTIVE_ATTRIBUTE`: the port they named.
pub const DATABASE_PORT_DESCRIPTIVE_ATTRIBUTE: &str = "server.port";
/// `EntityType.Database`.
pub const DATABASE_ENTITY: &str = "database";
/// `EntityType.RemoteService`.
pub const REMOTE_SERVICE_ENTITY: &str = "remote.service";
/// `EntityType.Service`.
const SERVICE_ENTITY: &str = "service";
/// `getEntityBudget` of a database and a remote service node.
const DEPENDENCY_ENTITY_BUDGET: i64 = 2000;
/// `ColumnLength.ShortText`: what a display name holds.
const SHORT_TEXT_LENGTH: usize = 100;

const ENTRY_KINDS_SQL: &str = "('SPAN_KIND_SERVER', 'SPAN_KIND_CONSUMER')";
const OUTBOUND_KINDS_SQL: &str = "('SPAN_KIND_CLIENT', 'SPAN_KIND_PRODUCER')";
const CALL_KINDS_SQL: &str =
    "('SPAN_KIND_SERVER', 'SPAN_KIND_CONSUMER', 'SPAN_KIND_CLIENT', 'SPAN_KIND_PRODUCER')";

/// `PORT_ATTRIBUTE_PATTERN`: a port attribute the resolver reads as a port.
const PORT_ATTRIBUTE_PATTERN: &str = "^ *0*[0-9]{1,5} *$";

/// One project's window, as the sources read it (`DependencyQueryWindow`).
#[derive(Debug, Clone)]
pub struct DependencyWindow {
    /// The project.
    pub project_id: String,
    /// Where the window starts, as a ClickHouse `DateTime64` expression.
    pub start_sql: String,
    /// Where it ends.
    pub end_sql: String,
    /// The entry spans considered.
    pub max_entry_spans: usize,
    /// The grouped rows returned.
    pub max_rows: usize,
}

/// `SERVICE_DEPENDENCY_QUERY_SETTINGS`: a minute with `throw` so timeouts fail
/// explicitly instead of silently returning empty rows (#21752); 2 GB, spilling
/// to disk past 1 GB; scan memory bounded; the background guardrails.
fn query_settings() -> String {
    QuerySettings {
        max_execution_time_secs: Some(60),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        max_memory_usage_bytes: 2_000_000_000,
        max_bytes_before_external_group_by: 1_000_000_000,
        max_bytes_before_external_sort: 1_000_000_000,
        bound_scan_memory: true,
        tier: Some(QueryGuardrailTier::Background),
        ..QuerySettings::default()
    }
    .to_sql_clause()
}

/// Runs one of these reads: held to reading (`readonly=2`, under which a statement's own
/// `SETTINGS` still apply - `readonly=1` refuses them), its rows as `JSONEachRow` gives them.
pub async fn read_rows(
    ch: &ou_db_ch::ClickHouseClient,
    sql: &str,
) -> Result<Vec<Value>, ou_db_ch::ClickHouseError> {
    let text = ch
        .query_with_settings(&format!("{sql} FORMAT JSONEachRow"), &[("readonly", "2")])
        .await?;
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(ou_db_ch::deserialize_clickhouse_json_row)
        .collect()
}

/// `projectAndServiceFilter`: the project's spans of services (`primaryEntityTypeIsSql`).
fn project_and_service_filter(window: &DependencyWindow) -> String {
    format!(
        "projectId = '{}' AND assumeNotNull(primaryEntityType) = 'OpenTelemetry'",
        escape_sql(&window.project_id)
    )
}

/// `buildTraceLinkedDependencySql`: SERVER / CONSUMER spans whose parent span is another
/// service's, the parent side reduced to exactly the spans those entries point at. The
/// metrics describe the callee: how the call was answered.
pub fn trace_linked_sql(window: &DependencyWindow) -> String {
    let filter = project_and_service_filter(window);
    let entry_spans = format!(
        "SELECT traceId, parentSpanId, primaryEntityId, statusCode, durationUnixNano \
         FROM SpanItemV3 \
         WHERE {filter} \
           AND startTime >= {start} \
           AND startTime < {end} \
           AND retentionDate >= now() \
           AND kind IN {ENTRY_KINDS_SQL} \
           AND parentSpanId IS NOT NULL \
           AND parentSpanId != '' \
         LIMIT {limit}",
        start = window.start_sql,
        end = window.end_sql,
        limit = window.max_entry_spans,
    );
    format!(
        "SELECT caller.primaryEntityId AS callerServiceId, \
                callee.primaryEntityId AS calleeServiceId, \
                count() AS callCount, \
                countIf(callee.statusCode = 2) AS errorCount, \
                avg(callee.durationUnixNano) AS avgDurationNano \
         FROM ( \
             SELECT traceId, spanId, primaryEntityId \
             FROM SpanItemV3 \
             WHERE {filter} \
               AND startTime >= {start} - INTERVAL {PARENT_LOOKBACK_MINUTES} MINUTE \
               AND startTime < {end} \
               AND retentionDate >= now() \
               AND (traceId, spanId) GLOBAL IN (SELECT traceId, parentSpanId FROM ({entry_spans})) \
         ) AS caller \
         GLOBAL INNER JOIN ({entry_spans}) AS callee \
         ON caller.traceId = callee.traceId AND caller.spanId = callee.parentSpanId \
         WHERE caller.primaryEntityId != callee.primaryEntityId \
         GROUP BY callerServiceId, calleeServiceId \
         LIMIT {rows} {settings}",
        start = window.start_sql,
        end = window.end_sql,
        rows = window.max_rows,
        settings = query_settings(),
    )
}

/// `EPHEMERAL_DEFAULT_DATABASE_PORTS`: the ports in the ephemeral range a known engine listens
/// on by default, the only ephemeral ports a database call names without being a client's.
fn ephemeral_default_database_ports() -> Vec<u16> {
    let mut ports: Vec<u16> = DATABASE_SYSTEMS
        .iter()
        .filter_map(|system| system.default_port)
        .filter(|port| *port >= EPHEMERAL_PORT_RANGE_START)
        .collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}

/// `clientSocketPortSql`: whether (in SQL) the port attribute `port_sql` is a client's own
/// socket for every engine: in the ephemeral range, and no known engine's default.
pub fn client_socket_port_sql(port_sql: &str) -> String {
    let port = format!("toUInt32OrZero(trimBoth({port_sql}))");
    let mut conditions = vec![
        format!(
            "match({port_sql}, '{}')",
            escape_sql(PORT_ATTRIBUTE_PATTERN)
        ),
        format!("{port} >= {EPHEMERAL_PORT_RANGE_START}"),
        format!("{port} <= 65535"),
    ];
    let defaults = ephemeral_default_database_ports();
    if !defaults.is_empty() {
        conditions.push(format!(
            "{port} NOT IN ({})",
            defaults
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    format!("({})", conditions.join(" AND "))
}

/// `buildClientSpanDependencySql`: CLIENT / PRODUCER spans with no call span below them -
/// calls into something that reported none of its own - one row per caller and node, a
/// database call keeping the distinct servers it named (`dbTargets`). A database call on a
/// client's own socket is left out: it reached no server.
pub fn client_span_sql(window: &DependencyWindow) -> String {
    let database_only =
        |sql: &str, otherwise: &str| format!("if(dbSystem != '', {sql}, {otherwise})");
    let [caller_namespace, caller_in_kubernetes, caller_cluster] =
        caller_context_sql("dbServerAddress");
    format!(
        "SELECT callerServiceId, dbSystem, dbNamespace, messagingSystem, peerService, rpcSystem, \
                rpcService, serverAddress, isHttp, \
                groupUniqArrayIf({MAX_DATABASE_TARGETS_PER_ROW})([dbServerAddress, serverPort, dbInstance, callerNamespace, toString(callerInKubernetes), callerCluster], dbSystem != '') AS dbTargets, \
                count() AS callCount, \
                countIf(statusCode = 2) AS errorCount, \
                avg(durationUnixNano) AS avgDurationNano \
         FROM ( \
             SELECT primaryEntityId AS callerServiceId, \
                    multiIf(attributes['db.system.name'] != '', attributes['db.system.name'], attributes['db.system']) AS dbSystem, \
                    multiIf(attributes['db.namespace'] != '', attributes['db.namespace'], attributes['db.name']) AS dbNamespace, \
                    attributes['messaging.system'] AS messagingSystem, \
                    multiIf(attributes['service.peer.name'] != '', attributes['service.peer.name'], attributes['peer.service']) AS peerService, \
                    multiIf(attributes['rpc.system.name'] != '', attributes['rpc.system.name'], attributes['rpc.system']) AS rpcSystem, \
                    attributes['rpc.service'] AS rpcService, \
                    multiIf(attributes['server.address'] != '', attributes['server.address'], \
                            attributes['net.peer.name'] != '', attributes['net.peer.name'], \
                            attributes['http.host'] != '', attributes['http.host'], \
                            attributes['url.full'] != '', domain(attributes['url.full']), \
                            attributes['http.url'] != '', domain(attributes['http.url']), \
                            '') AS serverAddress, \
                    if(attributes['http.request.method'] != '' OR attributes['http.method'] != '', 1, 0) AS isHttp, \
                    {address} AS dbServerAddress, \
                    {port} AS serverPort, \
                    {instance} AS dbInstance, \
                    {namespace} AS callerNamespace, \
                    {in_kubernetes} AS callerInKubernetes, \
                    {cluster} AS callerCluster, \
                    statusCode, \
                    durationUnixNano \
             FROM SpanItemV3 \
             WHERE {filter} \
               AND startTime >= {start} \
               AND startTime < {end} \
               AND retentionDate >= now() \
               AND kind IN {OUTBOUND_KINDS_SQL} \
               AND NOT {client_socket} \
               AND (traceId, spanId) GLOBAL NOT IN ( \
                   SELECT traceId, parentSpanId \
                   FROM SpanItemV3 \
                   WHERE projectId = '{project}' \
                     AND startTime >= {start} \
                     AND startTime < {end} + INTERVAL {PARENT_LOOKBACK_MINUTES} MINUTE \
                     AND retentionDate >= now() \
                     AND kind IN {CALL_KINDS_SQL} \
                     AND parentSpanId IS NOT NULL \
                     AND parentSpanId != '' \
                   LIMIT {entry_limit} \
               ) \
         ) \
         GROUP BY callerServiceId, dbSystem, dbNamespace, messagingSystem, peerService, rpcSystem, rpcService, serverAddress, isHttp \
         ORDER BY callCount DESC \
         LIMIT {rows} {settings}",
        address = database_only(&first_non_empty_attribute_sql(&ADDRESS_ATTRIBUTES), "''"),
        port = database_only(&first_non_empty_attribute_sql(&PORT_ATTRIBUTES), "''"),
        instance = database_only(&database_instance_sql(), "''"),
        namespace = database_only(&caller_namespace, "''"),
        in_kubernetes = database_only(&caller_in_kubernetes, "0"),
        cluster = database_only(&caller_cluster, "''"),
        filter = project_and_service_filter(window),
        start = window.start_sql,
        end = window.end_sql,
        client_socket = client_socket_port_sql("serverPort"),
        project = escape_sql(&window.project_id),
        entry_limit = window.max_entry_spans,
        rows = window.max_rows,
        settings = query_settings(),
    )
}

/// `buildServiceGraphMetricSql`: each series' increase in the window - a delta series' sum, a
/// cumulative one's rise - by client and server.
pub fn service_graph_sql(window: &DependencyWindow) -> String {
    format!(
        "SELECT client, server, clientNamespace, serverNamespace, \
                sumIf(increase, metricName = '{SERVICE_GRAPH_REQUEST_TOTAL_METRIC}') AS requestCount, \
                sumIf(increase, metricName = '{SERVICE_GRAPH_REQUEST_FAILED_METRIC}') AS failedCount \
         FROM ( \
             SELECT name AS metricName, \
                    attributes['client'] AS client, \
                    attributes['server'] AS server, \
                    attributes['client_service_namespace'] AS clientNamespace, \
                    attributes['server_service_namespace'] AS serverNamespace, \
                    cityHash64(mapKeys(attributes), mapValues(attributes)) AS seriesId, \
                    if(anyLast(aggregationTemporality) = 'Delta', sum(value), greatest(max(value) - min(value), 0)) AS increase \
             FROM MetricItemV3 \
             WHERE projectId = '{project}' \
               AND name IN ('{SERVICE_GRAPH_REQUEST_TOTAL_METRIC}', '{SERVICE_GRAPH_REQUEST_FAILED_METRIC}') \
               AND time >= {start} \
               AND time < {end} \
               AND retentionDate >= now() \
               AND attributes['client'] != '' \
               AND attributes['server'] != '' \
             GROUP BY metricName, client, server, clientNamespace, serverNamespace, seriesId \
         ) \
         GROUP BY client, server, clientNamespace, serverNamespace \
         LIMIT {rows} {settings}",
        project = escape_sql(&window.project_id),
        start = window.start_sql,
        end = window.end_sql,
        rows = window.max_rows,
        settings = query_settings(),
    )
}

/// A text column of a row; a number's or a flag's as JavaScript writes it (`readColumn`).
fn column(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(flag)) => flag.to_string(),
        _ => String::new(),
    }
}

/// `Number(value)` of a row's count: ClickHouse writes 64-bit numbers as text.
fn number(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => {
            let text = text.trim();
            if text.is_empty() {
                0.0
            } else {
                text.parse().unwrap_or(f64::NAN)
            }
        }
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        Some(Value::Null) | None => f64::NAN,
        _ => f64::NAN,
    }
}

/// An edge's figures (`EntityRelationshipMetrics`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EdgeMetrics {
    /// The calls.
    pub call_count: i64,
    /// Those that failed, never more than the calls.
    pub error_count: i64,
    /// Their average duration, in whole milliseconds.
    pub avg_duration_ms: i64,
}

/// `toEdgeMetrics`: a row's figures, every malformed number read as 0.
pub fn edge_metrics(
    call_count: Option<&Value>,
    error_count: Option<&Value>,
    avg_duration_nano: Option<&Value>,
) -> EdgeMetrics {
    let count = |value: Option<&Value>| {
        let parsed = number(value).round();
        if parsed.is_finite() && parsed > 0.0 {
            parsed as i64
        } else {
            0
        }
    };
    let call_count = count(call_count);
    let avg = number(avg_duration_nano) / 1_000_000.0;
    EdgeMetrics {
        call_count,
        error_count: call_count.min(count(error_count)),
        avg_duration_ms: if avg.is_finite() && avg > 0.0 {
            avg.round() as i64
        } else {
            0
        },
    }
}

/// One database server a client-span row's calls named (`DependencyDatabaseTarget`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DatabaseTarget {
    /// The address, with the resolver's precedence.
    pub address: String,
    /// The port attribute; "" for none.
    pub port: String,
    /// The SQL Server instance named beside the address; "" for none.
    pub instance: String,
    /// The caller's namespace, kept only where it can change the server.
    pub caller_namespace: String,
    /// Whether the caller runs in Kubernetes.
    pub caller_in_kubernetes: bool,
    /// The caller's cluster, kept only where it can change the server.
    pub caller_cluster: String,
}

/// A client-span row (`ClientSpanDependencyRow`).
#[derive(Debug, Clone, Default)]
pub struct ClientSpanRow {
    /// The calling service's row id.
    pub caller_service_id: String,
    /// The engine its calls named.
    pub db_system: String,
    /// The logical database.
    pub db_namespace: String,
    /// The broker's system.
    pub messaging_system: String,
    /// The service its caller named the callee.
    pub peer_service: String,
    /// The RPC system.
    pub rpc_system: String,
    /// The RPC service.
    pub rpc_service: String,
    /// The host it called.
    pub server_address: String,
    /// Whether the calls were HTTP.
    pub is_http: bool,
    /// The servers its database calls named (`dbTargets`), as read; `None` when the row has
    /// no such column, and how many entries the column held.
    pub db_targets: Vec<DatabaseTarget>,
    /// How many entries the column held, malformed ones included.
    pub db_target_entries: usize,
    /// Its figures.
    pub metrics: EdgeMetrics,
}

impl ClientSpanRow {
    /// A row as the query answers it (`readDependencyDatabaseTargets` for its targets).
    pub fn of_json(row: &Value) -> Self {
        let text = |key: &str| column(row.get(key));
        let entries = row
            .get("dbTargets")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let db_targets = entries
            .iter()
            .filter_map(Value::as_array)
            .map(|columns| DatabaseTarget {
                address: column(columns.first()),
                port: column(columns.get(1)),
                instance: column(columns.get(2)),
                caller_namespace: column(columns.get(3)),
                caller_in_kubernetes: matches!(columns.get(4), Some(Value::Bool(true)))
                    || matches!(columns.get(4), Some(Value::Number(n)) if n.as_f64() == Some(1.0))
                    || matches!(columns.get(4), Some(Value::String(s)) if s == "1" || s == "true"),
                caller_cluster: column(columns.get(5)),
            })
            .collect();
        let is_http = match row.get("isHttp") {
            Some(Value::Bool(flag)) => *flag,
            other => number(other) == 1.0,
        };
        Self {
            caller_service_id: text("callerServiceId"),
            db_system: text("dbSystem"),
            db_namespace: text("dbNamespace"),
            messaging_system: text("messagingSystem"),
            peer_service: text("peerService"),
            rpc_system: text("rpcSystem"),
            rpc_service: text("rpcService"),
            server_address: text("serverAddress"),
            is_http,
            db_targets,
            db_target_entries: entries.len(),
            metrics: edge_metrics(
                row.get("callCount"),
                row.get("errorCount"),
                row.get("avgDurationNano"),
            ),
        }
    }
}

/// A trace-linked row (`TraceLinkedDependencyRow`).
#[derive(Debug, Clone, Default)]
pub struct TraceLinkedRow {
    /// The calling service's row id.
    pub caller_service_id: String,
    /// The called service's row id.
    pub callee_service_id: String,
    /// Its figures.
    pub metrics: EdgeMetrics,
}

impl TraceLinkedRow {
    /// A row as the query answers it.
    pub fn of_json(row: &Value) -> Self {
        Self {
            caller_service_id: column(row.get("callerServiceId")),
            callee_service_id: column(row.get("calleeServiceId")),
            metrics: edge_metrics(
                row.get("callCount"),
                row.get("errorCount"),
                row.get("avgDurationNano"),
            ),
        }
    }
}

/// A service graph row (`ServiceGraphMetricRow`).
#[derive(Debug, Clone, Default)]
pub struct ServiceGraphRow {
    /// The client side, a service's name or an address.
    pub client: String,
    /// The server side.
    pub server: String,
    /// Its figures: the requests and the failed ones, no duration.
    pub metrics: EdgeMetrics,
}

impl ServiceGraphRow {
    /// A row as the query answers it.
    pub fn of_json(row: &Value) -> Self {
        Self {
            client: column(row.get("client")),
            server: column(row.get("server")),
            metrics: edge_metrics(row.get("requestCount"), row.get("failedCount"), None),
        }
    }
}

/// `canonicalizeEntityValue`: trimmed, lowercased.
fn canonical(value: &str) -> String {
    value.trim().to_lowercase()
}

/// `nonEmpty`: the value trimmed, none when that is empty.
fn non_empty(value: &str) -> Option<&str> {
    Some(value.trim()).filter(|value| !value.is_empty())
}

/// `normalizeHost`: the host a network address names, canonical: no scheme, path, user or
/// port, no brackets around an IPv6 literal, no trailing dots. None for nothing.
pub fn normalize_host(value: &str) -> Option<String> {
    let mut host = canonical(value);
    if host.is_empty() {
        return None;
    }
    // `^[a-z][a-z0-9+.-]*:\/\/`
    if let Some(at) = host.find("://") {
        let scheme = &host[..at];
        let is_scheme = scheme
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_lowercase())
            && scheme.chars().all(|c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '+' | '.' | '-')
            });
        if is_scheme {
            host = host[at + 3..].to_string();
        }
    }
    host = host.split('/').next().unwrap_or_default().to_string();
    if let Some(at) = host.rfind('@') {
        host = host[at + 1..].to_string();
    }
    if let Some(rest) = host.strip_prefix('[') {
        host = match rest.find(']') {
            Some(closing) if closing > 0 => rest[..closing].to_string(),
            _ => rest.to_string(),
        };
    } else if host.matches(':').count() == 1 {
        host = host.split(':').next().unwrap_or_default().to_string();
    }
    let host = host.trim_end_matches('.').to_string();
    (!host.is_empty()).then_some(host)
}

/// `IPV4_LOOPBACK_REGEX`: `127.x.x.x`.
fn is_ipv4_loopback(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts[0] == "127"
        && parts
            .iter()
            .all(|part| (1..=3).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit()))
}

/// `isLoopbackHost`: a target that differs per caller, so never one shared node.
pub fn is_loopback_host(host: &str) -> bool {
    host == "localhost"
        || host.ends_with(".localhost")
        || host == "::1"
        || host == "0.0.0.0"
        || is_ipv4_loopback(host)
}

/// `IPV4_REGEX`.
fn is_ipv4(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|part| (1..=3).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit()))
}

/// `CLUSTER_LOCAL_SUFFIXES`.
const CLUSTER_LOCAL_SUFFIXES: [&str; 3] = [".svc.cluster.local", ".cluster.local", ".svc"];

/// `serviceNameCandidatesForHost`: the names a host could call one of the project's services
/// by - itself, and only for a cluster-internal name its first label.
pub fn service_name_candidates_for_host(host: &str) -> Vec<String> {
    let mut candidates = vec![host.to_string()];
    let is_single_label = !host.contains('.');
    let is_cluster_local = CLUSTER_LOCAL_SUFFIXES
        .iter()
        .any(|suffix| host.ends_with(suffix));
    if !is_single_label && is_cluster_local {
        if let Some(first) = host.split('.').next().filter(|first| !first.is_empty()) {
            candidates.push(first.to_string());
        }
    }
    candidates
}

/// A dependency node inferred from a client span or a service graph peer
/// (`InferredDependencyEntity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InferredEntity {
    /// `database` or `remote.service`.
    pub entity_type: &'static str,
    /// What keys it.
    pub identifying: BTreeMap<String, String>,
    /// What describes it.
    pub descriptive: BTreeMap<String, String>,
}

/// What an unanswered call reached (`DependencyTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependencyTarget {
    /// One of the project's services, by its canonical name.
    Service(String),
    /// Something else.
    Dependency(InferredEntity),
}

/// `matchKnownService`: the first of `names` that is one of the project's services.
fn match_known_service(names: &[String], known: &HashSet<String>) -> Option<String> {
    names
        .iter()
        .map(|name| canonical(name))
        .find(|name| !name.is_empty() && known.contains(name))
}

/// What a node says of the server its calls reached (`DependencyDatabaseServer`): the
/// endpoint and the port, "" for "not one", none for no port.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DatabaseServerDescription {
    endpoint: String,
    port: Option<String>,
}

/// One target resolved: the endpoint it names, its port, and whether that is a client's socket.
struct ResolvedTarget {
    endpoint: String,
    port: Option<u16>,
    client_socket: bool,
}

/// `readPort`: a port written as digits, 1 to 65535.
fn read_port(text: &str) -> Option<u16> {
    let text = text.trim();
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<u32>()
        .ok()
        .filter(|port| (1..=65535).contains(port))
        .and_then(|port| u16::try_from(port).ok())
}

/// `resolveDependencyDatabaseTarget`: what the ingest resolver makes of one target, with the
/// caller context the query kept.
fn resolve_target(db_system: &str, target: &DatabaseTarget) -> Option<ResolvedTarget> {
    let attributes: HashMap<&str, &str> = [
        ("db.system.name", db_system),
        ("server.address", target.address.as_str()),
        ("server.port", target.port.as_str()),
        (INSTANCE_NAME_ATTRIBUTE, target.instance.as_str()),
    ]
    .into_iter()
    .collect();
    let caller = CallerContext {
        kubernetes_namespace: non_empty(&target.caller_namespace).map(str::to_string),
        kubernetes_cluster_name: non_empty(&target.caller_cluster).map(str::to_string),
        host_name: None,
        is_ephemeral: true,
        runs_in_kubernetes: target.caller_in_kubernetes,
    };
    let attribute = |key: &str| {
        attributes
            .get(key)
            .map(|value| (*value).to_string())
            .filter(|value| !value.is_empty())
    };
    let resolved = call_target(&attribute, &caller)?;
    let address_port = parse_host_and_port(&target.address).and_then(|parsed| parsed.port);
    Some(ResolvedTarget {
        endpoint: resolved.endpoint.format(),
        port: read_port(&target.port).or(address_port),
        client_socket: resolved.endpoint.is_client_socket(&resolved.system),
    })
}

/// `isClientSocketDependencyRow`: whether every call of a database row named a client's own
/// socket, so it called no database - not when that is not known (no targets, a malformed one,
/// or a full list that may have been cut short).
pub fn is_client_socket_row(row: &ClientSpanRow) -> bool {
    if non_empty(&row.db_system).is_none() {
        return false;
    }
    let targets = &row.db_targets;
    if targets.is_empty()
        || targets.len() != row.db_target_entries
        || targets.len() >= MAX_DATABASE_TARGETS_PER_ROW
    {
        return false;
    }
    targets.iter().all(|target| {
        resolve_target(&row.db_system, target).is_some_and(|resolved| resolved.client_socket)
    })
}

/// `combineDatabaseServers`: two descriptions of one node, one: a server kept only while both
/// name it, "" once they disagree.
fn combine_servers(
    first: Option<DatabaseServerDescription>,
    second: Option<DatabaseServerDescription>,
) -> Option<DatabaseServerDescription> {
    match (first, second) {
        (Some(first), Some(second)) => Some(DatabaseServerDescription {
            endpoint: if first.endpoint == second.endpoint {
                first.endpoint
            } else {
                String::new()
            },
            port: if first.port == second.port {
                first.port
            } else {
                Some(String::new())
            },
        }),
        (first, second) => first.or(second),
    }
}

/// `describeDependencyDatabaseServer`: the server a database row's calls reached - each target
/// resolved and combined, a target that names no server or only a client's socket
/// contradicting nothing - ambiguous for a full target list. None when it names none.
fn describe_server(row: &ClientSpanRow) -> Option<DatabaseServerDescription> {
    non_empty(&row.db_system)?;
    if row.db_targets.is_empty() {
        return None;
    }
    if row.db_target_entries >= MAX_DATABASE_TARGETS_PER_ROW {
        return Some(DatabaseServerDescription {
            endpoint: String::new(),
            port: Some(String::new()),
        });
    }
    let mut server = None;
    for target in &row.db_targets {
        if let Some(resolved) =
            resolve_target(&row.db_system, target).filter(|resolved| !resolved.client_socket)
        {
            server = combine_servers(
                server,
                Some(DatabaseServerDescription {
                    endpoint: resolved.endpoint,
                    port: resolved.port.map(|port| port.to_string()),
                }),
            );
        }
    }
    server
}

/// The server a node's descriptive attributes name.
fn described_server(attributes: &BTreeMap<String, String>) -> Option<DatabaseServerDescription> {
    let endpoint = attributes.get(DATABASE_ENDPOINT_DESCRIPTIVE_ATTRIBUTE)?;
    Some(DatabaseServerDescription {
        endpoint: endpoint.clone(),
        port: attributes.get(DATABASE_PORT_DESCRIPTIVE_ATTRIBUTE).cloned(),
    })
}

/// `mergeDependencyEntityDescriptions`: two sightings of one node in one run, one description -
/// the server kept only while every sighting naming one names it, every other attribute the
/// later sighting's.
pub fn merge_descriptions(
    earlier: &BTreeMap<String, String>,
    later: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut merged: BTreeMap<String, String> = earlier
        .iter()
        .chain(later.iter())
        .filter(|(key, _)| {
            key.as_str() != DATABASE_ENDPOINT_DESCRIPTIVE_ATTRIBUTE
                && key.as_str() != DATABASE_PORT_DESCRIPTIVE_ATTRIBUTE
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    if let Some(server) = combine_servers(described_server(earlier), described_server(later)) {
        merged.insert(
            DATABASE_ENDPOINT_DESCRIPTIVE_ATTRIBUTE.to_string(),
            server.endpoint,
        );
        if let Some(port) = server.port {
            merged.insert(DATABASE_PORT_DESCRIPTIVE_ATTRIBUTE.to_string(), port);
        }
    }
    merged
}

/// `protocolAttributes`: the protocol a remote call spoke.
fn protocol_attributes(row: &ClientSpanRow) -> BTreeMap<String, String> {
    if let Some(rpc_system) = non_empty(&row.rpc_system) {
        return [("network.protocol.name".to_string(), canonical(rpc_system))].into();
    }
    if row.is_http {
        return [("network.protocol.name".to_string(), "http".to_string())].into();
    }
    BTreeMap::new()
}

/// `resolveClientSpanTarget`: what an unanswered call reached. A database engine is
/// unambiguous; the service a caller named the callee comes next; then a broker; a host only
/// maps to a service by [`service_name_candidates_for_host`]; then an RPC service. A database
/// row every call of which named a client's socket called nothing.
pub fn resolve_client_span_target(
    row: &ClientSpanRow,
    known: &HashSet<String>,
) -> Option<DependencyTarget> {
    let host = normalize_host(&row.server_address).filter(|host| !is_loopback_host(host));

    if let Some(db_system) = non_empty(&row.db_system) {
        if is_client_socket_row(row) {
            return None;
        }
        let mut identifying =
            BTreeMap::from([("db.system.name".to_string(), canonical(db_system))]);
        if let Some(host) = &host {
            identifying.insert("server.address".to_string(), host.clone());
        }
        if let Some(namespace) = non_empty(&row.db_namespace) {
            identifying.insert("db.namespace".to_string(), canonical(namespace));
        }
        let mut descriptive =
            BTreeMap::from([("db.system.name".to_string(), canonical(db_system))]);
        if let Some(server) = describe_server(row) {
            descriptive.insert(
                DATABASE_ENDPOINT_DESCRIPTIVE_ATTRIBUTE.to_string(),
                server.endpoint,
            );
            if let Some(port) = server.port {
                descriptive.insert(DATABASE_PORT_DESCRIPTIVE_ATTRIBUTE.to_string(), port);
            }
        }
        return Some(DependencyTarget::Dependency(InferredEntity {
            entity_type: DATABASE_ENTITY,
            identifying,
            descriptive,
        }));
    }

    if let Some(peer) = non_empty(&row.peer_service) {
        if let Some(known) = match_known_service(&[peer.to_string()], known) {
            return Some(DependencyTarget::Service(known));
        }
        return Some(DependencyTarget::Dependency(InferredEntity {
            entity_type: REMOTE_SERVICE_ENTITY,
            identifying: BTreeMap::from([("peer.service".to_string(), canonical(peer))]),
            descriptive: protocol_attributes(row),
        }));
    }

    if let Some(messaging) = non_empty(&row.messaging_system) {
        let mut identifying =
            BTreeMap::from([("messaging.system".to_string(), canonical(messaging))]);
        if let Some(host) = &host {
            identifying.insert("server.address".to_string(), host.clone());
        }
        return Some(DependencyTarget::Dependency(InferredEntity {
            entity_type: REMOTE_SERVICE_ENTITY,
            identifying,
            descriptive: BTreeMap::from([(
                "network.protocol.name".to_string(),
                canonical(messaging),
            )]),
        }));
    }

    if let Some(host) = host {
        if let Some(known) = match_known_service(&service_name_candidates_for_host(&host), known) {
            return Some(DependencyTarget::Service(known));
        }
        return Some(DependencyTarget::Dependency(InferredEntity {
            entity_type: REMOTE_SERVICE_ENTITY,
            identifying: BTreeMap::from([("server.address".to_string(), host)]),
            descriptive: protocol_attributes(row),
        }));
    }

    if let Some(rpc_service) = non_empty(&row.rpc_service) {
        let last = rpc_service
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .to_string();
        if let Some(known) = match_known_service(&[rpc_service.to_string(), last], known) {
            return Some(DependencyTarget::Service(known));
        }
        return Some(DependencyTarget::Dependency(InferredEntity {
            entity_type: REMOTE_SERVICE_ENTITY,
            identifying: BTreeMap::from([("rpc.service".to_string(), canonical(rpc_service))]),
            descriptive: protocol_attributes(row),
        }));
    }

    None
}

/// `resolveServiceGraphPeer`: one side of a service graph counter - a service by its name
/// when it is one, else a remote node by its address or the name it was given.
pub fn resolve_service_graph_peer(name: &str, known: &HashSet<String>) -> Option<DependencyTarget> {
    let trimmed = non_empty(name)?;
    if let Some(known) = match_known_service(&[trimmed.to_string()], known) {
        return Some(DependencyTarget::Service(known));
    }
    let host = normalize_host(trimmed).filter(|host| !is_loopback_host(host))?;
    let looks_like_address = is_ipv4(&host) || host.contains(':');
    Some(DependencyTarget::Dependency(InferredEntity {
        entity_type: REMOTE_SERVICE_ENTITY,
        identifying: if looks_like_address {
            BTreeMap::from([("server.address".to_string(), host)])
        } else {
            BTreeMap::from([("peer.service".to_string(), canonical(trimmed))])
        },
        descriptive: BTreeMap::new(),
    }))
}

/// A `depends-on` edge: its two entity keys, from and to, and its figures.
pub type DependencyEdge = ((String, String), EdgeMetrics);

/// One source's edges, the rows that fold into one pair merged: counts add, latency weighs by
/// calls (`DependencyEdgeCollector`).
#[derive(Debug, Default)]
pub struct EdgeCollector {
    edges: Vec<DependencyEdge>,
    index: HashMap<(String, String), usize>,
}

impl EdgeCollector {
    /// Adds a row's edge; none from a node to itself or with an end missing.
    pub fn add(&mut self, from: &str, to: &str, metrics: EdgeMetrics) {
        if from.is_empty() || to.is_empty() || from == to {
            return;
        }
        let key = (from.to_string(), to.to_string());
        match self.index.get(&key) {
            None => {
                self.index.insert(key.clone(), self.edges.len());
                self.edges.push((key, metrics));
            }
            Some(&at) => {
                let existing = &mut self.edges[at].1;
                let calls = existing.call_count + metrics.call_count;
                let avg = if calls > 0 {
                    ((existing.avg_duration_ms * existing.call_count
                        + metrics.avg_duration_ms * metrics.call_count) as f64
                        / calls as f64)
                        .round() as i64
                } else {
                    existing.avg_duration_ms.max(metrics.avg_duration_ms)
                };
                *existing = EdgeMetrics {
                    call_count: calls,
                    error_count: existing.error_count + metrics.error_count,
                    avg_duration_ms: avg,
                };
            }
        }
    }

    /// Its edges, in the order first seen.
    pub fn into_edges(self) -> Vec<DependencyEdge> {
        self.edges
    }
}

/// `mergeDependencySources`: the sources combined, the first that saw an edge winning, sorted
/// by its ends.
pub fn merge_sources(sources: Vec<Vec<DependencyEdge>>) -> Vec<DependencyEdge> {
    let mut merged: BTreeMap<(String, String), EdgeMetrics> = BTreeMap::new();
    for source in sources {
        for (key, metrics) in source {
            merged.entry(key).or_insert(metrics);
        }
    }
    merged.into_iter().collect()
}

/// `keyForService`: a service's entity key, by its name.
pub fn key_for_service(project_id: &str, name: &str) -> String {
    compute_entity_key(
        project_id,
        SERVICE_ENTITY,
        &BTreeMap::from([("service.name".to_string(), name.to_string())]),
    )
}

/// `loadServiceEntityKeys`: the project's registry service rows, canonical name to entity key -
/// the namespace-less row's where several share a name, else the first.
async fn service_entity_keys(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<HashMap<String, String>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "entityKey", "displayName" FROM "InventoryItem"
           WHERE "projectId" = $1 AND "entityType" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(SERVICE_ENTITY)
    .fetch_all(pool)
    .await?;
    let project = project_id.to_string();
    let mut key_by_name: HashMap<String, String> = HashMap::new();
    for row in rows {
        let name = canonical(
            &row.try_get::<Option<String>, _>("displayName")
                .ok()
                .flatten()
                .unwrap_or_default(),
        );
        let Some(key) = row
            .try_get::<Option<String>, _>("entityKey")
            .ok()
            .flatten()
            .filter(|key| !key.is_empty())
        else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let plain = key_for_service(&project, &name);
        if !key_by_name.contains_key(&name) || key == plain {
            key_by_name.insert(name, key);
        }
    }
    Ok(key_by_name)
}

/// The names of the project's services `ids` names (`ServiceService.findBy`, by name).
async fn service_names(
    pool: &PgPool,
    project_id: Uuid,
    ids: &[Uuid],
) -> Result<Vec<(String, String)>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        r#"SELECT _id, name FROM "Service"
           WHERE "projectId" = $1 AND _id = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(ids)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let id: Uuid = row.try_get("_id").ok()?;
            let name: String = row.try_get::<Option<String>, _>("name").ok().flatten()?;
            (!name.is_empty()).then(|| (id.to_string(), name))
        })
        .collect())
}

/// A node the edges reference, ready for the registry (`ExtractedEntity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyNode {
    /// `database` or `remote.service`.
    pub entity_type: &'static str,
    /// Its key.
    pub entity_key: String,
    /// What keys it.
    pub identifying: BTreeMap<String, String>,
    /// What describes it.
    pub descriptive: BTreeMap<String, String>,
}

/// `PORT_REGEX`.
fn is_port_text(text: &str) -> bool {
    (1..=5).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

/// `IPV6_LITERAL_REGEX`.
fn is_ipv6_literal(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
}

/// `deriveDatabaseDisplayName`: a database node by its logical database and server
/// (`<db.namespace> @ <host[:port]>`), the server alone without a namespace, the namespace
/// without a host, the engine with neither.
fn database_display_name(node: &DependencyNode, with_port: bool) -> String {
    let get = |map: &BTreeMap<String, String>, key: &str| {
        map.get(key)
            .map(|value| value.trim().to_string())
            .unwrap_or_default()
    };
    let namespace = get(&node.identifying, "db.namespace");
    let host = get(&node.identifying, "server.address");
    let port = get(&node.descriptive, "server.port");
    let mut server = host.clone();
    if !host.is_empty() && with_port && is_port_text(&port) {
        if !host.contains(':') {
            server = format!("{host}:{port}");
        } else if is_ipv6_literal(&host) {
            server = format!("[{host}]:{port}");
        }
    }
    if !namespace.is_empty() && !server.is_empty() {
        return format!("{namespace} @ {server}");
    }
    if !server.is_empty() {
        return server;
    }
    if !namespace.is_empty() {
        return namespace;
    }
    get(&node.identifying, "db.system.name")
}

/// `dependencyDisplayNameOrderByType`.
fn display_name_order(entity_type: &str) -> &'static [&'static str] {
    match entity_type {
        DATABASE_ENTITY => &["db.namespace", "server.address", "db.system.name"],
        _ => &[
            "peer.service",
            "server.address",
            "rpc.service",
            "messaging.system",
        ],
    }
}

/// `deriveFallbackDisplayName`: the identity's longest `*.name` value, else its last, else the
/// key.
fn fallback_display_name(node: &DependencyNode) -> String {
    let mut name_keys: Vec<&String> = node
        .identifying
        .keys()
        .filter(|key| key.ends_with(".name"))
        .collect();
    name_keys.sort_by_key(|key| std::cmp::Reverse(key.len()));
    if let Some(value) = name_keys
        .first()
        .and_then(|key| node.identifying.get(*key))
        .filter(|value| !value.is_empty())
    {
        return value.clone();
    }
    node.identifying
        .values()
        .last()
        .filter(|value| !value.is_empty())
        .cloned()
        .unwrap_or_else(|| node.entity_key.clone())
}

/// `deriveDisplayName` of a dependency node.
fn display_name(node: &DependencyNode) -> String {
    if node.entity_type == DATABASE_ENTITY {
        let name = database_display_name(node, true);
        if !name.is_empty() {
            return name;
        }
    }
    display_name_order(node.entity_type)
        .iter()
        .find_map(|key| node.identifying.get(*key).filter(|value| !value.is_empty()))
        .cloned()
        .unwrap_or_else(|| fallback_display_name(node))
}

/// `deriveLegacyDatabaseDisplayName`: what a database node was called before it named its
/// server too.
fn legacy_database_display_name(node: &DependencyNode) -> String {
    display_name_order(DATABASE_ENTITY)
        .iter()
        .find_map(|key| node.identifying.get(*key).filter(|value| !value.is_empty()))
        .cloned()
        .unwrap_or_else(|| fallback_display_name(node))
}

/// The first `SHORT_TEXT_LENGTH` UTF-16 units of `text` (`substring(0, ShortText)`).
fn short(text: &str) -> String {
    let mut units = 0;
    let mut end = text.len();
    for (index, c) in text.char_indices() {
        units += c.len_utf16();
        if units > SHORT_TEXT_LENGTH {
            end = index;
            break;
        }
    }
    text[..end].to_string()
}

/// `buildDescriptiveUpdate`'s rename of a database node: the name its rule gives it now,
/// replacing only a name this rule generated before (the namespace alone, or the server
/// without its port), never one a person typed.
fn database_rename(node: &DependencyNode, existing: &str) -> Option<String> {
    if node.entity_type != DATABASE_ENTITY {
        return None;
    }
    let desired = short(&database_display_name(node, true));
    let generated_before = [
        short(&legacy_database_display_name(node)),
        short(&database_display_name(node, false)),
    ];
    (!desired.is_empty()
        && existing != desired
        && (existing.is_empty() || generated_before.iter().any(|name| name == existing)))
    .then_some(desired)
}

fn json_object(map: &BTreeMap<String, String>) -> Value {
    Value::Object(
        map.iter()
            .map(|(key, value)| (key.clone(), Value::String(value.clone())))
            .collect::<Map<String, Value>>(),
    )
}

/// `InventoryItemService.reconcileEntities` of the dependency nodes: an existing row is seen
/// now, back in the list if only OneUptime took it out, its descriptive attributes merged key by
/// key and a name this rule generated renamed; a new row is made within the type's budget, named
/// by its rule.
async fn reconcile_nodes(
    pool: &PgPool,
    project_id: Uuid,
    nodes: &[DependencyNode],
    now: DateTime<Utc>,
) {
    let coarse_day = coarse_last_seen_day(now);
    let mut count_by_type: HashMap<&'static str, i64> = HashMap::new();
    let select = format!(
        r#"SELECT _id, "displayName", "descriptiveAttributes",
                  {IS_BACK_WITH_TELEMETRY_SQL} AS "isBackWithTelemetry"
           FROM "InventoryItem"
           WHERE "projectId" = $1 AND "entityType" = $2 AND "entityKey" = $3
             AND "deletedAt" IS NULL
           LIMIT 1"#
    );
    for node in nodes {
        let existing = sqlx::query(sqlx::AssertSqlSafe(select.as_str()))
            .bind(project_id)
            .bind(node.entity_type)
            .bind(&node.entity_key)
            .fetch_optional(pool)
            .await;
        let existing = match existing {
            Ok(existing) => existing,
            Err(error) => {
                tracing::error!(
                    "InventoryItemService: failed to upsert entity {}/{}: {error}",
                    node.entity_type,
                    node.entity_key
                );
                one_failed("services", &error);
                continue;
            }
        };
        if let Some(row) = existing {
            let id: Option<Uuid> = row.try_get("_id").ok();
            let is_back = row.try_get("isBackWithTelemetry").unwrap_or(false);
            let display_name: String = row
                .try_get::<Option<String>, _>("displayName")
                .ok()
                .flatten()
                .unwrap_or_default();
            let current: Map<String, Value> = row
                .try_get::<Option<Value>, _>("descriptiveAttributes")
                .ok()
                .flatten()
                .and_then(|value| value.as_object().cloned())
                .unwrap_or_default();
            let renamed = database_rename(node, &display_name);
            let differs = node.descriptive.iter().any(|(key, value)| {
                current.get(key).and_then(Value::as_str) != Some(value.as_str())
            });
            let descriptive = differs.then(|| {
                let mut merged = current.clone();
                for (key, value) in &node.descriptive {
                    merged.insert(key.clone(), Value::String(value.clone()));
                }
                Value::Object(merged)
            });
            let updated = async {
                if let Some(id) = id.filter(|_| is_back) {
                    bring_back(pool, id).await?;
                }
                sqlx::query(
                    r#"UPDATE "InventoryItem"
                       SET "lastSeenAt" = GREATEST(COALESCE("lastSeenAt", $2), $2),
                           "coarseLastSeenAt" = GREATEST(COALESCE("coarseLastSeenAt", $3), $3),
                           "displayName" = COALESCE($4, "displayName"),
                           "descriptiveAttributes" = COALESCE($5::jsonb, "descriptiveAttributes"),
                           "updatedAt" = $2
                       WHERE _id = $1"#,
                )
                .bind(id)
                .bind(now)
                .bind(coarse_day)
                .bind(renamed)
                .bind(descriptive)
                .execute(pool)
                .await
            }
            .await;
            if let Err(error) = updated {
                tracing::error!(
                    "InventoryItemService: failed to upsert entity {}/{}: {error}",
                    node.entity_type,
                    node.entity_key
                );
                one_failed("services", &error);
            }
            continue;
        }
        // Only new rows are held to the type's budget, counted once a run.
        let count = match count_by_type.get(node.entity_type) {
            Some(count) => *count,
            None => {
                let counted: Result<i64, sqlx::Error> = sqlx::query_scalar(
                    r#"SELECT COUNT(*)::bigint FROM "InventoryItem"
                       WHERE "projectId" = $1 AND "entityType" = $2 AND source = 'discovered'
                         AND "autoArchivedAt" IS NULL AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .bind(node.entity_type)
                .fetch_one(pool)
                .await;
                match counted {
                    Ok(count) => count,
                    Err(error) => {
                        tracing::error!(
                            "InventoryItemService: failed to upsert entity {}/{}: {error}",
                            node.entity_type,
                            node.entity_key
                        );
                        one_failed("services", &error);
                        continue;
                    }
                }
            }
        };
        if count >= DEPENDENCY_ENTITY_BUDGET {
            count_by_type.insert(node.entity_type, count);
            tracing::warn!(
                "InventoryItemService: entity budget reached for project {project_id} type {} ({count} >= {DEPENDENCY_ENTITY_BUDGET}); skipping new registry rows. Membership keys still flow on signals.",
                node.entity_type
            );
            continue;
        }
        count_by_type.insert(node.entity_type, count + 1);
        let inserted = sqlx::query(
            r#"INSERT INTO "InventoryItem" (
                   _id, "createdAt", "updatedAt", version, "projectId", "entityType", "entityKey",
                   "displayName", "identifyingAttributes", "descriptiveAttributes", source,
                   "firstSeenAt", "lastSeenAt", "coarseLastSeenAt", "isArchived",
                   "createdByActorType"
               ) VALUES (
                   $1, $8, $8, 1, $2, $3, $4, $5, $6::jsonb, $7::jsonb, 'discovered',
                   $8, $8, $9, false, 'System'
               )
               ON CONFLICT ("projectId", "entityType", "entityKey") DO UPDATE
               SET "lastSeenAt" = GREATEST(COALESCE("InventoryItem"."lastSeenAt", EXCLUDED."lastSeenAt"), EXCLUDED."lastSeenAt"),
                   "coarseLastSeenAt" = GREATEST(COALESCE("InventoryItem"."coarseLastSeenAt", EXCLUDED."coarseLastSeenAt"), EXCLUDED."coarseLastSeenAt"),
                   "deletedAt" = NULL,
                   "updatedAt" = EXCLUDED."updatedAt""#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(node.entity_type)
        .bind(&node.entity_key)
        .bind(short(&display_name(node)))
        .bind(json_object(&node.identifying))
        .bind((!node.descriptive.is_empty()).then(|| json_object(&node.descriptive)))
        .bind(now)
        .bind(coarse_day)
        .execute(pool)
        .await;
        if let Err(error) = inserted {
            tracing::error!(
                "InventoryItemService: failed to upsert entity {}/{}: {error}",
                node.entity_type,
                node.entity_key
            );
            one_failed("services", &error);
        }
    }
}

/// `InventoryItemRelationshipService.reconcileRelationships` of the edges: each `depends-on`
/// row seen now, its figures the latest window's.
async fn reconcile_edges(
    pool: &PgPool,
    project_id: Uuid,
    edges: &[DependencyEdge],
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    if edges.is_empty() {
        return Ok(0);
    }
    let coarse_day = coarse_last_seen_day(now);
    let ids: Vec<Uuid> = edges.iter().map(|_| Uuid::new_v4()).collect();
    let froms: Vec<&str> = edges.iter().map(|((from, _), _)| from.as_str()).collect();
    let tos: Vec<&str> = edges.iter().map(|((_, to), _)| to.as_str()).collect();
    let clamp = |value: i64| i32::try_from(value).unwrap_or(i32::MAX);
    let calls: Vec<i32> = edges.iter().map(|(_, m)| clamp(m.call_count)).collect();
    let errors: Vec<i32> = edges.iter().map(|(_, m)| clamp(m.error_count)).collect();
    let averages: Vec<i32> = edges
        .iter()
        .map(|(_, m)| clamp(m.avg_duration_ms))
        .collect();
    let written = sqlx::query(
        r#"INSERT INTO "InventoryItemRelationship" (
               _id, "createdAt", "updatedAt", version, "projectId", "fromEntityKey",
               "toEntityKey", "relationshipType", source, "callCount", "errorCount",
               "avgDurationMs", "firstSeenAt", "lastSeenAt", "coarseLastSeenAt",
               "createdByActorType"
           )
           SELECT u.id, $8, $8, 1, $7, u.from_key, u.to_key, 'depends-on', 'discovered',
                  u.calls, u.errors, u.avg_ms, $8, $8, $9, 'System'
           FROM UNNEST($1::uuid[], $2::text[], $3::text[], $4::int4[], $5::int4[], $6::int4[])
             AS u(id, from_key, to_key, calls, errors, avg_ms)
           ON CONFLICT ("projectId", "fromEntityKey", "toEntityKey", "relationshipType") DO UPDATE
           SET "callCount" = EXCLUDED."callCount",
               "errorCount" = EXCLUDED."errorCount",
               "avgDurationMs" = EXCLUDED."avgDurationMs",
               "lastSeenAt" = GREATEST(COALESCE("InventoryItemRelationship"."lastSeenAt", EXCLUDED."lastSeenAt"), EXCLUDED."lastSeenAt"),
               "coarseLastSeenAt" = GREATEST(COALESCE("InventoryItemRelationship"."coarseLastSeenAt", EXCLUDED."coarseLastSeenAt"), EXCLUDED."coarseLastSeenAt"),
               "deletedAt" = NULL,
               "updatedAt" = EXCLUDED."updatedAt""#,
    )
    .bind(&ids)
    .bind(&froms)
    .bind(&tos)
    .bind(&calls)
    .bind(&errors)
    .bind(&averages)
    .bind(project_id)
    .bind(now)
    .bind(coarse_day)
    .execute(pool)
    .await?;
    Ok(written.rows_affected())
}

/// What one project's window read (`computeDependenciesForProject`'s three sources).
#[derive(Debug, Default)]
pub struct DependencyRows {
    /// The trace-linked calls.
    pub traced: Vec<TraceLinkedRow>,
    /// The unanswered calls.
    pub client: Vec<ClientSpanRow>,
    /// The service graph's counters.
    pub graph: Vec<ServiceGraphRow>,
}

/// The edges and nodes of one project's window (`computeDependenciesForProject`, before the
/// writes): each source's edges, merged so the first source that saw one wins, and the nodes
/// those edges still reference, their descriptions merged across rows.
pub fn dependency_graph(
    project_id: &str,
    rows: &DependencyRows,
    service_key_by_name: &HashMap<String, String>,
    service_name_by_id: &HashMap<String, String>,
) -> (Vec<DependencyEdge>, Vec<DependencyNode>) {
    let known: HashSet<String> = service_key_by_name.keys().cloned().collect();
    let key_for_service_name = |name: &str| {
        service_key_by_name
            .get(&canonical(name))
            .cloned()
            .unwrap_or_else(|| key_for_service(project_id, name))
    };
    let service_key_by_id: HashMap<&str, String> = service_name_by_id
        .iter()
        .map(|(id, name)| (id.as_str(), key_for_service_name(name)))
        .collect();
    let mut nodes: BTreeMap<String, DependencyNode> = BTreeMap::new();
    let mut key_for_target = |target: DependencyTarget| -> String {
        match target {
            DependencyTarget::Service(name) => key_for_service_name(&name),
            DependencyTarget::Dependency(entity) => {
                let key = compute_entity_key(project_id, entity.entity_type, &entity.identifying);
                match nodes.get_mut(&key) {
                    Some(earlier) => {
                        earlier.descriptive =
                            merge_descriptions(&earlier.descriptive, &entity.descriptive);
                    }
                    None => {
                        nodes.insert(
                            key.clone(),
                            DependencyNode {
                                entity_type: entity.entity_type,
                                entity_key: key.clone(),
                                identifying: entity.identifying,
                                descriptive: entity.descriptive,
                            },
                        );
                    }
                }
                key
            }
        }
    };

    let mut traced = EdgeCollector::default();
    for row in &rows.traced {
        if let (Some(from), Some(to)) = (
            service_key_by_id.get(row.caller_service_id.as_str()),
            service_key_by_id.get(row.callee_service_id.as_str()),
        ) {
            traced.add(from, to, row.metrics);
        }
    }
    let mut inferred = EdgeCollector::default();
    for row in &rows.client {
        let from = service_key_by_id
            .get(row.caller_service_id.as_str())
            .cloned();
        let target = resolve_client_span_target(row, &known);
        if let (Some(from), Some(target)) = (from, target) {
            let to = key_for_target(target);
            inferred.add(&from, &to, row.metrics);
        }
    }
    let mut graphed = EdgeCollector::default();
    for row in &rows.graph {
        let client = resolve_service_graph_peer(&row.client, &known);
        let server = resolve_service_graph_peer(&row.server, &known);
        // An edge needs a service on its calling side to belong on a service map.
        let (Some(client @ DependencyTarget::Service(_)), Some(server)) = (client, server) else {
            continue;
        };
        let from = key_for_target(client);
        let to = key_for_target(server);
        graphed.add(&from, &to, row.metrics);
    }

    let edges = merge_sources(vec![
        traced.into_edges(),
        inferred.into_edges(),
        graphed.into_edges(),
    ]);
    let referenced: HashSet<&str> = edges
        .iter()
        .flat_map(|((from, to), _)| [from.as_str(), to.as_str()])
        .collect();
    let nodes = nodes
        .into_values()
        .filter(|node| referenced.contains(node.entity_key.as_str()))
        .collect();
    (edges, nodes)
}

/// `computeDependenciesForProject`'s writes: the service rows' names and the registry's
/// service keys read, the graph worked out, its nodes registered first (only those an edge
/// references) and then its edges. Answers how many edges were written.
pub async fn write_dependency_graph(
    pool: &PgPool,
    project_id: Uuid,
    rows: &DependencyRows,
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    if rows.traced.is_empty() && rows.client.is_empty() && rows.graph.is_empty() {
        return Ok(0);
    }
    let mut ids: Vec<Uuid> = rows
        .traced
        .iter()
        .flat_map(|row| {
            [
                row.caller_service_id.as_str(),
                row.callee_service_id.as_str(),
            ]
        })
        .chain(rows.client.iter().map(|row| row.caller_service_id.as_str()))
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    ids.sort();
    ids.dedup();
    let names: HashMap<String, String> = service_names(pool, project_id, &ids)
        .await?
        .into_iter()
        .collect();
    let keys = service_entity_keys(pool, project_id).await?;
    let (edges, nodes) = dependency_graph(&project_id.to_string(), rows, &keys, &names);
    if edges.is_empty() {
        return Ok(0);
    }
    reconcile_nodes(pool, project_id, &nodes, now).await;
    reconcile_edges(pool, project_id, &edges, now).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn known() -> HashSet<String> {
        ["checkout", "payments", "api"]
            .into_iter()
            .map(str::to_string)
            .collect()
    }

    fn row(value: Value) -> ClientSpanRow {
        ClientSpanRow::of_json(&value)
    }

    fn dependency(
        entity_type: &'static str,
        identifying: &[(&str, &str)],
        descriptive: &[(&str, &str)],
    ) -> Option<DependencyTarget> {
        let map = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
                .collect::<BTreeMap<_, _>>()
        };
        Some(DependencyTarget::Dependency(InferredEntity {
            entity_type,
            identifying: map(identifying),
            descriptive: map(descriptive),
        }))
    }

    fn service(name: &str) -> Option<DependencyTarget> {
        Some(DependencyTarget::Service(name.to_string()))
    }

    #[test]
    fn a_call_is_keyed_by_what_names_it_most_surely() {
        let known = known();
        assert_eq!(
            resolve_client_span_target(
                &row(
                    json!({"dbSystem": "PostgreSQL", "dbNamespace": "Orders", "serverAddress": "db.internal:5432"})
                ),
                &known
            ),
            dependency(
                DATABASE_ENTITY,
                &[
                    ("db.system.name", "postgresql"),
                    ("server.address", "db.internal"),
                    ("db.namespace", "orders")
                ],
                &[("db.system.name", "postgresql")]
            )
        );
        // A database on loopback drops the host from its identity.
        assert_eq!(
            resolve_client_span_target(
                &row(json!({"dbSystem": "redis", "serverAddress": "127.0.0.1:6379"})),
                &known
            ),
            dependency(
                DATABASE_ENTITY,
                &[("db.system.name", "redis")],
                &[("db.system.name", "redis")]
            )
        );
        assert_eq!(
            resolve_client_span_target(&row(json!({"peerService": " Payments "})), &known),
            service("payments")
        );
        assert_eq!(
            resolve_client_span_target(
                &row(
                    json!({"peerService": "stripe", "serverAddress": "api.stripe.com", "isHttp": "1"})
                ),
                &known
            ),
            dependency(
                REMOTE_SERVICE_ENTITY,
                &[("peer.service", "stripe")],
                &[("network.protocol.name", "http")]
            )
        );
        // A broker, not its destination.
        assert_eq!(
            resolve_client_span_target(
                &row(json!({"messagingSystem": "Kafka", "serverAddress": "kafka-0.kafka:9092"})),
                &known
            ),
            dependency(
                REMOTE_SERVICE_ENTITY,
                &[
                    ("messaging.system", "kafka"),
                    ("server.address", "kafka-0.kafka")
                ],
                &[("network.protocol.name", "kafka")]
            )
        );
        // A cluster-internal host is the service it names; a public one never by its label.
        assert_eq!(
            resolve_client_span_target(
                &row(json!({"serverAddress": "checkout.shop.svc.cluster.local:8080"})),
                &known
            ),
            service("checkout")
        );
        assert_eq!(
            resolve_client_span_target(&row(json!({"serverAddress": "api:3002"})), &known),
            service("api")
        );
        assert_eq!(
            resolve_client_span_target(
                &row(json!({"serverAddress": "api.stripe.com", "isHttp": 1})),
                &known
            ),
            dependency(
                REMOTE_SERVICE_ENTITY,
                &[("server.address", "api.stripe.com")],
                &[("network.protocol.name", "http")]
            )
        );
        assert_eq!(
            resolve_client_span_target(
                &row(json!({"rpcSystem": "grpc", "rpcService": "acme.ledger.v1.Ledger"})),
                &known
            ),
            dependency(
                REMOTE_SERVICE_ENTITY,
                &[("rpc.service", "acme.ledger.v1.ledger")],
                &[("network.protocol.name", "grpc")]
            )
        );
        assert_eq!(
            resolve_client_span_target(
                &row(json!({"rpcSystem": "grpc", "rpcService": "acme.Checkout"})),
                &known
            ),
            service("checkout")
        );
        assert_eq!(
            resolve_client_span_target(&row(json!({"serverAddress": "localhost:4318"})), &known),
            None
        );
        assert_eq!(resolve_client_span_target(&row(json!({})), &known), None);
    }

    #[test]
    fn a_host_names_a_service_by_its_first_label_only_inside_a_cluster() {
        assert_eq!(service_name_candidates_for_host("payments"), ["payments"]);
        assert_eq!(
            service_name_candidates_for_host("payments.prod.svc.cluster.local"),
            ["payments.prod.svc.cluster.local", "payments"]
        );
        assert_eq!(
            service_name_candidates_for_host("payments.prod.svc"),
            ["payments.prod.svc", "payments"]
        );
        assert_eq!(
            service_name_candidates_for_host("payments.example.com"),
            ["payments.example.com"]
        );
    }

    #[test]
    fn a_service_graph_peer_is_a_service_a_named_node_or_an_address() {
        let known = known();
        assert_eq!(resolve_service_graph_peer("API", &known), service("api"));
        assert_eq!(
            resolve_service_graph_peer("legacy-billing", &known),
            dependency(
                REMOTE_SERVICE_ENTITY,
                &[("peer.service", "legacy-billing")],
                &[]
            )
        );
        assert_eq!(
            resolve_service_graph_peer("10.4.2.17", &known),
            dependency(
                REMOTE_SERVICE_ENTITY,
                &[("server.address", "10.4.2.17")],
                &[]
            )
        );
        assert_eq!(resolve_service_graph_peer("  ", &known), None);
        assert_eq!(resolve_service_graph_peer("127.0.0.1", &known), None);
    }

    #[test]
    fn a_host_is_read_out_of_an_address_as_node_read_it() {
        assert_eq!(
            normalize_host("https://user@API.Example.com:8443/v1/").as_deref(),
            Some("api.example.com")
        );
        assert_eq!(normalize_host("[::1]:5432").as_deref(), Some("::1"));
        assert_eq!(
            normalize_host("db.internal.").as_deref(),
            Some("db.internal")
        );
        assert_eq!(normalize_host("fe80::1").as_deref(), Some("fe80::1"));
        assert_eq!(normalize_host("  ").as_deref(), None);
        assert!(is_loopback_host("127.10.0.1"));
        assert!(is_loopback_host("app.localhost"));
        assert!(!is_loopback_host("10.0.0.1"));
    }

    #[test]
    fn figures_are_counted_as_node_counted_them() {
        assert_eq!(
            edge_metrics(
                Some(&json!("12")),
                Some(&json!("3")),
                Some(&json!("2500000"))
            ),
            EdgeMetrics {
                call_count: 12,
                error_count: 3,
                avg_duration_ms: 3
            }
        );
        // Never more errors than calls, nor a negative or malformed number.
        assert_eq!(
            edge_metrics(Some(&json!(2)), Some(&json!(9)), Some(&json!("-5"))),
            EdgeMetrics {
                call_count: 2,
                error_count: 2,
                avg_duration_ms: 0
            }
        );
        assert_eq!(
            edge_metrics(Some(&json!("x")), None, None),
            EdgeMetrics::default()
        );
    }

    #[test]
    fn one_source_merges_its_rows_and_the_first_source_wins() {
        let mut collector = EdgeCollector::default();
        let metrics = |calls, errors, avg| EdgeMetrics {
            call_count: calls,
            error_count: errors,
            avg_duration_ms: avg,
        };
        collector.add("a", "b", metrics(10, 1, 100));
        collector.add("a", "b", metrics(30, 2, 20));
        collector.add("a", "a", metrics(5, 0, 1));
        collector.add("", "b", metrics(5, 0, 1));
        let traced = collector.into_edges();
        assert_eq!(
            traced,
            [(("a".to_string(), "b".to_string()), metrics(40, 3, 40))]
        );
        let graphed = vec![
            (("a".to_string(), "b".to_string()), metrics(999, 0, 0)),
            (("a".to_string(), "c".to_string()), metrics(7, 0, 0)),
        ];
        assert_eq!(
            merge_sources(vec![traced, graphed]),
            [
                (("a".to_string(), "b".to_string()), metrics(40, 3, 40)),
                (("a".to_string(), "c".to_string()), metrics(7, 0, 0)),
            ]
        );
    }

    #[test]
    fn a_database_node_says_which_server_its_calls_reached() {
        let known = known();
        let target = |address: &str, port: &str| json!([address, port, "", "", "0", ""]);
        // One server, however many placements called it.
        let one = row(json!({
            "dbSystem": "postgresql", "dbNamespace": "orders", "serverAddress": "orders-db.example.com",
            "dbTargets": [target("orders-db.example.com", "5432"), target("ORDERS-DB.example.com", "5432")],
        }));
        assert_eq!(
            resolve_client_span_target(&one, &known),
            dependency(
                DATABASE_ENTITY,
                &[
                    ("db.system.name", "postgresql"),
                    ("server.address", "orders-db.example.com"),
                    ("db.namespace", "orders")
                ],
                &[
                    ("db.system.name", "postgresql"),
                    (
                        DATABASE_ENDPOINT_DESCRIPTIVE_ATTRIBUTE,
                        "orders-db.example.com:5432"
                    ),
                    (DATABASE_PORT_DESCRIPTIVE_ATTRIBUTE, "5432")
                ]
            )
        );
        // Two servers: ambiguous.
        let two = row(json!({
            "dbSystem": "postgresql", "serverAddress": "orders-db.example.com",
            "dbTargets": [target("orders-db.example.com", "5432"), target("orders-db.example.com", "5433")],
        }));
        let Some(DependencyTarget::Dependency(entity)) = resolve_client_span_target(&two, &known)
        else {
            unreachable!("a database node");
        };
        assert_eq!(
            entity
                .descriptive
                .get(DATABASE_PORT_DESCRIPTIVE_ATTRIBUTE)
                .map(String::as_str),
            Some("")
        );
        // A full list may have been cut short.
        let full: Vec<Value> = (0..MAX_DATABASE_TARGETS_PER_ROW)
            .map(|index| target(&format!("db-{index}.example.com"), "5432"))
            .collect();
        let cut = row(json!({"dbSystem": "postgresql", "dbTargets": full}));
        let Some(DependencyTarget::Dependency(entity)) = resolve_client_span_target(&cut, &known)
        else {
            unreachable!("a database node");
        };
        assert_eq!(
            entity
                .descriptive
                .get(DATABASE_ENDPOINT_DESCRIPTIVE_ATTRIBUTE)
                .map(String::as_str),
            Some("")
        );
        // Every call on a client's own socket: it called no database.
        let swapped = row(json!({
            "dbSystem": "redis", "serverAddress": "oneuptime-worker",
            "dbTargets": [target("oneuptime-worker", "46600")],
        }));
        assert_eq!(resolve_client_span_target(&swapped, &known), None);
    }

    #[test]
    fn two_sightings_of_a_node_keep_a_server_only_while_they_agree() {
        let map = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
                .collect::<BTreeMap<_, _>>()
        };
        let a = map(&[
            ("db.system.name", "postgresql"),
            (DATABASE_ENDPOINT_DESCRIPTIVE_ATTRIBUTE, "db:5432"),
            (DATABASE_PORT_DESCRIPTIVE_ATTRIBUTE, "5432"),
        ]);
        let b = map(&[
            (DATABASE_ENDPOINT_DESCRIPTIVE_ATTRIBUTE, "db:5433"),
            (DATABASE_PORT_DESCRIPTIVE_ATTRIBUTE, "5433"),
        ]);
        let merged = merge_descriptions(&a, &b);
        assert_eq!(
            merged
                .get(DATABASE_ENDPOINT_DESCRIPTIVE_ATTRIBUTE)
                .map(String::as_str),
            Some("")
        );
        assert_eq!(
            merged.get("db.system.name").map(String::as_str),
            Some("postgresql")
        );
        // One that names no server contradicts nothing.
        let none = map(&[("db.system.name", "postgresql")]);
        assert_eq!(merge_descriptions(&a, &none), a);
    }

    #[test]
    fn a_database_node_is_named_by_its_logical_database_and_server() {
        let node = |identifying: &[(&str, &str)], descriptive: &[(&str, &str)]| DependencyNode {
            entity_type: DATABASE_ENTITY,
            entity_key: "k".to_string(),
            identifying: identifying
                .iter()
                .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
                .collect(),
            descriptive: descriptive
                .iter()
                .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
                .collect(),
        };
        let orders = node(
            &[
                ("db.system.name", "postgresql"),
                ("server.address", "db.internal"),
                ("db.namespace", "orders"),
            ],
            &[("server.port", "5432")],
        );
        assert_eq!(display_name(&orders), "orders @ db.internal:5432");
        // A name this rule made before is renamed; one a person typed is not.
        assert_eq!(
            database_rename(&orders, "orders").as_deref(),
            Some("orders @ db.internal:5432")
        );
        assert_eq!(
            database_rename(&orders, "orders @ db.internal").as_deref(),
            Some("orders @ db.internal:5432")
        );
        assert_eq!(database_rename(&orders, "Orders DB"), None);
        let ipv6 = node(
            &[("db.system.name", "redis"), ("server.address", "fd00::1")],
            &[("server.port", "6379")],
        );
        assert_eq!(display_name(&ipv6), "[fd00::1]:6379");
        let engine = node(&[("db.system.name", "redis")], &[]);
        assert_eq!(display_name(&engine), "redis");
        let remote = DependencyNode {
            entity_type: REMOTE_SERVICE_ENTITY,
            ..node(
                &[
                    ("server.address", "api.stripe.com"),
                    ("peer.service", "stripe"),
                ],
                &[],
            )
        };
        assert_eq!(display_name(&remote), "stripe");
    }

    #[test]
    fn the_queries_read_what_node_read() {
        let window = DependencyWindow {
            project_id: "p'1".to_string(),
            start_sql: "toDateTime64('2026-12-18 10:00:00.000000000', 9)".to_string(),
            end_sql: "toDateTime64('2026-12-18 10:15:00.000000000', 9)".to_string(),
            max_entry_spans: MAX_ENTRY_SPANS,
            max_rows: MAX_ROWS_PER_SOURCE,
        };
        let traced = trace_linked_sql(&window);
        for part in [
            "kind IN ('SPAN_KIND_SERVER', 'SPAN_KIND_CONSUMER')",
            "GLOBAL INNER JOIN",
            "GLOBAL IN (SELECT traceId, parentSpanId",
            "- INTERVAL 5 MINUTE",
            "retentionDate >= now()",
            "projectId = 'p\\'1'",
            "assumeNotNull(primaryEntityType) = 'OpenTelemetry'",
            "countIf(callee.statusCode = 2)",
            "LIMIT 1000",
        ] {
            assert!(traced.contains(part), "{part} in {traced}");
        }
        let client = client_span_sql(&window);
        for part in [
            "kind IN ('SPAN_KIND_CLIENT', 'SPAN_KIND_PRODUCER')",
            "GLOBAL NOT IN",
            "attributes['service.peer.name']",
            "attributes['rpc.system.name']",
            "domain(attributes['url.full'])",
            "groupUniqArrayIf(16)",
            "GROUP BY callerServiceId, dbSystem, dbNamespace, messagingSystem, peerService, rpcSystem, rpcService, serverAddress, isHttp",
            "ORDER BY callCount DESC",
            "toUInt32OrZero(trimBoth(serverPort)) >= 32768",
        ] {
            assert!(client.contains(part), "{part} in {client}");
        }
        let graph = service_graph_sql(&window);
        for part in [
            "greatest(max(value) - min(value), 0)",
            "anyLast(aggregationTemporality) = 'Delta'",
            "sumIf(increase, metricName = 'traces_service_graph_request_failed_total') AS failedCount",
            "FROM MetricItemV3",
        ] {
            assert!(graph.contains(part), "{part} in {graph}");
        }
    }

    #[test]
    fn the_graph_keeps_the_nodes_its_edges_reference() {
        let project = "11111111-1111-4111-8111-111111111111";
        let checkout_id = "c0c0c0c0-0000-4000-8000-000000000001";
        let payments_id = "c0c0c0c0-0000-4000-8000-000000000002";
        let names: HashMap<String, String> = [
            (checkout_id.to_string(), "Checkout".to_string()),
            (payments_id.to_string(), "Payments".to_string()),
        ]
        .into();
        let keys: HashMap<String, String> = ["checkout", "payments"]
            .into_iter()
            .map(|name| (name.to_string(), key_for_service(project, name)))
            .collect();
        let rows = DependencyRows {
            traced: vec![TraceLinkedRow::of_json(&json!({
                "callerServiceId": checkout_id, "calleeServiceId": payments_id,
                "callCount": "4", "errorCount": "1", "avgDurationNano": "3000000",
            }))],
            client: vec![
                ClientSpanRow::of_json(&json!({
                    "callerServiceId": checkout_id, "dbSystem": "postgresql",
                    "serverAddress": "orders-db.example.com", "callCount": 9,
                })),
                // The same call the trace-linked source saw: never counted twice.
                ClientSpanRow::of_json(&json!({
                    "callerServiceId": checkout_id, "peerService": "payments", "callCount": 100,
                })),
            ],
            graph: vec![ServiceGraphRow::of_json(&json!({
                "client": "10.0.0.9", "server": "checkout", "requestCount": 5,
            }))],
        };
        let (edges, nodes) = dependency_graph(project, &rows, &keys, &names);
        let checkout = key_for_service(project, "Checkout");
        let payments = key_for_service(project, "Payments");
        assert!(edges.contains(&(
            (checkout.clone(), payments.clone()),
            EdgeMetrics {
                call_count: 4,
                error_count: 1,
                avg_duration_ms: 3
            }
        )));
        assert_eq!(edges.len(), 2, "{edges:?}");
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].entity_type, DATABASE_ENTITY);
        assert!(edges
            .iter()
            .any(|((from, to), _)| *from == checkout && *to == nodes[0].entity_key));
    }

    #[tokio::test]
    async fn display_name_rename_short_and_reconcile_nodes_cover_all_variants(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mk_node =
            |entity_type, key: &str, id: &[(&str, &str)], desc: &[(&str, &str)]| DependencyNode {
                entity_type,
                entity_key: key.to_string(),
                identifying: id
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
                descriptive: desc
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
            };

        // IPv4 + port, IPv6 + port, namespace-only, server-only, engine-only, fallback.
        let db_v4 = mk_node(
            DATABASE_ENTITY,
            "k1",
            &[
                ("db.namespace", "orders"),
                ("server.address", "10.0.0.5"),
                ("db.system.name", "postgresql"),
            ],
            &[("server.port", "5432")],
        );
        assert_eq!(display_name(&db_v4), "orders @ 10.0.0.5:5432");
        assert_eq!(
            database_rename(&db_v4, "orders").as_deref(),
            Some("orders @ 10.0.0.5:5432")
        );
        assert_eq!(
            database_rename(&db_v4, "orders @ 10.0.0.5").as_deref(),
            Some("orders @ 10.0.0.5:5432")
        );
        // Custom person-typed name is never overwritten.
        assert_eq!(database_rename(&db_v4, "Primary Billing DB"), None);

        let db_v6 = mk_node(
            DATABASE_ENTITY,
            "k2",
            &[("server.address", "2001:db8::1")],
            &[("server.port", "5432")],
        );
        assert_eq!(database_display_name(&db_v6, true), "[2001:db8::1]:5432");

        let db_ns_only = mk_node(DATABASE_ENTITY, "k3", &[("db.namespace", "analytics")], &[]);
        assert_eq!(database_display_name(&db_ns_only, true), "analytics");

        let db_sys_only = mk_node(DATABASE_ENTITY, "k4", &[("db.system.name", "redis")], &[]);
        assert_eq!(database_display_name(&db_sys_only, true), "redis");

        let remote_fallback = mk_node(
            REMOTE_SERVICE_ENTITY,
            "k5",
            &[("custom.long.name", "BillingAPI"), ("a.name", "short")],
            &[],
        );
        assert_eq!(display_name(&remote_fallback), "BillingAPI");
        assert_eq!(database_rename(&remote_fallback, ""), None);

        let remote_last = mk_node(REMOTE_SERVICE_ENTITY, "k6", &[("foo", "bar")], &[]);
        assert_eq!(fallback_display_name(&remote_last), "bar");
        let remote_empty = mk_node(REMOTE_SERVICE_ENTITY, "k7", &[], &[]);
        assert_eq!(fallback_display_name(&remote_empty), "k7");

        let over = "x".repeat(SHORT_TEXT_LENGTH + 20);
        assert_eq!(short(&over).len(), SHORT_TEXT_LENGTH);

        // Live PG reconcile_nodes: inserts new node, then updates existing legacy name & descriptive attrs.
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let now = Utc::now();
        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, 'Dep Test', $2, 1, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("dep-{}", project_id.simple()))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        // Seed legacy node with old displayName "orders" and empty descriptiveAttributes.
        let db_old = mk_node(
            DATABASE_ENTITY,
            "entity-db-v4",
            &[("db.namespace", "orders")],
            &[],
        );
        reconcile_nodes(&pool, project_id, &[db_old], now).await;

        let db_upgraded = mk_node(
            DATABASE_ENTITY,
            "entity-db-v4",
            &[
                ("db.namespace", "orders"),
                ("server.address", "10.0.0.5"),
                ("db.system.name", "postgresql"),
            ],
            &[("server.port", "5432")],
        );
        reconcile_nodes(&pool, project_id, &[db_upgraded], now).await;

        let name_after: Option<String> = sqlx::query_scalar(
            r#"SELECT "displayName" FROM "InventoryItem"
               WHERE "projectId" = $1 AND "entityKey" = 'entity-db-v4'"#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(name_after.as_deref(), Some("orders @ 10.0.0.5:5432"));
        assert!(service_names(&pool, project_id, &[]).await?.is_empty());

        // One OneUptime archived is back once it is called again, one a person archived is not.
        let called = [mk_node(DATABASE_ENTITY, "entity-db-v4", &[], &[])];
        for by_a_person in [false, true] {
            sqlx::query(
                r#"UPDATE "InventoryItem"
                   SET "isArchived" = TRUE, "archivedAt" = now(),
                       "autoArchivedAt" = CASE WHEN $1 THEN now() - interval '1 day' ELSE now() END
                   WHERE "entityKey" = 'entity-db-v4'"#,
            )
            .bind(by_a_person)
            .execute(&pool)
            .await?;
            reconcile_nodes(&pool, project_id, &called, now).await;
            let is_archived: bool = sqlx::query_scalar(
                r#"SELECT "isArchived" FROM "InventoryItem" WHERE "entityKey" = 'entity-db-v4'"#,
            )
            .fetch_one(&pool)
            .await?;
            assert_eq!(is_archived, by_a_person);
        }

        // Seed InventoryItem service entities (plain key, alt key, blank displayName) + Service rows
        // to exercise service_entity_keys and service_names!
        let plain_key = key_for_service(&project_id.to_string(), "checkout");
        let svc_id = Uuid::new_v4();
        let mut tx2 = pool.begin().await?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx2)
            .await?;
        sqlx::query(
            r#"INSERT INTO "InventoryItem" ("_id", "projectId", "entityType", "entityKey", "displayName", "version", "createdAt", "updatedAt")
               VALUES
                 ($1, $2, $3, 'custom-alt-key', 'Checkout', 1, NOW(), NOW()),
                 ($4, $2, $3, $5, 'Checkout', 1, NOW(), NOW()),
                 ($6, $2, $3, 'blank-name-key', '   ', 1, NOW(), NOW()),
                 ($7, $2, $3, '', 'EmptyKey', 1, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(SERVICE_ENTITY)
        .bind(Uuid::new_v4())
        .bind(&plain_key)
        .bind(Uuid::new_v4())
        .bind(Uuid::new_v4())
        .execute(&mut *tx2)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Checkout', 'checkout', 1, NOW(), NOW())"#,
        )
        .bind(svc_id)
        .bind(project_id)
        .execute(&mut *tx2)
        .await?;
        tx2.commit().await?;

        let keys = service_entity_keys(&pool, project_id).await?;
        assert_eq!(keys.get("checkout"), Some(&plain_key));
        assert!(!keys.contains_key("emptykey"));
        let names = service_names(&pool, project_id, &[svc_id]).await?;
        assert_eq!(names, vec![(svc_id.to_string(), "Checkout".to_string())]);
        Ok(())
    }

    /// `#21752`: service dependency reads run with `timeout_overflow_mode = 'throw'` so a
    /// timed-out project logs an error and counts as failed instead of silently producing
    /// empty dependencies.
    #[test]
    fn service_dependency_query_settings_throw_on_timeout() {
        let clause = query_settings();
        assert!(
            clause.contains("timeout_overflow_mode = 'throw'"),
            "{clause}"
        );
        assert!(
            !clause.contains("timeout_overflow_mode = 'break'"),
            "{clause}"
        );
    }
}
