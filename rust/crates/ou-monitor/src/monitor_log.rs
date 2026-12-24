//! ClickHouse `MonitorLogV4` writer and PostgreSQL `MonitorProbe.lastMonitoringLog`
//! / `Monitor` latest-payload persistence, matching Node's `MonitorLogUtil.ts`
//! and `MonitorProbeLastResults.ts`.

use crate::evaluation_summary::MonitorEvaluationSummary;
use crate::evidence_redaction::{redact_json, strip_agent_credentials, to_stored_check};
use crate::incoming_request::to_storable_json;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::last_checks::TIMES_OF_LAST_CHECKS;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::fmt::{self, Write as _};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Environment variable controlling how often identical steady-state probe responses
/// rewrite `"MonitorProbe"."lastMonitoringLog"` (`MonitorProbeLastResults.ts`, `#14693`).
pub const MONITOR_PROBE_LAST_LOG_PERSIST_INTERVAL_ENV: &str =
    "MONITOR_PROBE_LAST_LOG_PERSIST_INTERVAL_SECONDS";
/// Default interval in seconds between identical steady-state `lastMonitoringLog` rewrites
/// (3 minutes; `0` disables throttling).
pub const DEFAULT_LAST_LOG_PERSIST_INTERVAL_SECONDS: u64 = 180;
/// Cache namespace for the `MonitorProbe.lastMonitoringLog` steady-state write fence.
pub const LAST_LOG_PERSIST_FENCE_NAMESPACE: &str = "monitor-probe-last-log-persist-fence";

/// Reads `MONITOR_PROBE_LAST_LOG_PERSIST_INTERVAL_SECONDS` (default 180 s; `0` disables).
pub fn last_log_persist_interval(env: &EnvSource) -> Duration {
    let mut warnings = Vec::new();
    let secs = env.parse_int(
        MONITOR_PROBE_LAST_LOG_PERSIST_INTERVAL_ENV,
        DEFAULT_LAST_LOG_PERSIST_INTERVAL_SECONDS as i64,
        Some(0),
        None,
        &mut warnings,
    );
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    Duration::from_secs(u64::try_from(secs).unwrap_or(DEFAULT_LAST_LOG_PERSIST_INTERVAL_SECONDS))
}

/// Formats Node's `GlobalCache` fence key for `(monitor_id, probe_id, step_id)`.
pub fn last_log_persist_fence_key(monitor_id: Uuid, probe_id: Uuid, step_id: &str) -> String {
    format!(
        "{LAST_LOG_PERSIST_FENCE_NAMESPACE}-{}:{}:{}",
        monitor_id.to_string().to_ascii_lowercase(),
        probe_id.to_string().to_ascii_lowercase(),
        step_id.trim().to_ascii_lowercase(),
    )
}

/// Compact 24-hex-char SHA-256 outcome fingerprint of a probe check response
/// (Node's `MonitorProbeLastResults.computeStateFingerprint`, `#11746`, `#14693`).
///
/// Any change in online/timeout/status-code/failure/SSL/DNS/script outcome produces
/// a new fingerprint and immediately persists to PostgreSQL.
pub fn compute_probe_state_fingerprint(result: &Value) -> String {
    let obj = result.as_object();
    let get = |key: &str| obj.and_then(|m| m.get(key)).cloned().unwrap_or(Value::Null);
    let ssl = obj
        .and_then(|m| m.get("sslResponse"))
        .and_then(Value::as_object);
    let dns = obj
        .and_then(|m| m.get("dnsResponse"))
        .and_then(Value::as_object);
    let custom_code = obj
        .and_then(|m| m.get("customCodeMonitorResponse"))
        .and_then(Value::as_object);
    let synthetic_summary = obj
        .and_then(|m| m.get("syntheticMonitorResponse"))
        .and_then(Value::as_array)
        .map(|arr| {
            Value::Array(
                arr.iter()
                    .map(|entry| match entry.as_object() {
                        Some(e) => Value::Array(vec![
                            e.get("browserType").cloned().unwrap_or(Value::Null),
                            e.get("screenSizeType").cloned().unwrap_or(Value::Null),
                            e.get("scriptError").cloned().unwrap_or(Value::Null),
                        ]),
                        None => Value::Null,
                    })
                    .collect(),
            )
        })
        .unwrap_or(Value::Null);

    // Serialize fields in the exact canonical order Node's JSON.stringify produces.
    let mut payload = format!(
        r#"{{"isOnline":{},"isTimeout":{},"responseCode":{},"failureCause":{},"sslOnline":{},"sslSelfSigned":{},"sslExpiresAt":{},"dnsOnline":{},"dnsFailure":{},"customCodeError":{},"syntheticSummary":{}}}"#,
        get("isOnline"),
        get("isTimeout"),
        get("responseCode"),
        get("failureCause"),
        ssl.and_then(|m| m.get("isOnline"))
            .cloned()
            .unwrap_or(Value::Null),
        ssl.and_then(|m| m.get("isSelfSigned"))
            .cloned()
            .unwrap_or(Value::Null),
        ssl.and_then(|m| m.get("expiresAt"))
            .cloned()
            .unwrap_or(Value::Null),
        dns.and_then(|m| m.get("isOnline"))
            .cloned()
            .unwrap_or(Value::Null),
        dns.and_then(|m| m.get("failureCause"))
            .cloned()
            .unwrap_or(Value::Null),
        custom_code
            .and_then(|m| m.get("scriptError"))
            .cloned()
            .unwrap_or(Value::Null),
        synthetic_summary,
    );
    // The next check reads from the last one how it reached the host, a ping or a connection.
    if obj.is_some_and(|m| m.contains_key("pingFallback")) {
        payload.push_str("withoutPing");
    }

    let digest = Sha256::digest(payload.as_bytes());
    let mut hex = String::with_capacity(24);
    for byte in &digest[..12] {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Atomic cache fence throttling redundant steady-state `"MonitorProbe"."lastMonitoringLog"`
/// JSONB TOAST rewrites while immediately persisting any state or verdict change
/// (Node's `MonitorProbeLastResults.shouldPersistLastMonitoringLog`, `#14693`).
#[derive(Clone)]
pub struct ProbeLastLogWriteFence {
    cache: Arc<dyn CacheBackend>,
    atomic: Arc<dyn AtomicCacheBackend>,
    interval: Duration,
}

impl fmt::Debug for ProbeLastLogWriteFence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProbeLastLogWriteFence")
            .field("interval", &self.interval)
            .finish_non_exhaustive()
    }
}

impl ProbeLastLogWriteFence {
    /// Creates a write fence with `interval` (`Duration::ZERO` disables throttling).
    pub fn new(
        cache: Arc<dyn CacheBackend>,
        atomic: Arc<dyn AtomicCacheBackend>,
        interval: Duration,
    ) -> Self {
        Self {
            cache,
            atomic,
            interval,
        }
    }

    /// Configured steady-state write interval (`Duration::ZERO` means every check persists).
    pub fn interval(&self) -> Duration {
        self.interval
    }

    pub(crate) fn cache(&self) -> &Arc<dyn CacheBackend> {
        &self.cache
    }

    pub(crate) fn atomic(&self) -> &Arc<dyn AtomicCacheBackend> {
        &self.atomic
    }

    /// Atomically checks whether `lastMonitoringLog` should be written for
    /// `(monitor_id, probe_id, step_id)` given `fingerprint`.
    ///
    /// Returns `true` when throttling is disabled, on the first write, on any
    /// fingerprint change, after `interval` expires, or on cache failure (fail-open).
    pub async fn should_persist(
        &self,
        monitor_id: Uuid,
        probe_id: Uuid,
        step_id: &str,
        fingerprint: &str,
    ) -> bool {
        if self.interval.is_zero() {
            return true;
        }
        let key = last_log_persist_fence_key(monitor_id, probe_id, step_id);
        match self
            .atomic
            .set_if_changed(&key, fingerprint.to_string(), self.interval)
            .await
        {
            Ok(changed) => changed,
            Err(err) => {
                tracing::debug!(
                    monitor_id = %monitor_id,
                    probe_id = %probe_id,
                    error = %err,
                    "Could not evaluate MonitorProbe.lastMonitoringLog write fence; persisting to Postgres."
                );
                true
            }
        }
    }

    /// Best-effort refresh of the fence key after a verdict-change fallback flush.
    pub async fn refresh(
        &self,
        monitor_id: Uuid,
        probe_id: Uuid,
        step_id: &str,
        fingerprint: &str,
    ) {
        if self.interval.is_zero() {
            return;
        }
        let key = last_log_persist_fence_key(monitor_id, probe_id, step_id);
        let _ = self
            .cache
            .set(&key, fingerprint.to_string(), self.interval)
            .await;
    }
}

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
            let summary = redact_json(&summary.to_json_value());
            body_obj.insert("evaluationSummary".to_string(), summary);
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

/// Production ClickHouse `MonitorLogV4` writer backed by [`ClickHouseClient`]. A client made to
/// write behind (`ClickHouseClient::writing_behind`, as the server's is) takes a row at once, so
/// that no check waits for ClickHouse with its monitor held (#17211).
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
            .insert_behind(MONITOR_LOG_TABLE, ndjson.into_bytes())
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
/// keyed by `step_id`, updates `"lastPingAt"`, and keeps when it was checked and how long the
/// answer took in `"lastCheckTimes"`, for the Monitors list (`ou_db_pg::last_checks`).
///
/// It is kept as the probe sent it, for a monitor that keeps no response content too: what the
/// probes agree on is judged from it again. People read it as the monitor's logs would keep it
/// (`redact_last_checks`).
pub async fn persist_probe_last_monitoring_log(
    pool: &PgPool,
    monitor_id: Uuid,
    probe_id: Uuid,
    step_id: &str,
    check_payload: &Value,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let mut stored_check = to_storable_json(check_payload);
    // By the server's clock, as the monitor's series is: judging the check again reads the
    // series as it was then, and the probe's clock may be ahead of it or behind.
    if let Some(obj) = stored_check.as_object_mut() {
        obj.insert("monitoredAt".to_string(), Value::String(now.to_rfc3339()));
    }
    let step_key = if step_id.is_empty() {
        "default"
    } else {
        step_id
    };
    let check_times = json!({
        "monitoredAt": stored_check.get("monitoredAt"),
        "responseTimeInMs": stored_check.get("responseTimeInMs"),
    });
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "MonitorProbe"
           SET "lastMonitoringLog" = jsonb_set(
                   COALESCE("lastMonitoringLog", '{{}}'::jsonb),
                   ARRAY[$3::text],
                   $4::jsonb,
                   true
               ),
               "lastCheckTimes" = CASE
                   WHEN jsonb_typeof("lastCheckTimes") = 'object' THEN "lastCheckTimes"
                   ELSE COALESCE({TIMES_OF_LAST_CHECKS}, '{{}}'::jsonb)
               END || jsonb_build_object($3::text, $5::jsonb),
               "lastPingAt" = $6,
               "updatedAt" = CURRENT_TIMESTAMP
           WHERE "monitorId" = $1
             AND "probeId" = $2
             AND "deletedAt" IS NULL"#
    )))
    .bind(monitor_id)
    .bind(probe_id)
    .bind(step_key)
    .bind(stored_check)
    .bind(check_times)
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
    let stored = to_storable_json(&redact_check_for_log(request, keep_response_content));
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

#[cfg(test)]
mod fence_tests {
    use super::*;
    use ou_cache::LocalCacheBackend;

    #[test]
    fn last_log_persist_interval_reads_default_zero_override_and_rejects_negative() {
        let empty = EnvSource::new();
        assert_eq!(last_log_persist_interval(&empty), Duration::from_secs(180));

        let mut disabled = EnvSource::new();
        disabled.set(MONITOR_PROBE_LAST_LOG_PERSIST_INTERVAL_ENV, "0");
        assert_eq!(last_log_persist_interval(&disabled), Duration::ZERO);

        let mut custom = EnvSource::new();
        custom.set(MONITOR_PROBE_LAST_LOG_PERSIST_INTERVAL_ENV, "45");
        assert_eq!(last_log_persist_interval(&custom), Duration::from_secs(45));

        let mut bad = EnvSource::new();
        bad.set(MONITOR_PROBE_LAST_LOG_PERSIST_INTERVAL_ENV, "-10");
        assert_eq!(last_log_persist_interval(&bad), Duration::from_secs(180));
    }

    #[test]
    fn probe_state_fingerprint_detects_outcome_changes_and_ignores_noisy_fields() {
        let base = json!({
            "isOnline": true,
            "isTimeout": false,
            "responseCode": 200,
            "responseTimeInMs": 42,
            "responseBody": "hello"
        });
        let same_outcome = json!({
            "isOnline": true,
            "isTimeout": false,
            "responseCode": 200,
            "responseTimeInMs": 199,
            "responseBody": "different body"
        });
        let status_changed = json!({
            "isOnline": true,
            "isTimeout": false,
            "responseCode": 503
        });
        let fp1 = compute_probe_state_fingerprint(&base);
        let fp2 = compute_probe_state_fingerprint(&same_outcome);
        let fp3 = compute_probe_state_fingerprint(&status_changed);
        assert_eq!(fp1.len(), 24);
        assert_eq!(fp1, fp2);
        assert_ne!(fp1, fp3);
    }

    #[tokio::test]
    async fn write_fence_throttles_identical_fingerprints_busts_on_change_and_honors_zero() {
        let backend = Arc::new(LocalCacheBackend::new(64));
        let fence = ProbeLastLogWriteFence::new(
            backend.clone(),
            backend.clone(),
            Duration::from_millis(80),
        );
        let monitor_id = Uuid::new_v4();
        let probe_id = Uuid::new_v4();
        let fp_ok =
            compute_probe_state_fingerprint(&json!({"isOnline": true, "responseCode": 200}));
        let fp_err =
            compute_probe_state_fingerprint(&json!({"isOnline": false, "responseCode": 500}));

        // First write passes, second identical write within interval is throttled.
        assert!(
            fence
                .should_persist(monitor_id, probe_id, "step-1", &fp_ok)
                .await
        );
        assert!(
            !fence
                .should_persist(monitor_id, probe_id, "step-1", &fp_ok)
                .await
        );

        // State change busts the fence immediately.
        assert!(
            fence
                .should_persist(monitor_id, probe_id, "step-1", &fp_err)
                .await
        );
        assert!(
            !fence
                .should_persist(monitor_id, probe_id, "step-1", &fp_err)
                .await
        );

        // Once interval elapses, steady-state refresh persists again.
        tokio::time::sleep(Duration::from_millis(110)).await;
        assert!(
            fence
                .should_persist(monitor_id, probe_id, "step-1", &fp_err)
                .await
        );

        // Zero interval disables throttling completely.
        let disabled = ProbeLastLogWriteFence::new(backend.clone(), backend, Duration::ZERO);
        assert!(
            disabled
                .should_persist(monitor_id, probe_id, "step-1", &fp_err)
                .await
        );
        assert!(
            disabled
                .should_persist(monitor_id, probe_id, "step-1", &fp_err)
                .await
        );
        disabled
            .refresh(monitor_id, probe_id, "step-1", &fp_err)
            .await;

        // Failing cache backend fails open (returns true on should_persist, ignores error on refresh).
        struct FailingCache;

        #[async_trait::async_trait]
        impl ou_cache::CacheBackend for FailingCache {
            async fn get(&self, _key: &str) -> Result<Option<String>, ou_cache::CacheError> {
                Err(ou_cache::CacheError::Backend("down".to_string()))
            }

            async fn set(
                &self,
                _key: &str,
                _value: String,
                _ttl: Duration,
            ) -> Result<(), ou_cache::CacheError> {
                Err(ou_cache::CacheError::Backend("down".to_string()))
            }

            async fn delete(&self, _key: &str) -> Result<(), ou_cache::CacheError> {
                Err(ou_cache::CacheError::Backend("down".to_string()))
            }
        }

        #[async_trait::async_trait]
        impl AtomicCacheBackend for FailingCache {
            async fn set_if_absent(
                &self,
                _key: &str,
                _value: String,
                _ttl: Duration,
            ) -> Result<bool, ou_cache::CacheError> {
                Err(ou_cache::CacheError::Backend("down".to_string()))
            }

            async fn take(&self, _key: &str) -> Result<Option<String>, ou_cache::CacheError> {
                Err(ou_cache::CacheError::Backend("down".to_string()))
            }

            async fn delete_if_value(
                &self,
                _key: &str,
                _expected: &str,
            ) -> Result<bool, ou_cache::CacheError> {
                Err(ou_cache::CacheError::Backend("down".to_string()))
            }

            async fn set_if_changed(
                &self,
                _key: &str,
                _value: String,
                _ttl: Duration,
            ) -> Result<bool, ou_cache::CacheError> {
                Err(ou_cache::CacheError::Backend("down".to_string()))
            }
        }

        let failing = Arc::new(FailingCache);
        let fail_fence =
            ProbeLastLogWriteFence::new(failing.clone(), failing, Duration::from_secs(60));
        assert!(
            fail_fence
                .should_persist(monitor_id, probe_id, "step-1", &fp_err)
                .await
        );
        fail_fence
            .refresh(monitor_id, probe_id, "step-1", &fp_err)
            .await;
    }
}
