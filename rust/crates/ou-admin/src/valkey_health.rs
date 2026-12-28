//! Valkey's health, as OneUptime Health judges it (#14399): the check
//! `valkey-health`, read from its `INFO` and judged as Node's
//! `evaluateOneValkeySnapshot` and `valkeyRestartFinding` did:
//!
//! - how full its memory is - from where telemetry is refused, something to
//!   fix - or that nothing limits it;
//! - a policy that evicts keys, and the keys it evicted lately;
//! - the connections it refused lately, and the saves to disk that failed;
//! - that it restarted in the last day, and whether it came back empty.
//!
//! The server keeps its background jobs in PostgreSQL, so what a full, an
//! evicting or a restarted Valkey loses is said of what it does hold: locks,
//! counts and caches. It reads no queue Valkey of its own.
//!
//! Evictions and refused connections are counted over the last half hour, so
//! a finding clears once they stop. Valkey counts them since it started:
//! each check leaves a reading of its counters in Valkey itself, and
//! measures from the oldest within the window (Node's `ValkeyCounters.ts`).

use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use ou_cache::{CacheBackend as _, CacheError, ValkeyCacheBackend};
use ou_config::setup::InstallKind;
use serde::{Deserialize, Serialize};

use crate::health_catalogue::{
    catalogue, finding, format_bytes, length_of_time, FindingBuilder, HealthFinding,
};
use crate::instance_capacity::{VALKEY_MEMORY_FIX_PERCENT, VALKEY_MEMORY_NEAR_LIMIT_PERCENT};
use crate::receiving_history::ReceivingHistory;
use crate::status_health::InstallationHealthLevel;

/// The check's `InstallationHealthCheck`.
pub const VALKEY_HEALTH_CHECK: &str = "valkey-health";

/// The findings the check can find, by kind.
pub const VALKEY_HEALTH_FINDINGS: [&str; 6] = [
    "valkey-memory",
    "valkey-eviction-policy",
    "valkey-evictions",
    "valkey-rejected-connections",
    "valkey-persistence-failed",
    "valkey-restarted",
];

/// From where telemetry is refused, unless
/// `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` says otherwise
/// (`DEFAULT_VALKEY_MEMORY_LIMIT_PERCENT` of the processes that take it in).
pub const DEFAULT_TELEMETRY_REFUSED_FROM_PERCENT: u64 = 85;

/// `VALKEY_REJECTED_CONNECTIONS_FIX_COUNT`.
const REJECTED_CONNECTIONS_FIX_COUNT: u64 = 100;
/// How far back "lately" reaches (`VALKEY_COUNTER_WINDOW_SECONDS`), the
/// uptime under which the counters since it started are recent
/// (`VALKEY_COUNTER_RECENT_UPTIME_SECONDS`), and the least time between two
/// readings kept (`VALKEY_COUNTER_READING_SPACING_SECONDS`).
const WINDOW_SECONDS: u64 = 30 * 60;
const RECENT_UPTIME_SECONDS: u64 = 60 * 60;
const READING_SPACING_SECONDS: u64 = 60;
const MAX_READINGS: usize = (WINDOW_SECONDS / READING_SPACING_SECONDS) as usize + 1;
/// Where a Valkey keeps the readings of its own counters, and how long
/// (`VALKEY_COUNTER_HISTORY_KEY`, `VALKEY_COUNTER_HISTORY_TTL_SECONDS`).
pub const COUNTER_READINGS_KEY: &str = "oneuptime-health:valkey-counter-readings";
const COUNTER_READINGS_TTL: std::time::Duration =
    std::time::Duration::from_secs(2 * WINDOW_SECONDS);
/// How long a restart is told (`VALKEY_RESTART_TOLD_FOR_SECONDS`), and how
/// long before it the receiving record must begin to tell it from a first
/// start (`VALKEY_RESTART_RECORD_MARGIN_MS`).
const RESTART_TOLD_FOR_SECONDS: u64 = 24 * 60 * 60;
const RESTART_RECORD_MARGIN: Duration = Duration::minutes(5);

/// What the check reads of a Valkey's `INFO` (`RedisInfoSnapshot`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ValkeyInfo {
    /// `run_id`: another one is a restart.
    pub run_id: String,
    /// `uptime_in_seconds`.
    pub uptime_seconds: Option<u64>,
    /// `used_memory`.
    pub used_memory: Option<u64>,
    /// `maxmemory`: 0 is none.
    pub max_memory: Option<u64>,
    /// `maxmemory_policy`.
    pub max_memory_policy: String,
    /// `evicted_keys`, since it started.
    pub evicted_keys: Option<u64>,
    /// `rejected_connections`, since it started.
    pub rejected_connections: Option<u64>,
    /// `rdb_last_bgsave_status`.
    pub rdb_last_save: String,
    /// `aof_enabled`: whether it keeps an append-only file.
    pub is_aof_enabled: Option<bool>,
    /// `aof_last_write_status` and `aof_last_bgrewrite_status`.
    pub aof_last_write: String,
    pub aof_last_rewrite: String,
    /// `valkey_version`, the release it runs: none from a Redis in its place.
    pub valkey_version: Option<String>,
}

impl ValkeyInfo {
    /// Reads the answer to `INFO`.
    pub fn parse(info: &str) -> Self {
        let fields: HashMap<&str, &str> = info
            .lines()
            .filter(|line| !line.starts_with('#'))
            .filter_map(|line| line.trim_end().split_once(':'))
            .collect();
        let text = |name: &str| fields.get(name).copied().unwrap_or_default().to_string();
        let count = |name: &str| fields.get(name).and_then(|value| value.parse().ok());
        Self {
            run_id: text("run_id"),
            uptime_seconds: count("uptime_in_seconds").filter(|uptime| *uptime > 0),
            used_memory: count("used_memory"),
            max_memory: count("maxmemory"),
            max_memory_policy: text("maxmemory_policy"),
            evicted_keys: count("evicted_keys"),
            rejected_connections: count("rejected_connections"),
            rdb_last_save: text("rdb_last_bgsave_status"),
            is_aof_enabled: fields.get("aof_enabled").map(|value| *value == "1"),
            aof_last_write: text("aof_last_write_status"),
            aof_last_rewrite: text("aof_last_bgrewrite_status"),
            valkey_version: crate::datastore_versions::valkey_version_of(info),
        }
    }
}

/// One reading of a Valkey's counters, at its uptime then
/// (`ValkeyCounterReading`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CounterReading {
    uptime_in_seconds: u64,
    evicted_keys: u64,
    rejected_connections: u64,
}

/// The readings kept of one run of a Valkey, oldest first
/// (`ValkeyCounterHistory`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CounterReadings {
    run_id: String,
    readings: Vec<CounterReading>,
}

/// What the counters grew by over the last `seconds` (`ValkeyCounterWindow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CounterWindow {
    /// How far back the oldest reading reaches.
    pub seconds: u64,
    /// Keys evicted since.
    pub evicted_keys: u64,
    /// Connections refused since.
    pub rejected_connections: u64,
}

/// The window `now` closes over `kept`, and the readings to keep from now on
/// (`ValkeyCountersUtil.advance`): none of another run, or of counters that
/// went back, and one a minute at most.
fn advance(
    kept: Option<CounterReadings>,
    run_id: &str,
    now: CounterReading,
) -> (Option<CounterWindow>, CounterReadings) {
    let mut readings = kept
        .filter(|kept| {
            kept.run_id == run_id
                && kept.readings.iter().all(|reading| {
                    reading.uptime_in_seconds <= now.uptime_in_seconds
                        && reading.evicted_keys <= now.evicted_keys
                        && reading.rejected_connections <= now.rejected_connections
                })
        })
        .map(|kept| kept.readings)
        .unwrap_or_default();
    readings.retain(|reading| now.uptime_in_seconds - reading.uptime_in_seconds <= WINDOW_SECONDS);
    let window = readings.first().map(|oldest| CounterWindow {
        seconds: now.uptime_in_seconds - oldest.uptime_in_seconds,
        evicted_keys: now.evicted_keys - oldest.evicted_keys,
        rejected_connections: now.rejected_connections - oldest.rejected_connections,
    });
    if readings.last().is_none_or(|newest| {
        now.uptime_in_seconds - newest.uptime_in_seconds >= READING_SPACING_SECONDS
    }) {
        readings.push(now);
    }
    let older = readings.len().saturating_sub(MAX_READINGS);
    readings.drain(..older);
    (
        window,
        CounterReadings {
            run_id: run_id.to_string(),
            readings,
        },
    )
}

/// Reads Valkey's `INFO`, and what its counters grew by lately: a window that
/// cannot be read leaves them judged by its uptime (`addValkeyCounterWindow`).
pub async fn read_valkey_health(
    valkey: &ValkeyCacheBackend,
    readings_key: &str,
) -> Result<(ValkeyInfo, Option<CounterWindow>), CacheError> {
    let info = ValkeyInfo::parse(&valkey.info().await?);
    let Some(uptime_in_seconds) = info.uptime_seconds else {
        return Ok((info, None));
    };
    let Ok(kept) = valkey.get(readings_key).await else {
        return Ok((info, None));
    };
    let (window, readings) = advance(
        kept.and_then(|raw| serde_json::from_str(&raw).ok()),
        &info.run_id,
        CounterReading {
            uptime_in_seconds,
            evicted_keys: info.evicted_keys.unwrap_or(0),
            rejected_connections: info.rejected_connections.unwrap_or(0),
        },
    );
    if let Ok(readings) = serde_json::to_string(&readings) {
        // A full Valkey refuses the write: the window read stands.
        if let Err(err) = valkey
            .set(readings_key, readings, COUNTER_READINGS_TTL)
            .await
        {
            tracing::debug!(error = %err, "Valkey did not keep the readings of its counters.");
        }
    }
    Ok((info, window))
}

/// A count told as recent: how many, over how many seconds, and how many since
/// Valkey started (`ValkeyRecentCount`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RecentCount {
    count: u64,
    seconds: Option<u64>,
    total: u64,
}

/// `total` as a recent count (`ValkeyCountersUtil.getRecent`): all of it while
/// Valkey has run for no longer than the window, what the window counted, or,
/// with no window, all of it while it started within the hour.
fn recent(
    total: Option<u64>,
    in_window: Option<(u64, u64)>,
    uptime: Option<u64>,
) -> Option<RecentCount> {
    let total = total?;
    let counted = |count: u64, seconds: Option<u64>| {
        Some(RecentCount {
            count: count.min(total),
            seconds,
            total,
        })
    };
    match (uptime, in_window) {
        (Some(uptime), _) if uptime <= WINDOW_SECONDS => counted(total, Some(uptime)),
        (_, Some((count, seconds))) => counted(count, Some(seconds)),
        (None, None) => counted(total, None),
        (Some(uptime), None) if uptime < RECENT_UPTIME_SECONDS => counted(total, Some(uptime)),
        (Some(_), None) => None,
    }
}

/// A recent count in a few words, for an outage notification's reason
/// (`ValkeyCountersUtil.describe`): "1240 keys were evicted in the last 30
/// minutes", or "42 keys have been evicted" with no window to say.
fn describe_recent(counted: RecentCount, things: &str, happened: &str) -> String {
    match counted.seconds {
        None => format!("{} {things} have been {happened}", counted.count),
        Some(seconds) => {
            let minutes = (seconds / 60).max(1);
            let plural = if minutes == 1 { "" } else { "s" };
            format!(
                "{} {things} were {happened} in the last {minutes} minute{plural}",
                counted.count
            )
        }
    }
}

/// Where Valkey stands for the Outage Notifications' `valkeyPressure`
/// (`ServerAlertValkeySignal`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValkeyPressure {
    /// Under pressure.
    pub is_failing: bool,
    /// Why, in a few words, while it is: "memory is at 91% of its limit".
    pub reason: Option<String>,
    /// It is its memory, not its eviction policy or the keys it evicts.
    pub is_of_memory: bool,
}

/// `ServerAlertsUtil.evaluateValkeyPressure` of the one Valkey (#12768,
/// #12769): under pressure with an eviction policy other than noeviction,
/// with memory where OneUptime Health calls it something to fix - or from
/// where telemetry is refused (`telemetry_refused_from`, 0 for never), when
/// lower - or with keys evicted lately, not since it started. Working again
/// only once its memory is below the near-limit line; none in between - what
/// was last told stands - so a Valkey that hovers at the line is told of
/// once. This release keeps its jobs in PostgreSQL: there is no queue Valkey
/// of its own to read.
pub fn valkey_pressure(
    info: &ValkeyInfo,
    window: Option<CounterWindow>,
    telemetry_refused_from: u64,
) -> Option<ValkeyPressure> {
    let failing = |reason: String, is_of_memory: bool| {
        Some(ValkeyPressure {
            is_failing: true,
            reason: Some(reason),
            is_of_memory,
        })
    };
    let policy = info.max_memory_policy.trim();
    if !policy.is_empty()
        && !policy.eq_ignore_ascii_case("unknown")
        && !policy.eq_ignore_ascii_case("noeviction")
    {
        return failing(
            format!("maxmemory-policy is {policy}, not noeviction"),
            false,
        );
    }
    let used = info.used_memory.unwrap_or(0);
    let max = info.max_memory.unwrap_or(0);
    let percent = (max > 0).then_some(used as f64 / max as f64 * 100.0);
    if let Some(percent) = percent {
        let is_refusing = telemetry_refused_from > 0 && percent >= telemetry_refused_from as f64;
        if is_refusing || percent >= VALKEY_MEMORY_FIX_PERCENT {
            let reason = format!("memory is at {}% of its limit", percent.round());
            return failing(reason, true);
        }
    }
    let is_near_limit = percent.is_some_and(|percent| percent >= VALKEY_MEMORY_NEAR_LIMIT_PERCENT);
    let evicted = recent(
        info.evicted_keys,
        window.map(|window| (window.evicted_keys, window.seconds)),
        info.uptime_seconds.filter(|uptime| *uptime > 0),
    );
    if let Some(evicted) = evicted.filter(|evicted| evicted.count > 0) {
        return failing(describe_recent(evicted, "keys", "evicted"), false);
    }
    (!is_near_limit).then_some(ValkeyPressure {
        is_failing: false,
        reason: None,
        is_of_memory: false,
    })
}

/// Whether a status of a save says that it failed.
fn is_failed(status: &str) -> bool {
    let status = status.trim().to_lowercase();
    !status.is_empty() && status != "ok" && status != "unknown"
}

/// How the one Valkey is named in a finding.
const INSTANCE: &str = "Valkey";

fn of_valkey(id: &str, is_fix: bool, install_kind: InstallKind) -> FindingBuilder {
    finding(
        id,
        if is_fix {
            InstallationHealthLevel::Fix
        } else {
            InstallationHealthLevel::Warn
        },
        install_kind,
    )
    .value("instance", INSTANCE)
    .admin_path(catalogue().admin_path("redis"))
}

/// A finding of a count, over its window with its total since Valkey started
/// (`sentence`), or in its catalogue's words of the total alone.
fn counted(built: FindingBuilder, counted: RecentCount, sentence: &str) -> FindingBuilder {
    let built = built.value("count", counted.count.to_string());
    match counted.seconds {
        None => built,
        Some(seconds) => built
            .words(catalogue().sentence(sentence))
            .value("total", counted.total.to_string())
            // Whole minutes, hours or days, and at least a minute.
            .plural("window", length_of_time((seconds as f64).max(60.0))),
    }
}

/// Every finding of Valkey's health. `telemetry_refused_from` is the share of
/// its memory from which OneUptime refuses telemetry
/// (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`; 0 turns it off), and
/// `receiving` what tells a restart from a first start: OneUptime was running
/// before it.
pub fn valkey_health_findings(
    info: &ValkeyInfo,
    window: Option<CounterWindow>,
    telemetry_refused_from: u64,
    receiving: Option<&ReceivingHistory>,
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let mut findings: Vec<FindingBuilder> = Vec::new();
    let policy = info.max_memory_policy.trim();
    if !policy.is_empty()
        && !policy.eq_ignore_ascii_case("unknown")
        && !policy.eq_ignore_ascii_case("noeviction")
    {
        findings
            .push(of_valkey("valkey-eviction-policy", true, install_kind).value("policy", policy));
    }
    findings.extend(memory_finding(info, telemetry_refused_from, install_kind));
    let in_window = |of: fn(&CounterWindow) -> u64| window.map(|w| (of(&w), w.seconds));
    let evicted = recent(
        info.evicted_keys,
        in_window(|window| window.evicted_keys),
        info.uptime_seconds,
    );
    if let Some(evicted) = evicted.filter(|evicted| evicted.count > 0) {
        findings.push(counted(
            of_valkey("valkey-evictions", true, install_kind),
            evicted,
            "valkeyEvictedLately",
        ));
    }
    let refused = recent(
        info.rejected_connections,
        in_window(|window| window.rejected_connections),
        info.uptime_seconds,
    );
    if let Some(refused) = refused.filter(|refused| refused.count > 0) {
        findings.push(counted(
            of_valkey(
                "valkey-rejected-connections",
                refused.count >= REJECTED_CONNECTIONS_FIX_COUNT,
                install_kind,
            ),
            refused,
            "valkeyRefusedLately",
        ));
    }
    if is_failed(&info.rdb_last_save)
        || (info.is_aof_enabled != Some(false)
            && (is_failed(&info.aof_last_write) || is_failed(&info.aof_last_rewrite)))
    {
        findings.push(of_valkey("valkey-persistence-failed", true, install_kind));
    }
    findings.extend(receiving.and_then(|receiving| restart_finding(info, receiving, install_kind)));
    findings.into_iter().map(FindingBuilder::build).collect()
}

/// How full its memory is, or that nothing limits it.
fn memory_finding(
    info: &ValkeyInfo,
    telemetry_refused_from: u64,
    install_kind: InstallKind,
) -> Option<FindingBuilder> {
    let used = info.used_memory?;
    let max = info.max_memory?;
    let catalogue = catalogue();
    let of_memory = |is_fix: bool| {
        of_valkey("valkey-memory", is_fix, install_kind)
            .value("used", format_bytes(used))
            // Where its limits, trend and setting are, on every edition.
            .admin_path(catalogue.admin_path("capacity"))
    };
    if max == 0 {
        return (used > 0).then(|| {
            of_memory(false)
                .words(catalogue.sentence("valkeyNoMemoryLimit"))
                .fix(&catalogue.install_words("valkeyNoMemoryLimit", install_kind))
        });
    }
    let percent = used as f64 / max as f64 * 100.0;
    let is_refusing = telemetry_refused_from > 0 && percent >= telemetry_refused_from as f64;
    let is_fix = is_refusing || percent >= VALKEY_MEMORY_FIX_PERCENT;
    if !is_fix && percent < VALKEY_MEMORY_NEAR_LIMIT_PERCENT {
        return None;
    }
    let mut built = of_memory(is_fix)
        .value("percent", format!("{}", percent.round()))
        .value("max", format_bytes(max));
    if is_refusing {
        built = built
            .words(catalogue.sentence("valkeyMemoryRefusingTelemetry"))
            .value("limit", telemetry_refused_from.to_string());
    }
    Some(built)
}

/// That it restarted in the last day (`valkeyRestartFinding`), told from a
/// first start by the receiving record, which begins before it: worth a look
/// either way, as a restart no one made has a reason.
fn restart_finding(
    info: &ValkeyInfo,
    receiving: &ReceivingHistory,
    install_kind: InstallKind,
) -> Option<FindingBuilder> {
    let uptime = info
        .uptime_seconds
        .filter(|uptime| *uptime < RESTART_TOLD_FOR_SECONDS)?;
    let restarted_at: DateTime<Utc> =
        receiving.read_at - Duration::seconds(i64::try_from(uptime).ok()?);
    let recorded_from = receiving.record_starts_at?;
    if recorded_from > receiving.starts_at && recorded_from > restarted_at - RESTART_RECORD_MARGIN {
        return None;
    }
    let mut built =
        of_valkey("valkey-restarted", false, install_kind).time("restartedAt", restarted_at);
    if info.is_aof_enabled == Some(true) {
        let catalogue = catalogue();
        built = built
            .words(catalogue.sentence("valkeyRestartedKept"))
            .fix(catalogue.sentence("valkeyRestartedKeptFix"));
    }
    Some(built)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIND: InstallKind = InstallKind::DockerCompose;
    const GIGABYTE: u64 = 1_000_000_000;

    fn healthy() -> ValkeyInfo {
        ValkeyInfo {
            run_id: "a".to_string(),
            uptime_seconds: Some(10 * 24 * 3600),
            used_memory: Some(GIGABYTE / 2),
            max_memory: Some(GIGABYTE),
            max_memory_policy: "noeviction".to_string(),
            evicted_keys: Some(0),
            rejected_connections: Some(0),
            rdb_last_save: "ok".to_string(),
            is_aof_enabled: Some(false),
            ..ValkeyInfo::default()
        }
    }

    fn receiving(recorded_for: Option<Duration>) -> ReceivingHistory {
        let read_at = DateTime::from_timestamp(1_797_500_000, 0).unwrap_or_default();
        ReceivingHistory {
            read_at,
            starts_at: read_at - Duration::days(1),
            days: 1,
            record_starts_at: recorded_for.map(|lasted| read_at - lasted),
            outages: Vec::new(),
            losses: Vec::new(),
        }
    }

    fn found(info: &ValkeyInfo, window: Option<CounterWindow>) -> Vec<HealthFinding> {
        let findings = valkey_health_findings(info, window, 85, None, KIND);
        for finding in &findings {
            for text in [
                Some(finding.sentence.as_str()),
                finding.fix_sentence.as_deref(),
            ] {
                assert!(
                    text.is_some_and(|text| !text.is_empty() && !text.contains("{{")),
                    "{finding:?}"
                );
            }
        }
        findings
    }

    #[test]
    fn info_is_read_as_valkey_writes_it() {
        let info = ValkeyInfo::parse(
            "# Server\r\nvalkey_version:9.0.0\r\nrun_id:abc\r\nuptime_in_seconds:120\r\n\r\n# Memory\r\nused_memory:1048576\r\nmaxmemory:0\r\nmaxmemory_policy:noeviction\r\n# Stats\r\nevicted_keys:3\r\nrejected_connections:4\r\n# Persistence\r\nrdb_last_bgsave_status:ok\r\naof_enabled:1\r\naof_last_write_status:err\r\n",
        );
        assert_eq!(info.run_id, "abc");
        assert_eq!(info.uptime_seconds, Some(120));
        assert_eq!(
            (info.used_memory, info.max_memory),
            (Some(1_048_576), Some(0))
        );
        assert_eq!(info.is_aof_enabled, Some(true));
        assert_eq!(info.aof_last_write, "err");
        assert_eq!(ValkeyInfo::parse(""), ValkeyInfo::default());
    }

    #[test]
    fn its_memory_is_judged_by_its_limit_and_by_where_telemetry_is_refused() {
        assert!(found(&healthy(), None).is_empty());
        let at = |percent: u64| ValkeyInfo {
            used_memory: Some(GIGABYTE / 100 * percent),
            ..healthy()
        };
        let warn = found(&at(70), None);
        assert_eq!(warn[0].id, "valkey-memory");
        assert_eq!(warn[0].level, InstallationHealthLevel::Warn);
        assert!(warn[0].sentence.contains("70% of its memory limit"));
        assert_eq!(
            warn[0].admin_path.as_deref(),
            Some("/admin/health/capacity")
        );
        let refusing = found(&at(86), None);
        assert_eq!(refusing[0].level, InstallationHealthLevel::Fix);
        assert!(refusing[0].sentence.contains("refuses telemetry from 85%"));
        // The refusal turned off: full is still something to fix.
        let full = valkey_health_findings(&at(90), None, 0, None, KIND);
        assert_eq!(full[0].level, InstallationHealthLevel::Fix);
        assert!(!full[0].sentence.contains("refuses telemetry"));

        let unlimited = found(
            &ValkeyInfo {
                max_memory: Some(0),
                ..healthy()
            },
            None,
        );
        assert_eq!(unlimited[0].level, InstallationHealthLevel::Warn);
        assert!(unlimited[0].sentence.contains("has no memory limit"));
        // INFO's memory was not read: nothing is said of it.
        assert!(found(
            &ValkeyInfo {
                used_memory: None,
                max_memory: None,
                ..healthy()
            },
            None
        )
        .is_empty());
    }

    #[test]
    fn what_it_evicts_and_refuses_is_said_while_it_does() {
        let evicting = ValkeyInfo {
            max_memory_policy: "allkeys-lru".to_string(),
            evicted_keys: Some(500),
            rejected_connections: Some(120),
            ..healthy()
        };
        let window = |evicted_keys, rejected_connections| CounterWindow {
            seconds: 1500,
            evicted_keys,
            rejected_connections,
        };
        let both = found(&evicting, Some(window(40, 100)));
        let ids: Vec<&str> = both.iter().map(|finding| finding.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "valkey-eviction-policy",
                "valkey-evictions",
                "valkey-rejected-connections"
            ]
        );
        assert!(both[0].sentence.contains("allkeys-lru"));
        assert!(
            both[1]
                .sentence
                .contains("evicted 40 keys in the last 25 minutes")
                && both[1].sentence.contains("(500 since it started)"),
            "{}",
            both[1].sentence
        );
        assert_eq!(both[2].level, InstallationHealthLevel::Fix);

        // It stopped: the policy alone is left, with no restart of Valkey.
        assert_eq!(found(&evicting, Some(window(0, 0))).len(), 1);
        // No window yet, days after it started: nothing recent is known.
        assert_eq!(found(&evicting, None).len(), 1);
        // Started within the hour, or an INFO with no uptime: all of it is told.
        let young = ValkeyInfo {
            uptime_seconds: Some(2400),
            ..evicting.clone()
        };
        assert!(found(&young, None)[1]
            .sentence
            .contains("500 keys in the last 40 minutes"));
        let ageless = ValkeyInfo {
            uptime_seconds: None,
            rejected_connections: Some(3),
            ..evicting
        };
        let total = found(&ageless, None);
        assert!(total[1].sentence.starts_with("Valkey has evicted 500 keys"));
        assert_eq!(total[2].level, InstallationHealthLevel::Warn);
    }

    #[test]
    fn readings_are_kept_a_minute_apart_and_of_one_run() {
        let at = |uptime_in_seconds, evicted_keys| CounterReading {
            uptime_in_seconds,
            evicted_keys,
            rejected_connections: 0,
        };
        let (window, kept) = advance(None, "a", at(5000, 1));
        assert_eq!(window, None);
        let (window, kept) = advance(Some(kept), "a", at(5030, 4));
        assert_eq!(window.map(|w| (w.seconds, w.evicted_keys)), Some((30, 3)));
        assert_eq!(kept.readings.len(), 1, "half a minute later: not kept");
        let (_, kept) = advance(Some(kept), "a", at(5060, 4));
        assert_eq!(kept.readings.len(), 2);
        // Past the window, the oldest goes.
        let (window, kept) = advance(Some(kept), "a", at(5061 + WINDOW_SECONDS, 9));
        assert_eq!(window, None);
        assert_eq!(kept.readings.len(), 1);
        // Another run, or counters that went back: started over.
        assert_eq!(advance(Some(kept.clone()), "b", at(9000, 9)).0, None);
        assert_eq!(advance(Some(kept), "a", at(9000, 0)).0, None);
        let mut full = CounterReadings {
            run_id: "a".to_string(),
            readings: (0..40).map(|n| at(1000 + n, 0)).collect(),
        };
        full = advance(Some(full), "a", at(1100, 0)).1;
        assert_eq!(full.readings.len(), MAX_READINGS);
    }

    #[test]
    fn a_failed_save_and_a_restart_are_said() {
        for failing in [
            ValkeyInfo {
                rdb_last_save: "err".to_string(),
                ..healthy()
            },
            ValkeyInfo {
                is_aof_enabled: Some(true),
                aof_last_write: "err".to_string(),
                ..healthy()
            },
        ] {
            let findings = found(&failing, None);
            assert_eq!(findings[0].id, "valkey-persistence-failed");
            assert_eq!(findings[0].level, InstallationHealthLevel::Fix);
        }
        // The append-only file is off: its last status says nothing.
        assert!(found(
            &ValkeyInfo {
                aof_last_write: "err".to_string(),
                ..healthy()
            },
            None
        )
        .is_empty());

        let restarted = ValkeyInfo {
            uptime_seconds: Some(1800),
            ..healthy()
        };
        let judge = |info: &ValkeyInfo, recorded_for: Option<Duration>| {
            valkey_health_findings(info, None, 85, Some(&receiving(recorded_for)), KIND)
        };
        let empty = judge(&restarted, Some(Duration::days(1)));
        assert_eq!(empty[0].id, "valkey-restarted");
        assert_eq!(empty[0].level, InstallationHealthLevel::Warn);
        assert!(empty[0].sentence.contains("came back empty"));
        assert!(empty[0].sentence.contains("PostgreSQL"));
        let kept = judge(
            &ValkeyInfo {
                is_aof_enabled: Some(true),
                ..restarted.clone()
            },
            Some(Duration::hours(2)),
        );
        assert!(kept[0].sentence.contains("append-only file"));
        // OneUptime began with it, or no record says when it began.
        assert!(judge(&restarted, Some(Duration::minutes(32))).is_empty());
        assert!(judge(&restarted, None).is_empty());
        assert!(judge(&healthy(), Some(Duration::days(1))).is_empty());
    }

    #[test]
    fn every_finding_it_can_make_is_one_the_catalogue_words() {
        for id in VALKEY_HEALTH_FINDINGS {
            assert!(catalogue().findings.contains_key(id), "{id}");
        }
    }

    #[test]
    fn outage_notifications_judge_valkey_pressure_as_node_did() {
        let reason = |info: &ValkeyInfo, window: Option<CounterWindow>, refused_from: u64| {
            valkey_pressure(info, window, refused_from).and_then(|pressure| pressure.reason)
        };
        assert_eq!(
            valkey_pressure(&healthy(), None, DEFAULT_TELEMETRY_REFUSED_FROM_PERCENT),
            Some(ValkeyPressure {
                is_failing: false,
                reason: None,
                is_of_memory: false,
            })
        );
        // Whether an email about its memory says it too.
        let is_of_memory = |info: &ValkeyInfo, window: Option<CounterWindow>| {
            valkey_pressure(info, window, 0).map(|pressure| pressure.is_of_memory)
        };
        // An eviction policy other than noeviction.
        let lru = ValkeyInfo {
            max_memory_policy: "allkeys-lru".to_string(),
            ..healthy()
        };
        assert_eq!(
            reason(&lru, None, 85).as_deref(),
            Some("maxmemory-policy is allkeys-lru, not noeviction")
        );
        assert_eq!(is_of_memory(&lru, None), Some(false));
        // Memory at the fix line, or from where telemetry is refused when lower.
        let full = ValkeyInfo {
            used_memory: Some(GIGABYTE * 91 / 100),
            ..healthy()
        };
        assert_eq!(
            reason(&full, None, 0).as_deref(),
            Some("memory is at 91% of its limit")
        );
        assert_eq!(is_of_memory(&full, None), Some(true));
        let refusing = ValkeyInfo {
            used_memory: Some(GIGABYTE * 81 / 100),
            ..healthy()
        };
        assert_eq!(
            reason(&refusing, None, 80).as_deref(),
            Some("memory is at 81% of its limit")
        );
        // Between the near-limit line and the fix line, what was last told stands.
        assert_eq!(valkey_pressure(&refusing, None, 0), None);
        // Keys evicted lately, not since it started.
        let evicted = ValkeyInfo {
            evicted_keys: Some(1240),
            ..healthy()
        };
        let lately = CounterWindow {
            seconds: 30 * 60,
            evicted_keys: 12,
            rejected_connections: 0,
        };
        assert_eq!(
            reason(&evicted, Some(lately), 85).as_deref(),
            Some("12 keys were evicted in the last 30 minutes")
        );
        assert_eq!(is_of_memory(&evicted, Some(lately)), Some(false));
        let long_ago = CounterWindow {
            evicted_keys: 0,
            ..lately
        };
        assert_eq!(
            valkey_pressure(&evicted, Some(long_ago), 85).map(|pressure| pressure.is_failing),
            Some(false)
        );
        // No uptime said: every one since it started.
        let no_uptime = ValkeyInfo {
            uptime_seconds: None,
            ..evicted
        };
        assert_eq!(
            reason(&no_uptime, None, 85).as_deref(),
            Some("1240 keys have been evicted")
        );
    }
}
