//! Shared ClickHouse cluster health and tiered-storage diagnostics.
//!
//! Used by both `ou-admin` (support-bundle probes) and `ee/Rust/ou-ee`
//! (Enterprise Admin Health ClickHouse dashboards) so ClickHouse system-table
//! queries, row projections, host-storage matching, and tiered-storage
//! summaries have a single audited implementation.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, NaiveDateTime, SecondsFormat, Utc};
use serde_json::{json, Map, Value};

use crate::{quote_clickhouse_string, ClickHouseClient};

/// Timeout applied to ClickHouse diagnostic read queries (seconds).
pub const QUERY_TIMEOUT_SECONDS: u64 = 10;
/// Maximum characters retained in scrubbed ClickHouse diagnostic messages.
pub const MESSAGE_MAX_LENGTH: usize = 500;
/// ClickHouse answers `UInt64` max for an object-storage disk's unbounded space.
pub const REMOTE_UNBOUNDED_SPACE_THRESHOLD: f64 = 1e18;

/// One row decoded from ClickHouse's `JSONEachRow` output.
pub type ChRow = Map<String, Value>;

/// How a column of a ClickHouse diagnostic row is projected into JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cell {
    /// Text (`""` when missing or null).
    Text,
    /// Number, or `null` (Node's `toNumberOrNull`).
    Number,
    /// Scrubbed message, capped at [`MESSAGE_MAX_LENGTH`] characters, `null` when empty.
    Message,
    /// ISO-8601 UTC timestamp, `null` when absent, unreadable, or ClickHouse's zero time.
    Time,
}

/// Column mapping for `system.clusters`.
pub const CLUSTER_FIELDS: &[(&str, &str, Cell)] = &[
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

/// Column mapping for `system.distributed_ddl_queue` status counts.
pub const DDL_STATUS_FIELDS: &[(&str, &str, Cell)] = &[
    ("host", "host", Cell::Text),
    ("status", "status", Cell::Text),
    ("count", "n", Cell::Number),
];

/// Column mapping for `system.distributed_ddl_queue` unfinished items.
pub const DDL_ITEM_FIELDS: &[(&str, &str, Cell)] = &[
    ("entry", "entry", Cell::Text),
    ("host", "host", Cell::Text),
    ("status", "status", Cell::Text),
    ("exceptionCode", "exception_code", Cell::Number),
    ("exceptionText", "exception_text", Cell::Message),
    ("queryDurationMs", "query_duration_ms", Cell::Number),
];

/// Column mapping for `system.distribution_queue` per-table summary.
pub const INSERT_TABLE_FIELDS: &[(&str, &str, Cell)] = &[
    ("database", "database", Cell::Text),
    ("table", "table", Cell::Text),
    ("queueRows", "queue_rows", Cell::Number),
    ("pendingFiles", "pending_files", Cell::Number),
    ("pendingBytes", "pending_bytes", Cell::Number),
    ("maxErrorCount", "max_error_count", Cell::Number),
    ("lastExceptionTime", "last_exception_time", Cell::Time),
];

/// Column mapping for `system.distribution_queue` pending batch items.
pub const INSERT_ITEM_FIELDS: &[(&str, &str, Cell)] = &[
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

/// Column mapping for unhealthy `system.replicas` entries.
pub const UNHEALTHY_REPLICA_FIELDS: &[(&str, &str, Cell)] = &[
    ("database", "database", Cell::Text),
    ("table", "table", Cell::Text),
    ("isReadonly", "is_readonly", Cell::Number),
    ("isSessionExpired", "is_session_expired", Cell::Number),
    ("absoluteDelay", "absolute_delay", Cell::Number),
    ("queueSize", "queue_size", Cell::Number),
    ("totalReplicas", "total_replicas", Cell::Number),
    ("activeReplicas", "active_replicas", Cell::Number),
];

/// Column mapping for `system.replication_queue` per-table summary.
pub const REPLICATION_QUEUE_FIELDS: &[(&str, &str, Cell)] = &[
    ("database", "database", Cell::Text),
    ("table", "table", Cell::Text),
    ("count", "n", Cell::Number),
    ("maxTries", "max_tries", Cell::Number),
    ("maxPostponed", "max_postponed", Cell::Number),
];

/// Column mapping for `system.zookeeper_connection`.
pub const KEEPER_CONNECTION_FIELDS: &[(&str, &str, Cell)] = &[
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

fn js_number(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

fn to_number_or_null(value: &Value) -> Value {
    match value {
        Value::Number(number) => number.as_f64().map_or(Value::Null, js_number),
        Value::String(text) => {
            let trimmed = text.trim();
            let parsed = if trimmed.is_empty() {
                Some(0.0)
            } else {
                trimmed.parse::<f64>().ok()
            };
            parsed.map_or(Value::Null, js_number)
        }
        Value::Bool(flag) => js_number(f64::from(u8::from(*flag))),
        _ => Value::Null,
    }
}

fn parse_time(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    DateTime::parse_from_rfc3339(trimmed)
        .map(|at| at.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S%.f")
                .ok()
                .map(|naive| naive.and_utc())
        })
}

fn to_iso_or_null(value: &Value) -> Value {
    let Some(raw) = value.as_str().filter(|raw| !raw.is_empty()) else {
        return Value::Null;
    };
    if raw.starts_with("1970-01-01") {
        return Value::Null;
    }
    parse_time(raw).map_or(Value::Null, |at| {
        Value::String(at.to_rfc3339_opts(SecondsFormat::Millis, true))
    })
}

fn clip_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn text_of(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn number(row: &ChRow, field: &str) -> Value {
    row.get(field).map_or(Value::Null, to_number_or_null)
}

fn number_f64(row: &ChRow, field: &str) -> Option<f64> {
    number(row, field).as_f64()
}

fn message(row: &ChRow, field: &str, scrub: fn(&str) -> String) -> Value {
    match row.get(field) {
        Some(Value::String(text)) if !text.is_empty() => {
            json!(clip_chars(&scrub(text), MESSAGE_MAX_LENGTH))
        }
        _ => Value::Null,
    }
}

fn name_of(row: &ChRow, field: &str) -> Option<String> {
    row.get(field)
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

async fn query_rows(client: &ClickHouseClient, sql: &str) -> Result<Vec<ChRow>, String> {
    client
        .query_readonly_json_rows::<ChRow>(sql, QUERY_TIMEOUT_SECONDS)
        .await
        .map_err(|err| err.to_string())
}

async fn probe(client: &ClickHouseClient, sql: &str, what: &str) -> Option<Vec<ChRow>> {
    match query_rows(client, sql).await {
        Ok(found) => Some(found),
        Err(err) => {
            tracing::error!("AdminHealth: failed to read {what}: {err}");
            None
        }
    }
}

async fn first_answer(client: &ClickHouseClient, queries: &[String]) -> Vec<ChRow> {
    for query in queries {
        if let Ok(found) = query_rows(client, query).await {
            return found;
        }
    }
    Vec::new()
}

fn put(target: &mut Value, field: &str, value: Option<Value>) {
    if let Some(value) = value {
        target[field] = value;
    }
}

/// Whether ClickHouse answers a read-only probe query (`SELECT 1 AS ok`).
pub async fn clickhouse_connected(client: &ClickHouseClient) -> bool {
    match query_rows(client, "SELECT 1 AS ok").await {
        Ok(_) => true,
        Err(err) => {
            tracing::error!("AdminHealth: failed to reach ClickHouse for health summary: {err}");
            false
        }
    }
}

/// Node's `normalizeHostLabel`: a host's first DNS label, lower-cased, so a
/// shard's `host_name` matches the `hostName()` its storage is keyed by.
pub fn normalize_host_label(host: &str) -> String {
    host.split('.')
        .next()
        .filter(|label| !label.is_empty())
        .unwrap_or(host)
        .to_lowercase()
}

fn is_scheme_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'.' | b'-')
}

/// Masks `scheme://user:pass@` URL credentials in `raw` and then applies `scrub`.
///
/// Matches Node's `scrubClickhouseDiskPath` (`(?i)([a-z][a-z0-9+.\-]*://)[^/@\s]+@`).
pub fn scrub_disk_path(raw: &str, scrub: fn(&str) -> String) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut last = 0usize;
    let mut cursor = 0usize;

    while let Some(rel) = raw[cursor..].find("://") {
        let sep = cursor + rel;
        let mut scheme_start = sep;
        while scheme_start > last && is_scheme_char(bytes[scheme_start - 1]) {
            scheme_start -= 1;
        }
        let valid_scheme = scheme_start < sep && bytes[scheme_start].is_ascii_alphabetic();
        let after_sep = sep + 3;
        if valid_scheme {
            let mut end = after_sep;
            let mut found_at = None;
            for (offset, ch) in raw[after_sep..].char_indices() {
                if ch == '@' {
                    if offset > 0 {
                        found_at = Some(after_sep + offset);
                    }
                    break;
                }
                if ch == '/' || ch.is_whitespace() {
                    break;
                }
                end = after_sep + offset + ch.len_utf8();
            }
            let _ = end;
            if let Some(at_pos) = found_at {
                out.push_str(&raw[last..after_sep]);
                out.push_str("***REDACTED***@");
                last = at_pos + 1;
                cursor = last;
                continue;
            }
        }
        cursor = after_sep;
    }
    out.push_str(&raw[last..]);
    scrub(&out)
}

/// Node's `classifyClickhouseDiskTier`: `cache`, `cold` (object storage), or `hot`.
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

/// Parses a disk space column value, returning `None` for negative numbers or
/// ClickHouse's unbounded sentinel values on cold object-storage disks.
pub fn space_bytes(value: Option<&Value>, tier: &str) -> Option<f64> {
    let parsed = value.map(to_number_or_null)?.as_f64()?;
    if parsed < 0.0
        || (tier == "cold" && (parsed == 0.0 || parsed >= REMOTE_UNBOUNDED_SPACE_THRESHOLD))
    {
        return None;
    }
    Some(parsed)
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

/// Node's `buildClickhouseTieredStorageSummary`: each disk's tier, space, and
/// parts, the storage policies, the hot/cold footprint, and tiered warnings.
pub fn build_tiered_storage_summary(
    disk_rows: &[ChRow],
    policy_rows: &[ChRow],
    per_node_part_rows: &[ChRow],
    cluster_part_rows: &[ChRow],
    scrub: fn(&str) -> String,
) -> Value {
    let mut parts_by_host_disk: HashMap<String, (f64, f64)> = HashMap::new();
    for row in per_node_part_rows {
        let Some(disk_name) = name_of(row, "disk_name") else {
            continue;
        };
        let host = name_of(row, "host").unwrap_or_else(|| "local".to_string());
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
            .map(|path| scrub_disk_path(path, scrub));
        let free = space_bytes(row.get("free_space"), tier);
        let total = space_bytes(row.get("total_space"), tier);
        disks.push(TieredDisk {
            json: json!({
                "host": host,
                "name": name,
                "type": kind,
                "tier": tier,
                "path": scrub_disk_path(&text_of(row.get("path")), scrub),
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
    let cluster_rows: Vec<&ChRow> = cluster_part_rows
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

/// Queries ClickHouse disks, storage policies, and active parts to produce
/// Node's `getClickhouseTieredStorage` summary.
pub async fn tiered_storage(
    client: &ClickHouseClient,
    cluster_name: &str,
    database: &str,
    scrub: fn(&str) -> String,
) -> Value {
    let cluster = quote_clickhouse_string(cluster_name);
    let database = quote_clickhouse_string(database);
    let disk_rows = first_answer(
        client,
        &[
            format!("SELECT hostName() AS host, name, path, free_space, total_space, keep_free_space, type, cache_path FROM clusterAllReplicas({cluster}, system.disks) ORDER BY host ASC, name ASC"),
            format!("SELECT hostName() AS host, name, path, free_space, total_space, keep_free_space, type FROM clusterAllReplicas({cluster}, system.disks) ORDER BY host ASC, name ASC"),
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
            format!("SELECT hostName() AS host, disk_name, sum(bytes_on_disk) AS bytes_on_disk, count() AS parts FROM clusterAllReplicas({cluster}, system.parts) WHERE active AND database = {database} GROUP BY host, disk_name"),
            format!("SELECT hostName() AS host, disk_name, sum(bytes_on_disk) AS bytes_on_disk, count() AS parts FROM system.parts WHERE active AND database = {database} GROUP BY host, disk_name"),
        ],
    )
    .await;
    let cluster_part_rows = probe(
        client,
        &format!("SELECT disk_name, sum(bytes_on_disk) AS bytes_on_disk FROM cluster({cluster}, system.parts) WHERE active AND database = {database} GROUP BY disk_name"),
        "per-shard ClickHouse disk bytes",
    )
    .await
    .unwrap_or_default();
    build_tiered_storage_summary(
        &disk_rows,
        &policy_rows,
        &per_node_part_rows,
        &cluster_part_rows,
        scrub,
    )
}

/// Projects one ClickHouse row according to `(json_key, sql_column, Cell)`.
pub fn project_row(row: &ChRow, fields: &[(&str, &str, Cell)], scrub: fn(&str) -> String) -> Value {
    let mut out = Map::new();
    for (key, column, cell) in fields {
        let value = match cell {
            Cell::Text => json!(text_of(row.get(*column))),
            Cell::Number => number(row, column),
            Cell::Message => message(row, column, scrub),
            Cell::Time => row.get(*column).map_or(Value::Null, to_iso_or_null),
        };
        out.insert((*key).to_string(), value);
    }
    Value::Object(out)
}

/// Projects a slice of ClickHouse rows using [`project_row`].
pub fn project_rows(
    rows: &[ChRow],
    fields: &[(&str, &str, Cell)],
    scrub: fn(&str) -> String,
) -> Value {
    Value::Array(
        rows.iter()
            .map(|row| project_row(row, fields, scrub))
            .collect(),
    )
}

/// Maps each normalized host label to `(data_bytes, disk_free, disk_total)`.
pub fn host_storage(
    data_rows: &[ChRow],
    disk_rows: &[ChRow],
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

/// Builds the `clusters` JSON array from `system.clusters` rows and [`host_storage`].
pub fn clusters_json(
    rows: &[ChRow],
    storage: &HashMap<String, (Value, Value, Value)>,
    scrub: fn(&str) -> String,
) -> Value {
    let mut clusters = Vec::with_capacity(rows.len());
    for row in rows {
        let mut entry = project_row(row, CLUSTER_FIELDS, scrub);
        let host = normalize_host_label(&text_of(row.get("host_name")));
        let (data, free, total) =
            storage
                .get(&host)
                .cloned()
                .unwrap_or((Value::Null, Value::Null, Value::Null));
        entry["dataSizeInBytes"] = data;
        entry["diskFreeInBytes"] = free;
        entry["diskTotalInBytes"] = total;
        clusters.push(entry);
    }
    Value::Array(clusters)
}

/// Builds the `distributedDdlQueue` JSON object when both probes returned rows.
pub fn ddl_queue_json(
    by_status: Option<Vec<ChRow>>,
    items: Option<Vec<ChRow>>,
    scrub: fn(&str) -> String,
) -> Option<Value> {
    let (by_status, items) = by_status.zip(items)?;
    let unfinished: f64 = by_status
        .iter()
        .filter_map(|row| number_f64(row, "n"))
        .sum();
    Some(json!({
        "unfinished": js_number(unfinished),
        "byStatus": project_rows(&by_status, DDL_STATUS_FIELDS, scrub),
        "items": project_rows(&items, DDL_ITEM_FIELDS, scrub),
    }))
}

/// Builds the `distributedInsertQueue` JSON object when both probes returned rows.
pub fn insert_queue_json(
    tables: Option<Vec<ChRow>>,
    items: Option<Vec<ChRow>>,
    scrub: fn(&str) -> String,
) -> Option<Value> {
    let (tables, items) = tables.zip(items)?;
    Some(json!({
        "tables": project_rows(&tables, INSERT_TABLE_FIELDS, scrub),
        "items": project_rows(&items, INSERT_ITEM_FIELDS, scrub),
    }))
}

/// Builds the `unhealthyReplicas` JSON array.
pub fn unhealthy_replicas_json(rows: Vec<ChRow>, scrub: fn(&str) -> String) -> Value {
    project_rows(&rows, UNHEALTHY_REPLICA_FIELDS, scrub)
}

/// Builds the `replicationQueue` JSON array.
pub fn replication_queue_json(rows: Vec<ChRow>, scrub: fn(&str) -> String) -> Value {
    project_rows(&rows, REPLICATION_QUEUE_FIELDS, scrub)
}

/// Builds the `keeperConnection` JSON array.
pub fn keeper_connection_json(rows: Vec<ChRow>, scrub: fn(&str) -> String) -> Value {
    project_rows(&rows, KEEPER_CONNECTION_FIELDS, scrub)
}

/// Empty `clusterHealth` object shape (without `connected`), used by `ou-admin`'s
/// `clickhouseDiagnostics.clusterHealth` field.
pub fn empty_cluster_health_fields(cluster_name: Value) -> Value {
    json!({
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

/// Empty `/clickhouse-cluster` object shape (including `"connected": false`).
pub fn empty_cluster_health(cluster_name: Value) -> Value {
    let mut value = empty_cluster_health_fields(cluster_name);
    if let Some(obj) = value.as_object_mut() {
        obj.insert("connected".to_string(), json!(false));
    }
    value
}

async fn populate_cluster_health_fields(
    result: &mut Value,
    client: &ClickHouseClient,
    cluster_name: &str,
    database: &str,
    scrub: fn(&str) -> String,
) {
    let cluster = quote_clickhouse_string(cluster_name);

    let data_rows = probe(
        client,
        &format!("SELECT hostName() AS host, sum(bytes_on_disk) AS data_bytes FROM clusterAllReplicas({cluster}, system.parts) WHERE active GROUP BY host"),
        "per-node ClickHouse data size",
    )
    .await
    .unwrap_or_default();
    let disk_rows = probe(
        client,
        &format!("SELECT hostName() AS host, sum(free_space) AS free, sum(total_space) AS total FROM clusterAllReplicas({cluster}, system.disks) GROUP BY host"),
        "per-node ClickHouse disk capacity",
    )
    .await
    .unwrap_or_default();
    let storage = host_storage(&data_rows, &disk_rows);

    let clusters = probe(
        client,
        &format!("SELECT shard_num, replica_num, host_name, errors_count, slowdowns_count, estimated_recovery_time FROM system.clusters WHERE cluster = {cluster} ORDER BY shard_num ASC, replica_num ASC"),
        "system.clusters",
    )
    .await;
    put(
        result,
        "clusters",
        clusters.map(|found| clusters_json(&found, &storage, scrub)),
    );

    let by_status = probe(
        client,
        "SELECT host, status, count() AS n FROM system.distributed_ddl_queue WHERE status != 'Finished' GROUP BY host, status ORDER BY host ASC",
        "system.distributed_ddl_queue status",
    )
    .await;
    let ddl_items = probe(
        client,
        "SELECT entry, host, status, exception_code, exception_text, query_duration_ms FROM system.distributed_ddl_queue WHERE status != 'Finished' ORDER BY entry ASC LIMIT 50",
        "system.distributed_ddl_queue items",
    )
    .await;
    put(
        result,
        "distributedDdlQueue",
        ddl_queue_json(by_status, ddl_items, scrub),
    );

    let insert_tables = probe(
        client,
        "SELECT database, table, count() AS queue_rows, sum(data_files) AS pending_files, sum(data_compressed_bytes) AS pending_bytes, max(error_count) AS max_error_count, toString(max(last_exception_time)) AS last_exception_time FROM system.distribution_queue GROUP BY database, table ORDER BY pending_files DESC, pending_bytes DESC LIMIT 50",
        "system.distribution_queue tables",
    )
    .await;
    let insert_items = probe(
        client,
        "SELECT database, table, data_path, is_blocked, error_count, substring(last_exception, 1, 1000) AS last_exception, toString(last_exception_time) AS last_exception_time, data_files, data_compressed_bytes FROM system.distribution_queue ORDER BY data_files DESC, data_compressed_bytes DESC LIMIT 50",
        "system.distribution_queue items",
    )
    .await;
    put(
        result,
        "distributedInsertQueue",
        insert_queue_json(insert_tables, insert_items, scrub),
    );

    let replicas = probe(
        client,
        "SELECT database, table, is_readonly, is_session_expired, absolute_delay, queue_size, total_replicas, active_replicas FROM system.replicas WHERE is_readonly OR is_session_expired OR active_replicas < total_replicas OR absolute_delay > 60 ORDER BY absolute_delay DESC LIMIT 50",
        "system.replicas",
    )
    .await;
    put(
        result,
        "unhealthyReplicas",
        replicas.map(|rows| unhealthy_replicas_json(rows, scrub)),
    );

    let replication_queue = probe(
        client,
        "SELECT database, table, count() AS n, max(num_tries) AS max_tries, max(num_postponed) AS max_postponed FROM system.replication_queue GROUP BY database, table ORDER BY n DESC LIMIT 20",
        "system.replication_queue",
    )
    .await;
    put(
        result,
        "replicationQueue",
        replication_queue.map(|rows| replication_queue_json(rows, scrub)),
    );

    let keeper = probe(
        client,
        "SELECT name, host, is_expired, session_uptime_elapsed_seconds, keeper_api_version FROM system.zookeeper_connection",
        "system.zookeeper_connection",
    )
    .await;
    put(
        result,
        "keeperConnection",
        keeper.map(|rows| keeper_connection_json(rows, scrub)),
    );

    result["tieredStorage"] = tiered_storage(client, cluster_name, database, scrub).await;
}

/// Collects the `clusterHealth` sub-object (without `"connected"`) for an
/// already-connected ClickHouse client (`ou-admin` support-bundle diagnostics).
pub async fn collect_cluster_health_fields(
    client: &ClickHouseClient,
    cluster_name: &str,
    database: &str,
    scrub: fn(&str) -> String,
) -> Value {
    let mut result = empty_cluster_health_fields(json!(cluster_name));
    populate_cluster_health_fields(&mut result, client, cluster_name, database, scrub).await;
    result
}

/// Collects `/clickhouse-cluster` (`{ connected, ...clusterHealth }`), probing
/// connectivity first (`ee/Rust/ou-ee` Admin Health dashboard).
pub async fn clickhouse_cluster_health(
    client: &ClickHouseClient,
    cluster_name: &str,
    database: &str,
    scrub: fn(&str) -> String,
) -> Value {
    if !clickhouse_connected(client).await {
        return empty_cluster_health(Value::Null);
    }
    let mut result = empty_cluster_health(json!(cluster_name));
    result["connected"] = json!(true);
    populate_cluster_health_fields(&mut result, client, cluster_name, database, scrub).await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClickHouseConfig;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn identity_scrub(input: &str) -> String {
        input.replace("supersecret", "***")
    }

    fn row(value: Value) -> ChRow {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn disk_path_scrubbing_and_tier_classification() {
        assert_eq!(scrub_disk_path("", identity_scrub), "");
        assert_eq!(
            scrub_disk_path("/var/lib/clickhouse/", identity_scrub),
            "/var/lib/clickhouse/"
        );
        assert_eq!(
            scrub_disk_path(
                "cache at https://key:secret@bucket.s3.amazonaws.com/data/",
                identity_scrub
            ),
            "cache at https://***REDACTED***@bucket.s3.amazonaws.com/data/"
        );
        assert_eq!(
            scrub_disk_path("https://bucket.example.com/path?a=b@c", identity_scrub),
            "https://bucket.example.com/path?a=b@c"
        );
        assert_eq!(
            scrub_disk_path("123://user:pass@host/path", identity_scrub),
            "123://user:pass@host/path"
        );
        assert_eq!(
            scrub_disk_path("s3://@bucket/path", identity_scrub),
            "s3://@bucket/path"
        );
        assert_eq!(
            scrub_disk_path("s3://a:b@h1/p https://c:d@h2/supersecret", identity_scrub),
            "s3://***REDACTED***@h1/p https://***REDACTED***@h2/***"
        );

        assert_eq!(normalize_host_label("Node-1.Example.com"), "node-1");
        assert_eq!(normalize_host_label(".x"), ".x");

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
        assert_eq!(
            space_bytes(Some(&json!(REMOTE_UNBOUNDED_SPACE_THRESHOLD + 1.0)), "cold"),
            None
        );
        assert_eq!(space_bytes(Some(&json!("5")), "hot"), Some(5.0));
        assert_eq!(space_bytes(Some(&json!(true)), "hot"), Some(1.0));
        assert_eq!(space_bytes(Some(&json!("")), "hot"), Some(0.0));
        assert_eq!(space_bytes(Some(&json!({})), "hot"), None);
        assert_eq!(js_number(f64::NAN), Value::Null);
        assert_eq!(js_number(1.5), json!(1.5));
        assert_eq!(to_iso_or_null(&json!("")), Value::Null);
        assert_eq!(to_iso_or_null(&json!("1970-01-01 00:00:00")), Value::Null);
        assert_eq!(
            to_iso_or_null(&json!("2024-01-02T03:04:05Z")),
            json!("2024-01-02T03:04:05.000Z")
        );
        assert_eq!(
            to_iso_or_null(&json!("2024-01-02 03:04:05")),
            json!("2024-01-02T03:04:05.000Z")
        );
        assert_eq!(text_of(None), "");
        assert_eq!(text_of(Some(&Value::Null)), "");
        assert_eq!(text_of(Some(&json!(5))), "5");
    }

    #[test]
    fn tiered_storage_and_row_projection_builders() {
        let disks = vec![
            row(json!({
                "host": "node1.cluster",
                "name": "default",
                "type": "local",
                "path": "/data/",
                "free_space": 5,
                "total_space": 100,
                "keep_free_space": 0
            })),
            row(json!({
                "host": "node1.cluster",
                "name": "s3",
                "type": "s3",
                "path": "https://k:s@bucket/",
                "free_space": 0,
                "total_space": 0
            })),
            row(json!({
                "name": "s3_cache",
                "type": "cache",
                "path": "/cache/",
                "cache_path": " /cache/data ",
                "free_space": 40,
                "total_space": 100
            })),
            row(json!({ "name": "spare", "free_space": 90, "total_space": 100 })),
            row(json!({ "name": "unmeasured" })),
            row(json!({ "type": "local" })),
        ];
        let policies = vec![
            row(json!({
                "policy_name": "tiered",
                "volume_name": "hot",
                "volume_priority": 1,
                "disks": ["default"],
                "move_factor": 0.2
            })),
            row(json!({ "policy_name": "tiered", "volume_name": "hot", "disks": ["default"] })),
            row(json!({
                "policy_name": "tiered",
                "volume_name": "cold",
                "volume_priority": 2,
                "disks": "s3, missing",
                "move_factor": 0.1
            })),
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
        let summary =
            build_tiered_storage_summary(&disks, &policies, &per_node, &[], identity_scrub);
        assert_eq!(summary["hasObjectStorage"], true);
        assert_eq!(summary["hotBytesInBytes"], 100);
        assert_eq!(summary["coldBytesInBytes"], 0);
        assert_eq!(summary["cacheUsedInBytes"], 60);
        assert_eq!(summary["cacheTotalInBytes"], 100);
        assert_eq!(
            summary["disks"][1]["path"],
            "https://***REDACTED***@bucket/"
        );
        assert_eq!(summary["disks"][2]["cachePath"], "/cache/data");
        let warnings = summary["warnings"].as_array().cloned().unwrap_or_default();
        assert_eq!(warnings.len(), 2);
        assert_eq!(warnings[0]["code"], "cold-disk-unavailable");
        assert_eq!(warnings[1]["code"], "hot-disk-near-move-threshold");

        let cluster_parts = vec![
            row(json!({ "disk_name": "s3", "bytes_on_disk": 50 })),
            row(json!({ "disk_name": "default", "bytes_on_disk": 30 })),
            row(json!({ "disk_name": "s3_cache", "bytes_on_disk": 3 })),
            row(json!({ "disk_name": "elsewhere", "bytes_on_disk": 2 })),
            row(json!({ "bytes_on_disk": 1 })),
        ];
        let with_cluster = build_tiered_storage_summary(
            &disks,
            &policies,
            &per_node,
            &cluster_parts,
            identity_scrub,
        );
        assert_eq!(with_cluster["coldBytesInBytes"], 50);
        assert_eq!(with_cluster["hotBytesInBytes"], 32);

        let local_only =
            build_tiered_storage_summary(&disks[..1], &[], &per_node, &[], identity_scrub);
        assert_eq!(local_only["hasObjectStorage"], false);
        assert_eq!(local_only["cacheUsedInBytes"], Value::Null);

        let storage = host_storage(
            &[row(json!({ "host": "Node1.local", "data_bytes": 10 }))],
            &[row(json!({ "host": "node1", "free": 5, "total": 20 }))],
        );
        let clusters = clusters_json(
            &[
                row(json!({ "shard_num": 1, "replica_num": 1, "host_name": "node1.local" })),
                row(json!({ "shard_num": 1, "replica_num": 2, "host_name": "node2" })),
            ],
            &storage,
            identity_scrub,
        );
        assert_eq!(clusters[0]["dataSizeInBytes"], 10);
        assert_eq!(clusters[1]["diskFreeInBytes"], Value::Null);

        let ddl = ddl_queue_json(
            Some(vec![row(
                json!({ "host": "h", "status": "Active", "n": "2" }),
            )]),
            Some(vec![row(json!({
                "entry": "q-1",
                "host": "h",
                "status": "Failed",
                "exception_code": 1,
                "exception_text": "bad supersecret token",
                "query_duration_ms": 5
            }))]),
            identity_scrub,
        );
        assert_eq!(
            ddl.as_ref().map(|v| v["unfinished"].clone()),
            Some(json!(2))
        );
        assert_eq!(
            ddl.as_ref().map(|v| v["items"][0]["exceptionText"].clone()),
            Some(json!("bad *** token"))
        );
        assert_eq!(ddl_queue_json(None, Some(Vec::new()), identity_scrub), None);

        let inserts = insert_queue_json(
            Some(vec![row(json!({
                "database": "oneuptime",
                "table": "LogItemV3",
                "queue_rows": 1,
                "last_exception_time": "2026-01-01 00:00:00"
            }))]),
            Some(vec![row(json!({
                "database": "oneuptime",
                "table": "LogItemV3",
                "data_path": "/p",
                "last_exception": ""
            }))]),
            identity_scrub,
        );
        assert_eq!(
            inserts
                .as_ref()
                .map(|v| v["items"][0]["lastException"].clone()),
            Some(Value::Null)
        );
        assert_eq!(
            insert_queue_json(Some(Vec::new()), None, identity_scrub),
            None
        );
        assert_eq!(
            unhealthy_replicas_json(Vec::new(), identity_scrub),
            json!([])
        );
        assert_eq!(
            replication_queue_json(Vec::new(), identity_scrub),
            json!([])
        );
        assert_eq!(
            keeper_connection_json(Vec::new(), identity_scrub),
            json!([])
        );
    }

    async fn spawn_mock_clickhouse(
        handler: impl Fn(&str) -> (u16, String) + Send + Sync + 'static,
    ) -> Result<(String, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let handler = std::sync::Arc::new(handler);
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let handler = std::sync::Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16_384];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
                    let (status, resp_body) = handler(body);
                    let reason = if status == 200 {
                        "OK"
                    } else {
                        "Internal Server Error"
                    };
                    let resp = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                        resp_body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });
        Ok((format!("http://{addr}"), task))
    }

    #[tokio::test]
    async fn clickhouse_cluster_health_and_tiered_storage_mock_http(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (url, handle) = spawn_mock_clickhouse(|sql| {
            if sql.contains("SELECT 1 AS ok") {
                return (200, "{\"ok\":1}\n".to_string());
            }
            if sql.contains("clusterAllReplicas") && sql.contains("system.disks") {
                return (500, "no cluster".to_string());
            }
            if sql.contains("system.disks") && sql.contains("cache_path") {
                return (
                    200,
                    "{\"host\":\"ch-1\",\"name\":\"default\",\"path\":\"/var/lib/ch\",\"free_space\":50,\"total_space\":100,\"keep_free_space\":0,\"type\":\"local\",\"cache_path\":\"\"}\n".to_string(),
                );
            }
            if sql.contains("system.storage_policies") {
                return (
                    200,
                    "{\"policy_name\":\"default\",\"volume_name\":\"default\",\"volume_priority\":1,\"disks\":[\"default\"],\"move_factor\":0.1}\n".to_string(),
                );
            }
            if sql.contains("system.clusters") {
                return (
                    200,
                    "{\"shard_num\":1,\"replica_num\":1,\"host_name\":\"ch-1\",\"errors_count\":0,\"slowdowns_count\":0,\"estimated_recovery_time\":0}\n".to_string(),
                );
            }
            if sql.contains("data_bytes") {
                return (200, "{\"host\":\"ch-1\",\"data_bytes\":256}\n".to_string());
            }
            if sql.contains("system.parts") && sql.contains("disk_name") && !sql.contains("cluster(") {
                return (
                    200,
                    "{\"host\":\"ch-1\",\"disk_name\":\"default\",\"bytes_on_disk\":256,\"parts\":4}\n".to_string(),
                );
            }
            (200, String::new())
        })
        .await?;

        let cfg = ClickHouseConfig::new(url);
        let client = ClickHouseClient::new(cfg)?;
        let health =
            clickhouse_cluster_health(&client, "oneuptime", "oneuptime", identity_scrub).await;
        assert_eq!(health["connected"], true);
        assert_eq!(health["clusterName"], "oneuptime");
        assert_eq!(health["clusters"][0]["dataSizeInBytes"], 256);
        assert_eq!(health["tieredStorage"]["hotBytesInBytes"], 256);
        assert_eq!(health["tieredStorage"]["disks"][0]["activeParts"], 4);

        let fields =
            collect_cluster_health_fields(&client, "oneuptime", "oneuptime", identity_scrub).await;
        assert!(fields.get("connected").is_none());
        assert_eq!(fields["clusters"][0]["hostName"], "ch-1");
        handle.abort();

        // Disconnected client returns empty connected=false payload.
        let (down_url, down_handle) = spawn_mock_clickhouse(|_| (500, "down".to_string())).await?;
        let down_cfg = ClickHouseConfig::new(down_url);
        let down_client = ClickHouseClient::new(down_cfg)?;
        let offline =
            clickhouse_cluster_health(&down_client, "oneuptime", "oneuptime", identity_scrub).await;
        assert_eq!(offline["connected"], false);
        assert_eq!(offline["clusterName"], Value::Null);
        assert_eq!(
            tiered_storage(&down_client, "oneuptime", "oneuptime", identity_scrub).await["disks"],
            json!([])
        );
        down_handle.abort();
        Ok(())
    }

    #[tokio::test]
    async fn tiered_storage_and_cluster_health_escape_backslashes_quotes_and_nuls(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let recorded: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded_cb = Arc::clone(&recorded);
        let (url, handle) = spawn_mock_clickhouse(move |sql| {
            if let Ok(mut guard) = recorded_cb.lock() {
                guard.push(sql.to_string());
            }
            (200, String::new())
        })
        .await?;

        let client = ClickHouseClient::new(ClickHouseConfig::new(url))?;
        let _ = collect_cluster_health_fields(
            &client,
            "prod\\'\0cluster",
            "db\\'\0name",
            identity_scrub,
        )
        .await;
        handle.abort();

        let queries = recorded
            .lock()
            .map_err(|err| format!("mutex poisoned: {err}"))?
            .clone();
        let expected_cluster = r"'prod\\\'cluster'";
        let expected_db = r"'db\\\'name'";

        let cluster_queries = queries
            .iter()
            .filter(|sql| sql.contains(expected_cluster))
            .count();
        let db_queries = queries
            .iter()
            .filter(|sql| sql.contains(expected_db))
            .count();
        assert!(
            cluster_queries >= 6,
            "expected cluster queries to use quote_clickhouse_string ({expected_cluster}), saw: {queries:?}"
        );
        assert!(
            db_queries >= 2,
            "expected database queries to use quote_clickhouse_string ({expected_db}), saw: {queries:?}"
        );
        for sql in &queries {
            assert!(!sql.contains('\0'), "NUL byte leaked into SQL: {sql}");
            assert!(
                !sql.contains("''"),
                "unescaped double-single-quote or double-wrapped literal in SQL: {sql}"
            );
        }
        Ok(())
    }
}
