//! ClickHouse `MonitorLogV4` writer and PostgreSQL `MonitorProbe.lastMonitoringLog`
//! / `Monitor` latest-payload persistence, matching Node's `MonitorLogUtil.ts`
//! and `MonitorProbeLastResults.ts`.

use crate::evaluation_summary::MonitorEvaluationSummary;
use crate::evidence_redaction::{strip_agent_credentials, to_stored_check};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::ClickHouseClient;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::fmt;
use uuid::Uuid;

/// ClickHouse table storing monitor check & evaluation logs.
pub const MONITOR_LOG_TABLE: &str = "MonitorLogV4";
/// Default monitor log retention in days (`MonitorLogUtil.DEFAULT_RETENTION_DAYS`).
pub const DEFAULT_MONITOR_LOG_RETENTION_DAYS: i64 = 1;
/// Fields stripped from `logBody` when `Monitor.keepResponseContent` is `false`
/// (matching `MonitorLogUtil.prepareCheckForLogClone`).
const CONTENT_FIELDS_TO_STRIP: [&str; 4] = [
    "responseBody",
    "requestBody",
    "responseHeaders",
    "requestHeaders",
];

/// Structured summary of the monitor & evaluation attached to `MonitorLogV4.logBody`.
#[derive(Debug, Clone)]
pub struct MonitorLogRecord {
    /// Owning project ID.
    pub project_id: Uuid,
    /// Evaluated monitor ID.
    pub monitor_id: Uuid,
    /// Evaluation timestamp.
    pub evaluated_at: DateTime<Utc>,
    /// Whether `Monitor.keepResponseContent` allows storing bodies/headers/screenshots.
    pub keep_response_content: bool,
    /// Retention in days (`GlobalConfig.monitorLogRetentionInDays`, default 1).
    pub retention_days: i64,
    /// Raw check payload (probe response, incoming request, server/email/telemetry check).
    pub check_payload: Value,
    /// Structured `monitorSummary` describing monitor identity, status transition, and probes.
    pub monitor_summary: Value,
    /// Structured `evaluationDetails` describing matched criteria, root cause, and opened/resolved records.
    pub evaluation_details: Value,
    /// Structured `evaluationSummary` (`MonitorEvaluationSummary`) consumed by Dashboard UI.
    pub evaluation_summary: Option<MonitorEvaluationSummary>,
    /// Monitor type used to determine content-omission rules in `to_stored_check`.
    pub monitor_type: Option<String>,
    /// Configured step destination (preserves `{{monitorSecrets.*}}` placeholders instead of echoed secrets).
    pub configured_destination: Option<String>,
    /// Whether this check arrived while the monitor was paused (`MonitorNotEvaluated`).
    pub is_not_evaluated: bool,
}

impl MonitorLogRecord {
    /// Builds the ClickHouse `MonitorLogV4` JSON row matching `MonitorLogV4Local` schema:
    /// `_id`, `createdAt`, `projectId`, `monitorId`, `time`, `logBody` (JSON string), `retentionDate`.
    pub fn to_clickhouse_row(&self) -> Value {
        let stored = to_stored_check(
            &self.check_payload,
            self.monitor_type.as_deref(),
            self.configured_destination.as_deref(),
            self.keep_response_content,
            self.keep_response_content,
        );
        let mut body_obj = match stored {
            Value::Object(map) => map,
            other => {
                let mut m = Map::new();
                m.insert("check".to_string(), other);
                m
            }
        };
        body_obj.insert("monitorSummary".to_string(), self.monitor_summary.clone());
        body_obj.insert(
            "evaluationDetails".to_string(),
            self.evaluation_details.clone(),
        );
        if let Some(summary) = &self.evaluation_summary {
            body_obj.insert("evaluationSummary".to_string(), summary.to_json_value());
        }
        if self.is_not_evaluated {
            body_obj.insert("isNotEvaluated".to_string(), Value::Bool(true));
        }
        let log_body_str = Value::Object(body_obj).to_string();

        let retention_days = self.retention_days.max(1);
        let retention_date =
            ou_tz::later(self.evaluated_at, ChronoDuration::try_days(retention_days));
        let ts_dt64 = self
            .evaluated_at
            .format("%Y-%m-%d %H:%M:%S%.9f")
            .to_string();
        let ts_sec = self.evaluated_at.format("%Y-%m-%d %H:%M:%S").to_string();
        let ret_sec = retention_date.format("%Y-%m-%d %H:%M:%S").to_string();

        json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": ts_sec,
            "projectId": self.project_id.to_string(),
            "monitorId": self.monitor_id.to_string(),
            "time": ts_dt64,
            "logBody": log_body_str,
            "retentionDate": ret_sec,
        })
    }
}

/// Strips response/request bodies, headers, and synthetic screenshots when
/// `keep_response_content` is `false` (matching `MonitorLogUtil.prepareCheckForLogClone`).
pub fn redact_check_for_log(check: &Value, keep_response_content: bool) -> Value {
    if keep_response_content {
        return check.clone();
    }
    let Some(obj) = check.as_object() else {
        return check.clone();
    };
    let mut copy = obj.clone();
    let mut omitted = false;
    for field in CONTENT_FIELDS_TO_STRIP {
        if copy.remove(field).is_some() {
            omitted = true;
        }
    }
    if let Some(Value::Array(synthetics)) = copy.get_mut("syntheticMonitorResponse") {
        for item in synthetics.iter_mut() {
            if let Some(item_obj) = item.as_object_mut() {
                if item_obj.remove("screenshots").is_some() {
                    omitted = true;
                }
            }
        }
    }
    if omitted {
        copy.insert("isResponseContentOmitted".to_string(), Value::Bool(true));
    }
    Value::Object(copy)
}

/// Pluggable sink writing `MonitorLogV4` evaluation rows.
#[async_trait]
pub trait MonitorLogWriter: Send + Sync + fmt::Debug {
    /// Writes one monitor evaluation log record.
    async fn write_log(&self, record: &MonitorLogRecord) -> Result<(), String>;
}

/// Production ClickHouse `MonitorLogV4` writer backed by [`ClickHouseClient`].
#[derive(Clone)]
pub struct ClickHouseMonitorLogWriter {
    client: ClickHouseClient,
}

impl fmt::Debug for ClickHouseMonitorLogWriter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClickHouseMonitorLogWriter")
            .finish_non_exhaustive()
    }
}

impl ClickHouseMonitorLogWriter {
    /// Creates a `MonitorLogV4` writer targeting `client`.
    pub fn new(client: ClickHouseClient) -> Self {
        Self { client }
    }
}

#[async_trait]
impl MonitorLogWriter for ClickHouseMonitorLogWriter {
    async fn write_log(&self, record: &MonitorLogRecord) -> Result<(), String> {
        let row = record.to_clickhouse_row();
        let mut ndjson = row.to_string();
        ndjson.push('\n');
        self.client
            .insert_json_each_row_bytes(MONITOR_LOG_TABLE, ndjson.as_bytes())
            .await
            .map_err(|err| err.to_string())
    }
}

/// Reads `GlobalConfig.monitorLogRetentionInDays` (best-effort; defaults to 1 day).
pub async fn read_monitor_log_retention_days(pool: &PgPool) -> i64 {
    let zero_id = Uuid::nil();
    let days: Result<Option<Option<i32>>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT "monitorLogRetentionInDays" FROM "GlobalConfig" WHERE "_id" = $1"#,
    )
    .bind(zero_id)
    .fetch_optional(pool)
    .await;
    days.ok()
        .flatten()
        .flatten()
        .filter(|&d| d > 0)
        .map(i64::from)
        .unwrap_or(DEFAULT_MONITOR_LOG_RETENTION_DAYS)
}

/// Persists a probe's latest check response into `"MonitorProbe"."lastMonitoringLog"`
/// keyed by `step_id`, updates `"lastPingAt"`, and records the check time in `"lastCheckTimes"`.
pub async fn persist_probe_last_monitoring_log(
    pool: &PgPool,
    monitor_id: Uuid,
    probe_id: Uuid,
    step_id: &str,
    check_payload: &Value,
    keep_response_content: bool,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let mut stored_check = redact_check_for_log(check_payload, keep_response_content);
    if let Some(obj) = stored_check.as_object_mut() {
        obj.entry("monitoredAt".to_string())
            .or_insert_with(|| Value::String(now.to_rfc3339()));
    }
    let step_key = if step_id.is_empty() {
        "default"
    } else {
        step_id
    };
    let check_time_val = Value::String(now.to_rfc3339());
    sqlx::query(
        r#"UPDATE "MonitorProbe"
           SET "lastMonitoringLog" = jsonb_set(
                   COALESCE("lastMonitoringLog", '{}'::jsonb),
                   ARRAY[$3::text],
                   $4::jsonb,
                   true
               ),
               "lastCheckTimes" = jsonb_set(
                   COALESCE("lastCheckTimes", '{}'::jsonb),
                   ARRAY[$3::text],
                   $5::jsonb,
                   true
               ),
               "lastPingAt" = $6,
               "updatedAt" = CURRENT_TIMESTAMP
           WHERE "monitorId" = $1
             AND "probeId" = $2
             AND "deletedAt" IS NULL"#,
    )
    .bind(monitor_id)
    .bind(probe_id)
    .bind(step_key)
    .bind(stored_check)
    .bind(check_time_val)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// Persists the latest server monitor payload on `"Monitor"`, stripping agent
/// credentials and applying `MonitorRecordEvidence.toStoredCheck` redaction.
pub async fn persist_server_monitor_response(
    pool: &PgPool,
    monitor_id: Uuid,
    response: &Value,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    persist_server_monitor_response_with_options(pool, monitor_id, response, true, now).await
}

/// Persists the latest server monitor payload on `"Monitor"` honoring
/// `keep_response_content`, stripping agent credentials and applying
/// `MonitorRecordEvidence.toStoredCheck` redaction.
pub async fn persist_server_monitor_response_with_options(
    pool: &PgPool,
    monitor_id: Uuid,
    response: &Value,
    keep_response_content: bool,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let stripped = strip_agent_credentials(response);
    let stored = to_stored_check(
        &stripped,
        Some("Server"),
        None,
        keep_response_content,
        keep_response_content,
    );
    sqlx::query(
        r#"UPDATE "Monitor"
           SET "serverMonitorResponse" = $2,
               "serverMonitorRequestReceivedAt" = $3,
               "updatedAt" = CURRENT_TIMESTAMP
           WHERE "_id" = $1"#,
    )
    .bind(monitor_id)
    .bind(stored)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// Persists the latest incoming email payload on `"Monitor"`.
pub async fn persist_incoming_email_request(
    pool: &PgPool,
    monitor_id: Uuid,
    request: &Value,
    keep_response_content: bool,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let stored = redact_check_for_log(request, keep_response_content);
    sqlx::query(
        r#"UPDATE "Monitor"
           SET "incomingEmailMonitorRequest" = $2,
               "incomingEmailMonitorLastEmailReceivedAt" = $3,
               "incomingEmailMonitorHeartbeatCheckedAt" = $3,
               "updatedAt" = CURRENT_TIMESTAMP
           WHERE "_id" = $1"#,
    )
    .bind(monitor_id)
    .bind(stored)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}
