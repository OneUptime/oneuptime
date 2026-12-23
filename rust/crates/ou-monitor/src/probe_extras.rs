//! Probe API operational bookkeeping ported from Node:
//!
//! - [`ProbeAuthCache`]: SHA-256 probe key-hash cache (`probe-auth-key-hash:<probeId>`,
//!   120s TTL, `"revoked"` sentinel with write-only-if-unchanged race protection)
//!   matching `ProbeService.ts`.
//! - [`ProbePendingWorkHints`]: Valkey/CacheBackend-backed per-probe pending-work hints
//!   (`probe-pending-work:<probeId>`, 5-minute TTL, 5-second L1 cache, 250ms fail-open timeout)
//!   matching `ProbePendingWorkHints.ts`.
//! - [`ProbeAliveResponse`]: `/alive` extra answers (`pendingWork`, `raisedLogLevel`,
//!   `selfMonitoring`) matching `API/ProbeIngest/Probe.ts`.
//! - [`ProbeSchedulingMetrics`]: rolling-window slot wait, refusals, reconnects asked,
//!   monitor dispatch lag, monitor test wait and refusal episodes, and the view each
//!   replica writes into the `probe-scheduling-metrics` hash every 10 seconds, matching
//!   `ProbeSchedulingMetrics.ts` and `ProbeSchedulingFleetMetrics.publish`.
//! - [`ProbeUpdateEffects`]: `ProbeService.onUpdateSuccess` / `onDeleteSuccess` cache
//!   invalidation and pending-work hint upkeep.

use crate::probe_refusal_alarm::{
    log_refusal_notice, ProbeSchedulingRefusalAlarm, RefusalEpisode, SchedulingOutcome,
};
use crate::probe_store::StoredProbe;
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_crypto::timing_safe_equal;
use ou_domain_core::probe_pending_work as shared_pending_work;
pub use ou_domain_core::probe_pending_work::{ProbePendingWork, MARK_PENDING_MARGIN_MS};
use ou_runtime::app_metrics::probe as metrics;
use ou_runtime::faults::caught;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Valkey/Cache namespace for probe auth key-hash caching (`ProbeService.ts`).
pub const PROBE_AUTH_KEY_HASH_CACHE_NAMESPACE: &str = "probe-auth-key-hash";
/// Auth cache TTL in seconds (`PROBE_AUTH_KEY_HASH_CACHE_TTL_IN_SECONDS`).
pub const PROBE_AUTH_KEY_HASH_CACHE_TTL_SECS: u64 = 120;
/// Revocation sentinel preventing stale in-flight verification from re-caching an old key.
pub const PROBE_AUTH_KEY_REVOKED_SENTINEL: &str = "revoked";
/// Cache operation timeout on the probe auth path (`PROBE_CACHE_OPERATION_TIMEOUT_IN_MS`).
pub const PROBE_CACHE_OP_TIMEOUT: Duration = Duration::from_millis(2000);

/// Prefix for per-probe pending work hints (`PROBE_PENDING_WORK_KEY_PREFIX`).
pub const PROBE_PENDING_WORK_KEY_PREFIX: &str = "probe-pending-work:";
/// TTL for pending work hints (`PROBE_PENDING_WORK_TTL_SECONDS`).
pub const PROBE_PENDING_WORK_TTL_SECS: u64 = 5 * 60;
/// Process-local L1 cache TTL for pending work hints (`LOCAL_CACHE_TTL_MS`).
const PENDING_WORK_LOCAL_TTL: Duration = Duration::from_secs(5);
/// Strict timeout for pending work cache reads (`VALKEY_OP_TIMEOUT_MS`).
const PENDING_WORK_OP_TIMEOUT: Duration = Duration::from_millis(250);

/// The Valkey hash every App replica that serves probes writes its scheduling view
/// into, a field each, by the replica's name (`PROBE_SCHEDULING_METRICS_KEY`).
pub const PROBE_SCHEDULING_METRICS_KEY: &str = "probe-scheduling-metrics";
/// How often a replica writes its view (`PUBLISH_EVERY_MS`).
pub const PROBE_SCHEDULING_PUBLISH_EVERY: Duration = Duration::from_secs(10);
/// How long the hash is kept after the last write (`KEY_TTL_SECONDS`).
pub const PROBE_SCHEDULING_METRICS_TTL_SECS: i64 = 5 * 60;
/// A view written longer ago than this is a replica's that stopped (`STALE_AFTER_MS`).
pub const PROBE_SCHEDULING_STALE_AFTER_MS: i64 = 30 * 1000;
/// Rolling window for scheduling metrics (`PROBE_SCHEDULING_METRICS_WINDOW_SECONDS`).
pub const PROBE_SCHEDULING_METRICS_WINDOW_SECS: u64 = 60;
/// The lanes of the probe scheduling limit, as Node names them (`PROBE_SCHEDULING_LANES`).
pub const PROBE_SCHEDULING_LANES: [&str; 4] =
    ["work", "monitor-list", "network-devices", "monitor-tests"];
/// A slot is waited for from no time at all to the lane's wait limit (`SLOT_WAIT_BUCKETS_IN_MS`).
pub const SLOT_WAIT_BUCKETS_IN_MS: [f64; 16] = [
    1.0, 2.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2000.0, 3000.0, 4000.0, 5000.0,
    10000.0, 30000.0,
];
/// How late a monitor or a test is handed out (`LATENESS_BUCKETS_IN_SECONDS`).
pub const LATENESS_BUCKETS_IN_SECONDS: [f64; 18] = [
    0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 20.0, 30.0, 45.0, 60.0, 90.0, 120.0, 180.0, 300.0, 600.0,
    900.0, 1800.0, 3600.0,
];

const MAX_LOCAL_CACHE_ENTRIES: usize = 50_000;

/// Cached authenticated probe entry (stores only SHA-256 hex digest of key, never raw key).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedProbeAuth {
    pub key_sha256: String,
    pub id: String,
    pub project_id: Option<String>,
    pub name: String,
    pub description: Option<String>,
    pub is_global_probe: bool,
}

impl CachedProbeAuth {
    /// Builds a cache entry from `probe` and the verified `presented_key`.
    pub fn from_probe(probe: &StoredProbe, presented_key: &str) -> Self {
        Self {
            key_sha256: sha256_hex(presented_key),
            id: probe.id.clone(),
            project_id: probe.project_id.clone(),
            name: probe.name.clone(),
            description: probe.description.clone(),
            is_global_probe: probe.is_global_probe,
        }
    }

    /// Converts back into a [`StoredProbe`].
    pub fn into_stored_probe(self) -> StoredProbe {
        StoredProbe {
            id: self.id,
            project_id: self.project_id,
            name: self.name,
            description: self.description,
            is_global_probe: self.is_global_probe,
            last_alive: None,
        }
    }
}

/// Computes lowercase SHA-256 hex digest of `input`.
pub fn sha256_hex(input: &str) -> String {
    ou_crypto::sha256_hex(input.as_bytes())
}

/// Probe authentication cache with L1 in-process TTL cache + optional shared
/// [`CacheBackend`] (Valkey in HA mode), matching Node's `ProbeService` key-hash
/// cache with `"revoked"` sentinel race protection.
#[derive(Clone)]
pub struct ProbeAuthCache {
    local: Arc<Mutex<HashMap<String, (Instant, LocalAuthState)>>>,
    shared: Option<Arc<dyn CacheBackend>>,
    ttl: Duration,
}

#[derive(Debug, Clone)]
enum LocalAuthState {
    Valid(CachedProbeAuth),
    Revoked,
}

impl std::fmt::Debug for ProbeAuthCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeAuthCache")
            .field("has_shared", &self.shared.is_some())
            .field("ttl_secs", &self.ttl.as_secs())
            .finish_non_exhaustive()
    }
}

impl Default for ProbeAuthCache {
    fn default() -> Self {
        Self::new(None)
    }
}

impl ProbeAuthCache {
    /// Creates a new auth cache backed by an optional shared [`CacheBackend`].
    pub fn new(shared: Option<Arc<dyn CacheBackend>>) -> Self {
        Self {
            local: Arc::new(Mutex::new(HashMap::new())),
            shared,
            ttl: Duration::from_secs(PROBE_AUTH_KEY_HASH_CACHE_TTL_SECS),
        }
    }

    /// Cache key for `probe_id` (`probe-auth-key-hash-<lowercaseProbeId>`).
    pub fn cache_key(probe_id: &str) -> String {
        format!(
            "{PROBE_AUTH_KEY_HASH_CACHE_NAMESPACE}-{}",
            probe_id.trim().to_ascii_lowercase()
        )
    }

    /// Checks whether `probe_id` + `presented_key` matches a cached non-revoked entry.
    /// Compares SHA-256 digests in constant time; returns `None` on miss, mismatch,
    /// or revocation sentinel so the caller falls back to PostgreSQL.
    pub async fn get_verified(&self, probe_id: &str, presented_key: &str) -> Option<StoredProbe> {
        let norm_id = probe_id.trim().to_ascii_lowercase();
        let presented_hash = sha256_hex(presented_key);
        let now = Instant::now();

        // 1. Check L1 local cache first.
        {
            let mut guard = self.local.lock();
            if let Some((exp, state)) = guard.get(&norm_id) {
                if *exp > now {
                    return match state {
                        LocalAuthState::Valid(entry)
                            if timing_safe_equal(&entry.key_sha256, &presented_hash) =>
                        {
                            Some(entry.clone().into_stored_probe())
                        }
                        _ => None,
                    };
                }
                guard.remove(&norm_id);
            }
        }

        // 2. Check shared cache (Valkey) with strict timeout, failing open to DB.
        let shared = self.shared.as_ref()?;
        let key = Self::cache_key(&norm_id);
        let raw = tokio::time::timeout(PROBE_CACHE_OP_TIMEOUT, shared.get(&key))
            .await
            .ok()?
            .ok()??;
        if raw == PROBE_AUTH_KEY_REVOKED_SENTINEL {
            self.set_local(&norm_id, LocalAuthState::Revoked, now);
            return None;
        }
        let parsed: CachedProbeAuth = serde_json::from_str(&raw).ok()?;
        let matched = timing_safe_equal(&parsed.key_sha256, &presented_hash);
        self.set_local(&norm_id, LocalAuthState::Valid(parsed.clone()), now);
        matched.then(|| parsed.into_stored_probe())
    }

    /// Stores a verified probe auth entry, skipping the write if a `"revoked"` sentinel
    /// was written while DB verification was in flight (write-only-if-unchanged race guard).
    pub async fn put_verified(&self, probe: &StoredProbe, presented_key: &str) {
        let norm_id = probe.id.trim().to_ascii_lowercase();
        let entry = CachedProbeAuth::from_probe(probe, presented_key);
        let now = Instant::now();

        // Check if locally revoked in flight.
        {
            let guard = self.local.lock();
            if let Some((exp, LocalAuthState::Revoked)) = guard.get(&norm_id) {
                if *exp > now {
                    return;
                }
            }
        }

        if let Some(shared) = &self.shared {
            let key = Self::cache_key(&norm_id);
            let current = tokio::time::timeout(PROBE_CACHE_OP_TIMEOUT, shared.get(&key))
                .await
                .ok()
                .and_then(Result::ok)
                .flatten();
            if current.as_deref() == Some(PROBE_AUTH_KEY_REVOKED_SENTINEL) {
                self.set_local(&norm_id, LocalAuthState::Revoked, now);
                return;
            }
            if let Ok(serialized) = serde_json::to_string(&entry) {
                let _ = tokio::time::timeout(
                    PROBE_CACHE_OP_TIMEOUT,
                    shared.set(&key, serialized, self.ttl),
                )
                .await;
            }
        }

        self.set_local(&norm_id, LocalAuthState::Valid(entry), now);
    }

    /// Invalidates `probe_id` by writing the `"revoked"` sentinel (matching
    /// `ProbeService.onUpdateSuccess` / `onDeleteSuccess` so in-flight auth checks
    /// cannot re-cache the rotated/deleted key).
    pub async fn revoke(&self, probe_id: &str) {
        let norm_id = probe_id.trim().to_ascii_lowercase();
        let now = Instant::now();
        self.set_local(&norm_id, LocalAuthState::Revoked, now);
        if let Some(shared) = &self.shared {
            let key = Self::cache_key(&norm_id);
            let _ = tokio::time::timeout(
                PROBE_CACHE_OP_TIMEOUT,
                shared.set(&key, PROBE_AUTH_KEY_REVOKED_SENTINEL.to_string(), self.ttl),
            )
            .await;
        }
    }

    /// Clears the process-local auth cache.
    pub fn clear_local(&self) {
        self.local.lock().clear();
    }

    fn set_local(&self, norm_id: &str, state: LocalAuthState, now: Instant) {
        let mut guard = self.local.lock();
        if guard.len() >= MAX_LOCAL_CACHE_ENTRIES && !guard.contains_key(norm_id) {
            guard.retain(|_, (exp, _)| *exp > now);
            if guard.len() >= MAX_LOCAL_CACHE_ENTRIES {
                guard.clear();
            }
        }
        guard.insert(norm_id.to_string(), (now + self.ttl, state));
    }
}

/// Pending-work feature flags tracked per probe (`ProbePendingWorkFeature`).
pub mod pending_work_feature {
    pub const MONITORS: &str = "monitors";
    pub const MONITOR_TESTS: &str = "monitorTests";
    pub const NETWORK_DEVICES: &str = "networkDevices";
    pub const NETWORK_DEVICE_DIAGNOSTICS: &str = "networkDeviceDiagnostics";
    pub const DISCOVERY_SCANS: &str = "discoveryScans";
    pub const PACKET_CAPTURES: &str = "packetCaptures";
    pub const VMWARE: &str = "vmware";
    pub const XCP_NG: &str = "xcpNg";
    pub const STORAGE_ARRAY: &str = "storageArray";
    pub const HOST_COLLECTION: &str = "hostCollection";
    pub const OPENSTACK_WORK: &str = "openStackWork";
    pub const OPENSTACK_CHECKS: &str = "openStackChecks";
    pub const DATA_SECURITY: &str = "dataSecurity";
    pub const DATA_OBSERVABILITY: &str = "dataObservability";
}

type LocalPendingWorkCache = HashMap<String, (Instant, Option<ProbePendingWork>)>;

/// Cache-backed per-probe pending work hints (`ProbePendingWorkHints.ts`).
#[derive(Clone)]
pub struct ProbePendingWorkHints {
    local: Arc<Mutex<LocalPendingWorkCache>>,
    shared: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for ProbePendingWorkHints {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbePendingWorkHints")
            .field("has_shared", &self.shared.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for ProbePendingWorkHints {
    fn default() -> Self {
        Self::new(None)
    }
}

impl ProbePendingWorkHints {
    /// Creates a pending-work hints store backed by an optional shared [`CacheBackend`].
    pub fn new(shared: Option<Arc<dyn CacheBackend>>) -> Self {
        Self {
            local: Arc::new(Mutex::new(HashMap::new())),
            shared,
        }
    }

    /// Cache key for `probe_id` (`probe-pending-work:<lowercaseProbeId>`).
    pub fn key_for(probe_id: &str) -> String {
        format!(
            "{PROBE_PENDING_WORK_KEY_PREFIX}{}",
            probe_id.trim().to_ascii_lowercase()
        )
    }

    /// Records the outcome of a poll for `(probe_id, feature)` started at `poll_started_at`
    /// (defaulting to now when `None`). Never fails; best-effort fail-open.
    ///
    /// Matches Node's `ProbePendingWorkHints.recordPollOutcome` +
    /// `ProbePendingWorkState.getPollOutcomeFields`: when `has_work` is `false`, any work
    /// marked pending after `poll_started_at` (or found by a later poll) is preserved.
    pub async fn record_poll_outcome(
        &self,
        probe_id: &str,
        feature: &str,
        has_work: bool,
        poll_started_at: Option<DateTime<Utc>>,
        next_due_at: Option<DateTime<Utc>>,
    ) {
        let norm_id = probe_id.trim().to_ascii_lowercase();
        if norm_id.is_empty() {
            return;
        }
        let started_at = poll_started_at.unwrap_or_else(Utc::now);

        if let Some(shared) = &self.shared {
            shared_pending_work::record_poll_outcome(
                shared.as_ref(),
                &norm_id,
                feature,
                has_work,
                started_at,
                next_due_at,
            )
            .await;
            // Invalidate L1 so same-pod `/alive` sees the updated shared state at once
            // (matching Node's `ProbePendingWorkHints.localCache.delete(probeIdStr)`).
            self.local.lock().remove(&norm_id);
        } else {
            let now = Instant::now();
            let mut guard = self.local.lock();
            let mut current = guard
                .get(&norm_id)
                .filter(|(exp, _)| *exp > now)
                .and_then(|(_, cached)| cached.clone())
                .unwrap_or_default();
            current.apply_poll_outcome(
                feature,
                has_work,
                started_at.timestamp_millis(),
                next_due_at.map(|due| due.timestamp_millis()),
            );
            guard.insert(norm_id, (now + PENDING_WORK_LOCAL_TTL, Some(current)));
        }
    }

    /// Marks `feature` pending for `probe_id` as of now (`ProbePendingWorkHints.markPending`).
    pub async fn mark_pending(&self, probe_id: &str, feature: &str) {
        self.mark_pending_at(probe_id, feature, Utc::now()).await;
    }

    /// Marks `feature` pending for `probe_id` as of `marked_at`
    /// (`ProbePendingWorkState.getMarkPendingFields`).
    pub async fn mark_pending_at(&self, probe_id: &str, feature: &str, marked_at: DateTime<Utc>) {
        let norm_id = probe_id.trim().to_ascii_lowercase();
        if norm_id.is_empty() {
            return;
        }

        if let Some(shared) = &self.shared {
            shared_pending_work::mark_pending_at(shared.as_ref(), &norm_id, feature, marked_at)
                .await;
            self.local.lock().remove(&norm_id);
        } else {
            let now = Instant::now();
            let mut guard = self.local.lock();
            let mut current = guard
                .get(&norm_id)
                .filter(|(exp, _)| *exp > now)
                .and_then(|(_, cached)| cached.clone())
                .unwrap_or_default();
            current.apply_mark_pending(feature, marked_at.timestamp_millis());
            guard.insert(norm_id, (now + PENDING_WORK_LOCAL_TTL, Some(current)));
        }
    }

    /// Reads pending-work hints for `probe_id` (5s L1 cache + 250ms fail-open shared read).
    pub async fn get_hints(&self, probe_id: &str) -> Option<ProbePendingWork> {
        self.read_hints(probe_id, false).await
    }

    /// Reads fresh pending-work hints for `probe_id`, bypassing the L1 cache when backed
    /// by a shared cache (`ProbePendingWorkHints.getPendingWorkForProbe(..., { fresh: true })`).
    pub async fn get_hints_fresh(&self, probe_id: &str) -> Option<ProbePendingWork> {
        self.read_hints(probe_id, true).await
    }

    async fn read_hints(&self, probe_id: &str, fresh: bool) -> Option<ProbePendingWork> {
        let norm_id = probe_id.trim().to_ascii_lowercase();
        let now = Instant::now();

        {
            let mut guard = self.local.lock();
            if let Some((exp, cached)) = guard.get(&norm_id) {
                if *exp > now && (!fresh || self.shared.is_none()) {
                    return cached.as_ref().map(ProbePendingWork::resolved);
                }
                if self.shared.is_some() || *exp <= now {
                    guard.remove(&norm_id);
                }
            }
        }

        let shared = self.shared.as_ref()?;
        let key = Self::key_for(&norm_id);
        let raw = tokio::time::timeout(PENDING_WORK_OP_TIMEOUT, shared.get(&key))
            .await
            .ok()?
            .ok()??;
        let parsed = ProbePendingWork::from_json_str(&raw)?;
        if parsed.is_empty() {
            return None;
        }
        let resolved = parsed.resolved();
        self.set_local(&norm_id, Some(resolved.clone()), now);
        Some(resolved)
    }

    fn set_local(&self, norm_id: &str, value: Option<ProbePendingWork>, now: Instant) {
        let mut guard = self.local.lock();
        if guard.len() >= MAX_LOCAL_CACHE_ENTRIES && !guard.contains_key(norm_id) {
            guard.retain(|_, (exp, _)| *exp > now);
            if guard.len() >= MAX_LOCAL_CACHE_ENTRIES {
                guard.clear();
            }
        }
        guard.insert(norm_id.to_string(), (now + PENDING_WORK_LOCAL_TTL, value));
    }
}

/// Extra fields included in `POST /alive` answers when configured (`API/ProbeIngest/Probe.ts`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeAliveResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_work: Option<BTreeMap<String, bool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_work_due_at_ms: Option<BTreeMap<String, i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raised_log_level: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub self_monitoring: Option<Value>,
}

impl ProbeAliveResponse {
    /// Builds `/alive`'s JSON body (empty `{}` when no extras are active, matching Node).
    pub fn to_json_value(&self) -> Value {
        let mut out = Map::new();
        if let Some(pw) = &self.pending_work {
            if !pw.is_empty() {
                out.insert("pendingWork".to_string(), json!(pw));
            }
        }
        if let Some(due) = &self.pending_work_due_at_ms {
            if !due.is_empty() {
                out.insert("pendingWorkDueAtMs".to_string(), json!(due));
            }
        }
        if let Some(level) = &self.raised_log_level {
            if !level.trim().is_empty() {
                out.insert("raisedLogLevel".to_string(), Value::String(level.clone()));
            }
        }
        if let Some(sm) = &self.self_monitoring {
            out.insert("selfMonitoring".to_string(), sm.clone());
        }
        Value::Object(out)
    }

    /// Assembles `/alive` extras from `hints`, optional `raised_log_level`, and optional `self_monitoring`.
    pub async fn build(
        hints: Option<&ProbePendingWorkHints>,
        probe_id: &str,
        raised_log_level: Option<String>,
        self_monitoring: Option<Value>,
    ) -> Self {
        let pw = match hints {
            Some(h) => h.get_hints(probe_id).await,
            None => None,
        };
        Self {
            pending_work: pw
                .as_ref()
                .map(|p| p.flags.clone())
                .filter(|m| !m.is_empty()),
            pending_work_due_at_ms: pw
                .as_ref()
                .map(|p| p.due_at_ms.clone())
                .filter(|m| !m.is_empty()),
            raised_log_level,
            self_monitoring,
        }
    }
}

/// Rolling summary statistics for a scheduling metric (`RollingSummary`): its
/// percentiles read from buckets, as Node's `RollingHistogram` reads them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RollingSummary {
    pub count: u64,
    pub mean: f64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub max: f64,
}

/// What a lane of the probe scheduling limit holds now (`ProbeSchedulingLaneState`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeSchedulingLaneState {
    /// Requests that hold a slot.
    pub running: u64,
    /// Requests waiting for one.
    pub waiting: u64,
    /// The lane's slots.
    pub max_concurrent_requests: u64,
}

/// Reads what a lane of the limiter holds now, by the lane's name.
pub type ProbeSchedulingStateReader = Arc<dyn Fn(&str) -> ProbeSchedulingLaneState + Send + Sync>;

/// Per-lane scheduling metrics snapshot (`ProbeSchedulingLaneMetrics`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeSchedulingLaneMetrics {
    #[serde(flatten)]
    pub state: ProbeSchedulingLaneState,
    pub slot_wait_ms: RollingSummary,
    pub refused: u64,
    pub refused_queue_full: u64,
    pub refused_waited_too_long: u64,
    pub reconnects_asked: u64,
}

/// One App replica's view, as it writes it into the `probe-scheduling-metrics` hash
/// (`ProbeSchedulingMetricsSnapshot`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeSchedulingMetricsSnapshot {
    pub replica: String,
    pub at: i64,
    pub window_seconds: u64,
    pub lanes: BTreeMap<String, ProbeSchedulingLaneMetrics>,
    pub monitors_handed_out: u64,
    pub dispatch_lag_seconds: RollingSummary,
    pub monitors_late_by_an_interval: u64,
    pub monitor_tests_handed_out: u64,
    pub monitor_test_wait_seconds: RollingSummary,
    /// Each lane's episode of refusing most of its requests (`ProbeSchedulingRefusalAlarm`).
    #[serde(default)]
    pub refusal_episodes: Vec<RefusalEpisode>,
}

#[derive(Debug, Default)]
struct SchedulingMetricsState {
    slot_waits: HashMap<String, VecDeque<(Instant, f64)>>,
    refusals_queue_full: HashMap<String, VecDeque<Instant>>,
    refusals_waited_too_long: HashMap<String, VecDeque<Instant>>,
    reconnects: HashMap<String, VecDeque<Instant>>,
    dispatch_lag_secs: VecDeque<(Instant, f64)>,
    late_by_interval: VecDeque<Instant>,
    test_wait_secs: VecDeque<(Instant, f64)>,
    refusal_alarm: ProbeSchedulingRefusalAlarm,
}

/// Rolling-window probe scheduling metrics of this App replica, and the view it writes
/// for the others to read (`ProbeSchedulingMetrics.ts`, `ProbeSchedulingFleetMetrics.ts`).
#[derive(Clone)]
pub struct ProbeSchedulingMetrics {
    replica: String,
    window: Duration,
    state: Arc<Mutex<SchedulingMetricsState>>,
    lane_state: Arc<Mutex<Option<ProbeSchedulingStateReader>>>,
    publisher: Option<Arc<dyn CacheBackend>>,
    is_publishing: Arc<AtomicBool>,
    /// The clock the refusal alarm reads, in ms (Node's `now` test seam).
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl std::fmt::Debug for ProbeSchedulingMetrics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeSchedulingMetrics")
            .field("replica", &self.replica)
            .field("window", &self.window)
            .field("has_publisher", &self.publisher.is_some())
            .finish_non_exhaustive()
    }
}

impl ProbeSchedulingMetrics {
    /// Creates a new scheduling metrics recorder for `replica`.
    pub fn new(replica: impl Into<String>) -> Self {
        Self {
            replica: replica.into(),
            window: Duration::from_secs(PROBE_SCHEDULING_METRICS_WINDOW_SECS),
            state: Arc::new(Mutex::new(SchedulingMetricsState::default())),
            lane_state: Arc::new(Mutex::new(None)),
            publisher: None,
            is_publishing: Arc::new(AtomicBool::new(false)),
            clock: Arc::new(|| Utc::now().timestamp_millis()),
        }
    }

    /// Reads `clock` (ms since the epoch) for when a request was given a slot or answered
    /// busy, instead of the time of day: for tests.
    pub fn with_clock(mut self, clock: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        self.clock = clock;
        self
    }

    /// Writes this replica's view into `cache` (the server's shared cache, Valkey) once
    /// it starts publishing ([`Self::ensure_publishing`]).
    pub fn with_publisher(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.publisher = Some(cache);
        self
    }

    /// The replica the view is of.
    pub fn replica(&self) -> &str {
        &self.replica
    }

    /// The limiter whose lanes the view reports (`observe`).
    pub fn observe(&self, reader: ProbeSchedulingStateReader) {
        *self.lane_state.lock() = Some(reader);
    }

    /// What `lane` of the limiter holds now; an idle lane when nothing is observed.
    pub fn lane_state(&self, lane: &str) -> ProbeSchedulingLaneState {
        self.lane_state
            .lock()
            .as_ref()
            .map(|reader| reader(lane))
            .unwrap_or_default()
    }

    /// Records how long a probe request waited for a concurrency slot on `lane`.
    pub fn record_slot_wait(&self, lane: &str, waited_ms: f64) {
        let now = Instant::now();
        let mut st = self.state.lock();
        let q = st.slot_waits.entry(lane.to_string()).or_default();
        prune_samples(q, now, self.window);
        q.push_back((now, waited_ms.max(0.0)));
        metrics::SCHEDULING_SLOT_WAIT.record(waited_ms.max(0.0), &[("lane", lane)]);
    }

    /// Records a concurrency refusal on `lane` (`queue_full == true` or `waited_too_long`).
    pub fn record_refusal(&self, lane: &str, queue_full: bool) {
        let now = Instant::now();
        let mut st = self.state.lock();
        let map = if queue_full {
            &mut st.refusals_queue_full
        } else {
            &mut st.refusals_waited_too_long
        };
        let q = map.entry(lane.to_string()).or_default();
        prune_instants(q, now, self.window);
        q.push_back(now);
        let reason = if queue_full {
            "queue-full"
        } else {
            "waited-too-long"
        };
        metrics::SCHEDULING_REFUSED_COUNT.add(1.0, &[("lane", lane), ("reason", reason)]);
    }

    /// A request of `lane`, of the probe `probe_key`, was given a slot or answered busy:
    /// what the refusal alarm makes of it (`ProbeSchedulingLimiter.noteOutcome`). An alarm
    /// it raises, or one that is over, is logged. Never fails: an alarm must not cost a
    /// probe its answer.
    pub fn note_outcome(&self, lane: &str, outcome: SchedulingOutcome, probe_key: Option<&str>) {
        let now_ms = (self.clock)();
        let notices = self
            .state
            .lock()
            .refusal_alarm
            .record(lane, outcome, probe_key, now_ms);
        if notices.is_empty() {
            return;
        }
        let state = self.lane_state(lane);
        for notice in &notices {
            log_refusal_notice(
                notice,
                state.running,
                state.waiting,
                state.max_concurrent_requests,
            );
        }
    }

    /// Records a `"Connection: close"` reconnect ask on `lane`.
    pub fn record_reconnect_asked(&self, lane: &str) {
        let now = Instant::now();
        let mut st = self.state.lock();
        let q = st.reconnects.entry(lane.to_string()).or_default();
        prune_instants(q, now, self.window);
        q.push_back(now);
        metrics::SCHEDULING_RECONNECT_COUNT.add(1.0, &[("lane", lane)]);
    }

    /// Records monitor dispatch lateness for claimed monitors (`recordMonitorsHandedOut`):
    /// each monitor's due time and interval, as its claim read them.
    pub fn record_monitors_handed_out(
        &self,
        handed_out_at: DateTime<Utc>,
        monitors: &[(Option<DateTime<Utc>>, Option<i64>)],
    ) {
        let now = Instant::now();
        let handed_ms = handed_out_at.timestamp_millis();
        let mut st = self.state.lock();
        prune_samples(&mut st.dispatch_lag_secs, now, self.window);
        prune_instants(&mut st.late_by_interval, now, self.window);
        for &(due_at, interval_ms) in monitors {
            let Some(due) = due_at else {
                continue;
            };
            let late_ms = (handed_ms - due.timestamp_millis()).max(0);
            st.dispatch_lag_secs
                .push_back((now, late_ms as f64 / 1000.0));
            metrics::DISPATCH_LAG.record(late_ms as f64, &[]);
            if interval_ms.is_some_and(|iv| iv > 0 && late_ms >= iv) {
                st.late_by_interval.push_back(now);
            }
        }
    }

    /// Records monitor test queue wait time (`recordMonitorTestsHandedOut`).
    pub fn record_monitor_tests_handed_out(
        &self,
        handed_out_at: DateTime<Utc>,
        asked_at: &[DateTime<Utc>],
    ) {
        let now = Instant::now();
        let handed_ms = handed_out_at.timestamp_millis();
        let mut st = self.state.lock();
        prune_samples(&mut st.test_wait_secs, now, self.window);
        for &asked in asked_at {
            let waited_ms = (handed_ms - asked.timestamp_millis()).max(0);
            st.test_wait_secs
                .push_back((now, waited_ms as f64 / 1000.0));
            metrics::MONITOR_TEST_WAIT.record(waited_ms as f64, &[]);
        }
    }

    /// This replica's view now (`snapshot`): every lane of the limit, what it holds, how
    /// long its requests waited and how many it refused; dispatch lag, Test Monitor wait,
    /// and each lane's refusal episode.
    pub fn snapshot(&self, now_utc: DateTime<Utc>) -> ProbeSchedulingMetricsSnapshot {
        let now = Instant::now();
        let lane_states: Vec<(String, ProbeSchedulingLaneState)> = PROBE_SCHEDULING_LANES
            .iter()
            .map(|lane| ((*lane).to_string(), self.lane_state(lane)))
            .collect();
        let mut st = self.state.lock();
        let window = self.window;
        let count_of = |map: &mut HashMap<String, VecDeque<Instant>>, lane: &str| -> u64 {
            map.get_mut(lane)
                .map(|q| {
                    prune_instants(q, now, window);
                    q.len() as u64
                })
                .unwrap_or(0)
        };
        let mut lanes = BTreeMap::new();
        for (lane, state) in lane_states {
            let slot_wait_ms = st
                .slot_waits
                .get_mut(&lane)
                .map(|q| {
                    prune_samples(q, now, window);
                    summarize(q, &SLOT_WAIT_BUCKETS_IN_MS)
                })
                .unwrap_or_default();
            let refused_queue_full = count_of(&mut st.refusals_queue_full, &lane);
            let refused_waited_too_long = count_of(&mut st.refusals_waited_too_long, &lane);
            let reconnects_asked = count_of(&mut st.reconnects, &lane);
            lanes.insert(
                lane,
                ProbeSchedulingLaneMetrics {
                    state,
                    slot_wait_ms,
                    refused: refused_queue_full + refused_waited_too_long,
                    refused_queue_full,
                    refused_waited_too_long,
                    reconnects_asked,
                },
            );
        }

        prune_samples(&mut st.dispatch_lag_secs, now, window);
        prune_instants(&mut st.late_by_interval, now, window);
        prune_samples(&mut st.test_wait_secs, now, window);

        let dispatch_lag = summarize(&st.dispatch_lag_secs, &LATENESS_BUCKETS_IN_SECONDS);
        let test_wait = summarize(&st.test_wait_secs, &LATENESS_BUCKETS_IN_SECONDS);
        let refusal_episodes = st.refusal_alarm.episodes(now_utc.timestamp_millis());

        ProbeSchedulingMetricsSnapshot {
            replica: self.replica.clone(),
            at: now_utc.timestamp_millis(),
            window_seconds: window.as_secs(),
            lanes,
            monitors_handed_out: dispatch_lag.count,
            dispatch_lag_seconds: dispatch_lag,
            monitors_late_by_an_interval: st.late_by_interval.len() as u64,
            monitor_tests_handed_out: test_wait.count,
            monitor_test_wait_seconds: test_wait,
            refusal_episodes,
        }
    }

    /// Writes this replica's view into the `probe-scheduling-metrics` hash, under its
    /// name, and keeps the hash [`PROBE_SCHEDULING_METRICS_TTL_SECS`] (`publish`: `HSET`,
    /// then `EXPIRE`). Never fails: metrics must never break serving.
    pub async fn publish(&self, now_utc: DateTime<Utc>) {
        let Some(cache) = &self.publisher else {
            return;
        };
        let Ok(view) = serde_json::to_string(&self.snapshot(now_utc)) else {
            return;
        };
        if let Err(error) = write_hash_field(
            cache.as_ref(),
            PROBE_SCHEDULING_METRICS_KEY,
            &self.replica,
            view,
            PROBE_SCHEDULING_METRICS_TTL_SECS,
        )
        .await
        {
            tracing::debug!(error = %error, "Could not write this replica's probe scheduling metrics.");
        }
    }

    /// Starts writing this replica's view every [`PROBE_SCHEDULING_PUBLISH_EVERY`], once:
    /// from the first probe request this replica schedules (`ensurePublishing`). Without
    /// a publisher, or outside a runtime, nothing is written.
    pub fn ensure_publishing(&self) {
        if self.publisher.is_none() || self.is_publishing.swap(true, Ordering::AcqRel) {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            self.is_publishing.store(false, Ordering::Release);
            return;
        };
        let metrics = self.clone();
        runtime.spawn(async move {
            let mut every = tokio::time::interval(PROBE_SCHEDULING_PUBLISH_EVERY);
            every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                every.tick().await;
                let _ = caught(metrics.publish(Utc::now())).await;
            }
        });
    }
}

/// `HSET key field value` and `EXPIRE key ttl` when `cache` is Valkey; otherwise a JSON
/// object kept under `key`, a field each, as a process without Valkey reads it back.
async fn write_hash_field(
    cache: &dyn CacheBackend,
    key: &str,
    field: &str,
    value: String,
    ttl_secs: i64,
) -> Result<(), String> {
    let ttl = Duration::from_secs(u64::try_from(ttl_secs).unwrap_or(0));
    if let Some(valkey) = cache.as_valkey() {
        return valkey
            .hash_set_with_expiry(key, field, &value, ttl)
            .await
            .map_err(|error| error.to_string());
    }
    let mut fields: Map<String, Value> = match cache.get(key).await.map_err(|e| e.to_string())? {
        Some(raw) => serde_json::from_str(&raw).unwrap_or_default(),
        None => Map::new(),
    };
    fields.insert(field.to_string(), Value::String(value));
    cache
        .set(key, Value::Object(fields).to_string(), ttl)
        .await
        .map_err(|error| error.to_string())
}

fn prune_samples(q: &mut VecDeque<(Instant, f64)>, now: Instant, window: Duration) {
    while let Some(&(ts, _)) = q.front() {
        if now.duration_since(ts) > window {
            q.pop_front();
        } else {
            break;
        }
    }
}

fn prune_instants(q: &mut VecDeque<Instant>, now: Instant, window: Duration) {
    while let Some(&ts) = q.front() {
        if now.duration_since(ts) > window {
            q.pop_front();
        } else {
            break;
        }
    }
}

/// The samples' summary, as Node's `RollingHistogram.summary` reads it from `bounds`: a
/// percentile is the bound of the bucket it falls in, at most the largest sample.
fn summarize(q: &VecDeque<(Instant, f64)>, bounds: &[f64]) -> RollingSummary {
    if q.is_empty() {
        return RollingSummary::default();
    }
    let mut buckets = vec![0_u64; bounds.len() + 1];
    let (mut sum, mut max) = (0.0_f64, 0.0_f64);
    for &(_, value) in q {
        sum += value;
        max = max.max(value);
        let bucket = bounds
            .iter()
            .position(|bound| value <= *bound)
            .unwrap_or(bounds.len());
        if let Some(count) = buckets.get_mut(bucket) {
            *count += 1;
        }
    }
    let count = q.len() as u64;
    let percentile = |fraction: f64| -> f64 {
        let rank = ((count as f64) * fraction).ceil().max(1.0) as u64;
        let mut seen = 0_u64;
        for (index, in_bucket) in buckets.iter().enumerate() {
            seen += in_bucket;
            if seen >= rank {
                return bounds.get(index).map_or(max, |bound| bound.min(max));
            }
        }
        max
    };
    RollingSummary {
        count,
        mean: sum / count as f64,
        p50: percentile(0.5),
        p95: percentile(0.95),
        p99: percentile(0.99),
        max,
    }
}

/// Side-effects corresponding to Node's `ProbeService.onUpdateSuccess` and
/// `onDeleteSuccess`: invalidates the probe auth cache (via revocation sentinel)
/// whenever a probe's key, `isGlobalProbe`, `projectId`, or `deletedAt` changes.
#[derive(Debug, Clone)]
pub struct ProbeUpdateEffects {
    auth_cache: ProbeAuthCache,
}

impl ProbeUpdateEffects {
    /// Creates an update-effects handler backed by `auth_cache`.
    pub fn new(auth_cache: ProbeAuthCache) -> Self {
        Self { auth_cache }
    }

    /// Runs `ProbeService.onUpdateSuccess` invalidations for the fields updated in `updated_fields`.
    pub async fn on_update_success(&self, probe_id: &str, updated_fields: &Map<String, Value>) {
        let invalidates_auth = updated_fields.contains_key("key")
            || updated_fields.contains_key("isGlobalProbe")
            || updated_fields.contains_key("projectId")
            || updated_fields.contains_key("deletedAt");
        if invalidates_auth {
            self.auth_cache.revoke(probe_id).await;
        }
    }

    /// Runs `ProbeService.onDeleteSuccess` invalidations.
    pub async fn on_delete_success(&self, probe_id: &str) {
        self.auth_cache.revoke(probe_id).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;

    #[tokio::test]
    async fn probe_auth_cache_caches_and_revocation_sentinel_wins() {
        let shared: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1024));
        let cache = ProbeAuthCache::new(Some(Arc::clone(&shared)));
        let probe = StoredProbe {
            id: "11111111-1111-1111-1111-111111111111".to_string(),
            project_id: None,
            name: "US-East".to_string(),
            description: None,
            is_global_probe: true,
            last_alive: None,
        };
        cache.put_verified(&probe, "secret-key-1").await;
        assert!(cache
            .get_verified(&probe.id, "secret-key-1")
            .await
            .is_some());
        assert!(cache.get_verified(&probe.id, "wrong-key").await.is_none());

        let effects = ProbeUpdateEffects::new(cache.clone());
        let mut changed = Map::new();
        changed.insert("key".to_string(), json!("secret-key-2"));
        effects.on_update_success(&probe.id, &changed).await;

        // Revoked sentinel rejects old key and blocks straggler re-caching.
        assert!(cache
            .get_verified(&probe.id, "secret-key-1")
            .await
            .is_none());
        cache.put_verified(&probe, "secret-key-1").await;
        assert!(cache
            .get_verified(&probe.id, "secret-key-1")
            .await
            .is_none());
    }

    #[tokio::test]
    async fn pending_work_hints_and_alive_response_roundtrip() {
        let shared: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1024));
        let hints = ProbePendingWorkHints::new(Some(Arc::clone(&shared)));
        let now = Utc::now();
        hints
            .record_poll_outcome(
                "probe-a",
                pending_work_feature::MONITORS,
                true,
                Some(now),
                None,
            )
            .await;

        let alive = ProbeAliveResponse::build(
            Some(&hints),
            "probe-a",
            Some("DEBUG".to_string()),
            Some(json!({"enabled": true})),
        )
        .await;
        let body = alive.to_json_value();
        assert_eq!(body["pendingWork"]["monitors"], true);
        assert_eq!(body["raisedLogLevel"], "DEBUG");
        assert_eq!(body["selfMonitoring"]["enabled"], true);

        let empty = ProbeAliveResponse::build(Some(&hints), "unknown-probe", None, None).await;
        assert_eq!(empty.to_json_value(), json!({}));
    }

    #[tokio::test]
    async fn empty_poll_outcome_does_not_clear_work_marked_pending_while_poll_ran() {
        let shared: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1024));
        let hints = ProbePendingWorkHints::new(Some(Arc::clone(&shared)));
        let poll_started_at = Utc::now() - chrono::Duration::seconds(1);
        let marked_at = poll_started_at + chrono::Duration::milliseconds(200);

        // Prime L1 cache with an older empty state to verify record_poll_outcome reads fresh
        // from shared cache instead of clobbering concurrent marks with a stale L1 snapshot.
        hints
            .record_poll_outcome(
                "probe-race",
                pending_work_feature::PACKET_CAPTURES,
                false,
                Some(poll_started_at - chrono::Duration::seconds(10)),
                None,
            )
            .await;
        let _ = hints.get_hints("probe-race").await;

        // Dashboard creates a packet capture while the probe's poll is running.
        shared_pending_work::mark_pending_at(
            shared.as_ref(),
            "probe-race",
            pending_work_feature::PACKET_CAPTURES,
            marked_at,
        )
        .await;

        // The in-flight poll finishes empty and records its poll start time.
        let future_due = marked_at + chrono::Duration::seconds(120);
        hints
            .record_poll_outcome(
                "probe-race",
                pending_work_feature::PACKET_CAPTURES,
                false,
                Some(poll_started_at),
                Some(future_due),
            )
            .await;

        // Pending work MUST remain true, with no due time hiding it.
        let snapshot = hints.get_hints("probe-race").await.unwrap_or_default();
        assert_eq!(
            snapshot.flags.get(pending_work_feature::PACKET_CAPTURES),
            Some(&true)
        );
        assert!(!snapshot
            .due_at_ms
            .contains_key(pending_work_feature::PACKET_CAPTURES));

        // A later empty poll started after marked_at + MARK_PENDING_MARGIN_MS clears it.
        let after_margin = marked_at + chrono::Duration::milliseconds(MARK_PENDING_MARGIN_MS + 1);
        hints
            .record_poll_outcome(
                "probe-race",
                pending_work_feature::PACKET_CAPTURES,
                false,
                Some(after_margin),
                Some(future_due),
            )
            .await;
        let cleared = hints.get_hints("probe-race").await.unwrap_or_default();
        assert_eq!(
            cleared.flags.get(pending_work_feature::PACKET_CAPTURES),
            Some(&false)
        );
        assert_eq!(
            cleared.due_at_ms.get(pending_work_feature::PACKET_CAPTURES),
            Some(&future_due.timestamp_millis())
        );
    }

    #[tokio::test]
    async fn scheduling_metrics_records_and_publishes_to_cache() {
        let shared: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1024));
        let metrics = ProbeSchedulingMetrics::new("replica-1");
        metrics.record_slot_wait("monitor-list", 12.5);
        metrics.record_slot_wait("monitor-list", 40.0);
        metrics.record_refusal("monitor-list", true);
        metrics.record_reconnect_asked("monitor-list");
        let now = Utc::now();
        let due_late = now - chrono::Duration::seconds(90);
        metrics.record_monitors_handed_out(now, &[(Some(due_late), Some(60_000))]);
        metrics.record_monitor_tests_handed_out(now, &[now - chrono::Duration::seconds(5)]);

        let snap = metrics.snapshot(now);
        assert_eq!(snap.monitors_handed_out, 1);
        assert_eq!(snap.monitors_late_by_an_interval, 1);
        assert_eq!(snap.monitor_tests_handed_out, 1);
        assert_eq!(snap.lanes["monitor-list"].refused_queue_full, 1);
        assert_eq!(snap.lanes["monitor-list"].reconnects_asked, 1);
        // OneUptime's own metrics, as Node's ProbeSchedulingMetrics records them.
        let lane = [("lane", "monitor-list")];
        assert_eq!(metrics::SCHEDULING_SLOT_WAIT.count_of(&lane), 2);
        assert_eq!(metrics::SCHEDULING_SLOT_WAIT.sum_of(&lane), 52.5);
        assert_eq!(
            metrics::SCHEDULING_REFUSED_COUNT
                .sum_of(&[("lane", "monitor-list"), ("reason", "queue-full")]),
            1.0
        );
        assert_eq!(metrics::SCHEDULING_RECONNECT_COUNT.sum_of(&lane), 1.0);
        assert_eq!(metrics::DISPATCH_LAG.count_of(&[]), 1);
        assert!(metrics::DISPATCH_LAG.sum_of(&[]) >= 90_000.0);
        assert_eq!(metrics::MONITOR_TEST_WAIT.count_of(&[]), 1);
        assert!(metrics::MONITOR_TEST_WAIT.sum_of(&[]) >= 5_000.0);

        // The view goes into the hash Node's readers read, under the replica's name, in
        // Node's shape: every lane, the limiter's state, the summaries.
        let metrics = metrics.with_publisher(Arc::clone(&shared));
        metrics.observe(Arc::new(|lane: &str| ProbeSchedulingLaneState {
            running: u64::from(lane == "work"),
            waiting: 0,
            max_concurrent_requests: 32,
        }));
        metrics.publish(now).await;
        let stored = shared
            .get(PROBE_SCHEDULING_METRICS_KEY)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        let fields: Value = serde_json::from_str(&stored).unwrap_or_default();
        let view: Value = fields["replica-1"]
            .as_str()
            .and_then(|view| serde_json::from_str(view).ok())
            .unwrap_or_default();
        assert_eq!(view["replica"], "replica-1");
        assert_eq!(view["at"], now.timestamp_millis());
        assert_eq!(view["windowSeconds"], 60);
        let lanes: Vec<&String> = view["lanes"]
            .as_object()
            .map(|lanes| lanes.keys().collect())
            .unwrap_or_default();
        assert_eq!(
            lanes,
            vec!["monitor-list", "monitor-tests", "network-devices", "work"]
        );
        assert_eq!(view["lanes"]["work"]["running"], 1);
        assert_eq!(view["lanes"]["work"]["maxConcurrentRequests"], 32);
        assert_eq!(view["lanes"]["monitor-list"]["refusedQueueFull"], 1);
        assert_eq!(view["lanes"]["monitor-list"]["slotWaitMs"]["count"], 2);
        // 12.5 ms and 40 ms: buckets of 25 and 50, the larger at most the largest wait.
        assert_eq!(view["lanes"]["monitor-list"]["slotWaitMs"]["p50"], 25.0);
        assert_eq!(view["lanes"]["monitor-list"]["slotWaitMs"]["max"], 40.0);
        assert_eq!(view["monitorsHandedOut"], 1);
        assert_eq!(view["monitorsLateByAnInterval"], 1);
        assert_eq!(view["dispatchLagSeconds"]["p95"], 90.0);
        assert_eq!(view["refusalEpisodes"], json!([]));
    }

    #[tokio::test]
    async fn local_auth_and_pending_work_caches_evict_expired_and_oversized_entries() {
        let past = Instant::now() - Duration::from_secs(5);
        let auth = ProbeAuthCache::new(None);
        {
            let mut g = auth.local.lock();
            g.insert("expired-p".to_string(), (past, LocalAuthState::Revoked));
        }
        assert!(auth.get_verified("expired-p", "k").await.is_none());
        {
            let mut g = auth.local.lock();
            let future = Instant::now() + Duration::from_secs(60);
            for i in 0..MAX_LOCAL_CACHE_ENTRIES {
                g.insert(format!("p-{i}"), (future, LocalAuthState::Revoked));
            }
        }
        auth.set_local("overflow", LocalAuthState::Revoked, Instant::now());
        assert_eq!(auth.local.lock().len(), 1);

        let hints = ProbePendingWorkHints::new(None);
        {
            let mut g = hints.local.lock();
            g.insert("exp-h".to_string(), (past, None));
        }
        assert!(hints.get_hints("exp-h").await.is_none());
        {
            let mut g = hints.local.lock();
            let future = Instant::now() + Duration::from_secs(60);
            for i in 0..MAX_LOCAL_CACHE_ENTRIES {
                g.insert(format!("h-{i}"), (future, None));
            }
        }
        hints.set_local("overflow-h", None, Instant::now());
        assert_eq!(hints.local.lock().len(), 1);
    }

    #[test]
    fn scheduling_metrics_ensure_publishing_handles_no_runtime_and_no_publisher() {
        let no_pub = ProbeSchedulingMetrics::new("rep-none");
        no_pub.ensure_publishing();

        let cache: Arc<dyn CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(64));
        let with_pub = ProbeSchedulingMetrics::new("rep-sync").with_publisher(cache);
        // Outside a Tokio runtime, ensure_publishing resets is_publishing to false and returns.
        with_pub.ensure_publishing();
        assert!(!with_pub.is_publishing.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn scheduling_metrics_ensure_publishing_spawns_background_task_once() {
        let cache: Arc<dyn CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(64));
        let metrics = ProbeSchedulingMetrics::new("rep-async").with_publisher(cache);
        metrics.ensure_publishing();
        assert!(metrics.is_publishing.load(Ordering::Acquire));
        // Second call is a no-op.
        metrics.ensure_publishing();
        tokio::task::yield_now().await;
    }
}
