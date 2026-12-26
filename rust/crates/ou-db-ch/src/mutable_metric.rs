//! `MutableMetricItem` name routing and ClickHouse write/tombstone helpers
//! (`packages/Common/Server/Services/MutableMetricService.ts`,
//! `packages/Common/Server/Utils/Measurement/MeasurementMetricWriter.ts`).
//!
//! Incident, alert, and scheduled-maintenance time-series metrics (`oneuptime.incident.*`,
//! `oneuptime.alert.*`, `oneuptime.scheduled-maintenance.*`) live in ClickHouse's
//! `MutableMetricItem` (`ReplicatedReplacingMergeTree(version)`) table so recomputed
//! measurements (MTTA, MTTR, durations, counts) can be updated or tombstoned without
//! leaving stale values behind.

use crate::client::{ClickHouseClient, ClickHouseError};
use crate::insert_refusals::of_kept_rows;
use crate::settings::QuerySettings;
use crate::statement::{
    format_clickhouse_datetime, format_clickhouse_datetime64, ChParamType, ParamOptions, Statement,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Exact metric name prefixes stored in ClickHouse `MutableMetricItem`
/// (`MutableMetricService.mutableMetricNamePrefixes`).
///
/// Note: `oneuptime.slo.*` and `oneuptime.monitor.*` are append-only in `MetricItemV3`,
/// NOT `MutableMetricItem`.
pub const MUTABLE_METRIC_NAME_PREFIXES: &[&str] = &[
    "oneuptime.incident.",
    "oneuptime.alert.",
    "oneuptime.scheduled-maintenance.",
];

/// Default retention days for mutable measurement metrics (`DEFAULT_METRIC_RETENTION_IN_DAYS`).
pub const DEFAULT_MUTABLE_METRIC_RETENTION_DAYS: i64 = 180;

/// Returns `true` when `metric_name` belongs in ClickHouse `MutableMetricItem`
/// (`MutableMetricService.isMutableMetricName`).
pub fn is_mutable_metric_name(metric_name: &str) -> bool {
    !metric_name.is_empty()
        && MUTABLE_METRIC_NAME_PREFIXES
            .iter()
            .any(|prefix| metric_name.starts_with(prefix))
}

/// Returns `true` when `names` is non-empty and every name matches [`is_mutable_metric_name`].
pub fn all_mutable_metric_names(names: &[String]) -> bool {
    !names.is_empty() && names.iter().all(|n| is_mutable_metric_name(n))
}

/// Generates a strictly monotonic microsecond-resolution version for `MutableMetricItem`
/// (`Date.now() * 1000 + subms` guaranteed monotonic within process).
pub fn next_mutable_metric_version() -> u64 {
    static LAST_VERSION: AtomicU64 = AtomicU64::new(0);
    let micros = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(1);
    let mut prev = LAST_VERSION.load(Ordering::Relaxed);
    loop {
        let next = micros.max(prev.saturating_add(1));
        match LAST_VERSION.compare_exchange_weak(prev, next, Ordering::SeqCst, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(observed) => prev = observed,
        }
    }
}

/// One metric point written into ClickHouse `MutableMetricItem`.
#[derive(Debug, Clone)]
pub struct MutableMetricPoint {
    /// Metric name (e.g. `oneuptime.incident.time-to-acknowledge`).
    pub name: String,
    /// Stable point identifier within `(projectId, name, primaryEntityType, primaryEntityId)`
    /// (e.g. `measurement:<measurementId>` or `incident:<incidentId>`).
    pub metric_point_id: String,
    /// Metric point type (`"Sum"` or `"Gauge"`, defaults to `"Sum"`).
    pub metric_point_type: String,
    /// Point timestamp.
    pub time: DateTime<Utc>,
    /// Numeric value.
    pub value: f64,
    /// String attributes map.
    pub attributes: BTreeMap<String, String>,
}

/// Inserts live points into `MutableMetricItem` with a monotonic `version`.
pub async fn insert_mutable_metric_points(
    client: &ClickHouseClient,
    project_id: &str,
    primary_entity_type: &str,
    primary_entity_id: &str,
    points: &[MutableMetricPoint],
    retention_days: i64,
) -> Result<usize, ClickHouseError> {
    if points.is_empty() {
        return Ok(0);
    }
    let now = Utc::now();
    let effective_retention = if retention_days > 0 {
        retention_days
    } else {
        DEFAULT_MUTABLE_METRIC_RETENTION_DAYS
    };
    let retention_dt = format_clickhouse_datetime(now + ChronoDuration::days(effective_retention));
    let created_at = format_clickhouse_datetime(now);

    let mut payload = Vec::with_capacity(points.len().saturating_mul(256));
    let mut written = 0usize;
    for pt in points {
        if !pt.value.is_finite() || pt.name.is_empty() || pt.metric_point_id.is_empty() {
            continue;
        }
        let version = next_mutable_metric_version();
        let time_ns = pt.time.timestamp_nanos_opt().unwrap_or(0).max(0) as u64;
        let attr_keys: Vec<&String> = pt.attributes.keys().collect();
        let row = json!({
            "_id": format!("{}-{}-{}", primary_entity_id, pt.metric_point_id, version),
            "createdAt": created_at,
            "projectId": project_id,
            "primaryEntityId": primary_entity_id,
            "primaryEntityType": primary_entity_type,
            "name": pt.name,
            "metricPointId": pt.metric_point_id,
            "metricPointType": if pt.metric_point_type.is_empty() { "Sum" } else { pt.metric_point_type.as_str() },
            "time": format_clickhouse_datetime64(pt.time),
            "timeUnixNano": time_ns,
            "attributes": pt.attributes,
            "attributeKeys": attr_keys,
            "value": pt.value,
            "version": version,
            "isDeleted": false,
            "retentionDate": retention_dt,
        });
        serde_json::to_writer(&mut payload, &row)
            .map_err(|e| ClickHouseError::Protocol(e.to_string()))?;
        payload.push(b'\n');
        written += 1;
    }

    if written > 0 {
        let written = client.insert_json_each_row_bytes("MutableMetricItem", &payload);
        of_kept_rows(written).await?;
    }
    Ok(written)
}

/// Replaces the active `MutableMetricItem` points for one entity across `managed_metric_names`
/// (`MutableMetricService.replaceEntityMetrics`), writing tombstones (`isDeleted = true`) for
/// any previously live `(name, metricPointId)` no longer in `new_points`.
pub async fn replace_entity_mutable_metrics(
    client: &ClickHouseClient,
    project_id: &str,
    primary_entity_type: &str,
    primary_entity_id: &str,
    managed_metric_names: &[String],
    new_points: &[MutableMetricPoint],
    retention_days: i64,
) -> Result<usize, ClickHouseError> {
    if managed_metric_names.is_empty() && new_points.is_empty() {
        return Ok(0);
    }

    let mut all_names: Vec<String> = managed_metric_names.to_vec();
    for pt in new_points {
        if !all_names.contains(&pt.name) {
            all_names.push(pt.name.clone());
        }
    }

    // Query currently live `(name, metricPointId)` for this entity so stale ones get tombstoned.
    let mut existing_live: HashSet<(String, String)> = HashSet::new();
    if !all_names.is_empty() {
        let mut stmt = Statement::from_sql(
            "SELECT name, metricPointId FROM (\
             SELECT name, metricPointId, argMax(isDeleted, version) AS isDeleted \
             FROM ",
        );
        stmt.push_identifier(client.database());
        stmt.push_sql(".MutableMetricItem WHERE projectId = ");
        stmt.push_param(ChParamType::String, project_id.to_string());
        stmt.push_sql(" AND primaryEntityType = ");
        stmt.push_param(ChParamType::String, primary_entity_type.to_string());
        stmt.push_sql(" AND primaryEntityId = ");
        stmt.push_param(ChParamType::String, primary_entity_id.to_string());
        stmt.push_sql(" AND name IN ");
        stmt.push_text_array_param(&all_names, ParamOptions::plain());
        stmt.push_sql(" GROUP BY name, metricPointId) WHERE isDeleted = false");

        let rows = client
            .reading_from_primary()
            .query_statement_json_values(&stmt, &QuerySettings::interactive())
            .await?;
        for r in rows {
            if let (Some(n), Some(pid)) = (
                r.get("name").and_then(Value::as_str),
                r.get("metricPointId").and_then(Value::as_str),
            ) {
                existing_live.insert((n.to_string(), pid.to_string()));
            }
        }
    }

    let incoming_keys: HashSet<(String, String)> = new_points
        .iter()
        .map(|p| (p.name.clone(), p.metric_point_id.clone()))
        .collect();

    let now = Utc::now();
    let effective_retention = if retention_days > 0 {
        retention_days
    } else {
        DEFAULT_MUTABLE_METRIC_RETENTION_DAYS
    };
    let retention_dt = format_clickhouse_datetime(now + ChronoDuration::days(effective_retention));
    let created_at = format_clickhouse_datetime(now);

    let mut payload = Vec::new();
    let mut written = 0usize;

    // 1. Tombstone removed points (`isDeleted = true`, `value = 0`, `attributes = {}`).
    for (name, point_id) in existing_live {
        if incoming_keys.contains(&(name.clone(), point_id.clone())) {
            continue;
        }
        let version = next_mutable_metric_version();
        let time_ns = now.timestamp_nanos_opt().unwrap_or(0).max(0) as u64;
        let tombstone = json!({
            "_id": format!("{}-{}-del-{}", primary_entity_id, point_id, version),
            "createdAt": created_at,
            "projectId": project_id,
            "primaryEntityId": primary_entity_id,
            "primaryEntityType": primary_entity_type,
            "name": name,
            "metricPointId": point_id,
            "metricPointType": "Sum",
            "time": format_clickhouse_datetime64(now),
            "timeUnixNano": time_ns,
            "attributes": {},
            "attributeKeys": [],
            "value": 0.0,
            "version": version,
            "isDeleted": true,
            "retentionDate": retention_dt,
        });
        serde_json::to_writer(&mut payload, &tombstone)
            .map_err(|e| ClickHouseError::Protocol(e.to_string()))?;
        payload.push(b'\n');
        written += 1;
    }

    // 2. Write fresh live points.
    for pt in new_points {
        if !pt.value.is_finite() || pt.name.is_empty() || pt.metric_point_id.is_empty() {
            continue;
        }
        let version = next_mutable_metric_version();
        let time_ns = pt.time.timestamp_nanos_opt().unwrap_or(0).max(0) as u64;
        let attr_keys: Vec<&String> = pt.attributes.keys().collect();
        let row = json!({
            "_id": format!("{}-{}-{}", primary_entity_id, pt.metric_point_id, version),
            "createdAt": created_at,
            "projectId": project_id,
            "primaryEntityId": primary_entity_id,
            "primaryEntityType": primary_entity_type,
            "name": pt.name,
            "metricPointId": pt.metric_point_id,
            "metricPointType": if pt.metric_point_type.is_empty() { "Sum" } else { pt.metric_point_type.as_str() },
            "time": format_clickhouse_datetime64(pt.time),
            "timeUnixNano": time_ns,
            "attributes": pt.attributes,
            "attributeKeys": attr_keys,
            "value": pt.value,
            "version": version,
            "isDeleted": false,
            "retentionDate": retention_dt,
        });
        serde_json::to_writer(&mut payload, &row)
            .map_err(|e| ClickHouseError::Protocol(e.to_string()))?;
        payload.push(b'\n');
        written += 1;
    }

    if written > 0 {
        let written = client.insert_json_each_row_bytes("MutableMetricItem", &payload);
        of_kept_rows(written).await?;
    }
    Ok(written)
}

/// Writes the live points `names` of one entity again without the attributes that `is_told`
/// refuses, for the points that cannot be worked out again from what the database holds. One that
/// has none of them is left as it is.
pub async fn take_attributes_off_points(
    client: &ClickHouseClient,
    project_id: &str,
    primary_entity_type: &str,
    primary_entity_id: &str,
    names: &[String],
    is_told: fn(&str) -> bool,
    retention_days: i64,
) -> Result<usize, ClickHouseError> {
    let mut stmt = Statement::from_sql(
        "SELECT * FROM (\
         SELECT name, metricPointId, \
         ifNull(argMax(metricPointType, version), '') AS metricPointType, \
         toString(toUnixTimestamp64Nano(argMax(time, version))) AS nanoseconds, \
         argMax(value, version) AS value, argMax(attributes, version) AS attributes, \
         argMax(isDeleted, version) AS isDeleted FROM ",
    );
    stmt.push_identifier(client.database());
    stmt.push_sql(".MutableMetricItem WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND primaryEntityType = ");
    stmt.push_param(ChParamType::String, primary_entity_type.to_string());
    stmt.push_sql(" AND primaryEntityId = ");
    stmt.push_param(ChParamType::String, primary_entity_id.to_string());
    stmt.push_sql(" AND name IN ");
    stmt.push_text_array_param(names, ParamOptions::plain());
    stmt.push_sql(" GROUP BY name, metricPointId) WHERE isDeleted = false");
    let rows = client
        .reading_from_primary()
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;

    let mut points = Vec::new();
    for row in rows {
        let text = |column: &str| row[column].as_str().unwrap_or_default().to_string();
        let mut attributes: BTreeMap<String, String> =
            serde_json::from_value(row["attributes"].clone())
                .map_err(|error| ClickHouseError::Protocol(error.to_string()))?;
        let had = attributes.len();
        attributes.retain(|name, _| is_told(name));
        let (Some(value), Ok(nanoseconds)) =
            (row["value"].as_f64(), text("nanoseconds").parse::<i64>())
        else {
            continue;
        };
        if attributes.len() < had {
            points.push(MutableMetricPoint {
                name: text("name"),
                metric_point_id: text("metricPointId"),
                metric_point_type: text("metricPointType"),
                time: DateTime::from_timestamp_nanos(nanoseconds),
                value,
                attributes,
            });
        }
    }
    insert_mutable_metric_points(
        client,
        project_id,
        primary_entity_type,
        primary_entity_id,
        &points,
        retention_days,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ClickHouseConfig;
    use ou_config::ClickHouseReadEndpoint;
    use parking_lot::Mutex;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// A ClickHouse that takes every insert and answers every read the same.
    struct MockServer {
        url: String,
        inserts: Arc<Mutex<Vec<String>>>,
        serving: tokio::task::JoinHandle<()>,
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            self.serving.abort();
        }
    }

    async fn spawn_mock_mutable_server(
        read_status: &'static str,
        read_body: &'static str,
    ) -> Result<MockServer, Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let inserts: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&inserts);
        let serving = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut raw = Vec::new();
                let mut buf = [0_u8; 4096];
                while let Ok(n) = sock.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&raw[..pos]).to_string();
                        let header = |name: &str| {
                            head.lines()
                                .filter_map(|l| l.split_once(':'))
                                .find(|(k, _)| k.trim().eq_ignore_ascii_case(name))
                                .map(|(_, v)| v.trim().to_string())
                                .unwrap_or_default()
                        };
                        let len: usize = header("content-length").parse().unwrap_or(0);
                        let body_start = pos + 4;
                        while raw.len() < body_start + len {
                            let Ok(m) = sock.read(&mut buf).await else {
                                break;
                            };
                            if m == 0 {
                                break;
                            }
                            raw.extend_from_slice(&buf[..m]);
                        }
                        let end = (body_start + len).min(raw.len());
                        let mut body_bytes = raw[body_start..end].to_vec();
                        if header("content-encoding") == "gzip" {
                            if let Ok(decompressed) =
                                crate::gzip_decompress_bounded(&body_bytes, 1024 * 1024)
                            {
                                body_bytes = decompressed;
                            }
                        }
                        let req_line = head.lines().next().unwrap_or_default();
                        let (status, resp_body) = if req_line.contains("INSERT") {
                            seen.lock()
                                .push(String::from_utf8_lossy(&body_bytes).into_owned());
                            ("200 OK", "")
                        } else {
                            (read_status, read_body)
                        };
                        let resp = format!(
                            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                            resp_body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        break;
                    }
                }
            }
        });
        Ok(MockServer {
            url: format!("http://{addr}"),
            inserts,
            serving,
        })
    }

    #[test]
    fn mutable_metric_name_helpers_and_monotonic_versions() {
        assert!(is_mutable_metric_name("oneuptime.incident.mttr"));
        assert!(is_mutable_metric_name("oneuptime.alert.count"));
        assert!(is_mutable_metric_name(
            "oneuptime.scheduled-maintenance.duration"
        ));
        assert!(!is_mutable_metric_name(""));
        assert!(!is_mutable_metric_name("oneuptime.slo.burn"));

        assert!(!all_mutable_metric_names(&[]));
        assert!(all_mutable_metric_names(&[
            "oneuptime.incident.mtta".to_string(),
            "oneuptime.alert.mtta".to_string(),
        ]));
        assert!(!all_mutable_metric_names(&[
            "oneuptime.incident.mtta".to_string(),
            "oneuptime.monitor.uptime".to_string(),
        ]));

        let v1 = next_mutable_metric_version();
        let v2 = next_mutable_metric_version();
        assert!(v2 > v1);
    }

    #[tokio::test]
    async fn insert_and_replace_mutable_metrics_handle_empty_invalid_and_tombstones(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let existing_json = concat!(
            r#"{"name":"oneuptime.incident.mtta","metricPointId":"stale-1"}"#,
            "\n",
            r#"{"name":"oneuptime.incident.mtta","metricPointId":"keep-1"}"#,
            "\n"
        );
        let server = spawn_mock_mutable_server("200 OK", existing_json).await?;
        let client = ClickHouseClient::new(ClickHouseConfig::new(server.url.clone()))?;
        let inserts = &server.inserts;
        let now = Utc::now();

        // Empty inputs short-circuit without HTTP calls.
        assert_eq!(
            insert_mutable_metric_points(&client, "p1", "Incident", "inc-1", &[], 30).await?,
            0
        );
        assert_eq!(
            replace_entity_mutable_metrics(&client, "p1", "Incident", "inc-1", &[], &[], 30)
                .await?,
            0
        );
        assert!(inserts.lock().is_empty());

        // Non-finite values and empty name/point_id are skipped; valid point uses default retention & Sum.
        let pts = vec![
            MutableMetricPoint {
                name: "oneuptime.incident.mtta".into(),
                metric_point_id: "nan".into(),
                metric_point_type: "Gauge".into(),
                time: now,
                value: f64::NAN,
                attributes: BTreeMap::new(),
            },
            MutableMetricPoint {
                name: String::new(),
                metric_point_id: "empty-name".into(),
                metric_point_type: "Sum".into(),
                time: now,
                value: 1.0,
                attributes: BTreeMap::new(),
            },
            MutableMetricPoint {
                name: "oneuptime.incident.mtta".into(),
                metric_point_id: "keep-1".into(),
                metric_point_type: String::new(),
                time: now,
                value: 12.5,
                attributes: BTreeMap::from([("env".to_string(), "prod".to_string())]),
            },
        ];
        let inserted =
            insert_mutable_metric_points(&client, "p1", "Incident", "inc-1", &pts, 0).await?;
        assert_eq!(inserted, 1);
        let first_payload = inserts.lock()[0].clone();
        let row: Value = serde_json::from_str(first_payload.trim())?;
        assert_eq!(row["metricPointType"], "Sum");
        assert_eq!(row["isDeleted"], false);

        // Replace writes tombstone for stale-1 and live rows for keep-1 + new-metric (skips NaN).
        let replace_pts = vec![
            MutableMetricPoint {
                name: "oneuptime.incident.mtta".into(),
                metric_point_id: "keep-1".into(),
                metric_point_type: String::new(),
                time: now,
                value: 20.0,
                attributes: BTreeMap::new(),
            },
            MutableMetricPoint {
                name: "oneuptime.incident.mttr".into(),
                metric_point_id: "new-1".into(),
                metric_point_type: "Gauge".into(),
                time: now,
                value: 45.0,
                attributes: BTreeMap::new(),
            },
            MutableMetricPoint {
                name: "oneuptime.incident.mttr".into(),
                metric_point_id: "bad-inf".into(),
                metric_point_type: "Gauge".into(),
                time: now,
                value: f64::INFINITY,
                attributes: BTreeMap::new(),
            },
        ];
        let written = replace_entity_mutable_metrics(
            &client,
            "p1",
            "Incident",
            "inc-1",
            &["oneuptime.incident.mtta".to_string()],
            &replace_pts,
            0,
        )
        .await?;
        // 1 tombstone (stale-1) + 2 valid new points.
        assert_eq!(written, 3);
        let replace_payload = inserts.lock()[1].clone();
        let rows: Vec<Value> = replace_payload
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        assert_eq!(rows.len(), 3);
        assert!(rows
            .iter()
            .any(|r| r["metricPointId"] == "stale-1" && r["isDeleted"] == true));
        assert!(rows
            .iter()
            .any(|r| r["metricPointId"] == "keep-1" && r["isDeleted"] == false));
        assert!(rows
            .iter()
            .any(|r| r["metricPointId"] == "new-1" && r["metricPointType"] == "Gauge"));
        Ok(())
    }

    /// A point is written again as it was, without what may no longer be read of it; one that
    /// says nothing of that is not written.
    #[tokio::test]
    async fn attributes_are_taken_off_the_points_that_have_them(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let stored = [
            json!({
                "name": "oneuptime.incident.severity-change", "metricPointId": "severity-change:1",
                "metricPointType": "Sum", "nanoseconds": "1798192800123456789", "value": 1.0,
                "attributes": { "incidentId": "inc-1", "ownerUserNames": "Ada Lovelace" },
                "isDeleted": false,
            }),
            json!({
                "name": "oneuptime.incident.time-to-rca", "metricPointId": "time-to-rca",
                "metricPointType": "Sum", "nanoseconds": "1798192800000000000", "value": 90.0,
                "attributes": { "incidentId": "inc-1" }, "isDeleted": false,
            }),
        ];
        let lines: String = stored.iter().map(|row| format!("{row}\n")).collect();
        let server = spawn_mock_mutable_server("200 OK", lines.leak()).await?;
        let client = ClickHouseClient::new(ClickHouseConfig::new(server.url.clone()))?;
        let names = ["oneuptime.incident.severity-change".to_string()];
        let written = take_attributes_off_points(
            &client,
            "p1",
            "Incident",
            "inc-1",
            &names,
            |name| name == "incidentId",
            30,
        )
        .await?;
        assert_eq!(written, 1);
        let rows: Vec<Value> = server.inserts.lock()[0]
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row["metricPointId"], "severity-change:1");
        assert_eq!(row["attributes"], json!({ "incidentId": "inc-1" }));
        assert_eq!(row["attributeKeys"], json!(["incidentId"]));
        assert_eq!(row["timeUnixNano"], json!(1_798_192_800_123_456_789_u64));
        assert_eq!(
            (&row["value"], &row["isDeleted"]),
            (&json!(1.0), &json!(false))
        );
        Ok(())
    }

    /// Replaces what `inc-1` measured by `new-1`.
    async fn replace_by_one(client: &ClickHouseClient) -> Result<usize, ClickHouseError> {
        let point = MutableMetricPoint {
            name: "oneuptime.incident.mtta".into(),
            metric_point_id: "new-1".into(),
            metric_point_type: "Gauge".into(),
            time: Utc::now(),
            value: 10.0,
            attributes: BTreeMap::new(),
        };
        let managed = ["oneuptime.incident.mtta".to_string()];
        replace_entity_mutable_metrics(client, "p1", "Incident", "inc-1", &managed, &[point], 30)
            .await
    }

    /// What is no longer measured is taken back whatever a read replica knows of it: one that
    /// lags behind would leave it on charts until its retention date.
    #[tokio::test]
    async fn what_to_take_back_is_read_from_the_primary() -> Result<(), Box<dyn std::error::Error>>
    {
        let stale = "{\"name\":\"oneuptime.incident.mtta\",\"metricPointId\":\"stale-1\"}\n";
        let primary = spawn_mock_mutable_server("200 OK", stale).await?;
        let lagging = spawn_mock_mutable_server("200 OK", "").await?;
        let mut config = ClickHouseConfig::new(primary.url.clone());
        config.read_endpoint = Some(ClickHouseReadEndpoint {
            url: lagging.url.clone(),
            username: "reader".to_string(),
            password: "r-key".to_string(),
        });

        assert_eq!(replace_by_one(&ClickHouseClient::new(config)?).await?, 2);
        let rows: Vec<Value> = primary.inserts.lock()[0]
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        let written: Vec<(&Value, &Value)> = rows
            .iter()
            .map(|row| (&row["metricPointId"], &row["isDeleted"]))
            .collect();
        assert_eq!(
            written,
            [
                (&json!("stale-1"), &json!(true)),
                (&json!("new-1"), &json!(false))
            ]
        );
        Ok(())
    }

    /// Where ClickHouse cannot say what is measured, nothing is written, and the caller is told:
    /// the new points alone would leave those they replace on charts beside them.
    #[tokio::test]
    async fn nothing_is_replaced_when_what_to_take_back_cannot_be_read(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let server = spawn_mock_mutable_server(
            "500 Internal Server Error",
            "Code: 241. DB::Exception: Memory limit (total) exceeded",
        )
        .await?;
        let client = ClickHouseClient::new(ClickHouseConfig::new(server.url.clone()))?;

        let refused = replace_by_one(&client).await;
        assert!(
            refused
                .as_ref()
                .is_err_and(|error| error.to_string().contains("Memory limit")),
            "{refused:?}"
        );
        assert!(server.inserts.lock().is_empty());
        Ok(())
    }
}
