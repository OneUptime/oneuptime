//! The ClickHouse dashboards of the Enterprise Admin Dashboard's OneUptime
//! Health (`ee/Server/AdminHealth/HealthDashboards.ts`): the cluster's
//! topology, queues, replicas, Keeper and tiered storage
//! (`getClickhouseDiagnostics`' `clusterHealth`), and the telemetry each
//! signal and each project sent in the last minute, hour and day
//! (`Common/Server/Utils/Telemetry/TelemetryIngestion.ts`).
//!
//! `connected` is whether ClickHouse answered a query; each probe after it
//! fails on its own and leaves its part as Node left it.

use crate::admin_health::{
    clip_chars, js_number, logged, put, scrub_secrets, to_iso_or_null, to_number_or_null,
};
use ou_db_ch::ClickHouseClient;
use regex_automata::meta::Regex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;
use uuid::Uuid;

/// The cluster OneUptime's tables are spread over when `CLICKHOUSE_CLUSTER_NAME` names none.
pub const DEFAULT_CLICKHOUSE_CLUSTER_NAME: &str = "oneuptime";
/// The projects each signal's by-project ingestion lists (`MAX_PROJECTS_PER_SIGNAL`).
pub const MAX_PROJECTS_PER_SIGNAL: usize = 500;
const QUERY_TIMEOUT_SECONDS: u64 = 10;
const MESSAGE_MAX_LENGTH: usize = 500;
/// ClickHouse answers UInt64's largest value for an object-storage disk's unbounded space.
const REMOTE_UNBOUNDED_SPACE_THRESHOLD: f64 = 1e18;

type Row = Map<String, Value>;

async fn rows(client: &ClickHouseClient, sql: &str) -> Result<Vec<Row>, String> {
    client
        .query_readonly_json_rows::<Row>(sql, QUERY_TIMEOUT_SECONDS)
        .await
        .map_err(|err| err.to_string())
}

async fn probe(client: &ClickHouseClient, sql: &str, what: &str) -> Option<Vec<Row>> {
    logged(rows(client, sql).await, what)
}

/// Whether ClickHouse answers a query (Node's `getClickhouseHealthSummary`).
pub async fn clickhouse_connected(client: &ClickHouseClient) -> bool {
    match rows(client, "SELECT 1 AS ok").await {
        Ok(_) => true,
        Err(err) => {
            tracing::error!("AdminHealth: failed to reach ClickHouse for health summary: {err}");
            false
        }
    }
}

fn literal(value: &str) -> String {
    value.replace('\'', "''")
}

fn text_of(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn number(row: &Row, field: &str) -> Value {
    row.get(field).map_or(Value::Null, to_number_or_null)
}

fn number_f64(row: &Row, field: &str) -> Option<f64> {
    number(row, field).as_f64()
}

fn message(row: &Row, field: &str) -> Value {
    match row.get(field) {
        Some(Value::String(text)) if !text.is_empty() => {
            json!(clip_chars(&scrub_secrets(text), MESSAGE_MAX_LENGTH))
        }
        _ => Value::Null,
    }
}

/// Node's `normalizeHostLabel`: a host's first DNS label, lower-cased, so a
/// shard's `host_name` meets the `hostName()` its storage is keyed by.
pub fn normalize_host_label(host: &str) -> String {
    host.split('.')
        .next()
        .filter(|label| !label.is_empty())
        .unwrap_or(host)
        .to_lowercase()
}

static URL_CREDENTIALS: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)([a-z][a-z0-9+.\-]*://)[^/@\s]+@").ok());

/// Node's `scrubClickhouseDiskPath`: a disk's path or endpoint without the
/// credentials an object-storage URL can carry.
pub fn scrub_disk_path(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let without_credentials = URL_CREDENTIALS.as_ref().map_or(raw.to_string(), |pattern| {
        let mut out = String::with_capacity(raw.len());
        let mut last = 0;
        let credentials = pattern
            .captures_iter(raw)
            .filter_map(|found| found.get_match().zip(found.get_group(1)));
        for (whole, scheme) in credentials {
            out.push_str(&raw[last..whole.start()]);
            out.push_str(&raw[scheme.start..scheme.end]);
            out.push_str("***REDACTED***@");
            last = whole.end();
        }
        out.push_str(&raw[last..]);
        out
    });
    scrub_secrets(&without_credentials)
}

/// Node's `classifyClickhouseDiskTier`: `cache`, `cold` (object storage) or `hot`.
pub fn classify_disk_tier(disk_name: &str, disk_type: &str) -> &'static str {
    let kind = disk_type.trim().to_lowercase();
    let name = disk_name.trim().to_lowercase();
    if kind.contains("cache") {
        return "cache";
    }
    if matches!(
        kind.as_str(),
        "s3" | "s3_plain"
            | "s3_plain_rewritable"
            | "object_storage"
            | "azure_blob_storage"
            | "gcs"
            | "hdfs"
            | "web"
    ) || kind.contains("s3")
        || kind.contains("object")
        || kind.contains("azure")
        || kind.contains("gcs")
    {
        return "cold";
    }
    if kind == "local" && name.contains("cache") {
        return "cache";
    }
    "hot"
}

fn space_bytes(value: Option<&Value>, tier: &str) -> Option<f64> {
    let parsed = value.map(to_number_or_null)?.as_f64()?;
    if parsed < 0.0
        || (tier == "cold" && (parsed == 0.0 || parsed >= REMOTE_UNBOUNDED_SPACE_THRESHOLD))
    {
        return None;
    }
    Some(parsed)
}

fn name_of(row: &Row, field: &str) -> Option<String> {
    row.get(field)
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

struct TieredDisk {
    host: String,
    name: String,
    tier: &'static str,
    free: Option<f64>,
    total: Option<f64>,
    bytes_on_disk: f64,
    json: Value,
}

/// Node's `buildClickhouseTieredStorageSummary`: each disk's tier, space and
/// parts, the storage policies, the hot and cold footprint and the warnings a
/// tiered (object storage) setup earns.
pub fn build_tiered_storage_summary(
    disk_rows: &[Row],
    policy_rows: &[Row],
    per_node_part_rows: &[Row],
    cluster_part_rows: &[Row],
) -> Value {
    let mut parts_by_host_disk: HashMap<String, (f64, f64)> = HashMap::new();
    for row in per_node_part_rows {
        let Some(disk_name) = name_of(row, "disk_name") else {
            continue;
        };
        let host = text_of(row.get("host"));
        let host = if host.is_empty() {
            "local".to_string()
        } else {
            host
        };
        let entry = parts_by_host_disk
            .entry(format!("{}::{disk_name}", normalize_host_label(&host)))
            .or_insert((0.0, 0.0));
        entry.0 += number_f64(row, "bytes_on_disk").unwrap_or(0.0);
        entry.1 += number_f64(row, "parts").unwrap_or(0.0);
    }

    let mut disks: Vec<TieredDisk> = Vec::new();
    let mut tier_by_disk: HashMap<String, &'static str> = HashMap::new();
    let mut seen_disks: HashSet<String> = HashSet::new();
    for row in disk_rows {
        let Some(name) = name_of(row, "name") else {
            continue;
        };
        let kind = name_of(row, "type").unwrap_or_else(|| "local".to_string());
        let host = name_of(row, "host").unwrap_or_else(|| "local".to_string());
        let tier = classify_disk_tier(&name, &kind);
        let (bytes_on_disk, parts) = parts_by_host_disk
            .get(&format!("{}::{name}", normalize_host_label(&host)))
            .copied()
            .unwrap_or((0.0, 0.0));
        seen_disks.insert(name.clone());
        tier_by_disk.entry(name.clone()).or_insert(tier);
        let cache_path = row
            .get("cache_path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(scrub_disk_path);
        let free = space_bytes(row.get("free_space"), tier);
        let total = space_bytes(row.get("total_space"), tier);
        disks.push(TieredDisk {
            json: json!({
                "host": host,
                "name": name,
                "type": kind,
                "tier": tier,
                "path": scrub_disk_path(&text_of(row.get("path"))),
                "cachePath": cache_path,
                "bytesOnDisk": js_number(bytes_on_disk),
                "activeParts": js_number(parts),
                "freeInBytes": free.map_or(Value::Null, js_number),
                "totalInBytes": total.map_or(Value::Null, js_number),
                "keepFreeInBytes": number(row, "keep_free_space"),
            }),
            host,
            name,
            tier,
            free,
            total,
            bytes_on_disk,
        });
    }

    let mut policies: Vec<(String, Vec<String>, Option<f64>, Value)> = Vec::new();
    let mut policies_seen: HashSet<String> = HashSet::new();
    for row in policy_rows {
        let Some(policy_name) = name_of(row, "policy_name") else {
            continue;
        };
        let volume_name = text_of(row.get("volume_name"));
        if !policies_seen.insert(format!("{policy_name}::{volume_name}")) {
            continue;
        }
        let policy_disks: Vec<String> = match row.get("disks") {
            Some(Value::Array(items)) => items.iter().map(|item| text_of(Some(item))).collect(),
            Some(Value::String(text)) => text
                .split(',')
                .map(str::trim)
                .filter(|disk| !disk.is_empty())
                .map(str::to_string)
                .collect(),
            _ => Vec::new(),
        };
        let move_factor = number_f64(row, "move_factor");
        policies.push((
            policy_name.clone(),
            policy_disks.clone(),
            move_factor,
            json!({
                "policyName": policy_name,
                "volumeName": volume_name,
                "volumePriority": number(row, "volume_priority"),
                "disks": policy_disks,
                "moveFactor": move_factor.map_or(Value::Null, js_number),
            }),
        ));
    }

    let has_object_storage = disks.iter().any(|disk| disk.tier == "cold");
    let mut hot_bytes = 0.0;
    let mut cold_bytes = 0.0;
    let cluster_rows: Vec<&Row> = cluster_part_rows
        .iter()
        .filter(|row| name_of(row, "disk_name").is_some())
        .collect();
    if cluster_rows.is_empty() {
        for disk in &disks {
            match disk.tier {
                "cold" => cold_bytes += disk.bytes_on_disk,
                "hot" => hot_bytes += disk.bytes_on_disk,
                _ => {}
            }
        }
    } else {
        for row in cluster_rows {
            let bytes = number_f64(row, "bytes_on_disk").unwrap_or(0.0);
            let tier = name_of(row, "disk_name")
                .and_then(|disk| tier_by_disk.get(&disk).copied())
                .unwrap_or("hot");
            match tier {
                "cold" => cold_bytes += bytes,
                "hot" => hot_bytes += bytes,
                _ => {}
            }
        }
    }

    let mut cache_used = 0.0;
    let mut cache_total = 0.0;
    let mut has_cache_metrics = false;
    for disk in &disks {
        if let (Some(total), Some(free)) = (disk.total, disk.free) {
            if disk.tier == "cache" && total > 0.0 {
                has_cache_metrics = true;
                cache_total += total;
                cache_used += (total - free).max(0.0);
            }
        }
    }

    let mut warnings: Vec<Value> = Vec::new();
    if has_object_storage {
        let mut move_factor_by_hot_disk: BTreeMap<String, f64> = BTreeMap::new();
        for (policy_name, policy_disks, move_factor, _) in &policies {
            for disk_name in policy_disks {
                if !seen_disks.contains(disk_name) {
                    warnings.push(json!({
                        "code": "cold-disk-unavailable",
                        "diskName": disk_name,
                        "host": "cluster",
                        "message": format!(
                            "Storage policy \"{policy_name}\" references disk \"{disk_name}\", which is not reported in system.disks."
                        ),
                    }));
                } else if let Some(factor) = move_factor
                    .filter(|factor| *factor > 0.0 && *factor < 1.0)
                    .filter(|_| tier_by_disk.get(disk_name) == Some(&"hot"))
                {
                    let previous = move_factor_by_hot_disk
                        .get(disk_name)
                        .copied()
                        .unwrap_or(0.0);
                    move_factor_by_hot_disk.insert(disk_name.clone(), previous.max(factor));
                }
            }
        }
        for disk in &disks {
            let (Some(total), Some(free)) = (disk.total, disk.free) else {
                continue;
            };
            if disk.tier != "hot" || total <= 0.0 {
                continue;
            }
            let threshold = move_factor_by_hot_disk
                .get(&disk.name)
                .copied()
                .unwrap_or(0.15);
            let free_ratio = free / total;
            if free_ratio <= threshold {
                warnings.push(json!({
                    "code": "hot-disk-near-move-threshold",
                    "diskName": disk.name,
                    "host": disk.host,
                    "message": format!(
                        "Hot disk \"{}\" on {} has {}% free space (move threshold {}%).",
                        disk.name,
                        disk.host,
                        (free_ratio * 100.0).round(),
                        (threshold * 100.0).round()
                    ),
                }));
            }
        }
    }

    json!({
        "hasObjectStorage": has_object_storage,
        "hotBytesInBytes": js_number(hot_bytes),
        "coldBytesInBytes": js_number(cold_bytes),
        "cacheUsedInBytes": if has_cache_metrics { js_number(cache_used) } else { Value::Null },
        "cacheTotalInBytes": if has_cache_metrics { js_number(cache_total) } else { Value::Null },
        "disks": disks.into_iter().map(|disk| disk.json).collect::<Vec<_>>(),
        "policies": policies.into_iter().map(|policy| policy.3).collect::<Vec<_>>(),
        "warnings": warnings,
    })
}

async fn first_answer(client: &ClickHouseClient, queries: &[String]) -> Vec<Row> {
    for query in queries {
        if let Ok(found) = rows(client, query).await {
            return found;
        }
    }
    Vec::new()
}

/// Node's `getClickhouseTieredStorage`: the disks (every replica's, else this
/// node's), the storage policies and the parts on each disk.
pub async fn tiered_storage(client: &ClickHouseClient, cluster: &str, database: &str) -> Value {
    let cluster = literal(cluster);
    let database = literal(database);
    let disk_rows = first_answer(
        client,
        &[
            format!("SELECT hostName() AS host, name, path, free_space, total_space, keep_free_space, type, cache_path FROM clusterAllReplicas('{cluster}', system.disks) ORDER BY host ASC, name ASC"),
            format!("SELECT hostName() AS host, name, path, free_space, total_space, keep_free_space, type FROM clusterAllReplicas('{cluster}', system.disks) ORDER BY host ASC, name ASC"),
            "SELECT hostName() AS host, name, path, free_space, total_space, keep_free_space, type, cache_path FROM system.disks ORDER BY name ASC".to_string(),
            "SELECT hostName() AS host, name, path, free_space, total_space, keep_free_space, type FROM system.disks ORDER BY name ASC".to_string(),
        ],
    )
    .await;
    let policy_rows = probe(
        client,
        "SELECT policy_name, volume_name, volume_priority, disks, move_factor FROM system.storage_policies ORDER BY policy_name ASC, volume_priority ASC",
        "system.storage_policies",
    )
    .await
    .unwrap_or_default();
    let per_node_part_rows = first_answer(
        client,
        &[
            format!("SELECT hostName() AS host, disk_name, sum(bytes_on_disk) AS bytes_on_disk, count() AS parts FROM clusterAllReplicas('{cluster}', system.parts) WHERE active AND database = '{database}' GROUP BY host, disk_name"),
            format!("SELECT hostName() AS host, disk_name, sum(bytes_on_disk) AS bytes_on_disk, count() AS parts FROM system.parts WHERE active AND database = '{database}' GROUP BY host, disk_name"),
        ],
    )
    .await;
    let cluster_part_rows = probe(
        client,
        &format!("SELECT disk_name, sum(bytes_on_disk) AS bytes_on_disk FROM cluster('{cluster}', system.parts) WHERE active AND database = '{database}' GROUP BY disk_name"),
        "per-shard ClickHouse disk bytes",
    )
    .await
    .unwrap_or_default();
    build_tiered_storage_summary(
        &disk_rows,
        &policy_rows,
        &per_node_part_rows,
        &cluster_part_rows,
    )
}

fn empty_cluster_health(cluster_name: Value) -> Value {
    json!({
        "connected": false,
        "clusterName": cluster_name,
        "clusters": [],
        "distributedDdlQueue": { "unfinished": null, "byStatus": [], "items": [] },
        "distributedInsertQueue": { "tables": [], "items": [] },
        "unhealthyReplicas": [],
        "replicationQueue": [],
        "keeperConnection": [],
        "tieredStorage": {
            "hasObjectStorage": false,
            "hotBytesInBytes": 0,
            "coldBytesInBytes": 0,
            "cacheUsedInBytes": null,
            "cacheTotalInBytes": null,
            "disks": [],
            "policies": [],
            "warnings": [],
        },
    })
}

/// How a column of a ClickHouse row is answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cell {
    /// Its text (`""` for none).
    Text,
    /// A number, or `null` (Node's `toNumberOrNull`).
    Number,
    /// A message: credentials taken out, cut at 500 characters, `null` for none.
    Message,
    /// A time as ISO text, `null` for none or ClickHouse's zero time.
    Time,
}

/// `row` answered as `fields` (`(key, column, cell)`) name and read them.
pub fn project_row(row: &Row, fields: &[(&str, &str, Cell)]) -> Value {
    let mut out = Map::new();
    for (key, column, cell) in fields {
        let value = match cell {
            Cell::Text => json!(text_of(row.get(*column))),
            Cell::Number => number(row, column),
            Cell::Message => message(row, column),
            Cell::Time => row.get(*column).map_or(Value::Null, to_iso_or_null),
        };
        out.insert((*key).to_string(), value);
    }
    Value::Object(out)
}

/// Each of `rows` answered as [`project_row`] answers one.
pub fn project_rows(rows: &[Row], fields: &[(&str, &str, Cell)]) -> Value {
    Value::Array(rows.iter().map(|row| project_row(row, fields)).collect())
}

const CLUSTER_FIELDS: &[(&str, &str, Cell)] = &[
    ("shardNum", "shard_num", Cell::Number),
    ("replicaNum", "replica_num", Cell::Number),
    ("hostName", "host_name", Cell::Text),
    ("errorsCount", "errors_count", Cell::Number),
    ("slowdownsCount", "slowdowns_count", Cell::Number),
    (
        "estimatedRecoveryTime",
        "estimated_recovery_time",
        Cell::Number,
    ),
];

const DDL_STATUS_FIELDS: &[(&str, &str, Cell)] = &[
    ("host", "host", Cell::Text),
    ("status", "status", Cell::Text),
    ("count", "n", Cell::Number),
];

const DDL_ITEM_FIELDS: &[(&str, &str, Cell)] = &[
    ("entry", "entry", Cell::Text),
    ("host", "host", Cell::Text),
    ("status", "status", Cell::Text),
    ("exceptionCode", "exception_code", Cell::Number),
    ("exceptionText", "exception_text", Cell::Message),
    ("queryDurationMs", "query_duration_ms", Cell::Number),
];

const INSERT_TABLE_FIELDS: &[(&str, &str, Cell)] = &[
    ("database", "database", Cell::Text),
    ("table", "table", Cell::Text),
    ("queueRows", "queue_rows", Cell::Number),
    ("pendingFiles", "pending_files", Cell::Number),
    ("pendingBytes", "pending_bytes", Cell::Number),
    ("maxErrorCount", "max_error_count", Cell::Number),
    ("lastExceptionTime", "last_exception_time", Cell::Time),
];

const INSERT_ITEM_FIELDS: &[(&str, &str, Cell)] = &[
    ("database", "database", Cell::Text),
    ("table", "table", Cell::Text),
    ("dataPath", "data_path", Cell::Text),
    ("isBlocked", "is_blocked", Cell::Number),
    ("errorCount", "error_count", Cell::Number),
    ("lastException", "last_exception", Cell::Message),
    ("lastExceptionTime", "last_exception_time", Cell::Time),
    ("dataFiles", "data_files", Cell::Number),
    ("dataCompressedBytes", "data_compressed_bytes", Cell::Number),
];

const UNHEALTHY_REPLICA_FIELDS: &[(&str, &str, Cell)] = &[
    ("database", "database", Cell::Text),
    ("table", "table", Cell::Text),
    ("isReadonly", "is_readonly", Cell::Number),
    ("isSessionExpired", "is_session_expired", Cell::Number),
    ("absoluteDelay", "absolute_delay", Cell::Number),
    ("queueSize", "queue_size", Cell::Number),
    ("totalReplicas", "total_replicas", Cell::Number),
    ("activeReplicas", "active_replicas", Cell::Number),
];

const REPLICATION_QUEUE_FIELDS: &[(&str, &str, Cell)] = &[
    ("database", "database", Cell::Text),
    ("table", "table", Cell::Text),
    ("count", "n", Cell::Number),
    ("maxTries", "max_tries", Cell::Number),
    ("maxPostponed", "max_postponed", Cell::Number),
];

const KEEPER_CONNECTION_FIELDS: &[(&str, &str, Cell)] = &[
    ("name", "name", Cell::Text),
    ("host", "host", Cell::Text),
    ("isExpired", "is_expired", Cell::Number),
    (
        "sessionUptimeSeconds",
        "session_uptime_elapsed_seconds",
        Cell::Number,
    ),
    ("keeperApiVersion", "keeper_api_version", Cell::Number),
];

/// Each host's data and disk headroom, by its first DNS label: from the
/// active parts' size per host and the disks' space per host.
pub fn host_storage(
    data_rows: &[Row],
    disk_rows: &[Row],
) -> HashMap<String, (Value, Value, Value)> {
    let mut by_host: HashMap<String, (Value, Value, Value)> = HashMap::new();
    for row in data_rows {
        let host = normalize_host_label(&text_of(row.get("host")));
        by_host
            .entry(host)
            .or_insert((Value::Null, Value::Null, Value::Null))
            .0 = number(row, "data_bytes");
    }
    for row in disk_rows {
        let host = normalize_host_label(&text_of(row.get("host")));
        let entry = by_host
            .entry(host)
            .or_insert((Value::Null, Value::Null, Value::Null));
        entry.1 = number(row, "free");
        entry.2 = number(row, "total");
    }
    by_host
}

/// The shards and replicas of `system.clusters`, each with its host's data
/// and disk headroom.
pub fn clusters_json(rows: &[Row], storage: &HashMap<String, (Value, Value, Value)>) -> Value {
    let mut clusters = Vec::with_capacity(rows.len());
    for row in rows {
        let mut entry = project_row(row, CLUSTER_FIELDS);
        let host = normalize_host_label(&text_of(row.get("host_name")));
        let (data, free, total) = storage.get(&host).cloned().unwrap_or_default();
        entry["dataSizeInBytes"] = data;
        entry["diskFreeInBytes"] = free;
        entry["diskTotalInBytes"] = total;
        clusters.push(entry);
    }
    Value::Array(clusters)
}

/// The unfinished distributed DDL: how many, per host and status, and the
/// entries; `None` when either of its probes found nothing.
pub fn ddl_queue_json(by_status: Option<Vec<Row>>, items: Option<Vec<Row>>) -> Option<Value> {
    let (by_status, items) = by_status.zip(items)?;
    let unfinished: f64 = by_status
        .iter()
        .filter_map(|row| number_f64(row, "n"))
        .sum();
    Some(json!({
        "unfinished": js_number(unfinished),
        "byStatus": project_rows(&by_status, DDL_STATUS_FIELDS),
        "items": project_rows(&items, DDL_ITEM_FIELDS),
    }))
}

/// The distributed INSERTs waiting to be sent, per table and per batch;
/// `None` when either of its probes found nothing.
pub fn insert_queue_json(tables: Option<Vec<Row>>, items: Option<Vec<Row>>) -> Option<Value> {
    let (tables, items) = tables.zip(items)?;
    Some(json!({
        "tables": project_rows(&tables, INSERT_TABLE_FIELDS),
        "items": project_rows(&items, INSERT_ITEM_FIELDS),
    }))
}

/// The replicas that are read-only, expired, short of replicas or behind.
pub fn unhealthy_replicas_json(rows: Vec<Row>) -> Value {
    project_rows(&rows, UNHEALTHY_REPLICA_FIELDS)
}

/// The replication queue, per table.
pub fn replication_queue_json(rows: Vec<Row>) -> Value {
    project_rows(&rows, REPLICATION_QUEUE_FIELDS)
}

/// The Keeper (ZooKeeper) connections.
pub fn keeper_connection_json(rows: Vec<Row>) -> Value {
    project_rows(&rows, KEEPER_CONNECTION_FIELDS)
}

/// Node's `/clickhouse-cluster`: `{ connected, ...clusterHealth }` - the
/// shards and replicas with each host's data and disk headroom, the
/// distributed DDL and INSERT queues, the unhealthy replicas, the replication
/// queue, the Keeper connection and the tiered storage.
pub async fn clickhouse_cluster_health(
    client: &ClickHouseClient,
    cluster_name: &str,
    database: &str,
) -> Value {
    if !clickhouse_connected(client).await {
        return empty_cluster_health(Value::Null);
    }
    let mut result = empty_cluster_health(json!(cluster_name));
    result["connected"] = json!(true);
    let cluster = literal(cluster_name);

    let data_rows = probe(
        client,
        &format!("SELECT hostName() AS host, sum(bytes_on_disk) AS data_bytes FROM clusterAllReplicas('{cluster}', system.parts) WHERE active GROUP BY host"),
        "per-node ClickHouse data size",
    )
    .await
    .unwrap_or_default();
    let disk_rows = probe(
        client,
        &format!("SELECT hostName() AS host, sum(free_space) AS free, sum(total_space) AS total FROM clusterAllReplicas('{cluster}', system.disks) GROUP BY host"),
        "per-node ClickHouse disk capacity",
    )
    .await
    .unwrap_or_default();
    let storage = host_storage(&data_rows, &disk_rows);
    let clusters = probe(
        client,
        &format!("SELECT shard_num, replica_num, host_name, errors_count, slowdowns_count, estimated_recovery_time FROM system.clusters WHERE cluster = '{cluster}' ORDER BY shard_num ASC, replica_num ASC"),
        "system.clusters",
    )
    .await;
    put(
        &mut result,
        "clusters",
        clusters.map(|found| clusters_json(&found, &storage)),
    );

    let by_status = probe(
        client,
        "SELECT host, status, count() AS n FROM system.distributed_ddl_queue WHERE status != 'Finished' GROUP BY host, status ORDER BY host ASC",
        "system.distributed_ddl_queue",
    )
    .await;
    let ddl_items = probe(
        client,
        "SELECT entry, host, status, exception_code, exception_text, query_duration_ms FROM system.distributed_ddl_queue WHERE status != 'Finished' ORDER BY entry ASC LIMIT 50",
        "system.distributed_ddl_queue",
    )
    .await;
    put(
        &mut result,
        "distributedDdlQueue",
        ddl_queue_json(by_status, ddl_items),
    );

    let insert_tables = probe(
        client,
        "SELECT database, table, count() AS queue_rows, sum(data_files) AS pending_files, sum(data_compressed_bytes) AS pending_bytes, max(error_count) AS max_error_count, toString(max(last_exception_time)) AS last_exception_time FROM system.distribution_queue GROUP BY database, table ORDER BY pending_files DESC, pending_bytes DESC LIMIT 50",
        "system.distribution_queue",
    )
    .await;
    let insert_items = probe(
        client,
        "SELECT database, table, data_path, is_blocked, error_count, substring(last_exception, 1, 1000) AS last_exception, toString(last_exception_time) AS last_exception_time, data_files, data_compressed_bytes FROM system.distribution_queue ORDER BY data_files DESC, data_compressed_bytes DESC LIMIT 50",
        "system.distribution_queue",
    )
    .await;
    put(
        &mut result,
        "distributedInsertQueue",
        insert_queue_json(insert_tables, insert_items),
    );

    let replicas = probe(
        client,
        "SELECT database, table, is_readonly, is_session_expired, absolute_delay, queue_size, total_replicas, active_replicas FROM system.replicas WHERE is_readonly OR is_session_expired OR active_replicas < total_replicas OR absolute_delay > 60 ORDER BY absolute_delay DESC LIMIT 50",
        "system.replicas",
    )
    .await;
    put(
        &mut result,
        "unhealthyReplicas",
        replicas.map(unhealthy_replicas_json),
    );
    let replication_queue = probe(
        client,
        "SELECT database, table, count() AS n, max(num_tries) AS max_tries, max(num_postponed) AS max_postponed FROM system.replication_queue GROUP BY database, table ORDER BY n DESC LIMIT 20",
        "system.replication_queue",
    )
    .await;
    put(
        &mut result,
        "replicationQueue",
        replication_queue.map(replication_queue_json),
    );
    let keeper = probe(
        client,
        "SELECT name, host, is_expired, session_uptime_elapsed_seconds, keeper_api_version FROM system.zookeeper_connection",
        "system.zookeeper_connection",
    )
    .await;
    put(
        &mut result,
        "keeperConnection",
        keeper.map(keeper_connection_json),
    );

    result["tieredStorage"] = tiered_storage(client, cluster_name, database).await;
    result
}

/// A telemetry signal, the table it is stored in and the column that times it
/// (`TELEMETRY_INGESTION_SIGNALS`).
pub const TELEMETRY_INGESTION_SIGNALS: [(&str, &str, &str); 3] = [
    ("Logs", "LogItemV3", "time"),
    ("Metrics", "MetricItemV3", "time"),
    ("Traces", "SpanItemV3", "startTime"),
];

fn quote_identifier(value: &str) -> String {
    format!("`{}`", value.replace('`', "``"))
}

fn counts_select(time_column: &str) -> String {
    let column = quote_identifier(time_column);
    format!(
        "countIf({column} >= now() - INTERVAL 1 MINUTE) AS last_minute, countIf({column} >= now() - INTERVAL 1 HOUR) AS last_hour, count() AS last_day"
    )
}

fn window(time_column: &str) -> String {
    let column = quote_identifier(time_column);
    format!("{column} >= now() - INTERVAL 1 DAY AND {column} <= now()")
}

/// Node's `toCountOrNull`: a count, `null` for none or one that is no number.
pub fn to_count_or_null(value: Option<&Value>) -> Value {
    match value {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(text)) if text.is_empty() => Value::Null,
        Some(other) => to_number_or_null(other),
    }
}

/// A storage table's uncompressed size from a `system.parts` row.
pub fn table_size(row: &Row) -> (String, Value) {
    (
        text_of(row.get("table")),
        to_count_or_null(row.get("uncompressed_bytes")),
    )
}

/// One signal's entry of `/clickhouse-telemetry-ingestion`: its counts when
/// its query answered (`counts`), else `available: false` and no counts.
pub fn ingestion_entry(
    telemetry_type: &str,
    table: &str,
    uncompressed_bytes: Value,
    counts: Option<Vec<Row>>,
) -> Value {
    let available = counts.is_some();
    let row = counts
        .and_then(|rows| rows.into_iter().next())
        .unwrap_or_default();
    json!({
        "telemetryType": telemetry_type,
        "table": table,
        "lastMinute": to_count_or_null(row.get("last_minute")),
        "lastHour": to_count_or_null(row.get("last_hour")),
        "lastDay": to_count_or_null(row.get("last_day")),
        "uncompressedBytes": uncompressed_bytes,
        "available": available,
    })
}

/// Node's `getTelemetryIngestionBySignal`: each signal's rows of the last
/// minute, hour and day, and its table's uncompressed size across the cluster.
pub async fn telemetry_ingestion_by_signal(
    client: &ClickHouseClient,
    cluster_name: &str,
    database: &str,
) -> Value {
    if !clickhouse_connected(client).await {
        return json!({ "connected": false, "tables": [] });
    }
    let storage_tables = TELEMETRY_INGESTION_SIGNALS
        .iter()
        .map(|(_, table, _)| format!("'{}'", literal(&format!("{table}Local"))))
        .collect::<Vec<_>>()
        .join(", ");
    let sizes_sql = format!(
        "SELECT table, sum(data_uncompressed_bytes) AS uncompressed_bytes FROM cluster('{}', system.parts) WHERE active AND database = '{}' AND table IN ({storage_tables}) GROUP BY table",
        literal(cluster_name),
        literal(database)
    );
    let sizes: HashMap<String, Value> = probe(client, &sizes_sql, "telemetry uncompressed size")
        .await
        .unwrap_or_default()
        .iter()
        .map(table_size)
        .collect();
    let mut tables = Vec::new();
    for (telemetry_type, table, time_column) in TELEMETRY_INGESTION_SIGNALS {
        let sql = format!(
            "SELECT {} FROM {}.{} WHERE {}",
            counts_select(time_column),
            quote_identifier(database),
            quote_identifier(table),
            window(time_column)
        );
        let counts = probe(client, &sql, &format!("telemetry ingestion for {table}")).await;
        let size = sizes
            .get(&format!("{table}Local"))
            .cloned()
            .unwrap_or(Value::Null);
        tables.push(ingestion_entry(telemetry_type, table, size, counts));
    }
    json!({ "connected": true, "tables": tables })
}

fn sum_counts_or_null(values: &[Value]) -> Value {
    let known: Vec<f64> = values.iter().filter_map(Value::as_f64).collect();
    if known.is_empty() {
        return Value::Null;
    }
    js_number(known.iter().sum())
}

/// What one signal's by-project query answered.
#[derive(Debug)]
pub struct SignalProjectRows {
    /// `Logs`, `Metrics` or `Traces`.
    pub telemetry_type: &'static str,
    /// Whether its query answered.
    pub available: bool,
    /// Whether it answered as many projects as it may.
    pub truncated: bool,
    /// `(projectId, lastMinute, lastHour, lastDay)` per project.
    pub rows: Vec<(String, Value, Value, Value)>,
}

/// One project's counts from a by-project row.
pub fn project_counts(row: &Row) -> (String, Value, Value, Value) {
    (
        text_of(row.get("project_id")),
        to_count_or_null(row.get("last_minute")),
        to_count_or_null(row.get("last_hour")),
        to_count_or_null(row.get("last_day")),
    )
}

/// One signal's by-project answer: its rows when its query answered.
pub fn signal_project_rows(
    telemetry_type: &'static str,
    found: Option<Vec<Row>>,
) -> SignalProjectRows {
    let rows: Vec<(String, Value, Value, Value)> = found
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(project_counts)
        .collect();
    SignalProjectRows {
        telemetry_type,
        available: found.is_some(),
        truncated: rows.len() >= MAX_PROJECTS_PER_SIGNAL,
        rows,
    }
}

/// Node's `mergeProjectIngestionRows`: each project's counts per signal and
/// in all, busiest first.
pub fn merge_project_ingestion_rows(signal_results: &[SignalProjectRows]) -> Vec<Value> {
    let mut by_project: BTreeMap<String, HashMap<&str, (Value, Value, Value)>> = BTreeMap::new();
    for signal in signal_results.iter().filter(|signal| signal.available) {
        for (project_id, minute, hour, day) in &signal.rows {
            by_project.entry(project_id.clone()).or_default().insert(
                signal.telemetry_type,
                (minute.clone(), hour.clone(), day.clone()),
            );
        }
    }
    let mut projects: Vec<Value> = by_project
        .into_iter()
        .map(|(project_id, counts)| {
            let signals: Vec<Value> = signal_results
                .iter()
                .map(|signal| {
                    let (minute, hour, day) = if signal.available {
                        counts.get(signal.telemetry_type).cloned().unwrap_or((
                            json!(0),
                            json!(0),
                            json!(0),
                        ))
                    } else {
                        (Value::Null, Value::Null, Value::Null)
                    };
                    json!({
                        "telemetryType": signal.telemetry_type,
                        "lastMinute": minute,
                        "lastHour": hour,
                        "lastDay": day,
                    })
                })
                .collect();
            let total = |field: &str| {
                sum_counts_or_null(
                    &signals
                        .iter()
                        .map(|signal| signal[field].clone())
                        .collect::<Vec<_>>(),
                )
            };
            json!({
                "projectId": project_id,
                "projectName": null,
                "lastMinute": total("lastMinute"),
                "lastHour": total("lastHour"),
                "lastDay": total("lastDay"),
                "signals": signals,
            })
        })
        .collect();
    projects.sort_by(|left, right| {
        let left_day = left["lastDay"].as_f64().unwrap_or(0.0);
        let right_day = right["lastDay"].as_f64().unwrap_or(0.0);
        right_day
            .total_cmp(&left_day)
            .then_with(|| text_of(left.get("projectId")).cmp(&text_of(right.get("projectId"))))
    });
    projects
}

/// The names of the projects `project_ids` names, from PostgreSQL's `Project`.
pub async fn project_names(pool: &PgPool, project_ids: &[String]) -> HashMap<String, String> {
    let ids: Vec<Uuid> = project_ids
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    sqlx::query_as::<_, (Uuid, Option<String>)>(
        r#"SELECT "_id", "name" FROM "Project" WHERE "_id" = ANY($1)"#,
    )
    .bind(&ids)
    .fetch_all(pool)
    .await
    .inspect_err(|err| tracing::error!("AdminHealth: telemetry project names unreadable: {err}"))
    .unwrap_or_default()
    .into_iter()
    .filter_map(|(id, name)| {
        name.filter(|name| !name.is_empty())
            .map(|name| (id.to_string(), name))
    })
    .collect()
}

/// Node's `/clickhouse-telemetry-ingestion-by-project`: each project's rows of
/// each signal in the last minute, hour and day (at most 500 projects a
/// signal), named from PostgreSQL's `Project` table.
pub async fn telemetry_ingestion_by_project(
    client: &ClickHouseClient,
    pool: &PgPool,
    database: &str,
) -> Value {
    let mut result = json!({
        "connected": false,
        "truncated": false,
        "maxProjectsPerSignal": MAX_PROJECTS_PER_SIGNAL,
        "signals": [],
        "projects": [],
    });
    if !clickhouse_connected(client).await {
        return result;
    }
    let mut signal_results = Vec::new();
    for (telemetry_type, table, time_column) in TELEMETRY_INGESTION_SIGNALS {
        let sql = format!(
            "SELECT projectId AS project_id, {} FROM {}.{} WHERE {} GROUP BY projectId ORDER BY last_day DESC, project_id ASC LIMIT {MAX_PROJECTS_PER_SIGNAL}",
            counts_select(time_column),
            quote_identifier(database),
            quote_identifier(table),
            window(time_column)
        );
        let found = probe(
            client,
            &sql,
            &format!("per-project telemetry ingestion for {table}"),
        )
        .await;
        signal_results.push(signal_project_rows(telemetry_type, found));
    }
    let mut projects = merge_project_ingestion_rows(&signal_results);
    let ids: Vec<String> = projects
        .iter()
        .map(|project| text_of(project.get("projectId")))
        .collect();
    let names = project_names(pool, &ids).await;
    for project in &mut projects {
        let id = text_of(project.get("projectId"));
        project["projectName"] = names.get(&id).map_or(Value::Null, |name| json!(name));
    }
    result["connected"] = json!(true);
    result["truncated"] = json!(signal_results.iter().any(|signal| signal.truncated));
    result["signals"] = signal_results
        .iter()
        .map(|signal| {
            json!({
                "telemetryType": signal.telemetry_type,
                "available": signal.available,
                "truncated": signal.truncated,
            })
        })
        .collect();
    result["projects"] = Value::Array(projects);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(value: Value) -> Row {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn cells_are_read_as_node_reads_them() {
        assert_eq!(literal("it's"), "it''s");
        assert_eq!(text_of(Some(&json!("a"))), "a");
        assert_eq!(text_of(Some(&Value::Null)), "");
        assert_eq!(text_of(None), "");
        assert_eq!(text_of(Some(&json!(5))), "5");
        let sample = row(json!({ "n": "12", "msg": "x".repeat(600), "empty": "", "num": 3 }));
        assert_eq!(number(&sample, "n"), json!(12));
        assert_eq!(number(&sample, "missing"), Value::Null);
        assert_eq!(number_f64(&sample, "num"), Some(3.0));
        assert_eq!(message(&sample, "msg").as_str().map(str::len), Some(500));
        assert_eq!(message(&sample, "empty"), Value::Null);
        assert_eq!(message(&sample, "num"), Value::Null);
        assert_eq!(normalize_host_label("Node-1.Example.com"), "node-1");
        assert_eq!(normalize_host_label(".x"), ".x");
        assert_eq!(to_count_or_null(None), Value::Null);
        assert_eq!(to_count_or_null(Some(&Value::Null)), Value::Null);
        assert_eq!(to_count_or_null(Some(&json!(""))), Value::Null);
        assert_eq!(to_count_or_null(Some(&json!("5"))), json!(5));
        assert_eq!(quote_identifier("a`b"), "`a``b`");
        assert!(counts_select("time").contains("countIf(`time` >= now() - INTERVAL 1 MINUTE)"));
        assert_eq!(
            window("t"),
            "`t` >= now() - INTERVAL 1 DAY AND `t` <= now()"
        );
        assert_eq!(
            empty_cluster_health(Value::Null)["tieredStorage"]["hotBytesInBytes"],
            0
        );
    }

    #[test]
    fn disk_paths_lose_their_credentials_and_disks_their_tier() {
        assert_eq!(scrub_disk_path(""), "");
        assert_eq!(
            scrub_disk_path("/var/lib/clickhouse/"),
            "/var/lib/clickhouse/"
        );
        assert_eq!(
            scrub_disk_path("cache at https://key:secret@bucket.s3.amazonaws.com/data/"),
            "cache at https://***REDACTED***@bucket.s3.amazonaws.com/data/"
        );
        assert_eq!(classify_disk_tier("c", "cache"), "cache");
        assert_eq!(classify_disk_tier("s3", "S3"), "cold");
        assert_eq!(classify_disk_tier("blob", "AzureBlobStorage"), "cold");
        assert_eq!(classify_disk_tier("remote", "ObjectStorage"), "cold");
        assert_eq!(classify_disk_tier("g", "gcs"), "cold");
        assert_eq!(classify_disk_tier("web", "web"), "cold");
        assert_eq!(classify_disk_tier("s3_cache", "local"), "cache");
        assert_eq!(classify_disk_tier("default", "local"), "hot");
        assert_eq!(space_bytes(None, "hot"), None);
        assert_eq!(space_bytes(Some(&json!(-1)), "hot"), None);
        assert_eq!(space_bytes(Some(&json!(0)), "cold"), None);
        assert_eq!(space_bytes(Some(&json!(1e19)), "cold"), None);
        assert_eq!(space_bytes(Some(&json!("5")), "hot"), Some(5.0));
    }

    #[test]
    fn tiered_storage_is_summarized_with_its_warnings() {
        let disks = vec![
            row(
                json!({ "host": "node1.cluster", "name": "default", "type": "local", "path": "/data/", "free_space": 5, "total_space": 100, "keep_free_space": 0 }),
            ),
            row(
                json!({ "host": "node1.cluster", "name": "s3", "type": "s3", "path": "https://k:s@bucket/", "free_space": 0, "total_space": 0 }),
            ),
            row(
                json!({ "name": "s3_cache", "type": "cache", "path": "/cache/", "cache_path": " /cache/data ", "free_space": 40, "total_space": 100 }),
            ),
            row(json!({ "name": "spare", "free_space": 90, "total_space": 100 })),
            row(json!({ "name": "unmeasured" })),
            row(json!({ "type": "local" })),
        ];
        let policies = vec![
            row(
                json!({ "policy_name": "tiered", "volume_name": "hot", "volume_priority": 1, "disks": ["default"], "move_factor": 0.2 }),
            ),
            row(json!({ "policy_name": "tiered", "volume_name": "hot", "disks": ["default"] })),
            row(
                json!({ "policy_name": "tiered", "volume_name": "cold", "volume_priority": 2, "disks": "s3, missing", "move_factor": 0.1 }),
            ),
            row(json!({ "policy_name": "odd", "volume_name": "v", "disks": 5 })),
            row(json!({ "volume_name": "nameless" })),
        ];
        let per_node = vec![
            row(
                json!({ "host": "NODE1", "disk_name": "default", "bytes_on_disk": 100, "parts": 2 }),
            ),
            row(json!({ "host": "", "disk_name": "s3_cache", "bytes_on_disk": "7", "parts": 1 })),
            row(json!({ "host": "node1", "bytes_on_disk": 1 })),
        ];
        let summary = build_tiered_storage_summary(&disks, &policies, &per_node, &[]);
        assert_eq!(summary["hasObjectStorage"], true);
        assert_eq!(summary["hotBytesInBytes"], 100);
        assert_eq!(summary["coldBytesInBytes"], 0);
        assert_eq!(summary["cacheUsedInBytes"], 60);
        assert_eq!(summary["cacheTotalInBytes"], 100);
        assert_eq!(summary["disks"][0]["activeParts"], 2);
        assert_eq!(
            summary["disks"][1]["path"],
            "https://***REDACTED***@bucket/"
        );
        assert_eq!(summary["disks"][1]["freeInBytes"], Value::Null);
        assert_eq!(summary["disks"][2]["cachePath"], "/cache/data");
        assert_eq!(summary["disks"].as_array().map(Vec::len), Some(5));
        assert_eq!(summary["policies"].as_array().map(Vec::len), Some(3));
        assert_eq!(summary["policies"][1]["disks"], json!(["s3", "missing"]));
        assert_eq!(summary["policies"][2]["disks"], json!([]));
        let warnings = summary["warnings"].as_array().cloned().unwrap_or_default();
        assert_eq!(warnings.len(), 2);
        assert_eq!(warnings[0]["code"], "cold-disk-unavailable");
        assert_eq!(warnings[0]["diskName"], "missing");
        assert_eq!(warnings[1]["code"], "hot-disk-near-move-threshold");
        assert_eq!(
            warnings[1]["message"],
            "Hot disk \"default\" on node1.cluster has 5% free space (move threshold 20%)."
        );
        let cluster_parts = vec![
            row(json!({ "disk_name": "s3", "bytes_on_disk": 50 })),
            row(json!({ "disk_name": "default", "bytes_on_disk": 30 })),
            row(json!({ "disk_name": "s3_cache", "bytes_on_disk": 3 })),
            row(json!({ "disk_name": "elsewhere", "bytes_on_disk": 2 })),
            row(json!({ "bytes_on_disk": 1 })),
        ];
        let summary = build_tiered_storage_summary(&disks, &policies, &per_node, &cluster_parts);
        assert_eq!(summary["coldBytesInBytes"], 50);
        assert_eq!(summary["hotBytesInBytes"], 32);
        let local_only = build_tiered_storage_summary(&disks[..1], &[], &per_node, &[]);
        assert_eq!(local_only["hasObjectStorage"], false);
        assert_eq!(local_only["cacheUsedInBytes"], Value::Null);
        assert_eq!(local_only["warnings"], json!([]));
    }

    #[test]
    fn cluster_rows_are_answered_field_by_field() {
        let fields: &[(&str, &str, Cell)] = &[
            ("text", "t", Cell::Text),
            ("number", "n", Cell::Number),
            ("message", "m", Cell::Message),
            ("time", "at", Cell::Time),
            ("noTime", "missing", Cell::Time),
        ];
        let answered = project_rows(
            &[row(
                json!({ "t": "x", "n": "4", "m": "boom", "at": "2024-01-02 03:04:05" }),
            )],
            fields,
        );
        assert_eq!(
            answered,
            json!([{ "text": "x", "number": 4, "message": "boom", "time": "2024-01-02T03:04:05.000Z", "noTime": null }])
        );
        let storage = host_storage(
            &[row(json!({ "host": "Node1.local", "data_bytes": 10 }))],
            &[
                row(json!({ "host": "node1", "free": 5, "total": 20 })),
                row(json!({ "host": "node2", "free": 1, "total": 2 })),
            ],
        );
        assert_eq!(
            storage.get("node1"),
            Some(&(json!(10), json!(5), json!(20)))
        );
        assert_eq!(
            storage.get("node2"),
            Some(&(Value::Null, json!(1), json!(2)))
        );
        let clusters = clusters_json(
            &[
                row(
                    json!({ "shard_num": 1, "replica_num": 1, "host_name": "node1.local", "errors_count": 0 }),
                ),
                row(json!({ "shard_num": 1, "replica_num": 2, "host_name": "node3" })),
            ],
            &storage,
        );
        assert_eq!(clusters[0]["dataSizeInBytes"], 10);
        assert_eq!(clusters[0]["diskTotalInBytes"], 20);
        assert_eq!(clusters[0]["hostName"], "node1.local");
        assert_eq!(clusters[1]["diskFreeInBytes"], Value::Null);
        let ddl = ddl_queue_json(
            Some(vec![
                row(json!({ "host": "h", "status": "Active", "n": 2 })),
                row(json!({ "host": "h", "status": "Queued", "n": "3" })),
            ]),
            Some(vec![row(
                json!({ "entry": "query-1", "host": "h", "status": "Active", "exception_code": 0, "exception_text": "", "query_duration_ms": 5 }),
            )]),
        )
        .unwrap_or_default();
        assert_eq!(ddl["unfinished"], 5);
        assert_eq!(ddl["byStatus"][1]["count"], 3);
        assert_eq!(ddl["items"][0]["exceptionText"], Value::Null);
        let inserts = insert_queue_json(
            Some(vec![row(
                json!({ "database": "oneuptime", "table": "LogItemV3", "queue_rows": 1, "last_exception_time": "1970-01-01 00:00:00" }),
            )]),
            Some(vec![row(
                json!({ "database": "oneuptime", "table": "LogItemV3", "data_path": "/p", "last_exception": "Code: 210" }),
            )]),
        )
        .unwrap_or_default();
        assert_eq!(inserts["tables"][0]["lastExceptionTime"], Value::Null);
        assert_eq!(inserts["items"][0]["lastException"], "Code: 210");
        assert_eq!(ddl_queue_json(None, Some(Vec::new())), None);
        assert_eq!(insert_queue_json(Some(Vec::new()), None), None);
        assert_eq!(unhealthy_replicas_json(Vec::new()), json!([]));
        assert_eq!(replication_queue_json(Vec::new()), json!([]));
        assert_eq!(keeper_connection_json(Vec::new()), json!([]));
    }

    #[test]
    fn ingestion_is_answered_per_signal_and_per_project() {
        assert_eq!(
            table_size(&row(
                json!({ "table": "LogItemV3Local", "uncompressed_bytes": "42" })
            )),
            ("LogItemV3Local".to_string(), json!(42))
        );
        let entry = ingestion_entry(
            "Logs",
            "LogItemV3",
            json!(42),
            Some(vec![row(
                json!({ "last_minute": "1", "last_hour": "2", "last_day": "3" }),
            )]),
        );
        assert_eq!(
            entry,
            json!({ "telemetryType": "Logs", "table": "LogItemV3", "lastMinute": 1, "lastHour": 2, "lastDay": 3, "uncompressedBytes": 42, "available": true })
        );
        let missing = ingestion_entry("Traces", "SpanItemV3", Value::Null, None);
        assert_eq!(missing["available"], false);
        assert_eq!(missing["lastDay"], Value::Null);
        assert_eq!(sum_counts_or_null(&[Value::Null]), Value::Null);
        assert_eq!(sum_counts_or_null(&[json!(1), json!(2.5)]), json!(3.5));

        let logs = signal_project_rows(
            "Logs",
            Some(vec![
                row(
                    json!({ "project_id": "b", "last_minute": "1", "last_hour": "2", "last_day": "5" }),
                ),
                row(
                    json!({ "project_id": "a", "last_minute": "0", "last_hour": "0", "last_day": "5" }),
                ),
            ]),
        );
        assert!(logs.available && !logs.truncated);
        let metrics = signal_project_rows(
            "Metrics",
            Some(vec![row(
                json!({ "project_id": "c", "last_minute": "0", "last_hour": "1", "last_day": "9" }),
            )]),
        );
        let traces = signal_project_rows("Traces", None);
        assert!(!traces.available && traces.rows.is_empty());
        let projects = merge_project_ingestion_rows(&[logs, metrics, traces]);
        assert_eq!(projects.len(), 3);
        assert_eq!(projects[0]["projectId"], "c");
        assert_eq!(projects[0]["lastDay"], 9);
        assert_eq!(projects[0]["signals"][0]["lastDay"], 0);
        assert_eq!(projects[0]["signals"][2]["lastDay"], Value::Null);
        assert_eq!(projects[1]["projectId"], "a");
        assert_eq!(projects[2]["projectId"], "b");
        assert_eq!(projects[2]["lastHour"], 2);
        let many: Vec<Row> = (0..MAX_PROJECTS_PER_SIGNAL)
            .map(|index| row(json!({ "project_id": index.to_string(), "last_day": "1" })))
            .collect();
        assert!(signal_project_rows("Logs", Some(many)).truncated);
    }
}
