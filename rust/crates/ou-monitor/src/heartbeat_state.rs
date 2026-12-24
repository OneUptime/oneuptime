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

use crate::criteria::{check_on, filter_type, heartbeat_minutes};
use crate::criteria_types::extra_check_on;
use crate::record_text::REQUEST_BODY_TEXT;
use crate::records::criteria_of_steps;
use chrono::{DateTime, Utc};
use fred::interfaces::KeysInterface;
use ou_cache::CacheBackend;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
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
/// Fence duration for sweep "status checked at" stamps (`CHECK_STAMP_WRITE_EVERY_SECONDS` = 300s).
pub const CHECK_STAMP_WRITE_EVERY_SECONDS: u64 = 300;
/// Retention of latest arrival timestamps in cache (`RECEIPT_EXPIRES_IN_SECONDS` = 24h).
pub const RECEIPT_EXPIRES_IN_SECONDS: u64 = 24 * 60 * 60;
/// Retention of last heartbeat evaluation fingerprint in cache (`EVALUATION_EXPIRES_IN_SECONDS` = 1h).
pub const EVALUATION_EXPIRES_IN_SECONDS: u64 = 60 * 60;
/// Maximum entries kept in the process-local L1 cache.
const MAX_LOCAL_ENTRIES: usize = 50_000;

/// Kind of heartbeat monitor whose evaluations can be skipped while unchanged (`HeartbeatKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HeartbeatKind {
    IncomingRequest,
    IncomingEmail,
}

impl HeartbeatKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IncomingRequest => "incoming-request",
            Self::IncomingEmail => "incoming-email",
        }
    }

    const fn time_check_on(self) -> &'static str {
        match self {
            Self::IncomingRequest => check_on::INCOMING_REQUEST,
            Self::IncomingEmail => extra_check_on::EMAIL_RECEIVED_AT,
        }
    }

    const fn arrival_check_ons(self) -> &'static [&'static str] {
        match self {
            Self::IncomingRequest => &[
                check_on::REQUEST_BODY,
                check_on::REQUEST_HEADER,
                check_on::REQUEST_HEADER_VALUE,
            ],
            Self::IncomingEmail => &[
                extra_check_on::EMAIL_SUBJECT,
                extra_check_on::EMAIL_FROM,
                extra_check_on::EMAIL_BODY,
                extra_check_on::EMAIL_TO,
            ],
        }
    }
}

/// Snapshot of what a heartbeat evaluation judged (`HeartbeatEvaluation`).
#[derive(Debug, Clone)]
pub struct HeartbeatEvaluation<'a> {
    pub kind: HeartbeatKind,
    pub monitor_id: Uuid,
    pub received_at: Option<DateTime<Utc>>,
    pub monitor_steps: &'a Value,
    pub monitor_status_id: Option<&'a str>,
}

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

/// Shared + L1 fallback heartbeat write fencer, arrival store, and evaluation skip cache.
#[derive(Clone)]
pub struct MonitorHeartbeatState {
    cache: Option<Arc<dyn CacheBackend>>,
    local_fences: Arc<Mutex<HashMap<String, LocalEntry<String>>>>,
    local_arrivals: Arc<Mutex<HashMap<String, LocalEntry<i64>>>>,
    local_evaluations: Arc<Mutex<HashMap<String, LocalEntry<String>>>>,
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
            local_evaluations: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Creates a heartbeat state store backed by shared [`CacheBackend`] (Valkey in HA).
    pub fn with_cache(cache: Arc<dyn CacheBackend>) -> Self {
        Self {
            cache: Some(cache),
            local_fences: Arc::new(Mutex::new(HashMap::new())),
            local_arrivals: Arc::new(Mutex::new(HashMap::new())),
            local_evaluations: Arc::new(Mutex::new(HashMap::new())),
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

    fn evaluated_key(kind: HeartbeatKind, monitor_id: Uuid) -> String {
        format!(
            "{HEARTBEAT_STATE_NAMESPACE}:evaluated-{}-{}",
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
        if monitor_ids.is_empty() {
            return out;
        }
        if let Some(cache) = &self.cache {
            let keys: Vec<String> = monitor_ids
                .iter()
                .map(|id| Self::arrival_key(kind, *id))
                .collect();
            if let Ok(values) = batch_get(cache.as_ref(), &keys).await {
                for (id, raw) in monitor_ids.iter().zip(values) {
                    if let Some(ts) = raw
                        .and_then(|s| s.trim().parse::<i64>().ok())
                        .filter(|ms| *ms > 0)
                        .and_then(DateTime::from_timestamp_millis)
                    {
                        out.insert(*id, ts);
                    }
                }
                return out;
            }
        }
        for &monitor_id in monitor_ids {
            if let Some(ts) = self.get_arrival(kind, monitor_id).await {
                out.insert(monitor_id, ts);
            }
        }
        out
    }

    /// Pipelined batch check for which monitors on a sweep page are due for a PG write
    /// (`getWritesDueBatch`): uses a single `MGET` when backed by shared cache, failing open
    /// (returning all monitors as due) on any cache error.
    pub async fn get_writes_due_batch(
        &self,
        monitor_ids: &[Uuid],
        write: HeartbeatWrite,
    ) -> HashSet<Uuid> {
        let mut due: HashSet<Uuid> = monitor_ids.iter().copied().collect();
        if monitor_ids.is_empty() {
            return due;
        }
        if let Some(cache) = &self.cache {
            let keys: Vec<String> = monitor_ids
                .iter()
                .map(|id| Self::write_key(write, *id))
                .collect();
            match batch_get(cache.as_ref(), &keys).await {
                Ok(values) => {
                    for (id, val) in monitor_ids.iter().zip(values) {
                        if val.is_some() {
                            due.remove(id);
                        }
                    }
                }
                Err(err) => {
                    tracing::debug!(error = %err, "Could not batch-read heartbeat write fences; failing open.");
                }
            }
        } else {
            let mut guard = self.local_fences.lock();
            let now = Instant::now();
            for &id in monitor_ids {
                let key = Self::write_key(write, id);
                match guard.get(&key) {
                    Some(entry) if entry.expires_at > now => {
                        due.remove(&id);
                    }
                    Some(_) => {
                        guard.remove(&key);
                    }
                    None => {}
                }
            }
        }
        due
    }

    /// Records write fences for a batch of monitors after PG writes succeeded (`markWrittenBatch`).
    pub async fn mark_written_batch(
        &self,
        monitor_ids: &[Uuid],
        write: HeartbeatWrite,
        every_seconds: u64,
    ) {
        for &monitor_id in monitor_ids {
            self.mark_written(monitor_id, write, None, every_seconds)
                .await;
        }
    }

    /// Records what an evaluation of an Incoming Request or Incoming Email monitor judged,
    /// so subsequent heartbeat sweeps can skip it until a heartbeat window can turn
    /// (`markEvaluated`). Never fails callers.
    pub async fn mark_evaluated(&self, evaluation: &HeartbeatEvaluation<'_>) {
        let Some(value) = Self::to_evaluation_value(evaluation) else {
            return;
        };
        let key = Self::evaluated_key(evaluation.kind, evaluation.monitor_id);
        let ttl = Duration::from_secs(EVALUATION_EXPIRES_IN_SECONDS);
        if let Some(cache) = &self.cache {
            if let Err(err) = cache.set(&key, value, ttl).await {
                tracing::debug!(error = %err, "Could not record a heartbeat evaluation.");
            }
        } else {
            let mut guard = self.local_evaluations.lock();
            let now = Instant::now();
            if guard.len() >= MAX_LOCAL_ENTRIES {
                guard.retain(|_, v| v.expires_at > now);
                if guard.len() >= MAX_LOCAL_ENTRIES {
                    guard.clear();
                }
            }
            guard.insert(
                key,
                LocalEntry {
                    value,
                    expires_at: now + ttl,
                },
            );
        }
    }

    /// Pipelined batch check for which heartbeat monitors on a sweep page can skip evaluation
    /// (`canSkipEvaluationBatch`): returns the set of monitor IDs whose last evaluation already
    /// judged the exact same arrival, criteria, and status, and less time has elapsed since
    /// that arrival than the monitor's shortest heartbeat window.
    pub async fn can_skip_evaluation_batch(
        &self,
        kind: HeartbeatKind,
        evaluations: &[(HeartbeatEvaluation<'_>, DateTime<Utc>)],
    ) -> HashSet<Uuid> {
        let mut skippable = HashSet::new();
        if evaluations.is_empty() {
            return skippable;
        }

        let mut candidates: Vec<(Uuid, String, String)> = Vec::new();
        for (eval, now) in evaluations {
            let Some(window_ms) = Self::get_shortest_window_in_ms(eval.kind, eval.monitor_steps)
            else {
                continue;
            };
            let Some(received_at) = eval.received_at else {
                continue;
            };
            if now.timestamp_millis() - received_at.timestamp_millis() >= window_ms {
                continue;
            }
            let Some(expected) = Self::to_evaluation_value(eval) else {
                continue;
            };
            candidates.push((
                eval.monitor_id,
                Self::evaluated_key(kind, eval.monitor_id),
                expected,
            ));
        }

        if candidates.is_empty() {
            return skippable;
        }

        if let Some(cache) = &self.cache {
            let keys: Vec<String> = candidates.iter().map(|(_, k, _)| k.clone()).collect();
            match batch_get(cache.as_ref(), &keys).await {
                Ok(values) => {
                    for ((id, _, expected), stored) in candidates.iter().zip(values) {
                        if stored.as_deref() == Some(expected.as_str()) {
                            skippable.insert(*id);
                        }
                    }
                }
                Err(err) => {
                    tracing::debug!(error = %err, "Could not batch-read heartbeat evaluations.");
                }
            }
        } else {
            let mut guard = self.local_evaluations.lock();
            let now = Instant::now();
            for (id, key, expected) in candidates {
                match guard.get(&key) {
                    Some(entry) if entry.expires_at > now => {
                        if entry.value == expected {
                            skippable.insert(id);
                        }
                    }
                    Some(_) => {
                        guard.remove(&key);
                    }
                    None => {}
                }
            }
        }

        skippable
    }

    /// Shortest heartbeat window in milliseconds when every filter changes only with arrivals
    /// (`MonitorHeartbeatState.getShortestWindowInMs`). Returns `None` if any filter can change
    /// without a new arrival (another check or `evaluateOverTime`), or if no positive window exists.
    pub fn get_shortest_window_in_ms(kind: HeartbeatKind, monitor_steps: &Value) -> Option<i64> {
        let scanned = Self::scan_filters(kind, monitor_steps);
        if scanned.changes_only_with_arrivals {
            scanned.shortest_window_ms
        } else {
            None
        }
    }

    /// Deterministic fingerprint of what an incoming request sweep judges again
    /// (`getIncomingRequestFingerprint`): method and body, plus headers only when any criteria
    /// filter checks something other than `Incoming Request` or `Request Body`.
    pub fn get_incoming_request_fingerprint(request: &Value, monitor_steps: &Value) -> String {
        let scanned = Self::scan_filters(HeartbeatKind::IncomingRequest, monitor_steps);
        let judges_headers = scanned
            .check_ons
            .iter()
            .any(|c| c != check_on::INCOMING_REQUEST && c != check_on::REQUEST_BODY);
        let method = request
            .get("requestMethod")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let body = request
            .get(REQUEST_BODY_TEXT)
            .or_else(|| request.get("requestBody"))
            .cloned()
            .unwrap_or(Value::Null);
        let headers = if judges_headers {
            request
                .get("requestHeaders")
                .cloned()
                .unwrap_or(Value::Null)
        } else {
            Value::Null
        };
        Self::fingerprint(&json!({
            "method": method,
            "body": body,
            "headers": headers,
        }))
    }

    /// How long an unchanged incoming request PG write is fenced (`getIncomingRequestWriteEverySeconds`):
    /// half the monitor's shortest heartbeat window, clamped to
    /// `[SHORTEST_WRITE_EVERY_SECONDS, INCOMING_REQUEST_WRITE_EVERY_SECONDS]`.
    pub fn get_incoming_request_write_every_seconds(monitor_steps: &Value) -> u64 {
        let Some(window_ms) =
            Self::scan_filters(HeartbeatKind::IncomingRequest, monitor_steps).shortest_window_ms
        else {
            return INCOMING_REQUEST_WRITE_EVERY_SECONDS;
        };
        let half_secs = u64::try_from((window_ms / 2) / 1000).unwrap_or(0);
        half_secs.clamp(
            SHORTEST_WRITE_EVERY_SECONDS,
            INCOMING_REQUEST_WRITE_EVERY_SECONDS,
        )
    }

    fn to_evaluation_value(evaluation: &HeartbeatEvaluation<'_>) -> Option<String> {
        let received_ms = evaluation.received_at?.timestamp_millis();
        if evaluation.monitor_steps.is_null() {
            return None;
        }
        let steps_fp = Self::fingerprint(evaluation.monitor_steps);
        let status = evaluation
            .monitor_status_id
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "-".to_string());
        Some(format!("{received_ms}:{steps_fp}:{status}"))
    }

    fn scan_filters(kind: HeartbeatKind, monitor_steps: &Value) -> ScannedHeartbeatFilters {
        let mut out = ScannedHeartbeatFilters {
            shortest_window_ms: None,
            changes_only_with_arrivals: true,
            check_ons: HashSet::new(),
        };
        let arrival_checks = kind.arrival_check_ons();
        let time_check = kind.time_check_on();

        for criteria in criteria_of_steps(monitor_steps) {
            let Some(filters) = criteria.get("filters").and_then(Value::as_array) else {
                continue;
            };
            for filter in filters {
                let Some(check) = filter.get("checkOn").and_then(Value::as_str) else {
                    continue;
                };
                out.check_ons.insert(check.to_string());
                let over_time = filter
                    .get("evaluateOverTime")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if arrival_checks.contains(&check) {
                    if over_time {
                        out.changes_only_with_arrivals = false;
                    }
                    continue;
                }
                if check != time_check {
                    out.changes_only_with_arrivals = false;
                    continue;
                }
                if over_time {
                    out.changes_only_with_arrivals = false;
                }
                let ftype = filter.get("filterType").and_then(Value::as_str);
                if matches!(
                    ftype,
                    Some(filter_type::RECEIVED_IN_MINUTES | filter_type::NOT_RECEIVED_IN_MINUTES)
                ) {
                    if let Some(mins) = heartbeat_minutes(filter.get("value")) {
                        if mins.is_finite() && mins > 0.0 {
                            let ms = (mins * 60_000.0) as i64;
                            out.shortest_window_ms =
                                Some(out.shortest_window_ms.map_or(ms, |current| current.min(ms)));
                        }
                    }
                }
            }
        }
        if out.shortest_window_ms.is_none() {
            out.changes_only_with_arrivals = false;
        }
        out
    }
}

struct ScannedHeartbeatFilters {
    shortest_window_ms: Option<i64>,
    changes_only_with_arrivals: bool,
    check_ons: HashSet<String>,
}

/// Reads `keys` in a single Valkey `MGET` when backed by Valkey, or per-key
/// from any other [`CacheBackend`] (such as in-process `LocalCacheBackend`).
async fn batch_get(
    cache: &dyn CacheBackend,
    keys: &[String],
) -> Result<Vec<Option<String>>, String> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    if let Some(valkey) = cache.as_valkey() {
        return valkey
            .client()
            .mget(keys.to_vec())
            .await
            .map_err(|err| err.to_string());
    }
    let mut out = Vec::with_capacity(keys.len());
    for key in keys {
        out.push(cache.get(key).await.map_err(|err| err.to_string())?);
    }
    Ok(out)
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

    #[tokio::test]
    async fn incoming_request_fingerprint_write_every_and_can_skip_evaluation_batch() {
        let steps = json!({
            "value": {
                "monitorStepsInstanceArray": [{
                    "value": {
                        "monitorCriteria": {
                            "value": {
                                "monitorCriteriaInstanceArray": [{
                                    "value": {
                                        "filters": [{
                                            "checkOn": "Incoming Request",
                                            "filterType": "Not Recieved In Minutes",
                                            "value": 2
                                        }]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        });
        // Half of 2 minutes = 60 seconds.
        assert_eq!(
            MonitorHeartbeatState::get_incoming_request_write_every_seconds(&steps),
            60
        );
        assert_eq!(
            MonitorHeartbeatState::get_shortest_window_in_ms(
                HeartbeatKind::IncomingRequest,
                &steps
            ),
            Some(120_000)
        );
        // Header differences ignored when criteria only inspect Incoming Request / Request Body.
        let r1 = json!({
            "requestMethod": "POST",
            "requestBody": {"status": "ok"},
            "requestHeaders": {"x-request-id": "111"}
        });
        let r2 = json!({
            "requestMethod": "POST",
            "requestBody": {"status": "ok"},
            "requestHeaders": {"x-request-id": "222"}
        });
        assert_eq!(
            MonitorHeartbeatState::get_incoming_request_fingerprint(&r1, &steps),
            MonitorHeartbeatState::get_incoming_request_fingerprint(&r2, &steps)
        );

        let cache = Arc::new(LocalCacheBackend::new(1024));
        let state = MonitorHeartbeatState::with_cache(cache);
        let m1 = Uuid::now_v7();
        let m2 = Uuid::now_v7();
        let status_id = Uuid::now_v7().to_string();
        let arrived = Utc::now();

        state
            .mark_evaluated(&HeartbeatEvaluation {
                kind: HeartbeatKind::IncomingRequest,
                monitor_id: m1,
                received_at: Some(arrived),
                monitor_steps: &steps,
                monitor_status_id: Some(&status_id),
            })
            .await;

        // Within 2-minute window with same status -> m1 skipped, m2 not skipped.
        let within = arrived + ChronoDuration::seconds(30);
        let skippable = state
            .can_skip_evaluation_batch(
                HeartbeatKind::IncomingRequest,
                &[
                    (
                        HeartbeatEvaluation {
                            kind: HeartbeatKind::IncomingRequest,
                            monitor_id: m1,
                            received_at: Some(arrived),
                            monitor_steps: &steps,
                            monitor_status_id: Some(&status_id),
                        },
                        within,
                    ),
                    (
                        HeartbeatEvaluation {
                            kind: HeartbeatKind::IncomingRequest,
                            monitor_id: m2,
                            received_at: Some(arrived),
                            monitor_steps: &steps,
                            monitor_status_id: Some(&status_id),
                        },
                        within,
                    ),
                ],
            )
            .await;
        assert!(skippable.contains(&m1));
        assert!(!skippable.contains(&m2));

        // Once 2-minute window elapsed -> NOT skipped!
        let past = arrived + ChronoDuration::seconds(120);
        let past_skippable = state
            .can_skip_evaluation_batch(
                HeartbeatKind::IncomingRequest,
                &[(
                    HeartbeatEvaluation {
                        kind: HeartbeatKind::IncomingRequest,
                        monitor_id: m1,
                        received_at: Some(arrived),
                        monitor_steps: &steps,
                        monitor_status_id: Some(&status_id),
                    },
                    past,
                )],
            )
            .await;
        assert!(past_skippable.is_empty());

        // Batch write fence check skips fenced monitors and keeps unfenced ones.
        state
            .mark_written_batch(&[m1], HeartbeatWrite::IncomingRequestCheck, 300)
            .await;
        let due = state
            .get_writes_due_batch(&[m1, m2], HeartbeatWrite::IncomingRequestCheck)
            .await;
        assert!(!due.contains(&m1));
        assert!(due.contains(&m2));
    }

    #[tokio::test]
    async fn failing_cache_and_local_expiry_fail_open_cleanly() {
        struct FailingCache;
        #[async_trait::async_trait]
        impl CacheBackend for FailingCache {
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

        let failing = MonitorHeartbeatState::with_cache(Arc::new(FailingCache));
        let m1 = Uuid::new_v4();
        let now = Utc::now();
        assert!(
            failing
                .is_write_due(m1, HeartbeatWrite::ServerReport, None)
                .await
        );
        failing
            .mark_written(m1, HeartbeatWrite::ServerReport, None, 10)
            .await;
        failing.record_server_report(m1, now).await;
        failing.record_incoming_request(m1, now).await;
        let _ = failing
            .get_writes_due_batch(&[m1], HeartbeatWrite::ServerReport)
            .await;
        failing
            .mark_written_batch(&[m1], HeartbeatWrite::ServerReport, 10)
            .await;
        let _ = failing
            .get_latest_arrivals(HeartbeatArrivalKind::ServerReport, &[m1])
            .await;
        let steps = json!({});
        let eval = HeartbeatEvaluation {
            kind: HeartbeatKind::IncomingRequest,
            monitor_id: m1,
            received_at: Some(now),
            monitor_steps: &steps,
            monitor_status_id: Some("st"),
        };
        failing.mark_evaluated(&eval).await;
        let _ = failing
            .can_skip_evaluation_batch(HeartbeatKind::IncomingRequest, &[(eval, now)])
            .await;

        // Local monotonic guard & expired entry cleanup
        let local = MonitorHeartbeatState::default();
        local.record_server_report(m1, now).await;
        local
            .record_server_report(m1, now - ChronoDuration::seconds(10))
            .await;
        {
            let mut f = local.local_fences.lock();
            f.insert(
                MonitorHeartbeatState::write_key(HeartbeatWrite::ServerReport, m1),
                LocalEntry {
                    value: "v".to_string(),
                    expires_at: Instant::now() - Duration::from_secs(1),
                },
            );
        }
        assert!(
            local
                .is_write_due(m1, HeartbeatWrite::ServerReport, None)
                .await
        );

        // Expired arrival, fence batch, evaluation, and MAX_LOCAL_ENTRIES eviction across all 3 local maps
        let past = Instant::now() - Duration::from_secs(5);
        let future = Instant::now() + Duration::from_secs(60);
        {
            let mut a = local.local_arrivals.lock();
            a.insert(
                MonitorHeartbeatState::arrival_key(HeartbeatArrivalKind::ServerReport, m1),
                LocalEntry {
                    value: now.timestamp_millis(),
                    expires_at: past,
                },
            );
        }
        assert!(local.get_server_report_received_at(m1).await.is_none());
        assert!(local
            .get_latest_arrivals(HeartbeatArrivalKind::ServerReport, &[])
            .await
            .is_empty());
        assert!(local
            .get_writes_due_batch(&[], HeartbeatWrite::ServerReport)
            .await
            .is_empty());
        local
            .mark_written_batch(&[], HeartbeatWrite::ServerReport, 300)
            .await;

        {
            let mut f = local.local_fences.lock();
            f.insert(
                MonitorHeartbeatState::write_key(HeartbeatWrite::ServerReport, m1),
                LocalEntry {
                    value: "1".to_string(),
                    expires_at: past,
                },
            );
        }
        let due = local
            .get_writes_due_batch(&[m1], HeartbeatWrite::ServerReport)
            .await;
        assert!(due.contains(&m1));

        {
            let mut f = local.local_fences.lock();
            for i in 0..MAX_LOCAL_ENTRIES {
                f.insert(
                    format!("f-{i}"),
                    LocalEntry {
                        value: "1".to_string(),
                        expires_at: future,
                    },
                );
            }
        }
        local
            .mark_written(m1, HeartbeatWrite::ServerReport, None, 60)
            .await;
        assert_eq!(local.local_fences.lock().len(), 1);

        {
            let mut a = local.local_arrivals.lock();
            for i in 0..MAX_LOCAL_ENTRIES {
                a.insert(
                    format!("a-{i}"),
                    LocalEntry {
                        value: 1,
                        expires_at: future,
                    },
                );
            }
        }
        local.record_server_report(m1, now).await;
        assert_eq!(local.local_arrivals.lock().len(), 1);

        {
            let mut e = local.local_evaluations.lock();
            e.insert(
                MonitorHeartbeatState::evaluated_key(HeartbeatKind::IncomingRequest, m1),
                LocalEntry {
                    value: "v".to_string(),
                    expires_at: past,
                },
            );
        }
        let ir_steps = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [{
                    "_type": "MonitorStep",
                    "value": {
                        "id": "s1",
                        "monitorCriteria": {
                            "_type": "MonitorCriteria",
                            "value": {
                                "monitorCriteriaInstanceArray": [{
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "id": "c1",
                                        "filters": [{ "checkOn": "Incoming Request", "filterType": "Not Recieved In Minutes", "value": 10 }]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        });
        let eval_ev = HeartbeatEvaluation {
            kind: HeartbeatKind::IncomingRequest,
            monitor_id: m1,
            received_at: Some(now - ChronoDuration::seconds(10)),
            monitor_steps: &ir_steps,
            monitor_status_id: Some("st"),
        };
        assert!(local
            .can_skip_evaluation_batch(HeartbeatKind::IncomingRequest, &[(eval_ev, now)])
            .await
            .is_empty());

        {
            let mut e = local.local_evaluations.lock();
            for i in 0..MAX_LOCAL_ENTRIES {
                e.insert(
                    format!("e-{i}"),
                    LocalEntry {
                        value: "v".to_string(),
                        expires_at: future,
                    },
                );
            }
        }
        let eval_ev2 = HeartbeatEvaluation {
            kind: HeartbeatKind::IncomingRequest,
            monitor_id: m1,
            received_at: Some(now - ChronoDuration::seconds(10)),
            monitor_steps: &ir_steps,
            monitor_status_id: Some("st"),
        };
        local.mark_evaluated(&eval_ev2).await;
        assert_eq!(local.local_evaluations.lock().len(), 1);
    }
}
