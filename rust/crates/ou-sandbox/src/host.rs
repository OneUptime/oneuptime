//! Per-execution host runtime state: console logs, metrics, memory accounting,
//! instruction fuel metering, wall-clock deadline, and timer lifecycle management.

use crate::crypto_host::TotpProvider;
use crate::error::SandboxError;
use crate::http_bridge::{HttpBridge, HttpBudgetTracker, PinnedHttpBridge};
use crate::shared_memory::Share;
use ou_http_kit::{BodyMemory, SsrfPolicy};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// Maximum console log messages captured per execution (`1,000`).
pub const MAX_LOG_MESSAGES: usize = 1_000;
/// Maximum cumulative UTF-8 bytes of console logs the host keeps per execution
/// (`1,000,000`, `VMRunner`'s `MAX_LOG_BYTES`).
pub const MAX_LOG_BYTES: usize = 1_000_000;
/// Maximum cumulative characters (UTF-16 code units, as JavaScript counts
/// them) of console logs per execution (`500,000`): `VMRunner`'s `console.log`
/// counts these inside the isolate, before the host's byte cap.
pub const MAX_LOG_CHARACTERS: usize = 500_000;
/// Characters (UTF-16 code units) one console message is cut to (`250,000`).
pub const MAX_LOG_MESSAGE_CHARACTERS: usize = 250_000;
/// Maximum custom metrics captured via `oneuptime.captureMetric` per execution (`100`).
pub const MAX_CAPTURED_METRICS: usize = 100;
/// Maximum metric name length.
pub const MAX_METRIC_NAME_LEN: usize = 200;
/// Maximum attribute keys accepted on a single captured metric (`64`).
pub const MAX_METRIC_ATTRIBUTE_KEYS: usize = 64;
/// Maximum serialized JSON byte size for a single metric's attributes (`16 KiB`).
pub const MAX_METRIC_ATTRIBUTE_BYTES: usize = 16 * 1024;
/// Maximum cumulative retained bytes across all captured metrics per execution (`256 KiB`).
pub const MAX_TOTAL_METRIC_BYTES: usize = 256 * 1024;
/// Maximum concurrent timers (`setTimeout` + `sleep`) per execution (`100`).
pub const MAX_CONCURRENT_TIMERS: usize = 100;

/// How long past a script's timeout its run goes on, once it has waited on
/// the host (`5,000 ms`, `VMRunner`'s grace before its overall timeout); the
/// caller waits no longer for the script's thread, whatever it is doing.
pub const DEADLINE_GRACE_MS: u64 = 5_000;

/// Metric recorded by sandboxed scripts via `oneuptime.captureMetric`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapturedMetric {
    /// Metric name (truncated to `MAX_METRIC_NAME_LEN`).
    pub name: String,
    /// Finite numeric value.
    pub value: f64,
    /// Optional structured attributes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attributes: Option<Map<String, Value>>,
}

/// Bounded console log accumulator with `VMRunner`'s two stages: the
/// script's `console.log` (`1,000` messages, `500,000` characters) and the
/// host's log callback (`1,000` messages, `1,000,000` UTF-8 bytes). A message
/// the second stage drops still counts towards the first, as in `VMRunner`.
#[derive(Debug)]
pub struct LogBuffer {
    max_messages: usize,
    max_bytes: usize,
    bytes_used: usize,
    script_messages: usize,
    script_characters: usize,
    messages: Vec<String>,
}

impl Default for LogBuffer {
    fn default() -> Self {
        Self::new(MAX_LOG_MESSAGES, MAX_LOG_BYTES)
    }
}

impl LogBuffer {
    /// Constructs a log buffer with explicit message and byte ceilings.
    pub fn new(max_messages: usize, max_bytes: usize) -> Self {
        Self {
            max_messages,
            max_bytes,
            bytes_used: 0,
            script_messages: 0,
            script_characters: 0,
            messages: Vec::new(),
        }
    }

    /// Appends a formatted console message if both stages' budgets permit.
    /// Returns `true` if stored, `false` if silently dropped at a cap.
    pub fn push(&mut self, message: String) -> bool {
        // The script's `console.log`.
        if self.script_messages >= self.max_messages || self.script_characters >= MAX_LOG_CHARACTERS
        {
            return false;
        }
        let characters = message.encode_utf16().count();
        if self.script_characters.saturating_add(characters) > MAX_LOG_CHARACTERS {
            return false;
        }
        self.script_messages += 1;
        self.script_characters += characters;
        // The host's log callback. Its count cap equals the script's, which
        // has already counted this message, so only its byte cap can bite.
        let len = message.len();
        if self.bytes_used.saturating_add(len) > self.max_bytes {
            return false;
        }
        self.bytes_used = self.bytes_used.saturating_add(len);
        self.messages.push(message);
        true
    }

    /// Returns a snapshot of captured messages.
    pub fn messages(&self) -> Vec<String> {
        self.messages.clone()
    }

    /// Total UTF-8 bytes currently retained.
    #[cfg(any(test, feature = "testkit"))]
    pub fn bytes_used(&self) -> usize {
        self.bytes_used
    }
}

/// Per-execution memory budget tracker enforcing ADR-004 linear heap ceilings.
#[derive(Debug)]
pub struct MemoryTracker {
    limit_bytes: usize,
    current_bytes: AtomicUsize,
    peak_bytes: AtomicUsize,
    // What its requests and their answers brought until now. Each run may only
    // send and receive so much, so none of it is given back.
    sent_and_read_bytes: AtomicUsize,
    // What the script has of the memory all scripts of the process share.
    share: Share,
}

impl BodyMemory for MemoryTracker {
    fn hold(&self, bytes: usize) -> bool {
        self.send_or_read(bytes).is_ok()
    }
}

impl MemoryTracker {
    /// Constructs a tracker bounded at `limit_bytes`.
    pub fn new(limit_bytes: usize) -> Self {
        Self::with_share(limit_bytes, Share::default())
    }

    fn with_share(limit_bytes: usize, share: Share) -> Self {
        Self {
            limit_bytes,
            current_bytes: AtomicUsize::new(0),
            peak_bytes: AtomicUsize::new(0),
            sent_and_read_bytes: AtomicUsize::new(0),
            share,
        }
    }

    /// Accounts for `bytes` of a request's or an answer's body, which is held
    /// beside what the script holds. Waits for the memory if other scripts
    /// hold it.
    pub(crate) fn send_or_read(&self, bytes: usize) -> Result<(), SandboxError> {
        self.sent_and_read_bytes.fetch_add(bytes, Ordering::SeqCst);
        self.share_in(self.current_bytes())
    }

    /// Has the script share in the memory for `bytes` it holds, and for what
    /// its requests and their answers brought.
    fn share_in(&self, bytes: usize) -> Result<(), SandboxError> {
        let sent_and_read = self.sent_and_read_bytes.load(Ordering::SeqCst);
        self.share.hold(bytes.saturating_add(sent_and_read))
    }

    /// How long the script waited for memory that other scripts held.
    pub(crate) fn waited(&self) -> Duration {
        self.share.waited()
    }

    /// How long it may wait for some at a time.
    pub(crate) fn longest_wait(&self) -> Duration {
        self.share.longest_wait()
    }

    /// Nobody waits for the script any more ([`Share::give_up`]).
    pub(crate) fn give_up(&self) {
        self.share.give_up();
    }

    /// Accounts for an allocation of `bytes`, returning `MemoryLimitExceeded` if it would
    /// exceed `limit_bytes`.
    pub fn allocate(&self, bytes: usize) -> Result<(), SandboxError> {
        self.ensure_room(bytes)?;
        self.record(bytes);
        Ok(())
    }

    /// Accounts for `bytes` the script now holds, even past the limit, or
    /// without the memory for it: the script's next step fails then (see
    /// `HostRuntime::check_budget`).
    pub fn record(&self, bytes: usize) {
        let next = self
            .current_bytes
            .fetch_add(bytes, Ordering::SeqCst)
            .saturating_add(bytes);
        self.peak_bytes.fetch_max(next, Ordering::SeqCst);
        if next <= self.limit_bytes {
            let _ = self.share_in(next);
        }
    }

    /// Accounts for `bytes` the script no longer holds.
    pub fn release(&self, bytes: usize) {
        let _ = self
            .current_bytes
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |current| {
                Some(current.saturating_sub(bytes))
            });
    }

    /// Bytes the script holds now.
    pub fn current_bytes(&self) -> usize {
        self.current_bytes.load(Ordering::SeqCst)
    }

    /// Fails with `MemoryLimitExceeded` if the script holds more than the limit.
    pub fn check(&self) -> Result<(), SandboxError> {
        self.ensure_room(0)
    }

    /// Fails with `MemoryLimitExceeded` unless `bytes` more fit in the limit:
    /// checked before a host operation builds a result of that size. Waits for
    /// the memory if other scripts hold it.
    pub fn ensure_room(&self, bytes: usize) -> Result<(), SandboxError> {
        let next = self.current_bytes().saturating_add(bytes);
        if next > self.limit_bytes {
            return Err(SandboxError::MemoryLimitExceeded {
                limit_bytes: self.limit_bytes,
                attempted_bytes: next,
            });
        }
        self.share_in(next)
    }

    /// Peak accounted bytes observed during execution.
    pub fn peak_bytes(&self) -> usize {
        self.peak_bytes.load(Ordering::SeqCst)
    }

    /// Configured memory limit in bytes.
    pub fn limit_bytes(&self) -> usize {
        self.limit_bytes
    }
}

/// Per-execution instruction/step fuel meter.
#[derive(Debug)]
pub struct FuelTracker {
    limit: u64,
    consumed: AtomicU64,
}

impl FuelTracker {
    /// Constructs a fuel meter with `limit` steps.
    pub fn new(limit: u64) -> Self {
        Self {
            limit,
            consumed: AtomicU64::new(0),
        }
    }

    /// The most steps the run may take.
    pub(crate) fn limit(&self) -> u64 {
        self.limit
    }

    /// Consumes `cost` fuel units, returning `FuelExhausted` when the budget runs out.
    pub fn consume(&self, cost: u64) -> Result<(), SandboxError> {
        let next = self
            .consumed
            .fetch_add(cost, Ordering::SeqCst)
            .saturating_add(cost);
        if next > self.limit {
            return Err(SandboxError::FuelExhausted { limit: self.limit });
        }
        Ok(())
    }

    /// Total fuel units consumed so far.
    pub fn consumed(&self) -> u64 {
        self.consumed.load(Ordering::SeqCst).min(self.limit)
    }
}

/// Tracks concurrent timers up to `MAX_CONCURRENT_TIMERS` and cancels all on deadline.
#[derive(Debug)]
pub struct TimerManager {
    max_timers: usize,
    next_id: AtomicU64,
    active: Mutex<BTreeSet<u64>>,
}

impl Default for TimerManager {
    fn default() -> Self {
        Self::new(MAX_CONCURRENT_TIMERS)
    }
}

impl TimerManager {
    /// Creates a timer manager capped at `max_timers` concurrent entries.
    pub fn new(max_timers: usize) -> Self {
        Self {
            max_timers,
            next_id: AtomicU64::new(1),
            active: Mutex::new(BTreeSet::new()),
        }
    }

    /// Registers a timer, failing as VMRunner does when
    /// `max_timers` are already active: the script's own timers, never the
    /// run's deadline, which VMRunner once counted among them (#13960).
    pub fn register(&self) -> Result<u64, SandboxError> {
        let mut active = self.active.lock();
        if active.len() >= self.max_timers {
            return Err(SandboxError::RuntimeError(format!(
                "Exceeded maximum concurrent timers ({}) in script execution.",
                self.max_timers
            )));
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        active.insert(id);
        Ok(id)
    }

    /// Completes/removes timer `id` after it fires.
    pub fn finish(&self, id: u64) {
        self.active.lock().remove(&id);
    }

    /// Cancels and clears all pending timers (invoked on timeout, error, or completion).
    pub fn cancel_all(&self) -> usize {
        std::mem::take(&mut *self.active.lock()).len()
    }

    /// Current active timer count.
    #[cfg(any(test, feature = "testkit"))]
    pub fn active_count(&self) -> usize {
        self.active.lock().len()
    }
}

/// Complete host capability bundle attached to a single sandbox run.
#[derive(Debug)]
pub struct HostRuntime {
    /// Effective timeout in milliseconds.
    pub timeout_ms: u64,
    /// Wall-clock start instant.
    pub started_at: Instant,
    /// When the script's time is up if it has not yet waited on the host
    /// (a sleep, a request): `VMRunner`'s isolate counts its timeout only
    /// until the script first does. Later by what it waited for memory.
    busy_deadline: Instant,
    /// When the run is over whatever it is doing, `DEADLINE_GRACE_MS` past
    /// its timeout: `VMRunner`'s overall timer. See [`Self::deadline`].
    deadline: Instant,
    /// Whether the script has waited on the host.
    waited: AtomicBool,
    /// How the run ended, once its time was over.
    over: OnceLock<SandboxError>,
    /// Console log buffer (`1,000` messages / `1 MiB` bytes).
    pub logs: Mutex<LogBuffer>,
    /// Captured metrics (`100` cap / `256 KiB` total retained bytes cap).
    pub metrics: Mutex<Vec<CapturedMetric>>,
    /// Cumulative bytes retained by `metrics`.
    metric_bytes_used: AtomicUsize,
    /// Memory accounting tracker.
    pub memory: Arc<MemoryTracker>,
    /// Instruction fuel tracker.
    pub fuel: Arc<FuelTracker>,
    /// HTTP budget tracker (`10 MiB` req/resp, `256 KiB` cfg, `16 KiB` URL, `100` concurrent).
    pub http_budget: Arc<HttpBudgetTracker>,
    /// SSRF-guarded HTTP transport implementation.
    pub http_bridge: Arc<dyn HttpBridge>,
    /// RFC 6238 TOTP provider.
    /// The monitor's one-time code (TOTP) secrets, behind
    /// `oneuptime.getTotpCode(name)`; `None` outside a monitor's script.
    pub totp_provider: Option<Arc<dyn TotpProvider>>,
    /// Concurrent timer tracker (`100` cap).
    pub timers: Arc<TimerManager>,
}

impl HostRuntime {
    /// Constructs a fresh `HostRuntime` for one sandbox invocation.
    pub fn new(
        timeout_ms: u64,
        fuel_limit: u64,
        memory_limit_bytes: usize,
        http_policy: SsrfPolicy,
        http_bridge: Option<Arc<dyn HttpBridge>>,
        totp_provider: Option<Arc<dyn TotpProvider>>,
    ) -> Self {
        let started_at = Instant::now();
        let busy_deadline = started_at + Duration::from_millis(timeout_ms.max(1));
        let deadline = busy_deadline + Duration::from_millis(DEADLINE_GRACE_MS);
        Self {
            timeout_ms,
            started_at,
            busy_deadline,
            deadline,
            waited: AtomicBool::new(false),
            over: OnceLock::new(),
            logs: Mutex::new(LogBuffer::default()),
            metrics: Mutex::new(Vec::new()),
            metric_bytes_used: AtomicUsize::new(0),
            memory: Arc::new(MemoryTracker::new(memory_limit_bytes)),
            fuel: Arc::new(FuelTracker::new(fuel_limit)),
            http_budget: Arc::new(HttpBudgetTracker::default()),
            http_bridge: http_bridge
                .unwrap_or_else(|| Arc::new(PinnedHttpBridge::new(http_policy))),
            totp_provider,
            timers: Arc::new(TimerManager::default()),
        }
    }

    /// Has the script take its memory from `share`.
    pub(crate) fn with_share(mut self, share: Share) -> Self {
        let limit_bytes = self.memory.limit_bytes();
        self.memory = Arc::new(MemoryTracker::with_share(limit_bytes, share));
        let bodies = Arc::clone(&self.memory);
        self.http_budget = Arc::new(HttpBudgetTracker::default().held_in(bodies));
        self
    }

    /// When the run is over whatever it is doing: the time it waited for
    /// memory is not the script's.
    pub(crate) fn deadline(&self) -> Instant {
        self.deadline + self.memory.waited()
    }

    /// How long the script has run, without what it waited for memory.
    pub(crate) fn elapsed(&self) -> Duration {
        self.started_at
            .elapsed()
            .saturating_sub(self.memory.waited())
    }

    /// Checks the deadlines and the memory the script holds, and consumes
    /// `cost` fuel units.
    pub fn check_budget(&self, cost: u64) -> Result<(), SandboxError> {
        self.check_time()?;
        self.memory.check()?;
        self.fuel.consume(cost)
    }

    /// Fails once a deadline is past, and from then on: a step that was told so may have left
    /// its work half done.
    pub(crate) fn check_time(&self) -> Result<(), SandboxError> {
        if let Some(over) = self.over.get() {
            return Err(over.clone());
        }
        let now = Instant::now();
        let waited = self.memory.waited();
        let over = if now >= self.deadline + waited {
            self.overall_timeout()
        } else if now >= self.busy_deadline + waited && !self.waited.load(Ordering::Relaxed) {
            SandboxError::Timeout {
                timeout_ms: self.timeout_ms,
            }
        } else {
            return Ok(());
        };
        self.timers.cancel_all();
        Err(self.over.get_or_init(|| over).clone())
    }

    /// Notes that the script waits on the host, from when on only the
    /// overall deadline bounds it.
    pub fn begin_wait(&self) {
        self.waited.store(true, Ordering::Relaxed);
    }

    /// The run past its overall deadline.
    pub fn overall_timeout(&self) -> SandboxError {
        SandboxError::OverallTimeout {
            timeout_ms: self.timeout_ms,
        }
    }

    /// Remaining wall-clock duration until the overall deadline
    /// (`Duration::ZERO` if expired).
    pub fn remaining_duration(&self) -> Duration {
        self.deadline().saturating_duration_since(Instant::now())
    }

    /// Records a console message under the `1,000` message and `1 MiB` caps.
    pub fn record_log(&self, message: String) {
        self.logs.lock().push(message);
    }

    /// Records a metric under the `100` metric count cap, per-metric attribute
    /// caps (`64` keys / `16 KiB`), cumulative `256 KiB` metric byte cap, and
    /// the execution's [`MemoryTracker`] budget.
    pub fn record_metric(
        &self,
        name: &str,
        value: f64,
        attributes: Option<Map<String, Value>>,
    ) -> bool {
        // VMRunner's shim only refuses NaN and keeps ±Infinity, but JSON,
        // which carries metrics on from here, has no infinities: they would
        // arrive as null. They are dropped here instead.
        if !value.is_finite() {
            return false;
        }
        let attr_bytes = match &attributes {
            Some(attrs) => {
                if attrs.len() > MAX_METRIC_ATTRIBUTE_KEYS {
                    return false;
                }
                let Ok(encoded) = serde_json::to_vec(attrs) else {
                    return false;
                };
                if encoded.len() > MAX_METRIC_ATTRIBUTE_BYTES {
                    return false;
                }
                encoded.len()
            }
            None => 0,
        };
        let truncated_name: String = name.chars().take(MAX_METRIC_NAME_LEN).collect();
        let retained_bytes = truncated_name
            .len()
            .saturating_add(attr_bytes)
            .saturating_add(std::mem::size_of::<CapturedMetric>());

        let mut metrics = self.metrics.lock();
        if metrics.len() >= MAX_CAPTURED_METRICS {
            return false;
        }
        let current_bytes = self.metric_bytes_used.load(Ordering::Relaxed);
        let next_bytes = current_bytes.saturating_add(retained_bytes);
        if next_bytes > MAX_TOTAL_METRIC_BYTES {
            return false;
        }
        if self.memory.allocate(retained_bytes).is_err() {
            return false;
        }
        self.metric_bytes_used.store(next_bytes, Ordering::Relaxed);
        metrics.push(CapturedMetric {
            name: truncated_name,
            value,
            attributes,
        });
        true
    }
}

#[cfg(test)]
mod metric_limit_tests {
    use super::*;

    fn runtime(memory_limit: usize) -> HostRuntime {
        HostRuntime::new(
            5_000,
            100_000,
            memory_limit,
            SsrfPolicy::default(),
            None,
            None,
        )
    }

    #[test]
    fn rejects_metric_with_too_many_attribute_keys() {
        let rt = runtime(4 * 1024 * 1024);
        let mut attrs = Map::new();
        for i in 0..=MAX_METRIC_ATTRIBUTE_KEYS {
            attrs.insert(format!("k{i}"), Value::String("v".to_string()));
        }
        assert!(!rt.record_metric("m", 1.0, Some(attrs)));
        assert!(rt.metrics.lock().is_empty());
    }

    #[test]
    fn rejects_metric_with_oversized_attributes_and_enforces_total_cap() {
        let rt = runtime(4 * 1024 * 1024);
        let mut huge = Map::new();
        huge.insert(
            "blob".to_string(),
            Value::String("x".repeat(MAX_METRIC_ATTRIBUTE_BYTES + 1)),
        );
        assert!(!rt.record_metric("huge", 1.0, Some(huge)));
        assert!(rt.metrics.lock().is_empty());

        // Repeated 12 KiB metrics hit MAX_TOTAL_METRIC_BYTES well before MAX_CAPTURED_METRICS (100).
        let mut accepted = 0usize;
        for i in 0..MAX_CAPTURED_METRICS {
            let mut attrs = Map::new();
            attrs.insert("blob".to_string(), Value::String("a".repeat(12 * 1024)));
            if rt.record_metric(&format!("m{i}"), i as f64, Some(attrs)) {
                accepted += 1;
            }
        }
        assert!(accepted > 0 && accepted < MAX_CAPTURED_METRICS);
        assert!(rt.metric_bytes_used.load(Ordering::Relaxed) <= MAX_TOTAL_METRIC_BYTES);
        assert!(rt.memory.current_bytes() >= rt.metric_bytes_used.load(Ordering::Relaxed));
    }

    #[test]
    fn metric_capture_respects_memory_tracker_limit() {
        let rt = runtime(2 * 1024);
        let mut attrs = Map::new();
        attrs.insert("blob".to_string(), Value::String("b".repeat(4 * 1024)));
        assert!(!rt.record_metric("over_mem", 1.0, Some(attrs)));
        assert!(rt.metrics.lock().is_empty());
    }
}
