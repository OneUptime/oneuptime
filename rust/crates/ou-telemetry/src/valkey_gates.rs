//! Valkey-backed RPM limiter, queue/backpressure shedder, and ClickHouse
//! insert-backpressure recorder (`valkey_gates.rs`).
//!
//! - [`ValkeyRpmLimiter`]: implements [`RpmRateLimiter`] using Node's exact
//!   atomic Lua script (`INCRBY` + `EXPIRE 120`) under
//!   `telemetry:ingestkey:rate:<ingestionKeyId>:<minuteBucket>`. Fails OPEN when
//!   Valkey is unreachable (`RpmDecision::CounterUnavailable`).
//! - [`ValkeyQueueShedder`]: implements [`QueueShedder`] by periodically
//!   refreshing an in-memory snapshot from PostgreSQL `ou_jobs` telemetry queue
//!   depths (per `(project_id, signal)` with 80% hysteresis) and Valkey
//!   `INFO memory` + `ou_workers::TELEMETRY_INSERT_BACKPRESSURE_KEY`.
//! - [`TelemetryInsertBackpressure`] — records
//!   [`ou_workers::TELEMETRY_INSERT_BACKPRESSURE_KEY`] in Valkey with Node's
//!   exact 2-minute TTL and 10-second per-process throttle whenever ClickHouse
//!   pushes back or fails an insert.

use crate::auth::{
    BudgetRefusal, BudgetRefusalKind, BudgetScope, BudgetSignal, QueueShedder, RpmDecision,
    RpmRateLimiter,
};
use crate::wal_writer::WalBatchWriter;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fred::clients::Client;
use fred::interfaces::{ClientLike, KeysInterface, LuaInterface};
use fred::types::{ClusterHash, CustomCommand};
use ou_admin::telemetry_refusals::{
    TelemetryIngestRefusalsFleet, TelemetryIngestRefusalsWrite,
    TelemetryIngestRefusedProjectSnapshot,
};
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use ou_db_ch::{is_permanent_clickhouse_insert_error, ClickHouseError};
use ou_workers::TELEMETRY_INSERT_BACKPRESSURE_KEY;
use parking_lot::RwLock;
use rand::Rng;
use sha1::{Digest, Sha1};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

// ============================================================================
// 1. ValkeyRpmLimiter (TelemetryIngestionKeyRateLimiter parity)
// ============================================================================

/// Valkey key prefix for per-key RPM counters (`RATE_KEY_PREFIX`).
pub const RPM_RATE_KEY_PREFIX: &str = "telemetry:ingestkey:rate:";
/// Counter TTL in seconds (`RATE_TTL_SECONDS`: outlives the 60s window).
pub const RPM_RATE_TTL_SECONDS: u64 = 120;
/// Maximum randomized jitter added to `Retry-After` (`RETRY_AFTER_JITTER_MAX_SECONDS`).
pub const RPM_RETRY_AFTER_JITTER_MAX_SECONDS: u64 = 15;
/// Minimum interval between repeated Valkey unavailable warning logs (60s).
const UNAVAILABLE_LOG_INTERVAL_MS: i64 = 60_000;

/// Node's exact atomic increment-with-expire Lua script (`ATOMIC_INCR_WITH_EXPIRE_SCRIPT`).
pub const ATOMIC_INCR_WITH_EXPIRE_LUA: &str =
    "local total = redis.call('INCRBY', KEYS[1], ARGV[1]); if total == tonumber(ARGV[1]) then redis.call('EXPIRE', KEYS[1], ARGV[2]); end; return total";

/// Builds the Valkey key for `ingestion_key_id` in UTC minute bucket `minute_bucket`.
pub fn rpm_rate_key(ingestion_key_id: &str, minute_bucket: i64) -> String {
    format!("{RPM_RATE_KEY_PREFIX}{ingestion_key_id}:{minute_bucket}")
}

/// Valkey-backed fixed-minute-window [`RpmRateLimiter`] matching Node's
/// `TelemetryIngestionKeyRateLimiter`. Fails open when Valkey is unreachable.
pub struct ValkeyRpmLimiter {
    client: Client,
    script_sha: String,
    jitter_max_seconds: u64,
    last_unavailable_log_ms: AtomicI64,
}

impl fmt::Debug for ValkeyRpmLimiter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValkeyRpmLimiter")
            .field("jitter_max_seconds", &self.jitter_max_seconds)
            .finish_non_exhaustive()
    }
}

impl ValkeyRpmLimiter {
    /// Creates a new `ValkeyRpmLimiter` with Node's default jitter (`0..=15s`).
    pub fn new(client: Client) -> Self {
        Self::with_jitter(client, RPM_RETRY_AFTER_JITTER_MAX_SECONDS)
    }

    /// Creates a `ValkeyRpmLimiter` with explicit max jitter seconds (`0` for deterministic tests).
    pub fn with_jitter(client: Client, jitter_max_seconds: u64) -> Self {
        let script_sha = hex::encode(Sha1::digest(ATOMIC_INCR_WITH_EXPIRE_LUA.as_bytes()));
        Self {
            client,
            script_sha,
            jitter_max_seconds,
            last_unavailable_log_ms: AtomicI64::new(0),
        }
    }

    fn log_unavailable(&self, ingestion_key_id: &str, err: &dyn fmt::Display) {
        let now_ms = Utc::now().timestamp_millis();
        let last = self.last_unavailable_log_ms.load(Ordering::Relaxed);
        if now_ms.saturating_sub(last) < UNAVAILABLE_LOG_INTERVAL_MS {
            return;
        }
        self.last_unavailable_log_ms
            .store(now_ms, Ordering::Relaxed);
        tracing::warn!(
            ingestion_key_id,
            error = %err,
            "ValkeyRpmLimiter: counter failed for ingestion key; admitting request unthrottled"
        );
    }

    fn seconds_until_window_end(&self, now_ms: i64) -> u64 {
        let ms_into = now_ms.rem_euclid(60_000);
        let remaining_ms = 60_000 - ms_into;
        let base = u64::try_from((remaining_ms + 999) / 1000)
            .unwrap_or(1)
            .max(1);
        let jitter = if self.jitter_max_seconds > 0 {
            rand::thread_rng().gen_range(0..=self.jitter_max_seconds)
        } else {
            0
        };
        base.saturating_add(jitter)
    }

    /// Consumes 1 request at `now` (exposed for deterministic window testing).
    pub async fn consume_at(
        &self,
        ingestion_key_id: &str,
        limit_per_minute: u64,
        now: DateTime<Utc>,
    ) -> RpmDecision {
        if limit_per_minute == 0 {
            return RpmDecision::Allowed;
        }
        if !self.client.is_connected() {
            return RpmDecision::CounterUnavailable;
        }
        let now_ms = now.timestamp_millis();
        let minute_bucket = now_ms.div_euclid(60_000);
        let key = rpm_rate_key(ingestion_key_id, minute_bucket);
        let keys = vec![key];
        let args = vec!["1".to_string(), RPM_RATE_TTL_SECONDS.to_string()];

        let raw: Result<i64, fred::error::Error> = match self
            .client
            .evalsha::<i64, _, _, _>(&self.script_sha, keys.clone(), args.clone())
            .await
        {
            Err(err) if err.details().contains("NOSCRIPT") => {
                self.client
                    .eval(ATOMIC_INCR_WITH_EXPIRE_LUA, keys, args)
                    .await
            }
            other => other,
        };

        match raw {
            Ok(total) => {
                let total_u64 = u64::try_from(total.max(0)).unwrap_or(0);
                if total_u64 > limit_per_minute {
                    let first_in_window = total_u64 == limit_per_minute.saturating_add(1);
                    if first_in_window {
                        tracing::warn!(
                            ingestion_key_id,
                            limit_per_minute,
                            "ValkeyRpmLimiter: ingestion key exceeded per-minute request ceiling"
                        );
                    }
                    RpmDecision::RateLimited {
                        retry_after_seconds: self.seconds_until_window_end(now_ms),
                        first_in_window,
                    }
                } else {
                    RpmDecision::Allowed
                }
            }
            Err(err) => {
                self.log_unavailable(ingestion_key_id, &err);
                RpmDecision::CounterUnavailable
            }
        }
    }
}

#[async_trait]
impl RpmRateLimiter for ValkeyRpmLimiter {
    async fn consume(&self, ingestion_key_id: &str, limit_per_minute: u64) -> RpmDecision {
        self.consume_at(ingestion_key_id, limit_per_minute, Utc::now())
            .await
    }
}

// ============================================================================
// 2. TelemetryInsertBackpressure (ClickHouse -> Valkey backpressure marker)
// ============================================================================

/// How long a ClickHouse insert failure marks backpressure in Valkey (`BACKPRESSURE_WINDOW_MS`).
pub const BACKPRESSURE_WINDOW: Duration = Duration::from_secs(2 * 60);
/// Minimum interval between Valkey writes per process (`RECORD_INTERVAL_MS`).
pub const BACKPRESSURE_RECORD_INTERVAL: Duration = Duration::from_secs(10);

/// Returns `true` when `err` represents a retryable ClickHouse overload or
/// reachability failure that should signal backpressure (`isRetryableInsertError`).
pub fn is_retryable_clickhouse_insert_error(err: &ClickHouseError) -> bool {
    match err {
        ClickHouseError::Timeout(_) | ClickHouseError::Backpressure { .. } => true,
        ClickHouseError::Http(msg) => {
            if is_permanent_clickhouse_insert_error(err) {
                return false;
            }
            let upper = msg.to_ascii_uppercase();
            // Auth/access refusals never indicate ClickHouse overload.
            let auth_refusals = [
                "AUTHENTICATION_FAILED",
                "ACCESS_DENIED",
                "HTTP 401",
                "HTTP 403",
            ];
            if auth_refusals.iter().any(|needle| upper.contains(needle)) {
                return false;
            }
            // Retryable overload, server, or transport errors.
            true
        }
        ClickHouseError::BadQuery(_)
        | ClickHouseError::Schema(_)
        | ClickHouseError::Protocol(_) => false,
        ClickHouseError::Io(_) => false,
    }
}

/// Records ClickHouse insert backpressure in Valkey under
/// [`TELEMETRY_INSERT_BACKPRESSURE_KEY`] with Node's exact 2-minute TTL and
/// 10-second per-process write throttle (`TelemetryInsertBackpressure`).
pub struct TelemetryInsertBackpressure {
    cache: Arc<dyn CacheBackend>,
    window: Duration,
    record_interval: Duration,
    last_recorded_at_ms: AtomicI64,
}

impl fmt::Debug for TelemetryInsertBackpressure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelemetryInsertBackpressure")
            .field("window", &self.window)
            .field("record_interval", &self.record_interval)
            .finish_non_exhaustive()
    }
}

impl TelemetryInsertBackpressure {
    /// Creates a recorder using Node's exact 2-minute window and 10-second throttle.
    pub fn new(cache: Arc<dyn CacheBackend>) -> Self {
        Self::with_timings(cache, BACKPRESSURE_WINDOW, BACKPRESSURE_RECORD_INTERVAL)
    }

    /// Creates a recorder with custom TTL and throttle interval (for tests).
    pub fn with_timings(
        cache: Arc<dyn CacheBackend>,
        window: Duration,
        record_interval: Duration,
    ) -> Self {
        Self {
            cache,
            window,
            record_interval,
            last_recorded_at_ms: AtomicI64::new(0),
        }
    }

    /// Marks ClickHouse as pushing back in Valkey (`TelemetryInsertBackpressure.record`).
    /// Throttled to once per `record_interval`; never panics or propagates cache errors.
    /// Returns `true` if a Valkey write was performed.
    pub async fn record(&self) -> bool {
        self.record_at(Utc::now().timestamp_millis()).await
    }

    /// Marks backpressure using an explicit epoch millisecond timestamp.
    pub async fn record_at(&self, now_ms: i64) -> bool {
        let interval_ms = i64::try_from(self.record_interval.as_millis()).unwrap_or(10_000);
        let prev = self.last_recorded_at_ms.load(Ordering::Relaxed);
        if prev > 0 && now_ms.saturating_sub(prev) < interval_ms {
            return false;
        }
        if self
            .last_recorded_at_ms
            .compare_exchange(prev, now_ms, Ordering::SeqCst, Ordering::Relaxed)
            .is_err()
        {
            return false;
        }
        match self
            .cache
            .set(
                TELEMETRY_INSERT_BACKPRESSURE_KEY,
                now_ms.to_string(),
                self.window,
            )
            .await
        {
            Ok(()) => true,
            Err(err) => {
                tracing::debug!(
                    error = %err,
                    "TelemetryInsertBackpressure: could not mark ClickHouse as pushing back"
                );
                false
            }
        }
    }

    /// Returns `true` if any writer marked ClickHouse backpressure within the window.
    pub async fn is_active(&self) -> bool {
        ou_workers::is_clickhouse_pushing_back(self.cache.as_ref()).await
    }

    /// Resets the local throttle timestamp (for tests).
    pub fn reset_throttle(&self) {
        self.last_recorded_at_ms.store(0, Ordering::SeqCst);
    }
}

// ============================================================================
// 3. ValkeyQueueShedder (TelemetryIngestShedding parity on PG ou_jobs + Valkey)
// ============================================================================

/// Default per-(project, signal) queued batch limit (`DEFAULT_PROJECT_QUEUE_LIMIT`).
pub const DEFAULT_PROJECT_QUEUE_LIMIT: u64 = 10_000;
/// Default Valkey memory percentage threshold (`DEFAULT_VALKEY_MEMORY_LIMIT_PERCENT`).
pub const DEFAULT_VALKEY_MEMORY_LIMIT_PERCENT: u64 = 85;
/// Hysteresis release share (`RELEASE_SHARE_OF_LIMIT` = 80%).
pub const SHEDDING_RELEASE_SHARE: f64 = 0.8;
/// Default Retry-After seconds returned on shedding (`DEFAULT_RETRY_AFTER_SECONDS`).
pub const DEFAULT_SHED_RETRY_AFTER_SECONDS: u64 = 30;
/// Default snapshot refresh interval (`DEFAULT_REFRESH_INTERVAL_MS` = 10s).
pub const DEFAULT_SHED_REFRESH_INTERVAL: Duration = Duration::from_secs(10);
/// Snapshot age past which shedding fails open (`STALE_AFTER_MS` = 60s).
pub const DEFAULT_SHED_STALE_AFTER: Duration = Duration::from_secs(60);

/// Default local WAL utilization percentage threshold at which bulk signals shed early (`85%`).
pub const DEFAULT_WAL_HIGH_WATER_PERCENT: u64 = 85;
/// Default per-project share of pending WAL bytes above which a single noisy sender is
/// shed first once the WAL reaches 50% utilization (`50%`).
pub const DEFAULT_PROJECT_WAL_SHARE_PERCENT: u64 = 50;

/// Tuning settings for [`ValkeyQueueShedder`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueShedderSettings {
    /// Queued batches for one `(project_id, signal)` in `ou_jobs` at which to shed (`0` disables).
    pub project_queue_limit: u64,
    /// Valkey `used_memory / maxmemory * 100` threshold at which to shed all bulk signals (`0` disables).
    pub valkey_memory_limit_percent: u64,
    /// `Retry-After` seconds surfaced on HTTP 429 / gRPC RESOURCE_EXHAUSTED.
    pub retry_after_seconds: u64,
    /// How frequently the background task refreshes the snapshot.
    pub refresh_interval: Duration,
    /// Maximum age of a snapshot before failing open.
    pub stale_after: Duration,
    /// When `true`, an active [`TELEMETRY_INSERT_BACKPRESSURE_KEY`] in Valkey also sheds bulk telemetry.
    pub shed_on_clickhouse_backpressure: bool,
    /// Local WAL disk+memory utilization percentage at which bulk signals shed early
    /// (with 80% hysteresis release; `0` disables).
    pub wal_high_water_percent: u64,
    /// Once local WAL utilization reaches 50%, shed any single project holding at least
    /// this percentage of pending WAL bytes first (`0` disables).
    pub project_wal_share_percent: u64,
}

impl Default for QueueShedderSettings {
    fn default() -> Self {
        Self {
            project_queue_limit: DEFAULT_PROJECT_QUEUE_LIMIT,
            valkey_memory_limit_percent: DEFAULT_VALKEY_MEMORY_LIMIT_PERCENT,
            retry_after_seconds: DEFAULT_SHED_RETRY_AFTER_SECONDS,
            refresh_interval: DEFAULT_SHED_REFRESH_INTERVAL,
            stale_after: DEFAULT_SHED_STALE_AFTER,
            shed_on_clickhouse_backpressure: false,
            wal_high_water_percent: DEFAULT_WAL_HIGH_WATER_PERCENT,
            project_wal_share_percent: DEFAULT_PROJECT_WAL_SHARE_PERCENT,
        }
    }
}

impl QueueShedderSettings {
    /// Reads queue-shedding thresholds from `env` via `EnvSource`.
    pub fn from_env(env: &EnvSource) -> Self {
        let mut warnings = Vec::new();
        let project_queue_limit = u64::try_from(env.parse_int(
            "TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT",
            i64::try_from(DEFAULT_PROJECT_QUEUE_LIMIT).unwrap_or(i64::MAX),
            Some(0),
            None,
            &mut warnings,
        ))
        .unwrap_or(DEFAULT_PROJECT_QUEUE_LIMIT);
        let valkey_memory_limit_percent = u64::try_from(env.parse_int(
            "TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT",
            i64::try_from(DEFAULT_VALKEY_MEMORY_LIMIT_PERCENT).unwrap_or(85),
            Some(0),
            Some(100),
            &mut warnings,
        ))
        .unwrap_or(DEFAULT_VALKEY_MEMORY_LIMIT_PERCENT);
        for warning in &warnings {
            tracing::warn!(key = %warning.key, "{}", warning.message);
        }
        Self {
            project_queue_limit,
            valkey_memory_limit_percent,
            ..Self::default()
        }
    }
}

/// Point-in-time shedding snapshot refreshed from PostgreSQL `ou_jobs` and Valkey.
#[derive(Debug, Clone, Default)]
pub struct SheddingSnapshot {
    /// Currently shed `(lowercase_project_id, signal)` -> queued batch count.
    pub refused_projects: HashMap<(String, BudgetSignal), u64>,
    /// `true` when Valkey `used_memory >= maxmemory * limit_percent / 100`.
    pub is_valkey_over_memory_limit: bool,
    /// `true` when [`TELEMETRY_INSERT_BACKPRESSURE_KEY`] is present in Valkey.
    pub is_clickhouse_backpressure_active: bool,
    /// Monotonic instant when this snapshot was captured (`None` before first refresh).
    pub read_at: Option<Instant>,
}

/// Parses Valkey `INFO memory` output into key-value pairs.
pub fn parse_valkey_info(info: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in info.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            out.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    out
}

/// Checks whether parsed `INFO memory` exceeds `limit_percent` of `maxmemory`.
pub fn is_valkey_over_memory_limit(info: &HashMap<String, String>, limit_percent: u64) -> bool {
    if limit_percent == 0 {
        return false;
    }
    let Some(max_memory) = info
        .get("maxmemory")
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&m| m > 0)
    else {
        return false;
    };
    let Some(used_memory) = info.get("used_memory").and_then(|s| s.parse::<u64>().ok()) else {
        return false;
    };
    // Compare in u128 to avoid overflow.
    u128::from(used_memory) * 100 >= u128::from(max_memory) * u128::from(limit_percent)
}

/// Maps a telemetry job type/slug from `ou_jobs` to its [`BudgetSignal`].
pub fn budget_signal_for_job_type(job_type: &str) -> Option<BudgetSignal> {
    match job_type.trim().to_ascii_lowercase().as_str() {
        "logs"
        | "syslog"
        | "fluentlogs"
        | "syslog-staged"
        | "fluentlogs-staged"
        | "loki"
        | "splunk"
        | "vercel"
        | "pubsub"
        | "product-analytics-events"
        | "session-replay" => Some(BudgetSignal::Logs),
        "traces" | "sentry" | "datadog-traces" => Some(BudgetSignal::Traces),
        "metrics" | "prometheus" | "kubernetes-cost" | "firehose-metrics" => {
            Some(BudgetSignal::Metrics)
        }
        "profiles" | "pyroscope" => Some(BudgetSignal::Profiles),
        "security-events" | "security-events-staged" => Some(BudgetSignal::SecurityEvents),
        _ => None,
    }
}

/// Parses `<type>-<uuid>-...` job idempotency keys (matching `parseQueuedTelemetryJobId`).
pub fn parse_queued_telemetry_job_key(key: &str) -> Option<(String, BudgetSignal)> {
    // Find the UUID segment inside `<type>-<8-4-4-4-12>-...`.
    for (idx, _) in key.match_indices('-') {
        let rest = &key[idx + 1..];
        if let Some((candidate, after)) = rest.split_at_checked(36) {
            let after_ok = after.is_empty() || after.starts_with('-');
            if after_ok && uuid::Uuid::parse_str(candidate).is_ok() {
                let job_type = &key[..idx];
                if let Some(signal) = budget_signal_for_job_type(job_type) {
                    return Some((candidate.to_ascii_lowercase(), signal));
                }
            }
        }
    }
    None
}

const OU_JOBS_TELEMETRY_BACKLOG_SQL: &str = r#"
SELECT
    "idempotency_key",
    COALESCE("payload"->>'projectId', "payload"->'data'->>'projectId') AS project_id,
    COALESCE(
        "payload"->>'signal',
        "payload"->>'jobType',
        "payload"->>'jobName',
        "payload"->'data'->>'signal'
    ) AS job_type
FROM "ou_jobs"
WHERE "queue" = 'Telemetry'
  AND "status" = 'queued'
LIMIT 20000
"#;

/// Production [`QueueShedder`] reading PostgreSQL `ou_jobs` queue depth,
/// Valkey memory / ClickHouse backpressure state, and local `WalBatchWriter`
/// disk/memory pressure + per-project fair-share attribution.
pub struct ValkeyQueueShedder {
    pool: Option<PgPool>,
    valkey: Option<Client>,
    settings: QueueShedderSettings,
    snapshot: RwLock<SheddingSnapshot>,
    wal_writer: RwLock<Option<Arc<WalBatchWriter>>>,
    wal_shedding_active: AtomicBool,
    /// Where what this process refuses is written for OneUptime Health.
    refusals_fleet: RwLock<Option<Arc<TelemetryIngestRefusalsFleet>>>,
}

impl fmt::Debug for ValkeyQueueShedder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let snap = self.snapshot.read();
        f.debug_struct("ValkeyQueueShedder")
            .field("settings", &self.settings)
            .field("refused_count", &snap.refused_projects.len())
            .field("valkey_over_memory", &snap.is_valkey_over_memory_limit)
            .field(
                "clickhouse_backpressure",
                &snap.is_clickhouse_backpressure_active,
            )
            .field(
                "wal_shedding_active",
                &self.wal_shedding_active.load(Ordering::Relaxed),
            )
            .finish()
    }
}

impl ValkeyQueueShedder {
    /// Creates a new `ValkeyQueueShedder` backed by PostgreSQL `ou_jobs` and Valkey.
    pub fn new(
        pool: Option<PgPool>,
        valkey: Option<Client>,
        settings: QueueShedderSettings,
    ) -> Self {
        Self {
            pool,
            valkey,
            settings,
            snapshot: RwLock::new(SheddingSnapshot::default()),
            wal_writer: RwLock::new(None),
            wal_shedding_active: AtomicBool::new(false),
            refusals_fleet: RwLock::new(None),
        }
    }

    /// Writes what this process refuses after each refresh, where OneUptime
    /// Health reads it (`TelemetryIngestRefusalsFleet`, #12764): while it
    /// refuses a project's signal for its backlog, or every project's for
    /// Valkey's memory, and taken back once it refuses neither.
    pub fn with_refusals_fleet(self, fleet: Arc<TelemetryIngestRefusalsFleet>) -> Self {
        *self.refusals_fleet.write() = Some(fleet);
        self
    }

    /// Attaches a [`WalBatchWriter`] so local WAL high-water pressure and noisy-neighbor
    /// per-project WAL share trigger early `429` shedding before the disk buffer overflows.
    pub fn with_wal_writer(self, wal_writer: Arc<WalBatchWriter>) -> Self {
        *self.wal_writer.write() = Some(wal_writer);
        self
    }

    /// Attaches (or replaces) the observed [`WalBatchWriter`] on an existing shedder.
    pub fn attach_wal_writer(&self, wal_writer: Arc<WalBatchWriter>) {
        *self.wal_writer.write() = Some(wal_writer);
    }

    fn check_wal_pressure(&self, project_id: &str, signal: BudgetSignal) -> Option<BudgetRefusal> {
        let wal = self.wal_writer.read().clone()?;
        let snap = wal.pressure_snapshot();
        if snap.wal_max_bytes == 0 {
            return None;
        }

        let used_bytes = snap
            .wal_disk_bytes
            .saturating_add(snap.in_memory_bytes as u64);
        let retry = self.settings.retry_after_seconds.max(1);
        let resets_at = Utc::now() + ChronoDuration::seconds(i64::try_from(retry).unwrap_or(30));

        // 1. Global WAL high-water mark with 80% hysteresis release.
        if self.settings.wal_high_water_percent > 0 {
            let high_pct = self.settings.wal_high_water_percent.min(100);
            let release_pct = ((high_pct as f64) * SHEDDING_RELEASE_SHARE).ceil() as u64;
            let was_shedding = self.wal_shedding_active.load(Ordering::Relaxed);
            let threshold_pct = if was_shedding { release_pct } else { high_pct };
            let over_high_water = u128::from(used_bytes) * 100
                >= u128::from(snap.wal_max_bytes) * u128::from(threshold_pct);
            self.wal_shedding_active
                .store(over_high_water, Ordering::Relaxed);
            if over_high_water {
                return Some(BudgetRefusal {
                    kind: BudgetRefusalKind::RateLimited,
                    scope: BudgetScope::QueueFull,
                    message: format!(
                        "OneUptime's telemetry buffer is nearly full, so it is not taking {} for now. Retry in {retry} seconds.",
                        signal.words()
                    ),
                    resets_at,
                    retry_after_seconds: Some(retry),
                });
            }
        }

        // 2. Fair per-project noisy-neighbor shedding once the WAL reaches 50% full:
        // shed the dominant project first so quieter projects keep landing telemetry.
        if self.settings.project_wal_share_percent > 0
            && u128::from(used_bytes) * 100 >= u128::from(snap.wal_max_bytes) * 50
        {
            let normalized = project_id.trim().to_ascii_lowercase();
            let proj_bytes = snap
                .project_pending_bytes
                .get(&normalized)
                .copied()
                .unwrap_or(0);
            let tracked_total: u64 = snap
                .project_pending_bytes
                .values()
                .copied()
                .fold(0u64, |acc, v| acc.saturating_add(v));
            if tracked_total > 0
                && proj_bytes > 0
                && u128::from(proj_bytes) * 100
                    >= u128::from(tracked_total)
                        * u128::from(self.settings.project_wal_share_percent.min(100))
            {
                return Some(BudgetRefusal {
                    kind: BudgetRefusalKind::RateLimited,
                    scope: BudgetScope::QueueBacklogged,
                    message: format!(
                        "OneUptime has not yet stored the {} this project already sent, and the telemetry buffer is busy. Retry in {retry} seconds.",
                        signal.words()
                    ),
                    resets_at,
                    retry_after_seconds: Some(retry),
                });
            }
        }

        None
    }

    /// Returns a copy of the latest refreshed shedding snapshot.
    pub fn snapshot(&self) -> SheddingSnapshot {
        self.snapshot.read().clone()
    }

    /// Returns whether ClickHouse insert backpressure was observed on the latest fresh refresh.
    pub fn is_clickhouse_backpressure_active(&self) -> bool {
        let snap = self.snapshot.read();
        snap.read_at
            .is_some_and(|at| at.elapsed() <= self.settings.stale_after)
            && snap.is_clickhouse_backpressure_active
    }

    /// Refreshes the shedding snapshot from PostgreSQL `ou_jobs` and Valkey.
    /// Never panics; keeps previous state until stale if backends cannot be read.
    pub async fn refresh(&self) {
        let mut read_any = false;
        let mut counts: HashMap<(String, BudgetSignal), u64> = HashMap::new();

        if self.settings.project_queue_limit > 0 {
            if let Some(pool) = &self.pool {
                match sqlx::query(OU_JOBS_TELEMETRY_BACKLOG_SQL)
                    .fetch_all(pool)
                    .await
                {
                    Ok(rows) => {
                        read_any = true;
                        for row in rows {
                            let idem: Option<String> =
                                row.try_get("idempotency_key").ok().flatten();
                            let parsed = idem
                                .as_deref()
                                .and_then(parse_queued_telemetry_job_key)
                                .or_else(|| {
                                    let pid = row
                                        .try_get::<Option<String>, _>("project_id")
                                        .ok()
                                        .flatten()?;
                                    let jtype = row
                                        .try_get::<Option<String>, _>("job_type")
                                        .ok()
                                        .flatten()?;
                                    let sig = budget_signal_for_job_type(&jtype)?;
                                    Some((pid.trim().to_ascii_lowercase(), sig))
                                });
                            if let Some(key) = parsed {
                                *counts.entry(key).or_insert(0) += 1;
                            }
                        }
                    }
                    Err(err) => {
                        tracing::debug!(
                            error = %err,
                            "ValkeyQueueShedder: could not query ou_jobs backlog"
                        );
                    }
                }
            }
        }

        let mut is_over_memory = false;
        let mut is_ch_backpressure = false;
        // Valkey's memory as last read: `used_memory` and `maxmemory`.
        let mut memory: (Option<u64>, Option<u64>) = (None, None);

        if let Some(client) = self.valkey.as_ref().filter(|c| c.is_connected()) {
            if self.settings.valkey_memory_limit_percent > 0 {
                let info_cmd = CustomCommand::new_static("INFO", ClusterHash::Random, false);
                match client
                    .custom::<String, _>(info_cmd, vec!["memory".to_string()])
                    .await
                {
                    Ok(raw) => {
                        read_any = true;
                        let parsed = parse_valkey_info(&raw);
                        is_over_memory = is_valkey_over_memory_limit(
                            &parsed,
                            self.settings.valkey_memory_limit_percent,
                        );
                        let count = |name: &str| parsed.get(name).and_then(|v| v.parse().ok());
                        memory = (count("used_memory"), count("maxmemory"));
                    }
                    Err(err) => {
                        tracing::debug!(
                            error = %err,
                            "ValkeyQueueShedder: INFO memory failed"
                        );
                    }
                }
            }

            match client
                .get::<Option<String>, _>(TELEMETRY_INSERT_BACKPRESSURE_KEY)
                .await
            {
                Ok(val) => {
                    read_any = true;
                    is_ch_backpressure = val.is_some();
                }
                Err(err) => {
                    tracing::debug!(
                        error = %err,
                        "ValkeyQueueShedder: backpressure key check failed"
                    );
                }
            }
        }

        if !read_any {
            return;
        }

        let write = {
            let mut snap = self.snapshot.write();
            let limit = self.settings.project_queue_limit;
            let release_limit = ((limit as f64) * SHEDDING_RELEASE_SHARE).ceil() as u64;
            let mut next_refused = HashMap::new();
            if limit > 0 {
                for (key, count) in counts {
                    let threshold = if snap.refused_projects.contains_key(&key) {
                        release_limit
                    } else {
                        limit
                    };
                    if count >= threshold {
                        next_refused.insert(key, count);
                    }
                }
            }
            snap.refused_projects = next_refused;
            snap.is_valkey_over_memory_limit = is_over_memory;
            snap.is_clickhouse_backpressure_active = is_ch_backpressure;
            snap.read_at = Some(Instant::now());
            self.refusals_write(&snap, memory)
        };

        // What OneUptime Health reads of it. Never fails.
        let fleet = self.refusals_fleet.read().clone();
        if let Some(fleet) = fleet {
            fleet.publish(&write).await;
        }
    }

    /// What a refresh decided, as the process writes it for OneUptime Health
    /// (`getTelemetryIngestRefusalsWrite`): the projects and signals it
    /// refuses for their backlog, whether it refuses everyone's for Valkey's
    /// memory, and that memory as read.
    fn refusals_write(
        &self,
        snap: &SheddingSnapshot,
        (used_memory, max_memory): (Option<u64>, Option<u64>),
    ) -> TelemetryIngestRefusalsWrite {
        let mut projects: Vec<TelemetryIngestRefusedProjectSnapshot> = snap
            .refused_projects
            .iter()
            .map(
                |((project_id, signal), queued)| TelemetryIngestRefusedProjectSnapshot {
                    project_id: project_id.clone(),
                    signal: signal.slug().to_string(),
                    estimated_queued_batches: *queued,
                },
            )
            .collect();
        projects.sort_by(|left, right| {
            (&left.project_id, &left.signal).cmp(&(&right.project_id, &right.signal))
        });
        TelemetryIngestRefusalsWrite {
            read_at: Utc::now().timestamp_millis(),
            project_queue_limit: self.settings.project_queue_limit,
            valkey_memory_limit_percent: self.settings.valkey_memory_limit_percent,
            is_refusing_all: snap.is_valkey_over_memory_limit,
            used_memory_in_bytes: used_memory,
            // 0 is no maxmemory: no share of it to measure.
            max_memory_in_bytes: max_memory.filter(|max| *max > 0),
            // This release keeps its queues in PostgreSQL: no queue Valkey.
            is_queue_valkey_separate: false,
            projects,
        }
    }

    /// Spawns a periodic background refresher until `shutdown` fires.
    pub fn spawn_background_refresher(
        self: &Arc<Self>,
        mut shutdown: watch::Receiver<bool>,
    ) -> tokio::task::JoinHandle<()> {
        let shedder = Arc::clone(self);
        let interval_dur = self
            .settings
            .refresh_interval
            .max(Duration::from_millis(100));
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval_dur);
            loop {
                tokio::select! {
                    _ = ticker.tick() => {
                        shedder.refresh().await;
                    }
                    _ = shutdown.changed() => {
                        if *shutdown.borrow() {
                            break;
                        }
                    }
                }
            }
        })
    }
}

impl QueueShedder for ValkeyQueueShedder {
    fn check_shed(&self, project_id: &str, signal: BudgetSignal) -> Option<BudgetRefusal> {
        if let Some(refusal) = self.check_wal_pressure(project_id, signal) {
            return Some(refusal);
        }

        let snap = self.snapshot.read();
        let read_at = snap.read_at?;
        if read_at.elapsed() > self.settings.stale_after {
            return None;
        }

        let retry = self.settings.retry_after_seconds.max(1);
        let resets_at = Utc::now() + ChronoDuration::seconds(i64::try_from(retry).unwrap_or(30));

        if snap.is_valkey_over_memory_limit
            || (self.settings.shed_on_clickhouse_backpressure
                && snap.is_clickhouse_backpressure_active)
        {
            return Some(BudgetRefusal {
                kind: BudgetRefusalKind::RateLimited,
                scope: BudgetScope::QueueFull,
                message: format!(
                    "OneUptime's telemetry queue is nearly full, so it is not taking {} for now. Retry in {retry} seconds.",
                    signal.words()
                ),
                resets_at,
                retry_after_seconds: Some(retry),
            });
        }

        let key = (project_id.trim().to_ascii_lowercase(), signal);
        let queued = snap.refused_projects.get(&key).copied()?;
        Some(BudgetRefusal {
            kind: BudgetRefusalKind::RateLimited,
            scope: BudgetScope::QueueBacklogged,
            message: format!(
                "OneUptime has not yet stored the {} this project already sent: about {queued} batches are waiting, and a project may have {} waiting. Retry in {retry} seconds.",
                signal.words(),
                self.settings.project_queue_limit
            ),
            resets_at,
            retry_after_seconds: Some(retry),
        })
    }
}
