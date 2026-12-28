//! Keeping a subnet discovery scan honest, as Node's
//! `NetworkDeviceDiscovery:RequeueRecurringScans` job keeps it
//! (`App/FeatureSet/Workers/Jobs/NetworkDeviceDiscovery/RequeueRecurringScans.ts`). Four
//! passes, every minute:
//!
//! 1. A scan In Progress whose probe has said nothing about it for
//!    [`STALE_IN_PROGRESS_HOURS`] - not even progress - lost its probe mid-sweep: it is failed,
//!    saying so, and a recurring one is due again at once.
//! 2. A scan that waits, or is due again, on a probe that OneUptime hosts ends as failed: those
//!    probes run none, and the scan says so.
//! 3. A recurring scan whose next run is due (Completed or Failed, `nextScanAt` passed) is
//!    queued again as a fresh Pending scan, and its probe is told within seconds
//!    ([`crate::probe_pending_work`]).
//! 4. A scan still Pending after [`UNCLAIMED_PENDING_MINUTES`] because no probe took it is
//!    explained: its status message says whether its probe is offline or connected but not
//!    claiming scans (`UnclaimedScanDiagnosis`). It stays Pending, runnable the moment the
//!    probe comes back.

use crate::infra_inventory::is_hosted_probe;
use crate::network_parity::HOSTED_PROBE_RUNS_NO_SCAN;
use crate::probe_pending_work::{self, feature};
use async_trait::async_trait;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_pg::{find_table, InteractionProps};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Node's name of the job.
pub const REQUEUE_RECURRING_SCANS: &str = "NetworkDeviceDiscovery:RequeueRecurringScans";

/// How long a scan may be In Progress and silent before its probe is taken to have died
/// mid-sweep (`STALE_IN_PROGRESS_HOURS`).
pub const STALE_IN_PROGRESS_HOURS: i64 = 2;

/// How long a scan may sit unclaimed before the job says why (`UNCLAIMED_PENDING_MINUTES`).
pub const UNCLAIMED_PENDING_MINUTES: i64 = 15;

/// The claim's status message (`DISCOVERY_SCAN_STARTED_MESSAGE`): until the first report, the
/// hosts on a scan run again are its previous run's.
pub const DISCOVERY_SCAN_STARTED_MESSAGE: &str =
    "Scan started. Waiting for the first progress update.";

/// The shortest wait between two runs of a recurring scan; a shorter one is this one.
pub const MINIMUM_RESCAN_INTERVAL_IN_MINUTES: i64 = 15;

/// The longest probe name a diagnosis quotes (`MAX_PROBE_NAME_LENGTH`), so the sentence fits
/// the 500 characters of `statusMessage` whatever the name.
const MAX_PROBE_NAME_LENGTH: usize = 60;

/// Moment's (and Node's) no-break space, which holds a number to its duration's word
/// (`withDurationWordsHeld`).
const NO_BREAK_SPACE: char = '\u{00A0}';

/// What a scan failed by the first pass says.
pub fn stale_scan_message() -> String {
    format!(
        "The probe reported nothing about this scan for {STALE_IN_PROGRESS_HOURS} hours - not even progress - so it may have gone offline mid-scan. Any hosts below are the ones it had already found and sent."
    )
}

/// How to refer to a scan in a log line (`ScanNameUtil.getScanLabel`): its name and target, or
/// whichever it has.
pub fn scan_label(name: Option<&str>, cidr: Option<&str>) -> String {
    let name = name.map(str::trim).filter(|name| !name.is_empty());
    let target = cidr.map(str::trim).unwrap_or_default();
    match name {
        Some(name) if !target.is_empty() => format!("{name} ({target})"),
        Some(name) => name.to_string(),
        None => target.to_string(),
    }
}

/// Moment's English `fromNow` of `date` seen from `now` ("6 hours ago", "in a minute"), with
/// each number held to its duration's word by a no-break space as Node writes it.
pub fn from_now(date: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let millis = (date - now).num_milliseconds();
    let abs = millis.unsigned_abs() as f64;
    let round = |value: f64| value.round() as i64;
    let seconds = round(abs / 1000.0);
    let minutes = round(abs / 60_000.0);
    let hours = round(abs / 3_600_000.0);
    let days_exact = abs / 86_400_000.0;
    let days = round(days_exact);
    let months_exact = days_exact * 4800.0 / 146_097.0;
    let months = round(months_exact);
    let years = round(months_exact / 12.0);
    let count = |n: i64, unit: &str| format!("{n}{NO_BREAK_SPACE}{unit}");
    // Moment's thresholds: 44 seconds ("ss"), then 45 minutes, 22 hours, 26 days, 11 months.
    let words = if seconds <= 44 {
        "a few seconds".to_string()
    } else if minutes <= 1 {
        "a minute".to_string()
    } else if minutes < 45 {
        count(minutes, "minutes")
    } else if hours <= 1 {
        "an hour".to_string()
    } else if hours < 22 {
        count(hours, "hours")
    } else if days <= 1 {
        "a day".to_string()
    } else if days < 26 {
        count(days, "days")
    } else if months <= 1 {
        "a month".to_string()
    } else if months < 11 {
        count(months, "months")
    } else if years <= 1 {
        "a year".to_string()
    } else {
        count(years, "years")
    };
    if millis > 0 {
        format!("in {words}")
    } else {
        format!("{words} ago")
    }
}

/// What the job knows of the probe an unclaimed scan waits for (`UnclaimedScanProbeState`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnclaimedScanProbeState {
    /// The probe's name, as the operator named it.
    pub probe_name: Option<String>,
    /// Whether the probe is connected (`connectionStatus` is `connected`).
    pub is_probe_connected: bool,
    /// When the probe last authenticated a request; `None` if it never has.
    pub last_alive_at: Option<DateTime<Utc>>,
}

/// Why a scan is still Pending (`buildUnclaimedScanDiagnosis`): a probe that is not connected
/// is an infrastructure problem the operator can fix; one that is connected and still does
/// not claim scans runs no discovery.
pub fn build_unclaimed_scan_diagnosis(
    probe: &UnclaimedScanProbeState,
    now: DateTime<Utc>,
) -> String {
    let probe_label = match probe.probe_name.as_deref().filter(|name| !name.is_empty()) {
        Some(name) => {
            let quoted: String = if name.chars().count() <= MAX_PROBE_NAME_LENGTH {
                name.to_string()
            } else {
                let cut: String = name.chars().take(MAX_PROBE_NAME_LENGTH).collect();
                format!("{cut}…")
            };
            format!("Probe \"{quoted}\"")
        }
        None => "The assigned probe".to_string(),
    };
    if !probe.is_probe_connected {
        let last_seen = match probe.last_alive_at {
            Some(at) => format!("It was last seen {}.", from_now(at, now)),
            None => "It has never connected.".to_string(),
        };
        return format!(
            "Not started yet: {probe_label} is not connected to OneUptime, so it has not picked this scan up. {last_seen} The scan will run on its own as soon as the probe reconnects."
        );
    }
    format!(
        "Not started yet: {probe_label} is connected but has not picked this scan up for over {UNCLAIMED_PENDING_MINUTES} minutes. Check that the probe is running a version that supports network discovery, and that it can reach the probe-ingest endpoint. The scan will run on its own once the probe starts claiming scans again."
    )
}

/// What one run did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RequeueRun {
    /// Scans failed because their probe went silent mid-sweep.
    pub rescued: u64,
    /// Scans failed because their probe is one that OneUptime hosts, which runs none.
    pub without_a_probe: u64,
    /// Recurring scans queued again.
    pub requeued: u64,
    /// Unclaimed scans whose status message now says why.
    pub explained: u64,
}

fn job_error(err: impl std::error::Error + 'static) -> HandlerError {
    HandlerError::caused_by(&err)
}

/// The first pass: scans stranded In Progress by a probe that died mid-sweep, failed.
async fn rescue_silent_scans(deps: &ExecutorDeps, now: DateTime<Utc>) -> Result<u64, HandlerError> {
    let stale_before = now - Duration::hours(STALE_IN_PROGRESS_HOURS);
    let stale = sqlx::query(
        r#"SELECT "_id", "name", "cidr", "statusMessage"
           FROM "NetworkDeviceDiscoveryScan"
           WHERE "deletedAt" IS NULL
             AND "status" = 'In Progress'
             AND "startedAt" < $1
             AND "updatedAt" < $1"#,
    )
    .bind(stale_before)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;
    let message = stale_scan_message();
    let mut rescued = 0;
    for scan in stale {
        let id: Uuid = scan.try_get("_id").map_err(failed)?;
        let status_message: Option<String> = scan.try_get("statusMessage").map_err(failed)?;
        // Until its first report a run again holds its previous run's hosts: retired with it.
        let retire_previous_run = status_message.as_deref() == Some(DISCOVERY_SCAN_STARTED_MESSAGE);
        // Silence is checked again in the write: a report since the read keeps the scan going.
        let written = sqlx::query(
            r#"UPDATE "NetworkDeviceDiscoveryScan"
               SET "status" = 'Failed',
                   "statusMessage" = $2,
                   "completedAt" = $3,
                   "nextScanAt" = $3,
                   "discoveredDevices" = CASE WHEN $4 THEN NULL ELSE "discoveredDevices" END,
                   "scannedHostCount" = CASE WHEN $4 THEN NULL ELSE "scannedHostCount" END,
                   "respondedHostCount" = CASE WHEN $4 THEN NULL ELSE "respondedHostCount" END,
                   "updatedAt" = $3,
                   "version" = "version" + 1
               WHERE "_id" = $1
                 AND "status" = 'In Progress'
                 AND "startedAt" < $5
                 AND "updatedAt" < $5"#,
        )
        .bind(id)
        .bind(&message)
        .bind(now)
        .bind(retire_previous_run)
        .bind(stale_before)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        if written.rows_affected() > 0 {
            rescued += 1;
            let name: Option<String> = scan.try_get("name").map_err(failed)?;
            let cidr: Option<String> = scan.try_get("cidr").map_err(failed)?;
            tracing::warn!(
                "Discovery scan {id} ({}) has been In Progress and silent for over {STALE_IN_PROGRESS_HOURS} hour(s); marking it Failed (probe likely went offline mid-scan).",
                scan_label(name.as_deref(), cidr.as_deref())
            );
        }
    }
    Ok(rescued)
}

/// The second pass: a scan on a probe that OneUptime hosts, where none can be made any more, does
/// not wait there for ever. It keeps the hosts it last found, and a scan that repeats has no next
/// time until somebody picks another probe.
async fn end_scans_on_hosted_probes(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    if !deps.billing_enabled {
        return Ok(0);
    }
    let table = find_table("NetworkDeviceDiscoveryScan").ok_or_else(|| {
        HandlerError::Failed("NetworkDeviceDiscoveryScan is no table of the schema".to_string())
    })?;
    let to_run: Vec<(Uuid, Option<bool>, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT scan."_id", probe."isGlobalProbe", probe."projectId"
           FROM "NetworkDeviceDiscoveryScan" scan
           JOIN "Probe" probe ON probe."_id" = scan."probeId"
           WHERE scan."deletedAt" IS NULL
             AND (scan."status" = 'Pending'
               OR (scan."status" IN ('Completed', 'Failed')
                 AND scan."isRecurring" = TRUE
                 AND scan."nextScanAt" <= $1))"#,
    )
    .bind(now)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;
    let root = InteractionProps::root();
    let mut ended = 0;
    for (id, is_global, project) in to_run {
        if !is_hosted_probe(is_global, project, deps.billing_enabled) {
            continue;
        }
        let ended_at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
        let data = Map::from_iter([
            ("status".to_string(), json!("Failed")),
            (
                "statusMessage".to_string(),
                json!(HOSTED_PROBE_RUNS_NO_SCAN),
            ),
            ("completedAt".to_string(), json!(ended_at)),
            ("nextScanAt".to_string(), Value::Null),
        ]);
        deps.service
            .update_one_by_id(table, id, data, None, &root)
            .await
            .map_err(job_error)?;
        ended += 1;
    }
    Ok(ended)
}

/// The third pass: due recurring scans queued again, and their probes told.
async fn requeue_due_scans(deps: &ExecutorDeps, now: DateTime<Utc>) -> Result<u64, HandlerError> {
    let table = find_table("NetworkDeviceDiscoveryScan").ok_or_else(|| {
        HandlerError::Failed("NetworkDeviceDiscoveryScan is no table of the schema".to_string())
    })?;
    let due = sqlx::query(
        r#"SELECT "_id", "probeId"
           FROM "NetworkDeviceDiscoveryScan"
           WHERE "deletedAt" IS NULL
             AND "isRecurring" = TRUE
             AND "nextScanAt" <= $1
             AND "status" IN ('Completed', 'Failed')"#,
    )
    .bind(now)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;
    let root = InteractionProps::root();
    let mut requeued = 0;
    for scan in &due {
        let id: Uuid = scan.try_get("_id").map_err(failed)?;
        let probe_id: Option<Uuid> = scan.try_get("probeId").map_err(failed)?;
        // A fresh Pending scan: nothing of the last run's state, nor who asked for it.
        let mut data = Map::new();
        for (column, value) in [
            ("status", json!("Pending")),
            ("statusMessage", Value::Null),
            ("startedAt", Value::Null),
            ("completedAt", Value::Null),
            ("nextScanAt", Value::Null),
            ("runRequestedAt", Value::Null),
            ("runRequestedByUserId", Value::Null),
        ] {
            data.insert(column.to_string(), value);
        }
        deps.service
            .update_one_by_id(table, id, data, None, &root)
            .await
            .map_err(job_error)?;
        requeued += 1;
        if let Some(probe_id) = probe_id {
            probe_pending_work::mark_pending(
                deps.cache.as_ref(),
                &probe_id.to_string(),
                feature::DISCOVERY_SCANS,
            )
            .await;
        }
    }
    if requeued > 0 {
        tracing::debug!("Re-queued {requeued} recurring discovery scan(s).");
    }
    Ok(requeued)
}

/// The fourth pass (`explainUnclaimedScans`): a scan no probe has claimed says why.
async fn explain_unclaimed_scans(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let table = find_table("NetworkDeviceDiscoveryScan").ok_or_else(|| {
        HandlerError::Failed("NetworkDeviceDiscoveryScan is no table of the schema".to_string())
    })?;
    let unclaimed = sqlx::query(
        r#"SELECT "_id", "name", "cidr", "probeId", "statusMessage"
           FROM "NetworkDeviceDiscoveryScan"
           WHERE "deletedAt" IS NULL
             AND "status" = 'Pending'
             AND "updatedAt" < $1"#,
    )
    .bind(now - Duration::minutes(UNCLAIMED_PENDING_MINUTES))
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;
    if unclaimed.is_empty() {
        return Ok(0);
    }
    // A probe with a scan in flight may be holding the rest for capacity: not a failure.
    let busy: HashSet<Uuid> = sqlx::query_scalar::<_, Option<Uuid>>(
        r#"SELECT "probeId" FROM "NetworkDeviceDiscoveryScan"
           WHERE "deletedAt" IS NULL AND "status" = 'In Progress'"#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?
    .into_iter()
    .flatten()
    .collect();
    let root = InteractionProps::root();
    let mut probes: HashMap<Uuid, UnclaimedScanProbeState> = HashMap::new();
    let mut explained = 0;
    for scan in &unclaimed {
        let Some(probe_id) = scan.try_get::<Option<Uuid>, _>("probeId").map_err(failed)? else {
            continue;
        };
        if busy.contains(&probe_id) {
            continue;
        }
        if let std::collections::hash_map::Entry::Vacant(slot) = probes.entry(probe_id) {
            let probe = sqlx::query(
                r#"SELECT "name", "connectionStatus", "lastAlive" FROM "Probe"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(probe_id)
            .fetch_optional(&deps.pool)
            .await
            .map_err(failed)?;
            // A probe deleted meanwhile cannot be connected.
            let state = match probe {
                Some(probe) => UnclaimedScanProbeState {
                    probe_name: probe.try_get("name").map_err(failed)?,
                    is_probe_connected: probe
                        .try_get::<Option<String>, _>("connectionStatus")
                        .map_err(failed)?
                        .as_deref()
                        == Some("connected"),
                    last_alive_at: probe.try_get("lastAlive").map_err(failed)?,
                },
                None => UnclaimedScanProbeState {
                    probe_name: None,
                    is_probe_connected: false,
                    last_alive_at: None,
                },
            };
            slot.insert(state);
        }
        let Some(state) = probes.get(&probe_id) else {
            continue;
        };
        let message = build_unclaimed_scan_diagnosis(state, now);
        let current: Option<String> = scan.try_get("statusMessage").map_err(failed)?;
        // Written only when the sentence changes: each write moves the clock the query reads.
        if current.as_deref() == Some(message.as_str()) {
            continue;
        }
        let id: Uuid = scan.try_get("_id").map_err(failed)?;
        let name: Option<String> = scan.try_get("name").map_err(failed)?;
        let cidr: Option<String> = scan.try_get("cidr").map_err(failed)?;
        tracing::warn!(
            "Discovery scan {id} ({}) has been Pending for over {UNCLAIMED_PENDING_MINUTES} minutes with no probe claiming it: {message}",
            scan_label(name.as_deref(), cidr.as_deref())
        );
        let mut data = Map::new();
        data.insert("statusMessage".to_string(), Value::String(message));
        deps.service
            .update_one_by_id(table, id, data, None, &root)
            .await
            .map_err(job_error)?;
        explained += 1;
    }
    Ok(explained)
}

/// One run of the job's four passes, as of `now`.
pub async fn run(deps: &ExecutorDeps, now: DateTime<Utc>) -> Result<RequeueRun, HandlerError> {
    let rescued = rescue_silent_scans(deps, now).await?;
    let without_a_probe = end_scans_on_hosted_probes(deps, now).await?;
    let requeued = requeue_due_scans(deps, now).await?;
    let explained = explain_unclaimed_scans(deps, now).await?;
    Ok(RequeueRun {
        rescued,
        without_a_probe,
        requeued,
        explained,
    })
}

/// Runs [`run`] as the job.
#[derive(Debug)]
struct RequeueRecurringScans {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for RequeueRecurringScans {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let ran = run(&self.deps, Utc::now()).await?;
        Ok(JobExecutionResult {
            records_processed: ran.rescued + ran.without_a_probe + ran.requeued + ran.explained,
            summary: format!(
                "Failed {} silent discovery scan(s) and {} on probes that run none, queued {} recurring scan(s) again and explained {} unclaimed scan(s).",
                ran.rescued, ran.without_a_probe, ran.requeued, ran.explained
            ),
        })
    }
}

/// Puts `NetworkDeviceDiscovery:RequeueRecurringScans` on the worker's executors.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        REQUEUE_RECURRING_SCANS,
        Arc::new(RequeueRecurringScans { deps: deps.clone() }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(seconds: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(1_800_000_000 + seconds, 0)
            .single()
            .unwrap_or_default()
    }

    #[test]
    fn relative_times_read_as_moment_writes_them() {
        let now = at(0);
        let nbsp = NO_BREAK_SPACE;
        for (ago, words) in [
            (10, "a few seconds ago".to_string()),
            (44, "a few seconds ago".to_string()),
            (60, "a minute ago".to_string()),
            (89, "a minute ago".to_string()),
            (150, format!("3{nbsp}minutes ago")),
            (44 * 60, format!("44{nbsp}minutes ago")),
            (50 * 60, "an hour ago".to_string()),
            (6 * 3600, format!("6{nbsp}hours ago")),
            (21 * 3600, format!("21{nbsp}hours ago")),
            (23 * 3600, "a day ago".to_string()),
            (3 * 86_400, format!("3{nbsp}days ago")),
            (30 * 86_400, "a month ago".to_string()),
            (100 * 86_400, format!("3{nbsp}months ago")),
            (400 * 86_400, "a year ago".to_string()),
            (800 * 86_400, format!("2{nbsp}years ago")),
        ] {
            assert_eq!(from_now(at(-ago), now), words, "{ago}s ago");
        }
        assert_eq!(from_now(at(120), now), format!("in 2{nbsp}minutes"));
    }

    #[test]
    fn an_unclaimed_scan_says_whether_its_probe_is_offline_or_idle() {
        let now = at(0);
        let offline = UnclaimedScanProbeState {
            probe_name: Some("Branch probe".to_string()),
            is_probe_connected: false,
            last_alive_at: Some(at(-6 * 3600)),
        };
        assert_eq!(
            build_unclaimed_scan_diagnosis(&offline, now),
            format!("Not started yet: Probe \"Branch probe\" is not connected to OneUptime, so it has not picked this scan up. It was last seen 6{NO_BREAK_SPACE}hours ago. The scan will run on its own as soon as the probe reconnects.")
        );
        let never = UnclaimedScanProbeState {
            probe_name: None,
            is_probe_connected: false,
            last_alive_at: None,
        };
        assert_eq!(
            build_unclaimed_scan_diagnosis(&never, now),
            "Not started yet: The assigned probe is not connected to OneUptime, so it has not picked this scan up. It has never connected. The scan will run on its own as soon as the probe reconnects."
        );
        let idle = UnclaimedScanProbeState {
            probe_name: Some("p".repeat(100)),
            is_probe_connected: true,
            last_alive_at: Some(now),
        };
        let message = build_unclaimed_scan_diagnosis(&idle, now);
        assert!(message.starts_with(&format!("Not started yet: Probe \"{}…\" is connected but has not picked this scan up for over 15 minutes.", "p".repeat(60))), "{message}");
        assert!(message.chars().count() <= 500);
    }

    #[test]
    fn a_scan_is_named_by_its_name_and_target() {
        assert_eq!(
            scan_label(Some(" Routers "), Some("10.0.0.0/24")),
            "Routers (10.0.0.0/24)"
        );
        assert_eq!(scan_label(None, Some("10.0.0.0/24")), "10.0.0.0/24");
        assert_eq!(scan_label(Some("Routers"), None), "Routers");
        assert_eq!(scan_label(Some(" "), None), "");
        assert!(
            matches!(job_error(std::io::Error::other("db failure")), HandlerError::Failed(msg) if msg == "db failure")
        );
    }
}
