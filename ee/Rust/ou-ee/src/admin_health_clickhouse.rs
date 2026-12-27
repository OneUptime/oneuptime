//! The ClickHouse dashboards of the Enterprise Admin Dashboard's OneUptime
//! Health (`ee/Server/AdminHealth/HealthDashboards.ts`): the cluster's
//! topology, queues, replicas, Keeper and tiered storage
//! (`getClickhouseDiagnostics`' `clusterHealth`, shared with `ou-admin` via
//! `ou_db_ch::diagnostics`), and the telemetry each signal and each project
//! sent in the last minute, hour and day
//! (`Common/Server/Utils/Telemetry/TelemetryIngestion.ts`).
//!
//! `connected` is whether ClickHouse answered a query; each probe after it
//! fails on its own and leaves its part as Node left it.

use std::collections::{BTreeMap, HashMap};

use ou_db_ch::diagnostics::{self as ch_diag, QUERY_TIMEOUT_SECONDS};
use ou_db_ch::ClickHouseClient;
use ou_log_redaction::scrub_secrets_from_message;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::admin_health::{js_number, logged, to_number_or_null};

pub use ou_db_ch::diagnostics::{classify_disk_tier, host_storage, normalize_host_label, Cell};

/// The cluster OneUptime's tables are spread over when `CLICKHOUSE_CLUSTER_NAME` names none.
pub const DEFAULT_CLICKHOUSE_CLUSTER_NAME: &str = "oneuptime";
/// The projects each signal's by-project ingestion lists (`MAX_PROJECTS_PER_SIGNAL`).
pub const MAX_PROJECTS_PER_SIGNAL: usize = 500;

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
    ch_diag::clickhouse_connected(client).await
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

/// Node's `getClickhouseTieredStorage`: the disks (every replica's, else this
/// node's), the storage policies and the parts on each disk.
#[cfg(any(test, feature = "testkit"))]
pub async fn tiered_storage(client: &ClickHouseClient, cluster: &str, database: &str) -> Value {
    ch_diag::tiered_storage(client, cluster, database, scrub_secrets_from_message).await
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
    ch_diag::clickhouse_cluster_health(client, cluster_name, database, scrub_secrets_from_message)
        .await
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

    /// Node's `scrubClickhouseDiskPath`: a disk's path or endpoint without the
    /// credentials an object-storage URL can carry.
    fn scrub_disk_path(raw: &str) -> String {
        ch_diag::scrub_disk_path(raw, scrub_secrets_from_message)
    }

    /// Node's `buildClickhouseTieredStorageSummary`: each disk's tier, space and
    /// parts, the storage policies, the hot and cold footprint and the warnings a
    /// tiered (object storage) setup earns.
    fn build_tiered_storage_summary(
        disk_rows: &[Row],
        policy_rows: &[Row],
        per_node_part_rows: &[Row],
        cluster_part_rows: &[Row],
    ) -> Value {
        ch_diag::build_tiered_storage_summary(
            disk_rows,
            policy_rows,
            per_node_part_rows,
            cluster_part_rows,
            scrub_secrets_from_message,
        )
    }

    /// `row` answered as `fields` (`(key, column, cell)`) name and read them.
    fn project_row(row: &Row, fields: &[(&str, &str, Cell)]) -> Value {
        ch_diag::project_row(row, fields, scrub_secrets_from_message)
    }

    /// Each of `rows` answered as [`project_row`] answers one.
    fn project_rows(rows: &[Row], fields: &[(&str, &str, Cell)]) -> Value {
        ch_diag::project_rows(rows, fields, scrub_secrets_from_message)
    }

    /// The shards and replicas of `system.clusters`, each with its host's data
    /// and disk headroom.
    fn clusters_json(rows: &[Row], storage: &HashMap<String, (Value, Value, Value)>) -> Value {
        ch_diag::clusters_json(rows, storage, scrub_secrets_from_message)
    }

    /// The unfinished distributed DDL: how many, per host and status, and the
    /// entries; `None` when either of its probes found nothing.
    fn ddl_queue_json(by_status: Option<Vec<Row>>, items: Option<Vec<Row>>) -> Option<Value> {
        ch_diag::ddl_queue_json(by_status, items, scrub_secrets_from_message)
    }

    /// The distributed INSERTs waiting to be sent, per table and per batch;
    /// `None` when either of its probes found nothing.
    fn insert_queue_json(tables: Option<Vec<Row>>, items: Option<Vec<Row>>) -> Option<Value> {
        ch_diag::insert_queue_json(tables, items, scrub_secrets_from_message)
    }

    /// The replicas that are read-only, expired, short of replicas or behind.
    fn unhealthy_replicas_json(rows: Vec<Row>) -> Value {
        ch_diag::unhealthy_replicas_json(rows, scrub_secrets_from_message)
    }

    /// The replication queue, per table.
    fn replication_queue_json(rows: Vec<Row>) -> Value {
        ch_diag::replication_queue_json(rows, scrub_secrets_from_message)
    }

    /// The Keeper (ZooKeeper) connections.
    fn keeper_connection_json(rows: Vec<Row>) -> Value {
        ch_diag::keeper_connection_json(rows, scrub_secrets_from_message)
    }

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
        ];
        let policies = vec![
            row(
                json!({ "policy_name": "tiered", "volume_name": "hot", "volume_priority": 1, "disks": ["default"], "move_factor": 0.2 }),
            ),
            row(
                json!({ "policy_name": "tiered", "volume_name": "cold", "volume_priority": 2, "disks": "s3, missing", "move_factor": 0.1 }),
            ),
        ];
        let per_node = vec![row(
            json!({ "host": "NODE1", "disk_name": "default", "bytes_on_disk": 100, "parts": 2 }),
        )];
        let summary = build_tiered_storage_summary(&disks, &policies, &per_node, &[]);
        assert_eq!(summary["hasObjectStorage"], true);
        assert_eq!(summary["hotBytesInBytes"], 100);
        assert_eq!(summary["cacheUsedInBytes"], 60);
        assert_eq!(
            summary["disks"][1]["path"],
            "https://***REDACTED***@bucket/"
        );
        let warnings = summary["warnings"].as_array().cloned().unwrap_or_default();
        assert_eq!(warnings.len(), 2);
        assert_eq!(warnings[0]["code"], "cold-disk-unavailable");
        assert_eq!(warnings[1]["code"], "hot-disk-near-move-threshold");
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
        let sample = row(json!({ "t": "x", "n": "4", "m": "boom", "at": "2024-01-02 03:04:05" }));
        assert_eq!(
            project_row(&sample, fields),
            json!({ "text": "x", "number": 4, "message": "boom", "time": "2024-01-02T03:04:05.000Z", "noTime": null })
        );
        let answered = project_rows(&[sample], fields);
        assert_eq!(
            answered,
            json!([{ "text": "x", "number": 4, "message": "boom", "time": "2024-01-02T03:04:05.000Z", "noTime": null }])
        );
        let storage = host_storage(
            &[row(json!({ "host": "Node1.local", "data_bytes": 10 }))],
            &[row(json!({ "host": "node1", "free": 5, "total": 20 }))],
        );
        let clusters = clusters_json(
            &[row(
                json!({ "shard_num": 1, "replica_num": 1, "host_name": "node1.local", "errors_count": 0 }),
            )],
            &storage,
        );
        assert_eq!(clusters[0]["dataSizeInBytes"], 10);
        let ddl = ddl_queue_json(
            Some(vec![row(json!({ "host": "h", "status": "Active", "n": 2 }))]),
            Some(vec![row(
                json!({ "entry": "query-1", "host": "h", "status": "Active", "exception_code": 0, "exception_text": "", "query_duration_ms": 5 }),
            )]),
        )
        .unwrap_or_default();
        assert_eq!(ddl["unfinished"], 2);
        let inserts = insert_queue_json(
            Some(vec![row(
                json!({ "database": "oneuptime", "table": "LogItemV3", "queue_rows": 1, "last_exception_time": "1970-01-01 00:00:00" }),
            )]),
            Some(vec![row(
                json!({ "database": "oneuptime", "table": "LogItemV3", "data_path": "/p", "last_exception": "Code: 210" }),
            )]),
        )
        .unwrap_or_default();
        assert_eq!(inserts["items"][0]["lastException"], "Code: 210");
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
