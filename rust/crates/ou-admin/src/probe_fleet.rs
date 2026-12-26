//! The global probes' copies, as each says how it runs (#14998, the Node
//! release's `probeFleetFindings`): the check `probe-fleet`.
//!
//! Each copy - replica - of a probe reports how it runs as it checks in, and
//! the server keeps each copy's last report for five minutes in its cache
//! (`probe-replica-diagnostics:<probeId>`, `ou_ingest::probe_heartbeat`).
//! OneUptime Health reads those of every connected global probe, as the Node
//! release's `ProbeReplicaDiagnosticsStore.getFleetReplicaDiagnostics` did,
//! judges each copy (`evaluateProbeReplicaDiagnostics`), and says of each
//! probe:
//!
//! - copies that ask for work too often (`probe-inverted-batching`), cannot
//!   ping (`probe-icmp-unavailable`), or whose browser is not ready or short
//!   of shared memory (`probe-playwright-unavailable`): worth a look;
//! - each kind of trouble its copies have - dropped results, synthetic
//!   checks waiting, device polls waiting, stalls - naming them, with the
//!   one setting for that kind as the copy is run
//!   (`probe-replica-degraded-<kind>`): worth a look;
//! - its clock against OneUptime's (`probe-clock-skew`): worth a look past
//!   30 seconds, to fix past five minutes;
//! - the internet access it had and lost (`probe-egress-lost`): to fix;
//! - most of its checks failed while other probes saw the same monitors up
//!   (`probe-disagreement`), from the counts kept by the minute in
//!   `probe-agreement:<probeId>:<minute>`: worth a look. This release does
//!   not count them yet: only what a Node release counted is read.
//!
//! A custom probe belongs to its project: never read here, as Node read
//! global probes alone.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, SecondsFormat, Utc};
use ou_cache::{CacheBackend, CacheStructures};
use ou_config::setup::InstallKind;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::health_catalogue::{catalogue, finding, format_bytes, length_of_time, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// The check (`InstallationHealthCheck.ProbeFleet`).
pub const PROBE_FLEET_CHECK: &str = "probe-fleet";
/// Copies that ask for work too often (`ProbeInvertedBatching`).
pub const PROBE_INVERTED_BATCHING: &str = "probe-inverted-batching";
/// Copies that cannot ping (`ProbeIcmpUnavailable`).
pub const PROBE_ICMP_UNAVAILABLE: &str = "probe-icmp-unavailable";
/// Copies whose browser is not ready (`ProbePlaywrightUnavailable`).
pub const PROBE_PLAYWRIGHT_UNAVAILABLE: &str = "probe-playwright-unavailable";
/// A kind of trouble its copies have (`ProbeReplicaDegraded`).
pub const PROBE_REPLICA_DEGRADED: &str = "probe-replica-degraded";
/// Its clock against OneUptime's (`ProbeClockSkew`).
pub const PROBE_CLOCK_SKEW: &str = "probe-clock-skew";
/// The internet access it had and lost (`ProbeEgressLost`).
pub const PROBE_EGRESS_LOST: &str = "probe-egress-lost";
/// Most of its checks failed while other probes saw them up (`ProbeDisagreement`).
pub const PROBE_DISAGREEMENT: &str = "probe-disagreement";
/// Every finding of the check, as the record of findings keeps them by kind.
pub const PROBE_FLEET_FINDINGS: [&str; 7] = [
    PROBE_INVERTED_BATCHING,
    PROBE_ICMP_UNAVAILABLE,
    PROBE_PLAYWRIGHT_UNAVAILABLE,
    PROBE_REPLICA_DEGRADED,
    PROBE_CLOCK_SKEW,
    PROBE_EGRESS_LOST,
    PROBE_DISAGREEMENT,
];

const DIAGNOSTICS_KEY_PREFIX: &str = "probe-replica-diagnostics:";
const AGREEMENT_KEY_PREFIX: &str = "probe-agreement:";
/// The most global probes read (`MAX_FLEET_PROBES_FOR_DIAGNOSTICS`).
const MAX_FLEET_PROBES: i64 = 200;
/// Probes read at once (`FLEET_READ_BATCH_SIZE`).
const FLEET_READ_BATCH_SIZE: usize = 20;
/// A copy's report is kept this long after OneUptime received it
/// (`PROBE_REPLICA_DIAGNOSTICS_TTL_SECONDS`).
const DIAGNOSTICS_FRESH_MS: i64 = 5 * 60 * 1000;
const MINUTE_MS: i64 = 60 * 1000;

const MAX_ID_LENGTH: usize = 128;
const MAX_HOSTNAME_LENGTH: usize = 255;
const MAX_ERROR_LENGTH: usize = 500;
/// A stall this long or longer is a copy short of CPU
/// (`PROBE_REPLICA_DIAGNOSTICS_HIGH_EVENT_LOOP_DRIFT_MS`).
const HIGH_EVENT_LOOP_DRIFT_MS: u64 = 2000;
/// Less shared memory than this can crash a browser check
/// (`PROBE_REPLICA_DIAGNOSTICS_MIN_DEV_SHM_FREE_BYTES`).
const MIN_DEV_SHM_FREE_BYTES: u64 = 128 * 1024 * 1024;
/// Many workers that each claim a few monitors (`isInvertedMonitorBatching`).
const INVERTED_BATCHING_MIN_WORKERS: u64 = 10;
const INVERTED_BATCHING_MAX_FETCH_LIMIT: u64 = 10;
/// More than any autoscaler of a probe would run (`MAX_AUTOSCALER_REPLICAS`).
const MAX_AUTOSCALER_REPLICAS: f64 = 10000.0;
/// Past this, a probe's clock is worth a look (`PROBE_CLOCK_SKEW_WARN_MS`).
const CLOCK_SKEW_WARN_MS: i64 = 30 * 1000;
/// Past this, something to fix (`PROBE_CLOCK_SKEW_FIX_MS`).
const CLOCK_SKEW_FIX_MS: i64 = 5 * 60 * 1000;
/// No clock is this far off: a value past it is no reading (`MAX_PROBE_CLOCK_SKEW_MS`).
const MAX_CLOCK_SKEW_MS: f64 = 10.0 * 365.0 * 24.0 * 60.0 * 60.0 * 1000.0;
/// No probe holds the results of more monitors than this (`MAX_PROBE_EGRESS_HELD_MONITORS`).
const MAX_HELD_MONITORS: f64 = 1_000_000.0;
/// "{{error}}" of a probe that did not say why it lost its access (`PROBE_EGRESS_UNKNOWN_ERROR`).
const EGRESS_UNKNOWN_ERROR: &str = "no answer";
/// The window a probe's checks are compared in (`PROBE_DISAGREEMENT_WINDOW_MINUTES`).
const DISAGREEMENT_WINDOW_MINUTES: i64 = 10;
/// More than this share of them failed (`PROBE_DISAGREEMENT_MIN_FAILED_SHARE`).
const DISAGREEMENT_MIN_FAILED_SHARE: f64 = 0.8;
/// Across at least this many monitors (`PROBE_DISAGREEMENT_MIN_MONITORS`).
const DISAGREEMENT_MIN_MONITORS: u64 = 10;
/// The longest release a copy's report is read with (`MAX_REPORTED_PROBE_VERSION_LENGTH`).
const MAX_VERSION_LENGTH: usize = 100;
/// The standalone quickstart's probe-1 (`QUICKSTART_PROBE_CONFIG_ENV_PREFIX`).
const QUICKSTART_PROBE_CONFIG_ENV_PREFIX: &str = "GLOBAL_PROBE_1";
/// The most copies a finding names (`PROBE_REPLICA_DEGRADED_NAMED_REPLICAS`).
const NAMED_REPLICAS: usize = 5;
/// How many synthetic checks a probe runs at once while nothing holds it to
/// fewer (`PROBE_SYNTHETIC_CHECKS_AT_ONCE_UNSET`).
const SYNTHETIC_CHECKS_AT_ONCE_UNSET: u64 = 4;

/// Which autoscaler runs a probe the Helm chart runs (`ProbeAutoscaler`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Autoscaler {
    None,
    Keda,
    Hpa,
}

/// How the Helm chart runs a probe, as the probe says itself (`ProbeHelmDeployment`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelmDeployment {
    /// Where its values are: `probes.<name>`.
    pub values_path: String,
    pub autoscaler: Autoscaler,
    /// The most replicas its autoscaler may run; none without one, or unset.
    pub max_replicas: Option<u64>,
}

/// Whether a probe still reaches the internet (`ProbeEgress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Egress {
    pub reachable: bool,
    pub has_reached: bool,
    pub lost_at: Option<DateTime<Utc>>,
    pub error: Option<String>,
    pub holds_results: bool,
    pub held_monitor_count: u64,
    pub checked_at: DateTime<Utc>,
}

/// One copy's report, read strictly (`ProbeReplicaDiagnostics`): what the
/// findings judge of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplicaDiagnostics {
    pub instance_id: String,
    pub hostname: String,
    /// When the probe stamped it, on its own clock.
    pub reported_at: DateTime<Utc>,
    /// When OneUptime received it, on OneUptime's.
    pub received_at: Option<DateTime<Utc>>,
    /// How far the probe's clock was behind OneUptime's: negative when ahead.
    pub clock_skew_ms: Option<i64>,
    pub monitoring_workers: u64,
    pub monitor_fetch_limit: u64,
    pub inverted_batching: bool,
    /// Whose settings in config.env set it, when Docker Compose runs it.
    pub config_env_prefix: Option<String>,
    pub helm_deployment: Option<HelmDeployment>,
    pub monitor_slots_used: u64,
    pub monitor_slots_total: u64,
    pub synthetic_slots_used: u64,
    pub synthetic_slots_total: u64,
    pub synthetic_waiter_count: u64,
    pub synthetic_rejected_count: u64,
    pub device_poll_slots_used: u64,
    pub device_poll_slots_total: u64,
    pub device_poll_saturated: bool,
    pub monitor_batcher_queue_size: u64,
    pub monitor_batcher_dropped_count: u64,
    pub device_batcher_queue_size: u64,
    pub device_batcher_dropped_count: u64,
    pub event_loop_max_drift_ms: u64,
    pub rss_bytes: u64,
    pub heap_used_bytes: u64,
    pub icmp_capable: bool,
    pub icmp_error: Option<String>,
    pub icmp_fallback_active: bool,
    pub playwright_ready: bool,
    pub playwright_error: Option<String>,
    pub dev_shm_free_bytes: Option<u64>,
    pub egress: Option<Egress>,
    /// The release it said it runs (`reportedVersion`).
    pub reported_version: Option<String>,
    /// How long it had run when it reported (`uptimeSeconds`).
    pub uptime_seconds: u64,
}

/// A kind of trouble a copy has (`ProbeReplicaIssueKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum IssueKind {
    InvertedBatching,
    IcmpUnavailable,
    PlaywrightNotReady,
    LowDevShm,
    SyntheticSaturated,
    DevicePollSaturated,
    BatcherDrops,
    HighEventLoopDrift,
}

/// A copy in trouble (`ProbeReplicaIssue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplicaIssue {
    pub kind: IssueKind,
    pub instance_id: String,
    pub hostname: String,
}

/// Most of a probe's checks failed while another probe saw the same
/// monitors up (`ProbeDisagreement`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disagreement {
    pub check_count: u64,
    pub failed_check_count: u64,
    pub monitor_count: u64,
    pub failed_percent: u64,
}

/// One probe and its copies (`ProbeFleetProbeDiagnostics`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetProbe {
    pub probe_id: String,
    pub probe_name: String,
    /// Its copies heard from in the last five minutes, by hostname.
    pub replicas: Vec<ReplicaDiagnostics>,
    /// Each copy's trouble, in the order found.
    pub issues: Vec<ReplicaIssue>,
    pub disagreement: Option<Disagreement>,
}

impl FleetProbe {
    fn count_of(&self, kind: IssueKind) -> usize {
        self.issues
            .iter()
            .filter(|issue| issue.kind == kind)
            .count()
    }
}

fn bounded_text(value: Option<&Value>, max: usize) -> Option<String> {
    let text = value?.as_str()?.trim();
    (!text.is_empty()).then(|| text.chars().take(max).collect())
}

/// A number as JavaScript's `readNonNegativeInteger` reads it: whole and not
/// below zero, else `None`.
fn whole(value: Option<&Value>) -> Option<u64> {
    let number = value?.as_f64()?;
    (number.is_finite() && number >= 0.0).then(|| number.floor() as u64)
}

fn time_of(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str()?.trim();
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

/// JavaScript's `Boolean(value)`.
fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// `readProbeConfigEnvPrefix`: `GLOBAL_PROBE_<n>`, n from 1 to 999, or none.
pub fn config_env_prefix_of(value: Option<&str>) -> Option<String> {
    let text = value?.trim();
    let number = text.strip_prefix("GLOBAL_PROBE_")?;
    let shaped = (1..=3).contains(&number.len())
        && number.chars().all(|c| c.is_ascii_digit())
        && !number.starts_with('0');
    shaped.then(|| text.to_string())
}

/// `readProbeHelmDeployment`: what a probe the chart runs reported, or none
/// for anything the chart would not have.
pub fn helm_deployment_of(value: Option<&Value>) -> Option<HelmDeployment> {
    let record = value?.as_object()?;
    let values_path = record.get("valuesPath").and_then(Value::as_str)?.trim();
    let name = values_path.strip_prefix("probes.")?;
    let shaped = (1..=63).contains(&name.len())
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
    if !shaped {
        return None;
    }
    let autoscaler = match record.get("autoscaler").and_then(Value::as_str)?.trim() {
        "none" => Autoscaler::None,
        "keda" => Autoscaler::Keda,
        "hpa" => Autoscaler::Hpa,
        _ => return None,
    };
    let max_replicas = match autoscaler {
        Autoscaler::None => None,
        _ => {
            let count = match record.get("maxReplicas") {
                Some(Value::String(text)) if !text.trim().is_empty() => {
                    text.trim().parse::<f64>().ok()
                }
                Some(Value::Number(number)) => number.as_f64(),
                _ => None,
            };
            count
                .filter(|count| {
                    count.fract() == 0.0 && *count >= 1.0 && *count <= MAX_AUTOSCALER_REPLICAS
                })
                .map(|count| count as u64)
        }
    };
    Some(HelmDeployment {
        values_path: values_path.to_string(),
        autoscaler,
        max_replicas,
    })
}

/// `ProbeEgressUtil.read`: a copy's internet access as it reported it, or
/// none when it did not report one.
fn egress_of(value: Option<&Value>) -> Option<Egress> {
    let record = value?.as_object()?;
    let reachable = record.get("reachable")?.as_bool()?;
    let has_reached = record.get("hasReached")?.as_bool()?;
    let checked_at = time_of(record.get("checkedAt"))?;
    let held = record
        .get("heldMonitorCount")
        .and_then(Value::as_f64)
        .filter(|held| held.is_finite() && *held > 0.0)
        .map_or(0, |held| held.floor().min(MAX_HELD_MONITORS) as u64);
    Some(Egress {
        reachable,
        has_reached,
        lost_at: time_of(record.get("lostAt")),
        error: bounded_text(record.get("error"), MAX_ERROR_LENGTH),
        holds_results: record.get("holdsResults") == Some(&Value::Bool(true)),
        held_monitor_count: held,
        checked_at,
    })
}

/// `ProbeClockSkewUtil.readSkewMs`: a skew kept with a report, read strictly.
fn skew_of(value: Option<&Value>) -> Option<i64> {
    let skew = value?.as_f64()?;
    (skew.is_finite() && skew.abs() <= MAX_CLOCK_SKEW_MS).then(|| skew.round() as i64)
}

/// `isInvertedMonitorBatching`.
fn is_inverted_batching(workers: u64, fetch_limit: u64) -> bool {
    workers > INVERTED_BATCHING_MIN_WORKERS && fetch_limit < INVERTED_BATCHING_MAX_FETCH_LIMIT
}

/// `parseProbeReplicaDiagnostics`: a copy's report as kept in the cache, read
/// strictly; none when it is no object or names no copy.
pub fn parse_replica(raw: &Value, now: DateTime<Utc>) -> Option<ReplicaDiagnostics> {
    let record: &Map<String, Value> = raw.as_object()?;
    let instance_id = bounded_text(record.get("instanceId"), MAX_ID_LENGTH)?;
    let number = |key: &str| whole(record.get(key)).unwrap_or(0);
    let monitoring_workers = number("monitoringWorkers");
    let monitor_fetch_limit = number("monitorFetchLimit");
    let computed_inverted = is_inverted_batching(monitoring_workers, monitor_fetch_limit);
    let icmp_error = bounded_text(record.get("icmpError"), MAX_ERROR_LENGTH);
    let playwright_error = bounded_text(record.get("playwrightError"), MAX_ERROR_LENGTH);
    let flag = |key: &str| record.get(key).and_then(Value::as_bool);
    Some(ReplicaDiagnostics {
        hostname: bounded_text(record.get("hostname"), MAX_HOSTNAME_LENGTH)
            .unwrap_or_else(|| "unknown".to_string()),
        reported_at: time_of(record.get("reportedAt")).unwrap_or(now),
        received_at: time_of(record.get("receivedAt")),
        clock_skew_ms: skew_of(record.get("clockSkewMs")),
        monitoring_workers,
        monitor_fetch_limit,
        inverted_batching: flag("invertedBatching").unwrap_or(false) || computed_inverted,
        config_env_prefix: config_env_prefix_of(
            record.get("configEnvPrefix").and_then(Value::as_str),
        ),
        helm_deployment: helm_deployment_of(record.get("helmDeployment")),
        monitor_slots_used: number("monitorSlotsUsed"),
        monitor_slots_total: number("monitorSlotsTotal"),
        synthetic_slots_used: number("syntheticSlotsUsed"),
        synthetic_slots_total: number("syntheticSlotsTotal"),
        synthetic_waiter_count: number("syntheticWaiterCount"),
        synthetic_rejected_count: number("syntheticRejectedCount"),
        device_poll_slots_used: number("devicePollSlotsUsed"),
        device_poll_slots_total: number("devicePollSlotsTotal"),
        device_poll_saturated: is_truthy(record.get("devicePollSaturated")),
        monitor_batcher_queue_size: number("monitorBatcherQueueSize"),
        monitor_batcher_dropped_count: number("monitorBatcherDroppedCount"),
        device_batcher_queue_size: number("deviceBatcherQueueSize"),
        device_batcher_dropped_count: number("deviceBatcherDroppedCount"),
        event_loop_max_drift_ms: number("eventLoopMaxDriftMs"),
        rss_bytes: number("rssBytes"),
        heap_used_bytes: number("heapUsedBytes"),
        icmp_capable: flag("icmpCapable").unwrap_or(icmp_error.is_none()),
        icmp_fallback_active: flag("icmpFallbackActive").unwrap_or(false),
        icmp_error,
        playwright_ready: flag("playwrightReady").unwrap_or(playwright_error.is_none()),
        playwright_error,
        dev_shm_free_bytes: match record.get("devShmFreeBytes") {
            None | Some(Value::Null) => None,
            value => whole(value),
        },
        egress: egress_of(record.get("egress")),
        reported_version: bounded_text(record.get("reportedVersion"), MAX_VERSION_LENGTH),
        uptime_seconds: number("uptimeSeconds"),
        instance_id,
    })
}

/// `getReplicaHeardAtMs`: when OneUptime last heard from a copy, on its own
/// clock: when it received its report, else the time the probe stamped.
fn heard_at(replica: &ReplicaDiagnostics) -> DateTime<Utc> {
    replica.received_at.unwrap_or(replica.reported_at)
}

/// A probe's copies' reports as kept in the cache, read: those heard from in
/// the last five minutes, by hostname (`getProbeReplicaDiagnostics`).
pub fn replicas_of(
    entries: &HashMap<String, String>,
    now: DateTime<Utc>,
) -> Vec<ReplicaDiagnostics> {
    let mut replicas: Vec<ReplicaDiagnostics> = entries
        .values()
        .filter_map(|raw| serde_json::from_str::<Value>(raw).ok())
        .filter_map(|raw| parse_replica(&raw, now))
        .filter(|replica| {
            now.signed_duration_since(heard_at(replica))
                .num_milliseconds()
                <= DIAGNOSTICS_FRESH_MS
        })
        .collect();
    replicas.sort_by(|a, b| {
        a.hostname
            .cmp(&b.hostname)
            .then_with(|| a.instance_id.cmp(&b.instance_id))
    });
    replicas
}

/// `evaluateProbeReplicaDiagnostics`: each copy's trouble, in the order
/// found, copy by copy.
pub fn evaluate(replicas: &[ReplicaDiagnostics]) -> Vec<ReplicaIssue> {
    let mut issues = Vec::new();
    for replica in replicas {
        let mut record = |kind: IssueKind| {
            issues.push(ReplicaIssue {
                kind,
                instance_id: replica.instance_id.clone(),
                hostname: replica.hostname.clone(),
            });
        };
        if replica.inverted_batching
            || is_inverted_batching(replica.monitoring_workers, replica.monitor_fetch_limit)
        {
            record(IssueKind::InvertedBatching);
        }
        if !replica.icmp_capable || replica.icmp_fallback_active || replica.icmp_error.is_some() {
            record(IssueKind::IcmpUnavailable);
        }
        if !replica.playwright_ready || replica.playwright_error.is_some() {
            record(IssueKind::PlaywrightNotReady);
        }
        if replica
            .dev_shm_free_bytes
            .is_some_and(|free| free < MIN_DEV_SHM_FREE_BYTES)
        {
            record(IssueKind::LowDevShm);
        }
        if replica.synthetic_rejected_count > 0
            || (replica.synthetic_slots_total > 0
                && replica.synthetic_slots_used >= replica.synthetic_slots_total
                && replica.synthetic_waiter_count > 0)
        {
            record(IssueKind::SyntheticSaturated);
        }
        if replica.device_poll_saturated {
            record(IssueKind::DevicePollSaturated);
        }
        if replica.monitor_batcher_dropped_count > 0 || replica.device_batcher_dropped_count > 0 {
            record(IssueKind::BatcherDrops);
        }
        if replica.event_loop_max_drift_ms >= HIGH_EVENT_LOOP_DRIFT_MS {
            record(IssueKind::HighEventLoopDrift);
        }
    }
    issues
}

/// `ProbeDisagreementUtil.getVerdict`: none unless more than four in five of
/// its checks failed, across at least ten monitors.
pub fn disagreement_of(
    check_count: u64,
    failed_check_count: u64,
    monitor_count: u64,
) -> Option<Disagreement> {
    if check_count == 0
        || monitor_count < DISAGREEMENT_MIN_MONITORS
        || failed_check_count as f64 / check_count as f64 <= DISAGREEMENT_MIN_FAILED_SHARE
    {
        return None;
    }
    Some(Disagreement {
        check_count,
        failed_check_count: failed_check_count.min(check_count),
        monitor_count,
        failed_percent: ((failed_check_count as f64 / check_count as f64) * 100.0)
            .floor()
            .min(100.0) as u64,
    })
}

/// The counts of the window's minutes, as kept in
/// `probe-agreement:<probeId>:<minute>`: checks (`c`), failed (`f`), and
/// each monitor failed (`m:<monitorId>`) (`getDisagreement`).
pub fn disagreement_of_minutes(minutes: &[HashMap<String, String>]) -> Option<Disagreement> {
    let count = |text: &str| {
        text.trim()
            .parse::<f64>()
            .ok()
            .filter(|count| count.is_finite() && *count > 0.0)
            .map_or(0, |count| count.floor() as u64)
    };
    let mut checks = 0u64;
    let mut failed = 0u64;
    let mut monitors: HashSet<&str> = HashSet::new();
    for minute in minutes {
        for (field, value) in minute {
            match field.as_str() {
                "c" => checks = checks.saturating_add(count(value)),
                "f" => failed = failed.saturating_add(count(value)),
                monitor if monitor.starts_with("m:") => {
                    monitors.insert(monitor);
                }
                _ => {}
            }
        }
    }
    disagreement_of(checks, failed, monitors.len() as u64)
}

/// One probe's copies' reports, and its checks' counts of the window
/// (`getProbeReplicaDiagnostics`, `getDisagreement`).
async fn read_probe(
    cache: &dyn CacheBackend,
    id: uuid::Uuid,
    name: Option<String>,
    now: DateTime<Utc>,
) -> Result<FleetProbe, String> {
    let probe_id = id.to_string();
    let minute = now.timestamp_millis().div_euclid(MINUTE_MS);
    let minute_keys: Vec<String> = (0..DISAGREEMENT_WINDOW_MINUTES)
        .map(|back| format!("{AGREEMENT_KEY_PREFIX}{probe_id}:{}", minute - back))
        .collect();
    let diagnostics_key = format!("{DIAGNOSTICS_KEY_PREFIX}{probe_id}");
    let (entries, minutes) = tokio::join!(
        cache.hash_entries(&diagnostics_key),
        futures::future::try_join_all(minute_keys.iter().map(|key| cache.hash_entries(key))),
    );
    let replicas = replicas_of(&entries.map_err(|err| err.to_string())?, now);
    let minutes = minutes.map_err(|err| err.to_string())?;
    Ok(FleetProbe {
        probe_name: name
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| probe_id.clone()),
        issues: evaluate(&replicas),
        replicas,
        disagreement: disagreement_of_minutes(&minutes),
        probe_id,
    })
}

/// Reads every connected global probe's copies and counts, so many probes
/// at once (`readProbeFleetDiagnostics`). A read the cache refuses fails the
/// check, where Node's said nothing of that probe.
pub async fn read_probe_fleet(
    pool: &PgPool,
    cache: &dyn CacheBackend,
    now: DateTime<Utc>,
) -> Result<Vec<FleetProbe>, String> {
    let probes: Vec<(uuid::Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "name" FROM "Probe"
           WHERE "deletedAt" IS NULL AND "isGlobalProbe" = TRUE
             AND "connectionStatus" = 'connected'
           ORDER BY "createdAt" ASC
           LIMIT $1"#,
    )
    .bind(MAX_FLEET_PROBES)
    .fetch_all(pool)
    .await
    .map_err(|err| err.to_string())?;
    let mut fleet = Vec::with_capacity(probes.len());
    for chunk in probes.chunks(FLEET_READ_BATCH_SIZE) {
        let read = futures::future::try_join_all(
            chunk
                .iter()
                .map(|(id, name)| read_probe(cache, *id, name.clone(), now)),
        )
        .await?;
        fleet.extend(read);
    }
    Ok(fleet)
}

/// How a copy is run, which names its fix (`ProbeRunBy`): the standalone
/// quickstart's probe-1, Docker Compose's, the chart's, or by hand.
struct RunBy {
    quickstart_prefix: Option<String>,
    prefix: Option<String>,
    helm: Option<HelmDeployment>,
}

/// A fix and the values it is filled with (`ProbeFixWords`).
struct ProbeFix {
    fix: String,
    values: Vec<(&'static str, String)>,
}

fn word(key: &str) -> String {
    catalogue().word(key).to_string()
}

/// `getInvertedBatchingFixOnDeployment`: the settings the copy that asks
/// too often is set by, Compose's or the chart's; none for one run by hand.
fn inverted_batching_fix(
    replica: Option<&ReplicaDiagnostics>,
    install_kind: InstallKind,
) -> Option<ProbeFix> {
    let prefix =
        replica.and_then(|replica| config_env_prefix_of(replica.config_env_prefix.as_deref()));
    let settings = |base: &str, fetch: &str, workers: &str| {
        vec![
            ("fetchLimitSetting", format!("{base}{fetch}")),
            ("workersSetting", format!("{base}{workers}")),
        ]
    };
    if install_kind == InstallKind::DockerComposeQuickstart {
        return prefix
            .filter(|prefix| prefix == QUICKSTART_PROBE_CONFIG_ENV_PREFIX)
            .map(|prefix| ProbeFix {
                fix: word("quickstartProbeMoreFix.invertedBatching"),
                values: settings(&prefix, "_MONITOR_FETCH_LIMIT", "_MONITORING_WORKERS"),
            });
    }
    if let Some(prefix) = prefix {
        return Some(ProbeFix {
            fix: word("composeProbeMoreFix.invertedBatching"),
            values: settings(&prefix, "_MONITOR_FETCH_LIMIT", "_MONITORING_WORKERS"),
        });
    }
    let helm = replica.and_then(|replica| replica.helm_deployment.clone())?;
    Some(ProbeFix {
        fix: word("helmProbeFix.invertedBatching"),
        values: settings(
            &helm.values_path,
            ".monitorFetchLimit",
            ".monitoringWorkers",
        ),
    })
}

/// The kinds of trouble said one finding each, lost results first, with
/// the part of the finding's id each is said by (`PROBE_REPLICA_DEGRADED_ID_PARTS`).
const DEGRADED_KINDS: [(IssueKind, &str); 4] = [
    (IssueKind::BatcherDrops, "dropped-results"),
    (IssueKind::SyntheticSaturated, "synthetic-checks"),
    (IssueKind::DevicePollSaturated, "device-polls"),
    (IssueKind::HighEventLoopDrift, "stalls"),
];

/// "a, b, c", at most [`NAMED_REPLICAS`], then "…" (`nameReplicas`).
fn name_replicas(hostnames: &[&str]) -> String {
    let mut unique: Vec<&str> = Vec::new();
    for hostname in hostnames {
        if !unique.contains(hostname) {
            unique.push(hostname);
        }
    }
    let named = unique
        .iter()
        .take(NAMED_REPLICAS)
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    if unique.len() > NAMED_REPLICAS {
        format!("{named}, …")
    } else {
        named
    }
}

fn synthetic_checks_fix(first: Option<&ReplicaDiagnostics>, run_by: &RunBy) -> ProbeFix {
    if let Some(prefix) = &run_by.quickstart_prefix {
        return ProbeFix {
            fix: word("probeReplicaDegradedFix.quickstartSyntheticChecks"),
            values: vec![(
                "setting",
                format!("{prefix}_SYNTHETIC_MONITOR_MAX_CONCURRENCY"),
            )],
        };
    }
    if let Some(prefix) = &run_by.prefix {
        return ProbeFix {
            fix: word("probeReplicaDegradedFix.composeSyntheticChecks"),
            values: vec![(
                "setting",
                format!("{prefix}_SYNTHETIC_MONITOR_MAX_CONCURRENCY"),
            )],
        };
    }
    if let Some(helm) = &run_by.helm {
        // Fitted to the memory limit of the browser runner in its pod, below what it runs while
        // nothing holds it.
        let is_held_by_memory = first.is_some_and(|replica| {
            replica.synthetic_slots_total > 0
                && replica.synthetic_slots_total < SYNTHETIC_CHECKS_AT_ONCE_UNSET
        });
        return if is_held_by_memory {
            ProbeFix {
                fix: word("probeReplicaDegradedFix.helmSyntheticChecksMemory"),
                values: vec![(
                    "setting",
                    format!("{}.browserRunner.resources.limits.memory", helm.values_path),
                )],
            }
        } else {
            ProbeFix {
                fix: word("probeReplicaDegradedFix.helmSyntheticChecks"),
                values: vec![(
                    "setting",
                    format!("{}.syntheticMonitorMaxConcurrency", helm.values_path),
                )],
            }
        };
    }
    ProbeFix {
        fix: word("probeReplicaDegradedFix.customSyntheticChecks"),
        values: Vec::new(),
    }
}

fn device_polls_fix(run_by: &RunBy) -> ProbeFix {
    if let Some(prefix) = &run_by.quickstart_prefix {
        return ProbeFix {
            fix: word("probeReplicaDegradedFix.quickstartDevicePolls"),
            values: vec![(
                "setting",
                format!("{prefix}_NETWORK_DEVICE_POLL_CONCURRENCY"),
            )],
        };
    }
    if let Some(prefix) = &run_by.prefix {
        return ProbeFix {
            fix: word("probeReplicaDegradedFix.composeDevicePolls"),
            values: vec![(
                "setting",
                format!("{prefix}_NETWORK_DEVICE_POLL_CONCURRENCY"),
            )],
        };
    }
    if let Some(helm) = &run_by.helm {
        return ProbeFix {
            fix: word("helmProbeFix.devicePolls"),
            values: vec![(
                "setting",
                format!("{}.networkDevicePollConcurrency", helm.values_path),
            )],
        };
    }
    ProbeFix {
        fix: word("customProbeFix.devicePolls"),
        values: Vec::new(),
    }
}

fn stalls_fix(run_by: &RunBy) -> ProbeFix {
    if let Some(prefix) = &run_by.quickstart_prefix {
        return ProbeFix {
            fix: word("probeReplicaDegradedFix.quickstartStalls"),
            values: vec![("setting", format!("{prefix}_MONITORING_WORKERS"))],
        };
    }
    if let Some(prefix) = &run_by.prefix {
        return ProbeFix {
            fix: word("probeReplicaDegradedFix.composeStalls"),
            values: vec![("setting", format!("{prefix}_MONITORING_WORKERS"))],
        };
    }
    if let Some(helm) = &run_by.helm {
        return ProbeFix {
            fix: word("probeReplicaDegradedFix.helmStalls"),
            values: vec![(
                "setting",
                format!("{}.resources.requests.cpu", helm.values_path),
            )],
        };
    }
    ProbeFix {
        fix: word("probeReplicaDegradedFix.customStalls"),
        values: Vec::new(),
    }
}

/// `getProbeReplicaDegradedFindings`: one finding for each kind of trouble
/// any of a probe's copies has, naming them, with the one setting for that
/// kind as the first of them is run.
fn degraded_findings(probe: &FleetProbe, install_kind: InstallKind) -> Vec<HealthFinding> {
    let catalogue = catalogue();
    let mut findings = Vec::new();
    for (kind, id_part) in DEGRADED_KINDS {
        let issues: Vec<&ReplicaIssue> = probe
            .issues
            .iter()
            .filter(|issue| issue.kind == kind)
            .collect();
        if issues.is_empty() {
            continue;
        }
        let affected: Vec<&ReplicaDiagnostics> = probe
            .replicas
            .iter()
            .filter(|replica| {
                issues
                    .iter()
                    .any(|issue| issue.instance_id == replica.instance_id)
            })
            .collect();
        // The copies it was found on; every copy when none is among them.
        let named: Vec<&ReplicaDiagnostics> = if affected.is_empty() {
            probe.replicas.iter().collect()
        } else {
            affected
        };
        let hostnames: Vec<&str> = issues.iter().map(|issue| issue.hostname.as_str()).collect();
        let first = named.first().copied();
        let prefix =
            first.and_then(|replica| config_env_prefix_of(replica.config_env_prefix.as_deref()));
        let run_by = if install_kind == InstallKind::DockerComposeQuickstart {
            RunBy {
                quickstart_prefix: prefix
                    .filter(|prefix| prefix == QUICKSTART_PROBE_CONFIG_ENV_PREFIX),
                prefix: None,
                helm: None,
            }
        } else {
            RunBy {
                helm: if prefix.is_some() {
                    None
                } else {
                    first.and_then(|replica| replica.helm_deployment.clone())
                },
                quickstart_prefix: None,
                prefix,
            }
        };
        let replicas = Some(name_replicas(&hostnames))
            .filter(|named| !named.is_empty())
            .unwrap_or_else(|| probe.probe_name.clone());
        let mut built = finding(
            PROBE_REPLICA_DEGRADED,
            InstallationHealthLevel::Warn,
            install_kind,
        )
        .words(&word(&format!("probeReplicaDegradedWords.{id_part}")))
        .value("probe", probe.probe_name.clone())
        .value("replicas", replicas)
        .admin_path(catalogue.admin_path("probes"));
        let fix = match kind {
            IssueKind::BatcherDrops => {
                let dropped: u64 = named
                    .iter()
                    .map(|replica| {
                        replica.monitor_batcher_dropped_count + replica.device_batcher_dropped_count
                    })
                    .sum();
                built = built.plural("results", catalogue.plural("probeDroppedResults", dropped));
                ProbeFix {
                    fix: word("probeReplicaDegradedFix.droppedResults"),
                    values: Vec::new(),
                }
            }
            IssueKind::SyntheticSaturated => synthetic_checks_fix(first, &run_by),
            IssueKind::DevicePollSaturated => device_polls_fix(&run_by),
            _ => {
                let drift_ms = named
                    .iter()
                    .map(|replica| replica.event_loop_max_drift_ms)
                    .max()
                    .unwrap_or(0);
                let seconds = ((drift_ms as f64 / 1000.0).round() as u64).max(1);
                built = built.plural("stall", catalogue.plural("seconds", seconds));
                stalls_fix(&run_by)
            }
        };
        built = built.fix(&fix.fix);
        for (key, value) in fix.values {
            built = built.value(key, value);
        }
        let mut found = built.build();
        found.id = format!("{PROBE_REPLICA_DEGRADED}-{id_part}-{}", probe.probe_id);
        findings.push(found);
    }
    findings
}

/// The copy furthest off OneUptime's clock, past 30 seconds
/// (`ProbeClockSkewUtil.getVerdict`): how far, and whether it is ahead.
fn clock_verdict(replicas: &[ReplicaDiagnostics]) -> Option<(i64, bool)> {
    replicas
        .iter()
        .filter_map(|replica| replica.clock_skew_ms)
        .filter(|skew| skew.abs() > CLOCK_SKEW_WARN_MS)
        .fold(None, |worst: Option<(i64, bool)>, skew| match worst {
            Some((distance, _)) if distance >= skew.abs() => worst,
            _ => Some((skew.abs(), skew < 0)),
        })
}

/// A probe's lost internet access, over its copies (`ProbeEgressLoss`).
struct EgressLoss {
    /// When the first of them lost it.
    lost_at: DateTime<Utc>,
    /// What that copy's last reference site answered.
    error: Option<String>,
    holds_results: bool,
    /// The most monitors one of them held: each holds those it was handed.
    held_monitor_count: u64,
}

/// `ProbeEgressUtil.getLoss`: the internet access a probe's copies had and
/// lost, or none. Never so of a copy that never reached it: air-gapped.
fn egress_loss(replicas: &[ReplicaDiagnostics]) -> Option<EgressLoss> {
    let lost: Vec<(&Egress, DateTime<Utc>)> = replicas
        .iter()
        .filter_map(|replica| replica.egress.as_ref())
        .filter(|egress| egress.has_reached && !egress.reachable)
        .filter_map(|egress| egress.lost_at.map(|lost_at| (egress, lost_at)))
        .collect();
    let held_monitor_count = lost
        .iter()
        .map(|(egress, _)| egress.held_monitor_count)
        .max()?;
    let mut first = lost.first().copied()?;
    for (egress, lost_at) in &lost {
        if *lost_at < first.1 {
            first = (egress, *lost_at);
        }
    }
    Some(EgressLoss {
        lost_at: first.1,
        error: first.0.error.clone(),
        holds_results: first.0.holds_results,
        held_monitor_count,
    })
}

/// What a probe's copies say is wrong (`probeFleetFindings`, for one probe).
pub fn probe_findings(probe: &FleetProbe, install_kind: InstallKind) -> Vec<HealthFinding> {
    let catalogue = catalogue();
    let probes_page = catalogue.admin_path("probes");
    let with_id = |mut found: HealthFinding, id: &str| {
        found.id = format!("{id}-{}", probe.probe_id);
        found
    };
    let mut findings = Vec::new();

    if probe.count_of(IssueKind::InvertedBatching) > 0 {
        let worst = probe
            .replicas
            .iter()
            .find(|replica| replica.inverted_batching);
        let mut built = finding(
            PROBE_INVERTED_BATCHING,
            InstallationHealthLevel::Warn,
            install_kind,
        )
        .value("probe", probe.probe_name.clone())
        .value(
            "workers",
            worst
                .map_or(0, |replica| replica.monitoring_workers)
                .to_string(),
        )
        .value(
            "fetchLimit",
            worst
                .map_or(0, |replica| replica.monitor_fetch_limit)
                .to_string(),
        )
        .admin_path(probes_page);
        if let Some(own) = inverted_batching_fix(worst, install_kind) {
            built = built.fix(&own.fix);
            for (key, value) in own.values {
                built = built.value(key, value);
            }
        }
        findings.push(with_id(built.build(), PROBE_INVERTED_BATCHING));
    }

    if probe.count_of(IssueKind::IcmpUnavailable) > 0 {
        let affected = probe.replicas.iter().find(|replica| {
            !replica.icmp_capable || replica.icmp_fallback_active || replica.icmp_error.is_some()
        });
        let reason = affected
            .and_then(|replica| replica.icmp_error.clone())
            .unwrap_or_else(|| {
                if affected.is_some_and(|replica| replica.icmp_fallback_active) {
                    "native ICMP unavailable; falling back to TCP port 80.".to_string()
                } else {
                    "native ICMP sockets are unavailable.".to_string()
                }
            });
        let built = finding(
            PROBE_ICMP_UNAVAILABLE,
            InstallationHealthLevel::Warn,
            install_kind,
        )
        .value("probe", probe.probe_name.clone())
        .value("reason", reason)
        .admin_path(probes_page)
        .build();
        findings.push(with_id(built, PROBE_ICMP_UNAVAILABLE));
    }

    if probe.count_of(IssueKind::PlaywrightNotReady) > 0 || probe.count_of(IssueKind::LowDevShm) > 0
    {
        let low_shm = |replica: &ReplicaDiagnostics| {
            replica
                .dev_shm_free_bytes
                .filter(|free| *free < MIN_DEV_SHM_FREE_BYTES)
        };
        let affected = probe.replicas.iter().find(|replica| {
            !replica.playwright_ready
                || replica.playwright_error.is_some()
                || low_shm(replica).is_some()
        });
        let reason = affected
            .and_then(|replica| replica.playwright_error.clone())
            .or_else(|| {
                affected
                    .and_then(low_shm)
                    .map(|free| format!("/dev/shm has only {} free.", format_bytes(free)))
            })
            .unwrap_or_else(|| "Playwright Chromium browser runtime is not ready.".to_string());
        let built = finding(
            PROBE_PLAYWRIGHT_UNAVAILABLE,
            InstallationHealthLevel::Warn,
            install_kind,
        )
        .value("probe", probe.probe_name.clone())
        .value("reason", reason)
        .admin_path(probes_page)
        .build();
        findings.push(with_id(built, PROBE_PLAYWRIGHT_UNAVAILABLE));
    }

    findings.extend(degraded_findings(probe, install_kind));

    if let Some((skew_ms, is_ahead)) = clock_verdict(&probe.replicas) {
        let mut built = finding(
            PROBE_CLOCK_SKEW,
            if skew_ms > CLOCK_SKEW_FIX_MS {
                InstallationHealthLevel::Fix
            } else {
                InstallationHealthLevel::Warn
            },
            install_kind,
        )
        .value("probe", probe.probe_name.clone())
        .plural("amount", length_of_time(skew_ms as f64 / 1000.0))
        .admin_path(probes_page);
        if is_ahead {
            built = built.words(&word("probeFleet.clockSkewAhead"));
        }
        findings.push(with_id(built.build(), PROBE_CLOCK_SKEW));
    }

    if let Some(loss) = egress_loss(&probe.replicas) {
        let mut built = finding(
            PROBE_EGRESS_LOST,
            InstallationHealthLevel::Fix,
            install_kind,
        )
        .value("probe", probe.probe_name.clone())
        .value(
            "error",
            loss.error
                .unwrap_or_else(|| EGRESS_UNKNOWN_ERROR.to_string()),
        )
        .time("time", loss.lost_at)
        .admin_path(probes_page);
        built = if loss.holds_results {
            built.plural(
                "monitors",
                catalogue.plural("monitors", loss.held_monitor_count),
            )
        } else {
            built.words(&word("probeFleet.egressLostNotHolding"))
        };
        findings.push(with_id(built.build(), PROBE_EGRESS_LOST));
    }

    if let Some(disagreement) = probe.disagreement {
        let built = finding(
            PROBE_DISAGREEMENT,
            InstallationHealthLevel::Warn,
            install_kind,
        )
        .value("probe", probe.probe_name.clone())
        .value("percent", disagreement.failed_percent.to_string())
        .plural(
            "monitors",
            catalogue.plural("monitors", disagreement.monitor_count),
        )
        .admin_path(probes_page)
        .build();
        findings.push(with_id(built, PROBE_DISAGREEMENT));
    }
    findings
}

/// What every probe's copies say is wrong (`probeFleetFindings`).
pub fn probe_fleet_findings(fleet: &[FleetProbe], install_kind: InstallKind) -> Vec<HealthFinding> {
    fleet
        .iter()
        .flat_map(|probe| probe_findings(probe, install_kind))
        .collect()
}

fn iso_ms(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn autoscaler_str(autoscaler: Autoscaler) -> &'static str {
    match autoscaler {
        Autoscaler::None => "none",
        Autoscaler::Keda => "keda",
        Autoscaler::Hpa => "hpa",
    }
}

fn format_mib(bytes: u64) -> String {
    let mib = ((bytes as f64) / (1024.0 * 1024.0)).round() as u64;
    format!("{mib}\u{00A0}MiB")
}

/// Serializes one replica report into Node's `ProbeReplicaDiagnostics` shape.
fn replica_to_json(replica: &ReplicaDiagnostics) -> Value {
    let mut obj = Map::new();
    obj.insert("instanceId".to_string(), json!(replica.instance_id));
    obj.insert("hostname".to_string(), json!(replica.hostname));
    obj.insert(
        "reportedVersion".to_string(),
        json!(replica.reported_version),
    );
    obj.insert("reportedAt".to_string(), json!(iso_ms(replica.reported_at)));
    if let Some(received_at) = replica.received_at {
        obj.insert("receivedAt".to_string(), json!(iso_ms(received_at)));
    }
    if let Some(skew) = replica.clock_skew_ms {
        obj.insert("clockSkewMs".to_string(), json!(skew));
    }
    obj.insert("uptimeSeconds".to_string(), json!(replica.uptime_seconds));
    obj.insert(
        "monitoringWorkers".to_string(),
        json!(replica.monitoring_workers),
    );
    obj.insert(
        "monitorFetchLimit".to_string(),
        json!(replica.monitor_fetch_limit),
    );
    obj.insert(
        "invertedBatching".to_string(),
        json!(replica.inverted_batching),
    );
    if let Some(ref prefix) = replica.config_env_prefix {
        obj.insert("configEnvPrefix".to_string(), json!(prefix));
    }
    if let Some(ref helm) = replica.helm_deployment {
        obj.insert(
            "helmDeployment".to_string(),
            json!({
                "valuesPath": helm.values_path,
                "autoscaler": autoscaler_str(helm.autoscaler),
                "maxReplicas": helm.max_replicas,
            }),
        );
    }
    obj.insert(
        "monitorSlotsUsed".to_string(),
        json!(replica.monitor_slots_used),
    );
    obj.insert(
        "monitorSlotsTotal".to_string(),
        json!(replica.monitor_slots_total),
    );
    obj.insert(
        "syntheticSlotsUsed".to_string(),
        json!(replica.synthetic_slots_used),
    );
    obj.insert(
        "syntheticSlotsTotal".to_string(),
        json!(replica.synthetic_slots_total),
    );
    obj.insert(
        "syntheticWaiterCount".to_string(),
        json!(replica.synthetic_waiter_count),
    );
    obj.insert(
        "syntheticRejectedCount".to_string(),
        json!(replica.synthetic_rejected_count),
    );
    obj.insert(
        "devicePollSlotsUsed".to_string(),
        json!(replica.device_poll_slots_used),
    );
    obj.insert(
        "devicePollSlotsTotal".to_string(),
        json!(replica.device_poll_slots_total),
    );
    obj.insert(
        "devicePollSaturated".to_string(),
        json!(replica.device_poll_saturated),
    );
    obj.insert(
        "monitorBatcherQueueSize".to_string(),
        json!(replica.monitor_batcher_queue_size),
    );
    obj.insert(
        "monitorBatcherDroppedCount".to_string(),
        json!(replica.monitor_batcher_dropped_count),
    );
    obj.insert(
        "deviceBatcherQueueSize".to_string(),
        json!(replica.device_batcher_queue_size),
    );
    obj.insert(
        "deviceBatcherDroppedCount".to_string(),
        json!(replica.device_batcher_dropped_count),
    );
    obj.insert(
        "eventLoopMaxDriftMs".to_string(),
        json!(replica.event_loop_max_drift_ms),
    );
    obj.insert("rssBytes".to_string(), json!(replica.rss_bytes));
    obj.insert("heapUsedBytes".to_string(), json!(replica.heap_used_bytes));
    obj.insert("icmpCapable".to_string(), json!(replica.icmp_capable));
    obj.insert("icmpError".to_string(), json!(replica.icmp_error));
    obj.insert(
        "icmpFallbackActive".to_string(),
        json!(replica.icmp_fallback_active),
    );
    obj.insert(
        "playwrightReady".to_string(),
        json!(replica.playwright_ready),
    );
    obj.insert(
        "playwrightError".to_string(),
        json!(replica.playwright_error),
    );
    obj.insert(
        "devShmFreeBytes".to_string(),
        json!(replica.dev_shm_free_bytes),
    );
    if let Some(ref egress) = replica.egress {
        obj.insert(
            "egress".to_string(),
            json!({
                "reachable": egress.reachable,
                "hasReached": egress.has_reached,
                "lostAt": egress.lost_at.map(iso_ms),
                "error": egress.error,
                "holdsResults": egress.holds_results,
                "heldMonitorCount": egress.held_monitor_count,
                "checkedAt": iso_ms(egress.checked_at),
            }),
        );
    }
    Value::Object(obj)
}

/// Evaluates `replicas` into Node's `ProbeReplicaEvaluation` JSON shape.
fn evaluate_to_json(replicas: &[ReplicaDiagnostics]) -> (Value, usize, usize, Map<String, Value>) {
    let mut issues = Vec::new();
    let mut counts: std::collections::BTreeMap<&'static str, u64> =
        std::collections::BTreeMap::new();
    let mut unhealthy_ids: HashSet<String> = HashSet::new();

    let mut push_issue = |kind: &'static str,
                          severity: &'static str,
                          replica: &ReplicaDiagnostics,
                          summary: String,
                          recommendation: &'static str| {
        unhealthy_ids.insert(replica.instance_id.clone());
        *counts.entry(kind).or_insert(0) += 1;
        issues.push(json!({
            "kind": kind,
            "severity": severity,
            "instanceId": replica.instance_id,
            "hostname": replica.hostname,
            "summary": summary,
            "recommendation": recommendation,
        }));
    };

    for replica in replicas {
        if replica.inverted_batching
            || is_inverted_batching(replica.monitoring_workers, replica.monitor_fetch_limit)
        {
            push_issue(
                "inverted_batching",
                "warning",
                replica,
                format!(
                    "Replica {} uses inverted monitor batching (PROBE_MONITORING_WORKERS={}, PROBE_MONITOR_FETCH_LIMIT={}), amplifying HTTP and Postgres claim queries.",
                    replica.hostname, replica.monitoring_workers, replica.monitor_fetch_limit
                ),
                "Raise PROBE_MONITOR_FETCH_LIMIT (for example 50) and lower PROBE_MONITORING_WORKERS (for example 5-10) to keep the same throughput with far fewer claim queries.",
            );
        }

        if !replica.icmp_capable || replica.icmp_fallback_active || replica.icmp_error.is_some() {
            let detail = replica
                .icmp_error
                .as_deref()
                .map_or_else(|| ".".to_string(), |err| format!(": {err}"));
            let fallback_note = if replica.icmp_fallback_active {
                " Ping monitors are currently downgraded to TCP port 80 checks."
            } else {
                ""
            };
            push_issue(
                "icmp_unavailable",
                "warning",
                replica,
                format!(
                    "Replica {} cannot run native ICMP ping checks{detail}{fallback_note}",
                    replica.hostname
                ),
                "Grant CAP_NET_RAW (or configure net.ipv4.ping_group_range) and verify iputils-ping and outbound ICMP are allowed on the probe host.",
            );
        }

        if !replica.playwright_ready || replica.playwright_error.is_some() {
            let detail = replica
                .playwright_error
                .as_deref()
                .map_or_else(|| ".".to_string(), |err| format!(": {err}"));
            push_issue(
                "playwright_not_ready",
                "warning",
                replica,
                format!(
                    "Replica {} Playwright browser runtime is not ready{detail}",
                    replica.hostname
                ),
                "Start the oneuptime/browser-runner container beside the probe, and set PROBE_BROWSER_RUNNER_URL on the probe to its address.",
            );
        }

        if let Some(free) = replica
            .dev_shm_free_bytes
            .filter(|free| *free < MIN_DEV_SHM_FREE_BYTES)
        {
            push_issue(
                "low_dev_shm",
                "warning",
                replica,
                format!(
                    "Replica {} has only {} free in /dev/shm (minimum recommended: {}), which can crash Chromium synthetic monitors.",
                    replica.hostname,
                    format_mib(free),
                    format_mib(MIN_DEV_SHM_FREE_BYTES)
                ),
                "Increase /dev/shm to at least 256 MiB (Docker shm_size: 256m or a Kubernetes Memory-backed emptyDir volume on /dev/shm).",
            );
        }

        if replica.synthetic_rejected_count > 0
            || (replica.synthetic_slots_total > 0
                && replica.synthetic_slots_used >= replica.synthetic_slots_total
                && replica.synthetic_waiter_count > 0)
        {
            let severity = if replica.synthetic_rejected_count > 0 {
                "critical"
            } else {
                "warning"
            };
            push_issue(
                "synthetic_saturated",
                severity,
                replica,
                format!(
                    "Replica {} synthetic lane is saturated ({}/{} running, {} waiting, {} rejected).",
                    replica.hostname,
                    replica.synthetic_slots_used,
                    replica.synthetic_slots_total,
                    replica.synthetic_waiter_count,
                    replica.synthetic_rejected_count
                ),
                "Give the probe more memory, or scale probe replicas. A probe without a memory limit can also raise PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY and PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE.",
            );
        }

        if replica.device_poll_saturated {
            push_issue(
                "device_poll_saturated",
                "warning",
                replica,
                format!(
                    "Replica {} network-device poll slots are saturated ({}/{} in use).",
                    replica.hostname, replica.device_poll_slots_used, replica.device_poll_slots_total
                ),
                "Raise PROBE_NETWORK_DEVICE_POLL_CONCURRENCY or add probe replicas to keep network-device polls on schedule.",
            );
        }

        if replica.monitor_batcher_dropped_count > 0 || replica.device_batcher_dropped_count > 0 {
            push_issue(
                "batcher_drops",
                "critical",
                replica,
                format!(
                    "Replica {} dropped ingest reports (monitor drops: {}, queue: {}; device drops: {}, queue: {}).",
                    replica.hostname,
                    replica.monitor_batcher_dropped_count,
                    replica.monitor_batcher_queue_size,
                    replica.device_batcher_dropped_count,
                    replica.device_batcher_queue_size
                ),
                "Check Probe-to-App connectivity, App ingest capacity, and whether the MonitorIngest queue is behind (Admin Dashboard > Health).",
            );
        }

        if replica.event_loop_max_drift_ms >= HIGH_EVENT_LOOP_DRIFT_MS {
            push_issue(
                "high_event_loop_drift",
                "warning",
                replica,
                format!(
                    "Replica {} experienced {}ms max event-loop drift, risking heartbeat and monitor timeouts.",
                    replica.hostname, replica.event_loop_max_drift_ms
                ),
                "Give the probe more CPU headroom or reduce concurrent heavy checks per replica.",
            );
        }
    }

    let replica_count = replicas.len();
    let unhealthy_count = unhealthy_ids.len();
    let healthy_count = replica_count.saturating_sub(unhealthy_count);
    let counts_map: Map<String, Value> = counts
        .into_iter()
        .map(|(k, v)| (k.to_string(), json!(v)))
        .collect();
    let eval = json!({
        "replicaCount": replica_count,
        "healthyReplicaCount": healthy_count,
        "unhealthyReplicaCount": unhealthy_count,
        "issues": issues,
        "issueCountsByKind": counts_map,
    });
    (eval, replica_count, unhealthy_count, counts_map)
}

/// Serializes `fleet` into Node's `ProbeFleetDiagnosticsSummary` JSON shape
/// (`readProbeFleetDiagnostics` / `ProbeReplicaDiagnosticsStore.getFleetReplicaDiagnostics`).
pub fn to_bundle_json(fleet: &[FleetProbe]) -> Value {
    let mut probes_json = Vec::with_capacity(fleet.len());
    let mut total_replica_count: usize = 0;
    let mut total_unhealthy_count: usize = 0;
    let mut total_counts: std::collections::BTreeMap<String, u64> =
        std::collections::BTreeMap::new();

    for probe in fleet {
        let (evaluation, replica_count, unhealthy_count, counts_map) =
            evaluate_to_json(&probe.replicas);
        total_replica_count += replica_count;
        total_unhealthy_count += unhealthy_count;
        for (kind, count) in counts_map {
            if let Some(n) = count.as_u64() {
                *total_counts.entry(kind).or_insert(0) += n;
            }
        }
        let mut entry = Map::new();
        entry.insert("probeId".to_string(), json!(probe.probe_id));
        entry.insert("probeName".to_string(), json!(probe.probe_name));
        entry.insert(
            "replicas".to_string(),
            Value::Array(probe.replicas.iter().map(replica_to_json).collect()),
        );
        entry.insert("evaluation".to_string(), evaluation);
        if let Some(disagreement) = probe.disagreement {
            entry.insert(
                "disagreement".to_string(),
                json!({
                    "checkCount": disagreement.check_count,
                    "failedCheckCount": disagreement.failed_check_count,
                    "monitorCount": disagreement.monitor_count,
                    "failedPercent": disagreement.failed_percent,
                }),
            );
        }
        probes_json.push(Value::Object(entry));
    }

    let issue_counts_by_kind: Map<String, Value> = total_counts
        .into_iter()
        .map(|(k, v)| (k, json!(v)))
        .collect();
    json!({
        "probes": probes_json,
        "totalReplicaCount": total_replica_count,
        "unhealthyReplicaCount": total_unhealthy_count,
        "issueCountsByKind": issue_counts_by_kind,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-04T10:00:00Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    /// A healthy copy's report, as kept in Valkey, with `overrides`.
    fn report(overrides: Value) -> Value {
        let mut report = json!({
            "instanceId": "probe-one-7f9c",
            "hostname": "probe-one-7f9c",
            "reportedVersion": "18.4.0",
            "reportedAt": "2026-12-04T09:59:00.000Z",
            "receivedAt": "2026-12-04T09:59:01.000Z",
            "clockSkewMs": 1000,
            "uptimeSeconds": 3600,
            "monitoringWorkers": 5,
            "monitorFetchLimit": 50,
            "invertedBatching": false,
            "syntheticSlotsUsed": 0,
            "syntheticSlotsTotal": 4,
            "syntheticWaiterCount": 0,
            "syntheticRejectedCount": 0,
            "devicePollSlotsUsed": 0,
            "devicePollSlotsTotal": 25,
            "devicePollSaturated": false,
            "monitorBatcherQueueSize": 0,
            "monitorBatcherDroppedCount": 0,
            "deviceBatcherQueueSize": 0,
            "deviceBatcherDroppedCount": 0,
            "eventLoopMaxDriftMs": 20,
            "icmpCapable": true,
            "icmpError": null,
            "icmpFallbackActive": false,
            "playwrightReady": true,
            "playwrightError": null,
            "devShmFreeBytes": 536870912,
        });
        if let (Some(base), Some(more)) = (report.as_object_mut(), overrides.as_object()) {
            for (key, value) in more {
                base.insert(key.clone(), value.clone());
            }
        }
        report
    }

    fn probe_of(reports: &[Value]) -> FleetProbe {
        let entries: HashMap<String, String> = reports
            .iter()
            .enumerate()
            .map(|(at, report)| (format!("copy-{at}"), report.to_string()))
            .collect();
        let replicas = replicas_of(&entries, now());
        FleetProbe {
            probe_id: "p-1".to_string(),
            probe_name: "US-East".to_string(),
            issues: evaluate(&replicas),
            replicas,
            disagreement: None,
        }
    }

    fn findings_of(reports: &[Value], install_kind: InstallKind) -> Vec<HealthFinding> {
        probe_findings(&probe_of(reports), install_kind)
    }

    fn ids(findings: &[HealthFinding]) -> Vec<&str> {
        findings.iter().map(|found| found.id.as_str()).collect()
    }

    #[test]
    fn a_healthy_probe_has_no_finding() {
        assert!(findings_of(&[report(json!({}))], InstallKind::DockerCompose).is_empty());
        assert!(probe_fleet_findings(&[], InstallKind::Kubernetes).is_empty());
    }

    #[test]
    fn a_report_is_read_strictly_and_only_while_it_is_fresh() -> Result<(), String> {
        assert_eq!(parse_replica(&json!({"hostname": "x"}), now()), None);
        assert_eq!(parse_replica(&json!([1]), now()), None);
        let read = parse_replica(
            &json!({
                "instanceId": "  a  ",
                "monitoringWorkers": 20,
                "monitorFetchLimit": 5,
                "icmpError": "operation not permitted",
                "devShmFreeBytes": -1,
                "devicePollSaturated": "yes",
                "configEnvPrefix": "GLOBAL_PROBE_0",
                "helmDeployment": {"valuesPath": "probes.one", "autoscaler": "keda", "maxReplicas": "8"},
                "clockSkewMs": 1e300,
            }),
            now(),
        );
        let read = read.ok_or("a report that names its copy is read")?;
        assert_eq!(read.instance_id, "a");
        assert_eq!(read.hostname, "unknown");
        assert_eq!(read.reported_at, now());
        // Many workers that each claim a few: inverted, whatever it said.
        assert!(read.inverted_batching);
        assert!(!read.icmp_capable);
        assert_eq!(read.dev_shm_free_bytes, None);
        assert!(read.device_poll_saturated);
        assert_eq!(read.config_env_prefix, None);
        assert_eq!(
            read.helm_deployment,
            Some(HelmDeployment {
                values_path: "probes.one".to_string(),
                autoscaler: Autoscaler::Keda,
                max_replicas: Some(8),
            })
        );
        assert_eq!(read.clock_skew_ms, None);
        assert_eq!(
            config_env_prefix_of(Some(" GLOBAL_PROBE_12 ")),
            Some("GLOBAL_PROBE_12".to_string())
        );
        assert_eq!(config_env_prefix_of(Some("GLOBAL_PROBE_1000")), None);
        assert_eq!(
            helm_deployment_of(Some(
                &json!({"valuesPath": "probes.-x", "autoscaler": "none"})
            )),
            None
        );
        // Heard from more than five minutes ago: gone.
        let stale = report(json!({"receivedAt": "2026-12-04T09:54:59.000Z"}));
        assert!(probe_of(&[stale]).replicas.is_empty());
        Ok(())
    }

    #[test]
    fn each_kind_of_trouble_is_a_finding_of_its_own_lost_results_first() {
        let found = findings_of(
            &[report(json!({
                "monitorBatcherDroppedCount": 12,
                "deviceBatcherDroppedCount": 2,
                "syntheticSlotsUsed": 4,
                "syntheticWaiterCount": 6,
                "devicePollSlotsUsed": 25,
                "devicePollSaturated": true,
                "eventLoopMaxDriftMs": 3400,
                "configEnvPrefix": "GLOBAL_PROBE_2",
            }))],
            InstallKind::DockerCompose,
        );
        assert_eq!(
            ids(&found),
            [
                "probe-replica-degraded-dropped-results-p-1",
                "probe-replica-degraded-synthetic-checks-p-1",
                "probe-replica-degraded-device-polls-p-1",
                "probe-replica-degraded-stalls-p-1",
            ]
        );
        assert!(found
            .iter()
            .all(|found| found.level == InstallationHealthLevel::Warn
                && found.title == "Probe replica health"
                && found.admin_path.as_deref() == Some("/admin/health/probes")));
        assert_eq!(
            found[0].sentence,
            "Probe US-East dropped 14 check results it could not hand to OneUptime, on probe-one-7f9c: their monitors missed those checks."
        );
        assert_eq!(
            found[1].fix_sentence.as_deref(),
            Some("Let it run more synthetic checks at once: raise GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_CONCURRENCY in config.env, then run npm start. Each check takes up to 1.5 GiB of memory, so give the server the memory for them.")
        );
        assert_eq!(
            found[2].fix_sentence.as_deref(),
            Some("Let the probe poll more devices at once, and give it the CPU to match: raise GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY in config.env, then run npm start.")
        );
        assert_eq!(
            found[3].sentence,
            "Probe US-East stalled for up to 3 seconds at a time, on probe-one-7f9c: it is short of CPU, so its checks can time out and their monitors seem down."
        );
        assert_eq!(
            found[3].fix_sentence.as_deref(),
            Some("Give the server more CPU, or have the probe run fewer checks at once: lower GLOBAL_PROBE_2_MONITORING_WORKERS in config.env, then run npm start.")
        );
    }

    #[test]
    fn a_fix_names_the_setting_of_how_the_copy_is_run() {
        let stalls = json!({"eventLoopMaxDriftMs": 2000});
        let helm = json!({"helmDeployment": {"valuesPath": "probes.one", "autoscaler": "none"}});
        let fix_of = |extra: Value, install_kind: InstallKind| {
            let mut overrides = stalls.clone();
            if let (Some(base), Some(more)) = (overrides.as_object_mut(), extra.as_object()) {
                base.extend(more.clone());
            }
            findings_of(&[report(overrides)], install_kind)
                .first()
                .and_then(|found| found.fix_sentence.clone())
        };
        assert_eq!(
            fix_of(helm.clone(), InstallKind::Kubernetes),
            Some("Give the probe more CPU: raise probes.one.resources.requests.cpu in the Helm values, and its CPU limit with it if it has one, then run helm upgrade.".to_string())
        );
        assert_eq!(
            fix_of(json!({}), InstallKind::Kubernetes),
            Some("Give the probe more CPU where it runs, or have it run fewer checks at once: lower PROBE_MONITORING_WORKERS.".to_string())
        );
        // The quickstart's probe-1 names the quickstart's own steps; any other probe is one run by hand.
        assert_eq!(
            fix_of(json!({"configEnvPrefix": "GLOBAL_PROBE_1"}), InstallKind::DockerComposeQuickstart),
            Some("Give the server more CPU, or have the probe run fewer checks at once: lower GLOBAL_PROBE_1_MONITORING_WORKERS in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d.".to_string())
        );
        assert_eq!(
            fix_of(
                json!({"configEnvPrefix": "GLOBAL_PROBE_2"}),
                InstallKind::DockerComposeQuickstart
            ),
            fix_of(json!({}), InstallKind::Kubernetes)
        );
        // A chart's probe held to fewer synthetic checks by its memory: its memory is the setting.
        let synthetic = findings_of(
            &[report(json!({
                "syntheticSlotsUsed": 2,
                "syntheticSlotsTotal": 2,
                "syntheticWaiterCount": 3,
                "helmDeployment": {"valuesPath": "probes.one", "autoscaler": "none"},
            }))],
            InstallKind::Kubernetes,
        );
        assert_eq!(
            synthetic.first().and_then(|found| found.fix_sentence.clone()),
            Some("It runs as many synthetic checks at once as fit its memory limit: raise probes.one.browserRunner.resources.limits.memory in the Helm values, about 1.5 GiB for each more, then run helm upgrade.".to_string())
        );
    }

    #[test]
    fn the_copies_a_kind_is_on_are_named_five_at_most() {
        let reports: Vec<Value> = (1..=7)
            .map(|at| {
                report(json!({
                    "instanceId": format!("copy-{at}"),
                    "hostname": format!("probe-{at}"),
                    "eventLoopMaxDriftMs": 2000 + at * 100,
                }))
            })
            .chain([report(json!({"instanceId": "fine", "hostname": "probe-9"}))])
            .collect();
        let found = findings_of(&reports, InstallKind::Kubernetes);
        assert_eq!(ids(&found), ["probe-replica-degraded-stalls-p-1"]);
        assert_eq!(
            found[0].values.get("replicas").map(String::as_str),
            Some("probe-1, probe-2, probe-3, probe-4, probe-5, …")
        );
        // The longest stall of them, to the second.
        assert_eq!(
            found[0].values.get("stall").map(String::as_str),
            Some("3 seconds")
        );
    }

    #[test]
    fn a_copy_that_asks_too_often_cannot_ping_or_has_no_browser_is_worth_a_look() {
        let found = findings_of(
            &[report(json!({
                "monitoringWorkers": 20,
                "monitorFetchLimit": 5,
                "configEnvPrefix": "GLOBAL_PROBE_3",
                "icmpCapable": false,
                "icmpFallbackActive": true,
                "devShmFreeBytes": 67108864,
            }))],
            InstallKind::DockerCompose,
        );
        assert_eq!(
            ids(&found),
            [
                "probe-inverted-batching-p-1",
                "probe-icmp-unavailable-p-1",
                "probe-playwright-unavailable-p-1",
            ]
        );
        assert_eq!(
            found[0].sentence,
            "Probe US-East runs 20 monitoring workers with a fetch limit of 5, multiplying monitor claim load on PostgreSQL."
        );
        assert_eq!(
            found[0].fix_sentence.as_deref(),
            Some("Raise GLOBAL_PROBE_3_MONITOR_FETCH_LIMIT (for example 50) and lower GLOBAL_PROBE_3_MONITORING_WORKERS in config.env to keep throughput with fewer database queries.")
        );
        assert_eq!(
            found[1].sentence,
            "Probe US-East cannot send native ICMP pings: native ICMP unavailable; falling back to TCP port 80."
        );
        assert_eq!(
            found[2].sentence,
            "Probe US-East cannot reliably run synthetic browser checks: /dev/shm has only 67\u{A0}MB free."
        );
        // Run by hand: the catalogue's own fix.
        let by_hand = findings_of(
            &[report(
                json!({"monitoringWorkers": 20, "monitorFetchLimit": 5}),
            )],
            InstallKind::Kubernetes,
        );
        assert_eq!(
            by_hand[0].fix_sentence.as_deref(),
            Some("Raise PROBE_MONITOR_FETCH_LIMIT (for example 50) and lower PROBE_MONITORING_WORKERS to keep throughput with fewer database queries.")
        );
    }

    #[test]
    fn a_clock_off_by_more_than_30_seconds_is_worth_a_look_and_five_minutes_to_fix() {
        let skewed = |skews: &[i64]| {
            let reports: Vec<Value> = skews
                .iter()
                .enumerate()
                .map(|(at, skew)| {
                    report(json!({"instanceId": format!("c{at}"), "clockSkewMs": skew}))
                })
                .collect();
            findings_of(&reports, InstallKind::Kubernetes)
        };
        assert!(skewed(&[30_000, -30_000]).is_empty());
        let behind = skewed(&[31_000, 2_000]);
        assert_eq!(ids(&behind), ["probe-clock-skew-p-1"]);
        assert_eq!(behind[0].level, InstallationHealthLevel::Warn);
        assert_eq!(
            behind[0].sentence,
            "Probe US-East's clock is 31 seconds behind OneUptime's. One-time codes it makes for monitors that sign in with them can fail, and the times it stamps on its checks are off by as much."
        );
        // The copy furthest off decides, ahead of OneUptime's.
        let ahead = skewed(&[40_000, -400_000]);
        assert_eq!(ahead[0].level, InstallationHealthLevel::Fix);
        assert_eq!(
            ahead[0].sentence,
            "Probe US-East's clock is 6 minutes ahead of OneUptime's. One-time codes it makes for monitors that sign in with them can fail, and the times it stamps on its checks are off by as much."
        );
    }

    #[test]
    fn the_internet_access_a_probe_had_and_lost_is_to_fix() {
        let egress = |lost_at: &str, holds: bool, held: u64| {
            json!({
                "reachable": false,
                "hasReached": true,
                "lostAt": lost_at,
                "error": "getaddrinfo ENOTFOUND www.google.com",
                "holdsResults": holds,
                "heldMonitorCount": held,
                "checkedAt": "2026-12-04T09:58:00.000Z",
            })
        };
        let found = findings_of(
            &[
                report(
                    json!({"instanceId": "a", "egress": egress("2026-12-04T09:40:00.000Z", true, 3)}),
                ),
                report(
                    json!({"instanceId": "b", "egress": egress("2026-12-04T09:30:00.000Z", true, 12)}),
                ),
            ],
            InstallKind::Kubernetes,
        );
        assert_eq!(ids(&found), ["probe-egress-lost-p-1"]);
        assert_eq!(found[0].level, InstallationHealthLevel::Fix);
        assert_eq!(
            found[0].sentence,
            "Probe US-East lost its internet access at 2026-12-04 09:30 UTC (getaddrinfo ENOTFOUND www.google.com). Until it is back, it holds the results of failed checks of public addresses, so their monitors keep their status: 12 monitors so far."
        );
        let not_holding = findings_of(
            &[report(
                json!({"egress": egress("2026-12-04T09:40:00.000Z", false, 0)}),
            )],
            InstallKind::Kubernetes,
        );
        assert_eq!(
            not_holding[0].sentence,
            "Probe US-East lost its internet access at 2026-12-04 09:40 UTC (getaddrinfo ENOTFOUND www.google.com). Its checks of public addresses fail until it is back, and their monitors read as down."
        );
        // Never reached it since it started: taken to be air-gapped.
        let air_gapped = json!({"reachable": false, "hasReached": false, "checkedAt": "2026-12-04T09:58:00.000Z"});
        assert!(findings_of(
            &[report(json!({"egress": air_gapped}))],
            InstallKind::Kubernetes
        )
        .is_empty());
    }

    #[test]
    fn a_probe_failing_what_other_probes_pass_is_named() {
        let minute = |checks: u64, failed: u64, monitors: std::ops::Range<u64>| {
            let mut counts: HashMap<String, String> = HashMap::new();
            counts.insert("c".to_string(), checks.to_string());
            counts.insert("f".to_string(), failed.to_string());
            for monitor in monitors {
                counts.insert(format!("m:{monitor}"), "1".to_string());
            }
            counts
        };
        // 95 of 100 checks, across 12 monitors.
        let found = disagreement_of_minutes(&[minute(60, 57, 0..8), minute(40, 38, 6..12)]);
        assert_eq!(
            found,
            Some(Disagreement {
                check_count: 100,
                failed_check_count: 95,
                monitor_count: 12,
                failed_percent: 95,
            })
        );
        // 80% is not more than four in five; nine monitors are fewer than ten.
        assert_eq!(disagreement_of(100, 80, 12), None);
        assert_eq!(disagreement_of(100, 95, 9), None);
        assert_eq!(disagreement_of(0, 0, 0), None);
        let mut probe = probe_of(&[report(json!({}))]);
        probe.disagreement = found;
        let said = probe_findings(&probe, InstallKind::Kubernetes);
        assert_eq!(ids(&said), ["probe-disagreement-p-1"]);
        assert_eq!(
            said[0].sentence,
            "Probe US-East failed 95% of its checks of 12 monitors in the last 10 minutes while other probes saw the same monitors up."
        );
    }

    #[test]
    fn degraded_and_inverted_batching_fixes_cover_quickstart_compose_helm_and_unknown() {
        assert!(name_replicas(&["r1", "r2", "r3", "r4", "r5", "r6"]).ends_with('…'));

        let mut probe_with_issues = probe_of(&[
            report(json!({
                "instanceId": "inst-1",
                "hostname": "probe-host-1",
                "monitoringWorkers": 20,
                "monitorFetchLimit": 2,
                "invertedBatching": true,
                "icmpCapable": false,
                "icmpFallbackActive": true,
                "icmpError": "EPERM",
                "playwrightReady": false,
                "playwrightError": "missing chromium",
                "devShmFreeBytes": 16 * 1024 * 1024,
                "syntheticSlotsUsed": 2,
                "syntheticSlotsTotal": 2,
                "syntheticWaiterCount": 3,
                "syntheticRejectedCount": 1,
                "devicePollSlotsUsed": 25,
                "devicePollSlotsTotal": 25,
                "devicePollSaturated": true,
                "monitorBatcherDroppedCount": 4,
                "monitorBatcherQueueSize": 10,
                "deviceBatcherDroppedCount": 2,
                "deviceBatcherQueueSize": 5,
                "eventLoopMaxDriftMs": HIGH_EVENT_LOOP_DRIFT_MS + 500,
                "egress": {
                    "reachable": false,
                    "hasReached": true,
                    "lostAt": "2026-12-04T09:50:00.000Z",
                    "error": "ETIMEDOUT",
                    "holdsResults": true,
                    "heldMonitorCount": 7,
                    "checkedAt": "2026-12-04T09:59:00.000Z"
                }
            })),
            report(json!({
                "instanceId": "inst-2",
                "hostname": "probe-host-2",
                "syntheticSlotsUsed": 2,
                "syntheticSlotsTotal": 2,
                "syntheticWaiterCount": 1,
                "syntheticRejectedCount": 0
            })),
        ]);
        probe_with_issues.disagreement = Some(Disagreement {
            check_count: 100,
            failed_check_count: 95,
            monitor_count: 12,
            failed_percent: 95,
        });
        let fleet_json = to_bundle_json(&[probe_with_issues]);
        assert_eq!(fleet_json["totalReplicaCount"], 2);
        assert_eq!(fleet_json["unhealthyReplicaCount"], 2);
        assert!(fleet_json["probes"][0]["evaluation"]["issues"]
            .as_array()
            .is_some_and(|issues| issues.len() >= 9));

        let base_degraded = json!({
            "monitorBatcherDroppedCount": 3,
            "deviceBatcherDroppedCount": 2,
            "syntheticSlotsUsed": 1,
            "syntheticSlotsTotal": 1,
            "syntheticWaiterCount": 2,
            "devicePollSlotsUsed": 25,
            "devicePollSaturated": true,
            "eventLoopMaxDriftMs": 3400,
            "monitoringWorkers": 20,
            "monitorFetchLimit": 2
        });

        for (install_kind, extra) in [
            (
                InstallKind::DockerComposeQuickstart,
                json!({ "configEnvPrefix": QUICKSTART_PROBE_CONFIG_ENV_PREFIX }),
            ),
            (
                InstallKind::DockerCompose,
                json!({ "configEnvPrefix": "GLOBAL_PROBE_1" }),
            ),
            (
                InstallKind::Kubernetes,
                json!({
                    "syntheticSlotsTotal": 1,
                    "helmDeployment": { "valuesPath": "probes.global", "autoscaler": "none" }
                }),
            ),
            (
                InstallKind::Kubernetes,
                json!({
                    "syntheticSlotsTotal": 8,
                    "helmDeployment": { "valuesPath": "probes.global", "autoscaler": "hpa", "maxReplicas": 4 }
                }),
            ),
            (InstallKind::Unknown, json!({})),
        ] {
            let mut body = base_degraded.clone();
            if let (Some(dst), Some(src)) = (body.as_object_mut(), extra.as_object()) {
                for (k, v) in src {
                    dst.insert(k.clone(), v.clone());
                }
            }
            let found = findings_of(&[report(body)], install_kind);
            assert!(found.len() >= 4, "{install_kind:?}: {found:?}");
        }
    }
}
