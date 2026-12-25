//! Valkey-backed RPM limiter, queue/backpressure shedder, and ClickHouse
//! insert-backpressure recorder (`valkey_gates.rs`).
//!
//! - [`ValkeyRpmLimiter`]: implements [`RpmRateLimiter`] using Node's exact
//!   atomic Lua script (`INCRBY` + `EXPIRE 120`) under
//!   `telemetry:ingestkey:rate:<ingestionKeyId>:<minuteBucket>`. Fails OPEN when
//!   Valkey is unreachable (`RpmDecision::CounterUnavailable`).
//! - [`ValkeyQueueShedder`]: implements [`QueueShedder`] by periodically
//!   refreshing an in-memory snapshot from Valkey's `INFO memory`, as Node's
//!   `TelemetryIngestShedding` decided; and on each request from the local
//!   `WalBatchWriter`'s fill. Node also bounded the batches one project could
//!   have waiting in the telemetry queue: telemetry waits in no queue now, and
//!   a project is refused by its share of the WAL instead (#17625).
//! - [`TelemetryInsertBackpressure`] — records
//!   [`TELEMETRY_INSERT_BACKPRESSURE_KEY`] in Valkey with Node's
//!   exact 2-minute TTL and 10-second per-process throttle whenever ClickHouse
//!   pushes back or fails an insert.

use crate::auth::{BudgetRefusal, BudgetRefusalKind, BudgetScope, BudgetSignal, QueueShedder};
use crate::wal_writer::WalBatchWriter;
use chrono::{Duration as ChronoDuration, Utc};
use fred::clients::Client;
use fred::interfaces::ClientLike;
use fred::types::{ClusterHash, CustomCommand};
use ou_admin::telemetry_refusals::{
    TelemetryIngestRefusalsFleet, TelemetryIngestRefusalsWrite,
    TelemetryIngestWalRefusedProjectSnapshot,
};
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use ou_db_ch::{is_permanent_clickhouse_insert_error, ClickHouseError};
use ou_runtime::faults::caught;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

// ============================================================================
// 1. ValkeyRpmLimiter (canonical implementation lives in `crate::key_rate_limit`)
// ============================================================================

pub use crate::key_rate_limit::{
    ValkeyRpmLimiter, KEY_RATE_PREFIX as RPM_RATE_KEY_PREFIX,
    KEY_RATE_SCRIPT as ATOMIC_INCR_WITH_EXPIRE_LUA, KEY_RATE_TTL_SECONDS as RPM_RATE_TTL_SECONDS,
    RETRY_AFTER_JITTER_MAX_SECONDS as RPM_RETRY_AFTER_JITTER_MAX_SECONDS,
};

/// Builds the Valkey key for `ingestion_key_id` in UTC minute bucket `minute_bucket`.
pub fn rpm_rate_key(ingestion_key_id: &str, minute_bucket: i64) -> String {
    format!("{RPM_RATE_KEY_PREFIX}{ingestion_key_id}:{minute_bucket}")
}

// ============================================================================
// 2. TelemetryInsertBackpressure (ClickHouse -> Valkey backpressure marker)
// ============================================================================

/// The Valkey key that says ClickHouse pushes back on telemetry inserts
/// (`TELEMETRY_INSERT_BACKPRESSURE_KEY`).
pub const TELEMETRY_INSERT_BACKPRESSURE_KEY: &str =
    ou_admin::clickhouse_health::INSERT_BACKPRESSURE_KEY;

/// Whether ClickHouse pushes back on telemetry inserts, as
/// `TelemetryInsertBackpressure.isActive` asks: the key is present in `cache`.
/// A cache that does not answer returns `false`.
pub async fn is_clickhouse_pushing_back(cache: &dyn CacheBackend) -> bool {
    matches!(
        cache.get(TELEMETRY_INSERT_BACKPRESSURE_KEY).await,
        Ok(Some(_))
    )
}

/// How long a ClickHouse insert failure marks backpressure in Valkey (`BACKPRESSURE_WINDOW_MS`).
pub const BACKPRESSURE_WINDOW: Duration = Duration::from_secs(2 * 60);
/// Minimum interval between Valkey writes per process (`RECORD_INTERVAL_MS`).
pub const BACKPRESSURE_RECORD_INTERVAL: Duration = Duration::from_secs(10);

/// Returns `true` when `err` represents a retryable ClickHouse overload or
/// reachability failure that should signal backpressure (`isRetryableInsertError`).
pub fn is_retryable_clickhouse_insert_error(err: &ClickHouseError) -> bool {
    match err {
        ClickHouseError::Timeout(_)
        | ClickHouseError::Backpressure { .. }
        | ClickHouseError::Away(_) => true,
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
        | ClickHouseError::TooLarge { .. }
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
        is_clickhouse_pushing_back(self.cache.as_ref()).await
    }

    /// Resets the local throttle timestamp (for tests).
    pub fn reset_throttle(&self) {
        self.last_recorded_at_ms.store(0, Ordering::SeqCst);
    }
}

// ============================================================================
// 3. ValkeyQueueShedder (Node's TelemetryIngestShedding, and the WAL's fill)
// ============================================================================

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
/// shed first once the WAL reaches [`WAL_PROJECT_SHARE_FROM_PERCENT`] utilization (`50%`).
pub const DEFAULT_PROJECT_WAL_SHARE_PERCENT: u64 = 50;
/// The local WAL utilization percentage from which a project holding
/// [`QueueShedderSettings::project_wal_share_percent`] of it is shed first:
/// once it is half full.
pub const WAL_PROJECT_SHARE_FROM_PERCENT: u64 = 50;

/// Whether `part` is `percent` of `whole` or more, in whole numbers that do not overflow.
fn is_at_share(part: u64, whole: u64, percent: u64) -> bool {
    u128::from(part) * 100 >= u128::from(whole) * u128::from(percent)
}

/// `part` of `whole` in whole percent, rounded down; 0 of nothing.
fn share_percent(part: u64, whole: u64) -> u64 {
    if whole == 0 {
        return 0;
    }
    u64::try_from(u128::from(part) * 100 / u128::from(whole)).unwrap_or(u64::MAX)
}

/// What the local WAL refuses, as a refresh writes it for OneUptime Health.
#[derive(Debug, Default)]
struct WalRefusals {
    /// Every project's bulk telemetry, as the next request would be judged.
    is_refusing_all: bool,
    /// What the WAL holds on disk and in memory, and may hold on disk.
    used_bytes: Option<u64>,
    max_bytes: Option<u64>,
    /// The projects that hold most of it, each with its share.
    projects: Vec<TelemetryIngestWalRefusedProjectSnapshot>,
}

/// Tuning settings for [`ValkeyQueueShedder`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueShedderSettings {
    /// Valkey `used_memory / maxmemory * 100` threshold at which to shed all bulk signals (`0` disables).
    pub valkey_memory_limit_percent: u64,
    /// `Retry-After` seconds surfaced on HTTP 429 / gRPC RESOURCE_EXHAUSTED.
    pub retry_after_seconds: u64,
    /// How frequently the background task refreshes the snapshot.
    pub refresh_interval: Duration,
    /// Maximum age of a snapshot before failing open.
    pub stale_after: Duration,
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
            valkey_memory_limit_percent: DEFAULT_VALKEY_MEMORY_LIMIT_PERCENT,
            retry_after_seconds: DEFAULT_SHED_RETRY_AFTER_SECONDS,
            refresh_interval: DEFAULT_SHED_REFRESH_INTERVAL,
            stale_after: DEFAULT_SHED_STALE_AFTER,
            wal_high_water_percent: DEFAULT_WAL_HIGH_WATER_PERCENT,
            project_wal_share_percent: DEFAULT_PROJECT_WAL_SHARE_PERCENT,
        }
    }
}

impl QueueShedderSettings {
    /// Reads queue-shedding thresholds from `env` via `EnvSource`.
    pub fn from_env(env: &EnvSource) -> Self {
        let mut warnings = Vec::new();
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
            valkey_memory_limit_percent,
            ..Self::default()
        }
    }
}

/// Point-in-time shedding snapshot refreshed from Valkey.
#[derive(Debug, Clone, Default)]
pub struct SheddingSnapshot {
    /// `true` when Valkey `used_memory >= maxmemory * limit_percent / 100`.
    pub is_valkey_over_memory_limit: bool,
    /// Monotonic instant when this snapshot was last updated (`None` before first refresh).
    pub read_at: Option<Instant>,
    /// Monotonic instant when Valkey `INFO memory` was last read (`None` until a memory
    /// read succeeds or memory shedding is disabled during a refresh).
    pub memory_read_at: Option<Instant>,
    /// Last Valkey `used_memory` and `maxmemory` observed by `INFO memory`.
    pub valkey_memory: (Option<u64>, Option<u64>),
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

/// Production [`QueueShedder`] reading Valkey's memory, and the local
/// `WalBatchWriter`'s disk/memory pressure + per-project fair-share attribution.
pub struct ValkeyQueueShedder {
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
            .field("valkey_over_memory", &snap.is_valkey_over_memory_limit)
            .field(
                "wal_shedding_active",
                &self.wal_shedding_active.load(Ordering::Relaxed),
            )
            .finish()
    }
}

impl ValkeyQueueShedder {
    /// Creates a new `ValkeyQueueShedder` that reads the memory of `valkey`, when there is one.
    pub fn new(valkey: Option<Client>, settings: QueueShedderSettings) -> Self {
        Self {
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
    /// refuses every project's for Valkey's memory or for its WAL, or a
    /// project that holds most of its WAL, and taken back once it refuses
    /// none of them.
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

    /// The WAL utilization percentage under which bulk signals are taken again
    /// once shed: [`SHEDDING_RELEASE_SHARE`] of the high-water mark.
    fn wal_release_percent(&self) -> u64 {
        let high_pct = self.settings.wal_high_water_percent.min(100);
        ((high_pct as f64) * SHEDDING_RELEASE_SHARE).ceil() as u64
    }

    /// The WAL utilization percentage at which bulk signals are shed now: the
    /// high-water mark, or the release share while shedding (80% hysteresis);
    /// none while the high-water mark is off.
    fn wal_line_percent(&self, was_shedding: bool) -> Option<u64> {
        (self.settings.wal_high_water_percent > 0).then(|| {
            if was_shedding {
                self.wal_release_percent()
            } else {
                self.settings.wal_high_water_percent.min(100)
            }
        })
    }

    /// Whether the WAL, holding `used_bytes` of `max_bytes`, is full enough
    /// that a project holding most of it is shed first.
    fn is_wal_shedding_projects(&self, used_bytes: u64, max_bytes: u64) -> bool {
        self.settings.project_wal_share_percent > 0
            && is_at_share(used_bytes, max_bytes, WAL_PROJECT_SHARE_FROM_PERCENT)
    }

    /// Whether a project holding `project_bytes` of the `tracked_total` bytes
    /// the WAL attributes to projects holds enough of it to be shed.
    fn is_wal_project_share(&self, project_bytes: u64, tracked_total: u64) -> bool {
        tracked_total > 0
            && project_bytes > 0
            && is_at_share(
                project_bytes,
                tracked_total,
                self.settings.project_wal_share_percent.min(100),
            )
    }

    /// What the WAL refuses now, as a refresh writes it for OneUptime Health:
    /// every project's bulk telemetry, judged as the next request would be
    /// from the side of the hysteresis it is on (without moving it), and the
    /// projects holding most of a half-full WAL - shed by their share even
    /// while every project's is.
    fn wal_refusals(&self) -> WalRefusals {
        let Some(wal) = self.wal_writer.read().clone() else {
            return WalRefusals::default();
        };
        let snap = wal.pressure_snapshot();
        if snap.wal_max_bytes == 0 {
            return WalRefusals::default();
        }
        let used_bytes = snap
            .wal_disk_bytes
            .saturating_add(snap.in_memory_bytes as u64);
        let was_shedding = self.wal_shedding_active.load(Ordering::Relaxed);
        let is_refusing_all = self
            .wal_line_percent(was_shedding)
            .is_some_and(|line| is_at_share(used_bytes, snap.wal_max_bytes, line));
        let mut projects = Vec::new();
        if self.is_wal_shedding_projects(used_bytes, snap.wal_max_bytes) {
            let tracked_total: u64 = snap
                .project_pending_bytes
                .values()
                .copied()
                .fold(0u64, |acc, v| acc.saturating_add(v));
            for (project_id, bytes) in &snap.project_pending_bytes {
                if self.is_wal_project_share(*bytes, tracked_total) {
                    projects.push(TelemetryIngestWalRefusedProjectSnapshot {
                        project_id: project_id.clone(),
                        share_percent: share_percent(*bytes, tracked_total),
                    });
                }
            }
            projects.sort_by(|left, right| {
                right
                    .share_percent
                    .cmp(&left.share_percent)
                    .then_with(|| left.project_id.cmp(&right.project_id))
            });
        }
        WalRefusals {
            is_refusing_all,
            used_bytes: Some(used_bytes),
            max_bytes: Some(snap.wal_max_bytes),
            projects,
        }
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
        let was_shedding = self.wal_shedding_active.load(Ordering::Relaxed);
        if let Some(line) = self.wal_line_percent(was_shedding) {
            let over_high_water = is_at_share(used_bytes, snap.wal_max_bytes, line);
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
        if self.is_wal_shedding_projects(used_bytes, snap.wal_max_bytes) {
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
            if self.is_wal_project_share(proj_bytes, tracked_total) {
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

    /// Refreshes the shedding snapshot from Valkey, and writes what this
    /// process refuses for OneUptime Health. Never panics; keeps the last
    /// reading until it is stale while Valkey's memory cannot be read.
    pub async fn refresh(&self) {
        // Valkey's memory verdict and `(used_memory, maxmemory)` when `INFO memory` succeeded.
        type ValkeyMemoryRead = (bool, (Option<u64>, Option<u64>));
        let mut memory_read: Option<ValkeyMemoryRead> = None;

        if self.settings.valkey_memory_limit_percent == 0 {
            memory_read = Some((false, (None, None)));
        } else if let Some(client) = self.valkey.as_ref().filter(|c| c.is_connected()) {
            let info_cmd = CustomCommand::new_static("INFO", ClusterHash::Random, false);
            match client
                .custom::<String, _>(info_cmd, vec!["memory".to_string()])
                .await
            {
                Ok(raw) => {
                    let parsed = parse_valkey_info(&raw);
                    let is_over_memory = is_valkey_over_memory_limit(
                        &parsed,
                        self.settings.valkey_memory_limit_percent,
                    );
                    let count = |name: &str| parsed.get(name).and_then(|v| v.parse().ok());
                    memory_read =
                        Some((is_over_memory, (count("used_memory"), count("maxmemory"))));
                }
                Err(err) => {
                    tracing::debug!(
                        error = %err,
                        "ValkeyQueueShedder: INFO memory failed"
                    );
                }
            }
        }

        // Read before the snapshot is locked, so no request waits on the WAL's locks.
        let wal = self.wal_refusals();
        let now = Instant::now();
        let write = {
            let mut snap = self.snapshot.write();
            if let Some((is_over_memory, memory)) = memory_read {
                snap.is_valkey_over_memory_limit = is_over_memory;
                snap.valkey_memory = memory;
                snap.memory_read_at = Some(now);
            }
            snap.read_at = Some(now);
            self.refusals_write(&snap, wal)
        };

        // What OneUptime Health reads of it. Never fails.
        let fleet = self.refusals_fleet.read().clone();
        if let Some(fleet) = fleet {
            fleet.publish(&write).await;
        }
    }

    /// What a refresh decided, as the process writes it for OneUptime Health
    /// (`getTelemetryIngestRefusalsWrite`): whether it refuses everyone's for
    /// Valkey's memory, and that memory as read. Then, in fields of this
    /// release's own (#15526): whether it refuses everyone's for its WAL, the
    /// projects that hold most of it, how full it is and the lines it refuses
    /// from.
    fn refusals_write(
        &self,
        snap: &SheddingSnapshot,
        wal: WalRefusals,
    ) -> TelemetryIngestRefusalsWrite {
        let memory_fresh = snap
            .memory_read_at
            .is_some_and(|at| at.elapsed() <= self.settings.stale_after);
        let (used_memory, max_memory) = if memory_fresh {
            snap.valkey_memory
        } else {
            (None, None)
        };
        TelemetryIngestRefusalsWrite {
            read_at: Utc::now().timestamp_millis(),
            valkey_memory_limit_percent: self.settings.valkey_memory_limit_percent,
            is_refusing_all: memory_fresh && snap.is_valkey_over_memory_limit,
            used_memory_in_bytes: used_memory,
            // 0 is no maxmemory: no share of it to measure.
            max_memory_in_bytes: max_memory.filter(|max| *max > 0),
            // This release keeps its queues in PostgreSQL: no queue Valkey.
            is_queue_valkey_separate: false,
            wal_high_water_percent: self.settings.wal_high_water_percent.min(100),
            wal_release_percent: if self.settings.wal_high_water_percent > 0 {
                self.wal_release_percent()
            } else {
                0
            },
            wal_project_share_percent: self.settings.project_wal_share_percent.min(100),
            is_refusing_all_for_wal: wal.is_refusing_all,
            wal_used_bytes: wal.used_bytes,
            wal_max_bytes: wal.max_bytes,
            wal_projects: wal.projects,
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
                        let _ = caught(shedder.refresh()).await;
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
        let retry = self.settings.retry_after_seconds.max(1);
        let resets_at = Utc::now() + ChronoDuration::seconds(i64::try_from(retry).unwrap_or(30));

        let memory_fresh = snap
            .memory_read_at
            .is_some_and(|at| at.elapsed() <= self.settings.stale_after);
        if memory_fresh && snap.is_valkey_over_memory_limit {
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

        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wal_writer::WalBatcherConfig;
    use ou_cache::{LocalCacheBackend, ValkeyCacheBackend};
    use ou_db_ch::WalConfig;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const NOISY: &str = "0f6f5a0e-6f1d-4c8e-9a3c-1b2d3e4f5a6b";
    const QUIET: &str = "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d";

    fn shedder(settings: QueueShedderSettings) -> ValkeyQueueShedder {
        ValkeyQueueShedder::new(None, settings)
    }

    /// A project's telemetry, committed to the WAL: `bytes` of NDJSON.
    async fn commit(writer: &WalBatchWriter, project_id: &str, bytes: usize) -> TestResult {
        let line = format!("{{\"msg\":\"{}\"}}\n", "a".repeat(bytes - 11)).into_bytes();
        writer
            .commit_request_batches_for_project(
                project_id,
                vec![("LogItemV3".to_string(), line, 1)],
            )
            .await?;
        Ok(())
    }

    #[test]
    fn a_refresh_writes_the_lines_it_refuses_from_and_what_its_wal_refuses() {
        let now = Instant::now();
        let read = SheddingSnapshot {
            read_at: Some(now),
            memory_read_at: Some(now),
            ..SheddingSnapshot::default()
        };
        let by_default = shedder(QueueShedderSettings::default());
        let written = by_default.refusals_write(&read, WalRefusals::default());
        assert!(!written.is_refusing_anything());
        assert_eq!(
            (
                written.wal_high_water_percent,
                written.wal_release_percent,
                written.wal_project_share_percent
            ),
            (85, 68, 50)
        );
        assert_eq!(
            (written.wal_used_bytes, written.wal_max_bytes),
            (None, None)
        );

        // What the WAL refuses is written as it was read.
        let written = by_default.refusals_write(
            &read,
            WalRefusals {
                is_refusing_all: true,
                used_bytes: Some(900),
                max_bytes: Some(1_000),
                projects: vec![TelemetryIngestWalRefusedProjectSnapshot {
                    project_id: NOISY.to_string(),
                    share_percent: 91,
                }],
            },
        );
        assert!(written.is_refusing_anything());
        assert!(written.is_refusing_all_for_wal);
        // Nothing a Node release's reader would take for Valkey's memory.
        assert!(!written.is_refusing_all);
        assert_eq!(
            (written.wal_used_bytes, written.wal_max_bytes),
            (Some(900), Some(1_000))
        );
        assert_eq!(written.wal_projects[0].project_id, NOISY);

        // The WAL's lines off: none written.
        let off = shedder(QueueShedderSettings {
            wal_high_water_percent: 0,
            project_wal_share_percent: 0,
            ..QueueShedderSettings::default()
        })
        .refusals_write(&read, WalRefusals::default());
        assert_eq!(
            (
                off.wal_high_water_percent,
                off.wal_release_percent,
                off.wal_project_share_percent
            ),
            (0, 0, 0)
        );
    }

    /// A reading of Valkey's memory decides for `stale_after` while the next
    /// ones fail, and for no longer.
    #[tokio::test]
    async fn a_reading_of_valkeys_memory_refuses_everyone_until_it_is_stale() {
        let now = Instant::now();
        let stale = now.checked_sub(Duration::from_secs(120)).unwrap_or(now);
        // No Valkey answers: a refresh leaves the last reading as it is.
        let shed = shedder(QueueShedderSettings {
            valkey_memory_limit_percent: 85,
            stale_after: Duration::from_secs(60),
            ..QueueShedderSettings::default()
        });
        {
            let mut snap = shed.snapshot.write();
            snap.is_valkey_over_memory_limit = true;
            snap.valkey_memory = (Some(900), Some(1_000));
            snap.memory_read_at = Some(now);
        }
        shed.refresh().await;
        let refusal = shed.check_shed(QUIET, BudgetSignal::Metrics);
        assert_eq!(
            refusal.as_ref().map(|r| r.scope),
            Some(BudgetScope::QueueFull)
        );
        let written = shed.refusals_write(&shed.snapshot(), WalRefusals::default());
        assert!(written.is_refusing_all);
        assert_eq!(written.used_memory_in_bytes, Some(900));
        assert_eq!(written.max_memory_in_bytes, Some(1_000));

        shed.snapshot.write().memory_read_at = Some(stale);
        shed.refresh().await;
        assert!(shed.check_shed(QUIET, BudgetSignal::Metrics).is_none());
        let written = shed.refusals_write(&shed.snapshot(), WalRefusals::default());
        assert!(!written.is_refusing_all);
        assert_eq!(written.used_memory_in_bytes, None);
    }

    #[tokio::test]
    async fn the_wal_is_read_as_the_next_request_would_be_judged_without_moving_its_hysteresis(
    ) -> TestResult {
        // Without a WAL there is nothing to read.
        let without = shedder(QueueShedderSettings::default()).wal_refusals();
        assert!(!without.is_refusing_all);
        assert_eq!((without.used_bytes, without.max_bytes), (None, None));
        assert!(without.projects.is_empty());

        let dir = tempfile::tempdir()?;
        let mut wal = WalConfig::new(dir.path().join("wal"));
        wal.max_total_bytes = 1_000;
        let writer = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(wal))?);
        let shedder = shedder(QueueShedderSettings::default()).with_wal_writer(Arc::clone(&writer));
        // About 73% full, the noisy project holding 91% of it.
        commit(&writer, NOISY, 631).await?;
        commit(&writer, QUIET, 61).await?;
        let read = shedder.wal_refusals();
        assert!(!read.is_refusing_all);
        assert_eq!(read.max_bytes, Some(1_000));
        assert!(
            read.used_bytes
                .is_some_and(|used| (700..850).contains(&used)),
            "{:?}",
            read.used_bytes
        );
        assert_eq!(
            read.projects,
            vec![TelemetryIngestWalRefusedProjectSnapshot {
                project_id: NOISY.to_string(),
                share_percent: 91,
            }]
        );

        // Once past the high-water mark, it refuses until under the release
        // share: under the mark now, the next request is still refused.
        shedder.wal_shedding_active.store(true, Ordering::Relaxed);
        assert!(shedder.wal_refusals().is_refusing_all);
        assert!(shedder.check_shed(QUIET, BudgetSignal::Logs).is_some());
        assert!(shedder.wal_refusals().is_refusing_all);
        // A refresh's read moves nothing.
        shedder.wal_shedding_active.store(false, Ordering::Relaxed);
        assert!(!shedder.wal_refusals().is_refusing_all);
        assert!(!shedder.wal_shedding_active.load(Ordering::Relaxed));
        assert!(shedder.check_shed(QUIET, BudgetSignal::Logs).is_none());
        Ok(())
    }

    #[test]
    fn shares_are_whole_percent_rounded_down_without_overflowing() {
        assert_eq!(share_percent(531, 582), 91);
        assert_eq!(share_percent(1, 0), 0);
        assert_eq!(share_percent(u64::MAX, u64::MAX), 100);
        assert!(is_at_share(85, 100, 85));
        assert!(!is_at_share(84, 100, 85));
        assert!(is_at_share(u64::MAX, u64::MAX, 100));
    }

    #[tokio::test]
    async fn backpressure_settings_parsers_and_live_refresh_cover_remaining_paths() -> TestResult {
        assert_eq!(
            rpm_rate_key("k1", 42),
            format!("{RPM_RATE_KEY_PREFIX}k1:42")
        );

        // Retryable ClickHouse insert error classification.
        assert!(is_retryable_clickhouse_insert_error(
            &ClickHouseError::Timeout("t".into())
        ));
        assert!(is_retryable_clickhouse_insert_error(
            &ClickHouseError::Backpressure {
                status_code: 429,
                used_bytes: 100,
                incoming_bytes: 50,
                max_bytes: 100,
            }
        ));
        assert!(is_retryable_clickhouse_insert_error(
            &ClickHouseError::Http("HTTP 503 overloaded".into())
        ));
        assert!(!is_retryable_clickhouse_insert_error(
            &ClickHouseError::Http("AUTHENTICATION_FAILED".into())
        ));
        assert!(!is_retryable_clickhouse_insert_error(
            &ClickHouseError::BadQuery("bad".into())
        ));
        assert!(!is_retryable_clickhouse_insert_error(
            &ClickHouseError::Schema("schema".into())
        ));
        assert!(!is_retryable_clickhouse_insert_error(
            &ClickHouseError::Protocol("proto".into())
        ));

        // Backpressure recorder throttle & reset.
        let cache = Arc::new(LocalCacheBackend::new(32));
        let bp = TelemetryInsertBackpressure::with_timings(
            cache,
            Duration::from_secs(60),
            Duration::from_secs(10),
        );
        assert!(format!("{bp:?}").contains("TelemetryInsertBackpressure"));
        assert!(!bp.is_active().await);
        assert!(bp.record_at(10_000).await);
        assert!(bp.is_active().await);
        assert!(!bp.record_at(15_000).await);
        bp.reset_throttle();
        assert!(bp.record().await);

        // QueueShedderSettings::from_env (valid + invalid warning).
        let mut env = EnvSource::new();
        env.set("TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT", "999");
        let parsed_settings = QueueShedderSettings::from_env(&env);
        assert_eq!(
            parsed_settings.valkey_memory_limit_percent,
            DEFAULT_VALKEY_MEMORY_LIMIT_PERCENT
        );

        // INFO parser & memory limit checks.
        let info = parse_valkey_info("# Memory\n\nused_memory:900\nmaxmemory:1000\n");
        assert!(is_valkey_over_memory_limit(&info, 85));
        assert!(!is_valkey_over_memory_limit(&info, 0));
        assert!(!is_valkey_over_memory_limit(&HashMap::new(), 85));

        // Live Valkey refresh + background refresher.
        let valkey = match std::env::var("OU_TEST_VALKEY_URL") {
            Ok(url) => Some(Arc::new(ValkeyCacheBackend::connect(&url).await?)),
            Err(_) => None,
        };
        let mut shed = ValkeyQueueShedder::new(
            valkey.as_ref().map(|v| v.client().clone()),
            QueueShedderSettings {
                valkey_memory_limit_percent: 85,
                refresh_interval: Duration::from_millis(100),
                ..QueueShedderSettings::default()
            },
        );
        if let Some(v) = valkey.clone() {
            shed = shed.with_refusals_fleet(Arc::new(TelemetryIngestRefusalsFleet::new(v)));
        }
        assert!(format!("{shed:?}").contains("ValkeyQueueShedder"));
        let shed = Arc::new(shed);
        shed.refresh().await;
        assert!(shed.snapshot().read_at.is_some());
        assert_eq!(shed.snapshot().memory_read_at.is_some(), valkey.is_some());
        assert!(shed.check_shed(QUIET, BudgetSignal::Logs).is_none());

        // Background refresher ticks and shuts down cleanly.
        let (tx, rx) = watch::channel(false);
        let handle = shed.spawn_background_refresher(rx);
        let _ = tx.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;

        // Off, nothing of Valkey is read: what the WAL refuses is still written.
        let off_shed = ValkeyQueueShedder::new(
            valkey.as_ref().map(|v| v.client().clone()),
            QueueShedderSettings {
                valkey_memory_limit_percent: 0,
                ..QueueShedderSettings::default()
            },
        );
        off_shed.refresh().await;
        assert!(off_shed.snapshot().memory_read_at.is_some());
        assert_eq!(off_shed.snapshot().valkey_memory, (None, None));
        Ok(())
    }
}
