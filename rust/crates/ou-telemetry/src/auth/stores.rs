use super::*;

/// Result of looking up an ingestion token in Postgres / cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyLookupOutcome {
    /// Valid key row resolved (caller still enforces enabled/expiry/type/origin/RPM/budget).
    Found(TelemetryIngestionKeyPolicy),
    /// Unknown, malformed, or revoked token -> `401`.
    NotFound,
    /// Project requires payment / billing refusal -> `402`.
    PaymentRequired(String),
    /// Project is blocked -> `403`.
    ProjectBlocked(String),
    /// The keys could not be read -> `500`, its cause kept out of the answer.
    Unavailable(String),
}

/// Async token lookup backend (Postgres + cache in production; in-memory store in tests).
#[async_trait]
pub trait KeyLookup: Send + Sync {
    /// Resolves a secret token to a `KeyLookupOutcome`.
    async fn lookup(&self, token: &str) -> KeyLookupOutcome;

    /// Records that a request with the key `ingestion_key_id` was taken
    /// (Node's `TelemetryIngestionKeyLastUsed.stamp`); nothing by default.
    async fn mark_used(&self, _ingestion_key_id: &str) {}

    /// The project and id of the key `token` is, after a lookup that refused it for its
    /// project's billing (Node noted the key on the exception it threw): `None` when that is not
    /// known, and then the refusal is counted against no key.
    fn refused_key_of(&self, _token: &str) -> Option<(String, String)> {
        None
    }
}

/// Simple in-memory `KeyLookup` implementation for tests and local wiring.
#[derive(Debug, Default)]
pub struct InMemoryKeyStore {
    pub(super) entries: Mutex<HashMap<String, KeyLookupOutcome>>,
    pub(super) refused_keys: Mutex<HashMap<String, (String, String)>>,
}

impl InMemoryKeyStore {
    /// Creates an empty key store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a policy under `token`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn insert_policy(&self, token: impl Into<String>, policy: TelemetryIngestionKeyPolicy) {
        self.entries
            .lock()
            .insert(token.into(), KeyLookupOutcome::Found(policy));
    }

    /// Registers an explicit lookup outcome (e.g. `PaymentRequired` or `ProjectBlocked`).
    #[cfg(any(test, feature = "testkit"))]
    pub fn insert_outcome(&self, token: impl Into<String>, outcome: KeyLookupOutcome) {
        self.entries.lock().insert(token.into(), outcome);
    }

    /// Registers a billing refusal of `token`, the key of `ingestion_key_id` in `project_id`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn insert_refused_key(
        &self,
        token: impl Into<String>,
        outcome: KeyLookupOutcome,
        project_id: impl Into<String>,
        ingestion_key_id: impl Into<String>,
    ) {
        let token = token.into();
        self.refused_keys
            .lock()
            .insert(token.clone(), (project_id.into(), ingestion_key_id.into()));
        self.insert_outcome(token, outcome);
    }
}

#[async_trait]
impl KeyLookup for InMemoryKeyStore {
    async fn lookup(&self, token: &str) -> KeyLookupOutcome {
        self.entries
            .lock()
            .get(token)
            .cloned()
            .unwrap_or(KeyLookupOutcome::NotFound)
    }

    fn refused_key_of(&self, token: &str) -> Option<(String, String)> {
        self.refused_keys.lock().get(token).cloned()
    }
}

/// Outcome of a per-key RPM check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RpmDecision {
    /// Admitted within the window ceiling.
    Allowed,
    /// Ceiling exceeded (`429` + `Retry-After`).
    RateLimited {
        /// Seconds until the current minute window resets.
        retry_after_seconds: u64,
        /// Whether this request is the one that crossed the ceiling in its
        /// window (`isFirstRejectionInWindow`): the one the gate says.
        first_in_window: bool,
    },
    /// Rate-limit backing store is down -> MUST fail open (admit request).
    CounterUnavailable,
}

/// Async per-key RPM rate limiter.
#[async_trait]
pub trait RpmRateLimiter: Send + Sync + std::fmt::Debug {
    /// Attempts to consume 1 request against `limit_per_minute` for `ingestion_key_id`.
    async fn consume(&self, ingestion_key_id: &str, limit_per_minute: u64) -> RpmDecision;
}

/// In-memory fixed-minute-window RPM limiter with toggleable simulated outage (fail-open testing).
#[derive(Debug, Default)]
pub struct InMemoryRpmLimiter {
    /// Maps `key_id` -> `(minute_bucket, count)`.
    pub(super) counts: Mutex<HashMap<String, (i64, u64)>>,
    pub(super) unavailable: AtomicBool,
}

impl InMemoryRpmLimiter {
    /// Creates a new in-memory RPM limiter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Toggles simulated backend outage to test fail-open behavior.
    #[cfg(any(test, feature = "testkit"))]
    pub fn set_unavailable(&self, unavailable: bool) {
        self.unavailable.store(unavailable, Ordering::Relaxed);
    }
}

#[async_trait]
impl RpmRateLimiter for InMemoryRpmLimiter {
    async fn consume(&self, ingestion_key_id: &str, limit_per_minute: u64) -> RpmDecision {
        if self.unavailable.load(Ordering::Relaxed) {
            return RpmDecision::CounterUnavailable;
        }
        let now = Utc::now();
        let bucket = now.timestamp() / 60;
        let secs_into_minute = u64::try_from(now.timestamp().rem_euclid(60)).unwrap_or(0);
        let retry_after = (60 - secs_into_minute).max(1);

        let mut guard = self.counts.lock();
        let entry = guard
            .entry(ingestion_key_id.to_string())
            .or_insert((bucket, 0));
        if entry.0 != bucket {
            *entry = (bucket, 0);
        }
        entry.1 = entry.1.saturating_add(1);
        if entry.1 > limit_per_minute {
            RpmDecision::RateLimited {
                retry_after_seconds: retry_after,
                first_in_window: entry.1 == limit_per_minute.saturating_add(1),
            }
        } else {
            RpmDecision::Allowed
        }
    }
}

/// Scope at which an ingestion budget refusal occurred.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BudgetScope {
    /// Project total across all signals.
    ProjectTotal,
    /// Project per-signal limit.
    ProjectSignal,
    /// Ingestion key per-signal limit.
    IngestionKey,
    /// The telemetry queue is shedding: OneUptime's buffer is nearly full (`queue-full`).
    QueueFull,
    /// The telemetry queue is shedding the project: more of its telemetry is waiting to be
    /// stored than it may have waiting (`queue-backlogged`).
    QueueBacklogged,
}

/// Kind of ingestion budget or shedding refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BudgetRefusalKind {
    /// Retryable per-second rate or queue-shedding refusal (`429` + `Retry-After`).
    RateLimited,
    /// Non-retryable daily byte budget exhaustion (`403`, NO `Retry-After`).
    DailyBudgetExhausted,
}

/// Structured refusal from shedding or ingestion budgets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetRefusal {
    /// Whether this refusal is retryable (`429`) or daily-exhausted (`403`).
    pub kind: BudgetRefusalKind,
    /// Which hierarchy level refused the request.
    pub scope: BudgetScope,
    /// Human-readable explanation.
    pub message: String,
    /// Timestamp when the counter/window resets.
    pub resets_at: DateTime<Utc>,
    /// Populated only for retryable (`RateLimited`) refusals.
    pub retry_after_seconds: Option<u64>,
}

/// In-memory queue shedding check (step 10, before body read).
pub trait QueueShedder: Send + Sync {
    /// Returns a `BudgetRefusal` (`RateLimited`) if the project/signal is currently being shed.
    fn check_shed(&self, project_id: &str, signal: BudgetSignal) -> Option<BudgetRefusal>;
}

/// In-memory configurable queue shedder.
#[derive(Debug, Default)]
pub struct InMemoryQueueShedder {
    /// `(project_id, signal)` -> `retry_after_seconds`.
    pub(super) shed_map: Mutex<HashMap<(String, BudgetSignal), u64>>,
    /// Global shedding retry delay across all projects if `Some`.
    pub(super) global_shed_retry_after: Mutex<Option<u64>>,
}

impl InMemoryQueueShedder {
    /// Creates an inactive queue shedder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks `(project_id, signal)` as shedding with `retry_after_seconds`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn shed_project(
        &self,
        project_id: impl Into<String>,
        signal: BudgetSignal,
        retry_after: u64,
    ) {
        self.shed_map
            .lock()
            .insert((project_id.into(), signal), retry_after.max(1));
    }

    /// Clears shedding for `(project_id, signal)`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn clear_project(&self, project_id: &str, signal: BudgetSignal) {
        self.shed_map
            .lock()
            .remove(&(project_id.to_string(), signal));
    }

    /// Enables or disables global queue shedding.
    #[cfg(any(test, feature = "testkit"))]
    pub fn set_global_shed(&self, retry_after: Option<u64>) {
        *self.global_shed_retry_after.lock() = retry_after.map(|s| s.max(1));
    }
}

impl QueueShedder for InMemoryQueueShedder {
    fn check_shed(&self, project_id: &str, signal: BudgetSignal) -> Option<BudgetRefusal> {
        // A project shed on its own has too much waiting; every project shed at once, a
        // queue that is nearly full.
        let (retry, scope) = match self
            .shed_map
            .lock()
            .get(&(project_id.to_string(), signal))
            .copied()
        {
            Some(retry) => (retry, BudgetScope::QueueBacklogged),
            None => (
                (*self.global_shed_retry_after.lock())?,
                BudgetScope::QueueFull,
            ),
        };
        let resets_at = Utc::now() + ChronoDuration::seconds(i64::try_from(retry).unwrap_or(5));
        Some(BudgetRefusal {
            kind: BudgetRefusalKind::RateLimited,
            scope,
            message: format!(
                "Telemetry ingestion queue is busy for {}; please retry shortly.",
                signal.words()
            ),
            resets_at,
            retry_after_seconds: Some(retry),
        })
    }
}

/// Daily byte ceiling and per-second byte rate ceiling for one scope.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BudgetLimits {
    /// Maximum bytes per UTC budget day (`None` = unlimited).
    pub daily_bytes: Option<u64>,
    /// Maximum bytes per second (`None` = unlimited).
    pub rate_bytes_per_sec: Option<u64>,
}

/// A scope a batch was counted in, as the day counters spell it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargedScope {
    /// `project` or `ingestion-key`.
    pub scope: &'static str,
    /// The project's or the key's id.
    pub scope_id: String,
    /// The signal's slug, or the one of the total across every signal.
    pub signal_slug: String,
    /// Its warning line, when it has a daily budget.
    pub warning_bytes: Option<u64>,
}

/// What the gate counted a batch at as it arrived, and where: settled to
/// what the batch stored once its rows are ([`IngestionBudgetGate::settle_charge`],
/// Node's `TelemetryIngestionBudgetCharge`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetCharge {
    /// The budget day it counted in.
    pub day_id: String,
    /// The size it counted.
    pub counted_bytes: u64,
    /// Every scope it counted in.
    pub scopes: Vec<ChargedScope>,
}

/// The size a batch arrived at, decompressed, and what the gate counted it
/// as: nothing when none of its project's budgets is set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BatchCount {
    /// Its size.
    pub bytes: u64,
    /// What was counted, if anything.
    pub charge: Option<BudgetCharge>,
}

/// Async ingestion budget gate (step 12, after body read).
#[async_trait]
pub trait IngestionBudgetGate: Send + Sync {
    /// Checks and accounts `bytes` against the exact hierarchy:
    /// 1. Project total across all signals
    /// 2. Project per-signal
    /// 3. Ingestion key per-signal
    ///
    /// What it counted, or none when no budget is in force.
    async fn admit(
        &self,
        project_id: &str,
        ingestion_key_id: &str,
        signal: BudgetSignal,
        bytes: u64,
    ) -> Result<Option<BudgetCharge>, BudgetRefusal>;

    /// [`IngestionBudgetGate::admit`] for a sender that cannot be answered -
    /// an MQTT client, a cloud's stream, OneUptime's own collectors: over a
    /// used-up daily budget its batch is dropped, and no per-second rate
    /// applies, since a burst over one would only be lost (Node's
    /// `TelemetryIngestionBudgetAdmissionMode.Drop`).
    async fn admit_or_drop(
        &self,
        project_id: &str,
        ingestion_key_id: &str,
        signal: BudgetSignal,
        bytes: u64,
    ) -> Result<Option<BudgetCharge>, BudgetRefusal> {
        match self
            .admit(project_id, ingestion_key_id, signal, bytes)
            .await
        {
            Err(refusal) if refusal.kind == BudgetRefusalKind::RateLimited => Ok(None),
            decided => decided,
        }
    }

    /// Settles what a batch was counted at to the bytes it stored: none when
    /// it could not be stored, and its sender will send it again.
    async fn settle_charge(&self, _charge: &BudgetCharge, _stored_bytes: u64) {}

    /// How a batch of `project_id`'s `signal` is attributed to the teams,
    /// labels and usage of its resources, or none when nothing of the
    /// project asks for it.
    async fn attribute(
        &self,
        _project_id: &str,
        _signal: BudgetSignal,
        _count: &BatchCount,
    ) -> Option<BatchAttribution> {
        None
    }

    /// Counts an attributed batch, once its rows are stored.
    async fn settle_attribution(&self, _attribution: &BatchAttribution) {}
}

/// The three budget tiers `InMemoryBudgetGate` checks, in order.
#[derive(Debug, Clone, Copy)]
pub(super) enum BudgetTier {
    ProjectTotal,
    ProjectSignal,
    IngestionKey,
}

impl BudgetTier {
    pub(super) fn scope(self) -> BudgetScope {
        match self {
            Self::ProjectTotal => BudgetScope::ProjectTotal,
            Self::ProjectSignal => BudgetScope::ProjectSignal,
            Self::IngestionKey => BudgetScope::IngestionKey,
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct BudgetUsage {
    pub(super) day_bucket: i64,
    pub(super) day_bytes: u64,
    pub(super) sec_bucket: i64,
    pub(super) sec_bytes: u64,
}

/// In-memory ingestion budget gate implementing the exact 3-tier hierarchy:
/// project total -> project per-signal -> key per-signal.
#[derive(Debug, Default)]
pub struct InMemoryBudgetGate {
    pub(super) project_total_limits: Mutex<HashMap<String, BudgetLimits>>,
    pub(super) project_signal_limits: Mutex<HashMap<(String, BudgetSignal), BudgetLimits>>,
    pub(super) key_signal_limits: Mutex<HashMap<(String, BudgetSignal), BudgetLimits>>,
    pub(super) usage: Mutex<HashMap<String, BudgetUsage>>,
}

impl InMemoryBudgetGate {
    /// Creates an empty budget gate (unlimited by default).
    pub fn new() -> Self {
        Self::default()
    }

    /// Configures project-total limits across all signals.
    #[cfg(any(test, feature = "testkit"))]
    pub fn set_project_total_limits(&self, project_id: impl Into<String>, limits: BudgetLimits) {
        self.project_total_limits
            .lock()
            .insert(project_id.into(), limits);
    }

    /// Configures project per-signal limits.
    #[cfg(any(test, feature = "testkit"))]
    pub fn set_project_signal_limits(
        &self,
        project_id: impl Into<String>,
        signal: BudgetSignal,
        limits: BudgetLimits,
    ) {
        self.project_signal_limits
            .lock()
            .insert((project_id.into(), signal), limits);
    }

    /// Configures key per-signal limits.
    #[cfg(any(test, feature = "testkit"))]
    pub fn set_key_signal_limits(
        &self,
        ingestion_key_id: impl Into<String>,
        signal: BudgetSignal,
        limits: BudgetLimits,
    ) {
        self.key_signal_limits
            .lock()
            .insert((ingestion_key_id.into(), signal), limits);
    }

    pub(super) fn check_tier(
        usage_map: &mut HashMap<String, BudgetUsage>,
        usage_key: &str,
        limits: BudgetLimits,
        tier: BudgetTier,
        signal: BudgetSignal,
        bytes: u64,
        now: DateTime<Utc>,
    ) -> Result<(), BudgetRefusal> {
        if limits.daily_bytes.is_none() && limits.rate_bytes_per_sec.is_none() {
            return Ok(());
        }
        let day_bucket = now.timestamp() / 86_400;
        let sec_bucket = now.timestamp();
        let next_day_ts = (day_bucket + 1) * 86_400;
        // The next UTC midnight and second after `Utc::now()` are always representable.
        let next_day = Utc
            .timestamp_opt(next_day_ts, 0)
            .single()
            .unwrap_or(now + ChronoDuration::hours(24));
        let next_sec = Utc
            .timestamp_opt(sec_bucket + 1, 0)
            .single()
            .unwrap_or(now + ChronoDuration::seconds(1));

        let entry = usage_map.entry(usage_key.to_string()).or_default();
        if entry.day_bucket != day_bucket {
            entry.day_bucket = day_bucket;
            entry.day_bytes = 0;
        }
        if entry.sec_bucket != sec_bucket {
            entry.sec_bucket = sec_bucket;
            entry.sec_bytes = 0;
        }

        // Daily budget checked first (non-retryable 403, no Retry-After)
        if let Some(daily_cap) = limits.daily_bytes {
            if entry.day_bytes.saturating_add(bytes) > daily_cap {
                let label = match tier {
                    BudgetTier::ProjectTotal => {
                        "project's total daily telemetry budget".to_string()
                    }
                    BudgetTier::ProjectSignal => {
                        format!("project's daily {} budget", signal.words())
                    }
                    BudgetTier::IngestionKey => {
                        format!("ingestion key's daily {} budget", signal.words())
                    }
                };
                return Err(BudgetRefusal {
                    kind: BudgetRefusalKind::DailyBudgetExhausted,
                    scope: tier.scope(),
                    message: format!(
                        "Daily ingestion budget exceeded for the {label}. Telemetry will resume after reset."
                    ),
                    resets_at: next_day,
                    retry_after_seconds: None,
                });
            }
        }

        // Per-second rate checked second (retryable 429 + Retry-After)
        if let Some(rate_cap) = limits.rate_bytes_per_sec {
            if entry.sec_bytes.saturating_add(bytes) > rate_cap {
                let label = match tier {
                    BudgetTier::ProjectTotal => "project's total ingestion rate limit".to_string(),
                    BudgetTier::ProjectSignal => {
                        format!("project's {} ingestion rate limit", signal.words())
                    }
                    BudgetTier::IngestionKey => {
                        format!("ingestion key's {} ingestion rate limit", signal.words())
                    }
                };
                return Err(BudgetRefusal {
                    kind: BudgetRefusalKind::RateLimited,
                    scope: tier.scope(),
                    message: format!(
                        "Ingestion rate limit exceeded for the {label}. Please retry shortly."
                    ),
                    resets_at: next_sec,
                    retry_after_seconds: Some(1),
                });
            }
        }

        Ok(())
    }

    pub(super) fn record_usage(
        usage_map: &mut HashMap<String, BudgetUsage>,
        usage_key: &str,
        bytes: u64,
        now: DateTime<Utc>,
    ) {
        let day_bucket = now.timestamp() / 86_400;
        let sec_bucket = now.timestamp();
        let entry = usage_map.entry(usage_key.to_string()).or_default();
        if entry.day_bucket != day_bucket {
            entry.day_bucket = day_bucket;
            entry.day_bytes = 0;
        }
        if entry.sec_bucket != sec_bucket {
            entry.sec_bucket = sec_bucket;
            entry.sec_bytes = 0;
        }
        entry.day_bytes = entry.day_bytes.saturating_add(bytes);
        entry.sec_bytes = entry.sec_bytes.saturating_add(bytes);
    }
}

#[async_trait]
impl IngestionBudgetGate for InMemoryBudgetGate {
    async fn admit(
        &self,
        project_id: &str,
        ingestion_key_id: &str,
        signal: BudgetSignal,
        bytes: u64,
    ) -> Result<Option<BudgetCharge>, BudgetRefusal> {
        let now = Utc::now();
        let proj_total = self
            .project_total_limits
            .lock()
            .get(project_id)
            .copied()
            .unwrap_or_default();
        let proj_signal = self
            .project_signal_limits
            .lock()
            .get(&(project_id.to_string(), signal))
            .copied()
            .unwrap_or_default();
        let key_signal = self
            .key_signal_limits
            .lock()
            .get(&(ingestion_key_id.to_string(), signal))
            .copied()
            .unwrap_or_default();

        let total_key = format!("proj:{project_id}:total");
        let proj_sig_key = format!("proj:{project_id}:sig:{signal:?}");
        let key_sig_key = format!("key:{ingestion_key_id}:sig:{signal:?}");

        let mut usage = self.usage.lock();
        // Hierarchy: 1. Project total -> 2. Project per-signal -> 3. Key per-signal
        Self::check_tier(
            &mut usage,
            &total_key,
            proj_total,
            BudgetTier::ProjectTotal,
            signal,
            bytes,
            now,
        )?;
        Self::check_tier(
            &mut usage,
            &proj_sig_key,
            proj_signal,
            BudgetTier::ProjectSignal,
            signal,
            bytes,
            now,
        )?;
        Self::check_tier(
            &mut usage,
            &key_sig_key,
            key_signal,
            BudgetTier::IngestionKey,
            signal,
            bytes,
            now,
        )?;

        Self::record_usage(&mut usage, &total_key, bytes, now);
        Self::record_usage(&mut usage, &proj_sig_key, bytes, now);
        Self::record_usage(&mut usage, &key_sig_key, bytes, now);
        // Kept as it arrived: a gate in memory settles nothing.
        Ok(None)
    }
}
