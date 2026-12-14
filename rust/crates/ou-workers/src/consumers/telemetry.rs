//! `Telemetry` queue consumer (`QueueName::Telemetry`).
//!
//! Handles `TelemetryIngestJobData` by `type`:
//! `Logs`, `Traces`, `Metrics`, `Profiles`, `Syslog`, `SyslogStaged`,
//! `SecurityEvents`, `SecurityEventsStaged`, `FluentLogs`, `FluentLogsStaged`,
//! `KubernetesCostIngest`, `KubernetesCostIngestStaged`, and
//! `ProductAnalyticsEvents`.
//!
//! - Reads and optionally gunzips staged payloads from Valkey `bodyKey`.
//! - Persists normalized rows to ClickHouse when rows are present.
//! - Deletes `bodyKey` ONLY on success or non-actionable drop; preserves
//!   `bodyKey` on retryable ClickHouse failure.
//! - Sets [`TELEMETRY_INSERT_BACKPRESSURE_KEY`] in Valkey/cache on ClickHouse
//!   storage refusal / outage so KEDA pauses autoscaling into an overloaded CH.

use crate::backlog::TELEMETRY_INSERT_BACKPRESSURE_KEY;
use crate::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use crate::executors::support::ExecutorDeps;
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use flate2::read::GzDecoder;
use fred::interfaces::KeysInterface;
use ou_db_ch::ClickHouseError;
use serde_json::{Map, Value};
use std::io::Read;
use std::time::Duration;
use uuid::Uuid;

/// Queue-level handler name registered on `QueueName::Telemetry`.
pub const TELEMETRY_HANDLER_NAME: &str = "Telemetry";
/// Alternate explicit job name for telemetry processing.
pub const PROCESS_TELEMETRY_JOB_NAME: &str = "ProcessTelemetry";

/// Backpressure window (2 minutes, matching `BACKPRESSURE_WINDOW_MS` in TS).
pub const BACKPRESSURE_WINDOW: Duration = Duration::from_secs(120);

/// Maximum decoded staged payload size (64 MiB).
const MAX_DECODED_BYTES: u64 = 64 * 1024 * 1024;
const DEFAULT_RETENTION_DAYS: i64 = 15;

/// Queue consumer for `QueueName::Telemetry`.
#[derive(Debug, Clone)]
pub struct TelemetryConsumer {
    deps: ExecutorDeps,
}

impl TelemetryConsumer {
    /// Creates a [`TelemetryConsumer`] backed by `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl WorkerJobHandler for TelemetryConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let data = unwrap_data(&ctx.payload);
        let Some(telemetry_type) = data.get("type").and_then(Value::as_str) else {
            tracing::warn!("Telemetry: dropping job missing 'type' field");
            return Ok(());
        };

        let Some(target_table) = target_clickhouse_table(telemetry_type) else {
            return Err(HandlerError::Failed(format!(
                "Unknown telemetry type: {telemetry_type}"
            )));
        };

        let body_key = data
            .get("bodyKey")
            .and_then(Value::as_str)
            .filter(|k| !k.is_empty());
        let content_encoding = data.get("contentEncoding").and_then(Value::as_str);
        let project_id = data
            .get("projectId")
            .and_then(Value::as_str)
            .unwrap_or_default();

        // 1. Resolve payload JSON from Valkey `bodyKey` (with optional gunzip) or inline fields.
        let decoded_value: Option<Value> = if let Some(key) = body_key {
            let raw = read_staged_body(&self.deps, key).await?;
            let Some(bytes) = raw else {
                tracing::warn!(
                    body_key = key,
                    "Telemetry: staged bodyKey expired or missing; dropping"
                );
                return Ok(());
            };
            let plain = maybe_gunzip(&bytes, content_encoding).map_err(|err| {
                tracing::warn!(body_key = key, error = %err, "Telemetry: malformed gzip payload");
                err
            });
            match plain {
                Ok(plain_bytes) => match serde_json::from_slice::<Value>(&plain_bytes) {
                    Ok(v) => Some(v),
                    Err(err) => {
                        // Malformed JSON is non-actionable: drop and reclaim bodyKey.
                        tracing::warn!(body_key = key, error = %err, "Telemetry: malformed staged JSON; dropping");
                        delete_staged_body(&self.deps, key).await;
                        return Ok(());
                    }
                },
                Err(_) => {
                    // Corrupt gzip bytes will never decode on retry -> non-actionable drop.
                    delete_staged_body(&self.deps, key).await;
                    return Ok(());
                }
            }
        } else {
            inline_payload_for_type(telemetry_type, data).cloned()
        };

        // 2. Extract and normalize ClickHouse rows for this telemetry signal.
        let rows = match decoded_value.as_ref() {
            Some(val) => extract_signal_rows(telemetry_type, project_id, val),
            None => Vec::new(),
        };

        if rows.is_empty() {
            // Non-actionable empty batch -> reclaim bodyKey and ack.
            if let Some(key) = body_key {
                delete_staged_body(&self.deps, key).await;
            }
            return Ok(());
        }

        // 3. Persist to ClickHouse. On failure, keep bodyKey and mark backpressure!
        let Some(ch) = &self.deps.clickhouse else {
            record_clickhouse_backpressure(&self.deps).await;
            return Err(HandlerError::Failed(
                "Telemetry: ClickHouse client is not configured".to_string(),
            ));
        };

        let mut ndjson = Vec::with_capacity(rows.len() * 256);
        for row in rows {
            let line = serde_json::to_string(&Value::Object(row)).map_err(|err| {
                HandlerError::Failed(format!("Telemetry: failed to encode row: {err}"))
            })?;
            ndjson.extend_from_slice(line.as_bytes());
            ndjson.push(b'\n');
        }

        if let Err(err) = ch.insert_json_each_row_bytes(target_table, &ndjson).await {
            if is_storage_refusal(&err) {
                record_clickhouse_backpressure(&self.deps).await;
            }
            // IMPORTANT: Do NOT delete `bodyKey` on retryable ClickHouse failure!
            return Err(HandlerError::Failed(format!(
                "Telemetry ({telemetry_type}): ClickHouse insert into {target_table} failed: {err}"
            )));
        }

        // 4. Reclaim staged bodyKey ONLY after ClickHouse persistence succeeded.
        if let Some(key) = body_key {
            delete_staged_body(&self.deps, key).await;
        }
        Ok(())
    }
}

pub(crate) fn target_clickhouse_table(telemetry_type: &str) -> Option<&'static str> {
    match telemetry_type {
        "Logs" | "Syslog" | "SyslogStaged" | "FluentLogs" | "FluentLogsStaged" => Some("LogItemV3"),
        "Traces" => Some("SpanItemV3"),
        "Metrics" => Some("MetricItemV3"),
        "Profiles" => Some("ProfileItemV3"),
        "SecurityEvents" | "SecurityEventsStaged" => Some("SecurityEventItemV1"),
        "KubernetesCostIngest" | "KubernetesCostIngestStaged" => Some("KubernetesCostAllocationV1"),
        "ProductAnalyticsEvents" => Some("RumProductAnalyticsEventV1"),
        _ => None,
    }
}

fn inline_payload_for_type<'a>(telemetry_type: &str, data: &'a Value) -> Option<&'a Value> {
    match telemetry_type {
        "ProductAnalyticsEvents" => data
            .get("productAnalyticsEvents")
            .or_else(|| data.get("rows")),
        "KubernetesCostIngest" => data
            .get("kubernetesCostIngest")
            .and_then(|v| v.get("costPayload").or(Some(v)))
            .or_else(|| data.get("rows")),
        _ => data.get("rows").or_else(|| data.get("body")),
    }
}

pub(crate) fn is_storage_refusal(err: &ClickHouseError) -> bool {
    match err {
        ClickHouseError::Timeout(_) | ClickHouseError::Backpressure { .. } => true,
        ClickHouseError::Http(msg) => {
            let upper = msg.to_ascii_uppercase();
            upper.contains("TOO_MANY_PARTS")
                || upper.contains("TOO_MANY_SIMULTANEOUS_QUERIES")
                || upper.contains("MEMORY_LIMIT_EXCEEDED")
                || upper.contains("OVERCOMMIT")
                || upper.contains("HTTP 5")
                || upper.contains("HTTP 429")
                || upper.contains("CONNECTION")
                || upper.contains("REFUSED")
                || upper.contains("ERROR SENDING REQUEST")
                || upper.contains("TIMED OUT")
        }
        _ => false,
    }
}

/// Sets `TELEMETRY_INSERT_BACKPRESSURE_KEY` in cache for 2 minutes so KEDA
/// excludes bulk ClickHouse insert queues while ClickHouse is pushing back.
pub(crate) async fn record_clickhouse_backpressure(deps: &ExecutorDeps) {
    let now_ms = Utc::now().timestamp_millis().to_string();
    if let Err(err) = deps
        .cache
        .set(
            TELEMETRY_INSERT_BACKPRESSURE_KEY,
            now_ms,
            BACKPRESSURE_WINDOW,
        )
        .await
    {
        tracing::debug!(error = %err, "Failed to record ClickHouse insert backpressure key");
    }
}

/// Reads raw staged bytes from Valkey (binary-safe via `fred`) or `deps.cache`.
pub(crate) async fn read_staged_body(
    deps: &ExecutorDeps,
    key: &str,
) -> Result<Option<Vec<u8>>, HandlerError> {
    if let Some(valkey) = &deps.valkey {
        let bytes: Option<Vec<u8>> =
            valkey.client().get(key).await.map_err(|err| {
                HandlerError::Failed(format!("Valkey read failed for {key}: {err}"))
            })?;
        return Ok(bytes);
    }
    let text = deps
        .cache
        .get(key)
        .await
        .map_err(|err| HandlerError::Failed(format!("Cache read failed for {key}: {err}")))?;
    Ok(text.map(String::into_bytes))
}

/// Best-effort deletion of staged `bodyKey` from Valkey / cache.
pub(crate) async fn delete_staged_body(deps: &ExecutorDeps, key: &str) {
    if let Some(valkey) = &deps.valkey {
        let _: Result<i64, _> = valkey.client().del(key).await;
    } else {
        let _ = deps.cache.delete(key).await;
    }
}

/// Decompresses `bytes` when `content_encoding` is `"gzip"` or the gzip magic
/// header (`0x1f, 0x8b`) is present, bounded by [`MAX_DECODED_BYTES`].
pub(crate) fn maybe_gunzip(
    bytes: &[u8],
    content_encoding: Option<&str>,
) -> Result<Vec<u8>, HandlerError> {
    let is_gzip = content_encoding.is_some_and(|enc| enc.trim().eq_ignore_ascii_case("gzip"))
        || bytes.starts_with(&[0x1f, 0x8b]);
    if !is_gzip {
        return Ok(bytes.to_vec());
    }
    let decoder = GzDecoder::new(bytes);
    let mut limited = decoder.take(MAX_DECODED_BYTES + 1);
    let mut out = Vec::new();
    limited
        .read_to_end(&mut out)
        .map_err(|err| HandlerError::Failed(format!("gzip decode failed: {err}")))?;
    if u64::try_from(out.len()).unwrap_or(u64::MAX) > MAX_DECODED_BYTES {
        return Err(HandlerError::Failed(
            "gzip payload exceeded maximum decoded size".to_string(),
        ));
    }
    Ok(out)
}

fn extract_signal_rows(
    telemetry_type: &str,
    default_project_id: &str,
    payload: &Value,
) -> Vec<Map<String, Value>> {
    let now = Utc::now();
    let ch_dt = now.format("%Y-%m-%d %H:%M:%S").to_string();
    let ch_dt64 = now.format("%Y-%m-%d %H:%M:%S%.9f").to_string();
    let retention = (now + ChronoDuration::days(DEFAULT_RETENTION_DAYS))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let now_ns = u64::try_from(now.timestamp_nanos_opt().unwrap_or(0).max(0)).unwrap_or(0);

    // 1. Direct rows array or `{ rows: [...] }` or `{ events: [...] }`
    let raw_rows: Option<&Vec<Value>> = payload
        .as_array()
        .or_else(|| payload.get("rows").and_then(Value::as_array))
        .or_else(|| payload.get("events").and_then(Value::as_array))
        .or_else(|| payload.get("allocations").and_then(Value::as_array));

    if let Some(items) = raw_rows {
        return items
            .iter()
            .filter_map(Value::as_object)
            .map(|obj| {
                normalize_row(
                    telemetry_type,
                    default_project_id,
                    obj,
                    &ch_dt,
                    &ch_dt64,
                    &retention,
                    now_ns,
                )
            })
            .collect();
    }

    // 2. OTLP JSON envelope (`resourceLogs`, `resourceSpans`, `resourceMetrics`)
    if let Some(resource_logs) = payload.get("resourceLogs").and_then(Value::as_array) {
        let mut out = Vec::new();
        for rl in resource_logs {
            for sl in rl
                .get("scopeLogs")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                for rec in sl
                    .get("logRecords")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let mut row = Map::new();
                    row.insert("projectId".into(), Value::String(default_project_id.into()));
                    row.insert("primaryEntityId".into(), Value::String(String::new()));
                    row.insert("time".into(), Value::String(ch_dt64.clone()));
                    row.insert("timeUnixNano".into(), Value::from(now_ns));
                    row.insert(
                        "severityText".into(),
                        Value::String(
                            rec.get("severityText")
                                .and_then(Value::as_str)
                                .unwrap_or("INFO")
                                .to_string(),
                        ),
                    );
                    row.insert(
                        "severityNumber".into(),
                        Value::from(
                            rec.get("severityNumber")
                                .and_then(Value::as_i64)
                                .unwrap_or(9),
                        ),
                    );
                    let body = rec
                        .get("body")
                        .and_then(|b| {
                            b.as_str().map(str::to_string).or_else(|| {
                                b.get("stringValue")
                                    .and_then(Value::as_str)
                                    .map(str::to_string)
                            })
                        })
                        .unwrap_or_default();
                    row.insert("body".into(), Value::String(body));
                    row.insert("retentionDate".into(), Value::String(retention.clone()));
                    row.insert("_id".into(), Value::String(Uuid::new_v4().to_string()));
                    row.insert("createdAt".into(), Value::String(ch_dt.clone()));
                    out.push(row);
                }
            }
        }
        return out;
    }

    if let Some(resource_spans) = payload.get("resourceSpans").and_then(Value::as_array) {
        let mut out = Vec::new();
        for rs in resource_spans {
            for ss in rs
                .get("scopeSpans")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                for span in ss
                    .get("spans")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let mut row = Map::new();
                    row.insert("projectId".into(), Value::String(default_project_id.into()));
                    row.insert("primaryEntityId".into(), Value::String(String::new()));
                    row.insert("startTime".into(), Value::String(ch_dt64.clone()));
                    row.insert("endTime".into(), Value::String(ch_dt64.clone()));
                    row.insert("startTimeUnixNano".into(), Value::from(now_ns));
                    row.insert("endTimeUnixNano".into(), Value::from(now_ns));
                    row.insert("durationUnixNano".into(), Value::from(0));
                    row.insert(
                        "traceId".into(),
                        Value::String(
                            span.get("traceId")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string(),
                        ),
                    );
                    row.insert(
                        "spanId".into(),
                        Value::String(
                            span.get("spanId")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string(),
                        ),
                    );
                    row.insert(
                        "name".into(),
                        Value::String(
                            span.get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("span")
                                .to_string(),
                        ),
                    );
                    row.insert("retentionDate".into(), Value::String(retention.clone()));
                    row.insert("_id".into(), Value::String(Uuid::new_v4().to_string()));
                    row.insert("createdAt".into(), Value::String(ch_dt.clone()));
                    out.push(row);
                }
            }
        }
        return out;
    }

    if let Some(resource_metrics) = payload.get("resourceMetrics").and_then(Value::as_array) {
        let mut out = Vec::new();
        for rm in resource_metrics {
            for sm in rm
                .get("scopeMetrics")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                for metric in sm
                    .get("metrics")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let mut row = Map::new();
                    row.insert("projectId".into(), Value::String(default_project_id.into()));
                    row.insert("primaryEntityId".into(), Value::String(String::new()));
                    row.insert(
                        "name".into(),
                        Value::String(
                            metric
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("metric")
                                .to_string(),
                        ),
                    );
                    row.insert("time".into(), Value::String(ch_dt64.clone()));
                    row.insert("timeUnixNano".into(), Value::from(now_ns));
                    row.insert("retentionDate".into(), Value::String(retention.clone()));
                    row.insert("_id".into(), Value::String(Uuid::new_v4().to_string()));
                    row.insert("createdAt".into(), Value::String(ch_dt.clone()));
                    out.push(row);
                }
            }
        }
        return out;
    }

    Vec::new()
}

fn normalize_row(
    telemetry_type: &str,
    default_project_id: &str,
    src: &Map<String, Value>,
    ch_dt: &str,
    ch_dt64: &str,
    retention: &str,
    now_ns: u64,
) -> Map<String, Value> {
    let mut row = src.clone();
    if !row.contains_key("projectId") && !default_project_id.is_empty() {
        row.insert("projectId".into(), Value::String(default_project_id.into()));
    }
    if telemetry_type != "ProductAnalyticsEvents" {
        if !row.contains_key("_id") {
            row.insert("_id".into(), Value::String(Uuid::new_v4().to_string()));
        }
        if !row.contains_key("createdAt") {
            row.insert("createdAt".into(), Value::String(ch_dt.to_string()));
        }
        if !row.contains_key("retentionDate") {
            row.insert("retentionDate".into(), Value::String(retention.to_string()));
        }
    }
    match telemetry_type {
        "Logs" | "Syslog" | "SyslogStaged" | "FluentLogs" | "FluentLogsStaged" => {
            row.entry("primaryEntityId".to_string())
                .or_insert_with(|| Value::String(String::new()));
            row.entry("time".to_string())
                .or_insert_with(|| Value::String(ch_dt64.to_string()));
            row.entry("timeUnixNano".to_string())
                .or_insert_with(|| Value::from(now_ns));
            row.entry("severityText".to_string())
                .or_insert_with(|| Value::String("INFO".to_string()));
            row.entry("severityNumber".to_string())
                .or_insert_with(|| Value::from(9));
        }
        "Traces" => {
            row.entry("primaryEntityId".to_string())
                .or_insert_with(|| Value::String(String::new()));
            row.entry("startTime".to_string())
                .or_insert_with(|| Value::String(ch_dt64.to_string()));
            row.entry("endTime".to_string())
                .or_insert_with(|| Value::String(ch_dt64.to_string()));
            row.entry("startTimeUnixNano".to_string())
                .or_insert_with(|| Value::from(now_ns));
            row.entry("endTimeUnixNano".to_string())
                .or_insert_with(|| Value::from(now_ns));
            row.entry("durationUnixNano".to_string())
                .or_insert_with(|| Value::from(0));
        }
        "Metrics" => {
            row.entry("primaryEntityId".to_string())
                .or_insert_with(|| Value::String(String::new()));
            row.entry("name".to_string())
                .or_insert_with(|| Value::String("metric".to_string()));
            row.entry("time".to_string())
                .or_insert_with(|| Value::String(ch_dt64.to_string()));
            row.entry("timeUnixNano".to_string())
                .or_insert_with(|| Value::from(now_ns));
        }
        "Profiles" => {
            row.entry("primaryEntityId".to_string())
                .or_insert_with(|| Value::String(String::new()));
            row.entry("profileId".to_string())
                .or_insert_with(|| Value::String(Uuid::new_v4().to_string()));
            row.entry("startTime".to_string())
                .or_insert_with(|| Value::String(ch_dt64.to_string()));
            row.entry("endTime".to_string())
                .or_insert_with(|| Value::String(ch_dt64.to_string()));
            row.entry("startTimeUnixNano".to_string())
                .or_insert_with(|| Value::from(now_ns));
            row.entry("endTimeUnixNano".to_string())
                .or_insert_with(|| Value::from(now_ns));
            row.entry("durationNano".to_string())
                .or_insert_with(|| Value::from(0));
            row.entry("profileType".to_string())
                .or_insert_with(|| Value::String("cpu".to_string()));
            row.entry("unit".to_string())
                .or_insert_with(|| Value::String("nanoseconds".to_string()));
            row.entry("sampleCount".to_string())
                .or_insert_with(|| Value::from(0));
        }
        "SecurityEvents" | "SecurityEventsStaged" => {
            row.entry("primaryEntityId".to_string())
                .or_insert_with(|| Value::String(String::new()));
            row.entry("time".to_string())
                .or_insert_with(|| Value::String(ch_dt64.to_string()));
            row.entry("eventUid".to_string())
                .or_insert_with(|| Value::String(Uuid::new_v4().to_string()));
        }
        "KubernetesCostIngest" | "KubernetesCostIngestStaged" => {
            row.entry("windowStart".to_string())
                .or_insert_with(|| Value::String(ch_dt64.to_string()));
            row.entry("windowEnd".to_string())
                .or_insert_with(|| Value::String(ch_dt64.to_string()));
        }
        "ProductAnalyticsEvents" => {
            row.entry("time".to_string())
                .or_insert_with(|| Value::String(ch_dt64.to_string()));
        }
        _ => {}
    }
    row
}

fn unwrap_data(payload: &Value) -> &Value {
    if payload.get("jobName").is_some() {
        if let Some(inner) = payload.get("data").filter(|v| v.is_object()) {
            return inner;
        }
    }
    payload
}
