//! A network site's health rollup, as Node's `NetworkSiteService.recomputeRollupForSite` works
//! it out (`SiteStatusRollupUtil`, `DeviceHealthAggregation`, `NetworkSiteRollupDue`,
//! `NetworkSiteMaintenanceSuppression`).
//!
//! A site's status is rolled up from every device at the site and every site below it: the
//! devices read as health buckets over the whole subtree (however large), a device that
//! reports through a monitor by its monitor's status, any other by whether its probe reaches
//! it and how fresh its last contact is. A site under an ongoing maintenance window rolls up
//! as it is; a site above one leaves the maintained part out of its vote, but counts it in a
//! share's denominator. The site's policy reads the votes: the worst status wins, or the share
//! of devices down picks the offline, degraded or operational status of the project's ladder.
//!
//! What changes is written as Node writes it: the site's status and when its rollup is next
//! due (the moment a device on the freshness fallback goes stale, or the site's safety net),
//! its status timeline, and its alert - opened through the alert's own pipeline, with the
//! site's owners, when the site turns unhealthy and alerting is on; resolved when it recovers,
//! or when nothing at the site reports any more.

use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_db_pg::{find_table, CreateBy, DbError, InteractionProps, PgService};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_markdown::FeedMarkdown;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The longest a site's rollup waits when nothing else makes it due
/// (`NETWORK_SITE_ROLLUP_SAFETY_NET_IN_HOURS`).
pub const NETWORK_SITE_ROLLUP_SAFETY_NET_IN_HOURS: i64 = 12;

/// The job that rolls up a project's due sites (`NETWORK_SITE_ROLLUP_JOB`).
pub const NETWORK_SITE_ROLLUP_JOB: &str = "NetworkSite:RecomputeDueRollups";

/// A device's polling interval when it names none (`DEFAULT_DEVICE_POLLING_INTERVAL_IN_MINUTES`).
const DEFAULT_DEVICE_POLLING_INTERVAL_IN_MINUTES: i64 = 5;
/// Polls a device may miss before its last contact is stale (`DEVICE_MISSED_POLL_ALLOWANCE`).
const DEVICE_MISSED_POLL_ALLOWANCE: i64 = 3;
/// The shortest stale window (`DEVICE_MIN_STALE_WINDOW_IN_MINUTES`).
const DEVICE_MIN_STALE_WINDOW_IN_MINUTES: i64 = 10;
/// How old a stale bucket's synthetic contact is (`SYNTHETIC_STALE_AGE_IN_MINUTES`).
const SYNTHETIC_STALE_AGE_IN_MINUTES: i64 = 365 * 24 * 60;
/// A share's threshold when a site names none (`DefaultSiteOfflineThresholdPercent`).
const DEFAULT_SITE_OFFLINE_THRESHOLD_PERCENT: f64 = 50.0;
/// Statuses read of a project (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;
/// How long the queue keeps one rollup job of a project from another (`queueJob`'s burst).
const ROLLUP_JOB_BURST_SECONDS: i64 = 5;

fn db(err: sqlx::Error) -> DbError {
    DbError::Database(err.to_string())
}

// ---------------------------------------------------------------------------
// When a rollup is next due (`NetworkSiteRollupDue`).
// ---------------------------------------------------------------------------

fn safety_net_ms() -> i64 {
    NETWORK_SITE_ROLLUP_SAFETY_NET_IN_HOURS * 60 * 60 * 1000
}

/// Where in its safety net a site's own moment falls (`safetyNetPhaseInMs`): FNV-1a of its id,
/// so a quiet estate's sites come due a few at a time.
pub fn safety_net_phase_ms(site_id: &str) -> i64 {
    let mut hash: u32 = 0x811c_9dc5;
    for unit in site_id.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    i64::from(hash) % safety_net_ms()
}

fn at_ms(ms: i64) -> DateTime<Utc> {
    Utc.timestamp_millis_opt(ms).single().unwrap_or_default()
}

/// The site's next safety net moment after `now` (`nextSafetyNetAt`).
pub fn next_safety_net_at(site_id: &str, now: DateTime<Utc>) -> DateTime<Utc> {
    let now_ms = now.timestamp_millis();
    let period = safety_net_ms();
    let into_period = ((now_ms - safety_net_phase_ms(site_id)) % period + period) % period;
    at_ms(now_ms + period - into_period)
}

/// Whether a bucket's devices are on the freshness fallback (`isOnFreshnessFallback`): polled
/// by a probe that has no verdict yet, seen, and not stale, so only time changes their answer.
pub fn is_on_freshness_fallback(group: &DeviceHealthGroup) -> bool {
    !is_monitor_backed(group.monitoring_method.as_deref())
        && group.is_reachable.is_none()
        && group.has_been_seen
        && !group.is_stale
}

/// When a site's rollup is next due (`nextRollupDueAt`): the first moment one of its voting
/// devices on the freshness fallback goes stale, or its safety net, never before `now`.
pub fn next_rollup_due_at(
    site_id: &str,
    groups: &[DeviceHealthGroup],
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    let mut due = next_safety_net_at(site_id, now);
    for group in groups {
        if let Some(fresh_until) = group.fresh_until {
            if is_on_freshness_fallback(group) && fresh_until < due {
                due = fresh_until;
            }
        }
    }
    due.max(now)
}

// ---------------------------------------------------------------------------
// Devices as health buckets (`DeviceHealthAggregation`).
// ---------------------------------------------------------------------------

/// One bucket of a subtree's devices (`DeviceHealthGroup`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeviceHealthGroup {
    /// The status their monitor stamped on them.
    pub monitor_status_id: Option<Uuid>,
    /// How they are monitored (`Probe`, `Monitor`).
    pub monitoring_method: Option<String>,
    /// Their probe's verdict.
    pub is_reachable: Option<bool>,
    /// Whether they were ever polled.
    pub has_been_polled: bool,
    /// Whether they were ever seen.
    pub has_been_seen: bool,
    /// Whether, with no verdict, their last contact is older than their stale window.
    pub is_stale: bool,
    /// Whether any of them has an interface down.
    pub has_down_interfaces: bool,
    /// How many devices the bucket holds.
    pub device_count: i64,
    /// When the first of them on the freshness fallback goes stale.
    pub fresh_until: Option<DateTime<Utc>>,
}

/// The stale window of a device, in minutes, as SQL over the devices as `d`
/// (`STALE_WINDOW_IN_MINUTES_SQL`).
fn stale_window_sql(d: &str) -> String {
    format!(
        r#"GREATEST((CASE WHEN {d}."pollingIntervalInMinutes" IS NULL OR {d}."pollingIntervalInMinutes" <= 0
             THEN {DEFAULT_DEVICE_POLLING_INTERVAL_IN_MINUTES}
             ELSE GREATEST({d}."pollingIntervalInMinutes", 1) END)::numeric * {DEVICE_MISSED_POLL_ALLOWANCE},
           {DEVICE_MIN_STALE_WINDOW_IN_MINUTES})"#
    )
}

/// What judges a device's health, as SQL over the devices as `d` at the moment `now`, each with
/// its name in a [`DeviceHealthGroup`] (`DEVICE_HEALTH_DISCRIMINATOR_COLUMNS`): devices alike in
/// all of it are one bucket.
pub(crate) fn health_columns(d: &str, now: &str) -> [(String, &'static str); 7] {
    let window = stale_window_sql(d);
    let contact = format!(r#"GREATEST({d}."lastPolledAt", {d}."lastSeenAt")"#);
    [
        (
            format!(r#"{d}."currentMonitorStatusId""#),
            "monitorStatusId",
        ),
        (format!(r#"{d}."monitoringMethod""#), "monitoringMethod"),
        (format!(r#"{d}."isReachable""#), "isReachable"),
        (
            format!(r#"({d}."lastPolledAt" IS NOT NULL)"#),
            "hasBeenPolled",
        ),
        (format!(r#"({d}."lastSeenAt" IS NOT NULL)"#), "hasBeenSeen"),
        (
            format!(
                r#"(CASE WHEN {d}."isReachable" IS NULL AND {d}."lastSeenAt" IS NOT NULL
                     THEN ({contact} IS NOT NULL
                       AND EXTRACT(EPOCH FROM ({now} - {contact})) / 60 > {window})
                     ELSE false END)"#
            ),
            "isStale",
        ),
        (
            format!(r#"(COALESCE({d}."interfacesDown", 0) > 0)"#),
            "hasDownInterfaces",
        ),
    ]
}

/// The devices of `site_ids` (unarchived, of `project_id`) as health buckets, as of `now`
/// (`getHealthGroupsForSites`, with the fresh-until aggregate).
pub async fn health_groups_for_sites(
    pool: &PgPool,
    project_id: Uuid,
    site_ids: &[Uuid],
    now: DateTime<Utc>,
) -> Result<Vec<DeviceHealthGroup>, DbError> {
    if site_ids.is_empty() {
        return Ok(Vec::new());
    }
    let window = stale_window_sql("d");
    let contact = r#"GREATEST(d."lastPolledAt", d."lastSeenAt")"#;
    let columns = health_columns("d", "$3::timestamptz")
        .map(|(sql, name)| format!(r#"{sql} AS "{name}""#))
        .join(", ");
    let sql = format!(
        r#"SELECT {columns},
                  COUNT(*)::bigint AS "deviceCount",
                  MIN(CASE WHEN d."isReachable" IS NULL AND d."lastSeenAt" IS NOT NULL
                        AND {contact} IS NOT NULL
                        AND EXTRACT(EPOCH FROM ($3::timestamptz - {contact})) / 60 <= {window}
                      THEN EXTRACT(EPOCH FROM {contact}) * 1000 + {window} * 60000 END)::float8
                    AS "freshUntilInMs"
           FROM "NetworkDevice" d
           WHERE d."projectId" = $1
             AND d."siteId" = ANY($2)
             AND d."isArchived" = false
             AND d."deletedAt" IS NULL
           GROUP BY 1, 2, 3, 4, 5, 6, 7
           ORDER BY 1 ASC, 8 DESC"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(site_ids)
        .bind(now)
        .fetch_all(pool)
        .await
        .map_err(db)?;
    rows.iter()
        .map(|row| {
            let fresh_until_ms: Option<f64> = row.try_get("freshUntilInMs").map_err(db)?;
            Ok(DeviceHealthGroup {
                monitor_status_id: row.try_get("monitorStatusId").map_err(db)?,
                monitoring_method: row.try_get("monitoringMethod").map_err(db)?,
                is_reachable: row.try_get("isReachable").map_err(db)?,
                has_been_polled: row.try_get("hasBeenPolled").map_err(db)?,
                has_been_seen: row.try_get("hasBeenSeen").map_err(db)?,
                is_stale: row.try_get("isStale").map_err(db)?,
                has_down_interfaces: row.try_get("hasDownInterfaces").map_err(db)?,
                device_count: row.try_get("deviceCount").map_err(db)?,
                fresh_until: fresh_until_ms
                    .filter(|ms| ms.is_finite() && *ms >= 0.0 && *ms <= 8.64e15)
                    .map(|ms| at_ms(ms.ceil() as i64)),
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Voting (`SiteStatusRollupUtil`, `DeviceReachabilityUtil`).
// ---------------------------------------------------------------------------

/// Whether a device reports through its monitor (`NetworkDeviceMonitoringMethodUtil.isMonitorBacked`).
pub fn is_monitor_backed(method: Option<&str>) -> bool {
    method.is_some_and(|method| method.trim().eq_ignore_ascii_case("monitor"))
}

/// What a probe-polled device's last contact says (`NetworkDeviceReachability`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reachability {
    /// It answers.
    Up,
    /// It does not, or has gone stale.
    Down,
    /// Nothing is known yet.
    Pending,
}

/// One bucket as the rollup reads it (`DeviceHealthState`, `deviceRollupStateForGroup`).
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceHealthState {
    /// The status the bucket's monitor stamped.
    pub monitor_status_id: Option<Uuid>,
    /// That status's priority.
    pub monitor_status_priority: Option<i64>,
    /// Whether that status is operational.
    pub monitor_status_is_operational: Option<bool>,
    /// The probe's verdict.
    pub is_reachable: Option<bool>,
    /// Last polled, if ever.
    pub last_polled_at: Option<DateTime<Utc>>,
    /// Last seen, if ever.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// How the bucket's devices are monitored.
    pub monitoring_method: Option<String>,
    /// How many devices it stands for.
    pub device_count: i64,
}

/// A bucket as a vote (`deviceRollupStateForGroup`): a stale bucket's contact a year ago, any
/// other's now.
pub fn rollup_state_for_group(
    group: &DeviceHealthGroup,
    priority: Option<i64>,
    is_operational: Option<bool>,
    now: DateTime<Utc>,
) -> DeviceHealthState {
    let contact = if group.is_stale {
        now - Duration::minutes(SYNTHETIC_STALE_AGE_IN_MINUTES)
    } else {
        now
    };
    DeviceHealthState {
        monitor_status_id: group.monitor_status_id,
        monitor_status_priority: priority,
        monitor_status_is_operational: is_operational,
        is_reachable: group.is_reachable,
        last_polled_at: group.has_been_polled.then_some(contact),
        last_seen_at: group.has_been_seen.then_some(contact),
        monitoring_method: group.monitoring_method.clone(),
        device_count: group.device_count,
    }
}

/// What a device's own polls say of it: the last verdict, and when it was last asked and last
/// answered.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct LastPolls {
    /// The last verdict, if a probe gave one.
    pub is_reachable: Option<bool>,
    /// When it was last polled, whatever came of it.
    pub polled_at: Option<DateTime<Utc>>,
    /// When it last answered.
    pub seen_at: Option<DateTime<Utc>>,
    /// How often it is polled; every five minutes when nothing says.
    pub interval_in_minutes: Option<f64>,
}

/// Whether a device its probe polls answers (`DeviceReachabilityUtil.getReachability`): as the
/// last verdict says; without one, as long as its last contact is no older than three polls, or
/// ten minutes.
pub(crate) fn reachability_by_polls(polls: LastPolls, now: DateTime<Utc>) -> Reachability {
    match polls.is_reachable {
        Some(false) => return Reachability::Down,
        Some(true) => return Reachability::Up,
        None => {}
    }
    let Some(seen) = polls.seen_at else {
        return if polls.polled_at.is_some() {
            Reachability::Down
        } else {
            Reachability::Pending
        };
    };
    let contact = polls.polled_at.map_or(seen, |polled| polled.max(seen));
    let interval = polls
        .interval_in_minutes
        .filter(|minutes| minutes.is_finite() && *minutes > 0.0)
        .map_or(
            DEFAULT_DEVICE_POLLING_INTERVAL_IN_MINUTES as f64,
            |minutes| minutes.max(1.0),
        );
    let window = (interval * DEVICE_MISSED_POLL_ALLOWANCE as f64)
        .max(DEVICE_MIN_STALE_WINDOW_IN_MINUTES as f64);
    if (now - contact).num_milliseconds() as f64 > window * 60_000.0 {
        Reachability::Down
    } else {
        Reachability::Up
    }
}

/// `DeviceReachabilityUtil.getStatus` of a vote (its polling interval unknown: the default).
pub fn reachability_of(state: &DeviceHealthState, now: DateTime<Utc>) -> Reachability {
    if is_monitor_backed(state.monitoring_method.as_deref()) {
        // A vote's monitor-backed stamp is read before reachability; none here is Pending.
        return Reachability::Pending;
    }
    let polls = LastPolls {
        is_reachable: state.is_reachable,
        polled_at: state.last_polled_at,
        seen_at: state.last_seen_at,
        interval_in_minutes: None,
    };
    reachability_by_polls(polls, now)
}

/// One rung of the project's status ladder (`RollupStatusOption`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RollupStatusOption {
    /// The status.
    pub monitor_status_id: Uuid,
    /// Its priority: the higher, the worse.
    pub priority: i64,
}

/// The project's operational, degraded and offline statuses (`RollupStatusLadder`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RollupStatusLadder {
    /// The operational status.
    pub operational: Option<RollupStatusOption>,
    /// The worst status that is neither operational nor offline, below offline.
    pub degraded: Option<RollupStatusOption>,
    /// The offline status.
    pub offline: Option<RollupStatusOption>,
}

/// A site's health policy (`SiteHealthRollupPolicy`): anything else reads as the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiteHealthRollupPolicy {
    /// The worst status any device reports wins.
    WorstStatus,
    /// The share of devices down picks offline, degraded or operational.
    PercentThreshold,
}

impl SiteHealthRollupPolicy {
    /// `parseSiteHealthRollupPolicy`.
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some("PercentThreshold") => Self::PercentThreshold,
            _ => Self::WorstStatus,
        }
    }
}

fn positive_count(value: i64) -> i64 {
    value.max(0)
}

fn device_count_of(state: &DeviceHealthState) -> i64 {
    if state.device_count <= 0 {
        1
    } else {
        state.device_count
    }
}

/// The worst status the votes give (`worstStatus`); the operational status when nothing votes
/// but devices under maintenance are held back.
pub fn worst_status(
    states: &[DeviceHealthState],
    ladder: &RollupStatusLadder,
    suppressed_device_count: i64,
    now: DateTime<Utc>,
) -> Option<Uuid> {
    let mut winner: Option<RollupStatusOption> = None;
    for state in states {
        let candidate = match (
            is_monitor_backed(state.monitoring_method.as_deref()),
            state.monitor_status_id,
            state.monitor_status_priority,
        ) {
            (true, Some(id), Some(priority)) => Some(RollupStatusOption {
                monitor_status_id: id,
                priority,
            }),
            _ => match reachability_of(state, now) {
                Reachability::Pending => continue,
                Reachability::Up => ladder.operational,
                Reachability::Down => ladder.offline,
            },
        };
        let Some(candidate) = candidate else {
            continue;
        };
        if winner.is_none_or(|winner| candidate.priority > winner.priority) {
            winner = Some(candidate);
        }
    }
    if winner.is_none() && positive_count(suppressed_device_count) > 0 {
        return ladder.operational.map(|rung| rung.monitor_status_id);
    }
    winner.map(|winner| winner.monitor_status_id)
}

/// How many devices vote, and how many of them are down (`DeviceHealthShare`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeviceHealthShare {
    /// Devices with a verdict, those under maintenance included.
    pub reporting_device_count: i64,
    /// Of them, those not operational.
    pub non_operational_device_count: i64,
    /// The share down, in percent.
    pub non_operational_percent: f64,
}

/// `deviceHealthShare`.
pub fn device_health_share(
    states: &[DeviceHealthState],
    suppressed_device_count: i64,
    now: DateTime<Utc>,
) -> DeviceHealthShare {
    let mut reporting = positive_count(suppressed_device_count);
    let mut non_operational = 0;
    for state in states {
        let count = device_count_of(state);
        if is_monitor_backed(state.monitoring_method.as_deref())
            && state.monitor_status_id.is_some()
        {
            if let Some(is_operational) = state.monitor_status_is_operational {
                reporting += count;
                if !is_operational {
                    non_operational += count;
                }
                continue;
            }
        }
        match reachability_of(state, now) {
            Reachability::Pending => {}
            Reachability::Up => reporting += count,
            Reachability::Down => {
                reporting += count;
                non_operational += count;
            }
        }
    }
    DeviceHealthShare {
        reporting_device_count: reporting,
        non_operational_device_count: non_operational,
        non_operational_percent: if reporting > 0 {
            non_operational as f64 / reporting as f64 * 100.0
        } else {
            0.0
        },
    }
}

/// The devices with a verdict (`reportingDeviceCount`).
pub fn reporting_device_count(states: &[DeviceHealthState], now: DateTime<Utc>) -> i64 {
    device_health_share(states, 0, now).reporting_device_count
}

/// `normalizeThresholdPercent`.
fn normalize_threshold_percent(value: Option<i64>) -> f64 {
    value.map_or(DEFAULT_SITE_OFFLINE_THRESHOLD_PERCENT, |value| {
        (value as f64).clamp(0.0, 100.0)
    })
}

/// `percentThresholdStatus`.
pub fn percent_threshold_status(
    states: &[DeviceHealthState],
    ladder: &RollupStatusLadder,
    offline_threshold_percent: Option<i64>,
    suppressed_device_count: i64,
    now: DateTime<Utc>,
) -> Option<Uuid> {
    let share = device_health_share(states, suppressed_device_count, now);
    let id = |rung: Option<RollupStatusOption>| rung.map(|rung| rung.monitor_status_id);
    if share.reporting_device_count == 0 {
        return None;
    }
    if share.non_operational_device_count == 0 {
        return id(ladder.operational);
    }
    if share.non_operational_percent >= normalize_threshold_percent(offline_threshold_percent) {
        return id(ladder.offline)
            .or(id(ladder.degraded))
            .or(id(ladder.operational));
    }
    id(ladder.degraded)
        .or(id(ladder.offline))
        .or(id(ladder.operational))
}

/// `rollupStatus`.
pub fn rollup_status(
    policy: SiteHealthRollupPolicy,
    states: &[DeviceHealthState],
    ladder: &RollupStatusLadder,
    offline_threshold_percent: Option<i64>,
    suppressed_device_count: i64,
    now: DateTime<Utc>,
) -> Option<Uuid> {
    match policy {
        SiteHealthRollupPolicy::PercentThreshold => percent_threshold_status(
            states,
            ladder,
            offline_threshold_percent,
            suppressed_device_count,
            now,
        ),
        SiteHealthRollupPolicy::WorstStatus => {
            worst_status(states, ladder, suppressed_device_count, now)
        }
    }
}

/// One of a project's monitor statuses, as the rollup reads them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectStatus {
    /// The status.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// Its priority.
    pub priority: i64,
    /// Whether it is the operational state.
    pub is_operational: bool,
    /// Whether it is the offline state.
    pub is_offline: bool,
}

/// The ladder of `statuses`, in the order the project lists them: the first operational and
/// the first offline status, and the worst other status, kept below offline.
pub fn ladder_of(statuses: &[ProjectStatus]) -> RollupStatusLadder {
    let rung = |status: &ProjectStatus| RollupStatusOption {
        monitor_status_id: status.id,
        priority: status.priority,
    };
    let operational = statuses
        .iter()
        .find(|status| status.is_operational)
        .map(rung);
    let offline = statuses.iter().find(|status| status.is_offline).map(rung);
    let mut degraded: Option<RollupStatusOption> = None;
    for status in statuses {
        if !status.is_operational
            && !status.is_offline
            && degraded.is_none_or(|worst| status.priority > worst.priority)
        {
            degraded = Some(rung(status));
        }
    }
    // A middle rung above offline would turn the ladder upside down: the milder one below it.
    if let (Some(middle), Some(off)) = (degraded, offline) {
        if middle.priority >= off.priority {
            degraded = None;
            for status in statuses {
                if status.is_operational || status.is_offline || status.priority >= off.priority {
                    continue;
                }
                if degraded.is_none_or(|milder| status.priority > milder.priority) {
                    degraded = Some(rung(status));
                }
            }
        }
    }
    RollupStatusLadder {
        operational,
        degraded,
        offline,
    }
}

// ---------------------------------------------------------------------------
// The site's subtree, and what maintenance holds back.
// ---------------------------------------------------------------------------

/// `site_id` and every site below it in `project_id`.
pub async fn subtree_site_ids(
    pool: &PgPool,
    project_id: Uuid,
    site_id: Uuid,
) -> Result<Vec<Uuid>, DbError> {
    sqlx::query_scalar(
        r#"WITH RECURSIVE subtree AS (
               SELECT s."_id", 0 AS "level" FROM "NetworkSite" s
               WHERE s."_id" = $1 AND s."projectId" = $2 AND s."deletedAt" IS NULL
             UNION
               SELECT c."_id", t."level" + 1 FROM "NetworkSite" c
               JOIN subtree t ON c."parentSiteId" = t."_id"
               WHERE c."projectId" = $2 AND c."deletedAt" IS NULL AND t."level" < 64
           )
           SELECT DISTINCT "_id" FROM subtree"#,
    )
    .bind(site_id)
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(db)
}

/// The sites above `site_id`, the root first (`getAncestorIds`).
pub async fn ancestor_ids(pool: &PgPool, site_id: Uuid) -> Result<Vec<Uuid>, DbError> {
    let rows: Vec<(Uuid, i32)> = sqlx::query_as(
        r#"WITH RECURSIVE chain AS (
               SELECT s."_id", s."parentSiteId", 0 AS "level" FROM "NetworkSite" s
               WHERE s."_id" = $1 AND s."deletedAt" IS NULL
             UNION
               SELECT p."_id", p."parentSiteId", c."level" + 1 FROM "NetworkSite" p
               JOIN chain c ON p."_id" = c."parentSiteId"
               WHERE p."deletedAt" IS NULL AND c."level" < 64
           )
           SELECT "_id", "level" FROM chain WHERE "level" > 0 ORDER BY "level" DESC"#,
    )
    .bind(site_id)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let mut seen = HashSet::new();
    Ok(rows
        .into_iter()
        .map(|(id, _)| id)
        .filter(|id| *id != site_id && seen.insert(*id))
        .collect())
}

/// The project's scheduled maintenance states an event is in progress in
/// (`ScheduledMaintenanceStartUtil.getInProgressStateIds`): the ongoing state, and each state
/// of the project's own whose nearest built-in state before it is the ongoing one.
async fn in_progress_maintenance_state_ids(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<Uuid>, DbError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "isScheduledState", "isOngoingState", "isEndedState", "isResolvedState"
           FROM "ScheduledMaintenanceState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let mut in_progress = Vec::new();
    let mut last_built_in_is_ongoing = false;
    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(db)?;
        let scheduled: bool = row.try_get("isScheduledState").map_err(db)?;
        let ongoing: bool = row.try_get("isOngoingState").map_err(db)?;
        let ended: bool = row.try_get("isEndedState").map_err(db)?;
        let resolved: bool = row.try_get("isResolvedState").map_err(db)?;
        if ongoing {
            in_progress.push(id);
        }
        if scheduled || ongoing || ended || resolved {
            last_built_in_is_ongoing = ongoing && !scheduled && !ended && !resolved;
        } else if last_built_in_is_ongoing {
            in_progress.push(id);
        }
    }
    Ok(in_progress)
}

/// The sites of `project_id` an ongoing maintenance window covers: every site attached to an
/// event in progress, and every site below them (`getSiteIdsUnderOngoingMaintenance`). A read
/// that fails suppresses nothing.
pub async fn sites_under_ongoing_maintenance(pool: &PgPool, project_id: Uuid) -> HashSet<Uuid> {
    let resolved = async {
        let states = in_progress_maintenance_state_ids(pool, project_id).await?;
        if states.is_empty() {
            return Ok::<_, DbError>(HashSet::new());
        }
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"WITH RECURSIVE attached AS (
                   SELECT DISTINCT j."networkSiteId" AS "_id", 0 AS "level"
                   FROM "ScheduledMaintenanceNetworkSite" j
                   JOIN "ScheduledMaintenance" m ON m."_id" = j."scheduledMaintenanceId"
                   JOIN "NetworkSite" s ON s."_id" = j."networkSiteId"
                   WHERE m."projectId" = $1 AND m."deletedAt" IS NULL
                     AND m."currentScheduledMaintenanceStateId" = ANY($2)
                     AND s."projectId" = $1 AND s."deletedAt" IS NULL
                 UNION
                   SELECT c."_id", a."level" + 1 FROM "NetworkSite" c
                   JOIN attached a ON c."parentSiteId" = a."_id"
                   WHERE c."projectId" = $1 AND c."deletedAt" IS NULL AND a."level" < 64
               )
               SELECT DISTINCT "_id" FROM attached"#,
        )
        .bind(project_id)
        .bind(&states)
        .fetch_all(pool)
        .await
        .map_err(db)?;
        Ok(ids.into_iter().collect())
    };
    match resolved.await {
        Ok(ids) => ids,
        Err(err) => {
            tracing::error!(
                "NetworkSiteMaintenanceSuppression: could not resolve ongoing maintenance for project {project_id}; treating nothing as suppressed: {err}"
            );
            HashSet::new()
        }
    }
}

/// The project's monitor statuses, in the order the project lists them (by priority).
pub async fn project_statuses(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<ProjectStatus>, DbError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "priority", "isOperationalState", "isOfflineState"
           FROM "MonitorStatus"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "priority" ASC, "createdAt" ASC, "_id" ASC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    rows.iter()
        .map(|row| {
            Ok(ProjectStatus {
                id: row.try_get("_id").map_err(db)?,
                name: row.try_get("name").map_err(db)?,
                priority: i64::from(row.try_get::<i32, _>("priority").map_err(db)?),
                is_operational: row.try_get("isOperationalState").map_err(db)?,
                is_offline: row.try_get("isOfflineState").map_err(db)?,
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// One site's rollup (`recomputeRollupForSite`).
// ---------------------------------------------------------------------------

/// What a rollup writes through: the records' service (the alert's pipeline), and whether the
/// server opens alerts on its own (`DISABLE_AUTOMATIC_ALERT_CREATION`).
#[derive(Clone, Copy)]
pub struct SiteRollupWriter<'a> {
    /// The records' service, hooks and all.
    pub service: &'a PgService,
    /// The service's pool.
    pub pool: &'a PgPool,
    /// Whether the server opens no alert on its own.
    pub alerts_disabled: bool,
}

impl std::fmt::Debug for SiteRollupWriter<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SiteRollupWriter")
            .field("alerts_disabled", &self.alerts_disabled)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
struct SiteForRollup {
    id: Uuid,
    project_id: Uuid,
    current_status_id: Option<Uuid>,
    name: Option<String>,
    should_alert: bool,
    alert_severity_id: Option<Uuid>,
    current_alert_id: Option<Uuid>,
    policy: SiteHealthRollupPolicy,
    offline_threshold_percent: Option<i64>,
}

impl SiteForRollup {
    fn label(&self) -> String {
        self.name
            .clone()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| self.id.to_string())
    }
}

/// What a rollup did to its site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiteRollupOutcome {
    /// No such site, or it was deleted.
    NoSite,
    /// Its status stands; only when it rolled up, and when it is next due, are written.
    Unchanged,
    /// Its status moved to the one named.
    Changed(Uuid),
    /// Nothing at it reports any more: it went back to no status.
    Cleared,
}

/// The site's columns of the rollup, past its hooks (`updateColumnsByIdWithoutHooks`).
async fn write_site_columns(
    pool: &PgPool,
    site_id: Uuid,
    status: Option<Option<Uuid>>,
    now: DateTime<Utc>,
    due_at: DateTime<Utc>,
) -> Result<(), DbError> {
    sqlx::query(
        r#"UPDATE "NetworkSite"
           SET "currentMonitorStatusId" = CASE WHEN $2 THEN $3 ELSE "currentMonitorStatusId" END,
               "lastRollupAt" = $4,
               "nextRollupDueAt" = $5,
               "updatedAt" = now(),
               "version" = "version" + 1
           WHERE "_id" = $1"#,
    )
    .bind(site_id)
    .bind(status.is_some())
    .bind(status.flatten())
    .bind(now)
    .bind(due_at)
    .execute(pool)
    .await
    .map_err(db)?;
    Ok(())
}

async fn write_site_alert(
    pool: &PgPool,
    site_id: Uuid,
    alert: Option<Uuid>,
) -> Result<(), DbError> {
    sqlx::query(
        r#"UPDATE "NetworkSite" SET "currentActiveAlertId" = $2, "updatedAt" = now(),
             "version" = "version" + 1
           WHERE "_id" = $1"#,
    )
    .bind(site_id)
    .bind(alert)
    .execute(pool)
    .await
    .map_err(db)?;
    Ok(())
}

fn table(name: &str) -> Result<&'static ou_schema_ir::PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::NotFound(format!("{name} is no table of the schema")))
}

/// Every open timeline row of the site, ended at `now`, through the service.
async fn end_open_timeline_rows(
    writer: &SiteRollupWriter<'_>,
    site_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), DbError> {
    let open: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "NetworkSiteStatusTimeline"
           WHERE "siteId" = $1 AND "endsAt" IS NULL AND "deletedAt" IS NULL"#,
    )
    .bind(site_id)
    .fetch_all(writer.pool)
    .await
    .map_err(db)?;
    if open.is_empty() {
        return Ok(());
    }
    let timeline = table("NetworkSiteStatusTimeline")?;
    let root = InteractionProps::root();
    for row_id in open {
        let mut data = Map::new();
        data.insert("endsAt".to_string(), json!(now.to_rfc3339()));
        writer
            .service
            .update_one_by_id(timeline, row_id, data, None, &root)
            .await?;
    }
    Ok(())
}

/// The root cause of an alert resolved because nothing at its site reports any more
/// (`getNothingReportsRootCause`).
pub fn nothing_reports_root_cause(site_name: &str) -> String {
    FeedMarkdown::builder()
        .lit("No device at network site **")
        .text(site_name)
        .lit("** reports a status any more: the monitors behind its devices have their monitoring turned off, are archived or were deleted. This alert was set to resolve on its own once the site recovered, and nothing checks the site now, so it was resolved now. If a device at the site reports a problem again, a new alert is opened.")
        .build()
        .into_string()
}

/// Moves `alert_id` to the project's resolved state with `root_cause`, unless it is there
/// already or was deleted (`resolveSiteAlert`).
async fn resolve_site_alert(
    writer: &SiteRollupWriter<'_>,
    project_id: Uuid,
    alert_id: Uuid,
    root_cause: &str,
) -> Result<(), DbError> {
    let current: Option<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "currentAlertStateId" FROM "Alert" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(alert_id)
    .fetch_optional(writer.pool)
    .await
    .map_err(db)?;
    let Some(current) = current else {
        // Deleted by hand: nothing to resolve.
        return Ok(());
    };
    let resolved: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "AlertState"
           WHERE "projectId" = $1 AND "isResolvedState" = TRUE AND "deletedAt" IS NULL
           ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(writer.pool)
    .await
    .map_err(db)?;
    let resolved = resolved
        .ok_or_else(|| DbError::BadData("No resolved state found for the project".to_string()))?;
    if current == Some(resolved) {
        // Resolved by hand already.
        return Ok(());
    }
    let mut data = Map::new();
    data.insert("alertId".to_string(), json!(alert_id.to_string()));
    data.insert("alertStateId".to_string(), json!(resolved.to_string()));
    data.insert("projectId".to_string(), json!(project_id.to_string()));
    data.insert("rootCause".to_string(), json!(root_cause));
    writer
        .service
        .create(
            table("AlertStateTimeline")?,
            data,
            &InteractionProps::root(),
            vec![],
        )
        .await?;
    Ok(())
}

/// The site's owners, as an alert's create hands them over (`HandedOverOwners`). A read that
/// fails raises the alert without them.
async fn site_owners_misc(pool: &PgPool, site: &SiteForRollup) -> Map<String, Value> {
    let read = async {
        let users: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "userId" FROM "NetworkSiteOwnerUser"
               WHERE "networkSiteId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC, "_id" ASC"#,
        )
        .bind(site.id)
        .bind(site.project_id)
        .fetch_all(pool)
        .await?;
        let teams: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "teamId" FROM "NetworkSiteOwnerTeam"
               WHERE "networkSiteId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC, "_id" ASC"#,
        )
        .bind(site.id)
        .bind(site.project_id)
        .fetch_all(pool)
        .await?;
        Ok::<_, sqlx::Error>((users, teams))
    };
    let mut misc = Map::new();
    match read.await {
        Ok((users, teams)) if !users.is_empty() || !teams.is_empty() => {
            let ids = |ids: Vec<Uuid>| {
                Value::Array(
                    ids.into_iter()
                        .map(|id| json!({"_type": "ObjectID", "value": id.to_string()}))
                        .collect(),
                )
            };
            misc.insert("ownerUsers".to_string(), ids(users));
            misc.insert("ownerTeams".to_string(), ids(teams));
            misc.insert("notifyOwners".to_string(), Value::Bool(true));
        }
        Ok(_) => {}
        Err(err) => tracing::error!(
            "Network site alerting: could not read the owners of site {}; its alert is raised without them: {err}",
            site.id
        ),
    }
    misc
}

/// Opens or resolves the site's alert for a transition to `new_status`
/// (`syncSiteAlertForStatusTransition`): transitions only.
async fn sync_site_alert(
    writer: &SiteRollupWriter<'_>,
    site: &SiteForRollup,
    new_status: &ProjectStatus,
) -> Result<(), DbError> {
    if new_status.is_operational {
        let Some(alert_id) = site.current_alert_id else {
            return Ok(());
        };
        let status_name = if new_status.name.is_empty() {
            "an operational status"
        } else {
            new_status.name.as_str()
        };
        let root_cause = FeedMarkdown::builder()
            .lit("**Recovered:** Network site **")
            .text(
                site.name
                    .as_deref()
                    .filter(|name| !name.is_empty())
                    .unwrap_or("site"),
            )
            .lit("** rolled back up to ")
            .text(status_name)
            .lit(".")
            .build()
            .into_string();
        resolve_site_alert(writer, site.project_id, alert_id, &root_cause).await?;
        write_site_alert(writer.pool, site.id, None).await?;
        return Ok(());
    }
    // Degrading between two unhealthy statuses keeps the alert open.
    if !site.should_alert || site.current_alert_id.is_some() || writer.alerts_disabled {
        return Ok(());
    }
    let severity = match site.alert_severity_id {
        Some(severity) => Some(severity),
        None => sqlx::query_scalar(
            r#"SELECT "_id" FROM "AlertSeverity"
               WHERE "projectId" = $1 AND "isArchived" = false AND "deletedAt" IS NULL
               ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC LIMIT 1"#,
        )
        .bind(site.project_id)
        .fetch_optional(writer.pool)
        .await
        .map_err(db)?,
    };
    let Some(severity) = severity else {
        tracing::warn!(
            "Network site alerting: project {} has no alert severity; skipping site alert.",
            site.project_id
        );
        return Ok(());
    };
    let status_name = if new_status.name.is_empty() {
        "Unhealthy"
    } else {
        new_status.name.as_str()
    };
    let label = site.label();
    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(site.project_id.to_string()));
    data.insert(
        "title".to_string(),
        json!(format!("Network site {label} is {status_name}")),
    );
    data.insert(
        "description".to_string(),
        json!(FeedMarkdown::builder()
            .lit("The health rollup of network site **")
            .text(&label)
            .lit("** changed to **")
            .text(status_name)
            .lit("**, rolled up from the devices at this site and every site below it. This alert auto-resolves when the site rolls back up to an operational status.")
            .build()
            .into_string()),
    );
    data.insert("alertSeverityId".to_string(), json!(severity.to_string()));
    data.insert(
        "rootCause".to_string(),
        json!(FeedMarkdown::builder()
            .lit("Network site **")
            .text(&label)
            .lit("** rolled up to **")
            .text(status_name)
            .lit("**.")
            .build()
            .into_string()),
    );
    let mut create = CreateBy::new(data, InteractionProps::root());
    create.misc_data_props = site_owners_misc(writer.pool, site).await;
    let created = writer.service.create_with(table("Alert")?, create).await?;
    let alert_id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok());
    if let Some(alert_id) = alert_id {
        write_site_alert(writer.pool, site.id, Some(alert_id)).await?;
    }
    Ok(())
}

/// Rolls up one site from its whole subtree, as of `now` (`recomputeRollupForSite`).
pub async fn recompute_rollup_for_site(
    writer: &SiteRollupWriter<'_>,
    site_id: Uuid,
    now: DateTime<Utc>,
) -> Result<SiteRollupOutcome, DbError> {
    let pool = writer.pool;
    let row = sqlx::query(
        r#"SELECT "_id", "projectId", "currentMonitorStatusId", "name", "shouldAlertWhenUnhealthy",
                  "alertSeverityId", "currentActiveAlertId", "healthRollupPolicy",
                  "offlineThresholdPercent"
           FROM "NetworkSite" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(site_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let Some(row) = row else {
        return Ok(SiteRollupOutcome::NoSite);
    };
    let site = SiteForRollup {
        id: site_id,
        project_id: row.try_get("projectId").map_err(db)?,
        current_status_id: row.try_get("currentMonitorStatusId").map_err(db)?,
        name: row.try_get("name").map_err(db)?,
        should_alert: row.try_get("shouldAlertWhenUnhealthy").map_err(db)?,
        alert_severity_id: row.try_get("alertSeverityId").map_err(db)?,
        current_alert_id: row.try_get("currentActiveAlertId").map_err(db)?,
        policy: SiteHealthRollupPolicy::parse(
            row.try_get::<Option<String>, _>("healthRollupPolicy")
                .map_err(db)?
                .as_deref(),
        ),
        offline_threshold_percent: row
            .try_get::<Option<i32>, _>("offlineThresholdPercent")
            .map_err(db)?
            .map(i64::from),
    };

    let subtree = subtree_site_ids(pool, site.project_id, site.id).await?;
    let maintained = sites_under_ongoing_maintenance(pool, site.project_id).await;
    // A site under maintenance shows the planned outage: it suppresses nothing.
    let suppresses = !maintained.contains(&site.id) && !maintained.is_empty();
    let (contributing, suppressed): (Vec<Uuid>, Vec<Uuid>) = if suppresses {
        subtree.iter().partition(|id| !maintained.contains(id))
    } else {
        (subtree.clone(), Vec::new())
    };
    let groups = health_groups_for_sites(pool, site.project_id, &contributing, now).await?;
    let due_at = next_rollup_due_at(&site.id.to_string(), &groups, now);
    let suppressed_groups = if suppressed.is_empty() {
        Vec::new()
    } else {
        health_groups_for_sites(pool, site.project_id, &suppressed, now).await?
    };
    let statuses = project_statuses(pool, site.project_id).await?;
    let by_id: HashMap<Uuid, &ProjectStatus> =
        statuses.iter().map(|status| (status.id, status)).collect();
    let ladder = ladder_of(&statuses);
    let vote = |group: &DeviceHealthGroup| {
        let status = group.monitor_status_id.and_then(|id| by_id.get(&id));
        rollup_state_for_group(
            group,
            status.map(|status| status.priority),
            status.map(|status| status.is_operational),
            now,
        )
    };
    let states: Vec<DeviceHealthState> = groups.iter().map(vote).collect();
    let suppressed_states: Vec<DeviceHealthState> = suppressed_groups.iter().map(vote).collect();
    let suppressed_count = reporting_device_count(&suppressed_states, now);
    let rolled_up = rollup_status(
        site.policy,
        &states,
        &ladder,
        site.offline_threshold_percent,
        suppressed_count,
        now,
    );

    // Devices, and not one reports anything: the status they last rolled up to is frozen.
    if rolled_up.is_none()
        && site.current_status_id.is_some()
        && !states.is_empty()
        && !statuses.is_empty()
        && suppressed_count == 0
        && reporting_device_count(&states, now) == 0
    {
        write_site_columns(pool, site.id, Some(None), now, due_at).await?;
        end_open_timeline_rows(writer, site.id, now).await?;
        if let Some(alert_id) = site.current_alert_id {
            let resolved = resolve_site_alert(
                writer,
                site.project_id,
                alert_id,
                &nothing_reports_root_cause(
                    site.name
                        .as_deref()
                        .filter(|name| !name.is_empty())
                        .unwrap_or("site"),
                ),
            )
            .await;
            match resolved {
                Ok(()) => write_site_alert(pool, site.id, None).await?,
                Err(err) => tracing::error!(
                    "Network site rollup: error resolving the alert of site {}, which nothing reports on any more: {err}",
                    site.id
                ),
            }
        }
        return Ok(SiteRollupOutcome::Cleared);
    }

    let new_status = match rolled_up {
        Some(status) if Some(status) != site.current_status_id => status,
        _ => {
            write_site_columns(pool, site.id, None, now, due_at).await?;
            return Ok(SiteRollupOutcome::Unchanged);
        }
    };
    write_site_columns(pool, site.id, Some(Some(new_status)), now, due_at).await?;
    end_open_timeline_rows(writer, site.id, now).await?;
    let mut timeline = Map::new();
    timeline.insert("projectId".to_string(), json!(site.project_id.to_string()));
    timeline.insert("siteId".to_string(), json!(site.id.to_string()));
    timeline.insert("monitorStatusId".to_string(), json!(new_status.to_string()));
    timeline.insert("startsAt".to_string(), json!(now.to_rfc3339()));
    writer
        .service
        .create(
            table("NetworkSiteStatusTimeline")?,
            timeline,
            &InteractionProps::root(),
            vec![],
        )
        .await?;
    // Alert bookkeeping never breaks the rollup.
    if let Some(status) = by_id.get(&new_status) {
        if let Err(err) = sync_site_alert(writer, &site, status).await {
            tracing::error!(
                "Network site rollup: error syncing alert for site {}: {err}",
                site.id
            );
        }
    }
    Ok(SiteRollupOutcome::Changed(new_status))
}

// ---------------------------------------------------------------------------
// Which sites, and when.
// ---------------------------------------------------------------------------

/// A site and its project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SiteOfProject {
    /// The site.
    pub site_id: Uuid,
    /// Its project.
    pub project_id: Uuid,
}

/// The sites the stale-rollup sweep rolls up, at most `limit` (`findSitesDueForRollup`): every
/// site never rolled up, the oldest first, then the sites whose rollup is due, the longest due
/// first.
pub async fn find_sites_due_for_rollup(
    pool: &PgPool,
    limit: i64,
    now: DateTime<Utc>,
) -> Result<Vec<SiteOfProject>, DbError> {
    let never: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "_id", "projectId" FROM "NetworkSite"
           WHERE "deletedAt" IS NULL AND "lastRollupAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC LIMIT $1"#,
    )
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let remaining = limit - i64::try_from(never.len()).unwrap_or(limit);
    let due: Vec<(Uuid, Uuid)> = if remaining > 0 {
        sqlx::query_as(
            r#"SELECT "_id", "projectId" FROM "NetworkSite"
               WHERE "deletedAt" IS NULL AND "nextRollupDueAt" <= GREATEST($1, now())
                 AND "lastRollupAt" IS NOT NULL
               ORDER BY "nextRollupDueAt" ASC, "_id" ASC LIMIT $2"#,
        )
        .bind(now)
        .bind(remaining)
        .fetch_all(pool)
        .await
        .map_err(db)?
    } else {
        Vec::new()
    };
    Ok(never
        .into_iter()
        .chain(due)
        .map(|(site_id, project_id)| SiteOfProject {
            site_id,
            project_id,
        })
        .collect())
}

/// Makes `site_id` due at once, for the sweep to try again after its rollup failed
/// (`markRollupDueNow`). Never fails.
pub async fn mark_rollup_due_now(pool: &PgPool, site_id: Uuid) {
    if let Err(err) =
        sqlx::query(r#"UPDATE "NetworkSite" SET "nextRollupDueAt" = now() WHERE "_id" = $1"#)
            .bind(site_id)
            .execute(pool)
            .await
    {
        tracing::error!(
            "NetworkSiteService: could not mark site {site_id} due for the stale-rollup sweep after its rollup failed: {err}"
        );
    }
}

/// Has `site_ids` of `project_id`, and every site above them, rolled up by the project's rollup
/// job (`requestRollupsForSitesAndAncestors`): they are made due now, and the job is queued,
/// one per project per burst. Never fails: the stale-rollup sweep is the backstop.
pub async fn request_rollups_for_sites_and_ancestors(
    pool: &PgPool,
    project_id: Uuid,
    site_ids: &[Uuid],
) {
    if site_ids.is_empty() {
        return;
    }
    let marked = sqlx::query(
        r#"WITH RECURSIVE chain AS (
               SELECT s."_id", s."parentSiteId", 0 AS "level" FROM "NetworkSite" s
               WHERE s."_id" = ANY($2) AND s."projectId" = $1 AND s."deletedAt" IS NULL
             UNION
               SELECT p."_id", p."parentSiteId", c."level" + 1 FROM "NetworkSite" p
               JOIN chain c ON p."_id" = c."parentSiteId"
               WHERE p."projectId" = $1 AND p."deletedAt" IS NULL AND c."level" < 64
           )
           UPDATE "NetworkSite" SET "nextRollupDueAt" = now()
           WHERE "_id" IN (SELECT "_id" FROM chain) AND "nextRollupDueAt" > now()"#,
    )
    .bind(project_id)
    .bind(site_ids)
    .execute(pool)
    .await;
    if let Err(err) = marked {
        tracing::error!(
            "NetworkSiteService: could not mark the sites of project {project_id} due for their rollup: {err}"
        );
        return;
    }
    let queue = PgJobQueue::new(pool.clone());
    let bucket = Utc::now().timestamp() / ROLLUP_JOB_BURST_SECONDS;
    let mut job = EnqueueJob::new(
        "Worker",
        json!({
            "jobName": NETWORK_SITE_ROLLUP_JOB,
            "data": { "projectId": project_id.to_string() },
        }),
    );
    job.idempotency_key = Some(format!("network-site-rollup:{project_id}:{bucket}"));
    if let Err(err) = queue.enqueue(&job).await {
        tracing::warn!(
            "NetworkSiteService: could not queue the rollup job of project {project_id}; the stale-rollup sweep rolls its sites up: {err}"
        );
    }
}

/// What a run of rollups did (`SiteRollupRun`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SiteRollupRun {
    /// Sites rolled up.
    pub rolled_up: u64,
    /// Sites whose rollup failed: each made due at once.
    pub failed: u64,
    /// Sites not reached before the deadline: still due.
    pub not_reached: Vec<Uuid>,
}

/// Rolls up each of `site_ids` once, and with `with_ancestors` every site above them once too,
/// the deepest first (`recomputeRollupsForSitesAndAncestors`), stopping between sites once
/// `out_of_time` says so. A site whose rollup fails is logged, made due at once, and the rest go
/// on.
pub async fn recompute_rollups(
    writer: &SiteRollupWriter<'_>,
    site_ids: &[Uuid],
    with_ancestors: bool,
    now: &(dyn Fn() -> DateTime<Utc> + Sync),
    out_of_time: &(dyn Fn() -> bool + Sync),
) -> SiteRollupRun {
    let mut depth_of: Vec<(Uuid, usize)> = Vec::new();
    let mut known: HashSet<Uuid> = HashSet::new();
    for site_id in site_ids {
        // There already, as a site above one before it, or asked twice.
        if known.contains(site_id) {
            continue;
        }
        let ancestors = if with_ancestors {
            match ancestor_ids(writer.pool, *site_id).await {
                Ok(ancestors) => ancestors,
                Err(err) => {
                    tracing::error!(
                        "NetworkSiteService.recomputeRollupsForSitesAndAncestors: could not read the sites above site {site_id}, so it is rolled up without them: {err}"
                    );
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        known.insert(*site_id);
        depth_of.push((*site_id, ancestors.len()));
        // The root first: each ancestor's index is its depth.
        for (depth, ancestor) in ancestors.iter().enumerate() {
            if known.insert(*ancestor) {
                depth_of.push((*ancestor, depth));
            }
        }
    }
    // The deepest first; sites at one depth in the order they came.
    depth_of.sort_by_key(|a| std::cmp::Reverse(a.1));
    let mut run = SiteRollupRun::default();
    for (index, (site_id, _)) in depth_of.iter().enumerate() {
        if out_of_time() {
            run.not_reached = depth_of[index..].iter().map(|(id, _)| *id).collect();
            return run;
        }
        match recompute_rollup_for_site(writer, *site_id, now()).await {
            Ok(_) => run.rolled_up += 1,
            Err(err) => {
                tracing::error!(
                    "NetworkSiteService.recomputeRollupsForSitesAndAncestors: rollup failed for site {site_id}: {err}"
                );
                run.failed += 1;
                mark_rollup_due_now(writer.pool, *site_id).await;
            }
        }
    }
    run
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        at_ms(1_800_000_000_000)
    }

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn status(n: u128, priority: i64, operational: bool, offline: bool) -> ProjectStatus {
        ProjectStatus {
            id: id(n),
            name: format!("s{n}"),
            priority,
            is_operational: operational,
            is_offline: offline,
        }
    }

    fn probe_group(
        reachable: Option<bool>,
        seen: bool,
        stale: bool,
        count: i64,
    ) -> DeviceHealthGroup {
        DeviceHealthGroup {
            monitoring_method: Some("Probe".to_string()),
            is_reachable: reachable,
            has_been_polled: seen,
            has_been_seen: seen,
            is_stale: stale,
            device_count: count,
            ..DeviceHealthGroup::default()
        }
    }

    #[test]
    fn the_safety_net_phase_is_node_s_fnv_1a() {
        // FNV-1a of "a" is 0xe40c292c; of "" the offset basis.
        assert_eq!(safety_net_phase_ms(""), 0x811c_9dc5_i64 % safety_net_ms());
        assert_eq!(safety_net_phase_ms("a"), 0xe40c_292c_i64 % safety_net_ms());
        let site = "5e100000-0000-4000-8000-000000000001";
        let next = next_safety_net_at(site, now());
        assert!(next > now() && next <= now() + Duration::hours(12));
        assert_eq!(
            (next.timestamp_millis() - safety_net_phase_ms(site)).rem_euclid(safety_net_ms()),
            0
        );
    }

    #[test]
    fn a_device_on_the_freshness_fallback_makes_the_site_due_when_it_goes_stale() {
        let fresh_until = now() + Duration::minutes(7);
        let mut fallback = probe_group(None, true, false, 3);
        fallback.fresh_until = Some(fresh_until);
        assert_eq!(
            next_rollup_due_at("s", &[fallback.clone()], now()),
            fresh_until
        );
        // A verdict, or a monitor's stamp, changes only with an event.
        let mut answered = fallback.clone();
        answered.is_reachable = Some(true);
        assert_eq!(
            next_rollup_due_at("s", &[answered], now()),
            next_safety_net_at("s", now())
        );
        let mut past = fallback;
        past.fresh_until = Some(now() - Duration::minutes(1));
        assert_eq!(next_rollup_due_at("s", &[past], now()), now());
    }

    #[test]
    fn the_ladder_keeps_the_middle_rung_below_offline() {
        let statuses = [
            status(1, 1, true, false),
            status(2, 2, false, false),
            status(3, 3, false, true),
            status(4, 4, false, false),
        ];
        let ladder = ladder_of(&statuses);
        assert_eq!(ladder.operational.map(|r| r.monitor_status_id), Some(id(1)));
        assert_eq!(ladder.offline.map(|r| r.monitor_status_id), Some(id(3)));
        // "Critical" above Offline is not the middle rung: the milder one below is.
        assert_eq!(ladder.degraded.map(|r| r.monitor_status_id), Some(id(2)));
    }

    #[test]
    fn worst_status_reads_monitor_stamps_and_probe_verdicts() {
        let ladder = ladder_of(&[status(1, 1, true, false), status(3, 3, false, true)]);
        let up =
            rollup_state_for_group(&probe_group(Some(true), true, false, 5), None, None, now());
        let down =
            rollup_state_for_group(&probe_group(Some(false), true, false, 1), None, None, now());
        let pending =
            rollup_state_for_group(&probe_group(None, false, false, 9), None, None, now());
        let stale = rollup_state_for_group(&probe_group(None, true, true, 1), None, None, now());
        assert_eq!(
            worst_status(std::slice::from_ref(&up), &ladder, 0, now()),
            Some(id(1))
        );
        assert_eq!(
            worst_status(&[up.clone(), down], &ladder, 0, now()),
            Some(id(3))
        );
        assert_eq!(
            worst_status(&[up.clone(), stale], &ladder, 0, now()),
            Some(id(3))
        );
        assert_eq!(
            worst_status(std::slice::from_ref(&pending), &ladder, 0, now()),
            None
        );
        // Nothing votes, but devices are held back by maintenance: operational.
        assert_eq!(worst_status(&[pending], &ladder, 2, now()), Some(id(1)));
        let stamped = DeviceHealthGroup {
            monitor_status_id: Some(id(7)),
            monitoring_method: Some("Monitor".to_string()),
            device_count: 1,
            ..DeviceHealthGroup::default()
        };
        let stamped = rollup_state_for_group(&stamped, Some(7), Some(false), now());
        assert_eq!(worst_status(&[up, stamped], &ladder, 0, now()), Some(id(7)));
    }

    #[test]
    fn a_share_of_devices_down_picks_its_rung() {
        let ladder = ladder_of(&[
            status(1, 1, true, false),
            status(2, 2, false, false),
            status(3, 3, false, true),
        ]);
        let up =
            rollup_state_for_group(&probe_group(Some(true), true, false, 6), None, None, now());
        let down =
            rollup_state_for_group(&probe_group(Some(false), true, false, 4), None, None, now());
        let policy = SiteHealthRollupPolicy::parse(Some("PercentThreshold"));
        assert_eq!(policy, SiteHealthRollupPolicy::PercentThreshold);
        let states = [up.clone(), down.clone()];
        // 40% down: degraded under the default 50%, offline at 40%.
        assert_eq!(
            rollup_status(policy, &states, &ladder, None, 0, now()),
            Some(id(2))
        );
        assert_eq!(
            rollup_status(policy, &states, &ladder, Some(40), 0, now()),
            Some(id(3))
        );
        assert_eq!(
            rollup_status(policy, &[up], &ladder, Some(40), 0, now()),
            Some(id(1))
        );
        // Maintained devices pad the denominator: 4 of 14 is under 40%.
        assert_eq!(
            rollup_status(policy, &states, &ladder, Some(40), 4, now()),
            Some(id(2))
        );
        assert_eq!(
            SiteHealthRollupPolicy::parse(Some("ThresholdPercent")),
            SiteHealthRollupPolicy::WorstStatus
        );
        let _ = down;
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn coverage_push_site_rollup_alerts_maintenance_and_ancestors_pg() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let uid = Uuid::new_v4();
        let team_id = Uuid::new_v4();
        let probe_id = Uuid::new_v4();
        let op_status = Uuid::new_v4();
        let off_status = Uuid::new_v4();
        let sev_id = Uuid::new_v4();
        let created_alert_state = Uuid::new_v4();
        let resolved_alert_state = Uuid::new_v4();
        let parent_site = Uuid::new_v4();
        let child_site = Uuid::new_v4();
        let maint_site = Uuid::new_v4();
        let maint_state = Uuid::new_v4();
        let sfx = pid.simple().to_string();

        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'RollCo', $2, 1)"#)
            .bind(pid).bind(format!("rc-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version") VALUES ($1, 'r@acme.test', 'R', $2, 1)"#)
            .bind(uid).bind(format!("ru-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'NetOps', $3, 1)"#)
            .bind(team_id).bind(pid).bind(format!("rt-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "Probe" ("_id", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe", "version") VALUES ($1, $2, 'P', $3, $3, '1.0', FALSE, 1)"#)
            .bind(probe_id).bind(pid).bind(format!("rp-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState", "version") VALUES ($1, $2, 'Operational', $3, '#00ff00', 1, TRUE, FALSE, 1)"#)
            .bind(op_status).bind(pid).bind(format!("op-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState", "version") VALUES ($1, $2, 'Offline', $3, '#ff0000', 2, FALSE, TRUE, 1)"#)
            .bind(off_status).bind(pid).bind(format!("off-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "isArchived", "version") VALUES ($1, $2, 'Crit', $3, '#ff0000', 1, FALSE, 1)"#)
            .bind(sev_id).bind(pid).bind(format!("sev-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState", "version") VALUES ($1, $2, 'Triggered', '#ff0000', 1, TRUE, FALSE, 1)"#)
            .bind(created_alert_state).bind(pid).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState", "version") VALUES ($1, $2, 'Resolved', '#00ff00', 2, FALSE, TRUE, 1)"#)
            .bind(resolved_alert_state).bind(pid).execute(&pool).await?;

        // Sites: parent -> child, plus maint_site under ongoing maintenance
        sqlx::query(
            r#"INSERT INTO "NetworkSite" ("_id", "projectId", "name", "slug", "shouldAlertWhenUnhealthy", "version")
               VALUES ($1, $2, 'HQ', $3, TRUE, 1)"#,
        )
        .bind(parent_site).bind(pid).bind(format!("hq-{sfx}")).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "NetworkSite" ("_id", "projectId", "parentSiteId", "name", "slug", "shouldAlertWhenUnhealthy", "version")
               VALUES ($1, $2, $3, 'Floor1', $4, TRUE, 1)"#,
        )
        .bind(child_site).bind(pid).bind(parent_site).bind(format!("f1-{sfx}")).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "NetworkSite" ("_id", "projectId", "parentSiteId", "name", "slug", "version")
               VALUES ($1, $2, $3, 'LabMaint', $4, 1)"#,
        )
        .bind(maint_site).bind(pid).bind(parent_site).bind(format!("lm-{sfx}")).execute(&pool).await?;

        // Site owners on child_site so site_owners_misc populates ownerUsers & ownerTeams
        sqlx::query(r#"INSERT INTO "NetworkSiteOwnerUser" ("_id", "projectId", "networkSiteId", "userId", "version") VALUES ($1, $2, $3, $4, 1)"#)
            .bind(Uuid::new_v4()).bind(pid).bind(child_site).bind(uid).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "NetworkSiteOwnerTeam" ("_id", "projectId", "networkSiteId", "teamId", "version") VALUES ($1, $2, $3, $4, 1)"#)
            .bind(Uuid::new_v4()).bind(pid).bind(child_site).bind(team_id).execute(&pool).await?;

        // Ongoing maintenance covering maint_site
        sqlx::query(r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "projectId", "name", "slug", "color", "order", "isOngoingState", "version") VALUES ($1, $2, 'Ongoing', $3, '#0000ff', 1, TRUE, 1)"#)
            .bind(maint_state).bind(pid).bind(format!("ong-{sfx}")).execute(&pool).await?;
        let maint_id = Uuid::new_v4();
        let now = Utc::now();
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenance" ("_id", "projectId", "title", "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "version")
               VALUES ($1, $2, 'Lab Maint', $3, $4, $5, $6, 1)"#,
        )
        .bind(maint_id).bind(pid).bind(format!("m-{sfx}")).bind(maint_state)
        .bind(now - Duration::minutes(10)).bind(now + Duration::hours(1))
        .execute(&pool).await?;
        let _ = sqlx::query(r#"INSERT INTO "ScheduledMaintenanceNetworkSite" ("scheduledMaintenanceId", "networkSiteId") VALUES ($1, $2)"#)
            .bind(maint_id).bind(maint_site).execute(&pool).await;

        // Offline device at child_site + offline device at maint_site (suppressed for parent_site!)
        let dev_child = Uuid::new_v4();
        let dev_maint = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "NetworkDevice"
               ("_id", "projectId", "probeId", "siteId", "name", "slug", "hostname",
                "monitoringMethod", "isReachable", "lastSnmpSeenAt", "isArchived", "version")
               VALUES ($1, $2, $3, $4, 'sw-c', $5, '10.90.0.1', 'Probe', FALSE, $6, FALSE, 1)"#,
        )
        .bind(dev_child)
        .bind(pid)
        .bind(probe_id)
        .bind(child_site)
        .bind(format!("sc-{sfx}"))
        .bind(now)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkDevice"
               ("_id", "projectId", "probeId", "siteId", "name", "slug", "hostname",
                "monitoringMethod", "isReachable", "lastSnmpSeenAt", "isArchived", "version")
               VALUES ($1, $2, $3, $4, 'sw-m', $5, '10.90.0.2', 'Probe', FALSE, $6, FALSE, 1)"#,
        )
        .bind(dev_maint)
        .bind(pid)
        .bind(probe_id)
        .bind(maint_site)
        .bind(format!("sm-{sfx}"))
        .bind(now)
        .execute(&pool)
        .await?;

        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let writer = SiteRollupWriter {
            service: &service,
            pool: &pool,
            alerts_disabled: false,
        };
        assert!(format!("{writer:?}").contains("SiteRollupWriter"));
        let _ = db(sqlx::Error::RowNotFound);

        // Missing site -> NoSite
        assert_eq!(
            recompute_rollup_for_site(&writer, Uuid::new_v4(), now).await?,
            SiteRollupOutcome::NoSite
        );

        // Empty request_rollups + real request_rollups
        request_rollups_for_sites_and_ancestors(&pool, pid, &[]).await;
        request_rollups_for_sites_and_ancestors(&pool, pid, &[child_site]).await;

        // Roll up child + ancestors (opens site alert on Offline transition!)
        let run1 =
            recompute_rollups(&writer, &[child_site, child_site], true, &|| now, &|| false).await;
        assert_eq!(run1.rolled_up, 2);

        // Make device stop reporting (NULL isReachable & NULL lastSnmpSeenAt) -> Cleared + resolves alert!
        sqlx::query(r#"UPDATE "NetworkDevice" SET "isReachable" = NULL, "lastSnmpSeenAt" = NULL, "lastPolledAt" = NULL WHERE "_id" = $1"#)
            .bind(dev_child).execute(&pool).await?;
        let cleared =
            recompute_rollup_for_site(&writer, child_site, now + Duration::minutes(1)).await?;
        assert_eq!(cleared, SiteRollupOutcome::Cleared);

        // Back to Offline -> opens alert, then Operational -> resolves alert via sync_site_alert!
        sqlx::query(r#"UPDATE "NetworkDevice" SET "isReachable" = FALSE, "lastSnmpSeenAt" = $2 WHERE "_id" = $1"#)
            .bind(dev_child).bind(now + Duration::minutes(2)).execute(&pool).await?;
        assert_eq!(
            recompute_rollup_for_site(&writer, child_site, now + Duration::minutes(2)).await?,
            SiteRollupOutcome::Changed(off_status)
        );
        sqlx::query(r#"UPDATE "NetworkDevice" SET "isReachable" = TRUE, "lastSnmpSeenAt" = $2 WHERE "_id" = $1"#)
            .bind(dev_child).bind(now + Duration::minutes(3)).execute(&pool).await?;
        assert_eq!(
            recompute_rollup_for_site(&writer, child_site, now + Duration::minutes(3)).await?,
            SiteRollupOutcome::Changed(op_status)
        );

        // Unchanged on immediate second rollup + out_of_time returns not_reached
        assert_eq!(
            recompute_rollup_for_site(&writer, child_site, now + Duration::minutes(3)).await?,
            SiteRollupOutcome::Unchanged
        );
        let cut = recompute_rollups(&writer, &[child_site], false, &|| now, &|| true).await;
        assert_eq!(cut.not_reached, vec![child_site]);

        // find_sites_due_for_rollup + mark_rollup_due_now + resolve_site_alert on deleted alert
        mark_rollup_due_now(&pool, child_site).await;
        assert!(
            !find_sites_due_for_rollup(&pool, 10, now + Duration::hours(1))
                .await?
                .is_empty()
        );
        resolve_site_alert(&writer, pid, Uuid::new_v4(), "gone").await?;

        // device_health_share with monitor-backed operational & non-operational states (lines 421-427)
        let mb_states = vec![
            DeviceHealthState {
                monitoring_method: Some("monitor".into()),
                monitor_status_id: Some(op_status),
                monitor_status_priority: Some(1),
                monitor_status_is_operational: Some(true),
                is_reachable: None,
                last_polled_at: None,
                last_seen_at: None,
                device_count: 2,
            },
            DeviceHealthState {
                monitoring_method: Some("monitor".into()),
                monitor_status_id: Some(off_status),
                monitor_status_priority: Some(2),
                monitor_status_is_operational: Some(false),
                is_reachable: None,
                last_polled_at: None,
                last_seen_at: None,
                device_count: 1,
            },
        ];
        let share = device_health_share(&mb_states, 0, now);
        assert_eq!(share.reporting_device_count, 3);
        assert_eq!(share.non_operational_device_count, 1);

        Ok(())
    }
}
