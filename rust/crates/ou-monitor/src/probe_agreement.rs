//! Multi-probe agreement (`MonitorResource.checkProbeAgreement`) and Valkey
//! compact verdict caching (`MonitorProbeVerdictStore`).
//!
//! When a monitor is assigned to multiple probes, each probe's latest result is
//! stored in `"MonitorProbe"."lastMonitoringLog"` (and cached as a compact
//! verdict in Valkey under `monitor-probe-verdict-<monitorId>:<stepId>:<probeId>`).
//! Agreement evaluates all active (enabled & connected) probes, but for those whose results are
//! long overdue ([`take_out_late`]), and requires `effective_threshold` probes to agree on the
//! winning criteria (and independently on the winning status-changing criteria):
//!
//! - `minimumProbeAgreement` unset (`None` or `<= 0`): **all** active probes must agree.
//! - `minimumProbeAgreement = 1`: **any** active probe suffices.
//! - `minimumProbeAgreement = k`: **quorum** of `min(k, active_probes.len())` probes.

use crate::criteria::{
    date_at, judge_step_async_read_only, stored_id, AsyncJudgeContext, JudgedMonitor, StepVerdict,
};
use crate::evaluation_summary::{MonitorEvaluationEvent, MonitorEvaluationEventType};
use crate::json::truthy;
use crate::schedule::resolve_next_ping_at;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fred::prelude::{Client, ClientLike, Expiration, KeysInterface};
use ou_cache::CacheBackend;
use ou_monitor_text::evaluation_sentence::EvaluationSentence;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Maximum compact probe verdicts kept in [`InMemoryProbeVerdictStore`].
const MAX_IN_MEMORY_VERDICTS: usize = 50_000;

/// Valkey GlobalCache namespace matching Node's `MonitorProbeVerdictStore.NAMESPACE`.
pub const PROBE_VERDICT_NAMESPACE: &str = "monitor-probe-verdict";
/// How many minutes a probe's result is overdue before the probe takes no part in what the
/// monitor's probes agree on. It may never have one again: a probe without a browser takes no
/// synthetic check, and one that cannot ping answers each time that it could not run the check.
const LEFT_OUT_AFTER_MINUTES: u64 = 15;

/// How long a result is overdue at least before its probe is left out. A result that stays the
/// same is kept only once in `kept_every`.
pub(crate) fn long_overdue(kept_every: Duration) -> Duration {
    Duration::from_secs(LEFT_OUT_AFTER_MINUTES * 60).max(kept_every.saturating_mul(2))
}

/// 24-hour TTL matching Node's `MonitorProbeVerdictStore.TTL_SECONDS`.
pub const PROBE_VERDICT_TTL_SECONDS: i64 = 24 * 60 * 60;

/// Compact per-probe evaluation verdict cached in Valkey (`CompactProbeVerdict`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactProbeVerdict {
    pub probe_id: String,
    pub monitor_id: String,
    pub step_id: String,
    pub criteria_hash: String,
    pub has_result: bool,
    pub criteria_met_id: Option<String>,
    pub status_criteria_id: Option<String>,
    pub root_cause: Option<String>,
    pub status_root_cause: Option<String>,
    pub checked_at: i64,
}

/// Computes the exact Valkey cache key used by Node's `GlobalCache` for a compact probe verdict:
/// `monitor-probe-verdict-<monitorId>:<stepId>:<probeId>`.
pub fn probe_verdict_cache_key(monitor_id: &str, step_id: &str, probe_id: &str) -> String {
    format!(
        "{PROBE_VERDICT_NAMESPACE}-{}:{}:{}",
        monitor_id.trim().to_ascii_lowercase(),
        step_id.trim().to_ascii_lowercase(),
        probe_id.trim().to_ascii_lowercase(),
    )
}

/// Deterministic 24-char SHA-256 hex fingerprint of a step's `monitorCriteria` JSON
/// (matching `MonitorProbeVerdictStore.getCriteriaHash`).
pub fn criteria_hash_of_step(step: &Map<String, Value>) -> String {
    let serialized = step
        .get("monitorCriteria")
        .map(Value::to_string)
        .unwrap_or_else(|| "null".to_string());
    let digest = Sha256::digest(serialized.as_bytes());
    let mut hex = String::with_capacity(24);
    for byte in &digest[..12] {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Whether a step's per-probe verdict is pure (no over-time windows, recovery conditions,
/// active-hours schedules, or wall-clock expiry countdowns) and safe to cache in Valkey.
pub fn can_reuse_compact_verdict(step: &Map<String, Value>) -> bool {
    let Some(arr) = step
        .get("monitorCriteria")
        .and_then(|mc| mc.pointer("/value/monitorCriteriaInstanceArray"))
        .and_then(Value::as_array)
    else {
        return true;
    };
    for raw in arr {
        let Some(criteria) = raw.get("value").and_then(Value::as_object) else {
            continue;
        };
        if criteria.get("isEnabled") == Some(&Value::Bool(false)) {
            continue;
        }
        if truthy(criteria.get("activeHours")) {
            return false;
        }
        if criteria
            .get("recoveryFilters")
            .and_then(Value::as_array)
            .is_some_and(|r| !r.is_empty())
        {
            return false;
        }
        if let Some(filters) = criteria.get("filters").and_then(Value::as_array) {
            for f in filters {
                let Some(fobj) = f.as_object() else {
                    continue;
                };
                if truthy(fobj.get("evaluateOverTime")) {
                    return false;
                }
                if matches!(
                    fobj.get("checkOn").and_then(Value::as_str),
                    Some("Expires In Hours" | "Expires In Days" | "Domain Expires In Days")
                ) {
                    return false;
                }
            }
        }
    }
    true
}

/// Computes how many active probes must agree (matching Node's `getProbeAgreementRequiredCount`):
/// - `None`: all active probes must agree.
/// - `Some(k)` with `k <= 0`: `0` (one probe is enough, matching Node's `Math.min(k, active_probe_count)`
///   and the Dashboard's `ProbeAgreementRule.ts`).
/// - `Some(k)` with `k > 0`: `min(k, active_probe_count)`.
pub fn required_probe_agreement_count(
    minimum_probe_agreement: Option<i32>,
    active_probe_count: usize,
) -> usize {
    if active_probe_count == 0 {
        return 0;
    }
    match minimum_probe_agreement {
        Some(min) if min <= 0 => 0,
        Some(min) => usize::try_from(min)
            .unwrap_or(active_probe_count)
            .min(active_probe_count),
        None => active_probe_count,
    }
}

/// Pluggable cache for compact per-probe verdicts (Valkey in production, best-effort fail-open).
#[async_trait]
pub trait ProbeVerdictStore: Send + Sync + fmt::Debug {
    /// Reads cached compact verdicts matching `expected_criteria_hash` for `probe_ids`.
    async fn get_verdicts(
        &self,
        monitor_id: &str,
        step_id: &str,
        probe_ids: &[String],
        expected_criteria_hash: &str,
    ) -> HashMap<String, CompactProbeVerdict>;

    /// Stores one or more compact verdicts.
    async fn set_verdicts(&self, verdicts: &[CompactProbeVerdict]);
}

/// In-process bounded TTL [`ProbeVerdictStore`] for single-node / zero-Valkey mode: the other
/// probes' last checks need not be judged again for every result.
#[derive(Clone)]
pub struct InMemoryProbeVerdictStore {
    entries: Arc<Mutex<HashMap<String, (Instant, CompactProbeVerdict)>>>,
    ttl: Duration,
}

impl fmt::Debug for InMemoryProbeVerdictStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InMemoryProbeVerdictStore")
            .field("len", &self.entries.lock().len())
            .finish()
    }
}

impl Default for InMemoryProbeVerdictStore {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryProbeVerdictStore {
    /// Creates an empty in-memory probe verdict store with the standard 24-hour TTL.
    pub fn new() -> Self {
        Self {
            entries: Arc::new(Mutex::new(HashMap::new())),
            ttl: Duration::from_secs(PROBE_VERDICT_TTL_SECONDS as u64),
        }
    }
}

#[async_trait]
impl ProbeVerdictStore for InMemoryProbeVerdictStore {
    async fn get_verdicts(
        &self,
        monitor_id: &str,
        step_id: &str,
        probe_ids: &[String],
        expected_criteria_hash: &str,
    ) -> HashMap<String, CompactProbeVerdict> {
        let mut out = HashMap::new();
        if probe_ids.is_empty() {
            return out;
        }
        let now = Instant::now();
        let mut guard = self.entries.lock();
        for pid in probe_ids {
            let key = probe_verdict_cache_key(monitor_id, step_id, pid);
            if let Some((exp, verdict)) = guard.get(&key) {
                if *exp > now {
                    if verdict.criteria_hash == expected_criteria_hash && verdict.step_id == step_id
                    {
                        out.insert(pid.to_ascii_lowercase(), verdict.clone());
                    }
                } else {
                    guard.remove(&key);
                }
            }
        }
        out
    }

    async fn set_verdicts(&self, verdicts: &[CompactProbeVerdict]) {
        if verdicts.is_empty() {
            return;
        }
        let now = Instant::now();
        let mut guard = self.entries.lock();
        if guard.len() >= MAX_IN_MEMORY_VERDICTS {
            guard.retain(|_, (exp, _)| *exp > now);
            if guard.len() >= MAX_IN_MEMORY_VERDICTS {
                guard.clear();
            }
        }
        for verdict in verdicts {
            let key =
                probe_verdict_cache_key(&verdict.monitor_id, &verdict.step_id, &verdict.probe_id);
            guard.insert(key, (now + self.ttl, verdict.clone()));
        }
    }
}

/// [`ProbeVerdictStore`] backed by any [`CacheBackend`] (works seamlessly in both
/// HA Valkey mode and single-node `LocalCacheBackend` mode).
#[derive(Clone)]
pub struct CacheProbeVerdictStore {
    cache: Arc<dyn CacheBackend>,
}

impl fmt::Debug for CacheProbeVerdictStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CacheProbeVerdictStore")
            .finish_non_exhaustive()
    }
}

impl CacheProbeVerdictStore {
    /// Creates a probe verdict store backed by `cache`.
    pub fn new(cache: Arc<dyn CacheBackend>) -> Self {
        Self { cache }
    }
}

#[async_trait]
impl ProbeVerdictStore for CacheProbeVerdictStore {
    async fn get_verdicts(
        &self,
        monitor_id: &str,
        step_id: &str,
        probe_ids: &[String],
        expected_criteria_hash: &str,
    ) -> HashMap<String, CompactProbeVerdict> {
        let mut out = HashMap::new();
        for pid in probe_ids {
            let key = probe_verdict_cache_key(monitor_id, step_id, pid);
            let Ok(Some(raw)) = self.cache.get(&key).await else {
                continue;
            };
            if let Ok(parsed) = serde_json::from_str::<CompactProbeVerdict>(&raw) {
                if parsed.criteria_hash == expected_criteria_hash && parsed.step_id == step_id {
                    out.insert(pid.to_ascii_lowercase(), parsed);
                }
            }
        }
        out
    }

    async fn set_verdicts(&self, verdicts: &[CompactProbeVerdict]) {
        let ttl = Duration::from_secs(PROBE_VERDICT_TTL_SECONDS as u64);
        for verdict in verdicts {
            let key =
                probe_verdict_cache_key(&verdict.monitor_id, &verdict.step_id, &verdict.probe_id);
            if let Ok(payload) = serde_json::to_string(verdict) {
                let _ = self.cache.set(&key, payload, ttl).await;
            }
        }
    }
}

/// Valkey-backed [`ProbeVerdictStore`] matching Node's `MonitorProbeVerdictStore`.
#[derive(Clone)]
pub struct ValkeyProbeVerdictStore {
    client: Client,
}

impl fmt::Debug for ValkeyProbeVerdictStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValkeyProbeVerdictStore")
            .field("connected", &self.client.is_connected())
            .finish()
    }
}

impl ValkeyProbeVerdictStore {
    /// Creates a Valkey probe verdict store backed by `client`.
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

#[async_trait]
impl ProbeVerdictStore for ValkeyProbeVerdictStore {
    async fn get_verdicts(
        &self,
        monitor_id: &str,
        step_id: &str,
        probe_ids: &[String],
        expected_criteria_hash: &str,
    ) -> HashMap<String, CompactProbeVerdict> {
        let mut out = HashMap::new();
        if !self.client.is_connected() || probe_ids.is_empty() {
            return out;
        }
        let keys: Vec<String> = probe_ids
            .iter()
            .map(|pid| probe_verdict_cache_key(monitor_id, step_id, pid))
            .collect();
        let values: Vec<Option<String>> = match self.client.mget(keys).await {
            Ok(v) => v,
            Err(err) => {
                tracing::debug!(error = %err, "ValkeyProbeVerdictStore mget failed");
                return out;
            }
        };
        for (pid, raw_opt) in probe_ids.iter().zip(values) {
            let Some(raw) = raw_opt else {
                continue;
            };
            if let Ok(parsed) = serde_json::from_str::<CompactProbeVerdict>(&raw) {
                if parsed.criteria_hash == expected_criteria_hash && parsed.step_id == step_id {
                    out.insert(pid.to_ascii_lowercase(), parsed);
                }
            }
        }
        out
    }

    async fn set_verdicts(&self, verdicts: &[CompactProbeVerdict]) {
        if !self.client.is_connected() || verdicts.is_empty() {
            return;
        }
        for verdict in verdicts {
            let key =
                probe_verdict_cache_key(&verdict.monitor_id, &verdict.step_id, &verdict.probe_id);
            if let Ok(payload) = serde_json::to_string(verdict) {
                if let Err(err) = self
                    .client
                    .set::<(), _, _>(
                        &key,
                        payload,
                        Some(Expiration::EX(PROBE_VERDICT_TTL_SECONDS)),
                        None,
                        false,
                    )
                    .await
                {
                    tracing::debug!(key = %key, error = %err, "ValkeyProbeVerdictStore set failed");
                }
            }
        }
    }
}

/// One probe assignment row read from `"MonitorProbe"` joined with `"Probe"`.
#[derive(Debug, Clone)]
pub struct AssignedProbeRow {
    pub probe_id: Uuid,
    pub probe_name: String,
    pub is_enabled: bool,
    /// `Probe.connectionStatus` (`"connected"`, `"disconnected"`, or `None`).
    pub connection_status: Option<String>,
    /// `MonitorProbe.lastMonitoringLog` JSONB map (`{ [stepId]: ProbeMonitorResponse }`).
    pub last_monitoring_log: Option<Value>,
    /// When the probe was given the monitor.
    pub assigned_at: Option<DateTime<Utc>>,
}

impl AssignedProbeRow {
    /// Whether this probe participates in multi-probe agreement: enabled and connected
    /// (treating an unset `connectionStatus` as connected for newly seeded/legacy probes,
    /// while explicitly excluding `"disconnected"` probes).
    pub fn is_active(&self) -> bool {
        self.is_enabled
            && self
                .connection_status
                .as_deref()
                .is_none_or(|status| status.eq_ignore_ascii_case("connected"))
    }

    /// What the probe last found for a step.
    pub(crate) fn last_result(&self, step_id: &str) -> Option<&Value> {
        let log = self.last_monitoring_log.as_ref()?;
        log.get(step_id).or_else(|| log.get("default"))
    }

    /// When it found that, by OneUptime's own clock.
    fn last_checked_at(&self, step_id: &str) -> Option<DateTime<Utc>> {
        date_at(self.last_result(step_id)?.get("monitoredAt"))
    }

    /// Since when a result of the probe is due: since the check after its last result, or since
    /// the probe was given the monitor. That it could not run a check is no result, and is not
    /// kept as one.
    fn result_due_at(&self, step_id: &str, monitor: (Uuid, Option<&str>)) -> Option<DateTime<Utc>> {
        let of_any_step = || {
            let results = self.last_monitoring_log.as_ref()?.as_object()?.values();
            let times = results.filter_map(|result| date_at(result.get("monitoredAt")));
            times.max()
        };
        // A step without a result may have been added just now.
        let Some(last) = self.last_checked_at(step_id).or_else(of_any_step) else {
            return self.assigned_at;
        };
        let in_a_minute = last + ChronoDuration::minutes(1);
        Some(resolve_next_ping_at(monitor, last, in_a_minute).next_ping_at)
    }
}

/// When the result after the last one that an active probe had for a step of the monitor, with
/// its interval, was due; None when none of them had one.
pub(crate) fn last_due(
    probes: &[AssignedProbeRow],
    step_id: &str,
    monitor: (Uuid, Option<&str>),
) -> Option<DateTime<Utc>> {
    let has_result =
        |probe: &&AssignedProbeRow| probe.is_active() && probe.last_checked_at(step_id).is_some();
    let probes = probes.iter().filter(has_result);
    probes
        .filter_map(|probe| probe.result_due_at(step_id, monitor))
        .max()
}

/// Takes the active probes out of `probes` whose results are long overdue, and answers them: the
/// others agree without them. `probes` was read before the check of `reporting` was kept. When
/// that probe was late itself, as every probe is after a pause of the monitor, none is taken
/// out: the first one that is back does not decide alone. A result that stays the same is kept
/// only once in `kept_every`.
pub(crate) fn take_out_late(
    probes: &mut Vec<AssignedProbeRow>,
    reporting: Uuid,
    step_id: &str,
    monitor: (Uuid, Option<&str>),
    kept_every: Duration,
    now: DateTime<Utc>,
) -> Vec<AssignedProbeRow> {
    let most = long_overdue(kept_every);
    let is_late = |probe: &AssignedProbeRow| {
        let overdue = probe.result_due_at(step_id, monitor).map(|due| now - due);
        overdue.is_some_and(|overdue| overdue.to_std().is_ok_and(|overdue| overdue >= most))
    };
    let was_late = |probe: &AssignedProbeRow| probe.probe_id == reporting && is_late(probe);
    if probes.iter().any(was_late) {
        return Vec::new();
    }
    probes
        .extract_if(.., |probe| {
            probe.probe_id != reporting && probe.is_active() && is_late(probe)
        })
        .collect()
}

/// What the monitor's log says of the probes [`take_out_late`] took out, when there are any.
pub(crate) fn left_out_event(
    left_out: &[AssignedProbeRow],
    now: DateTime<Utc>,
) -> Option<MonitorEvaluationEvent> {
    let (title, message) = match left_out.len() {
        0 => return None,
        1 => (
            "Probe left out",
            "\"{{probes}}\" takes no part in what this monitor's probes agree on: it has not been \
             able to check it for {{minutes}} minutes or longer. It takes part again with its next \
             result.",
        ),
        _ => (
            "Probes left out",
            "\"{{probes}}\" take no part in what this monitor's probes agree on: they have not been \
             able to check it for {{minutes}} minutes or longer. They take part again with their \
             next result.",
        ),
    };
    let names = left_out.iter().map(|probe| probe.probe_name.as_str());
    let names = names.collect::<Vec<_>>().join("\", \"");
    let message = EvaluationSentence::new(message)
        .with("probes", names)
        .with("minutes", LEFT_OUT_AFTER_MINUTES.to_string());
    Some(MonitorEvaluationEvent::new(
        MonitorEvaluationEventType::ProbeAgreement,
        EvaluationSentence::new(title),
        message,
        now,
    ))
}

/// Reads all `"MonitorProbe"` rows for `monitor_id` joined with `"Probe"`, the probe added last
/// first: when as many probes say one thing as another, the one read first decides.
pub async fn read_assigned_probes(
    pool: &PgPool,
    monitor_id: Uuid,
) -> Result<Vec<AssignedProbeRow>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT mp."probeId" AS probe_id,
                  COALESCE(mp."isEnabled", true) AS is_enabled,
                  mp."lastMonitoringLog" AS last_monitoring_log,
                  mp."createdAt" AS assigned_at,
                  COALESCE(p."name", 'Unknown Probe') AS probe_name,
                  p."connectionStatus" AS connection_status
           FROM "MonitorProbe" mp
           LEFT JOIN "Probe" p ON p."_id" = mp."probeId" AND p."deletedAt" IS NULL
           WHERE mp."monitorId" = $1
             AND mp."deletedAt" IS NULL
             AND mp."probeId" IS NOT NULL
           ORDER BY mp."createdAt" DESC, mp."_id""#,
    )
    .bind(monitor_id)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(AssignedProbeRow {
            probe_id: row.try_get("probe_id")?,
            probe_name: row.try_get("probe_name")?,
            is_enabled: row.try_get("is_enabled")?,
            connection_status: row.try_get("connection_status")?,
            last_monitoring_log: row.try_get("last_monitoring_log")?,
            assigned_at: row.try_get("assigned_at")?,
        });
    }
    Ok(out)
}

/// Winning verdict among counted probes for either primary criteria or status criteria.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerdictAgreement {
    pub has_agreement: bool,
    pub agreement_count: usize,
    pub agreed_criteria_id: Option<String>,
    pub agreed_root_cause: Option<String>,
    pub agreed_probe_names: Vec<String>,
}

/// Full multi-probe agreement decision matching Node's `ProbeAgreementResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeAgreementResult {
    pub has_agreement: bool,
    pub agreement_count: usize,
    pub required_count: usize,
    pub total_active_probes: usize,
    pub agreed_criteria_id: Option<String>,
    pub agreed_root_cause: Option<String>,
    pub agreed_probe_names: Vec<String>,
    /// Independent status agreement when the first-met criteria does not set status.
    pub status_agreement: VerdictAgreement,
}

impl ProbeAgreementResult {
    /// What there is to say of the agreement when no more than one probe is active: its check
    /// counts as it is.
    pub(crate) fn of_one_probe(active_probes: usize) -> Self {
        Self {
            has_agreement: true,
            agreement_count: active_probes,
            required_count: active_probes,
            total_active_probes: active_probes,
            agreed_criteria_id: None,
            agreed_root_cause: None,
            agreed_probe_names: Vec::new(),
            status_agreement: VerdictAgreement {
                has_agreement: true,
                agreement_count: active_probes,
                agreed_criteria_id: None,
                agreed_root_cause: None,
                agreed_probe_names: Vec::new(),
            },
        }
    }
}

#[derive(Debug, Clone)]
struct VoteBucket {
    criteria_id: Option<String>,
    count: usize,
    root_cause: Option<String>,
    probe_names: Vec<String>,
}

fn record_vote(
    order: &mut Vec<String>,
    buckets: &mut HashMap<String, VoteBucket>,
    criteria_id: Option<&str>,
    root_cause: Option<&str>,
    probe_name: &str,
) {
    let key = criteria_id.unwrap_or("none").to_string();
    if let Some(existing) = buckets.get_mut(&key) {
        existing.count += 1;
        existing.probe_names.push(probe_name.to_string());
    } else {
        order.push(key.clone());
        buckets.insert(
            key,
            VoteBucket {
                criteria_id: criteria_id.map(ToString::to_string),
                count: 1,
                root_cause: root_cause.map(ToString::to_string),
                probe_names: vec![probe_name.to_string()],
            },
        );
    }
}

fn pick_winner(
    order: &[String],
    buckets: &HashMap<String, VoteBucket>,
    required_count: usize,
) -> VerdictAgreement {
    let mut best: Option<&VoteBucket> = None;
    for key in order {
        if let Some(bucket) = buckets.get(key) {
            if best.is_none_or(|b| bucket.count > b.count) {
                best = Some(bucket);
            }
        }
    }
    match best {
        Some(winner) if winner.count >= required_count => VerdictAgreement {
            has_agreement: true,
            agreement_count: winner.count,
            agreed_criteria_id: winner.criteria_id.clone(),
            agreed_root_cause: winner.root_cause.clone(),
            agreed_probe_names: winner.probe_names.clone(),
        },
        Some(winner) => VerdictAgreement {
            has_agreement: false,
            agreement_count: winner.count,
            agreed_criteria_id: None,
            agreed_root_cause: None,
            agreed_probe_names: Vec::new(),
        },
        None => VerdictAgreement {
            has_agreement: required_count == 0,
            agreement_count: 0,
            agreed_criteria_id: None,
            agreed_root_cause: None,
            agreed_probe_names: Vec::new(),
        },
    }
}

/// Input parameters for [`check_probe_agreement`].
#[derive(Debug)]
pub struct ProbeAgreementInput<'a> {
    pub monitor_id: Uuid,
    pub monitor_type: &'a str,
    pub minimum_probe_agreement: Option<i32>,
    pub step: &'a Map<String, Value>,
    pub reporting_probe_id: Uuid,
    pub current_verdict: &'a StepVerdict,
    pub assigned_probes: &'a [AssignedProbeRow],
    pub now: DateTime<Utc>,
    /// Optional full async evaluation context (`series_reader`, `criteria_in_effect`,
    /// `receiving_coverage`, `monitor_steps`, etc.) used when re-evaluating peer probes'
    /// `lastMonitoringLog` entries (`MonitorResource.ts:4910-4922`).
    pub async_ctx: Option<AsyncJudgeContext<'a>>,
}

/// Evaluates multi-probe agreement across `input.assigned_probes` for `input.step`, reusing
/// cached compact verdicts in `verdict_store` (Valkey) whenever safe and falling back to
/// judging peer probes' `lastMonitoringLog[step_id]` rows from PostgreSQL.
pub async fn check_probe_agreement(
    input: &ProbeAgreementInput<'_>,
    verdict_store: Option<&dyn ProbeVerdictStore>,
) -> ProbeAgreementResult {
    let ProbeAgreementInput {
        monitor_id,
        monitor_type,
        minimum_probe_agreement,
        step,
        reporting_probe_id,
        current_verdict,
        assigned_probes,
        now,
        async_ctx,
    } = *input;
    let step_id = stored_id(step.get("id")).unwrap_or_else(|| "default".to_string());
    let active_probes: Vec<&AssignedProbeRow> =
        assigned_probes.iter().filter(|p| p.is_active()).collect();

    let current_criteria_id = current_verdict
        .first_met
        .as_ref()
        .filter(|m| !m.criteria_id.is_empty())
        .map(|m| m.criteria_id.clone());
    let current_root_cause = current_verdict
        .first_met
        .as_ref()
        .map(|m| m.root_cause.clone());
    let current_status_id = current_verdict
        .status_met
        .as_ref()
        .filter(|m| !m.criteria_id.is_empty())
        .map(|m| m.criteria_id.clone());
    let current_status_root_cause = current_verdict
        .status_met
        .as_ref()
        .map(|m| m.root_cause.clone());

    if active_probes.is_empty() {
        return ProbeAgreementResult {
            has_agreement: true,
            agreement_count: 0,
            required_count: 0,
            total_active_probes: 0,
            agreed_criteria_id: current_criteria_id,
            agreed_root_cause: current_root_cause,
            agreed_probe_names: Vec::new(),
            status_agreement: VerdictAgreement {
                has_agreement: true,
                agreement_count: 0,
                agreed_criteria_id: current_status_id,
                agreed_root_cause: current_status_root_cause,
                agreed_probe_names: Vec::new(),
            },
        };
    }

    let required_count =
        required_probe_agreement_count(minimum_probe_agreement, active_probes.len());
    let monitor_id_str = monitor_id.to_string();
    let can_reuse = verdict_store.is_some() && can_reuse_compact_verdict(step);
    let criteria_hash = can_reuse.then(|| criteria_hash_of_step(step));

    let cached_peers: HashMap<String, CompactProbeVerdict> =
        if let (Some(store), Some(hash)) = (verdict_store, criteria_hash.as_deref()) {
            let peer_ids: Vec<String> = active_probes
                .iter()
                .filter(|p| p.probe_id != reporting_probe_id)
                .map(|p| p.probe_id.to_string())
                .collect();
            store
                .get_verdicts(&monitor_id_str, &step_id, &peer_ids, hash)
                .await
        } else {
            HashMap::new()
        };

    let mut criteria_order = Vec::new();
    let mut criteria_buckets = HashMap::new();
    let mut status_order = Vec::new();
    let mut status_buckets = HashMap::new();
    let mut verdicts_to_cache = Vec::new();

    for probe in &active_probes {
        let probe_id_lower = probe.probe_id.to_string().to_ascii_lowercase();
        let is_current = probe.probe_id == reporting_probe_id;

        let (cid, rc, scid, src) = if is_current {
            if let Some(ref hash) = criteria_hash {
                let checked_before = probe.last_checked_at(&step_id);
                verdicts_to_cache.push(CompactProbeVerdict {
                    probe_id: probe_id_lower,
                    monitor_id: monitor_id_str.to_ascii_lowercase(),
                    step_id: step_id.clone(),
                    criteria_hash: hash.clone(),
                    has_result: true,
                    criteria_met_id: current_criteria_id.clone(),
                    status_criteria_id: current_status_id.clone(),
                    root_cause: current_root_cause.clone(),
                    status_root_cause: current_status_root_cause.clone(),
                    checked_at: checked_before.unwrap_or(now).max(now).timestamp_millis(),
                });
            }
            (
                current_criteria_id.clone(),
                current_root_cause.clone(),
                current_status_id.clone(),
                current_status_root_cause.clone(),
            )
        } else {
            // Use cached verdict if present and not strictly older than the DB log's monitoredAt.
            let saved_at = probe.last_checked_at(&step_id);
            let cached = cached_peers.get(&probe_id_lower).filter(|cached| {
                saved_at.is_none_or(|saved_at| saved_at.timestamp_millis() <= cached.checked_at)
            });

            if let Some(cv) = cached {
                if !cv.has_result {
                    continue;
                }
                (
                    cv.criteria_met_id.clone(),
                    cv.root_cause.clone(),
                    cv.status_criteria_id.clone(),
                    cv.status_root_cause.clone(),
                )
            } else if let Some(peer_response) = probe.last_result(&step_id) {
                let empty_steps = Value::Null;
                let peer_ctx = match async_ctx {
                    Some(mut base) => {
                        base.probe_id = Some(probe.probe_id);
                        base
                    }
                    None => AsyncJudgeContext {
                        monitor: JudgedMonitor { monitor_type, now },
                        project_id: Uuid::nil(),
                        monitor_id,
                        probe_id: Some(probe.probe_id),
                        monitoring_interval: None,
                        monitor_steps: &empty_steps,
                        keep_response_content: false,
                        series_reader: None,
                        criteria_in_effect: None,
                        receiving_coverage: None,
                    },
                };
                let Ok((peer_verdict, _)) =
                    judge_step_async_read_only(&peer_ctx, step, peer_response).await
                else {
                    continue;
                };
                let p_cid = peer_verdict
                    .first_met
                    .as_ref()
                    .filter(|m| !m.criteria_id.is_empty())
                    .map(|m| m.criteria_id.clone());
                let p_rc = peer_verdict
                    .first_met
                    .as_ref()
                    .map(|m| m.root_cause.clone());
                let p_scid = peer_verdict
                    .status_met
                    .as_ref()
                    .filter(|m| !m.criteria_id.is_empty())
                    .map(|m| m.criteria_id.clone());
                let p_src = peer_verdict
                    .status_met
                    .as_ref()
                    .map(|m| m.root_cause.clone());

                if let Some(ref hash) = criteria_hash {
                    verdicts_to_cache.push(CompactProbeVerdict {
                        probe_id: probe_id_lower,
                        monitor_id: monitor_id_str.to_ascii_lowercase(),
                        step_id: step_id.clone(),
                        criteria_hash: hash.clone(),
                        has_result: true,
                        criteria_met_id: p_cid.clone(),
                        status_criteria_id: p_scid.clone(),
                        root_cause: p_rc.clone(),
                        status_root_cause: p_src.clone(),
                        checked_at: now.timestamp_millis(),
                    });
                }
                (p_cid, p_rc, p_scid, p_src)
            } else {
                // Peer probe has not reported a check for this step yet.
                continue;
            }
        };

        record_vote(
            &mut criteria_order,
            &mut criteria_buckets,
            cid.as_deref(),
            rc.as_deref(),
            &probe.probe_name,
        );
        record_vote(
            &mut status_order,
            &mut status_buckets,
            scid.as_deref(),
            src.as_deref(),
            &probe.probe_name,
        );
    }

    if let Some(store) = verdict_store {
        if !verdicts_to_cache.is_empty() {
            store.set_verdicts(&verdicts_to_cache).await;
        }
    }

    let winning = pick_winner(&criteria_order, &criteria_buckets, required_count);
    let winning_status = pick_winner(&status_order, &status_buckets, required_count);

    ProbeAgreementResult {
        has_agreement: winning.has_agreement,
        agreement_count: winning.agreement_count,
        required_count,
        total_active_probes: active_probes.len(),
        agreed_criteria_id: winning.agreed_criteria_id,
        agreed_root_cause: winning.agreed_root_cause,
        agreed_probe_names: winning.agreed_probe_names,
        status_agreement: winning_status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::criteria::MetCriteria;
    use serde_json::json;

    /// The probes of a monitor that is checked once an hour do so at its own minute (#14333), here
    /// the fortieth. Were a result due on the hour, the probe that is first would find the other
    /// one late each time, and decide alone.
    #[test]
    fn a_probe_is_late_by_the_monitors_own_minute() -> Result<(), chrono::ParseError> {
        let (berlin, paris) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let monitor = (Uuid::from_u128(40), Some("0 * * * *"));
        let row = |probe_id: Uuid, checked_at: &str| AssignedProbeRow {
            probe_id,
            probe_name: "Probe".to_string(),
            is_enabled: true,
            connection_status: Some("connected".to_string()),
            last_monitoring_log: Some(json!({ "step": { "monitoredAt": checked_at } })),
            assigned_at: None,
        };
        let at = |time: &str| time.parse::<DateTime<Utc>>();
        for (berlin_checked_at, now, left_out) in [
            // Berlin is the first to check at minute 40, seconds before Paris.
            ("2026-01-05T10:40:12Z", "2026-01-05T11:40:03Z", 0),
            // Paris did not check any more, and Berlin found that something is wrong.
            ("2026-01-05T11:40:03Z", "2026-01-05T11:54:59Z", 0),
            ("2026-01-05T11:40:03Z", "2026-01-05T11:55:00Z", 1),
        ] {
            let mut probes = vec![
                row(berlin, berlin_checked_at),
                row(paris, "2026-01-05T10:40:09Z"),
            ];
            let due = last_due(&probes, "step", monitor);
            let checked_at = at(berlin_checked_at)?;
            let next = at("2026-01-05T11:40:00Z")?;
            let after_that = at("2026-01-05T12:40:00Z")?;
            assert_eq!(due, Some(if checked_at < next { next } else { after_that }));
            let now = at(now)?;
            let late = take_out_late(&mut probes, berlin, "step", monitor, Duration::ZERO, now);
            assert_eq!(
                (late.len(), probes.len()),
                (left_out, 2 - left_out),
                "{now}"
            );
        }
        Ok(())
    }

    #[test]
    fn pick_winner_with_no_buckets_respects_required_count() {
        let empty_buckets: HashMap<String, VoteBucket> = HashMap::new();
        let zero = pick_winner(&[], &empty_buckets, 0);
        assert!(zero.has_agreement);
        assert_eq!(zero.agreement_count, 0);
        assert!(zero.agreed_criteria_id.is_none());

        let need_one = pick_winner(&[], &empty_buckets, 1);
        assert!(!need_one.has_agreement);
        assert_eq!(need_one.agreement_count, 0);
    }

    /// Issue #21672: `minimumProbeAgreement` of 0 or a negative number matches Node's
    /// `getProbeAgreementRequiredCount` (no multi-probe quorum required; one probe is enough)
    /// instead of requiring all active probes to agree.
    #[test]
    fn required_probe_agreement_count_matches_node_for_zero_and_negative_values() {
        assert_eq!(required_probe_agreement_count(Some(0), 3), 0);
        assert_eq!(required_probe_agreement_count(Some(-1), 3), 0);
        assert_eq!(required_probe_agreement_count(Some(i32::MIN), 3), 0);
        assert_eq!(required_probe_agreement_count(Some(1), 3), 1);
        assert_eq!(required_probe_agreement_count(Some(2), 3), 2);
        assert_eq!(required_probe_agreement_count(Some(5), 3), 3);
        assert_eq!(required_probe_agreement_count(None, 3), 3);
        assert_eq!(required_probe_agreement_count(Some(0), 0), 0);
    }

    #[tokio::test]
    async fn zero_and_negative_minimum_probe_agreement_do_not_require_all_probes() {
        let monitor_id = Uuid::new_v4();
        let p1 = Uuid::new_v4();
        let p2 = Uuid::new_v4();
        let p3 = Uuid::new_v4();
        let now = Utc::now();
        let step_val = serde_json::json!({
            "id": "step-1",
            "monitorCriteria": {
                "_type": "MonitorCriteria",
                "value": {
                    "monitorCriteriaInstanceArray": [
                        {
                            "_type": "MonitorCriteriaInstance",
                            "value": {
                                "id": "c-down",
                                "name": "Offline",
                                "filterCondition": "All",
                                "changeMonitorStatus": true,
                                "monitorStatusId": "st-down",
                                "filters": [{ "checkOn": "Is Online", "filterType": "False" }]
                            }
                        },
                        {
                            "_type": "MonitorCriteriaInstance",
                            "value": {
                                "id": "c-up",
                                "name": "Operational",
                                "filterCondition": "All",
                                "changeMonitorStatus": true,
                                "monitorStatusId": "st-up",
                                "filters": [{ "checkOn": "Is Online", "filterType": "True" }]
                            }
                        }
                    ]
                }
            }
        });
        let step = step_val.as_object().cloned().unwrap_or_default();
        let down_verdict = StepVerdict {
            first_met: Some(MetCriteria {
                criteria_id: "c-down".to_string(),
                criteria: Map::new(),
                root_cause: "offline".to_string(),
            }),
            status_met: Some(MetCriteria {
                criteria_id: "c-down".to_string(),
                criteria: Map::new(),
                root_cause: "offline".to_string(),
            }),
            ..StepVerdict::default()
        };

        // 3 connected probes; only probe 1 has reported down so far.
        let one_reported = vec![
            AssignedProbeRow {
                probe_id: p1,
                probe_name: "P1".to_string(),
                is_enabled: true,
                connection_status: Some("connected".to_string()),
                last_monitoring_log: None,
                assigned_at: None,
            },
            AssignedProbeRow {
                probe_id: p2,
                probe_name: "P2".to_string(),
                is_enabled: true,
                connection_status: Some("connected".to_string()),
                last_monitoring_log: None,
                assigned_at: None,
            },
            AssignedProbeRow {
                probe_id: p3,
                probe_name: "P3".to_string(),
                is_enabled: true,
                connection_status: Some("connected".to_string()),
                last_monitoring_log: None,
                assigned_at: None,
            },
        ];

        for min in [Some(0), Some(-1)] {
            let res = check_probe_agreement(
                &ProbeAgreementInput {
                    monitor_id,
                    monitor_type: "Website",
                    minimum_probe_agreement: min,
                    step: &step,
                    reporting_probe_id: p1,
                    current_verdict: &down_verdict,
                    assigned_probes: &one_reported,
                    now,
                    async_ctx: None,
                },
                None,
            )
            .await;
            assert!(res.has_agreement, "min={min:?}");
            assert_eq!(res.required_count, 0, "min={min:?}");
            assert_eq!(
                res.agreed_criteria_id.as_deref(),
                Some("c-down"),
                "min={min:?}"
            );
        }

        // 2 probes report down, 1 reports up: `Some(0)` and `Some(-1)` agree on down, while
        // `None` (all 3 must agree) does not reach agreement.
        let two_down_one_up = vec![
            AssignedProbeRow {
                probe_id: p1,
                probe_name: "P1".to_string(),
                is_enabled: true,
                connection_status: Some("connected".to_string()),
                last_monitoring_log: None,
                assigned_at: None,
            },
            AssignedProbeRow {
                probe_id: p2,
                probe_name: "P2".to_string(),
                is_enabled: true,
                connection_status: Some("connected".to_string()),
                last_monitoring_log: Some(serde_json::json!({
                    "step-1": { "isOnline": false }
                })),
                assigned_at: None,
            },
            AssignedProbeRow {
                probe_id: p3,
                probe_name: "P3".to_string(),
                is_enabled: true,
                connection_status: Some("connected".to_string()),
                last_monitoring_log: Some(serde_json::json!({
                    "step-1": { "isOnline": true }
                })),
                assigned_at: None,
            },
        ];

        for min in [Some(0), Some(-1)] {
            let res = check_probe_agreement(
                &ProbeAgreementInput {
                    monitor_id,
                    monitor_type: "Website",
                    minimum_probe_agreement: min,
                    step: &step,
                    reporting_probe_id: p1,
                    current_verdict: &down_verdict,
                    assigned_probes: &two_down_one_up,
                    now,
                    async_ctx: None,
                },
                None,
            )
            .await;
            assert!(res.has_agreement, "min={min:?}");
            assert_eq!(
                res.agreed_criteria_id.as_deref(),
                Some("c-down"),
                "min={min:?}"
            );
        }

        let all_required = check_probe_agreement(
            &ProbeAgreementInput {
                monitor_id,
                monitor_type: "Website",
                minimum_probe_agreement: None,
                step: &step,
                reporting_probe_id: p1,
                current_verdict: &down_verdict,
                assigned_probes: &two_down_one_up,
                now,
                async_ctx: None,
            },
            None,
        )
        .await;
        assert!(!all_required.has_agreement);
        assert_eq!(all_required.required_count, 3);
    }
}
