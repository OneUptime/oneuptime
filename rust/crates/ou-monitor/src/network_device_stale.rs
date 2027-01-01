//! Network Device stale-poll sweep (`NetworkDeviceMonitor:CheckStalePolls`, `#14428` Finding 7,
//! matching Node's `NetworkDeviceStalePoll.ts` and `CheckStalePolls.ts`):
//!
//! - 10-minute staleness floor: `max(3 * pollingIntervalInMinutes, 10)`
//! - A poll that came and said nothing of the device, as its probe cannot ping it, came
//!   (`lastPollReceivedAt`, #17751): such a device is not taken for a silent one
//! - Passes over devices whose polling is off. Once it is on again, their silence is counted from
//!   then (`lastPollReceivedAt` too), not from their last poll before
//! - [`ReceivingCoverage::get_silence_cutoff`] so OneUptime outages never blame devices
//! - Skips `monitoringMethod == 'Monitor'`
//! - Handles never-polled devices (`lastPolledAt IS NULL`, measured from `max(device.createdAt, monitor.createdAt)`)
//!   and gone devices (`MonitorNetworkDevice` pointing to a deleted device)
//! - Probe backlog awareness (`WaitingForProbe` allowance = `ceil(behind_ms / 60_000) + 5`)
//! - Leaves out projects that OneUptime does not work for: their devices are not polled
//! - Keyset pagination (`_id > cursor ORDER BY _id ASC LIMIT 200`)
//! - Per-spell Valkey/cache deduplication (`network-device-stale-poll-reported:{monitorId}:{deviceId}`, 30d TTL)
//! - Names the probes that hold monitors back, for their owners to be told
//! - NEVER mutates `NetworkDevice.isReachable` / `isSnmpReachable`
//! - Evaluates with top-level `isOnline: false`, `isStalePoll: true`, `pingResponse`, and descriptive `failureCause`.

use crate::criteria::stored_id;
use crate::criteria_types::extra_check_on;
use crate::evaluator::{EvaluationError, PgMonitorEvaluator};
use crate::incoming_request::iso_time;
use crate::monitor_sweep::{cut_where_steps_are_large, next_page_size};
use crate::probe_behind::LateWork;
use crate::probe_store::{active_project_sql, active_statuses};
use crate::receiving_coverage::ReceivingCoverage;
use crate::records::steps_of_row;
use crate::snmp_trap_routing::steps_naming;
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_db_pg::one_of_many;
use ou_runtime::job_failures::one_failed;
use ou_workers::executors::monitors::DevicePollsBehind;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool, Row};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use uuid::Uuid;

pub const DEFAULT_POLLING_INTERVAL_IN_MINUTES: i32 = 5;
pub const MISSED_POLLS_BEFORE_STALE: i64 = 3;
pub const MIN_STALE_AFTER_IN_MINUTES: i64 = 10;
pub const PROBE_BACKLOG_ALLOWANCE_IN_MINUTES: i64 = 5;
pub const STALE_DEVICE_PAGE_SIZE: i64 = 200;
pub const STALE_POLL_REPORT_TTL_SECONDS: u64 = 30 * 86_400;
const DEVICE_IS_GONE: &str =
    "The network device this monitor watches no longer exists, so nothing polls it.";

/// Device fields needed to classify staleness.
#[derive(Debug, Clone)]
pub struct StalePollDevice {
    pub id: Uuid,
    pub project_id: Uuid,
    pub name: String,
    pub hostname: Option<String>,
    pub probe_id: Option<Uuid>,
    pub polling_interval_in_minutes: Option<i32>,
    pub last_polled_at: Option<DateTime<Utc>>,
    /// When a poll of it last came, whatever it said, or its polling was turned on again.
    pub last_poll_received_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// Probe status & backlog fields needed to distinguish probe backlog from device staleness.
#[derive(Debug, Clone)]
pub struct StalePollProbe {
    pub id: Uuid,
    pub name: String,
    pub connection_status: Option<String>,
    pub last_alive: Option<DateTime<Utc>>,
    pub device_polls_late_since: Option<DateTime<Utc>>,
    pub device_polls_last_late_at: Option<DateTime<Utc>>,
    pub device_polls_last_late_due_at: Option<DateTime<Utc>>,
}

impl StalePollDevice {
    fn has_address(&self) -> bool {
        let address = self.hostname.as_deref().unwrap_or_default();
        !address.trim().is_empty()
    }

    /// Since when no poll of it came, unless none ever did.
    fn silent_since(&self) -> Option<DateTime<Utc>> {
        self.last_polled_at.max(self.last_poll_received_at)
    }
}

impl StalePollProbe {
    fn device_polls(&self) -> LateWork {
        LateWork {
            late_since: self.device_polls_late_since,
            last_late_at: self.device_polls_last_late_at,
            last_late_due_at: self.device_polls_last_late_due_at,
        }
    }

    fn has_status(&self, status: &str) -> bool {
        let own = self.connection_status.as_deref();
        own.is_some_and(|own| own.eq_ignore_ascii_case(status))
    }
}

/// Outcome of classifying a device's poll freshness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StalePollState {
    OnTime,
    WaitingForProbe,
    Stale,
}

/// Full stale classification with human-readable `failureCause` reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StalePollClassification {
    pub state: StalePollState,
    pub reason: Option<String>,
    pub stale_after_in_minutes: i64,
}

/// Summary returned by [`run_stale_poll_sweep`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StalePollSweepSummary {
    pub devices_checked: usize,
    /// The devices whose monitors wait for their probe.
    pub waiting_for_probe: usize,
    pub deduplicated: usize,
    pub monitors_evaluated: usize,
    /// The probes that they wait for.
    pub probes_behind: Vec<DevicePollsBehind>,
}

impl StalePollSweepSummary {
    fn count_waiting(&mut self, probe: &StalePollProbe) {
        self.waiting_for_probe += 1;
        let polls = probe.device_polls();
        let known = |behind: &&mut DevicePollsBehind| behind.probe_id == probe.id;
        if let Some(behind) = self.probes_behind.iter_mut().find(known) {
            behind.waiting_devices += 1;
        } else if let Some(since) = polls.behind_since() {
            self.probes_behind.push(DevicePollsBehind {
                probe_id: probe.id,
                since,
                behind_by: polls.behind_by_in_words(),
                waiting_devices: 1,
            });
        }
    }
}

/// Maximum polling interval accepted for stale-poll cutoff arithmetic (1 year = 525,600 minutes).
pub const MAX_POLLING_INTERVAL_IN_MINUTES: i32 = 525_600;

/// Maximum staleness window in minutes (`3 * MAX_POLLING_INTERVAL_IN_MINUTES` = 3 years), ensuring
/// cutoff timestamps stay well within PostgreSQL's valid `timestamptz` range.
pub const MAX_STALE_AFTER_IN_MINUTES: i64 =
    (MAX_POLLING_INTERVAL_IN_MINUTES as i64) * MISSED_POLLS_BEFORE_STALE;

/// Computes the staleness threshold in minutes: `max(3 * clamped_interval, 10)`, bounded above by
/// [`MAX_STALE_AFTER_IN_MINUTES`] so a huge polling interval cannot underflow PostgreSQL timestamps.
pub fn stale_after_in_minutes(interval: Option<i32>) -> i64 {
    let iv = i64::from(
        interval
            .unwrap_or(DEFAULT_POLLING_INTERVAL_IN_MINUTES)
            .clamp(1, MAX_POLLING_INTERVAL_IN_MINUTES),
    );
    iv.saturating_mul(MISSED_POLLS_BEFORE_STALE)
        .clamp(MIN_STALE_AFTER_IN_MINUTES, MAX_STALE_AFTER_IN_MINUTES)
}

/// Computes extra minutes to wait for a connected probe that is currently behind on device polls:
/// `ceil(behind_ms / 60_000) + 5` when connected and `devicePollsLateSince` is set.
pub fn probe_backlog_in_minutes(probe: &StalePollProbe) -> Option<i64> {
    if !probe.has_status("connected") || probe.device_polls_late_since.is_none() {
        return None;
    }
    let late_at = probe.device_polls_last_late_at?;
    let due_at = probe.device_polls_last_late_due_at?;
    let behind_ms = (late_at - due_at).num_milliseconds();
    if behind_ms <= 0 {
        return None;
    }
    Some((behind_ms + 59_999) / 60_000 + PROBE_BACKLOG_ALLOWANCE_IN_MINUTES)
}

/// Returns the deduplication spell token for a device (`"gone"`, `"never"`, or since when it is
/// silent as Node wrote it, so a silence that it told of is not told again).
pub fn spell_of(device: Option<&StalePollDevice>) -> String {
    match device {
        None => "gone".to_string(),
        Some(d) => match d.silent_since() {
            None => "never".to_string(),
            Some(ts) => iso_time(ts),
        },
    }
}

/// Why no poll of a device came, and what to do about it (`getWhy`, `getBacklogDoesNotExplain`).
fn why_no_poll_came(device: &StalePollDevice, probe: Option<&StalePollProbe>) -> String {
    if device.probe_id.is_none() {
        return "No probe is assigned to poll it.".to_string();
    }
    if !device.has_address() {
        return "It has no hostname or IP address to poll.".to_string();
    }
    let unknown =
        "Its probe may be down or disconnected, or unable to poll all of its devices on time.";
    let Some(probe) = probe else {
        return unknown.to_string();
    };
    let name = match probe.name.trim() {
        "" => "Its assigned probe".to_string(),
        name => format!("Assigned probe \"{name}\""),
    };
    if probe.has_status("disconnected") {
        let since = match probe.last_alive {
            Some(at) => format!("last checked in at {}", iso_time(at)),
            None => "it has not checked in yet".to_string(),
        };
        return format!("{name} is disconnected ({since}). Check that the probe is running and able to reach OneUptime.");
    }
    if !probe.has_status("connected") {
        return unknown.to_string();
    }
    let polls = probe.device_polls();
    if let (Some(since), Some(by)) = (polls.behind_since(), polls.behind_by_in_words()) {
        let since = iso_time(since);
        return format!("{name} is connected and {by} behind on its network device polls (since {since}), which does not explain a wait this long. Check that the probe can poll this device and that its polls reach OneUptime.");
    }
    let Some(since) = polls.late_since.map(iso_time) else {
        return unknown.to_string();
    };
    let due = polls.last_late_due_at.map_or_else(String::new, |at| {
        format!(", oldest waiting poll due at {}", iso_time(at))
    });
    format!("{name} is connected but falling behind on its network device polls (since {since}{due}). Raise PROBE_NETWORK_DEVICE_POLL_CONCURRENCY or add probe replicas to catch up.")
}

/// Returns `true` if any enabled criteria filter on `step` can judge unreachability
/// (`SNMP Device Is Online == False` or `Device Is Reachable (ICMP) == False`).
pub fn step_can_say_unreachable(step: &Value) -> bool {
    let Some(instances) = step
        .get("monitorCriteria")
        .and_then(|mc| mc.pointer("/value/monitorCriteriaInstanceArray"))
        .and_then(Value::as_array)
    else {
        return false;
    };
    for inst in instances {
        let Some(c) = inst.get("value").and_then(Value::as_object) else {
            continue;
        };
        if c.get("isEnabled") == Some(&Value::Bool(false)) {
            continue;
        }
        if let Some(filters) = c.get("filters").and_then(Value::as_array) {
            for f in filters {
                let check_on = f.get("checkOn").and_then(Value::as_str).unwrap_or("");
                let ft = f.get("filterType").and_then(Value::as_str).unwrap_or("");
                if matches!(
                    check_on,
                    extra_check_on::SNMP_IS_ONLINE | extra_check_on::ICMP_IS_REACHABLE
                ) && ft == "False"
                {
                    return true;
                }
            }
        }
    }
    false
}

/// The steps of a monitor that watch a device and can say that it is not reachable.
fn steps_to_judge(steps: &Value, device_id: Uuid) -> Vec<&Value> {
    let mut steps = steps_naming(steps, device_id);
    steps.retain(|step| step_can_say_unreachable(step));
    steps
}

/// Classifies a `(device, probe, monitor_created_at)` against `receiving_cutoff`
/// (the timestamp corresponding to `stale_after_in_minutes` of OneUptime receiving time)
/// and optional `backlog_cutoff` (when probe is behind).
pub fn classify_stale_poll(
    device: &StalePollDevice,
    probe: Option<&StalePollProbe>,
    monitor_created_at: DateTime<Utc>,
    receiving_cutoff: DateTime<Utc>,
    backlog_cutoff: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> StalePollClassification {
    let base_window = stale_after_in_minutes(device.polling_interval_in_minutes);
    let reference_time = device
        .silent_since()
        .unwrap_or_else(|| device.created_at.max(monitor_created_at));

    if reference_time > receiving_cutoff {
        return StalePollClassification {
            state: StalePollState::OnTime,
            reason: None,
            stale_after_in_minutes: base_window,
        };
    }

    // Check probe backlog allowance: if probe is connected & behind, and reference_time
    // is newer than the extended backlog cutoff, hold as WaitingForProbe. A device that the probe
    // cannot poll does not wait for it.
    let waits_for = probe.filter(|_| device.probe_id.is_some() && device.has_address());
    if let (Some(p), Some(ext_cutoff)) = (waits_for, backlog_cutoff) {
        if let Some(extra_mins) = probe_backlog_in_minutes(p) {
            if reference_time > ext_cutoff {
                return StalePollClassification {
                    state: StalePollState::WaitingForProbe,
                    reason: None,
                    stale_after_in_minutes: base_window + extra_mins,
                };
            }
        }
    }

    let minutes = (now - reference_time).num_minutes();
    let what = if device.silent_since().is_none() {
        format!("This device has not been polled in the {minutes} minutes since it was set up.")
    } else {
        let last = device.last_polled_at.filter(|at| *at == reference_time);
        let last = last.map_or_else(String::new, |at| {
            format!(" (the last one ran at {})", iso_time(at))
        });
        format!("No poll of this device has arrived for {minutes} minutes{last}.")
    };
    let why = why_no_poll_came(device, probe);
    StalePollClassification {
        state: StalePollState::Stale,
        reason: Some(format!("{what} {why}")),
        stale_after_in_minutes: base_window,
    }
}

/// Where the silence of a network device that was reported to a monitor is remembered.
pub const REPORTED_SILENCE_NAMESPACE: &str = "network-device-stale-poll-reported";

fn stale_dedupe_key(monitor_id: Uuid, device_id: Uuid) -> String {
    format!("{REPORTED_SILENCE_NAMESPACE}:{monitor_id}:{device_id}")
}

async fn load_missing_probes(
    pool: &PgPool,
    needed_probes: &[Uuid],
    probe_cache: &mut HashMap<Uuid, StalePollProbe>,
) -> Result<(), EvaluationError> {
    if needed_probes.is_empty() {
        return Ok(());
    }
    let prows = sqlx::query(
        r#"SELECT "_id", "name", "connectionStatus", "lastAlive",
                  "devicePollsLateSince", "devicePollsLastLateAt", "devicePollsLastLateDueAt"
           FROM "Probe"
           WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
    )
    .bind(needed_probes)
    .fetch_all(pool)
    .await?;
    for prow in prows {
        let pid: Uuid = prow.try_get("_id")?;
        probe_cache.insert(
            pid,
            StalePollProbe {
                id: pid,
                name: prow
                    .try_get::<Option<String>, _>("name")?
                    .unwrap_or_default(),
                connection_status: prow.try_get("connectionStatus")?,
                last_alive: prow.try_get("lastAlive")?,
                device_polls_late_since: prow.try_get("devicePollsLateSince")?,
                device_polls_last_late_at: prow.try_get("devicePollsLastLateAt")?,
                device_polls_last_late_due_at: prow.try_get("devicePollsLastLateDueAt")?,
            },
        );
    }
    Ok(())
}

/// A device that no poll of has come: its monitors are judged as if one had not reached it.
struct Silence<'a> {
    project_id: Uuid,
    device_id: Uuid,
    probe_id: Option<Uuid>,
    /// Names this silence, which is told once ([`spell_of`]).
    spell: &'a str,
    why: &'a str,
}

/// When OneUptime had received for so many minutes, read once for each number.
struct Cutoffs<'a> {
    coverage: &'a ReceivingCoverage,
    now: DateTime<Utc>,
    by_minutes: HashMap<i64, DateTime<Utc>>,
}

impl Cutoffs<'_> {
    async fn of(&mut self, minutes: i64) -> Result<DateTime<Utc>, sqlx::Error> {
        if let Some(cutoff) = self.by_minutes.get(&minutes) {
            return Ok(*cutoff);
        }
        let cutoff = self.coverage.get_silence_cutoff(minutes, self.now).await?;
        self.by_minutes.insert(minutes, cutoff);
        Ok(cutoff)
    }
}

/// One run of [`run_stale_poll_sweep`].
struct Sweep<'a> {
    pool: &'a PgPool,
    evaluator: &'a PgMonitorEvaluator,
    cache: Option<&'a dyn CacheBackend>,
    now: DateTime<Utc>,
    started: Instant,
    deadline_secs: u64,
}

impl Sweep<'_> {
    fn is_over(&self) -> bool {
        self.started.elapsed().as_secs() >= self.deadline_secs
    }

    /// Judges the monitors of the devices whose polls stopped, a page of devices after the other.
    /// An archived device is polled like any other, so it is among them.
    async fn judge_silent_devices(
        &self,
        cutoffs: &mut Cutoffs<'_>,
        summary: &mut StalePollSweepSummary,
    ) -> Result<(), EvaluationError> {
        let sql = format!(
            r#"SELECT d."_id", d."projectId", d."name", d."hostname", d."probeId",
                      d."pollingIntervalInMinutes", d."lastPolledAt", d."lastPollReceivedAt",
                      d."createdAt"
               FROM "NetworkDevice" d
               INNER JOIN "Project" p ON p."_id" = d."projectId"
               WHERE d."deletedAt" IS NULL
                 AND COALESCE(d."isPollingEnabled", TRUE) = TRUE
                 AND (d."monitoringMethod" IS NULL OR d."monitoringMethod" <> 'Monitor')
                 AND {}
                 AND (d."lastPolledAt" IS NULL OR d."lastPolledAt" <= $1)
                 AND (d."lastPollReceivedAt" IS NULL OR d."lastPollReceivedAt" <= $1)
                 AND ($2::uuid IS NULL OR d."_id" > $2)
               ORDER BY d."_id" ASC
               LIMIT $3"#,
            active_project_sql("$4")
        );
        let min_cutoff = cutoffs.of(MIN_STALE_AFTER_IN_MINUTES).await?;
        let mut after_id: Option<Uuid> = None;
        let mut probe_cache: HashMap<Uuid, StalePollProbe> = HashMap::new();
        while !self.is_over() {
            let rows = sqlx::query(AssertSqlSafe(sql.as_str()))
                .bind(min_cutoff)
                .bind(after_id)
                .bind(STALE_DEVICE_PAGE_SIZE)
                .bind(active_statuses())
                .fetch_all(self.pool)
                .await?;
            let is_last_page = (rows.len() as i64) < STALE_DEVICE_PAGE_SIZE;

            let mut devices: Vec<StalePollDevice> = Vec::with_capacity(rows.len());
            let mut needed_probes: Vec<Uuid> = Vec::new();
            for row in rows {
                let id: Uuid = row.try_get("_id")?;
                after_id = Some(id);
                let probe_id: Option<Uuid> = row.try_get("probeId")?;
                if let Some(pid) = probe_id {
                    if !probe_cache.contains_key(&pid) && !needed_probes.contains(&pid) {
                        needed_probes.push(pid);
                    }
                }
                devices.push(StalePollDevice {
                    id,
                    project_id: row.try_get("projectId")?,
                    name: row
                        .try_get::<Option<String>, _>("name")?
                        .unwrap_or_default(),
                    hostname: row.try_get("hostname")?,
                    probe_id,
                    polling_interval_in_minutes: row.try_get("pollingIntervalInMinutes")?,
                    last_polled_at: row.try_get("lastPolledAt")?,
                    last_poll_received_at: row.try_get("lastPollReceivedAt")?,
                    created_at: row.try_get("createdAt")?,
                });
            }
            load_missing_probes(self.pool, &needed_probes, &mut probe_cache).await?;

            for device in &devices {
                if self.is_over() {
                    return Ok(());
                }
                summary.devices_checked += 1;
                let probe = device.probe_id.and_then(|pid| probe_cache.get(&pid));
                if let Err(err) = self
                    .judge_silent_device(device, probe, cutoffs, summary)
                    .await
                {
                    tracing::error!(
                        device_id = %device.id,
                        project_id = %device.project_id,
                        error = %err,
                        "NetworkDeviceMonitor:CheckStalePolls failed for device; continuing sweep for remaining devices"
                    );
                }
            }
            if is_last_page {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Judges the monitors of a device unless it is polled in time for them, or waits for its
    /// probe, which is behind.
    async fn judge_silent_device(
        &self,
        device: &StalePollDevice,
        probe: Option<&StalePollProbe>,
        cutoffs: &mut Cutoffs<'_>,
        summary: &mut StalePollSweepSummary,
    ) -> Result<(), EvaluationError> {
        let base_minutes = stale_after_in_minutes(device.polling_interval_in_minutes);
        let base_cutoff = cutoffs.of(base_minutes).await?;
        let backlog_cutoff = match probe.and_then(probe_backlog_in_minutes) {
            Some(extra) => {
                let bounded = base_minutes
                    .saturating_add(extra.max(0))
                    .min(MAX_STALE_AFTER_IN_MINUTES);
                Some(cutoffs.of(bounded).await?)
            }
            None => None,
        };
        let sql = cut_where_steps_are_large(
            r#"SELECT m."_id", m."monitorSteps", m."createdAt"
               FROM "MonitorNetworkDevice" mnd
               INNER JOIN "Monitor" m ON m."_id" = mnd."monitorId"
               WHERE mnd."networkDeviceId" = $1
                 AND mnd."deletedAt" IS NULL
                 AND m."projectId" = $2
                 AND m."monitorType" = 'Network Device'
                 AND m."deletedAt" IS NULL
                 AND m."isArchived" = FALSE
                 AND m."disableActiveMonitoring" = FALSE
                 AND ($3::uuid IS NULL OR m."_id" > $3)
               ORDER BY m."_id" ASC
               LIMIT $4"#,
        );
        let spell = spell_of(Some(device));
        let mut waits_for = None;
        let mut after_id: Option<Uuid> = None;
        let mut page_size = Some(STALE_DEVICE_PAGE_SIZE);
        while let Some(size) = page_size {
            let monitors = sqlx::query(AssertSqlSafe(sql.as_str()))
                .bind(device.id)
                .bind(device.project_id)
                .bind(after_id)
                .bind(size)
                .fetch_all(self.pool)
                .await?;
            page_size = next_page_size(&monitors, size, STALE_DEVICE_PAGE_SIZE)?;
            for monitor in &monitors {
                let id: Uuid = monitor.try_get("_id")?;
                after_id = Some(id);
                let Some(steps) = one_of_many("monitor", Some(id), steps_of_row(monitor)) else {
                    continue;
                };
                let steps = steps_to_judge(&steps, device.id);
                if steps.is_empty() {
                    continue;
                }
                let polls = classify_stale_poll(
                    device,
                    probe,
                    monitor.try_get("createdAt")?,
                    base_cutoff,
                    backlog_cutoff,
                    self.now,
                );
                if polls.state == StalePollState::WaitingForProbe {
                    waits_for = probe;
                }
                let (StalePollState::Stale, Some(why)) = (polls.state, &polls.reason) else {
                    continue;
                };
                let silence = Silence {
                    project_id: device.project_id,
                    device_id: device.id,
                    probe_id: device.probe_id,
                    spell: &spell,
                    why,
                };
                self.judge(id, &steps, &silence, summary).await;
            }
        }
        if let Some(probe) = waits_for {
            summary.count_waiting(probe);
        }
        Ok(())
    }

    /// Judges the monitors whose steps name a device that is gone, all of them, a page after the
    /// other: they go on naming it, so those that were told are met in every run.
    async fn judge_gone_devices(
        &self,
        summary: &mut StalePollSweepSummary,
    ) -> Result<(), EvaluationError> {
        let sql = cut_where_steps_are_large(&format!(
            r#"SELECT mnd."_id", mnd."monitorId", mnd."networkDeviceId", m."projectId",
                      m."monitorSteps"
               FROM "MonitorNetworkDevice" mnd
               INNER JOIN "Monitor" m ON m."_id" = mnd."monitorId"
               INNER JOIN "Project" p ON p."_id" = m."projectId"
               WHERE mnd."deletedAt" IS NULL
                 AND ($1::uuid IS NULL OR mnd."_id" > $1)
                 AND NOT EXISTS (
                   SELECT 1 FROM "NetworkDevice" d
                   WHERE d."_id" = mnd."networkDeviceId" AND d."projectId" = m."projectId"
                     AND d."deletedAt" IS NULL)
                 AND m."monitorType" = 'Network Device'
                 AND m."deletedAt" IS NULL
                 AND m."isArchived" = FALSE
                 AND m."disableActiveMonitoring" = FALSE
                 AND {}
               ORDER BY mnd."_id" ASC
               LIMIT $2"#,
            active_project_sql("$3")
        ));
        let spell = spell_of(None);
        let mut after_id: Option<Uuid> = None;
        let mut page_size = STALE_DEVICE_PAGE_SIZE;
        while !self.is_over() {
            let rows = sqlx::query(AssertSqlSafe(sql.as_str()))
                .bind(after_id)
                .bind(page_size)
                .bind(active_statuses())
                .fetch_all(self.pool)
                .await?;
            let next_size = next_page_size(&rows, page_size, STALE_DEVICE_PAGE_SIZE)?;
            for row in &rows {
                if self.is_over() {
                    return Ok(());
                }
                after_id = Some(row.try_get("_id")?);
                let silence = Silence {
                    project_id: row.try_get("projectId")?,
                    device_id: row.try_get("networkDeviceId")?,
                    probe_id: None,
                    spell: &spell,
                    why: DEVICE_IS_GONE,
                };
                let id = row.try_get("monitorId")?;
                let Some(steps) = one_of_many("monitor", Some(id), steps_of_row(row)) else {
                    continue;
                };
                let steps = steps_to_judge(&steps, silence.device_id);
                self.judge(id, &steps, &silence, summary).await;
            }
            match next_size {
                Some(size) => page_size = size,
                None => return Ok(()),
            }
        }
        Ok(())
    }

    /// Judges a monitor by these of its steps, once for each silence. One that fails is tried
    /// again in the next run.
    async fn judge(
        &self,
        monitor_id: Uuid,
        steps: &[&Value],
        silence: &Silence<'_>,
        summary: &mut StalePollSweepSummary,
    ) {
        if steps.is_empty() {
            return;
        }
        let dedupe_key = stale_dedupe_key(monitor_id, silence.device_id);
        if let Some(cache) = self.cache {
            let told = cache.get(&dedupe_key).await.ok().flatten();
            if told.as_deref() == Some(silence.spell) {
                summary.deduplicated += 1;
                return;
            }
        }
        let mut is_judged = true;
        for step in steps {
            let mut check = json!({
                "projectId": silence.project_id.to_string(),
                "monitorId": monitor_id.to_string(),
                "monitorStepId": stored_id(step.get("id")),
                "networkDeviceId": silence.device_id.to_string(),
                "isOnline": false,
                "isStalePoll": true,
                "pingResponse": {
                    "packetsSent": 0,
                    "packetsReceived": 0,
                    "packetLossPercent": 100.0,
                    "isReachable": false,
                },
                "failureCause": silence.why,
                "monitoredAt": self.now.to_rfc3339(),
                "ingestedAt": self.now.to_rfc3339(),
            });
            if let Some(probe_id) = silence.probe_id {
                check["probeId"] = json!(probe_id.to_string());
            }
            let judged = self.evaluator.evaluate_network_device(&check, self.now);
            let Err(error) = judged.await else {
                continue;
            };
            is_judged = false;
            // A monitor that was paused or archived meanwhile is judged when it is watched again.
            if !matches!(
                error,
                EvaluationError::Refused(_) | EvaluationError::NotJudged(_)
            ) {
                let error = error.to_string();
                self.evaluator.give_up_check(Some(monitor_id), &error).await;
                one_failed("monitors", &error);
            }
        }
        if !is_judged {
            return;
        }
        summary.monitors_evaluated += 1;
        if let Some(cache) = self.cache {
            let ttl = Duration::from_secs(STALE_POLL_REPORT_TTL_SECONDS);
            let told = cache.set(&dedupe_key, silence.spell.to_string(), ttl);
            let _ = told.await;
        }
    }
}

/// Runs the full `NetworkDeviceMonitor:CheckStalePolls` sweep (`#14428` Finding 7): the devices
/// whose polls stopped, then the monitors of devices that are gone. It never writes
/// `NetworkDevice.isReachable`, and ends after `deadline_secs`; the next run passes over what this
/// one told, as far as `cache` keeps it.
pub async fn run_stale_poll_sweep(
    pool: &PgPool,
    evaluator: &PgMonitorEvaluator,
    receiving_coverage: &ReceivingCoverage,
    cache: Option<&dyn CacheBackend>,
    now: DateTime<Utc>,
    deadline_secs: u64,
) -> Result<StalePollSweepSummary, EvaluationError> {
    let sweep = Sweep {
        pool,
        evaluator,
        cache,
        now,
        started: Instant::now(),
        deadline_secs,
    };
    let mut cutoffs = Cutoffs {
        coverage: receiving_coverage,
        now,
        by_minutes: HashMap::new(),
    };
    let mut summary = StalePollSweepSummary::default();
    sweep
        .judge_silent_devices(&mut cutoffs, &mut summary)
        .await?;
    sweep.judge_gone_devices(&mut summary).await?;
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn time(value: &Value) -> Option<DateTime<Utc>> {
        value.as_str()?.parse().ok()
    }

    fn text(value: &Value) -> Option<String> {
        value.as_str().map(str::to_string)
    }

    /// `tests/fixtures/node_silent_devices.json` holds what Node said of the same devices.
    #[test]
    fn a_monitor_is_told_why_no_poll_of_its_device_came() -> Result<(), Box<dyn std::error::Error>>
    {
        let recorded = include_str!("../tests/fixtures/node_silent_devices.json");
        let recorded: Value = serde_json::from_str(recorded)?;
        assert_eq!(recorded["gone"], DEVICE_IS_GONE);
        let now = time(&recorded["now"]).ok_or("no time")?;
        let ago = |minutes| now - Duration::minutes(minutes);
        let silences = recorded["silences"].as_array().ok_or("no silences")?;
        assert_eq!(silences.len(), 21);
        for silence in silences {
            let (about, device, probe) = (&silence["about"], &silence["device"], &silence["probe"]);
            let probe_id = device["probeId"].as_str().map(Uuid::parse_str);
            let device = StalePollDevice {
                id: Uuid::nil(),
                project_id: Uuid::nil(),
                name: String::new(),
                hostname: text(&device["hostname"]),
                probe_id: probe_id.transpose()?,
                polling_interval_in_minutes: serde_json::from_value(
                    device["pollingIntervalInMinutes"].clone(),
                )?,
                last_polled_at: time(&device["lastPolledAt"]),
                last_poll_received_at: None,
                created_at: time(&device["createdAt"]).ok_or("no creation")?,
            };
            let probe = probe.is_object().then(|| StalePollProbe {
                id: Uuid::nil(),
                name: text(&probe["name"]).unwrap_or_default(),
                connection_status: text(&probe["connectionStatus"]),
                last_alive: time(&probe["lastAlive"]),
                device_polls_late_since: time(&probe["devicePollsLateSince"]),
                device_polls_last_late_at: time(&probe["devicePollsLastLateAt"]),
                device_polls_last_late_due_at: time(&probe["devicePollsLastLateDueAt"]),
            });
            let window = stale_after_in_minutes(device.polling_interval_in_minutes);
            let backlog = probe.as_ref().and_then(probe_backlog_in_minutes);
            let said = classify_stale_poll(
                &device,
                probe.as_ref(),
                time(&silence["monitorCreatedAt"]).ok_or("no monitor")?,
                ago(window),
                backlog.map(|backlog| ago(window + backlog)),
                now,
            );
            assert_eq!(
                json!(format!("{:?}", said.state)),
                silence["state"],
                "{about}"
            );
            assert_eq!(json!(said.reason), silence["reason"], "{about}");
        }
        Ok(())
    }

    /// Its polling was off for a week. Nobody asked how it is meanwhile, so none of that is a
    /// silence of the device.
    #[test]
    fn a_device_is_silent_from_when_its_polling_was_turned_on() {
        let now = DateTime::<Utc>::UNIX_EPOCH + Duration::days(20_000);
        let ago = |minutes| now - Duration::minutes(minutes);
        let judged = |turned_on: i64| {
            let device = StalePollDevice {
                id: Uuid::nil(),
                project_id: Uuid::nil(),
                name: String::new(),
                hostname: Some("192.0.2.1".to_string()),
                probe_id: None,
                polling_interval_in_minutes: Some(5),
                last_polled_at: Some(ago(7 * 24 * 60)),
                last_poll_received_at: Some(ago(turned_on)),
                created_at: ago(30 * 24 * 60),
            };
            classify_stale_poll(&device, None, ago(60), ago(15), None, now)
        };
        assert_eq!(judged(14).state, StalePollState::OnTime);
        let silent = judged(16);
        assert_eq!(silent.state, StalePollState::Stale);
        let said =
            "No poll of this device has arrived for 16 minutes. No probe is assigned to poll it.";
        assert_eq!(silent.reason.as_deref(), Some(said));
    }

    #[test]
    fn stale_after_in_minutes_clamps_huge_and_non_positive_intervals() {
        assert_eq!(stale_after_in_minutes(None), 15);
        assert_eq!(stale_after_in_minutes(Some(0)), MIN_STALE_AFTER_IN_MINUTES);
        assert_eq!(
            stale_after_in_minutes(Some(-10)),
            MIN_STALE_AFTER_IN_MINUTES
        );
        assert_eq!(stale_after_in_minutes(Some(5)), 15);
        assert_eq!(
            stale_after_in_minutes(Some(MAX_POLLING_INTERVAL_IN_MINUTES)),
            MAX_STALE_AFTER_IN_MINUTES
        );
        assert_eq!(
            stale_after_in_minutes(Some(i32::MAX)),
            MAX_STALE_AFTER_IN_MINUTES
        );
    }
}
