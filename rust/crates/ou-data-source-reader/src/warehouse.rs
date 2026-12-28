//! Shared warehouse lineage, spend SQL builders, Glue view lineage extraction, and MongoDB
//! stats/schema/guard helpers used by both the server (`ou-domain-platform`) and custom probes
//! (`ou-probe`).

use crate::spend::{MAX_SPEND_JOBS, SPEND_WINDOW_IN_HOURS};
use crate::sql_tables::{read_sql_tables_for_dialect, BiTableDefaults, SqlTableDialect};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use ou_database_agent::check_types::asset_kind;
use ou_database_agent::js::{js_trim, utf16_prefix};
use ou_database_agent::work::DatabaseAgentColumn;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};

const MAX_IDENTIFIER_LENGTH: usize = 240;
const MAX_COLUMN_NAME_LENGTH: usize = 240;
const MAX_COLUMN_TYPE_LENGTH: usize = 120;
const BIGQUERY_LONGEST_JOB_IN_SECONDS: u64 = 6 * 60 * 60;
const MONGO_NUMBER_TYPES: [&str; 6] = ["int", "long", "double", "decimal", "integer", "number"];
const MONGO_ABSENT_TYPES: [&str; 3] = ["null", "missing", "undefined"];

/// Maximum nesting depth permitted in a MongoDB check aggregation pipeline.
pub const MAX_MONGO_PIPELINE_DEPTH: usize = 50;

/// MongoDB pipeline stages/operators that write data or run arbitrary JavaScript
/// (server & Node `FORBIDDEN_PIPELINE_KEYS`).
pub const FORBIDDEN_MONGO_PIPELINE_KEYS: &[&str] =
    &["$out", "$merge", "$function", "$accumulator", "$where"];

/// Additional server-wide administrative MongoDB stages refused on custom probes.
/// Note: `$lookup`, `$graphLookup`, and `$unionWith` are permitted because OneUptime's built-in
/// Orphan Count check uses `$lookup` and custom read-only pipelines may join collections.
pub const FORBIDDEN_MONGO_ADMIN_KEYS: &[&str] = &[
    "$collstats",
    "$currentop",
    "$listsessions",
    "$listlocalsessions",
    "$plancachestats",
    "$indexstats",
    "$changestream",
    "$listsampledcmds",
    "$listsearchindexes",
    "$querysettings",
    "$querystats",
    "$shardeddatadistribution",
];

/// One column of an upstream table feeding one column of a downstream table, on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnMappingWire {
    /// Upstream column name.
    pub upstream_column: String,
    /// Downstream column name.
    pub downstream_column: String,
}

/// Whether `location` is a valid BigQuery region identifier (`US`, `EU`, `us-central1`, etc.).
pub fn is_valid_bigquery_location(location: &str) -> bool {
    (2..=40).contains(&location.len())
        && location
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Builds the BigQuery `INFORMATION_SCHEMA.JOBS` query-history lineage statement and positional
/// parameters (`buildBigQueryLineageQuery`).
pub fn build_bigquery_lineage_query(
    project_id: &str,
    dataset: &str,
    location: Option<&str>,
    lookback_in_seconds: u64,
    limit: usize,
) -> Option<(String, Vec<String>)> {
    let loc = location.unwrap_or("US").to_ascii_lowercase();
    if lookback_in_seconds == 0 || !is_valid_bigquery_location(&loc) {
        return None;
    }
    let statement = format!(
        "SELECT ref.project_id AS upstream_database, ref.dataset_id AS upstream_schema,
            ref.table_id AS upstream_table,
            j.destination_table.dataset_id AS downstream_schema,
            j.destination_table.table_id AS downstream_table,
            TIMESTAMP_DIFF(CURRENT_TIMESTAMP(), MAX(j.end_time), SECOND) AS seconds_since_seen,
            ARRAY_AGG(j.user_email IGNORE NULLS ORDER BY j.end_time DESC LIMIT 1)[SAFE_OFFSET(0)] AS seen_by
          FROM `{project_id}`.`region-{loc}`.INFORMATION_SCHEMA.JOBS AS j,
            UNNEST(j.referenced_tables) AS ref
          WHERE j.creation_time > TIMESTAMP_SUB(CURRENT_TIMESTAMP(), INTERVAL {} SECOND)
            AND j.end_time > TIMESTAMP_SUB(CURRENT_TIMESTAMP(), INTERVAL {lookback_in_seconds} SECOND)
            AND j.job_type = 'QUERY'
            AND j.state = 'DONE'
            AND j.error_result IS NULL
            AND j.destination_table.project_id = ?
            AND j.destination_table.dataset_id = ?
            AND NOT STARTS_WITH(ref.dataset_id, '_')
            AND NOT (ref.project_id = j.destination_table.project_id
              AND ref.dataset_id = j.destination_table.dataset_id
              AND ref.table_id = j.destination_table.table_id)
          GROUP BY 1, 2, 3, 4, 5
          ORDER BY seconds_since_seen
          LIMIT {limit}",
        lookback_in_seconds + BIGQUERY_LONGEST_JOB_IN_SECONDS
    );
    Some((statement, vec![project_id.to_string(), dataset.to_string()]))
}

/// Builds the BigQuery `INFORMATION_SCHEMA.JOBS` warehouse spend statement and positional
/// parameters (`buildBigQuerySpendQuery`).
pub fn build_bigquery_spend_query(
    project_id: &str,
    dataset: &str,
    location: Option<&str>,
) -> Option<(String, Vec<String>)> {
    let loc = location.unwrap_or("US").to_ascii_lowercase();
    if !is_valid_bigquery_location(&loc) {
        return None;
    }
    let statement = format!(
        "SELECT COALESCE(j.query_info.query_hashes.normalized_literals, j.job_id) AS job_key,
        ANY_VALUE((SELECT l.value FROM UNNEST(j.labels) AS l WHERE l.key = 'team' LIMIT 1)) AS team,
        ANY_VALUE((SELECT l.value FROM UNNEST(j.labels) AS l WHERE l.key = 'job' LIMIT 1)) AS tag,
        ANY_VALUE(j.statement_type) AS query_type,
        ANY_VALUE(j.user_email) AS user_name,
        ANY_VALUE(j.reservation_id) AS warehouse_name,
        COUNT(*) AS runs,
        COUNTIF(j.error_result IS NOT NULL) AS failed_runs,
        SUM(j.total_bytes_billed) AS bytes_billed,
        ANY_VALUE(IF(j.destination_table.dataset_id = ?, j.destination_table.table_id, NULL)) AS written_table,
        TIMESTAMP_DIFF(CURRENT_TIMESTAMP(), MAX(j.end_time), SECOND) AS seconds_since_last_run
      FROM `{project_id}`.`region-{loc}`.INFORMATION_SCHEMA.JOBS AS j
      WHERE j.creation_time > TIMESTAMP_SUB(CURRENT_TIMESTAMP(), INTERVAL {} HOUR)
        AND j.end_time > TIMESTAMP_SUB(CURRENT_TIMESTAMP(), INTERVAL {SPEND_WINDOW_IN_HOURS} HOUR)
        AND j.job_type = 'QUERY'
        AND j.statement_type != 'SCRIPT'
        AND (j.destination_table.dataset_id = ?
          OR EXISTS(SELECT 1 FROM UNNEST(j.referenced_tables) AS r WHERE r.project_id = ? AND r.dataset_id = ?))
      GROUP BY 1
      ORDER BY bytes_billed DESC
      LIMIT {MAX_SPEND_JOBS}",
        SPEND_WINDOW_IN_HOURS + 6
    );
    Some((
        statement,
        vec![
            dataset.to_string(),
            dataset.to_string(),
            project_id.to_string(),
            dataset.to_string(),
        ],
    ))
}

/// Builds the Databricks `system.access.table_lineage` query (`buildDatabricksLineageQuery`).
pub fn build_databricks_lineage_query(lookback_in_seconds: u64, limit: usize) -> String {
    let days = lookback_in_seconds.div_ceil(86_400) + 1;
    format!(
        "SELECT source_table_catalog AS source_catalog, source_table_schema AS source_schema,
      source_table_name AS source_table, target_table_catalog AS target_catalog,
      target_table_schema AS target_schema, target_table_name AS target_table,
      CAST(unix_timestamp(current_timestamp()) - unix_timestamp(MAX(event_time)) AS BIGINT) AS seconds_since_seen,
      MAX_BY(created_by, event_time) AS seen_by
    FROM system.access.table_lineage
    WHERE event_date >= DATE_SUB(CURRENT_DATE(), {days})
      AND event_time > TIMESTAMPADD(SECOND, -{lookback_in_seconds}, CURRENT_TIMESTAMP())
      AND (source_table_catalog = :catalog OR target_table_catalog = :catalog)
      AND created_by <> current_user()
    GROUP BY 1, 2, 3, 4, 5, 6
    ORDER BY seconds_since_seen
    LIMIT {limit}"
    )
}

/// Maps a Glue `TableType` to a Data Asset kind (`readGlueKind`).
pub fn read_glue_kind(table_type: Option<&Value>) -> &'static str {
    if table_type
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("VIRTUAL_VIEW"))
    {
        asset_kind::VIEW
    } else {
        asset_kind::TABLE
    }
}

fn read_text_json(value: Option<&Value>, max_length: usize) -> String {
    match value {
        Some(Value::String(s)) => utf16_prefix(js_trim(s), max_length).to_string(),
        _ => String::new(),
    }
}

fn extract_presto_view_base64(text: &str) -> Option<&str> {
    let lower = text.to_ascii_lowercase();
    let start_idx = lower.find("/*")?;
    let after_open = &text[start_idx + 2..];
    let close_rel = after_open.find("*/")?;
    let inside = after_open[..close_rel].trim();
    let inside_lower = inside.to_ascii_lowercase();
    let after_presto = inside_lower.strip_prefix("presto")?;
    let ws_len = after_presto.len() - after_presto.trim_start().len();
    if ws_len == 0 {
        return None;
    }
    let after_view = after_presto[ws_len..].strip_prefix("view:")?;
    let offset = inside.len() - after_view.len();
    let payload = inside[offset..].trim();
    (!payload.is_empty()).then_some(payload)
}

/// Extracts upstream `(schema, table)` pairs referenced by an AWS Glue `VIRTUAL_VIEW`
/// (`readGlueViewSources`).
pub fn read_glue_view_sources(info: &Value, default_database: &str) -> Vec<(String, String)> {
    if read_glue_kind(info.get("TableType")) != asset_kind::VIEW {
        return Vec::new();
    }
    let view_name = read_text_json(info.get("Name"), MAX_IDENTIFIER_LENGTH);
    let view_database = {
        let db = read_text_json(info.get("DatabaseName"), MAX_IDENTIFIER_LENGTH);
        if db.is_empty() {
            default_database.to_string()
        } else {
            db
        }
    };
    let original_text = info
        .get("ViewOriginalText")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let expanded_text = info
        .get("ViewExpandedText")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");

    let mut sql = String::new();
    let mut default_schema = view_database.clone();

    let presto_b64 = extract_presto_view_base64(original_text);
    if let Some(b64) = presto_b64 {
        let compact: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
        if let Ok(bytes) = BASE64_STANDARD.decode(compact.as_bytes()) {
            if let Ok(decoded) = String::from_utf8(bytes) {
                if let Ok(Value::Object(record)) = serde_json::from_str::<Value>(&decoded) {
                    if let Some(orig_sql) = record.get("originalSql").and_then(Value::as_str) {
                        sql = orig_sql.to_string();
                    }
                    if let Some(schema) = record
                        .get("schema")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        default_schema = schema.to_string();
                    }
                }
            }
        }
    }

    if sql.is_empty() {
        sql = if presto_b64.is_some() {
            expanded_text.to_string()
        } else if !original_text.is_empty() {
            original_text.to_string()
        } else {
            expanded_text.to_string()
        };
    }

    if sql.is_empty() {
        return Vec::new();
    }

    let mut sources = Vec::new();
    let mut seen = HashSet::new();
    for table_ref in
        read_sql_tables_for_dialect(&sql, &BiTableDefaults::default(), SqlTableDialect::Generic)
    {
        let schema_raw = table_ref
            .schema
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&default_schema);
        let schema = utf16_prefix(schema_raw, MAX_IDENTIFIER_LENGTH).to_string();
        let table = utf16_prefix(&table_ref.table, MAX_IDENTIFIER_LENGTH).to_string();
        if schema.is_empty()
            || table.is_empty()
            || (schema.eq_ignore_ascii_case(&view_database)
                && table.eq_ignore_ascii_case(&view_name))
        {
            continue;
        }
        let key = format!("{schema}\0{table}").to_lowercase();
        if seen.insert(key) {
            sources.push((schema, table));
        }
    }
    sources
}

/// Checks whether `value` contains any key in `forbidden` (case-insensitive) or exceeds
/// [`MAX_MONGO_PIPELINE_DEPTH`].
fn contains_any_mongo_key(value: &Value, depth: usize, include_admin_keys: bool) -> bool {
    if depth > MAX_MONGO_PIPELINE_DEPTH {
        return true;
    }
    match value {
        Value::Array(items) => items
            .iter()
            .any(|item| contains_any_mongo_key(item, depth + 1, include_admin_keys)),
        Value::Object(map) => map.iter().any(|(key, item)| {
            let trimmed = key.trim();
            FORBIDDEN_MONGO_PIPELINE_KEYS
                .iter()
                .any(|f| trimmed.eq_ignore_ascii_case(f))
                || (include_admin_keys
                    && FORBIDDEN_MONGO_ADMIN_KEYS
                        .iter()
                        .any(|f| trimmed.eq_ignore_ascii_case(f)))
                || contains_any_mongo_key(item, depth + 1, include_admin_keys)
        }),
        _ => false,
    }
}

/// Server-side MongoDB pipeline guard: forbids stages that write or run arbitrary JS, and caps
/// nesting depth at [`MAX_MONGO_PIPELINE_DEPTH`].
pub fn contains_forbidden_mongo_key(value: &Value, depth: usize) -> bool {
    contains_any_mongo_key(value, depth, false)
}

/// Probe-side MongoDB pipeline guard: forbids stages that write, run arbitrary JS, or read
/// server-wide admin state, while allowing `$lookup`, `$graphLookup`, and `$unionWith` (needed by
/// built-in Orphan Count and custom join pipelines).
pub fn contains_forbidden_mongo_probe_key(value: &Value, depth: usize) -> bool {
    contains_any_mongo_key(value, depth, true)
}

fn read_count_json(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                Some(u)
            } else if let Some(i) = n.as_i64() {
                (i >= 0).then_some(i as u64)
            } else {
                n.as_f64()
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .map(|v| v.floor() as u64)
            }
        }
        Value::String(s) => {
            let t = js_trim(s);
            if t.is_empty() {
                return None;
            }
            if let Ok(u) = t.parse::<u64>() {
                return Some(u);
            }
            t.parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map(|v| v.floor() as u64)
        }
        _ => None,
    }
}

/// Sums `$collStats` documents across all shards (`readMongoCollectionStats`):
/// - `estimated_rows`: sum of `storageStats.count`
/// - `size_in_bytes`: sum of `storageStats.totalSize` (falling back to `storageSize + totalIndexSize`)
/// - `write_count`: sum of `latencyStats.writes.ops`
pub fn read_mongo_collection_stats(docs: &[Value]) -> (Option<u64>, Option<u64>, Option<u64>) {
    let add = |total: Option<u64>, val: Option<u64>| match val {
        None => total,
        Some(v) => Some(total.unwrap_or(0).saturating_add(v)),
    };
    let mut rows = None;
    let mut size = None;
    let mut writes = None;
    for doc in docs {
        let storage = doc.get("storageStats");
        let storage_size = read_count_json(storage.and_then(|s| s.get("storageSize")));
        rows = add(rows, read_count_json(storage.and_then(|s| s.get("count"))));
        let doc_size = read_count_json(storage.and_then(|s| s.get("totalSize"))).or_else(|| {
            storage_size.map(|ss| {
                ss.saturating_add(
                    read_count_json(storage.and_then(|s| s.get("totalIndexSize"))).unwrap_or(0),
                )
            })
        });
        size = add(size, doc_size);
        let write_ops = read_count_json(
            doc.get("latencyStats")
                .and_then(|l| l.get("writes"))
                .and_then(|w| w.get("ops")),
        );
        writes = add(writes, write_ops);
    }
    (rows, size, writes)
}

/// Collapses BSON / JSON Schema type names into a sorted normalized column type string
/// (`readMongoFieldType`).
pub fn read_mongo_field_type(types: &[String]) -> String {
    let mut names = BTreeSet::new();
    for raw in types {
        let lower = raw.trim().to_lowercase();
        if !lower.is_empty() && !MONGO_ABSENT_TYPES.contains(&lower.as_str()) {
            let mapped = if MONGO_NUMBER_TYPES.contains(&lower.as_str()) {
                "number".to_string()
            } else {
                lower
            };
            names.insert(mapped);
        }
    }
    let joined = if names.is_empty() {
        "null".to_string()
    } else {
        names.into_iter().collect::<Vec<_>>().join("|")
    };
    utf16_prefix(&joined, MAX_COLUMN_TYPE_LENGTH).to_string()
}

/// Extracts fields declared by a MongoDB time-series collection's options
/// (`readMongoTimeSeriesFields`).
pub fn read_mongo_time_series_fields(options: Option<&Value>) -> Option<Vec<DatabaseAgentColumn>> {
    let ts = options?.get("timeseries")?;
    let time_field = read_text_json(ts.get("timeField"), MAX_COLUMN_NAME_LENGTH);
    if time_field.is_empty() {
        return None;
    }
    let meta_field = read_text_json(ts.get("metaField"), MAX_COLUMN_NAME_LENGTH);
    let mut cols = vec![DatabaseAgentColumn {
        name: time_field,
        data_type: "date".to_string(),
        is_nullable: false,
        position: 1,
    }];
    if !meta_field.is_empty() {
        cols.push(DatabaseAgentColumn {
            name: meta_field,
            data_type: "mixed".to_string(),
            is_nullable: true,
            position: 2,
        });
    }
    Some(cols)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mongo_collection_stats_sums_shards_and_prefers_total_size_with_write_ops() {
        let shard_a = json!({
            "storageStats": { "count": 30_000, "size": 1_000_000, "totalSize": 200_000 },
            "latencyStats": { "writes": { "ops": 10 } }
        });
        let shard_b = json!({
            "storageStats": { "count": 4_000, "size": 430_690, "storageSize": 30_000, "totalIndexSize": 7_568 },
            "latencyStats": { "writes": { "ops": 3 } }
        });
        assert_eq!(
            read_mongo_collection_stats(&[shard_a, shard_b]),
            (Some(34_000), Some(237_568), Some(13))
        );
    }

    #[test]
    fn mongo_probe_guard_allows_joins_and_rejects_writes_js_and_admin_stages() {
        let lookup = json!({
            "$lookup": {
                "from": "customers",
                "localField": "customer_id",
                "foreignField": "_id",
                "as": "ref"
            }
        });
        let graph = json!({ "$graphLookup": { "from": "nodes" } });
        let union = json!({ "$unionWith": "archive" });
        assert!(!contains_forbidden_mongo_probe_key(&lookup, 0));
        assert!(!contains_forbidden_mongo_probe_key(&graph, 0));
        assert!(!contains_forbidden_mongo_probe_key(&union, 0));

        for forbidden in [
            json!({ "$out": "evil" }),
            json!({ "$merge": "evil" }),
            json!({ "$where": "1==1" }),
            json!({ "$function": { "body": "function(){}" } }),
            json!({ "$collStats": {} }),
            json!({ "$currentOp": {} }),
            json!({ "$shardedDataDistribution": {} }),
        ] {
            assert!(
                contains_forbidden_mongo_probe_key(&forbidden, 0),
                "expected forbidden: {forbidden}"
            );
        }
    }

    #[test]
    fn glue_view_sources_decodes_presto_base64_and_ignores_self() {
        let payload = BASE64_STANDARD.encode(
            json!({
                "originalSql": "SELECT * FROM orders JOIN raw.events ON 1=1",
                "schema": "shop"
            })
            .to_string(),
        );
        let view = json!({
            "Name": "orders_view",
            "DatabaseName": "shop",
            "TableType": "VIRTUAL_VIEW",
            "ViewOriginalText": format!("/* Presto View: {payload} */")
        });
        assert_eq!(
            read_glue_view_sources(&view, "shop"),
            vec![
                ("shop".to_string(), "orders".to_string()),
                ("raw".to_string(), "events".to_string()),
            ]
        );
    }
}
