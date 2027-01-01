//! The probes' side of Node's database: a probe's key, registration and
//! heartbeat in `Probe` (`ProbeService`, `API/ProbeIngest/Register.ts`), the
//! claim that hands a probe its due monitors from `MonitorProbe`
//! (`MonitorProbeService.claimMonitorProbesForProbing`: which monitors are due,
//! the row locks, the next-ping times, the fetch limit), the count of its
//! pending work, and the claim of its monitor tests (`MonitorTestService`).
//!
//! Reads and the claims are the statements Node runs. The writes a probe's
//! registration makes go through [`PgService`], so they are made as Node's
//! `ProbeService.create` / `updateOneById` make them, with the hooks a crate
//! registers for `Probe`.

use crate::claimed_monitor::{
    monitor_for_probe, read_test_steps, replace_steps_no_probe_reads, ClaimedMonitorRow,
    MAX_LEVELS_OF_STEPS,
};
use crate::criteria::stored_id;
use crate::criteria_types::monitor_type::NETWORK_DEVICE;
use crate::handed_out_secrets::{note_handed_out, FilledIn};
use crate::monitor_keys::KeySecrets;
use crate::network_device_hydration::CheckedDevices;
use crate::probe_extras::{pending_work_feature, ProbeAuthCache, ProbePendingWorkHints};
use crate::probe_secrets::{
    load_secrets_for_monitors_on, populate_secrets_in_monitor_steps, steps_reference_secrets,
    DecryptedMonitorSecret, MonitorSecretCache,
};
use crate::probe_step_gate::{
    is_capability_declared, keep_steps_from_probes_too_old, probe_capability, release_of,
    ItemForProbeKind, WithheldStepReport,
};
use crate::schedule::MonitorProbeSchedules;
use chrono::{DateTime, Duration, Utc};
use ou_cache::ServerCache;
use ou_crypto::timing_safe_equal;
use ou_db_pg::{find_table, one_of_many, DbError, InteractionProps, PgService, StoredJson};
use ou_http_kit::is_shipped_secret_value;
use ou_model_hooks::monitoring_interval::{interval_in_ms, number_of_sql};
use ou_runtime::turns::{out_of_the_way, SharedTime, Turns};
use ou_wire::{ErrorField, WireErrorResponse, SERDE_JSON_KEY};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Row};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

mod no_browser;
mod tests_and_scheduling;

use tests_and_scheduling::ClaimedSteps;

/// The probe steps made for a monitor, and the version of its row they were made from.
type StepsMade = (Uuid, String, Value);

pub use no_browser::{checked_again_job, no_probe_can_check_job, NO_BROWSER_AFTER_MINUTES};

/// The most monitor probes one claim hands out (`MAX_MONITOR_PROBES_PER_CLAIM`).
pub const MAX_MONITOR_PROBES_PER_CLAIM: i64 = 5000;
/// What a probe is handed when it asks for no number (`data.limit || 100`).
pub const DEFAULT_MONITOR_FETCH_LIMIT: i64 = 100;
/// Due rows nothing may probe that one claim looks at, and sets aside, at most (`SET_ASIDE_PER_CLAIM`).
pub const SET_ASIDE_PER_CLAIM: i64 = 500;
/// Rounds of setting aside after one claim (`SET_ASIDE_ROUNDS_PER_CLAIM`).
pub const SET_ASIDE_ROUNDS_PER_CLAIM: usize = 4;
/// Minutes a row nothing may probe is set aside for, before its spread (`SET_ASIDE_FOR_MINUTES`).
pub const SET_ASIDE_FOR_MINUTES: f64 = 15.0;
/// The random spread on top, in minutes (`SET_ASIDE_SPREAD_IN_MINUTES`).
pub const SET_ASIDE_SPREAD_IN_MINUTES: f64 = 5.0;
/// Upcoming rows read to find the next one a probe may be handed (`NEXT_DUE_ROWS_READ`).
pub const NEXT_DUE_ROWS_READ: i64 = 50;
/// The most a pending count counts (`PENDING_PROBE_WORK_COUNT_CAP`).
pub const PENDING_PROBE_WORK_COUNT_CAP: i64 = 10_000;
/// A monitor test claimed this long ago without an answer is handed out again
/// (`STALE_TEST_CLAIM_TIMEOUT_IN_MINUTES`).
pub const STALE_TEST_CLAIM_TIMEOUT_IN_MINUTES: i64 = 10;
/// How long ahead the next-due hint looks, at most (`MAX_PROBE_PENDING_WORK_DUE_IN_MS`).
pub const MAX_PROBE_PENDING_WORK_DUE_IN_MS: i64 = 24 * 60 * 60 * 1000;
/// Probe steps made and kept at once, at most (`PROBE_STEPS_KEPT_AT_ONCE`).
pub const PROBE_STEPS_KEPT_AT_ONCE: f64 = 1000.0;
/// Probe steps made and kept a second, once the first are spent (`PROBE_STEPS_KEPT_PER_SECOND`).
pub const PROBE_STEPS_KEPT_PER_SECOND: f64 = 100.0;
/// How long one claim reads the criteria of its monitors for what their probe is to do, all of them
/// together: a thread's own time. A hundred steps are read in a few milliseconds, and the probe
/// waits three quarters of a minute for its answer. A monitor that there is no time left for is
/// handed out all the same, with hints that hold for any criteria, and a later claim reads it.
const CRITERIA_READ_FOR: std::time::Duration = std::time::Duration::from_secs(5);
/// Rows one read of a probe table takes at most (`LIMIT_MAX`).
pub const LIMIT_MAX: i64 = 10_000;
/// `MonitorType.SyntheticMonitor`.
pub const SYNTHETIC_MONITOR: &str = "Synthetic Monitor";
/// A project with one of these subscription statuses (or none) is served
/// (`SubscriptionStatusUtil.getActiveSubscriptionStatuses`).
pub const ACTIVE_SUBSCRIPTION_STATUSES: [&str; 3] = ["active", "trialing", "past_due"];
/// `ProbeConnectionStatus.Connected`.
pub const CONNECTED: &str = "connected";
/// The version a probe row is made with (`ProbeService.onBeforeCreate`).
pub const NEW_PROBE_VERSION: &str = "1.0.0";
/// The longest reported version kept (`MAX_REPORTED_PROBE_VERSION_LENGTH`).
pub const MAX_REPORTED_PROBE_VERSION_LENGTH: usize = 100;

/// Node's answer to a new probe with no name (`DatabaseService.getRequiredFieldMessage`).
pub const NAME_REQUIRED: &str = "name is required. Fill in name, then try again.";

/// Said when the record service does not know the `Probe` table.
const NO_PROBE_TABLE: &str = "The Probe table is not known to the record service.";

/// What went wrong reading or writing the probes' tables.
#[derive(Debug, thiserror::Error)]
pub enum ProbeStoreError {
    /// A statement failed.
    #[error("The probes' database could not be read or written: {0}")]
    Database(#[from] sqlx::Error),
    /// A write through the record service was refused or failed.
    #[error("{0}")]
    Write(#[from] DbError),
}

impl ProbeStoreError {
    /// Node's answer to this failure, as its error handler answers a route's
    /// `next(err)`: a refused write answers its exception; a statement that
    /// failed answers a 500 that does not say why (the cause stays in the log).
    pub fn to_wire_error(&self) -> WireErrorResponse {
        let unexplained = DbError::Database(String::new());
        let error = match self {
            Self::Write(DbError::Database(_)) | Self::Database(_) => &unexplained,
            Self::Write(error) => error,
        };
        error.to_wire_error(ErrorField::Error, None)
    }
}

/// A probe as its key check finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredProbe {
    /// Its id (lower case).
    pub id: String,
    /// Its project, or `None` for a global probe.
    pub project_id: Option<String>,
    /// Its name.
    pub name: String,
    /// Its description.
    pub description: Option<String>,
    /// Whether it is a global probe.
    pub is_global_probe: bool,
    /// When it was last heard from.
    pub last_alive: Option<DateTime<Utc>>,
}

/// What a heartbeat writes beside `lastAlive` (`ProbeService.updateLastAlive`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProbeHeartbeat {
    /// The version the probe reported: `None` when it reported none,
    /// `Some(None)` when it reported one that could not be read.
    pub reported_version: Option<Option<String>>,
    /// The address the request came from.
    pub egress_ip_address: Option<String>,
}

/// A global probe asking to register (`POST /register`).
#[derive(Clone, PartialEq, Eq)]
pub struct GlobalProbeRegistration {
    /// The key it will present.
    pub probe_key: String,
    /// Its name (`probeName`).
    pub name: Option<String>,
    /// Its description (`probeDescription`).
    pub description: Option<String>,
}

impl GlobalProbeRegistration {
    /// The columns of the probe that it writes each time the probe starts, as the probe's row
    /// keeps them: nobody is let change those, for it would not last (`ProbeHooks`).
    fn columns(&self) -> Option<Vec<&'static str>> {
        let sent = [("name", &self.name), ("description", &self.description)];
        let columns: Vec<_> = sent
            .into_iter()
            .filter_map(|(column, value)| value.as_ref().map(|_| column))
            .collect();
        (!columns.is_empty()).then_some(columns)
    }
}

/// The key is a credential: never printed.
impl std::fmt::Debug for GlobalProbeRegistration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GlobalProbeRegistration")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// The probe a registration answers with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredProbe {
    /// Its id.
    pub id: String,
    /// `true` when the registration made it, `false` when it was already there.
    pub newly_registered: bool,
}

impl RegisteredProbe {
    /// What `/register` answers (`{"_id", "message"}`).
    pub fn answer(&self) -> Value {
        let message = if self.newly_registered {
            "Probe registered successfully"
        } else {
            "Probe already registered"
        };
        json!({ "_id": self.id, "message": message })
    }
}

/// The monitors one claim handed a probe.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MonitorClaim {
    /// Each claimed monitor as its probe gets it, in claim order.
    pub monitors: Vec<Value>,
    /// The claimed `MonitorProbe` rows, in the same order.
    pub monitor_probe_ids: Vec<String>,
    /// How many of them are synthetic monitors.
    pub synthetic_claimed: usize,
    /// The synthetic monitors that said no probe can check them (`Monitor.noProbeCanCheckReason`).
    pub checked_again: Vec<Uuid>,
    /// Synthetic failure reports for steps withheld by `ProbeStepGate` (when
    /// claimed through [`PgProbeStore::claim_monitors_for_request`]).
    pub withheld_reports: Vec<WithheldStepReport>,
    /// Each claimed monitor's due time and interval in ms, as the claim read them, for
    /// the dispatch lag this replica reports (`recordMonitorsHandedOut`).
    pub handed_out: Vec<(Option<DateTime<Utc>>, Option<i64>)>,
}

/// How many monitors a probe asking for `limit` is handed (`MonitorProbeService.claimLimit`,
/// with the handler's `data.limit || 100`): a whole number from 1 to 5000.
pub fn claim_limit(limit: Option<&Value>) -> i64 {
    let asked = match limit {
        None | Some(Value::Null | Value::Bool(false)) => return DEFAULT_MONITOR_FETCH_LIMIT,
        Some(Value::String(text)) if text.is_empty() => return DEFAULT_MONITOR_FETCH_LIMIT,
        Some(Value::Number(number)) if number.as_f64() == Some(0.0) => {
            return DEFAULT_MONITOR_FETCH_LIMIT
        }
        Some(value) => js_number(value),
    };
    match asked.map(f64::floor) {
        Some(asked) if asked.is_finite() && asked >= 1.0 => {
            (asked.min(MAX_MONITOR_PROBES_PER_CLAIM as f64)) as i64
        }
        _ => 1,
    }
}

/// The synthetic limit a probe asked for (`ProbeSyntheticClaimLimit.readFromRequest`).
pub fn read_synthetic_limit(value: Option<&Value>) -> Option<i64> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(value) => js_number(value)
            .map(f64::floor)
            .filter(|asked| asked.is_finite())
            .map(|asked| asked.max(0.0) as i64),
    }
}

/// The synthetic limit a claim applies: none unless it is below the claim's
/// own limit (`MonitorProbeService.syntheticClaimLimit`).
pub fn synthetic_claim_limit(synthetic_limit: Option<i64>, claim_limit: i64) -> Option<i64> {
    synthetic_limit
        .map(|limit| limit.max(0))
        .filter(|limit| *limit < claim_limit)
}

/// `Number(value)` for the values a request body carries.
fn js_number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
        Value::String(text) => {
            let parsed = ou_config::js::number(text);
            (!parsed.is_nan()).then_some(parsed)
        }
        _ => None,
    }
}

/// Whether the probe was handed every monitor due to it, so its answer can
/// say when the next one comes due (`MonitorProbeService.handedOutEverythingDue`).
pub fn handed_out_everything_due(
    claim: &MonitorClaim,
    claim_limit: i64,
    synthetic_limit: Option<i64>,
) -> bool {
    if claim.monitors.len() as i64 >= claim_limit {
        return false;
    }
    match synthetic_claim_limit(synthetic_limit, claim_limit) {
        None => true,
        Some(limit) => (claim.synthetic_claimed as i64) < limit,
    }
}

/// The `x-oneuptime-monitors-due-in-ms` value for a next due time
/// (`ProbeMonitorsDue.buildHeader`): `None` for no header, `"none"` when
/// nothing comes due, else the milliseconds until it does (0 to a day).
pub fn monitors_due_header(
    next_due_at: Option<Option<DateTime<Utc>>>,
    now: DateTime<Utc>,
) -> Option<String> {
    match next_due_at? {
        None => Some("none".to_string()),
        Some(due) => {
            let due_in_ms = (due - now).num_milliseconds();
            Some(
                due_in_ms
                    .clamp(0, MAX_PROBE_PENDING_WORK_DUE_IN_MS)
                    .to_string(),
            )
        }
    }
}

/// The version a request body reports (`ProbeReportedVersionUtil.readFromRequest`):
/// `None` when it reports none; `Some(None)` when it names no version.
pub fn reported_version_of(body: &Value) -> Option<Option<String>> {
    let object = body.as_object()?;
    let sent = object.get("probeVersion");
    let lists_capabilities = object.get("probeCapabilities").is_some_and(Value::is_array);
    if sent.is_none() && !lists_capabilities {
        return None;
    }
    let Some(text) = sent
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
    else {
        return Some(None);
    };
    let trimmed: String = text
        .trim()
        .chars()
        .take(MAX_REPORTED_PROBE_VERSION_LENGTH)
        .collect();
    Some(Some(canonical_version(text).unwrap_or(trimmed)))
}

/// A release as `major.minor.patch[-prerelease]`, or `None` when `value` is
/// not one (`VersionUtil.canonicalize`; a leading `v` and build metadata dropped).
pub fn canonical_version(value: &str) -> Option<String> {
    let trimmed: String = value.trim().chars().take(100).collect();
    let normalized = trimmed
        .strip_prefix(['v', 'V'])
        .unwrap_or(&trimmed)
        .to_string();
    let (without_build, build) = match normalized.split_once('+') {
        Some((head, build)) => (head, Some(build)),
        None => (normalized.as_str(), None),
    };
    if build.is_some_and(|build| !are_identifiers(build)) {
        return None;
    }
    let (core, prerelease) = match without_build.split_once('-') {
        Some((core, prerelease)) => (core, Some(prerelease)),
        None => (without_build, None),
    };
    if prerelease.is_some_and(|prerelease| !are_identifiers(prerelease)) {
        return None;
    }
    let mut numbers = core.split('.').map(version_number);
    let (Some(Some(major)), Some(Some(minor)), Some(Some(patch)), None) = (
        numbers.next(),
        numbers.next(),
        numbers.next(),
        numbers.next(),
    ) else {
        return None;
    };
    Some(match prerelease {
        Some(prerelease) => format!("{major}.{minor}.{patch}-{prerelease}"),
        None => format!("{major}.{minor}.{patch}"),
    })
}

/// One to ten digits, read as a number (leading zeros dropped).
fn version_number(part: &str) -> Option<u64> {
    let digits = !part.is_empty() && part.len() <= 10 && part.bytes().all(|b| b.is_ascii_digit());
    digits.then(|| part.parse::<u64>().ok()).flatten()
}

/// Dot-separated identifiers of `[0-9A-Za-z-]`, none empty.
fn are_identifiers(text: &str) -> bool {
    text.split('.').all(|identifier| {
        !identifier.is_empty()
            && identifier
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// The address as Node keeps it (`NetworkAddressBlockUtil.canonicalAddress`),
/// or `None` when it is not one: an IPv4-mapped IPv6 address is the IPv4
/// address it maps.
pub fn canonical_address(address: &str) -> Option<String> {
    match address.trim().parse::<std::net::IpAddr>().ok()? {
        std::net::IpAddr::V4(ip) => Some(ip.to_string()),
        std::net::IpAddr::V6(ip) => Some(
            ip.to_ipv4_mapped()
                .map_or_else(|| ip.to_string(), |mapped| mapped.to_string()),
        ),
    }
}

/// The time as Node's `Date` holds it: whole milliseconds.
pub(super) fn now_in_ms() -> DateTime<Utc> {
    let now = Utc::now();
    DateTime::from_timestamp_millis(now.timestamp_millis()).unwrap_or(now)
}

pub(super) fn parse_id(text: &str) -> Option<Uuid> {
    Uuid::parse_str(text.trim()).ok()
}

pub(super) fn active_statuses() -> Vec<String> {
    ACTIVE_SUBSCRIPTION_STATUSES
        .iter()
        .map(ToString::to_string)
        .collect()
}

/// Whether OneUptime works for `p`, a `Project`: not once it is deleted or blocked, nor when it
/// does not pay (`ProjectService.getActiveProjectStatusQuery`). `statuses` are the
/// [`active_statuses`].
pub(super) fn active_project_sql(statuses: &str) -> String {
    [
        r#"p."deletedAt" IS NULL"#.to_string(),
        r#"p."isBlocked" = false"#.to_string(),
        format!(
            r#"(p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY({statuses}::text[]))"#
        ),
        format!(
            r#"(p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY({statuses}::text[]))"#
        ),
    ]
    .join("\n          AND ")
}

/// Whether `mp` (a `MonitorProbe`, with its monitor `m` and project `p`) may
/// be probed now (`MonitorProbeService.getProbeableSql`).
pub(super) fn probeable_sql(statuses: &str) -> String {
    [
        r#"mp."deletedAt" IS NULL"#.to_string(),
        r#"m."isArchived" = false"#.to_string(),
        r#"m."disableActiveMonitoring" = false"#.to_string(),
        r#"m."disableActiveMonitoringBecauseOfManualIncident" = false"#.to_string(),
        r#"m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = false"#.to_string(),
        r#"m."deletedAt" IS NULL"#.to_string(),
        active_project_sql(statuses),
    ]
    .join("\n          AND ")
}

/// Whether `nd` (a `NetworkDevice`, with its project `p` and probe `pr`) may
/// be polled now (`NetworkDeviceService.getPollableSql`).
pub(super) fn pollable_sql(statuses: &str) -> String {
    [
        r#"nd."isPollingEnabled" = true"#.to_string(),
        r#"nd."deletedAt" IS NULL"#.to_string(),
        r#"nd."hostname" IS NOT NULL"#.to_string(),
        r#"(pr."isGlobalProbe" = true OR pr."projectId" = nd."projectId")"#.to_string(),
        r#"(nd."monitoringMethod" IS NULL OR nd."monitoringMethod" <> 'Monitor')"#.to_string(),
        active_project_sql(statuses),
    ]
    .join("\n          AND ")
}

/// How many probes one read of [`oldest_waiting_check_due_at`] or
/// [`oldest_waiting_poll_due_at`] asks about (`PROBES_PER_LATE_CHECK_READ`,
/// `PROBES_PER_LATE_POLL_READ`): each probe is one short index range, so a
/// server with thousands of probes reads them in a few statements a minute.
pub const PROBES_PER_LATE_WORK_READ: usize = 500;

/// When each probe's longest-waiting check was due: the earliest next check,
/// due by `due_at`, of the monitor probes its claim may hand out
/// (`MonitorProbeService.getOldestWaitingCheckDueAt`, by the claim's own rule
/// of what may be checked). `None` for a probe none of whose checks waits.
pub async fn oldest_waiting_check_due_at(
    pool: &PgPool,
    probe_ids: &[Uuid],
    due_at: DateTime<Utc>,
) -> Result<HashMap<Uuid, Option<DateTime<Utc>>>, sqlx::Error> {
    let statement = format!(
        r#"SELECT pr."probeId" AS "probeId",
             (
               SELECT mp."nextPingAt"
               FROM "MonitorProbe" mp
               INNER JOIN "Monitor" m ON mp."monitorId" = m."_id"
               INNER JOIN "Project" p ON mp."projectId" = p."_id"
               WHERE mp."probeId" = pr."probeId"
                 AND mp."isEnabled" = true
                 AND mp."nextPingAt" <= $2
                 AND {}
               ORDER BY mp."nextPingAt" ASC
               LIMIT 1
             ) AS "oldestDueAt"
           FROM unnest($1::uuid[]) AS pr("probeId")"#,
        probeable_sql("$3")
    );
    oldest_due_at(pool, &statement, probe_ids, due_at).await
}

/// When each probe's longest-waiting network device poll was due: the earliest
/// next poll, due by `due_at`, of the devices it may poll
/// (`NetworkDeviceService.getOldestWaitingPollDueAt`, by the device claim's rule).
/// `None` for a probe none of whose polls waits.
pub async fn oldest_waiting_poll_due_at(
    pool: &PgPool,
    probe_ids: &[Uuid],
    due_at: DateTime<Utc>,
) -> Result<HashMap<Uuid, Option<DateTime<Utc>>>, sqlx::Error> {
    // `watched`, not `pr`: the pollable rule names the device's probe `pr`.
    let statement = format!(
        r#"SELECT watched."probeId" AS "probeId",
             (
               SELECT nd."nextPollAt"
               FROM "NetworkDevice" nd
               INNER JOIN "Project" p ON nd."projectId" = p."_id"
               INNER JOIN "Probe" pr ON nd."probeId" = pr."_id"
               WHERE nd."probeId" = watched."probeId"
                 AND nd."nextPollAt" <= $2
                 AND {}
               ORDER BY nd."nextPollAt" ASC
               LIMIT 1
             ) AS "oldestDueAt"
           FROM unnest($1::uuid[]) AS watched("probeId")"#,
        pollable_sql("$3")
    );
    oldest_due_at(pool, &statement, probe_ids, due_at).await
}

/// Runs an oldest-due read a chunk of probes at a time; every probe asked
/// about has an answer, `None` when nothing of it waits.
async fn oldest_due_at(
    pool: &PgPool,
    statement: &str,
    probe_ids: &[Uuid],
    due_at: DateTime<Utc>,
) -> Result<HashMap<Uuid, Option<DateTime<Utc>>>, sqlx::Error> {
    let mut seen = HashSet::new();
    let probe_ids: Vec<Uuid> = probe_ids
        .iter()
        .copied()
        .filter(|id| seen.insert(*id))
        .collect();
    let mut oldest = HashMap::with_capacity(probe_ids.len());
    for chunk in probe_ids.chunks(PROBES_PER_LATE_WORK_READ) {
        let rows: Vec<(Uuid, Option<DateTime<Utc>>)> =
            sqlx::query_as(sqlx::AssertSqlSafe(statement.to_string()))
                .bind(chunk)
                .bind(due_at)
                .bind(active_statuses())
                .fetch_all(pool)
                .await?;
        oldest.extend(rows);
    }
    for id in probe_ids {
        oldest.entry(id).or_insert(None);
    }
    Ok(oldest)
}

/// The rows a claim takes (`MonitorProbeService.getClaimableSql`).
fn claimable_sql(limits_synthetic: bool) -> String {
    let columns = r#"mp."_id", mp."nextPingAt" AS "dueAt",
            mp."lastPingAt" AS "lastHandedOutAt", m."monitoringInterval",
            m."_id" AS "monitorId", m."projectId" AS "monitorProjectId", m."monitorType",
            (m."noProbeCanCheckReason" IS NOT NULL) AS "wasUnchecked""#;
    let due_rows = format!(
        r#"FROM "MonitorProbe" mp
          INNER JOIN "Monitor" m ON mp."monitorId" = m."_id"
          INNER JOIN "Project" p ON mp."projectId" = p."_id"
          WHERE mp."probeId" = $1
            AND mp."isEnabled" = true
            AND mp."nextPingAt" <= $2
            AND {}"#,
        probeable_sql("$4")
    );
    let in_claim_order = r#"ORDER BY mp."nextPingAt" ASC, mp."lastPingAt" ASC
          LIMIT $3
          FOR NO KEY UPDATE OF mp SKIP LOCKED"#;

    if !limits_synthetic {
        return format!(
            r#""claimable" AS (
          SELECT {columns}
          {due_rows}
          {in_claim_order}
        )"#
        );
    }

    format!(
        r#""claimableOther" AS (
          SELECT {columns}
          {due_rows}
            AND m."monitorType" <> $12
          {in_claim_order}
        ),
        "firstDue" AS (
          SELECT {columns}
          {due_rows}
          {in_claim_order}
        ),
        "claimableSynthetic" AS (
          SELECT f.* FROM "firstDue" f
          WHERE f."monitorType" = $12
          ORDER BY f."dueAt" ASC, f."lastHandedOutAt" ASC
          LIMIT $11
        ),
        "claimable" AS (
          SELECT u.* FROM (
            SELECT * FROM "claimableOther"
            UNION ALL
            SELECT * FROM "claimableSynthetic"
          ) u
          ORDER BY u."dueAt" ASC, u."lastHandedOutAt" ASC
          LIMIT $3
        )"#
    )
}

/// The claim's statement (`claimMonitorProbesForProbing`).
fn claim_statement(limits_synthetic: bool) -> String {
    format!(
        r#"
        WITH {claimable},
        "schedule" AS (
          SELECT * FROM unnest($5::text[], $6::int[], $7::int[])
            AS s("monitoringInterval", "minutes", "beginAt")
        ),
        "claimed" AS (
          UPDATE "MonitorProbe" AS mp
          SET "lastPingAt" = $2,
              "nextPingAt" = COALESCE(
                ($8::timestamptz[])[s."beginAt" + {number_of_monitor} % s."minutes"],
                $9::timestamptz
              )
          FROM "claimable" c
          LEFT JOIN "schedule" s
            ON s."monitoringInterval" = c."monitoringInterval"
          WHERE mp."_id" = c."_id"
          RETURNING mp."_id", c."dueAt", c."lastHandedOutAt",
            c."monitoringInterval",
            (s."beginAt" IS NOT NULL) AS "scheduled",
            c."monitorId", c."monitorProjectId", c."monitorType", c."wasUnchecked"
        ),
        "flags" AS (
          SELECT (
            (SELECT count(*) FROM "claimable") < $3
            AND (
              EXISTS (
                SELECT 1
                FROM (
                  SELECT mp."monitorId", mp."projectId", mp."deletedAt"
                  FROM "MonitorProbe" mp
                  WHERE mp."probeId" = $1
                    AND mp."isEnabled" = true
                    AND mp."nextPingAt" <= $2
                    AND mp."nextPingAt" < COALESCE(
                      (SELECT min("dueAt") FROM "claimable"),
                      $2 + INTERVAL '1 millisecond'
                    )
                  ORDER BY mp."nextPingAt" ASC
                  LIMIT $10
                ) mp
                LEFT JOIN LATERAL (
                  SELECT * FROM "Monitor" m
                  WHERE m."_id" = mp."monitorId"
                  LIMIT 1
                ) m ON true
                LEFT JOIN LATERAL (
                  SELECT * FROM "Project" p
                  WHERE p."_id" = mp."projectId"
                  LIMIT 1
                ) p ON true
                WHERE (
                  {probeable}
                ) IS NOT TRUE
              )
              OR EXISTS (
                SELECT 1
                FROM "MonitorProbe" mp
                WHERE mp."probeId" = $1
                  AND mp."isEnabled" = true
                  AND mp."nextPingAt" IS NULL
              )
            )
          ) AS "steppedOver"
        )
        SELECT c."_id", c."dueAt", c."monitoringInterval", c."scheduled",
          c."monitorId", c."monitorProjectId", c."monitorType", c."wasUnchecked",
          f."steppedOver"
        FROM "flags" f
        LEFT JOIN "claimed" c ON true
        ORDER BY c."dueAt" ASC NULLS FIRST, c."lastHandedOutAt" ASC
      "#,
        claimable = claimable_sql(limits_synthetic),
        number_of_monitor = number_of_sql(r#"c."monitorId""#),
        probeable = probeable_sql("$4"),
    )
}

/// Sets aside the due rows the claim stepped over that nothing may probe now,
/// and makes due the rows that have no next check (`setAsideUnprobeable`).
pub(super) fn set_aside_statement() -> String {
    format!(
        r#"
        WITH "steppedOver" AS (
          SELECT mp."_id"
          FROM "MonitorProbe" mp
          WHERE mp."probeId" = $1
            AND mp."isEnabled" = true
            AND mp."nextPingAt" <= $2
            AND mp."nextPingAt" < $3
          ORDER BY mp."nextPingAt" ASC
          LIMIT $4
        ),
        "unprobeable" AS (
          SELECT mp."_id"
          FROM "MonitorProbe" mp
          LEFT JOIN "Monitor" m ON mp."monitorId" = m."_id"
          LEFT JOIN "Project" p ON mp."projectId" = p."_id"
          WHERE mp."_id" IN (SELECT "_id" FROM "steppedOver")
            AND mp."probeId" = $1
            AND mp."isEnabled" = true
            AND mp."nextPingAt" <= $2
            AND (
              {probeable}
            ) IS NOT TRUE
          FOR NO KEY UPDATE OF mp SKIP LOCKED
        ),
        "setAside" AS (
          UPDATE "MonitorProbe" AS mp
          SET "nextPingAt" = $2::timestamptz
            + ($6::double precision + random() * $7::double precision)
              * INTERVAL '1 minute'
          FROM "unprobeable"
          WHERE mp."_id" = "unprobeable"."_id"
          RETURNING mp."_id"
        ),
        "unscheduled" AS (
          SELECT mp."_id"
          FROM "MonitorProbe" mp
          WHERE mp."probeId" = $1
            AND mp."isEnabled" = true
            AND mp."nextPingAt" IS NULL
          LIMIT $4
          FOR NO KEY UPDATE OF mp SKIP LOCKED
        ),
        "madeDue" AS (
          UPDATE "MonitorProbe" AS mp
          SET "nextPingAt" = $2::timestamptz
          FROM "unscheduled"
          WHERE mp."_id" = "unscheduled"."_id"
          RETURNING mp."_id"
        )
        SELECT
          (SELECT COUNT(*) FROM "setAside")::int AS "setAside",
          (SELECT COUNT(*) FROM "madeDue")::int AS "madeDue"
      "#,
        probeable = probeable_sql("$5"),
    )
}

/// When the next monitor the probe may be handed comes due after `$2`
/// (`getNextProbeDueAt` through `getClaimNextDueStatement`).
pub(super) fn next_due_statement() -> String {
    let from = r#""MonitorProbe" mp
            INNER JOIN "Monitor" m ON mp."monitorId" = m."_id"
            INNER JOIN "Project" p ON mp."projectId" = p."_id""#;
    let condition = r#"mp."probeId" = $1
              AND mp."isEnabled" = true"#;
    format!(
        r#"
      SELECT MIN("first"."dueAt") AS "nextDueAt"
      FROM (
        (
          SELECT COALESCE(
            (
              SELECT "upcoming"."dueAt"
              FROM (
                SELECT mp."nextPingAt" AS "dueAt",
                  ({probeable}) IS TRUE AS "isClaimable"
                FROM {from}
                WHERE {condition}
                  AND mp."nextPingAt" > $2
                ORDER BY mp."nextPingAt" ASC
                LIMIT $3
              ) AS "upcoming"
              WHERE "upcoming"."isClaimable"
              ORDER BY "upcoming"."dueAt" ASC
              LIMIT 1
            ),
            (
              SELECT mp."nextPingAt"
              FROM {from}
              WHERE {condition}
                AND mp."nextPingAt" > $2
              ORDER BY mp."nextPingAt" ASC
              OFFSET ($3::integer - 1)
              LIMIT 1
            )
          ) AS "dueAt"
        )
      ) AS "first"
    "#,
        probeable = probeable_sql("$4"),
    )
}

/// A token bucket for making probe steps (`ProbeMonitorStepsPace`): a claim
/// makes and keeps at most 1000 at once, then 100 a second.
#[derive(Debug)]
struct ProbeMonitorStepsPace {
    state: Mutex<(f64, Instant)>,
}

impl ProbeMonitorStepsPace {
    fn new() -> Self {
        Self {
            state: Mutex::new((PROBE_STEPS_KEPT_AT_ONCE, Instant::now())),
        }
    }

    fn take(&self, wanted: usize) -> usize {
        let mut state = self.state.lock();
        let now = Instant::now();
        let elapsed = now.duration_since(state.1).as_secs_f64();
        state.0 = (state.0 + elapsed * PROBE_STEPS_KEPT_PER_SECOND).min(PROBE_STEPS_KEPT_AT_ONCE);
        state.1 = now;
        let taken = (state.0.floor() as usize).min(wanted);
        state.0 -= taken as f64;
        taken
    }
}

/// A claimed row of the claim's answer.
#[derive(Debug)]
pub(super) struct ClaimedRow {
    id: Uuid,
    due_at: Option<DateTime<Utc>>,
    monitoring_interval: Option<String>,
    scheduled: bool,
    monitor_id: Uuid,
    project_id: Option<Uuid>,
    monitor_type: Option<String>,
    was_unchecked: bool,
}

/// Node's probe tables, as the probe API reads and writes them.
#[derive(Clone)]
pub struct PgProbeStore {
    pool: PgPool,
    service: Arc<PgService>,
    secrets: KeySecrets,
    schedules: Arc<MonitorProbeSchedules>,
    steps_pace: Arc<ProbeMonitorStepsPace>,
    /// [`CRITERIA_READ_FOR`].
    criteria_read_for: std::time::Duration,
    secret_cache: Arc<MonitorSecretCache>,
    auth_cache: Option<ProbeAuthCache>,
    pending_work_hints: Option<ProbePendingWorkHints>,
    /// Where it is noted which values of secrets the probes were handed.
    cache: Option<Arc<dyn ServerCache>>,
    /// The release that this server runs, which a probe too old for a check is told to update to.
    release: Option<String>,
}

impl std::fmt::Debug for PgProbeStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgProbeStore").finish_non_exhaustive()
    }
}

impl PgProbeStore {
    /// The store over `pool`, writing a probe's registration through `service`
    /// and reading keys encrypted with `ENCRYPTION_SECRET` (or the previous one).
    pub fn new(
        pool: PgPool,
        service: Arc<PgService>,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        Self {
            pool,
            service,
            secrets: KeySecrets::new(encryption_secret, previous_encryption_secret),
            schedules: Arc::new(MonitorProbeSchedules::new()),
            steps_pace: Arc::new(ProbeMonitorStepsPace::new()),
            criteria_read_for: CRITERIA_READ_FOR,
            secret_cache: Arc::new(MonitorSecretCache::new()),
            auth_cache: None,
            pending_work_hints: None,
            cache: None,
            release: None,
        }
    }

    /// Tells a probe that is too old for a check to update to this `version` of OneUptime, where
    /// that is a release.
    pub fn with_server_version(mut self, version: &str) -> Self {
        self.release = release_of(version);
        self
    }

    /// Remembers in the server's `cache` which probes were let in (`ProbeAuthCache`), what work
    /// waits for them (`ProbePendingWorkHints`), and which values of secrets they were handed.
    pub fn with_cache(mut self, cache: Arc<dyn ServerCache>) -> Self {
        self.auth_cache = Some(ProbeAuthCache::new(Arc::clone(&cache)));
        self.cache = Some(Arc::clone(&cache));
        self.pending_work_hints = Some(ProbePendingWorkHints::new(Some(cache)));
        self
    }

    /// Has a claim read the criteria of its monitors for so long.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_criteria_read_for(mut self, longest: std::time::Duration) -> Self {
        self.criteria_read_for = longest;
        self
    }

    /// Attaches a custom [`ProbeAuthCache`] (for tests or shared invalidation hooks).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_auth_cache(mut self, auth_cache: ProbeAuthCache) -> Self {
        self.auth_cache = Some(auth_cache);
        self
    }

    /// Attaches a custom [`ProbePendingWorkHints`] store.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_pending_work_hints(mut self, hints: ProbePendingWorkHints) -> Self {
        self.pending_work_hints = Some(hints);
        self
    }

    /// Returns this store's [`ProbeAuthCache`], if configured.
    #[cfg(any(test, feature = "testkit"))]
    pub fn auth_cache(&self) -> Option<&ProbeAuthCache> {
        self.auth_cache.as_ref()
    }

    /// Returns this store's [`ProbePendingWorkHints`], if configured.
    pub fn pending_work_hints(&self) -> Option<&ProbePendingWorkHints> {
        self.pending_work_hints.as_ref()
    }

    /// The probe with this id holding `presented_key`, or `None`
    /// (`ProbeService.verifyProbeKey`): a key the repository ships is refused,
    /// and the stored key is compared in constant time. Uses [`ProbeAuthCache`]
    /// when configured.
    pub async fn find_probe_by_key(
        &self,
        probe_id: &str,
        presented_key: &str,
    ) -> Result<Option<StoredProbe>, ProbeStoreError> {
        if is_shipped_secret_value(Some(presented_key)) {
            return Ok(None);
        }
        let Some(id) = parse_id(probe_id) else {
            return Ok(None);
        };
        let norm_id = id.to_string();
        if let Some(cache) = &self.auth_cache {
            if let Some(cached) = cache.get_verified(&norm_id, presented_key).await {
                return Ok(Some(cached));
            }
        }
        let row = sqlx::query(
            r#"SELECT "_id", "key", "projectId", "name", "description", "isGlobalProbe", "lastAlive"
               FROM "Probe" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let stored: Option<String> = row.try_get("key")?;
        let matches = stored
            .and_then(|stored| self.secrets.reveal(&stored))
            .is_some_and(|stored| timing_safe_equal(presented_key, &stored));
        if !matches {
            return Ok(None);
        }
        let found = StoredProbe {
            id: row.try_get::<Uuid, _>("_id")?.to_string(),
            project_id: row
                .try_get::<Option<Uuid>, _>("projectId")?
                .map(|id| id.to_string()),
            name: row
                .try_get::<Option<String>, _>("name")?
                .unwrap_or_default(),
            description: row.try_get("description")?,
            is_global_probe: row
                .try_get::<Option<bool>, _>("isGlobalProbe")?
                .unwrap_or(false),
            last_alive: row.try_get("lastAlive")?,
        };
        if let Some(cache) = &self.auth_cache {
            cache.put_verified(&found, presented_key).await;
        }
        Ok(Some(found))
    }

    /// Whether a probe of this id exists (`ProbeService.hasProbeWithId`): a wrong key is
    /// counted only for a probe there is, as an id nothing has can never be let in.
    pub async fn has_probe_with_id(&self, probe_id: &str) -> Result<bool, ProbeStoreError> {
        let Some(id) = parse_id(probe_id) else {
            return Ok(false);
        };
        let found: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Probe" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(found.is_some())
    }

    /// Writes the probe's heartbeat (`ProbeService.updateLastAlive`, without
    /// hooks): `lastAlive`, the version it reported, the address it wrote from.
    pub async fn record_heartbeat(
        &self,
        probe_id: &str,
        heartbeat: &ProbeHeartbeat,
    ) -> Result<(), ProbeStoreError> {
        let Some(id) = parse_id(probe_id) else {
            return Ok(());
        };
        let mut sets = vec![
            r#""lastAlive" = $2"#.to_string(),
            // A brand-new custom probe that never called /register starts with
            // connectionStatus = NULL; mark it 'connected' on first heartbeat
            // while leaving 'disconnected' rows for Probe:UpdateConnectionStatus
            // so reconnect owner notifications still fire (#14425 Finding 1).
            r#""connectionStatus" = COALESCE("connectionStatus", 'connected')"#.to_string(),
        ];
        let reported_version = heartbeat.reported_version.clone();
        if reported_version.is_some() {
            sets.push(r#""reportedVersion" = $3"#.to_string());
        }
        let egress = heartbeat
            .egress_ip_address
            .as_deref()
            .and_then(canonical_address);
        if egress.is_some() {
            sets.push(r#""egressIpAddress" = $4"#.to_string());
        }
        sets.push(r#""updatedAt" = CURRENT_TIMESTAMP"#.to_string());
        let statement = format!(r#"UPDATE "Probe" SET {} WHERE "_id" = $1"#, sets.join(", "));
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .bind(id)
            .bind(now_in_ms())
            .bind(reported_version.flatten())
            .bind(egress)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Registers a global probe as Node's `POST /register` does: the global
    /// probe holding this key is the one registering (its name, description and
    /// heartbeat are updated); else a same-named global probe still holding a
    /// key the repository ships is taken over; else a new global probe is made.
    /// One that was disconnected stays so for `Probe:UpdateConnectionStatus`,
    /// which tells the owners of its monitors that it is back. The caller has
    /// checked `REGISTER_PROBE_KEY` and refused a missing or shipped probe key.
    pub async fn register_global_probe(
        &self,
        registration: &GlobalProbeRegistration,
    ) -> Result<RegisteredProbe, ProbeStoreError> {
        let registered = self.find_or_make_global_probe(registration).await?;
        sqlx::query(r#"UPDATE "Probe" SET "setByItsEnvironment" = $2 WHERE "_id" = $1"#)
            .bind(parse_id(&registered.id))
            .bind(registration.columns())
            .execute(&self.pool)
            .await?;
        Ok(registered)
    }

    /// The probe a registration is for, with what it sent of itself written to it.
    async fn find_or_make_global_probe(
        &self,
        registration: &GlobalProbeRegistration,
    ) -> Result<RegisteredProbe, ProbeStoreError> {
        let table = find_table("Probe").ok_or(DbError::BadData(NO_PROBE_TABLE.to_string()))?;
        let props = InteractionProps::root();
        let now = now_in_ms().to_rfc3339();

        if let Some(id) = self
            .find_global_probe_by_key(&registration.probe_key)
            .await?
        {
            let mut data = Map::new();
            data.extend(optional_text("name", registration.name.as_deref()));
            data.extend(optional_text(
                "description",
                registration.description.as_deref(),
            ));
            data.insert("lastAlive".to_string(), Value::String(now.clone()));
            self.service
                .update_one_by_id(table, id, data, None, &props)
                .await?;
            return Ok(RegisteredProbe {
                id: id.to_string(),
                newly_registered: false,
            });
        }

        if let Some(name) = registration
            .name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
        {
            if let Some(id) = self
                .find_global_probe_to_take_over(name, &registration.probe_key)
                .await?
            {
                let mut data = Map::new();
                data.insert(
                    "key".to_string(),
                    Value::String(registration.probe_key.clone()),
                );
                data.extend(optional_text(
                    "description",
                    registration.description.as_deref(),
                ));
                data.insert("lastAlive".to_string(), Value::String(now.clone()));
                self.service
                    .update_one_by_id(table, id, data, None, &props)
                    .await?;
                return Ok(RegisteredProbe {
                    id: id.to_string(),
                    newly_registered: false,
                });
            }
        }

        // `DatabaseService.checkRequiredFields`: a new probe needs a name.
        let name = registration.name.clone().filter(|name| !name.is_empty());
        let name = name.ok_or(DbError::BadData(NAME_REQUIRED.to_string()))?;
        let mut data = Map::new();
        data.insert("isGlobalProbe".to_string(), Value::Bool(true));
        data.insert(
            "key".to_string(),
            Value::String(registration.probe_key.clone()),
        );
        data.insert("name".to_string(), Value::String(name.clone()));
        if let Some(description) = &registration.description {
            data.insert(
                "description".to_string(),
                Value::String(description.clone()),
            );
        }
        data.insert("lastAlive".to_string(), Value::String(now));
        data.insert(
            "connectionStatus".to_string(),
            Value::String(CONNECTED.to_string()),
        );
        data.insert(
            "shouldAutoEnableProbeOnNewMonitors".to_string(),
            Value::Bool(true),
        );
        // `ProbeService.onBeforeCreate` gives a new probe this version.
        data.insert(
            "probeVersion".to_string(),
            Value::String(NEW_PROBE_VERSION.to_string()),
        );
        let created = self.service.create(table, data, &props, Vec::new()).await?;
        let id = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        self.log_when_a_name_is_shared(&id, &name).await;
        Ok(RegisteredProbe {
            id,
            newly_registered: true,
        })
    }

    /// The global probe holding `presented_key` (`ProbeService.findGlobalProbeByKey`):
    /// every global probe's key is compared, the first match kept. One that has a project is that
    /// project's own, whatever it is marked as: registered as it, a probe of the server would do
    /// the project's work, and the project could read its key.
    async fn find_global_probe_by_key(
        &self,
        presented_key: &str,
    ) -> Result<Option<Uuid>, ProbeStoreError> {
        let rows = sqlx::query(
            r#"SELECT "_id", "key" FROM "Probe"
               WHERE "isGlobalProbe" = true AND "projectId" IS NULL AND "deletedAt" IS NULL
               LIMIT $1"#,
        )
        .bind(LIMIT_MAX)
        .fetch_all(&self.pool)
        .await?;
        let mut found = None;
        for row in rows {
            let stored: Option<String> = row.try_get("key")?;
            let is_match = stored
                .and_then(|stored| self.secrets.reveal(&stored))
                .is_some_and(|stored| timing_safe_equal(presented_key, &stored));
            if is_match && found.is_none() {
                found = Some(row.try_get::<Uuid, _>("_id")?);
            }
        }
        Ok(found)
    }

    /// The same-named global probe a registration takes over
    /// (`ShippedKeyTakeover.pickRowToTakeOver`): the one already holding the
    /// key, else the most recently alive one still holding a shipped key.
    async fn find_global_probe_to_take_over(
        &self,
        name: &str,
        presented_key: &str,
    ) -> Result<Option<Uuid>, ProbeStoreError> {
        let rows = sqlx::query(
            r#"SELECT "_id", "key", "lastAlive" FROM "Probe"
               WHERE "name" = $1 AND "isGlobalProbe" = true AND "projectId" IS NULL
                 AND "deletedAt" IS NULL
               LIMIT $2"#,
        )
        .bind(name)
        .bind(LIMIT_MAX)
        .fetch_all(&self.pool)
        .await?;
        let mut candidates: Vec<TakeoverCandidate> = Vec::new();
        for row in rows {
            let stored: Option<String> = row.try_get("key")?;
            candidates.push(TakeoverCandidate {
                id: row.try_get("_id")?,
                key: stored.and_then(|stored| self.secrets.reveal(&stored)),
                last_alive: row.try_get("lastAlive")?,
            });
        }
        Ok(pick_probe_to_take_over(&candidates, presented_key))
    }

    /// Warns when a new global probe shares its name with others
    /// (`logWhenANameIsShared`): it may be an old probe under a new key.
    async fn log_when_a_name_is_shared(&self, probe_id: &str, name: &str) {
        let (false, Some(id)) = (name.trim().is_empty(), parse_id(probe_id)) else {
            return;
        };
        let others: Result<i64, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "Probe"
               WHERE "isGlobalProbe" = true AND "projectId" IS NULL AND "name" = $1
                 AND "_id" <> $2 AND "deletedAt" IS NULL"#,
        )
        .bind(name)
        .bind(id)
        .fetch_one(&self.pool)
        .await;
        // A count that cannot be read warns of nothing.
        let others = others.unwrap_or(0);
        if others > 0 {
            tracing::warn!(
                "Global probe \"{name}\" registered under a key no global probe holds, so it is a new global probe ({probe_id}), and the {others} other global probe(s) named \"{name}\" keep their monitors. If it is the same probe under a new key, give it its old key back (Admin Dashboard > Settings > Global Probes > Show ID and Key on the old row; set it as PROBE_KEY, probes.<name>.key in the Helm chart or GLOBAL_PROBE_n_KEY in config.env), or move the old row's monitors to it with Move Monitors on the same page, then delete the old row. Pin the key so it does not change again: see the Helm chart's NOTES for GitOps."
            );
        }
    }

    /// Claims the monitors due to a probe and hands them out as the probe gets
    /// them (`claimMonitorProbesForProbing`): at most `claim_limit` (see
    /// [`claim_limit`]) of its enabled `MonitorProbe` rows due now whose monitor
    /// and project may be probed, oldest due first, each row locked as it is
    /// read and skipped when another claim holds it. Each claimed row's
    /// `lastPingAt` becomes now and its `nextPingAt` the next run of its
    /// monitor's schedule (a minute from now when it has none that can be read).
    /// That is written once all is read that the probe gets with them: when
    /// PostgreSQL fails in between, they are still due.
    #[cfg(any(test, feature = "testkit"))]
    pub async fn claim_monitors(
        &self,
        probe_id: &str,
        claim_limit: i64,
        synthetic_limit: Option<i64>,
    ) -> Result<MonitorClaim, ProbeStoreError> {
        self.claim_monitors_inner(probe_id, claim_limit, synthetic_limit, false)
            .await
    }

    /// Claims monitors for a probe request body (honoring `probeCapabilities`:
    /// attaches `secretValuesToHide` when `hideSecretValuesInLogs` is declared
    /// and withholds steps via `ProbeStepGate` when the probe is too old for TOTP
    /// codes or non-object/text request bodies).
    pub async fn claim_monitors_for_request(
        &self,
        probe_id: &str,
        claim_limit: i64,
        synthetic_limit: Option<i64>,
        request_body: &Value,
    ) -> Result<MonitorClaim, ProbeStoreError> {
        let hand_secret_values_to_hide =
            is_capability_declared(request_body, probe_capability::HIDE_SECRET_VALUES_IN_LOGS);
        let mut claim = self
            .claim_monitors_inner(
                probe_id,
                claim_limit,
                synthetic_limit,
                hand_secret_values_to_hide,
            )
            .await?;
        let gated = keep_steps_from_probes_too_old(
            std::mem::take(&mut claim.monitors),
            probe_id,
            request_body,
            ItemForProbeKind::Monitor,
            self.release.as_deref(),
            now_in_ms(),
        );
        claim.monitors = gated.items;
        claim.withheld_reports = gated.withheld_reports;
        Ok(claim)
    }

    async fn claim_monitors_inner(
        &self,
        probe_id: &str,
        claim_limit: i64,
        synthetic_limit: Option<i64>,
        hand_secret_values_to_hide: bool,
    ) -> Result<MonitorClaim, ProbeStoreError> {
        let Some(probe) = parse_id(probe_id) else {
            return Ok(MonitorClaim::default());
        };
        let now = now_in_ms();
        let fallback = now + Duration::minutes(1);
        let next = self.schedules.known_schedules(now);
        let synthetic = synthetic_claim_limit(synthetic_limit, claim_limit);

        let statement = claim_statement(synthetic.is_some());
        let mut query = sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .bind(probe)
            .bind(now)
            .bind(claim_limit)
            .bind(active_statuses())
            .bind(next.intervals)
            .bind(next.minutes)
            .bind(next.begin_at)
            .bind(next.next_ping_ats)
            .bind(fallback)
            .bind(SET_ASIDE_PER_CLAIM);
        if let Some(limit) = synthetic {
            query = query.bind(limit).bind(SYNTHETIC_MONITOR);
        }
        // Every read of the claim is made on its own connection: one that waited for a second one
        // would hold its rows meanwhile, and whoever has the connections may wait for these rows.
        let mut claiming = self.pool.begin().await?;
        let rows = query.fetch_all(&mut *claiming).await?;

        let stepped_over_flag = rows.iter().any(|row| {
            row.try_get::<Option<bool>, _>("steppedOver")
                .ok()
                .flatten()
                .unwrap_or(false)
        });
        let claimed = claimed_rows(&rows);
        let read = match self
            .read_for_claim(&mut claiming, &claimed, now, fallback)
            .await
        {
            Ok(read) => read,
            Err(error) => {
                // They are due again at once, as PostgreSQL makes them itself when it is out of
                // reach.
                if let Err(error) = claiming.rollback().await {
                    tracing::debug!(%error, "A claim of monitors was not taken back by name.");
                }
                return Err(error);
            }
        };
        // What is made of what was read takes as long as the monitors are large. Their rows are not
        // held for it, and no monitor can take its turn from the others by being slow to make.
        claiming.commit().await?;
        let (claim, steps_made, filled_in) = self
            .hand_out(&claimed, read, now, hand_secret_values_to_hide)
            .await;

        self.note_filled_in(probe, &filled_in, now).await;
        self.keep_steps_made(&steps_made).await;
        if (claimed.len() as i64) < claim_limit && stepped_over_flag {
            let due_before = claimed
                .first()
                .and_then(|row| row.due_at)
                .unwrap_or(now + Duration::milliseconds(1));
            self.set_aside_unprobeable(probe, now, due_before).await;
        }

        if let Some(hints) = &self.pending_work_hints {
            hints
                .record_poll_outcome(
                    probe_id,
                    pending_work_feature::MONITORS,
                    !claim.monitors.is_empty(),
                    Some(now),
                    None,
                )
                .await;
        }

        Ok(claim)
    }

    /// Notes which values of secrets were filled into what the probe is handed: its checks are
    /// read for them, whatever the secrets are by then.
    async fn note_filled_in(&self, probe_id: Uuid, filled_in: &[FilledIn], now: DateTime<Utc>) {
        if let Some(cache) = &self.cache {
            note_handed_out(cache, &self.secrets, probe_id, filled_in, now).await;
        }
    }

    /// Reads what the probe is handed with the `claimed` monitors, and writes the next run of those
    /// whose schedule is new.
    async fn read_for_claim(
        &self,
        claiming: &mut PgConnection,
        claimed: &[ClaimedRow],
        now: DateTime<Utc>,
        fallback: DateTime<Utc>,
    ) -> Result<ReadForClaim, ProbeStoreError> {
        let steps = self.monitor_steps_of(claiming, claimed).await?;
        self.schedule_new_intervals(claiming, claimed, now, fallback)
            .await?;

        let steps_of = |row: &ClaimedRow| steps.get(&row.monitor_id);
        let checks_devices = |row: &ClaimedRow| row.monitor_type.as_deref() == Some(NETWORK_DEVICE);
        let device_ids: HashSet<Uuid> = claimed
            .iter()
            .filter(|row| checks_devices(row))
            .filter_map(steps_of)
            .flat_map(|read| read.devices.iter().copied())
            .collect();
        let devices = CheckedDevices::read(claiming, &self.secrets, device_ids).await?;

        // The address and the credentials of a device may name secrets too.
        let devices_name_secrets = devices.name_secrets();
        let name_secrets: Vec<Uuid> = claimed
            .iter()
            .filter(|row| {
                steps_of(row).is_some_and(|read| read.name_secrets)
                    || (devices_name_secrets && checks_devices(row))
            })
            .map(|row| row.monitor_id)
            .collect();
        let secrets = if name_secrets.is_empty() {
            HashMap::new()
        } else {
            load_secrets_for_monitors_on(claiming, &self.secrets, &self.secret_cache, &name_secrets)
                .await?
        };
        Ok(ReadForClaim {
            steps,
            devices,
            secrets,
        })
    }

    /// The `claimed` monitors as their probe gets them, the probe steps made for them that are to
    /// be kept, and the values of secrets that were filled in.
    async fn hand_out(
        &self,
        claimed: &[ClaimedRow],
        mut read: ReadForClaim,
        now: DateTime<Utc>,
        hand_secret_values_to_hide: bool,
    ) -> (MonitorClaim, Vec<StepsMade>, Vec<FilledIn>) {
        let mut claim = MonitorClaim::default();
        let mut steps_made = Vec::new();
        let mut filled_in = Vec::new();
        let time = SharedTime::of(self.criteria_read_for);
        let mut turns = Turns::start();
        for row in claimed {
            let mut steps = read.steps.get_mut(&row.monitor_id);
            let bytes = steps.as_ref().map_or(0, |steps| steps.bytes);
            let secrets = read.secrets.get(&row.monitor_id);
            let (monitor, values) = out_of_the_way(bytes, || {
                if let Some(steps) = &mut steps {
                    let kept_on = steps.make_probe_steps(&time);
                    let kept_on = kept_on.filter(|_| self.steps_pace.take(1) == 1);
                    steps_made.extend(
                        kept_on.map(|version| (row.monitor_id, version, steps.steps.clone())),
                    );
                }
                let mut monitor = monitor_for_probe(&ClaimedMonitorRow {
                    monitor_id: row.monitor_id.to_string(),
                    project_id: row.project_id.map(|id| id.to_string()),
                    monitor_type: row.monitor_type.clone(),
                    monitoring_interval: row.monitoring_interval.clone(),
                    monitor_steps: steps.map(|steps| steps.steps.clone()),
                });
                read.devices.put_into(&mut monitor);
                let values = secrets.and_then(|secrets| {
                    fill_in_secrets(&mut monitor, secrets, hand_secret_values_to_hide)
                });
                leave_out_unreadable_steps(&mut monitor);
                (monitor, values)
            })
            .await;
            turns.next().await;

            filled_in.extend(values.map(|values| (row.monitor_id, values)));
            if row.monitor_type.as_deref() == Some(SYNTHETIC_MONITOR) {
                claim.synthetic_claimed += 1;
                // One that is pinged is checked again when its probe has an answer to it.
                if row.was_unchecked {
                    claim.checked_again.push(row.monitor_id);
                }
            }
            claim.monitors.push(monitor);
            claim.monitor_probe_ids.push(row.id.to_string());
            claim.handed_out.push((
                row.due_at,
                row.monitoring_interval
                    .as_deref()
                    .and_then(|interval| interval_in_ms(interval, now)),
            ));
        }
        (claim, steps_made, filled_in)
    }
}

/// What a claim reads, with the monitors that it takes, of what their probe is handed.
struct ReadForClaim {
    /// The steps of each monitor.
    steps: HashMap<Uuid, ClaimedSteps>,
    /// The network devices that they check.
    devices: CheckedDevices,
    /// The secrets that each monitor may use which names any.
    secrets: HashMap<Uuid, Vec<DecryptedMonitorSecret>>,
}

/// Substitutes `{{monitorSecrets.*}}` in the steps of `item`, a monitor or a monitor test as its
/// probe gets it, and attaches TOTP parameters (#14055). Answers which values were filled in;
/// `None` when it names no secret.
fn fill_in_secrets(
    item: &mut Value,
    secrets: &[DecryptedMonitorSecret],
    hand_secret_values_to_hide: bool,
) -> Option<BTreeSet<String>> {
    let monitor_type = item
        .get("monitorType")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let steps = item.get_mut("monitorSteps")?;
    steps_reference_secrets(steps).then(|| {
        populate_secrets_in_monitor_steps(
            steps,
            monitor_type.as_deref(),
            secrets,
            hand_secret_values_to_hide,
        )
    })
}

/// Has `item`, a monitor or a monitor test with all that its probe is handed, measure nothing
/// where its steps are some that no probe can read: none of the others would be checked either.
fn leave_out_unreadable_steps(item: &mut Value) {
    if replace_steps_no_probe_reads(item) {
        let id = item.get("_id").and_then(Value::as_str);
        tracing::error!(
            id,
            "A monitor, or a monitor test, is not checked: no probe could read its steps, nor with them any other monitor that it is handed. They have lists and objects more than {MAX_LEVELS_OF_STEPS} levels deep inside each other, or a key named \"{SERDE_JSON_KEY}\". Save it with other steps."
        );
    }
}

/// How many bytes of JSON `row` has in `columns`.
fn json_bytes(row: &PgRow, columns: &[&str]) -> usize {
    let bytes = |column: &&str| {
        let sent = row.try_get_raw(*column).ok()?;
        Some(sent.as_bytes().ok()?.len())
    };
    columns.iter().filter_map(bytes).sum()
}

/// A same-named global probe a registration may take over.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TakeoverCandidate {
    id: Uuid,
    /// Its key, decrypted (`None` when it cannot be read).
    key: Option<String>,
    last_alive: Option<DateTime<Utc>>,
}

/// The probe a registration takes over (`ShippedKeyTakeover.pickRowToTakeOver`):
/// the one already holding the key; else, of those still holding a key the
/// repository ships, the one alive last (never alive counts as earliest). A
/// probe whose key cannot be decrypted is not taken over (Node's read throws
/// on it, failing the registration).
fn pick_probe_to_take_over(candidates: &[TakeoverCandidate], presented_key: &str) -> Option<Uuid> {
    let holding = candidates
        .iter()
        .find(|candidate| candidate.key.as_deref() == Some(presented_key));
    let mut shipped: Vec<&TakeoverCandidate> = candidates
        .iter()
        .filter(|candidate| {
            candidate
                .key
                .as_deref()
                .is_some_and(|key| is_shipped_secret_value(Some(key)))
        })
        .collect();
    shipped.sort_by_key(|candidate| {
        std::cmp::Reverse(candidate.last_alive.map_or(-1, |at| at.timestamp_millis()))
    });
    holding
        .or(shipped.first().copied())
        .map(|candidate| candidate.id)
}

/// The claimed rows a claim's answer holds, in its order. One that cannot be read has had its turn:
/// the others do not wait for it.
fn claimed_rows(rows: &[PgRow]) -> Vec<ClaimedRow> {
    rows.iter()
        .filter_map(|row| {
            let id = row.try_get("monitorId").ok();
            one_of_many("claimed monitor", id, claimed_row(row)).flatten()
        })
        .collect()
}

/// A text column to write when the request gave one.
fn optional_text(column: &str, value: Option<&str>) -> Option<(String, Value)> {
    value.map(|value| (column.to_string(), Value::String(value.to_string())))
}

/// A claimed row of the claim's answer, or `None` for the row it answers
/// when nothing was claimed.
fn claimed_row(row: &PgRow) -> Result<Option<ClaimedRow>, sqlx::Error> {
    let Some(id) = row.try_get::<Option<Uuid>, _>("_id")? else {
        return Ok(None);
    };
    Ok(Some(ClaimedRow {
        id,
        due_at: row.try_get("dueAt")?,
        monitoring_interval: row.try_get("monitoringInterval")?,
        scheduled: row
            .try_get::<Option<bool>, _>("scheduled")?
            .unwrap_or(false),
        monitor_id: row.try_get("monitorId")?,
        project_id: row.try_get("monitorProjectId")?,
        monitor_type: row.try_get("monitorType")?,
        was_unchecked: row
            .try_get::<Option<bool>, _>("wasUnchecked")?
            .unwrap_or(false),
    }))
}

/// A monitor test as its probe gets it (`BaseModel.toJSON` of the test read
/// with `_id`, `projectId`, `monitorId`, `monitorType` and `monitorSteps`).
pub(super) fn monitor_test_for_probe(row: &PgRow) -> Result<Value, sqlx::Error> {
    let object_id = |id: Option<Uuid>| {
        id.map_or(
            Value::Null,
            |id| json!({"_type": "ObjectID", "value": id.to_string()}),
        )
    };
    let steps: Option<StoredJson> = row.try_get("monitorSteps")?;
    Ok(json!({
        "_id": row.try_get::<Uuid, _>("_id")?.to_string(),
        "projectId": object_id(row.try_get("projectId")?),
        "monitorId": object_id(row.try_get("monitorId")?),
        "monitorType": row.try_get::<Option<String>, _>("monitorType")?,
        "monitorSteps": steps.map_or(Value::Null, |steps| read_test_steps(&steps.0)),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(key: Option<&str>, minutes_ago: Option<i64>) -> TakeoverCandidate {
        TakeoverCandidate {
            id: Uuid::new_v4(),
            key: key.map(ToString::to_string),
            last_alive: minutes_ago.map(|minutes| Utc::now() - Duration::minutes(minutes)),
        }
    }

    #[test]
    fn takes_over_the_probe_node_takes_over() {
        let shipped = format!("{}-{}", "please", "change-this");
        let never_alive = candidate(Some(&shipped), None);
        let alive_long_ago = candidate(Some(&shipped), Some(60));
        let alive_lately = candidate(Some(&shipped), Some(1));
        let own_key = candidate(Some("a-long-random-key"), Some(600));
        let unreadable = candidate(None, Some(0));

        let all = [
            never_alive.clone(),
            alive_long_ago.clone(),
            alive_lately.clone(),
            own_key.clone(),
            unreadable.clone(),
        ];
        assert_eq!(
            pick_probe_to_take_over(&all, "a-long-random-key"),
            Some(own_key.id)
        );
        assert_eq!(
            pick_probe_to_take_over(&all, "another-key"),
            Some(alive_lately.id)
        );
        assert_eq!(
            pick_probe_to_take_over(&[never_alive.clone(), alive_long_ago.clone()], "k"),
            Some(alive_long_ago.id)
        );
        assert_eq!(
            pick_probe_to_take_over(std::slice::from_ref(&never_alive), "k"),
            Some(never_alive.id)
        );
        assert_eq!(pick_probe_to_take_over(&[own_key, unreadable], "k"), None);
    }

    #[test]
    fn read_synthetic_limit_follows_js_number_and_rejects_rust_inf_nan() {
        assert_eq!(read_synthetic_limit(Some(&serde_json::json!(4))), Some(4));
        assert_eq!(
            read_synthetic_limit(Some(&serde_json::json!("\u{feff} 7.9 \u{feff}"))),
            Some(7)
        );
        assert_eq!(
            read_synthetic_limit(Some(&serde_json::json!("0x10"))),
            Some(16)
        );
        assert_eq!(read_synthetic_limit(Some(&serde_json::json!(""))), None);
        assert_eq!(read_synthetic_limit(Some(&serde_json::json!("inf"))), None);
        assert_eq!(read_synthetic_limit(Some(&serde_json::json!("-inf"))), None);
        assert_eq!(read_synthetic_limit(Some(&serde_json::json!("NaN"))), None);
        assert_eq!(read_synthetic_limit(Some(&serde_json::json!("nan"))), None);
        assert_eq!(
            read_synthetic_limit(Some(&serde_json::json!("Infinity"))),
            None
        );
        assert_eq!(
            read_synthetic_limit(Some(&serde_json::json!("\u{85}5"))),
            None
        );
    }
}
