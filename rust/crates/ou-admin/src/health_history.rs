//! The record of what OneUptime Health finds (#14399): each finding's
//! periods, every check, and what changed on the server
//! (`InstallationHealthHistory`, `InstanceHealthFindingPeriodService`,
//! `InstanceHealthCheckRunService`, `InstanceChangeReader`).
//!
//! The Workers' `InstanceHealth:RecordFindings` writes it every five
//! minutes ([`record_check`]) and drops what is older than 90 days
//! ([`prune`]). `GET /api/admin/health/findings-history` answers it in
//! Node's shape ([`read_history`]), and the jobs that tell master admins
//! read its periods ([`read_periods`]).
//!
//! A period opens when a check finds something to fix or to look at, and
//! closes after two checks in a row that did not find it, at the first of
//! them. A check that did not see a finding counts towards closing it only
//! when it could have seen it: no datastore every check reads was out of
//! reach, and the check that finds its kind ran (Node's
//! `isInstallationHealthCheckComplete`, check by check, [`CheckCoverage`]).
//! A kind none of this release's checks finds stays as the last check that
//! found it left it.

use std::collections::{BTreeSet, HashMap};
use std::str::FromStr as _;

use chrono::{DateTime, Duration, LocalResult, NaiveDate, SecondsFormat, TimeZone as _, Utc};
use ou_tz::Tz;
use serde::{Serialize, Serializer};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row as _};
use uuid::Uuid;

use crate::health_catalogue::{catalogue, finding_kind, HealthFinding, UNCHECKED_PREFIX};
use crate::health_findings::{check_of_finding, InstallationHealthReport, QUEUE_VALKEY_CHECK};
use crate::status_health::InstallationHealthLevel;

/// Checks in a row that did not see a finding before its period closes
/// (`INSTALLATION_HEALTH_HISTORY_CLEAR_CHECKS_TO_CLOSE`).
pub const CLEAR_CHECKS_TO_CLOSE: i64 = 2;

/// Days the checks, the closed periods and the changes are kept
/// (`INSTALLATION_HEALTH_HISTORY_RETENTION_IN_DAYS`).
pub const RETENTION_DAYS: i32 = 90;

/// The days the History page shows, and the most the API answers.
pub const DEFAULT_DAYS: i64 = 30;
/// The most days one read answers: as long as the record is kept.
pub const MAX_DAYS: i64 = 90;

/// Minutes with no check that make a gap; the Workers record while their
/// newest check is younger (`INSTALLATION_HEALTH_HISTORY_GAP_IN_MINUTES`).
pub const GAP_MINUTES: i64 = 15;

/// The most periods one read returns, newest first.
pub const MAX_PERIODS: i64 = 5000;

/// The most checks one read takes: 90 days of one every 5 minutes, and room.
const MAX_CHECKS_PER_READ: i64 = 40_000;

/// The longest key a period keeps (`INSTALLATION_HEALTH_FINDING_ID_MAX_LENGTH`).
pub const FINDING_KEY_MAX_LENGTH: usize = 500;

/// Findings that say a datastore every check reads is out of reach: a check
/// with one of them sees nothing gone.
const UNREACHABLE_DATASTORE_FINDINGS: [&str; 4] =
    ["postgres", "clickhouse", "valkey", "queue-valkey"];

/// Hours before the window its changes are read from: a change shortly
/// before a finding began is shown with it.
const CHANGE_SHORTLY_BEFORE_HOURS: i64 = 2;

/// The most changes of each kind one read answers: the newest.
const CHANGE_MAX_PER_READ: i64 = 500;

/// The most names - of settings, of migrations - one change keeps.
const CHANGE_MAX_NAMES: usize = 100;

/// The kinds of change (`InstanceChangeKind`).
const CHANGE_KINDS: [&str; 4] = [
    "process-started",
    "version-changed",
    "settings-changed",
    "migrations-ran",
];

/// A time as JavaScript's `toISOString` writes it: `2026-12-03T14:05:00.000Z`.
pub fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A time to the millisecond, as a JavaScript `Date` keeps it.
fn to_millis(at: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(at.timestamp_millis()).unwrap_or(at)
}

fn serialize_iso<S: Serializer>(at: &DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&iso(*at))
}

fn serialize_optional_iso<S: Serializer>(
    at: &Option<DateTime<Utc>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match at {
        Some(at) => serializer.serialize_str(&iso(*at)),
        None => serializer.serialize_none(),
    }
}

/// `"fix"` or `"warn"`, the levels the record keeps; anything else is none.
fn read_level(value: Option<&str>) -> Option<InstallationHealthLevel> {
    match value {
        Some("fix") => Some(InstallationHealthLevel::Fix),
        Some("warn") => Some(InstallationHealthLevel::Warn),
        _ => None,
    }
}

fn level_name(level: InstallationHealthLevel) -> &'static str {
    match level {
        InstallationHealthLevel::Fix => "fix",
        InstallationHealthLevel::Warn => "warn",
        InstallationHealthLevel::Info => "info",
    }
}

/// Fix is worse than Warn (`getWorseInstallationHealthLevel`).
fn worse(left: InstallationHealthLevel, right: InstallationHealthLevel) -> InstallationHealthLevel {
    if left == InstallationHealthLevel::Fix || right == InstallationHealthLevel::Fix {
        InstallationHealthLevel::Fix
    } else {
        InstallationHealthLevel::Warn
    }
}

/// Whether a finding asks for anything (`InstallationHealthUtil.needsAttention`):
/// something to fix or to look at. An info finding is not recorded.
pub fn needs_attention(level: InstallationHealthLevel) -> bool {
    matches!(
        level,
        InstallationHealthLevel::Fix | InstallationHealthLevel::Warn
    )
}

/// A count as Node's `toCount` reads one: a whole number, 0 at least.
fn to_count(value: Option<i32>) -> i64 {
    value.map_or(0, |count| i64::from(count.max(0)))
}

/// A period still open, as the recorder reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPeriod {
    /// Its row.
    pub id: Uuid,
    /// What it is about: the finding's id.
    pub finding_key: String,
    /// The worst level it has had.
    pub level: InstallationHealthLevel,
    /// The checks that saw it.
    pub check_count: i64,
    /// Checks in a row that did not see it, and the first of them.
    pub clear_check_count: i64,
    /// The first check that no longer saw it.
    pub cleared_at: Option<DateTime<Utc>>,
    /// When it opened.
    pub opened_at: DateTime<Utc>,
}

/// A finding no period was open for: a new period, opened by this check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeriodToOpen {
    /// The finding's id, as the period keeps it.
    pub finding_key: String,
    /// Its kind: the `InstallationHealthFindingId` it is one of.
    pub kind: String,
    /// What it says.
    pub finding: HealthFinding,
}

/// An open period this check saw again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeriodSeen {
    /// Its row.
    pub id: Uuid,
    /// The finding's id.
    pub finding_key: String,
    /// What it says now.
    pub finding: HealthFinding,
    /// Its worst level, with this check's.
    pub level: InstallationHealthLevel,
    /// This check's level is worse than any before: its worst finding is this one.
    pub is_worse: bool,
    /// The checks that saw it, this one too.
    pub check_count: i64,
}

/// An open period this check did not see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeriodNotSeen {
    /// Its row.
    pub id: Uuid,
    /// The finding's id.
    pub finding_key: String,
    /// Checks in a row that did not see it, and could have.
    pub clear_check_count: i64,
    /// The first check that no longer saw it.
    pub cleared_at: DateTime<Utc>,
    /// It closes with this check, at `cleared_at`.
    pub is_closed: bool,
}

/// What one check changes in the record (`InstallationHealthPeriodChanges`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PeriodChanges {
    /// Every check of OneUptime Health ran: Node's complete check.
    pub is_complete: bool,
    /// Periods to open.
    pub to_open: Vec<PeriodToOpen>,
    /// Open periods seen again.
    pub seen: Vec<PeriodSeen>,
    /// Open periods not seen.
    pub not_seen: Vec<PeriodNotSeen>,
}

/// One check of OneUptime Health, as the record reads it (the part of
/// Node's `InstallationHealthAnswer` it keeps): when it ended, what it
/// found, the checks that ran and those that could not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthCheck {
    /// When the checks finished.
    pub checked_at: DateTime<Utc>,
    /// What it found, in the catalogue's words.
    pub findings: Vec<HealthFinding>,
    /// The checks that ran (`InstallationHealthCheck`).
    pub checked: Vec<String>,
    /// The checks that could not run.
    pub unchecked: Vec<String>,
}

impl HealthCheck {
    /// What the evaluator's checks found.
    pub fn of_report(report: &InstallationHealthReport) -> Self {
        Self {
            checked_at: report.checked_at,
            findings: report.findings.clone(),
            checked: report.checked.clone(),
            unchecked: report
                .unchecked
                .iter()
                .map(|entry| entry.check.clone())
                .collect(),
        }
    }
}

/// What one check could see (`isInstallationHealthCheckComplete`, check by check).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckCoverage {
    /// A datastore every check reads was out of reach: nothing not seen is
    /// known to be gone.
    pub datastore_unreachable: bool,
    /// The checks that ran (`InstallationHealthCheck`).
    pub checked: BTreeSet<String>,
    /// Every check of OneUptime Health ran, and no datastore was out of
    /// reach: what the record keeps of the check as `isComplete`.
    pub is_complete: bool,
}

impl CheckCoverage {
    /// What a check that found `findings`, ran `checked` and could not run
    /// `unchecked` could see.
    pub fn of(findings: &[HealthFinding], checked: &[String], unchecked: &[String]) -> Self {
        let datastore_unreachable = findings
            .iter()
            .any(|finding| UNREACHABLE_DATASTORE_FINDINGS.contains(&finding.id.as_str()));
        let checked: BTreeSet<String> = checked
            .iter()
            .filter(|check| !unchecked.contains(check))
            .cloned()
            .collect();
        let is_complete = !datastore_unreachable
            && unchecked.is_empty()
            && catalogue()
                .checks
                .iter()
                .all(|entry| entry.check == QUEUE_VALKEY_CHECK || checked.contains(&entry.check));
        Self {
            datastore_unreachable,
            checked,
            is_complete,
        }
    }

    /// What one check of OneUptime Health could see.
    pub fn of_check(check: &HealthCheck) -> Self {
        Self::of(&check.findings, &check.checked, &check.unchecked)
    }

    /// Whether this check would have found a finding of `kind` that is
    /// still there: every check ran, or the one that finds the kind did
    /// with every datastore in reach.
    pub fn would_find(&self, kind: &str) -> bool {
        if self.is_complete {
            return true;
        }
        !self.datastore_unreachable
            && check_of_finding(kind).is_some_and(|check| self.checked.contains(check))
    }

    /// Whether this check would have found the finding `key` that is still
    /// there: a check that could not run (`unchecked-<check>`) is no longer
    /// said so once it runs, and any other finding as its kind is
    /// ([`Self::would_find`]).
    pub fn would_find_key(&self, key: &str) -> bool {
        match key.strip_prefix(UNCHECKED_PREFIX) {
            Some(check) => self.is_complete || self.checked.contains(check),
            None => self.would_find(&finding_kind(key)),
        }
    }
}

/// What one check changes in the record, from the periods open before it
/// and what it found (`planInstallationHealthPeriodChanges`). Pure.
///
/// Each finding once, by its id, at its worst; info findings are not
/// recorded. A finding with no open period opens one; one with an open
/// period is seen again. An open period the check did not find is not seen:
/// it counts a check towards closing only when the check would have found
/// it ([`CheckCoverage::would_find`]), and closes after
/// [`CLEAR_CHECKS_TO_CLOSE`] of them, at the first check that no longer saw
/// it.
pub fn plan_period_changes(
    open_periods: &[OpenPeriod],
    findings: &[HealthFinding],
    coverage: &CheckCoverage,
    checked_at: DateTime<Utc>,
) -> PeriodChanges {
    let mut found: Vec<HealthFinding> = Vec::new();
    let mut found_at: HashMap<String, usize> = HashMap::new();
    for finding in findings {
        if finding.id.is_empty() || !needs_attention(finding.level) {
            continue;
        }
        match found_at.get(&finding.id) {
            None => {
                found_at.insert(finding.id.clone(), found.len());
                found.push(finding.clone());
            }
            Some(&index) => {
                if let Some(earlier) = found.get_mut(index) {
                    if earlier.level != InstallationHealthLevel::Fix
                        && finding.level == InstallationHealthLevel::Fix
                    {
                        *earlier = finding.clone();
                    }
                }
            }
        }
    }

    let mut open: Vec<&OpenPeriod> = Vec::new();
    let mut open_by_key: HashMap<&str, &OpenPeriod> = HashMap::new();
    for period in open_periods {
        if !open_by_key.contains_key(period.finding_key.as_str()) {
            open_by_key.insert(period.finding_key.as_str(), period);
            open.push(period);
        }
    }

    let mut changes = PeriodChanges {
        is_complete: coverage.is_complete,
        ..PeriodChanges::default()
    };

    for finding in &found {
        match open_by_key.get(finding.id.as_str()) {
            None => changes.to_open.push(PeriodToOpen {
                finding_key: finding.id.clone(),
                kind: finding_kind(&finding.id),
                finding: finding.clone(),
            }),
            Some(period) => {
                let level = worse(period.level, finding.level);
                changes.seen.push(PeriodSeen {
                    id: period.id,
                    finding_key: finding.id.clone(),
                    finding: finding.clone(),
                    level,
                    is_worse: level != period.level,
                    check_count: period.check_count + 1,
                });
            }
        }
    }

    for period in open {
        if found_at.contains_key(&period.finding_key) {
            continue;
        }
        let clear_check_count = if coverage.would_find_key(&period.finding_key) {
            period.clear_check_count + 1
        } else {
            period.clear_check_count
        };
        changes.not_seen.push(PeriodNotSeen {
            id: period.id,
            finding_key: period.finding_key.clone(),
            clear_check_count,
            cleared_at: period.cleared_at.unwrap_or(checked_at),
            is_closed: clear_check_count >= CLEAR_CHECKS_TO_CLOSE,
        });
    }

    changes
}

/// A finding's id as a period keeps it: its first 500 characters.
fn stored_key(key: &str) -> String {
    match key.char_indices().nth(FINDING_KEY_MAX_LENGTH) {
        Some((end, _)) => key.get(..end).unwrap_or(key).to_string(),
        None => key.to_string(),
    }
}

/// What one check wrote to the record.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RecordedCheck {
    /// Periods it opened.
    pub opened: u64,
    /// Open periods it saw again.
    pub seen: u64,
    /// Open periods it did not see.
    pub not_seen: u64,
    /// Periods it closed.
    pub closed: u64,
    /// Things to fix and to look at it found.
    pub fix_count: u64,
    /// Things to look at it found.
    pub warn_count: u64,
    /// Every check of OneUptime Health ran.
    pub is_complete: bool,
}

/// Writes one check of OneUptime Health to the record
/// (`recordInstallationHealthCheck`): opens, sees and closes the periods of
/// what it found as [`plan_period_changes`] says, then keeps the check, with
/// how many things to fix and to look at it found. A period another writer
/// opened first is theirs.
pub async fn record_check(
    pool: &PgPool,
    check: &HealthCheck,
) -> Result<RecordedCheck, sqlx::Error> {
    let checked_at = to_millis(check.checked_at);
    let findings: Vec<HealthFinding> = check
        .findings
        .iter()
        .map(|finding| {
            let mut stored = finding.clone();
            stored.id = stored_key(&finding.id);
            stored
        })
        .collect();
    let coverage = CheckCoverage::of_check(check);
    let open_periods = read_open_periods(pool).await?;
    let changes = plan_period_changes(&open_periods, &findings, &coverage, checked_at);

    let mut recorded = RecordedCheck {
        is_complete: changes.is_complete,
        ..RecordedCheck::default()
    };
    for to_open in &changes.to_open {
        if open_period(pool, to_open, checked_at).await? {
            recorded.opened += 1;
        }
    }
    for seen in &changes.seen {
        mark_seen(pool, seen, checked_at).await?;
        recorded.seen += 1;
    }
    for not_seen in &changes.not_seen {
        mark_not_seen(pool, not_seen).await?;
        recorded.not_seen += 1;
        if not_seen.is_closed {
            recorded.closed += 1;
        }
    }

    recorded.fix_count = count_of(&findings, InstallationHealthLevel::Fix);
    recorded.warn_count = count_of(&findings, InstallationHealthLevel::Warn);
    sqlx::query(
        r#"INSERT INTO "InstanceHealthCheckRun" ("_id", "checkedAt", "fixCount",
              "warnCount", "isComplete", "version", "createdByActorType")
           VALUES ($1, $2, $3, $4, $5, 1, 'System')"#,
    )
    .bind(Uuid::now_v7())
    .bind(checked_at)
    .bind(i32::try_from(recorded.fix_count).unwrap_or(i32::MAX))
    .bind(i32::try_from(recorded.warn_count).unwrap_or(i32::MAX))
    .bind(changes.is_complete)
    .execute(pool)
    .await?;

    Ok(recorded)
}

fn count_of(findings: &[HealthFinding], level: InstallationHealthLevel) -> u64 {
    u64::try_from(findings.iter().filter(|f| f.level == level).count()).unwrap_or(u64::MAX)
}

/// Every period still open, oldest first (`readOpenPeriods`).
pub async fn read_open_periods(pool: &PgPool) -> Result<Vec<OpenPeriod>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "findingKey", "level", "openedAt", "clearedAt", "checkCount",
                  "clearCheckCount"
           FROM "InstanceHealthFindingPeriod"
           WHERE "closedAt" IS NULL AND "deletedAt" IS NULL
           ORDER BY "openedAt" ASC"#,
    )
    .fetch_all(pool)
    .await?;
    let mut periods = Vec::with_capacity(rows.len());
    for row in rows {
        let level: Option<String> = row.try_get("level")?;
        periods.push(OpenPeriod {
            id: row.try_get("_id")?,
            finding_key: row.try_get("findingKey")?,
            level: read_level(level.as_deref()).unwrap_or(InstallationHealthLevel::Warn),
            check_count: to_count(row.try_get("checkCount")?),
            clear_check_count: to_count(row.try_get("clearCheckCount")?),
            cleared_at: row.try_get("clearedAt")?,
            opened_at: row.try_get("openedAt")?,
        });
    }
    Ok(periods)
}

fn finding_json(finding: &HealthFinding) -> Result<Value, sqlx::Error> {
    serde_json::to_value(finding).map_err(|err| sqlx::Error::Encode(Box::new(err)))
}

/// Opens a period, unless another writer opened one for the key first.
async fn open_period(
    pool: &PgPool,
    to_open: &PeriodToOpen,
    checked_at: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let finding = finding_json(&to_open.finding)?;
    let opened: Option<Uuid> = sqlx::query_scalar(
        r#"INSERT INTO "InstanceHealthFindingPeriod" ("_id", "findingKey",
              "findingId", "level", "lastLevel", "openedAt", "lastSeenAt",
              "checkCount", "clearCheckCount", "worstFinding", "lastFinding",
              "version", "createdByActorType", "fixSince")
           VALUES ($1, $2, $3, $4, $4, $5, $5, 1, 0, $6::jsonb, $6::jsonb, 1, 'System',
                   CASE WHEN $4::varchar = 'fix' THEN $5::timestamptz END)
           ON CONFLICT ("findingKey")
             WHERE "closedAt" IS NULL AND "deletedAt" IS NULL
             DO NOTHING
           RETURNING "_id""#,
    )
    .bind(Uuid::new_v4())
    .bind(&to_open.finding_key)
    .bind(&to_open.kind)
    .bind(level_name(to_open.finding.level))
    .bind(checked_at)
    .bind(&finding)
    .fetch_optional(pool)
    .await?;
    Ok(opened.is_some())
}

async fn mark_seen(
    pool: &PgPool,
    seen: &PeriodSeen,
    checked_at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let finding = finding_json(&seen.finding)?;
    sqlx::query(
        r#"UPDATE "InstanceHealthFindingPeriod"
           SET "lastSeenAt" = GREATEST("lastSeenAt", $2),
               "lastLevel" = $3,
               "level" = $4,
               "lastFinding" = $5::jsonb,
               "worstFinding" = CASE WHEN $6 THEN $5::jsonb ELSE "worstFinding" END,
               "fixSince" = CASE WHEN $3::varchar = 'fix'
                                      AND "lastLevel" IS DISTINCT FROM 'fix'
                                 THEN $2 ELSE "fixSince" END,
               "checkCount" = "checkCount" + 1,
               "clearCheckCount" = 0,
               "clearedAt" = NULL,
               "updatedAt" = now(),
               "version" = "version" + 1
           WHERE "_id" = $1 AND "closedAt" IS NULL AND "deletedAt" IS NULL"#,
    )
    .bind(seen.id)
    .bind(checked_at)
    .bind(level_name(seen.finding.level))
    .bind(level_name(seen.level))
    .bind(&finding)
    .bind(seen.is_worse)
    .execute(pool)
    .await?;
    Ok(())
}

async fn mark_not_seen(pool: &PgPool, not_seen: &PeriodNotSeen) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "InstanceHealthFindingPeriod"
           SET "clearCheckCount" = $2,
               "clearedAt" = $3,
               "closedAt" = CASE WHEN $4 THEN $3::timestamptz ELSE NULL END,
               "updatedAt" = now(),
               "version" = "version" + 1
           WHERE "_id" = $1 AND "closedAt" IS NULL AND "deletedAt" IS NULL"#,
    )
    .bind(not_seen.id)
    .bind(i32::try_from(not_seen.clear_check_count).unwrap_or(i32::MAX))
    .bind(not_seen.cleared_at)
    .bind(not_seen.is_closed)
    .execute(pool)
    .await?;
    Ok(())
}

/// What one prune dropped.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pruned {
    /// Periods closed more than 90 days ago.
    pub periods: u64,
    /// Checks older than 90 days.
    pub checks: u64,
    /// Changes older than 90 days.
    pub changes: u64,
}

/// Drops what the record keeps no longer: periods closed, checks made and
/// changes made more than 90 days ago (`pruneInstallationHealthHistory`).
pub async fn prune(pool: &PgPool) -> Result<Pruned, sqlx::Error> {
    let periods = sqlx::query(
        r#"DELETE FROM "InstanceHealthFindingPeriod"
           WHERE "closedAt" IS NOT NULL
             AND "closedAt" < now() - make_interval(days => $1)"#,
    )
    .bind(RETENTION_DAYS)
    .execute(pool)
    .await?
    .rows_affected();
    let checks = sqlx::query(
        r#"DELETE FROM "InstanceHealthCheckRun"
           WHERE "checkedAt" < now() - make_interval(days => $1)"#,
    )
    .bind(RETENTION_DAYS)
    .execute(pool)
    .await?
    .rows_affected();
    let changes = sqlx::query(
        r#"DELETE FROM "InstanceChangeEvent"
           WHERE "occurredAt" < now() - make_interval(days => $1)"#,
    )
    .bind(RETENTION_DAYS)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(Pruned {
        periods,
        checks,
        changes,
    })
}

/// One period of a finding, as the API answers it
/// (`InstallationHealthHistoryPeriod`; times are ISO).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryPeriod {
    /// The finding's id.
    pub finding_key: String,
    /// Its kind, as this server reads it now.
    pub kind: String,
    /// The worst level it had.
    pub level: InstallationHealthLevel,
    /// Its level when last seen.
    pub last_level: InstallationHealthLevel,
    /// When it opened.
    #[serde(serialize_with = "serialize_iso")]
    pub opened_at: DateTime<Utc>,
    /// When a check last found it.
    #[serde(serialize_with = "serialize_iso")]
    pub last_seen_at: DateTime<Utc>,
    /// The first check that no longer saw it; none while it is seen.
    #[serde(serialize_with = "serialize_optional_iso")]
    pub cleared_at: Option<DateTime<Utc>>,
    /// When it closed (its `cleared_at`); none while it is open.
    #[serde(serialize_with = "serialize_optional_iso")]
    pub closed_at: Option<DateTime<Utc>>,
    /// The checks that saw it.
    pub check_count: i64,
    /// What the finding said when last seen.
    pub finding: Value,
    /// What it said at its worst.
    pub worst_finding: Value,
    /// The check that found it something to fix, when it was not before; none
    /// while it never was, and for a period that an older release opened.
    #[serde(skip)]
    pub fix_since: Option<DateTime<Utc>>,
}

impl HistoryPeriod {
    /// A text the finding said when last seen, `title` or `sentence`; none
    /// when it is empty or not there.
    pub fn finding_text(&self, field: &str) -> Option<&str> {
        self.finding
            .get(field)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    }
}

/// A finding as the record keeps one: an object with an id.
fn read_finding(value: Option<Value>) -> Option<Value> {
    let value = match value? {
        Value::String(text) => serde_json::from_str(&text).ok()?,
        value => value,
    };
    value
        .get("id")
        .and_then(Value::as_str)
        .is_some()
        .then_some(value)
        .filter(Value::is_object)
}

/// The periods still open, and those that closed since `from`, newest
/// first, at most `limit` (`readPeriods`). A row the record cannot read is
/// left out.
pub async fn read_periods(
    pool: &PgPool,
    from: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<HistoryPeriod>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "findingKey", "level", "lastLevel", "openedAt", "lastSeenAt",
                  "clearedAt", "closedAt", "checkCount", "worstFinding", "lastFinding", "fixSince"
           FROM "InstanceHealthFindingPeriod"
           WHERE "deletedAt" IS NULL
             AND ("closedAt" IS NULL OR "closedAt" >= $1)
           ORDER BY "openedAt" DESC
           LIMIT $2"#,
    )
    .bind(from)
    .bind(limit.max(1))
    .fetch_all(pool)
    .await?;
    let mut periods = Vec::with_capacity(rows.len());
    for row in rows {
        let level: Option<String> = row.try_get("level")?;
        let last_level: Option<String> = row.try_get("lastLevel")?;
        let opened_at: Option<DateTime<Utc>> = row.try_get("openedAt")?;
        let last_seen_at: Option<DateTime<Utc>> = row.try_get("lastSeenAt")?;
        let finding_key: Option<String> = row.try_get("findingKey")?;
        let (Some(level), Some(opened_at), Some(last_seen_at), Some(finding_key), Some(finding)) = (
            read_level(level.as_deref()),
            opened_at,
            last_seen_at,
            finding_key,
            read_finding(row.try_get("lastFinding")?),
        ) else {
            continue;
        };
        let worst_finding =
            read_finding(row.try_get("worstFinding")?).unwrap_or_else(|| finding.clone());
        periods.push(HistoryPeriod {
            kind: finding_kind(&finding_key),
            finding_key,
            level,
            last_level: read_level(last_level.as_deref()).unwrap_or(level),
            opened_at,
            last_seen_at,
            cleared_at: row.try_get("clearedAt")?,
            closed_at: row.try_get("closedAt")?,
            check_count: to_count(row.try_get("checkCount")?),
            finding,
            worst_finding,
            fix_since: row.try_get("fixSince")?,
        });
    }
    Ok(periods)
}

/// One check, as the record keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckSample {
    /// When it ran.
    pub checked_at: DateTime<Utc>,
    /// Things to fix it found.
    pub fix_count: i64,
    /// Things to look at it found.
    pub warn_count: i64,
    /// Every check of OneUptime Health ran.
    pub is_complete: bool,
}

/// The checks of a window, and the oldest and newest the record keeps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunsRead {
    /// The checks in the window, oldest first.
    pub samples: Vec<CheckSample>,
    /// The oldest check kept; none before the first.
    pub first_check_at: Option<DateTime<Utc>>,
    /// The newest check kept; none before the first.
    pub last_check_at: Option<DateTime<Utc>>,
}

/// The checks from `from` to `to`, and the oldest and newest kept (`readRuns`).
pub async fn read_runs(
    pool: &PgPool,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<RunsRead, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "checkedAt", "fixCount", "warnCount", "isComplete"
           FROM "InstanceHealthCheckRun"
           WHERE "deletedAt" IS NULL
             AND "checkedAt" >= $1 AND "checkedAt" <= $2
           ORDER BY "checkedAt" ASC
           LIMIT $3"#,
    )
    .bind(from)
    .bind(to)
    .bind(MAX_CHECKS_PER_READ)
    .fetch_all(pool)
    .await?;
    let mut samples = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(checked_at) = row.try_get::<Option<DateTime<Utc>>, _>("checkedAt")? else {
            continue;
        };
        samples.push(CheckSample {
            checked_at,
            fix_count: to_count(row.try_get("fixCount")?),
            warn_count: to_count(row.try_get("warnCount")?),
            is_complete: row.try_get::<Option<bool>, _>("isComplete")? != Some(false),
        });
    }
    let summary = sqlx::query(
        r#"SELECT MIN("checkedAt") AS "firstCheckAt", MAX("checkedAt") AS "lastCheckAt"
           FROM "InstanceHealthCheckRun"
           WHERE "deletedAt" IS NULL"#,
    )
    .fetch_one(pool)
    .await?;
    Ok(RunsRead {
        samples,
        first_check_at: summary.try_get("firstCheckAt")?,
        last_check_at: summary.try_get("lastCheckAt")?,
    })
}

/// A text of a change's metadata: a string that is not blank, as it is.
fn read_text(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(str::to_string)
}

/// Names, each once, trimmed, at most [`CHANGE_MAX_NAMES`] (`getInstanceChangeNames`).
fn change_names(values: &[Value]) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for value in values {
        let trimmed = value.as_str().map(str::trim).unwrap_or_default();
        if trimmed.is_empty() || kept.iter().any(|name| name == trimmed) {
            continue;
        }
        kept.push(trimmed.to_string());
        if kept.len() >= CHANGE_MAX_NAMES {
            break;
        }
    }
    kept
}

/// The settings a change names, each with its title (`readFields`).
fn change_fields(value: Option<&Value>) -> Vec<Value> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let name = read_text(item.get("name"))?;
            let title = read_text(item.get("title")).unwrap_or_else(|| name.clone());
            let mut field = Map::new();
            field.insert("name".to_string(), Value::String(name));
            field.insert("title".to_string(), Value::String(title));
            Some(Value::Object(field))
        })
        .collect()
}

struct InstanceChangeInput<'a> {
    id: Uuid,
    kind: &'a str,
    occurred_at: DateTime<Utc>,
    app_version: Option<String>,
    actor_user_id: Option<Uuid>,
    actor_name: Option<String>,
    summary: Option<String>,
    metadata: &'a Value,
}

/// One change as the API answers it (`InstanceChange`), or none when its
/// kind is none of [`CHANGE_KINDS`] (`toChange`).
fn change_answer(input: InstanceChangeInput<'_>) -> Option<Value> {
    let InstanceChangeInput {
        id,
        kind,
        occurred_at,
        app_version,
        actor_user_id,
        actor_name,
        summary,
        metadata,
    } = input;
    if !CHANGE_KINDS.contains(&kind) {
        return None;
    }
    let migrations: Vec<String> = metadata
        .get("migrations")
        .and_then(Value::as_array)
        .map(|names| change_names(names))
        .unwrap_or_default();
    let named = i64::try_from(migrations.len()).unwrap_or(i64::MAX);
    let migration_count = match metadata.get("migrationCount").and_then(Value::as_f64) {
        #[allow(clippy::cast_possible_truncation)]
        Some(count) if count.is_finite() => (count.floor() as i64).max(named),
        _ => named,
    };
    let mut change = Map::new();
    change.insert("id".to_string(), Value::String(id.to_string()));
    change.insert("kind".to_string(), Value::String(kind.to_string()));
    change.insert("at".to_string(), Value::String(iso(occurred_at)));
    change.insert(
        "appVersion".to_string(),
        app_version
            .filter(|version| !version.is_empty())
            .map_or(Value::Null, Value::String),
    );
    for field in ["role", "hostname", "fromVersion"] {
        change.insert(
            field.to_string(),
            read_text(metadata.get(field)).map_or(Value::Null, Value::String),
        );
    }
    change.insert(
        "fields".to_string(),
        Value::Array(change_fields(metadata.get("fields"))),
    );
    change.insert(
        "actorUserId".to_string(),
        actor_user_id.map_or(Value::Null, |id| Value::String(id.to_string())),
    );
    change.insert(
        "actorName".to_string(),
        actor_name.map_or(Value::Null, Value::String),
    );
    change.insert(
        "credential".to_string(),
        read_text(metadata.get("credential")).map_or(Value::Null, Value::String),
    );
    change.insert(
        "migrations".to_string(),
        Value::Array(migrations.into_iter().map(Value::String).collect()),
    );
    change.insert("migrationCount".to_string(), Value::from(migration_count));
    change.insert(
        "summary".to_string(),
        Value::String(summary.unwrap_or_default()),
    );
    Some(Value::Object(change))
}

/// What changed on the server from shortly before `from` to `to`, newest
/// first, the newest 500 of each kind (`readInstanceChanges`): process
/// starts, version changes, settings saved and migrations run. With the
/// names of who changed settings when `with_actor_names`; none when the
/// changes cannot be read.
pub async fn read_changes(
    pool: &PgPool,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    with_actor_names: bool,
) -> Vec<Value> {
    let rows = match sqlx::query(
        r#"SELECT "_id", "kind", "occurredAt", "appVersion", "actorUserId",
                  "summary", "metadata"
           FROM (
             SELECT "_id", "kind", "occurredAt", "appVersion", "actorUserId",
                    "summary", "metadata",
                    ROW_NUMBER() OVER (
                      PARTITION BY "kind" ORDER BY "occurredAt" DESC, "_id" DESC
                    ) AS "rankInKind"
             FROM "InstanceChangeEvent"
             WHERE "deletedAt" IS NULL
               AND "occurredAt" >= $1 AND "occurredAt" <= $2
           ) AS "ranked"
           WHERE "rankInKind" <= $3
           ORDER BY "occurredAt" DESC, "_id" DESC"#,
    )
    .bind(from - Duration::hours(CHANGE_SHORTLY_BEFORE_HOURS))
    .bind(to)
    .bind(CHANGE_MAX_PER_READ)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(error = %err, "OneUptime Health could not read what changed on this server");
            return Vec::new();
        }
    };

    struct Event {
        id: Uuid,
        kind: String,
        occurred_at: DateTime<Utc>,
        app_version: Option<String>,
        actor_user_id: Option<Uuid>,
        summary: Option<String>,
        metadata: Value,
    }
    let events: Vec<Event> = rows
        .into_iter()
        .filter_map(|row| {
            let metadata = match row.try_get::<Option<Value>, _>("metadata").ok().flatten() {
                Some(Value::String(text)) => serde_json::from_str(&text).unwrap_or(Value::Null),
                Some(value) => value,
                None => Value::Null,
            };
            Some(Event {
                id: row.try_get("_id").ok()?,
                kind: row.try_get("kind").ok()?,
                occurred_at: row.try_get("occurredAt").ok()?,
                app_version: row.try_get("appVersion").ok().flatten(),
                actor_user_id: row.try_get("actorUserId").ok().flatten(),
                summary: row.try_get("summary").ok().flatten(),
                metadata: if metadata.is_object() {
                    metadata
                } else {
                    Value::Object(Map::new())
                },
            })
        })
        .collect();

    let names = if with_actor_names {
        let ids: Vec<Uuid> = events
            .iter()
            .filter_map(|event| event.actor_user_id)
            .collect::<BTreeSet<Uuid>>()
            .into_iter()
            .collect();
        read_actor_names(pool, &ids).await
    } else {
        HashMap::new()
    };

    events
        .into_iter()
        .filter_map(|event| {
            let actor_name = event.actor_user_id.and_then(|id| names.get(&id).cloned());
            change_answer(InstanceChangeInput {
                id: event.id,
                kind: &event.kind,
                occurred_at: event.occurred_at,
                app_version: event.app_version,
                actor_user_id: event.actor_user_id,
                actor_name,
                summary: event.summary,
                metadata: &event.metadata,
            })
        })
        .collect()
}

/// The names of the people who made changes, by id: their name, else their
/// email. None when they cannot be read.
async fn read_actor_names(pool: &PgPool, ids: &[Uuid]) -> HashMap<Uuid, String> {
    let mut names = HashMap::new();
    if ids.is_empty() {
        return names;
    }
    let rows = match sqlx::query(
        r#"SELECT "_id", "name", "email" FROM "User"
           WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
    )
    .bind(ids)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(error = %err, "OneUptime Health could not name who changed the server settings");
            return names;
        }
    };
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let name: Option<String> = row.try_get("name").ok().flatten();
        let email: Option<String> = row.try_get("email").ok().flatten();
        if let Some(name) = name
            .filter(|name| !name.is_empty())
            .or_else(|| email.filter(|email| !email.is_empty()))
        {
            names.insert(id, name);
        }
    }
    names
}

/// The zone days are counted in: the reader's, when it is one; else UTC
/// (`getInstallationHealthHistoryTimezone`). Answers its name as given.
pub fn history_timezone(value: Option<&str>) -> (String, Tz) {
    if let Some(name) = value.filter(|name| !name.is_empty()) {
        let zone = Tz::from_str(name).ok().or_else(|| {
            ou_tz::TZ_VARIANTS
                .iter()
                .copied()
                .find(|zone| zone.name().eq_ignore_ascii_case(name))
        });
        if let Some(zone) = zone {
            return (name.to_string(), zone);
        }
    }
    ("UTC".to_string(), Tz::UTC)
}

/// The days asked for, from 1 to [`MAX_DAYS`]; [`DEFAULT_DAYS`] when they
/// are not a number of 1 or more (`getInstallationHealthHistoryDays`, which
/// reads them as `parseInt` does: the whole number they start with).
pub fn history_days(value: Option<&str>) -> i64 {
    let Some(text) = value else {
        return DEFAULT_DAYS;
    };
    let text = text.trim_start();
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, text.get(1..).unwrap_or_default()),
        Some(b'+') => (false, text.get(1..).unwrap_or_default()),
        _ => (false, text),
    };
    let digits: &str = digits
        .find(|c: char| !c.is_ascii_digit())
        .map_or(digits, |end| digits.get(..end).unwrap_or_default());
    if digits.is_empty() || negative {
        return DEFAULT_DAYS;
    }
    let days = digits.parse::<i64>().unwrap_or(i64::MAX);
    if days < 1 {
        return DEFAULT_DAYS;
    }
    days.min(MAX_DAYS)
}

/// The first moment of `date` in `zone`: its midnight, or the first time
/// the day has where its clocks skipped midnight.
pub fn start_of_day(zone: Tz, date: NaiveDate) -> DateTime<Utc> {
    for hour in 0..=3 {
        let Some(at) = date.and_hms_opt(hour, 0, 0) else {
            continue;
        };
        match zone.from_local_datetime(&at) {
            LocalResult::Single(at) => return at.with_timezone(&Utc),
            LocalResult::Ambiguous(earliest, _) => return earliest.with_timezone(&Utc),
            LocalResult::None => {}
        }
    }
    date.and_hms_opt(0, 0, 0)
        .map_or_else(Utc::now, |at| at.and_utc())
}

/// The window of `days` days: from the start of the first, in `zone`, to
/// `now` (`getInstallationHealthHistoryWindow`).
pub fn history_window(now: DateTime<Utc>, days: i64, zone: Tz) -> (DateTime<Utc>, DateTime<Utc>) {
    let today = now.with_timezone(&zone).date_naive();
    let first = today
        .checked_sub_signed(Duration::days(days.max(1) - 1))
        .unwrap_or(today);
    (start_of_day(zone, first), now)
}

/// One day of checks, in the reader's zone (`InstallationHealthDayScore`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DayScore {
    /// Its first moment.
    #[serde(serialize_with = "serialize_iso")]
    pub starts_at: DateTime<Utc>,
    /// The checks made that day.
    pub check_count: u64,
    /// Checks with nothing to fix.
    pub checks_without_fix: u64,
    /// Checks with something to look at, and nothing to fix.
    pub checks_with_warning: u64,
    /// `checks_without_fix` of `check_count`, as a percent to the tenth,
    /// rounded down; none with no checks.
    #[serde(serialize_with = "serialize_percent")]
    pub score_percent: Option<f64>,
}

/// A percent as JavaScript writes it: `100`, `66.6`.
fn serialize_percent<S: Serializer>(
    percent: &Option<f64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match percent {
        #[allow(clippy::cast_possible_truncation)]
        Some(percent) if percent.fract() == 0.0 => serializer.serialize_i64(*percent as i64),
        Some(percent) => serializer.serialize_f64(*percent),
        None => serializer.serialize_none(),
    }
}

/// Each day of the window, from its first to the one under way, with its
/// checks (`getInstallationHealthDayScores`).
pub fn day_scores(
    samples: &[CheckSample],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    zone: Tz,
) -> Vec<DayScore> {
    let mut days: Vec<DayScore> = Vec::new();
    let mut date = from.with_timezone(&zone).date_naive();
    loop {
        let starts_at = start_of_day(zone, date);
        if starts_at > to {
            break;
        }
        days.push(DayScore {
            starts_at,
            check_count: 0,
            checks_without_fix: 0,
            checks_with_warning: 0,
            score_percent: None,
        });
        match date.succ_opt() {
            Some(next) => date = next,
            None => break,
        }
    }

    for sample in samples {
        let time = sample.checked_at;
        if time < from || time > to {
            continue;
        }
        let Some(day) = days.iter_mut().rev().find(|day| day.starts_at <= time) else {
            continue;
        };
        day.check_count += 1;
        if sample.fix_count == 0 {
            day.checks_without_fix += 1;
            if sample.warn_count > 0 {
                day.checks_with_warning += 1;
            }
        }
    }

    for day in &mut days {
        day.score_percent = (day.check_count > 0).then(|| {
            #[allow(clippy::cast_precision_loss)]
            let share = day.checks_without_fix as f64 / day.check_count as f64;
            (share * 1000.0).floor() / 10.0
        });
    }
    days
}

/// A stretch with no check: nothing is known of it (`InstallationHealthHistoryGap`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Gap {
    /// Its start.
    #[serde(serialize_with = "serialize_iso")]
    pub from: DateTime<Utc>,
    /// Its end.
    #[serde(serialize_with = "serialize_iso")]
    pub to: DateTime<Utc>,
}

/// The stretches of the window longer than [`GAP_MINUTES`] with no check,
/// from the first check kept on (`getInstallationHealthCheckGaps`).
pub fn check_gaps(
    samples: &[CheckSample],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    first_check_at: Option<DateTime<Utc>>,
) -> Vec<Gap> {
    let Some(first_check_at) = first_check_at else {
        return Vec::new();
    };
    let gap = Duration::minutes(GAP_MINUTES);
    let mut times: Vec<DateTime<Utc>> = samples
        .iter()
        .map(|sample| sample.checked_at)
        .filter(|time| *time >= from && *time <= to)
        .collect();
    times.sort();
    times.push(to);

    let mut gaps = Vec::new();
    let mut previous = from.max(first_check_at);
    for time in times {
        if time - previous > gap {
            gaps.push(Gap {
                from: previous,
                to: time,
            });
        }
        previous = previous.max(time);
    }
    gaps
}

/// Whether the newest check is recent enough that the Workers record
/// (`isInstallationHealthHistoryRecording`).
pub fn is_recording(last_check_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    last_check_at.is_some_and(|at| now - at <= Duration::minutes(GAP_MINUTES))
}

/// What `GET /api/admin/health/findings-history` answers
/// (`InstallationHealthHistoryAnswer`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryAnswer {
    /// The window: the start of its first day.
    #[serde(serialize_with = "serialize_iso")]
    pub from: DateTime<Utc>,
    /// And now.
    #[serde(serialize_with = "serialize_iso")]
    pub to: DateTime<Utc>,
    /// The zone its days were counted in.
    pub timezone: String,
    /// The oldest check kept; none before the first.
    #[serde(serialize_with = "serialize_optional_iso")]
    pub first_check_at: Option<DateTime<Utc>>,
    /// The newest check kept; none before the first.
    #[serde(serialize_with = "serialize_optional_iso")]
    pub last_check_at: Option<DateTime<Utc>>,
    /// The newest check is recent: the Workers are recording.
    pub is_recording: bool,
    /// The periods open in the window, newest first.
    pub periods: Vec<HistoryPeriod>,
    /// Each day of the window.
    pub days: Vec<DayScore>,
    /// The stretches no check ran.
    pub gaps: Vec<Gap>,
    /// What changed on the server.
    pub changes: Vec<Value>,
}

/// The record of the last `days` days, counted in `timezone`
/// (`readInstallationHealthHistory`): the periods open in them, each day's
/// score, the stretches no check ran, whether the Workers still record,
/// and what changed on the server, its changers named when
/// `with_actor_names`.
pub async fn read_history(
    pool: &PgPool,
    days: i64,
    timezone: (String, Tz),
    now: DateTime<Utc>,
    with_actor_names: bool,
) -> Result<HistoryAnswer, sqlx::Error> {
    let now = to_millis(now);
    let (zone_name, zone) = timezone;
    let (from, to) = history_window(now, days, zone);
    let periods = read_periods(pool, from, MAX_PERIODS).await?;
    let runs = read_runs(pool, from, to).await?;
    let changes = read_changes(pool, from, to, with_actor_names).await;
    Ok(HistoryAnswer {
        from,
        to,
        timezone: zone_name,
        first_check_at: runs.first_check_at,
        last_check_at: runs.last_check_at,
        is_recording: is_recording(runs.last_check_at, now),
        days: day_scores(&runs.samples, from, to, zone),
        gaps: check_gaps(&runs.samples, from, to, runs.first_check_at),
        periods,
        changes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delivery_ledger::NOTIFICATION_DELIVERY_CHECK;
    use crate::health_catalogue::finding;
    use crate::health_findings::CHECKS_MADE;
    use ou_config::setup::InstallKind;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
        Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
    }

    fn found(id: &str, level: InstallationHealthLevel) -> HealthFinding {
        finding(id, level, InstallKind::DockerCompose).build()
    }

    fn open(key: &str, level: InstallationHealthLevel, clear_check_count: i64) -> OpenPeriod {
        OpenPeriod {
            id: Uuid::new_v4(),
            finding_key: key.to_string(),
            level,
            check_count: 3,
            clear_check_count,
            cleared_at: None,
            opened_at: DateTime::UNIX_EPOCH,
        }
    }

    /// A check that ran every check this release makes, with every datastore in reach.
    fn every_check_made() -> CheckCoverage {
        let checked: Vec<String> = CHECKS_MADE.iter().map(ToString::to_string).collect();
        CheckCoverage::of(&[], &checked, &["version".to_string()])
    }

    #[test]
    fn a_finding_opens_a_period_and_is_seen_again_at_its_worst() -> TestResult {
        let now = at("2026-12-16T10:00:00Z")?;
        let warn = open("queue-backlog", InstallationHealthLevel::Warn, 1);
        let changes = plan_period_changes(
            std::slice::from_ref(&warn),
            &[
                found("queue-backlog", InstallationHealthLevel::Fix),
                found("valkey", InstallationHealthLevel::Fix),
                // Info asks for nothing: not recorded.
                found("background-jobs-failing", InstallationHealthLevel::Info),
            ],
            &every_check_made(),
            now,
        );
        assert_eq!(changes.to_open.len(), 1);
        assert_eq!(changes.to_open[0].finding_key, "valkey");
        assert_eq!(changes.to_open[0].kind, "valkey");
        assert_eq!(changes.seen.len(), 1);
        let seen = &changes.seen[0];
        assert_eq!(seen.id, warn.id);
        assert_eq!(seen.level, InstallationHealthLevel::Fix);
        assert!(seen.is_worse);
        assert_eq!(seen.check_count, 4);
        assert!(changes.not_seen.is_empty());
        assert!(!changes.is_complete);
        Ok(())
    }

    #[test]
    fn one_finding_twice_is_kept_at_its_worst() -> TestResult {
        let changes = plan_period_changes(
            &[],
            &[
                found("global-probe-disconnected-a", InstallationHealthLevel::Warn),
                found("global-probe-disconnected-a", InstallationHealthLevel::Fix),
                found("global-probe-disconnected-a", InstallationHealthLevel::Warn),
                found("", InstallationHealthLevel::Fix),
            ],
            &every_check_made(),
            at("2026-12-16T10:00:00Z")?,
        );
        assert_eq!(changes.to_open.len(), 1);
        assert_eq!(
            changes.to_open[0].finding.level,
            InstallationHealthLevel::Fix
        );
        assert_eq!(changes.to_open[0].kind, "global-probe-disconnected");
        Ok(())
    }

    #[test]
    fn a_period_not_seen_by_the_check_that_finds_it_closes_after_two_checks() -> TestResult {
        let first = at("2026-12-16T10:00:00Z")?;
        let second = at("2026-12-16T10:05:00Z")?;
        let period = open("queue-backlog", InstallationHealthLevel::Warn, 0);
        let changes = plan_period_changes(
            std::slice::from_ref(&period),
            &[],
            &every_check_made(),
            first,
        );
        assert_eq!(
            changes.not_seen,
            vec![PeriodNotSeen {
                id: period.id,
                finding_key: "queue-backlog".to_string(),
                clear_check_count: 1,
                cleared_at: first,
                is_closed: false,
            }]
        );

        let again = OpenPeriod {
            clear_check_count: 1,
            cleared_at: Some(first),
            ..period
        };
        let changes = plan_period_changes(&[again], &[], &every_check_made(), second);
        assert_eq!(changes.not_seen[0].clear_check_count, 2);
        // It closes at the first check that no longer saw it.
        assert_eq!(changes.not_seen[0].cleared_at, first);
        assert!(changes.not_seen[0].is_closed);
        Ok(())
    }

    #[test]
    fn a_check_that_did_not_run_does_not_close_what_it_would_have_found() -> TestResult {
        let now = at("2026-12-16T10:00:00Z")?;
        let periods = [
            open("queue-backlog", InstallationHealthLevel::Warn, 1),
            open("clickhouse-disk", InstallationHealthLevel::Fix, 1),
            // A kind only Node's checks find: no check of this release says it is gone.
            open("postgres-wraparound", InstallationHealthLevel::Fix, 1),
        ];
        let checked: Vec<String> = ["postgres", "queues", "clickhouse-disk"]
            .iter()
            .map(ToString::to_string)
            .collect();
        let coverage = CheckCoverage::of(&[], &checked, &["clickhouse-disk".to_string()]);
        let changes = plan_period_changes(&periods, &[], &coverage, now);
        let closed: Vec<(&str, bool, i64)> = changes
            .not_seen
            .iter()
            .map(|p| (p.finding_key.as_str(), p.is_closed, p.clear_check_count))
            .collect();
        assert_eq!(
            closed,
            vec![
                ("queue-backlog", true, 2),
                ("clickhouse-disk", false, 1),
                ("postgres-wraparound", false, 1),
            ]
        );
        // The first check that no longer saw them is kept all the same.
        assert!(changes.not_seen.iter().all(|p| p.cleared_at == now));
        Ok(())
    }

    #[test]
    fn a_datastore_out_of_reach_closes_nothing() -> TestResult {
        let unreachable = [found("valkey", InstallationHealthLevel::Fix)];
        let checked: Vec<String> = ["postgres", "queues"]
            .iter()
            .map(ToString::to_string)
            .collect();
        let coverage = CheckCoverage::of(&unreachable, &checked, &[]);
        assert!(coverage.datastore_unreachable);
        assert!(!coverage.would_find("queue-backlog"));
        let changes = plan_period_changes(
            &[open("queue-backlog", InstallationHealthLevel::Warn, 1)],
            &unreachable,
            &coverage,
            at("2026-12-16T10:00:00Z")?,
        );
        assert_eq!(changes.not_seen[0].clear_check_count, 1);
        assert!(!changes.not_seen[0].is_closed);
        Ok(())
    }

    #[test]
    fn what_was_found_of_delivery_is_gone_once_its_counts_say_so() -> TestResult {
        let now = at("2026-12-16T10:00:00Z")?;
        let periods = [
            "on-call-policy-runs-not-started",
            "email-complaint-rate-high",
            "email-bounce-rate-high",
        ]
        .map(|kind| open(kind, InstallationHealthLevel::Warn, 1));
        let made: Vec<String> = CHECKS_MADE.iter().map(ToString::to_string).collect();
        for (unchecked, are_gone) in [("version", true), (NOTIFICATION_DELIVERY_CHECK, false)] {
            let coverage = CheckCoverage::of(&[], &made, &[unchecked.to_string()]);
            let changes = plan_period_changes(&periods, &[], &coverage, now);
            assert_eq!(changes.not_seen.len(), 3);
            for period in &changes.not_seen {
                assert_eq!(period.is_closed, are_gone, "{}", period.finding_key);
            }
        }
        Ok(())
    }

    #[test]
    fn a_check_is_complete_only_when_every_check_ran() {
        let all: Vec<String> = catalogue()
            .checks
            .iter()
            .map(|entry| entry.check.clone())
            .collect();
        let complete = CheckCoverage::of(&[], &all, &[]);
        assert!(complete.is_complete);
        // Then even what no check of this release finds is said gone.
        assert!(complete.would_find("postgres-wraparound"));
        // Those that this release makes are all there are to make.
        let made: Vec<String> = CHECKS_MADE.iter().map(ToString::to_string).collect();
        assert!(CheckCoverage::of(&[], &made, &[]).is_complete);
        assert!(!every_check_made().is_complete);
        assert!(
            !CheckCoverage::of(
                &[found("postgres", InstallationHealthLevel::Fix)],
                &all,
                &[]
            )
            .is_complete
        );
    }

    #[test]
    fn a_key_is_kept_to_500_characters() {
        let long = format!("global-probe-disconnected-{}", "x".repeat(600));
        assert_eq!(stored_key(&long).chars().count(), FINDING_KEY_MAX_LENGTH);
        assert_eq!(stored_key("valkey"), "valkey");
    }

    #[test]
    fn days_are_read_as_parse_int_reads_them() {
        assert_eq!(history_days(None), 30);
        assert_eq!(history_days(Some("")), 30);
        assert_eq!(history_days(Some("abc")), 30);
        assert_eq!(history_days(Some("0")), 30);
        assert_eq!(history_days(Some("-3")), 30);
        assert_eq!(history_days(Some("7")), 7);
        assert_eq!(history_days(Some(" 7days")), 7);
        assert_eq!(history_days(Some("7.9")), 7);
        assert_eq!(history_days(Some("+8")), 8);
        assert_eq!(history_days(Some("365")), 90);
        assert_eq!(history_days(Some("99999999999999999999999")), 90);
    }

    #[test]
    fn a_zone_is_the_readers_when_it_is_one() {
        assert_eq!(history_timezone(Some("Europe/Berlin")).0, "Europe/Berlin");
        assert_eq!(
            history_timezone(Some("europe/berlin")).1.name(),
            "Europe/Berlin"
        );
        assert_eq!(history_timezone(Some("Mars/Olympus")).0, "UTC");
        assert_eq!(history_timezone(Some("")).0, "UTC");
        assert_eq!(history_timezone(None), ("UTC".to_string(), Tz::UTC));
    }

    #[test]
    fn the_window_starts_at_the_first_days_midnight_in_the_zone() -> TestResult {
        let berlin: Tz = "Europe/Berlin".parse()?;
        let now = at("2026-12-16T10:30:00Z")?;
        assert_eq!(
            history_window(now, 1, Tz::UTC),
            (at("2026-12-16T00:00:00Z")?, now)
        );
        assert_eq!(
            history_window(now, 7, Tz::UTC).0,
            at("2026-12-10T00:00:00Z")?
        );
        // Berlin is an hour ahead in December.
        assert_eq!(
            history_window(now, 2, berlin).0,
            at("2026-12-14T23:00:00Z")?
        );
        // Across a change of the clocks, each day starts at its own midnight.
        let summer = at("2026-03-30T12:00:00Z")?;
        let (from, _) = history_window(summer, 3, berlin);
        assert_eq!(from, at("2026-03-27T23:00:00Z")?);
        let days = day_scores(&[], from, summer, berlin);
        let starts: Vec<String> = days.iter().map(|day| iso(day.starts_at)).collect();
        assert_eq!(
            starts,
            vec![
                "2026-03-27T23:00:00.000Z",
                "2026-03-28T23:00:00.000Z",
                "2026-03-29T22:00:00.000Z",
            ]
        );
        Ok(())
    }

    fn sample(
        text: &str,
        fix_count: i64,
        warn_count: i64,
    ) -> Result<CheckSample, chrono::ParseError> {
        Ok(CheckSample {
            checked_at: at(text)?,
            fix_count,
            warn_count,
            is_complete: false,
        })
    }

    #[test]
    fn each_days_score_is_its_share_of_checks_with_nothing_to_fix() -> TestResult {
        let now = at("2026-12-16T10:00:00Z")?;
        let (from, to) = history_window(now, 3, Tz::UTC);
        let samples = vec![
            sample("2026-12-14T01:00:00Z", 0, 0)?,
            sample("2026-12-14T02:00:00Z", 0, 1)?,
            sample("2026-12-14T03:00:00Z", 1, 1)?,
            sample("2026-12-16T09:00:00Z", 0, 0)?,
            // Outside the window: not counted.
            sample("2026-12-13T23:59:00Z", 1, 0)?,
        ];
        let days = day_scores(&samples, from, to, Tz::UTC);
        assert_eq!(days.len(), 3);
        assert_eq!(days[0].check_count, 3);
        assert_eq!(days[0].checks_without_fix, 2);
        assert_eq!(days[0].checks_with_warning, 1);
        assert_eq!(days[0].score_percent, Some(66.6));
        assert_eq!(days[1].score_percent, None);
        assert_eq!(days[2].score_percent, Some(100.0));
        let answer = serde_json::to_value(&days)?;
        assert_eq!(answer[0]["scorePercent"], serde_json::json!(66.6));
        assert_eq!(answer[1]["scorePercent"], Value::Null);
        assert_eq!(answer[2]["scorePercent"].to_string(), "100");
        assert_eq!(answer[0]["startsAt"], "2026-12-14T00:00:00.000Z");
        Ok(())
    }

    #[test]
    fn a_gap_is_a_stretch_of_more_than_15_minutes_with_no_check() -> TestResult {
        let from = at("2026-12-16T00:00:00Z")?;
        let to = at("2026-12-16T02:00:00Z")?;
        let samples = vec![
            sample("2026-12-16T00:05:00Z", 0, 0)?,
            sample("2026-12-16T00:10:00Z", 0, 0)?,
            sample("2026-12-16T01:00:00Z", 0, 0)?,
            sample("2026-12-16T01:55:00Z", 0, 0)?,
        ];
        let gaps = check_gaps(&samples, from, to, Some(at("2026-12-01T00:00:00Z")?));
        assert_eq!(
            gaps,
            vec![
                Gap {
                    from: at("2026-12-16T00:10:00Z")?,
                    to: at("2026-12-16T01:00:00Z")?
                },
                Gap {
                    from: at("2026-12-16T01:00:00Z")?,
                    to: at("2026-12-16T01:55:00Z")?
                },
            ]
        );
        // Before the first check there is nothing to miss.
        assert_eq!(check_gaps(&samples, from, to, None), Vec::new());
        let late_start = check_gaps(&[], from, to, Some(at("2026-12-16T01:50:00Z")?));
        assert_eq!(late_start, Vec::new());
        Ok(())
    }

    #[test]
    fn the_workers_record_while_their_newest_check_is_recent() -> TestResult {
        let now = at("2026-12-16T10:00:00Z")?;
        assert!(is_recording(Some(at("2026-12-16T09:45:00Z")?), now));
        assert!(!is_recording(Some(at("2026-12-16T09:44:59Z")?), now));
        assert!(!is_recording(None, now));
        Ok(())
    }

    #[test]
    fn a_change_is_answered_as_node_answers_it() -> TestResult {
        let id = Uuid::new_v4();
        let metadata = serde_json::json!({
            "role": "app",
            "hostname": "  ",
            "fromVersion": "18.7.0",
            "fields": [{"name": "smtpHost", "title": "SMTP host"}, {"name": "x"}, {"title": "no name"}],
            "migrations": [" A ", "A", "B", 3],
            "migrationCount": 5.7,
            "credential": "",
        });
        let change = change_answer(InstanceChangeInput {
            id,
            kind: "version-changed",
            occurred_at: at("2026-12-16T10:00:00Z")?,
            app_version: Some("18.8.0".to_string()),
            actor_user_id: None,
            actor_name: None,
            summary: Some("Updated".to_string()),
            metadata: &metadata,
        })
        .ok_or("a change")?;
        assert_eq!(change["id"], id.to_string());
        assert_eq!(change["at"], "2026-12-16T10:00:00.000Z");
        assert_eq!(change["role"], "app");
        assert_eq!(change["hostname"], Value::Null);
        assert_eq!(change["fromVersion"], "18.7.0");
        assert_eq!(
            change["fields"],
            serde_json::json!([{"name": "smtpHost", "title": "SMTP host"}, {"name": "x", "title": "x"}])
        );
        assert_eq!(change["migrations"], serde_json::json!(["A", "B"]));
        assert_eq!(change["migrationCount"], 5);
        assert_eq!(change["credential"], Value::Null);
        assert_eq!(change["actorName"], Value::Null);
        assert_eq!(change["summary"], "Updated");
        assert!(change_answer(InstanceChangeInput {
            id,
            kind: "something-else",
            occurred_at: Utc::now(),
            app_version: None,
            actor_user_id: None,
            actor_name: None,
            summary: None,
            metadata: &metadata,
        })
        .is_none());
        Ok(())
    }
}
