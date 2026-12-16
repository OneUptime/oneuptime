//! `SessionReplay` queue consumer (`QueueName::SessionReplay`).
//!
//! Reads a staged session replay chunk from Valkey `bodyKey` (decompressing
//! gzip if needed), parses its events/metadata, persists a `RumSessionChunkV1`
//! row into ClickHouse, and reclaims `bodyKey` from Valkey ONLY upon success
//! (preserving `bodyKey` and setting [`crate::TELEMETRY_INSERT_BACKPRESSURE_KEY`]
//! on ClickHouse storage refusal).

use crate::consumers::telemetry::{
    delete_staged_body, is_storage_refusal, maybe_gunzip, read_staged_body,
    record_clickhouse_backpressure,
};
use crate::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use crate::executors::support::ExecutorDeps;
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use serde_json::{json, Value};
use uuid::Uuid;

/// Queue-level handler name registered on `QueueName::SessionReplay`.
pub const SESSION_REPLAY_HANDLER_NAME: &str = "SessionReplay";

/// ClickHouse table storing session replay chunks.
pub const SESSION_REPLAY_CHUNK_TABLE: &str = "RumSessionChunkV1";

/// ClickHouse table storing session replay headers.
pub const SESSION_REPLAY_HEADER_TABLE: &str = "RumSessionV1";

const DEFAULT_REPLAY_RETENTION_DAYS: i64 = 7;

/// Queue consumer for `QueueName::SessionReplay`.
#[derive(Debug, Clone)]
pub struct SessionReplayConsumer {
    deps: ExecutorDeps,
}

impl SessionReplayConsumer {
    /// Creates a [`SessionReplayConsumer`] backed by `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl WorkerJobHandler for SessionReplayConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let data = unwrap_data(&ctx.payload);
        let ingest = data.get("sessionReplayIngest").unwrap_or(data);
        let body_key = data
            .get("bodyKey")
            .or_else(|| ingest.get("bodyKey"))
            .and_then(Value::as_str)
            .filter(|k| !k.is_empty());
        let content_encoding = data
            .get("contentEncoding")
            .or_else(|| ingest.get("contentEncoding"))
            .and_then(Value::as_str);

        let raw_chunk_text: Option<String> = if let Some(key) = body_key {
            let Some(bytes) = read_staged_body(&self.deps, key).await? else {
                tracing::warn!(
                    body_key = key,
                    "SessionReplay: staged bodyKey missing; dropping"
                );
                return Ok(());
            };
            let plain = match maybe_gunzip(&bytes, content_encoding) {
                Ok(b) => b,
                Err(err) => {
                    tracing::warn!(body_key = key, error = %err, "SessionReplay: corrupt gzip chunk; dropping");
                    delete_staged_body(&self.deps, key).await;
                    return Ok(());
                }
            };
            match String::from_utf8(plain) {
                Ok(text) => Some(text),
                Err(_) => {
                    tracing::warn!(
                        body_key = key,
                        "SessionReplay: non-UTF8 chunk payload; dropping"
                    );
                    delete_staged_body(&self.deps, key).await;
                    return Ok(());
                }
            }
        } else {
            ingest.get("payload").map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
        };

        let Some(chunk_text) = raw_chunk_text else {
            if let Some(key) = body_key {
                delete_staged_body(&self.deps, key).await;
            }
            return Ok(());
        };

        let parsed: Value = match serde_json::from_str(&chunk_text) {
            Ok(v) => v,
            Err(err) => {
                tracing::warn!(error = %err, "SessionReplay: invalid JSON replay chunk; dropping");
                if let Some(key) = body_key {
                    delete_staged_body(&self.deps, key).await;
                }
                return Ok(());
            }
        };

        let project_id = ingest
            .get("projectId")
            .or_else(|| data.get("projectId"))
            .or_else(|| parsed.get("projectId"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let rum_application_id = ingest
            .get("rumApplicationId")
            .or_else(|| parsed.get("rumApplicationId"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let session_id = ingest
            .get("sessionId")
            .or_else(|| parsed.get("sessionId"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let tab_id = ingest
            .get("tabId")
            .or_else(|| parsed.get("tabId"))
            .and_then(Value::as_str)
            .unwrap_or("tab-0");
        let chunk_index = ingest
            .get("chunkIndex")
            .or_else(|| parsed.get("chunkIndex"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let event_count = parsed
            .as_array()
            .map(Vec::len)
            .or_else(|| parsed.get("events").and_then(Value::as_array).map(Vec::len))
            .unwrap_or(1);
        let has_full_snapshot = ingest
            .get("hasFullSnapshot")
            .or_else(|| parsed.get("hasFullSnapshot"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let is_final = ingest
            .get("isFinal")
            .or_else(|| parsed.get("isFinal"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let url = ingest
            .get("url")
            .or_else(|| parsed.get("url"))
            .and_then(Value::as_str)
            .unwrap_or_default();

        let Some(ch) = &self.deps.clickhouse else {
            record_clickhouse_backpressure(&self.deps).await;
            return Err(HandlerError::Failed(
                "SessionReplay: ClickHouse client is not configured".to_string(),
            ));
        };

        let now = Utc::now();
        let retention_days = ingest
            .get("retentionInDays")
            .or_else(|| data.get("retentionInDays"))
            .and_then(Value::as_i64)
            .filter(|&d| d > 0)
            .unwrap_or(DEFAULT_REPLAY_RETENTION_DAYS)
            .clamp(1, 365);
        let session_start_ms = ingest
            .get("sessionStartUnixMs")
            .or_else(|| parsed.get("sessionStartUnixMs"))
            .and_then(Value::as_i64)
            .filter(|&ms| ms > 0)
            .unwrap_or_else(|| now.timestamp_millis());
        let chunk_start_offset_ms = ingest
            .get("chunkStartOffsetMs")
            .or_else(|| parsed.get("chunkStartOffsetMs"))
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .clamp(0, i64::from(i32::MAX));
        let chunk_end_offset_ms = ingest
            .get("chunkEndOffsetMs")
            .or_else(|| parsed.get("chunkEndOffsetMs"))
            .and_then(Value::as_i64)
            .unwrap_or(chunk_start_offset_ms)
            .clamp(chunk_start_offset_ms, i64::from(i32::MAX));
        let session_start_dt =
            chrono::DateTime::<Utc>::from_timestamp_millis(session_start_ms).unwrap_or(now);
        let chunk_start_dt = session_start_dt + ChronoDuration::milliseconds(chunk_start_offset_ms);
        let chunk_end_dt = session_start_dt + ChronoDuration::milliseconds(chunk_end_offset_ms);
        let recorder_kind = ingest
            .get("recorderKind")
            .or_else(|| parsed.get("recorderKind"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("dom");
        let routes: Vec<String> = ingest
            .get("routes")
            .or_else(|| parsed.get("routes"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_else(|| {
                if url.is_empty() {
                    Vec::new()
                } else {
                    vec![url.to_string()]
                }
            });

        let ch_dt = now.format("%Y-%m-%d %H:%M:%S").to_string();
        let session_start_str = session_start_dt.format("%Y-%m-%d %H:%M:%S%.9f").to_string();
        let chunk_start_str = chunk_start_dt.format("%Y-%m-%d %H:%M:%S%.9f").to_string();
        let chunk_end_str = chunk_end_dt.format("%Y-%m-%d %H:%M:%S%.9f").to_string();
        let retention = (now + ChronoDuration::days(retention_days))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let version = u64::try_from(now.timestamp_millis().max(1)).unwrap_or(1);

        let mut cm = serde_json::Map::new();
        cm.insert("projectId".into(), json!(project_id));
        cm.insert("sessionId".into(), json!(session_id));
        cm.insert("tabId".into(), json!(tab_id));
        cm.insert("chunkIndex".into(), json!(chunk_index));
        cm.insert("version".into(), json!(version));
        cm.insert("rumApplicationId".into(), json!(rum_application_id));
        cm.insert("primaryEntityId".into(), json!(rum_application_id));
        cm.insert("primaryEntityType".into(), json!("RealUserMonitor"));
        cm.insert("sessionStartTime".into(), json!(session_start_str));
        cm.insert("chunkStartOffsetMs".into(), json!(chunk_start_offset_ms));
        cm.insert("chunkEndOffsetMs".into(), json!(chunk_end_offset_ms));
        cm.insert("chunkStartTime".into(), json!(chunk_start_str));
        cm.insert("chunkEndTime".into(), json!(chunk_end_str));
        cm.insert("eventCount".into(), json!(event_count));
        cm.insert("hasFullSnapshot".into(), json!(has_full_snapshot));
        cm.insert("isFinal".into(), json!(is_final));
        cm.insert("isPinnedCopy".into(), json!(false));
        cm.insert("snapshotPartIndex".into(), json!(0));
        cm.insert("snapshotPartTotal".into(), json!(0));
        cm.insert("recorderKind".into(), json!(recorder_kind));
        cm.insert("payloadEncoding".into(), json!("identity"));
        cm.insert("schemaVersion".into(), json!(1));
        cm.insert("payload".into(), json!(chunk_text));
        cm.insert("payloadBytes".into(), json!(chunk_text.len()));
        cm.insert("errorCount".into(), json!(0));
        cm.insert("rageClickCount".into(), json!(0));
        cm.insert("deadClickCount".into(), json!(0));
        cm.insert("errorClickCount".into(), json!(0));
        cm.insert("refreshRageCount".into(), json!(0));
        cm.insert("routeCount".into(), json!(0));
        cm.insert("clickCount".into(), json!(0));
        cm.insert("customEventCount".into(), json!(0));
        cm.insert("customSignalCount".into(), json!(0));
        cm.insert("customSignalFrustrationCount".into(), json!(0));
        cm.insert("url".into(), json!(url));
        cm.insert("routes".into(), json!(routes));
        cm.insert("customSignalNames".into(), json!(Vec::<String>::new()));
        cm.insert("retentionDate".into(), json!(retention));
        cm.insert("_id".into(), json!(Uuid::new_v4().to_string()));
        cm.insert("createdAt".into(), json!(ch_dt));
        let row = serde_json::Value::Object(cm);

        let line = serde_json::to_string(&row).map_err(|err| {
            HandlerError::Failed(format!(
                "SessionReplay: failed to serialize chunk row: {err}"
            ))
        })?;
        let mut ndjson = line.into_bytes();
        ndjson.push(b'\n');

        if let Err(err) = ch
            .insert_json_each_row_bytes(SESSION_REPLAY_CHUNK_TABLE, &ndjson)
            .await
        {
            if is_storage_refusal(&err) {
                record_clickhouse_backpressure(&self.deps).await;
            }
            return Err(HandlerError::Failed(format!(
                "SessionReplay: ClickHouse insert failed: {err}"
            )));
        }

        // Write a provisional RumSessionV1 header row so the session is immediately
        // discoverable in the list and manifest endpoints.
        let entry_url = routes.first().map(String::as_str).unwrap_or(url);
        let mut hm = serde_json::Map::new();
        hm.insert("_id".into(), json!(Uuid::new_v4().to_string()));
        hm.insert("createdAt".into(), json!(ch_dt));
        hm.insert("projectId".into(), json!(project_id));
        hm.insert("rumApplicationId".into(), json!(rum_application_id));
        hm.insert("primaryEntityId".into(), json!(rum_application_id));
        hm.insert("primaryEntityType".into(), json!("RealUserMonitor"));
        hm.insert("startTime".into(), json!(session_start_str));
        hm.insert("sessionId".into(), json!(session_id));
        hm.insert("version".into(), json!(version));
        hm.insert("isFinalized".into(), json!(false));
        hm.insert("sealedReason".into(), json!(""));
        hm.insert("endTime".into(), json!(chunk_end_str));
        hm.insert("clientReportedStartTime".into(), json!(session_start_str));
        hm.insert("durationMs".into(), json!(chunk_end_offset_ms));
        hm.insert("chunkCount".into(), json!(1));
        hm.insert("maxChunkIndex".into(), json!(chunk_index));
        hm.insert("missingChunkCount".into(), json!(0));
        hm.insert("eventCount".into(), json!(event_count));
        hm.insert("payloadBytes".into(), json!(chunk_text.len()));
        hm.insert("viewportWidth".into(), json!(0));
        hm.insert("viewportHeight".into(), json!(0));
        hm.insert("clockSkewMs".into(), json!(0));
        hm.insert("firstErrorOffsetMs".into(), json!(0));
        hm.insert("activeMs".into(), json!(0));
        hm.insert("errorCount".into(), json!(0));
        hm.insert("rageClickCount".into(), json!(0));
        hm.insert("deadClickCount".into(), json!(0));
        hm.insert("errorClickCount".into(), json!(0));
        hm.insert("refreshRageCount".into(), json!(0));
        hm.insert("pageCount".into(), json!(routes.len().max(1)));
        hm.insert("clickCount".into(), json!(0));
        hm.insert("customEventCount".into(), json!(0));
        hm.insert("customSignalCount".into(), json!(0));
        hm.insert("customSignalFrustrationCount".into(), json!(0));
        hm.insert("hasError".into(), json!(false));
        hm.insert("triggerReason".into(), json!("sampled"));
        hm.insert("samplePercentageAtCapture".into(), json!(100.0));
        hm.insert("entryUrl".into(), json!(entry_url));
        hm.insert("exitUrl".into(), json!(url));
        hm.insert("routes".into(), json!(routes));
        hm.insert("customSignalNames".into(), json!(Vec::<String>::new()));
        hm.insert("browserName".into(), json!(""));
        hm.insert("browserVersion".into(), json!(""));
        hm.insert("osName".into(), json!(""));
        hm.insert("deviceType".into(), json!(""));
        hm.insert("maskingMode".into(), json!("MaskSensitiveInputsOnly"));
        hm.insert("consentState".into(), json!("NotRequired"));
        hm.insert("recorderKind".into(), json!(recorder_kind));
        hm.insert("recorderVersion".into(), json!(""));
        hm.insert("rrwebVersion".into(), json!(""));
        hm.insert("appVersion".into(), json!(""));
        hm.insert("countryCode".into(), json!(""));
        hm.insert("identifiedUserKey".into(), json!(""));
        hm.insert("identifiedUserLabel".into(), json!(""));
        hm.insert("identifiedUserTraits".into(), json!({}));
        hm.insert("visitorId".into(), json!(""));
        hm.insert("tags".into(), json!({}));
        hm.insert("traceIds".into(), json!(Vec::<String>::new()));
        hm.insert("exceptionFingerprints".into(), json!(Vec::<String>::new()));
        hm.insert("fidelityNotices".into(), json!(Vec::<String>::new()));
        hm.insert(
            "fullSnapshotChunkIndexes".into(),
            json!(if has_full_snapshot {
                vec![chunk_index]
            } else {
                Vec::new()
            }),
        );
        hm.insert("schemaVersion".into(), json!(1));
        hm.insert("wireVersion".into(), json!(1));
        hm.insert("isLegalHold".into(), json!(false));
        hm.insert("isPinnedCopy".into(), json!(false));
        hm.insert("attributes".into(), json!({}));
        hm.insert("attributeKeys".into(), json!(Vec::<String>::new()));
        hm.insert("entityKeys".into(), json!(Vec::<String>::new()));
        hm.insert("retentionDate".into(), json!(retention));
        let header_row = serde_json::Value::Object(hm);
        let header_line = serde_json::to_string(&header_row).map_err(|err| {
            HandlerError::Failed(format!(
                "SessionReplay: failed to serialize header row: {err}"
            ))
        })?;
        let mut header_ndjson = header_line.into_bytes();
        header_ndjson.push(b'\n');
        if let Err(err) = ch
            .insert_json_each_row_bytes(SESSION_REPLAY_HEADER_TABLE, &header_ndjson)
            .await
        {
            if is_storage_refusal(&err) {
                record_clickhouse_backpressure(&self.deps).await;
            }
            return Err(HandlerError::Failed(format!(
                "SessionReplay: ClickHouse header insert failed: {err}"
            )));
        }

        // Reclaim Valkey bodyKey ONLY after ClickHouse insert succeeded.
        if let Some(key) = body_key {
            delete_staged_body(&self.deps, key).await;
        }

        Ok(())
    }
}

fn unwrap_data(payload: &Value) -> &Value {
    if payload.get("jobName").is_some() {
        if let Some(inner) = payload.get("data").filter(|v| v.is_object()) {
            return inner;
        }
    }
    payload
}
