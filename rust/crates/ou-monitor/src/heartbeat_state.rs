//! Heartbeat write fencing and arrival tracking (`MonitorHeartbeatState.ts`).
//!
//! Server agents report every ~30 seconds and incoming request/email senders can
//! fire frequently. To avoid rewriting the PostgreSQL `"Monitor"` row on every
//! heartbeat while keeping silence detection accurate:
//!
//! - **Write fences** ([`MonitorHeartbeatState::is_write_due`] / [`MonitorHeartbeatState::mark_written`]):
//!   a server report writes `"Monitor"."serverMonitorResponse"` /
//!   `"serverMonitorRequestReceivedAt"` at most every [`SERVER_REPORT_WRITE_EVERY_SECONDS`] (120s),
//!   unless the payload fingerprint changed. A fence is written only *after* the PG write succeeds.
//! - **Latest arrivals** ([`MonitorHeartbeatState::record_server_report`] /
//!   [`MonitorHeartbeatState::get_latest_arrivals`]): every server report records its monotonic
//!   arrival timestamp in shared cache (Valkey/CacheBackend) + bounded L1 fallback, so
//!   `ServerMonitor:CheckOnlineStatus` never falsely flips an online server offline while its
//!   PG write is fenced.
//! - **Fail-open**: cache errors never fail evaluation — writes proceed and arrivals fall back
//!   to the database row.

use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use parking_lot::Mutex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Cache namespace matching Node's `MonitorHeartbeatState.NAMESPACE`.
pub const HEARTBEAT_STATE_NAMESPACE: &str = "monitor-heartbeat";
/// Fence duration for server monitor PG writes (`SERVER_REPORT_WRITE_EVERY_SECONDS`).
pub const SERVER_REPORT_WRITE_EVERY_SECONDS: u64 = 120;
/// Fence duration for incoming request PG writes (`INCOMING_REQUEST_WRITE_EVERY_SECONDS`).
pub const INCOMING_REQUEST_WRITE_EVERY_SECONDS: u64 = 120;
/// Shortest write fence duration regardless of monitor window (`SHORTEST_WRITE_EVERY_SECONDS`).
pub const SHORTEST_WRITE_EVERY_SECONDS: u64 = 15;
/// Retention of latest arrival timestamps in cache (`RECEIPT_EXPIRES_IN_SECONDS` = 24h).
pub const RECEIPT_EXPIRES_IN_SECONDS: u64 = 24 * 60 * 60;
/// Maximum entries kept in the process-local L1 cache.
const MAX_LOCAL_ENTRIES: usize = 50_000;

/// Which heartbeat PG write is being fenced (`HeartbeatWrite`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HeartbeatWrite {
    ServerReport,
    IncomingRequest,
    IncomingRequestCheck,
    IncomingEmailCheck,
}

impl HeartbeatWrite {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ServerReport => "server-report",
            Self::IncomingRequest => "incoming-request",
            Self::IncomingRequestCheck => "incoming-request-check",
            Self::IncomingEmailCheck => "incoming-email-check",
        }
    }
}

/// Which arrival series is being queried (`MonitorHeartbeatState.getLatestArrivals`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HeartbeatArrivalKind {
    ServerReport,
    IncomingRequest,
}

impl HeartbeatArrivalKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ServerReport => "server-report",
            Self::IncomingRequest => "incoming-request",
        }
    }
}

#[derive(Debug, Clone)]
struct LocalEntry<T> {
    value: T,
    expires_at: Instant,
}

/// Shared + L1 fallback heartbeat write fencer and arrival store.
#[derive(Clone)]
pub struct MonitorHeartbeatState {
    cache: Option<Arc<dyn CacheBackend>>,
    local_fences: Arc<Mutex<HashMap<String, LocalEntry<String>>>>,
    local_arrivals: Arc<Mutex<HashMap<String, LocalEntry<i64>>>>,
}

impl fmt::Debug for MonitorHeartbeatState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MonitorHeartbeatState")
            .field("has_shared_cache", &self.cache.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for MonitorHeartbeatState {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl MonitorHeartbeatState {
    /// Creates an in-process heartbeat state store (single-node fallback).
    pub fn in_memory() -> Self {
        Self {
            cache: None,
            local_fences: Arc::new(Mutex::new(HashMap::new())),
            local_arrivals: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Creates a heartbeat state store backed by shared [`CacheBackend`] (Valkey in HA).
    pub fn with_cache(cache: Arc<dyn CacheBackend>) -> Self {
        Self {
            cache: Some(cache),
            local_fences: Arc::new(Mutex::new(HashMap::new())),
            local_arrivals: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Deterministic SHA-256 fingerprint of a JSON payload (`MonitorHeartbeatState.getFingerprint`).
    pub fn fingerprint(value: &Value) -> String {
        let serialized = value.to_string();
        let digest = Sha256::digest(serialized.as_bytes());
        let mut hex = String::with_capacity(64);
        for b in digest {
            let _ = write!(hex, "{b:02x}");
        }
        hex
    }

    fn write_key(write: HeartbeatWrite, monitor_id: Uuid) -> String {
        format!(
            "{HEARTBEAT_STATE_NAMESPACE}:write-{}-{}",
            write.as_str(),
            monitor_id.to_string().to_ascii_lowercase()
        )
    }

    fn arrival_key(kind: HeartbeatArrivalKind, monitor_id: Uuid) -> String {
        format!(
            "{HEARTBEAT_STATE_NAMESPACE}:{}-{}",
            kind.as_str(),
            monitor_id.to_string().to_ascii_lowercase()
        )
    }

    fn fence_value(fingerprint: Option<&str>) -> String {
        fingerprint
            .filter(|s| !s.is_empty())
            .unwrap_or("-")
            .to_string()
    }

    /// Whether a PG heartbeat write is due: returns `true` when no active fence exists
    /// or when `fingerprint` differs from the fenced fingerprint (and fails open on error).
    pub async fn is_write_due(
        &self,
        monitor_id: Uuid,
        write: HeartbeatWrite,
        fingerprint: Option<&str>,
    ) -> bool {
        let key = Self::write_key(write, monitor_id);
        let fence: Option<String> = if let Some(cache) = &self.cache {
            match cache.get(&key).await {
                Ok(v) => v,
                Err(err) => {
                    tracing::debug!(error = %err, "Could not read heartbeat write fence; failing open.");
                    return true;
                }
            }
        } else {
            let mut guard = self.local_fences.lock();
            let now = Instant::now();
            match guard.get(&key) {
                Some(entry) if entry.expires_at > now => Some(entry.value.clone()),
                Some(_) => {
                    guard.remove(&key);
                    None
                }
                None => None,
            }
        };

        let Some(existing) = fence else {
            return true;
        };

        match fingerprint {
            Some(fp) => existing != Self::fence_value(Some(fp)),
            None => false,
        }
    }

    /// Records a write fence after a PG heartbeat write succeeded (`markWritten`).
    /// Never fails callers; cache errors are logged at debug level.
    pub async fn mark_written(
        &self,
        monitor_id: Uuid,
        write: HeartbeatWrite,
        fingerprint: Option<&str>,
        every_seconds: u64,
    ) {
        let key = Self::write_key(write, monitor_id);
        let value = Self::fence_value(fingerprint);
        let ttl = Duration::from_secs(every_seconds.max(1));

        if let Some(cache) = &self.cache {
            if let Err(err) = cache.set(&key, value, ttl).await {
                tracing::debug!(error = %err, "Could not write heartbeat write fence.");
            }
        } else {
            let mut guard = self.local_fences.lock();
            if guard.len() >= MAX_LOCAL_ENTRIES {
                let now = Instant::now();
                guard.retain(|_, v| v.expires_at > now);
                if guard.len() >= MAX_LOCAL_ENTRIES {
                    guard.clear();
                }
            }
            guard.insert(
                key,
                LocalEntry {
                    value,
                    expires_at: Instant::now() + ttl,
                },
            );
        }
    }

    /// Records the latest monotonic server report arrival timestamp (`recordServerReport`).
    pub async fn record_server_report(&self, monitor_id: Uuid, received_at: DateTime<Utc>) {
        self.record_arrival(HeartbeatArrivalKind::ServerReport, monitor_id, received_at)
            .await;
    }

    /// Records the latest monotonic incoming request arrival timestamp (`recordIncomingRequest`).
    pub async fn record_incoming_request(&self, monitor_id: Uuid, received_at: DateTime<Utc>) {
        self.record_arrival(
            HeartbeatArrivalKind::IncomingRequest,
            monitor_id,
            received_at,
        )
        .await;
    }

    async fn record_arrival(
        &self,
        kind: HeartbeatArrivalKind,
        monitor_id: Uuid,
        received_at: DateTime<Utc>,
    ) {
        let key = Self::arrival_key(kind, monitor_id);
        let new_ms = received_at.timestamp_millis();
        let ttl = Duration::from_secs(RECEIPT_EXPIRES_IN_SECONDS);

        if let Some(cache) = &self.cache {
            let current_ms = cache
                .get(&key)
                .await
                .ok()
                .flatten()
                .and_then(|s| s.trim().parse::<i64>().ok());
            if current_ms.is_some_and(|existing| existing >= new_ms) {
                return;
            }
            if let Err(err) = cache.set(&key, new_ms.to_string(), ttl).await {
                tracing::debug!(error = %err, "Could not record heartbeat arrival.");
            }
        } else {
            let mut guard = self.local_arrivals.lock();
            let now = Instant::now();
            if let Some(existing) = guard.get(&key) {
                if existing.expires_at > now && existing.value >= new_ms {
                    return;
                }
            }
            if guard.len() >= MAX_LOCAL_ENTRIES {
                guard.retain(|_, v| v.expires_at > now);
                if guard.len() >= MAX_LOCAL_ENTRIES {
                    guard.clear();
                }
            }
            guard.insert(
                key,
                LocalEntry {
                    value: new_ms,
                    expires_at: now + ttl,
                },
            );
        }
    }

    /// Reads the latest recorded server report arrival for one monitor (`getServerReportReceivedAt`).
    pub async fn get_server_report_received_at(&self, monitor_id: Uuid) -> Option<DateTime<Utc>> {
        self.get_arrival(HeartbeatArrivalKind::ServerReport, monitor_id)
            .await
    }

    async fn get_arrival(
        &self,
        kind: HeartbeatArrivalKind,
        monitor_id: Uuid,
    ) -> Option<DateTime<Utc>> {
        let key = Self::arrival_key(kind, monitor_id);
        let ms = if let Some(cache) = &self.cache {
            cache
                .get(&key)
                .await
                .ok()
                .flatten()
                .and_then(|s| s.trim().parse::<i64>().ok())
        } else {
            let mut guard = self.local_arrivals.lock();
            let now = Instant::now();
            match guard.get(&key) {
                Some(entry) if entry.expires_at > now => Some(entry.value),
                Some(_) => {
                    guard.remove(&key);
                    None
                }
                None => None,
            }
        }?;
        DateTime::from_timestamp_millis(ms)
    }

    /// Reads the latest recorded arrivals for a batch of monitors (`getLatestArrivals`).
    /// Returns a map keyed by monitor [`Uuid`]. Monitors without recorded arrivals are omitted.
    pub async fn get_latest_arrivals(
        &self,
        kind: HeartbeatArrivalKind,
        monitor_ids: &[Uuid],
    ) -> HashMap<Uuid, DateTime<Utc>> {
        let mut out = HashMap::new();
        for &monitor_id in monitor_ids {
            if let Some(ts) = self.get_arrival(kind, monitor_id).await {
                out.insert(monitor_id, ts);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;
    use ou_cache::LocalCacheBackend;
    use serde_json::json;

    #[tokio::test]
    async fn fences_writes_and_breaks_fence_on_fingerprint_change() {
        let state = MonitorHeartbeatState::in_memory();
        let monitor_id = Uuid::now_v7();
        let fp1 = MonitorHeartbeatState::fingerprint(&json!({"cpu": 10}));
        let fp2 = MonitorHeartbeatState::fingerprint(&json!({"cpu": 90}));

        assert!(
            state
                .is_write_due(monitor_id, HeartbeatWrite::ServerReport, Some(&fp1))
                .await
        );
        state
            .mark_written(
                monitor_id,
                HeartbeatWrite::ServerReport,
                Some(&fp1),
                SERVER_REPORT_WRITE_EVERY_SECONDS,
            )
            .await;

        // Same fingerprint -> fenced.
        assert!(
            !state
                .is_write_due(monitor_id, HeartbeatWrite::ServerReport, Some(&fp1))
                .await
        );
        // No fingerprint -> fenced.
        assert!(
            !state
                .is_write_due(monitor_id, HeartbeatWrite::ServerReport, None)
                .await
        );
        // Different fingerprint -> breaks fence so meaningful change writes immediately.
        assert!(
            state
                .is_write_due(monitor_id, HeartbeatWrite::ServerReport, Some(&fp2))
                .await
        );
    }

    #[tokio::test]
    async fn records_monotonic_server_arrivals_with_shared_cache() {
        let cache = Arc::new(LocalCacheBackend::new(1024));
        let state = MonitorHeartbeatState::with_cache(cache);
        let m1 = Uuid::now_v7();
        let m2 = Uuid::now_v7();
        let t1 = Utc::now();
        let t0 = t1 - ChronoDuration::seconds(30);
        let t2 = t1 + ChronoDuration::seconds(30);

        state.record_server_report(m1, t1).await;
        // Older arrival must not overwrite newer arrival.
        state.record_server_report(m1, t0).await;
        let got = state.get_server_report_received_at(m1).await;
        assert_eq!(
            got.map(|d| d.timestamp_millis()),
            Some(t1.timestamp_millis())
        );

        // Newer arrival advances it.
        state.record_server_report(m1, t2).await;
        let batch = state
            .get_latest_arrivals(HeartbeatArrivalKind::ServerReport, &[m1, m2])
            .await;
        assert_eq!(
            batch.get(&m1).map(|d| d.timestamp_millis()),
            Some(t2.timestamp_millis())
        );
        assert!(!batch.contains_key(&m2));
    }
}
