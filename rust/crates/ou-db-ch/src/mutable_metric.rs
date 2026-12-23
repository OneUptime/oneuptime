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
        client
            .insert_json_each_row_bytes("MutableMetricItem", &payload)
            .await?;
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
        client
            .insert_json_each_row_bytes("MutableMetricItem", &payload)
            .await?;
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ClickHouseConfig;
    use ou_config::ClickHouseReadEndpoint;
    use parking_lot::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_mock_mutable_server(
        query_rows_body: &'static str,
    ) -> Result<
        (
            ClickHouseClient,
            Arc<Mutex<Vec<String>>>,
            tokio::task::JoinHandle<()>,
        ),
        Box<dyn std::error::Error>,
    > {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let inserts: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&inserts);
        let handle = tokio::spawn(async move {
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
                        let resp_body = if req_line.contains("INSERT") {
                            seen.lock()
                                .push(String::from_utf8_lossy(&body_bytes).into_owned());
                            ""
                        } else {
                            query_rows_body
                        };
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                            resp_body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        break;
                    }
                }
            }
        });
        let client = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{addr}")))?;
        Ok((client, inserts, handle))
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
        let (client, inserts, handle) = spawn_mock_mutable_server(existing_json).await?;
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

        handle.abort();
        Ok(())
    }

    #[tokio::test]
    async fn replace_entity_mutable_metrics_reads_primary_and_propagates_read_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. Verify read hits primary even when a replica read endpoint is configured.
        let existing_json =
            "{\"name\":\"oneuptime.incident.mtta\",\"metricPointId\":\"stale-1\"}\n";
        let primary_listener = TcpListener::bind("127.0.0.1:0").await?;
        let primary_addr = primary_listener.local_addr()?;
        let replica_listener = TcpListener::bind("127.0.0.1:0").await?;
        let replica_addr = replica_listener.local_addr()?;

        let primary_reads = Arc::new(AtomicUsize::new(0));
        let replica_hits = Arc::new(AtomicUsize::new(0));
        let inserts: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

        let pr_count = Arc::clone(&primary_reads);
        let pr_inserts = Arc::clone(&inserts);
        let primary_task = tokio::spawn(async move {
            while let Ok((mut sock, _)) = primary_listener.accept().await {
                let mut raw = Vec::new();
                let mut buf = [0_u8; 4096];
                while let Ok(n) = sock.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&raw[..pos]).to_string();
                        let len: usize = head
                            .lines()
                            .filter_map(|l| l.split_once(':'))
                            .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
                            .and_then(|(_, v)| v.trim().parse().ok())
                            .unwrap_or(0);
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
                        let req_line = head.lines().next().unwrap_or_default();
                        let resp_body = if req_line.contains("INSERT") {
                            let end = (body_start + len).min(raw.len());
                            pr_inserts
                                .lock()
                                .push(String::from_utf8_lossy(&raw[body_start..end]).into_owned());
                            ""
                        } else {
                            pr_count.fetch_add(1, Ordering::SeqCst);
                            existing_json
                        };
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                            resp_body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        break;
                    }
                }
            }
        });

        let rep_count = Arc::clone(&replica_hits);
        let replica_task = tokio::spawn(async move {
            while let Ok((mut sock, _)) = replica_listener.accept().await {
                rep_count.fetch_add(1, Ordering::SeqCst);
                let resp = "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 4\r\nConnection: close\r\n\r\nfail";
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let mut cfg = ClickHouseConfig::new(format!("http://{primary_addr}"));
        cfg.read_endpoint = Some(ClickHouseReadEndpoint {
            url: format!("http://{replica_addr}"),
            username: "reader".to_string(),
            password: "secret".to_string(),
        });
        let client = ClickHouseClient::new(cfg)?;
        let written = replace_entity_mutable_metrics(
            &client,
            "p1",
            "Incident",
            "inc-1",
            &["oneuptime.incident.mtta".to_string()],
            &[],
            30,
        )
        .await?;
        assert_eq!(written, 1, "stale-1 must be tombstoned from primary read");
        assert_eq!(primary_reads.load(Ordering::SeqCst), 1);
        assert_eq!(replica_hits.load(Ordering::SeqCst), 0);
        assert_eq!(inserts.lock().len(), 1);
        primary_task.abort();
        replica_task.abort();

        // 2. Verify ClickHouse read error is propagated instead of swallowing & skipping tombstones.
        let fail_listener = TcpListener::bind("127.0.0.1:0").await?;
        let fail_addr = fail_listener.local_addr()?;
        let fail_inserts = Arc::new(AtomicUsize::new(0));
        let fail_ins_c = Arc::clone(&fail_inserts);
        let fail_task = tokio::spawn(async move {
            while let Ok((mut sock, _)) = fail_listener.accept().await {
                let mut buf = [0_u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]);
                if head.contains("INSERT") {
                    fail_ins_c.fetch_add(1, Ordering::SeqCst);
                }
                let resp = "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 16\r\nConnection: close\r\n\r\nclickhouse error";
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        let fail_client = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{fail_addr}")))?;
        let err = replace_entity_mutable_metrics(
            &fail_client,
            "p1",
            "Incident",
            "inc-1",
            &["oneuptime.incident.mtta".to_string()],
            &[MutableMetricPoint {
                name: "oneuptime.incident.mtta".into(),
                metric_point_id: "new-1".into(),
                metric_point_type: "Gauge".into(),
                time: Utc::now(),
                value: 10.0,
                attributes: BTreeMap::new(),
            }],
            30,
        )
        .await;
        assert!(err.is_err(), "read failure must propagate instead of silently dropping tombstones");
        assert_eq!(
            fail_inserts.load(Ordering::SeqCst),
            0,
            "must not insert when existing live point query fails"
        );
        fail_task.abort();
        Ok(())
    }
}
