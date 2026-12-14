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

const DEFAULT_REPLAY_RETENTION_DAYS: i64 = 30;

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
        let ch_dt = now.format("%Y-%m-%d %H:%M:%S").to_string();
        let ch_dt64 = now.format("%Y-%m-%d %H:%M:%S%.9f").to_string();
        let retention = (now + ChronoDuration::days(DEFAULT_REPLAY_RETENTION_DAYS))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let version = u64::try_from(now.timestamp_millis().max(1)).unwrap_or(1);

        let row = json!({
            "projectId": project_id,
            "sessionId": session_id,
            "tabId": tab_id,
            "chunkIndex": chunk_index,
            "version": version,
            "rumApplicationId": rum_application_id,
            "primaryEntityId": rum_application_id,
            "primaryEntityType": "RumApplication",
            "sessionStartTime": ch_dt64,
            "chunkStartOffsetMs": 0,
            "chunkEndOffsetMs": 0,
            "chunkStartTime": ch_dt64,
            "chunkEndTime": ch_dt64,
            "eventCount": event_count,
            "hasFullSnapshot": has_full_snapshot,
            "isFinal": is_final,
            "isPinnedCopy": false,
            "snapshotPartIndex": 0,
            "snapshotPartTotal": 1,
            "recorderKind": "rrweb",
            "payloadEncoding": "json",
            "schemaVersion": 1,
            "payload": chunk_text,
            "payloadBytes": chunk_text.len(),
            "errorCount": 0,
            "rageClickCount": 0,
            "deadClickCount": 0,
            "errorClickCount": 0,
            "refreshRageCount": 0,
            "routeCount": 0,
            "clickCount": 0,
            "customEventCount": 0,
            "customSignalCount": 0,
            "customSignalFrustrationCount": 0,
            "url": url,
            "routes": [],
            "customSignalNames": [],
            "retentionDate": retention,
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ch_dt,
        });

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
