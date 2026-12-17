//! `AuditLogWrite` queue consumer (`QueueName::AuditLogWrite`, job `"AuditLogWrite"`).
//!
//! Reads `{ rows: [...] }`, stamps every row's `createdAt` to the current UTC
//! ClickHouse datetime AT WRITE TIME (so audit exports and security scans never
//! miss delayed/retried entries), and inserts into ClickHouse `AuditLogV2` with
//! `wait_for_async_insert = 1`. Returns `HandlerError::Failed` on ClickHouse
//! failure so the queue retries and preserves failed rows across restarts.

use crate::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use crate::executors::support::ExecutorDeps;
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use serde_json::{Map, Value};
use uuid::Uuid;

/// Canonical job name for the `AuditLogWrite` queue consumer.
pub const AUDIT_LOG_WRITE_JOB_NAME: &str = "AuditLogWrite";

/// ClickHouse table holding OneUptime audit logs (`AnalyticsTableName.AuditLog`).
pub const AUDIT_LOG_CLICKHOUSE_TABLE: &str = "AuditLogV2";

const DEFAULT_RETENTION_DAYS: i64 = 365;

/// Queue consumer writing queued audit log rows to ClickHouse at write time.
#[derive(Debug, Clone)]
pub struct AuditLogWriteConsumer {
    deps: ExecutorDeps,
}

impl AuditLogWriteConsumer {
    /// Creates an [`AuditLogWriteConsumer`] backed by `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl WorkerJobHandler for AuditLogWriteConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let rows = extract_rows(&ctx.payload);
        if rows.is_empty() {
            tracing::error!("AuditLogWrite: job has no entries to store; nothing was written.");
            return Ok(());
        }

        let Some(ch) = &self.deps.clickhouse else {
            return Err(HandlerError::Failed(
                "AuditLogWrite: ClickHouse client is not configured".to_string(),
            ));
        };

        let now = Utc::now();
        let stored_at = now.format("%Y-%m-%d %H:%M:%S").to_string();
        let default_retention = (now + ChronoDuration::days(DEFAULT_RETENTION_DAYS))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();

        let mut ndjson = Vec::with_capacity(rows.len() * 256);
        for row in rows {
            let mut obj = row.clone();
            // Always stamp createdAt at write time (`STORED_AT_COLUMN` in AuditLogWriteQueue.ts).
            obj.insert("createdAt".to_string(), Value::String(stored_at.clone()));
            if !obj.contains_key("_id") {
                obj.insert("_id".to_string(), Value::String(Uuid::new_v4().to_string()));
            }
            if !obj.contains_key("retentionDate") {
                obj.insert(
                    "retentionDate".to_string(),
                    Value::String(default_retention.clone()),
                );
            }
            match obj.get("changes") {
                None | Some(Value::Null) => {
                    obj.insert("changes".to_string(), Value::String("[]".to_string()));
                }
                Some(Value::Array(_)) | Some(Value::Object(_)) => {
                    if let Some(val) = obj.get("changes") {
                        let encoded = serde_json::to_string(val).unwrap_or_else(|_| "[]".into());
                        obj.insert("changes".to_string(), Value::String(encoded));
                    }
                }
                Some(_) => {}
            }

            let line = serde_json::to_string(&Value::Object(obj)).map_err(|err| {
                HandlerError::Failed(format!("AuditLogWrite: failed to encode row: {err}"))
            })?;
            ndjson.extend_from_slice(line.as_bytes());
            ndjson.push(b'\n');
        }

        // Written as an async insert that is waited for, whatever the server's own insert
        // settings say: a write the queue counts as done is in ClickHouse.
        let mut settings = ch.insert_settings().clone();
        settings.async_insert = true;
        settings.wait_for_async_insert = true;
        ch.insert_json_each_row_bytes_with_settings(AUDIT_LOG_CLICKHOUSE_TABLE, &ndjson, &settings)
            .await
            .map_err(|err| {
                HandlerError::Failed(format!("AuditLogWrite: ClickHouse insert failed: {err}"))
            })?;

        Ok(())
    }
}

fn extract_rows(payload: &Value) -> Vec<&Map<String, Value>> {
    let raw = payload
        .get("rows")
        .or_else(|| payload.get("data").and_then(|d| d.get("rows")));
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter().filter_map(Value::as_object).collect()
}
