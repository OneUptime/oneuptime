//! The server setup checklist's Backups step (#7026, #12788, #12897, #12899,
//! #12900, #12904, #12907, #12910; Node's `evaluateBackups`,
//! `evaluateScheduledBackup` and `withRestoreChecks`), which the checklist and
//! the Outage Notifications' backups subject (`BackupAlerts`) both read, so
//! the two never disagree.
//!
//! What it reads (`ServerSetupChecklist.readFacts`):
//!
//! - the last backup the Enterprise Edition made, on its schedule or by Back
//!   up now: the newest `BackupRun` of kind `backup` that succeeded or
//!   failed;
//! - the schedule that made it (`EnterpriseBackupSchedule.read`): whether a
//!   master admin left it on, how often, when it runs next, and whether the
//!   license includes backups; none where the Enterprise Edition is not
//!   loaded, or backups are not set up;
//! - what its restore drills proved (`EnterpriseRestoreDrills.read`);
//! - the last run of `npm run backup`, or a Kubernetes install's own backups,
//!   that told the server it ran (`GlobalConfig.backupScriptLastRun`).
//!
//! The newer of the script's run and the server's own backup decides the
//! step; a master admin's "This server is backed up" made after it says the
//! server is backed up some other way.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};

use crate::health_catalogue::catalogue;

/// A run of `npm run backup` older than this is out of date
/// (`SERVER_SETUP_BACKUP_STALE_AFTER_DAYS`).
pub const BACKUP_STALE_AFTER_DAYS: i64 = 7;

/// Restore checks on a schedule prove a backup restorable for this long
/// (`BACKUP_RESTORE_PROVEN_FOR_DAYS`).
pub const BACKUP_RESTORE_PROVEN_FOR_DAYS: i64 = 30;

/// This long without a word, once the server moved on from a release that ran on Node.js, a backup
/// made every night has been missed: its job still runs the command of that release (#18753).
const BACKUP_COMMAND_MISSED_AFTER_HOURS: i64 = 26;

/// The license feature of scheduled backups (`EnterpriseFeature.Backups`).
pub const BACKUPS_FEATURE: &str = "backups";

/// The words the step says, as Node's checklist words them
/// (`SERVER_SETUP_BACKUP_SCRIPT_WORDS`, `SERVER_SETUP_KUBERNETES_BACKUP_WORDS`).
pub mod words {
    pub const SCRIPT_FAILED: &str =
        "npm run backup did not finish a backup. Run it on the server to see why.";
    pub const SCRIPT_CLICKHOUSE_FAILED: &str = "PostgreSQL was backed up, but the ClickHouse backup failed. Run npm run backup on the server to see why.";
    pub const SCRIPT_NO_ROOM: &str = "There was not enough free disk space for the next backup, so nothing was written. Free some space, or keep fewer days of backups (BACKUP_KEEP_DAYS in config.env). Run npm run backup on the server to see how much it needs.";
    pub const SCRIPT_COPY_FAILED: &str = "The backup is on this server, but copying it off the server failed. Run npm run backup on the server to see why.";
    pub const KUBERNETES_FAILED: &str = "Your backups reported that the last one failed. Your backup tool says why: kubectl get backups.postgresql.cnpg.io lists the chart's CloudNativePG backups, with the error of each one that failed.";
}

/// How often the schedule backs up (`BackupFrequency`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupFrequency {
    EveryHour,
    Every6Hours,
    Every12Hours,
    Daily,
    Weekly,
}

impl BackupFrequency {
    /// The frequency a stored value names; daily for anything else
    /// (`DEFAULT_BACKUP_FREQUENCY`).
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some("every-hour") => Self::EveryHour,
            Some("every-6-hours") => Self::Every6Hours,
            Some("every-12-hours") => Self::Every12Hours,
            Some("weekly") => Self::Weekly,
            _ => Self::Daily,
        }
    }

    /// How long the schedule waits between two backups, at most
    /// (`getBackupIntervalInMs`).
    pub fn interval(self) -> Duration {
        match self {
            Self::EveryHour => Duration::hours(1),
            Self::Every6Hours => Duration::hours(6),
            Self::Every12Hours => Duration::hours(12),
            Self::Daily => Duration::days(1),
            Self::Weekly => Duration::days(7),
        }
    }
}

/// The last backup the server made itself (`ServerSetupFacts.lastBackup`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastBackup {
    pub succeeded: bool,
    pub finished_at: Option<DateTime<Utc>>,
    pub error: Option<String>,
}

/// The Enterprise Edition's schedule, as the step judges the last backup by
/// it (`ServerSetupBackupSchedule`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSchedule {
    pub is_enabled: bool,
    pub frequency: BackupFrequency,
    pub next_backup_at: Option<DateTime<Utc>>,
    pub is_licensed: bool,
}

/// What restoring the backups proved (`BackupRestoreChecks`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RestoreChecks {
    pub is_scheduled: bool,
    pub first_at: Option<DateTime<Utc>>,
    /// When the newest check that passed finished, and how long its restore took.
    pub passed: Option<(DateTime<Utc>, Option<u64>)>,
    /// When the newest check since that did not pass finished, and whether it could not run.
    pub not_passed: Option<(DateTime<Utc>, bool)>,
}

/// How a run's ClickHouse part went (`BackupScriptClickhouseOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickhouseOutcome {
    Ok,
    Failed,
    Skipped,
}

/// How a run's copy off the server went (`BackupScriptOffsiteOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffsiteOutcome {
    Ok,
    Failed,
    Skipped,
    ClickhouseNotCopied,
}

impl OffsiteOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::ClickhouseNotCopied => "clickhouse-not-copied",
        }
    }
}

/// One run of `npm run backup`, or a Kubernetes install's backup, as the
/// server keeps it (`BackupScriptRun`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupScriptRun {
    pub at: DateTime<Utc>,
    pub succeeded: bool,
    pub clickhouse: Option<ClickhouseOutcome>,
    /// Refused for lack of room (`BackupScriptRefusal.NoRoom`).
    pub is_refused_for_room: bool,
    pub offsite: Option<OffsiteOutcome>,
    pub restore_checks: Option<RestoreChecks>,
    /// Made by a Kubernetes install's own backups (#12904).
    pub is_kubernetes: bool,
    /// Told to a release before 18.8.0, with `node scripts/backup-check-in.js`. The image has no
    /// Node.js since: the command is `oneuptime backup-check-in` (#18753).
    pub is_told_with_node: bool,
}

/// What made the last backup the step reads (`ServerSetupBackupMadeBy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupMadeBy {
    Schedule,
    Script,
    Kubernetes,
}

impl BackupMadeBy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Schedule => "schedule",
            Self::Script => "script",
            Self::Kubernetes => "kubernetes",
        }
    }
}

/// Why scheduled backups made no backup lately (`ServerSetupBackupScheduleStop`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupScheduleStop {
    TurnedOff,
    Unlicensed,
    Late,
}

impl BackupScheduleStop {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TurnedOff => "turned-off",
            Self::Unlicensed => "unlicensed",
            Self::Late => "late",
        }
    }
}

/// Everything the step reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackupFacts {
    pub last_backup: Option<LastBackup>,
    pub schedule: Option<BackupSchedule>,
    pub restore_drills: Option<RestoreChecks>,
    pub last_script_backup: Option<BackupScriptRun>,
    /// Whether the Enterprise Edition is loaded (`hasScheduledBackups`).
    pub has_scheduled_backups: bool,
    /// When a master admin said the server is backed up, if they did.
    pub confirmed_at: Option<DateTime<Utc>>,
}

/// The step's status (`ServerSetupStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupsStatus {
    NotSetUp,
    Done,
    Failing,
    Stale,
    Confirmed,
}

impl BackupsStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotSetUp => "not-set-up",
            Self::Done => "done",
            Self::Failing => "failing",
            Self::Stale => "stale",
            Self::Confirmed => "confirmed",
        }
    }
}

/// The step, as the checklist answers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupsCheck {
    pub status: BackupsStatus,
    pub time: Option<DateTime<Utc>>,
    pub reason: Option<&'static str>,
    /// The error the server's own failed backup ended with.
    pub error: Option<String>,
    /// False when "This server is backed up" would change nothing now.
    pub is_choice_applicable: bool,
    pub made_by: Option<BackupMadeBy>,
    pub is_refused_for_room: bool,
    pub offsite: Option<OffsiteOutcome>,
    pub schedule_stop: Option<BackupScheduleStop>,
    pub next_backup_at: Option<DateTime<Utc>>,
    pub restore_checks: Option<RestoreChecks>,
    pub is_restore_unproven: bool,
    /// The backups of a Kubernetes install said nothing since the server moved on from a release
    /// that ran on Node.js: they need the new command (#18753).
    pub is_command_changed: bool,
}

impl BackupsCheck {
    fn of(status: BackupsStatus) -> Self {
        Self {
            status,
            time: None,
            reason: None,
            error: None,
            is_choice_applicable: true,
            made_by: None,
            is_refused_for_room: false,
            offsite: None,
            schedule_stop: None,
            next_backup_at: None,
            restore_checks: None,
            is_restore_unproven: false,
            is_command_changed: false,
        }
    }

    /// Whether the step is finished (`isFinished`).
    pub fn is_finished(&self) -> bool {
        matches!(self.status, BackupsStatus::Done | BackupsStatus::Confirmed)
    }
}

/// Why scheduled backups stopped, if they did (`getBackupScheduleStop`):
/// the license, a master admin turning them off, or the last one older than
/// twice the schedule allows, or the next one an interval late.
pub fn backup_schedule_stop(
    schedule: &BackupSchedule,
    last_finished_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<BackupScheduleStop> {
    if !schedule.is_licensed {
        return Some(BackupScheduleStop::Unlicensed);
    }
    if !schedule.is_enabled {
        return Some(BackupScheduleStop::TurnedOff);
    }
    let interval = schedule.frequency.interval();
    if last_finished_at.is_some_and(|finished| now - finished > interval * 2) {
        return Some(BackupScheduleStop::Late);
    }
    if schedule
        .next_backup_at
        .is_some_and(|next| now - next > interval)
    {
        return Some(BackupScheduleStop::Late);
    }
    None
}

/// The step from what it reads (`evaluateBackups`), without what restoring
/// the backups proved: what the backups subject reads too.
pub fn evaluate_backups(facts: &BackupFacts, now: DateTime<Utc>) -> BackupsCheck {
    let with_facts = |mut check: BackupsCheck, made_by: Option<BackupMadeBy>| {
        check.made_by = made_by;
        check
    };
    let scheduled_at = facts
        .last_backup
        .as_ref()
        .map(|backup| backup.finished_at.unwrap_or(DateTime::UNIX_EPOCH));
    // The script's run, when it is the newer of the two.
    if let Some(script) = facts
        .last_script_backup
        .as_ref()
        .filter(|script| scheduled_at.is_none_or(|scheduled| script.at >= scheduled))
    {
        if facts
            .confirmed_at
            .is_some_and(|confirmed| confirmed > script.at)
        {
            return BackupsCheck::of(BackupsStatus::Confirmed);
        }
        let is_stale = now - script.at > Duration::days(BACKUP_STALE_AFTER_DAYS);
        let is_clickhouse_failed =
            script.succeeded && script.clickhouse == Some(ClickhouseOutcome::Failed);
        // Said when nothing else of the run failed.
        let is_copy_failed = !is_clickhouse_failed
            && script.succeeded
            && script.offsite == Some(OffsiteOutcome::Failed);
        let status = if !script.succeeded || is_clickhouse_failed || is_copy_failed {
            BackupsStatus::Failing
        } else if is_stale {
            BackupsStatus::Stale
        } else {
            BackupsStatus::Done
        };
        let is_refused_for_room = !script.succeeded && script.is_refused_for_room;
        let reason = if script.is_kubernetes {
            (!script.succeeded).then_some(words::KUBERNETES_FAILED)
        } else if is_refused_for_room {
            Some(words::SCRIPT_NO_ROOM)
        } else if !script.succeeded {
            Some(words::SCRIPT_FAILED)
        } else if is_clickhouse_failed {
            Some(words::SCRIPT_CLICKHOUSE_FAILED)
        } else if is_copy_failed {
            Some(words::SCRIPT_COPY_FAILED)
        } else {
            None
        };
        let offsite = script.offsite.filter(|offsite| {
            script.succeeded && (is_copy_failed || *offsite != OffsiteOutcome::Failed)
        });
        return with_facts(
            BackupsCheck {
                time: Some(script.at),
                reason,
                is_refused_for_room,
                offsite,
                is_command_changed: script.is_kubernetes
                    && script.is_told_with_node
                    && now - script.at > Duration::hours(BACKUP_COMMAND_MISSED_AFTER_HOURS),
                ..BackupsCheck::of(status)
            },
            Some(if script.is_kubernetes {
                BackupMadeBy::Kubernetes
            } else {
                BackupMadeBy::Script
            }),
        );
    }

    // A backup the server made that succeeded, judged by its schedule (#12900).
    if let (Some(scheduled), Some(schedule)) = (
        facts.last_backup.as_ref().filter(|backup| backup.succeeded),
        facts.schedule.as_ref(),
    ) {
        let Some(stop) = backup_schedule_stop(schedule, scheduled.finished_at, now) else {
            return with_facts(
                BackupsCheck {
                    time: scheduled.finished_at,
                    is_choice_applicable: false,
                    next_backup_at: schedule.next_backup_at,
                    ..BackupsCheck::of(BackupsStatus::Done)
                },
                Some(BackupMadeBy::Schedule),
            );
        };
        if facts.confirmed_at.is_some_and(|confirmed| {
            scheduled
                .finished_at
                .is_none_or(|finished| confirmed > finished)
        }) {
            return BackupsCheck::of(BackupsStatus::Confirmed);
        }
        return with_facts(
            BackupsCheck {
                time: scheduled.finished_at,
                schedule_stop: Some(stop),
                ..BackupsCheck::of(BackupsStatus::Stale)
            },
            Some(BackupMadeBy::Schedule),
        );
    }

    let Some(scheduled) = facts.last_backup.as_ref() else {
        return BackupsCheck::of(if facts.confirmed_at.is_some() {
            BackupsStatus::Confirmed
        } else {
            BackupsStatus::NotSetUp
        });
    };
    // A backup the server made itself says more than a confirmation.
    with_facts(
        BackupsCheck {
            time: scheduled.finished_at,
            error: (!scheduled.succeeded)
                .then(|| scheduled.error.clone())
                .flatten(),
            // A failed backup the server made is not undone by a confirmation.
            is_choice_applicable: false,
            ..BackupsCheck::of(if scheduled.succeeded {
                BackupsStatus::Done
            } else {
                BackupsStatus::Failing
            })
        },
        Some(BackupMadeBy::Schedule),
    )
}

/// Whether restore checks on a schedule left the backups unproven
/// (`isBackupRestoreUnproven`): none passed in 30 days, and the first ran 30
/// days ago at least.
pub fn is_restore_unproven(checks: &RestoreChecks, now: DateTime<Utc>) -> bool {
    let window = Duration::days(BACKUP_RESTORE_PROVEN_FOR_DAYS);
    let Some(first_at) = checks.first_at.filter(|_| checks.is_scheduled) else {
        return false;
    };
    if now - first_at < window {
        return false;
    }
    checks
        .passed
        .is_none_or(|(passed_at, _)| now - passed_at > window)
}

/// The step with what restoring its backups proved (`withRestoreChecks`):
/// the restore drills of the schedule that made them, or the checks of the
/// script that did. A backup done on time is out of date when checks run on
/// a schedule and none passed in 30 days; "This server is backed up" is not
/// offered for it, as it proves no restore.
pub fn with_restore_checks(
    check: BackupsCheck,
    facts: &BackupFacts,
    now: DateTime<Utc>,
) -> BackupsCheck {
    let checks = match check.made_by {
        Some(BackupMadeBy::Script) => facts
            .last_script_backup
            .as_ref()
            .and_then(|script| script.restore_checks.clone()),
        Some(BackupMadeBy::Schedule) => facts.restore_drills.clone(),
        _ => None,
    };
    let Some(checks) = checks else {
        return check;
    };
    let is_unproven = check.status == BackupsStatus::Done && is_restore_unproven(&checks, now);
    let said = (checks.passed.is_some() || checks.not_passed.is_some()).then_some(checks);
    let restore_checks = said.or(check.restore_checks.clone());
    if !is_unproven {
        return BackupsCheck {
            restore_checks,
            ..check
        };
    }
    BackupsCheck {
        restore_checks,
        status: BackupsStatus::Stale,
        is_restore_unproven: true,
        // Nothing offered, as for the backup done it was.
        is_choice_applicable: false,
        ..check
    }
}

/// What the step carries of the restore checks (`toServerSetupRestoreChecks`).
pub fn restore_checks_json(checks: &RestoreChecks) -> Option<Value> {
    let mut said = Map::new();
    if let Some((at, seconds)) = checks.passed {
        said.insert("passedAt".to_string(), json!(iso(at)));
        if let Some(seconds) = seconds {
            said.insert("restoreSeconds".to_string(), json!(seconds));
        }
    }
    if let Some((at, could_not_run)) = checks.not_passed {
        said.insert("notPassedAt".to_string(), json!(iso(at)));
        if could_not_run {
            said.insert("couldNotRun".to_string(), json!(true));
        }
    }
    (!said.is_empty()).then_some(Value::Object(said))
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn read_time(value: Option<&Value>) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value?.as_str()?.trim())
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

fn read_seconds(value: Option<&Value>) -> Option<u64> {
    value?.as_u64()
}

/// Restore checks, read whole from what was stored, or none (`readBackupRestoreChecks`).
pub fn read_restore_checks(value: Option<&Value>) -> Option<RestoreChecks> {
    let value = value?.as_object()?;
    let is_scheduled = value.get("isScheduled")?.as_bool()?;
    let passed = value
        .get("passed")
        .and_then(Value::as_object)
        .and_then(|passed| {
            Some((
                read_time(passed.get("at"))?,
                read_seconds(passed.get("restoreSeconds")),
            ))
        });
    let not_passed = value
        .get("notPassed")
        .and_then(Value::as_object)
        .and_then(|not_passed| {
            Some((
                read_time(not_passed.get("at"))?,
                not_passed.get("couldNotRun") == Some(&Value::Bool(true)),
            ))
        });
    Some(RestoreChecks {
        is_scheduled,
        first_at: read_time(value.get("firstAt")),
        passed,
        not_passed,
    })
}

/// A run, read whole from `GlobalConfig.backupScriptLastRun`, or none
/// (`readBackupScriptRun`).
pub fn read_backup_script_run(value: Option<&Value>) -> Option<BackupScriptRun> {
    let value = value?.as_object()?;
    let succeeded = value.get("succeeded")?.as_bool()?;
    let at = read_time(value.get("at"))?;
    let text = |key: &str| value.get(key).and_then(Value::as_str);
    Some(BackupScriptRun {
        at,
        succeeded,
        clickhouse: match text("clickhouse") {
            Some("ok") => Some(ClickhouseOutcome::Ok),
            Some("failed") => Some(ClickhouseOutcome::Failed),
            Some("skipped") => Some(ClickhouseOutcome::Skipped),
            _ => None,
        },
        is_refused_for_room: !succeeded && text("refused") == Some("no-room"),
        offsite: match text("offsite") {
            Some("ok") => Some(OffsiteOutcome::Ok),
            Some("failed") => Some(OffsiteOutcome::Failed),
            Some("skipped") => Some(OffsiteOutcome::Skipped),
            Some("clickhouse-not-copied") => Some(OffsiteOutcome::ClickhouseNotCopied),
            _ => None,
        },
        restore_checks: read_restore_checks(value.get("restoreChecks")),
        is_kubernetes: text("source") == Some("kubernetes"),
        // Every release since says which it is (`POST /backup-run`).
        is_told_with_node: text("release").is_none(),
    })
}

/// What the log of the migrate Job says to a Kubernetes install whose backups last reported to a
/// release that ran on Node.js: the command they need now (#18753). The backup job's own log cannot
/// say it, as Kubernetes finds no `node` to run. Nothing when the last report was not read: the
/// Backups step says it too.
pub async fn changed_command_notice(pool: &PgPool) -> Option<&'static str> {
    let last_run: Option<Value> = sqlx::query_scalar(
        r#"SELECT "backupScriptLastRun" FROM "GlobalConfig"
            WHERE "_id" = '00000000-0000-0000-0000-000000000000'
              AND "deletedAt" IS NULL AND "backupScriptLastRun" IS NOT NULL"#,
    )
    .fetch_optional(pool)
    .await
    .ok()?;
    let run = read_backup_script_run(last_run.as_ref())?;
    (run.is_kubernetes && run.is_told_with_node)
        .then(|| catalogue().word("setupKubernetesBackups.commandChanged"))
}

/// The newest backup the server made itself, on its schedule or by Back up
/// now, that succeeded or failed (`ServerSetupChecklist.readLastBackup`).
/// Read on every edition: a server moved off the Enterprise Edition still
/// keeps its runs.
pub async fn read_last_backup(pool: &PgPool) -> Result<Option<LastBackup>, sqlx::Error> {
    sqlx::query(
        r#"SELECT "status", "finishedAt", "error" FROM "BackupRun"
            WHERE "kind" = 'backup' AND "status" IN ('succeeded', 'failed') AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .fetch_optional(pool)
    .await?
    .map(|row| -> Result<LastBackup, sqlx::Error> {
        let status: String = row.try_get("status")?;
        Ok(LastBackup {
            succeeded: status == "succeeded",
            finished_at: row.try_get("finishedAt")?,
            error: row
                .try_get::<Option<String>, _>("error")?
                .filter(|error| !error.is_empty()),
        })
    })
    .transpose()
}

/// The backups a master admin set up (`BackupSetting`): whether they left
/// them on, how often, when the next runs, and whether restore drills are
/// on; none where they never set backups up.
struct BackupSetting {
    is_enabled: bool,
    frequency: BackupFrequency,
    next_backup_at: Option<DateTime<Utc>>,
    is_drill_enabled: bool,
}

async fn read_backup_setting(pool: &PgPool) -> Result<Option<BackupSetting>, sqlx::Error> {
    let Some(row) = sqlx::query(
        r#"SELECT "isEnabled", "frequency", "nextBackupAt", "retryBackupAt", "isDrillEnabled"
            FROM "BackupSetting" WHERE "deletedAt" IS NULL ORDER BY "createdAt" LIMIT 1"#,
    )
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
    let frequency: Option<String> = row.try_get("frequency")?;
    let next_backup_at: Option<DateTime<Utc>> = row.try_get("nextBackupAt")?;
    let retry_backup_at: Option<DateTime<Utc>> = row.try_get("retryBackupAt")?;
    Ok(Some(BackupSetting {
        is_enabled: row.try_get::<Option<bool>, _>("isEnabled")? != Some(false),
        frequency: BackupFrequency::parse(frequency.as_deref()),
        // Its own next time, or the retry of one a restart cut short, the
        // sooner (`getNextScheduledBackupAt`).
        next_backup_at: [next_backup_at, retry_backup_at]
            .into_iter()
            .flatten()
            .min(),
        is_drill_enabled: row.try_get::<Option<bool>, _>("isDrillEnabled")? == Some(true),
    }))
}

/// The schedule the last backup is judged by (`EnterpriseBackupSchedule.read`,
/// #12900): none where the Enterprise Edition is not loaded
/// (`is_enterprise`), or backups are not set up. `is_licensed` says whether
/// the license includes backups.
pub async fn read_backup_schedule(
    pool: &PgPool,
    is_enterprise: bool,
    is_licensed: bool,
) -> Result<Option<BackupSchedule>, sqlx::Error> {
    if !is_enterprise {
        return Ok(None);
    }
    Ok(read_backup_setting(pool)
        .await?
        .map(|setting| BackupSchedule {
            is_enabled: setting.is_enabled,
            frequency: setting.frequency,
            next_backup_at: setting.next_backup_at,
            is_licensed,
        }))
}

/// One restore drill's run (`BackupRun` of kind `drill`).
struct DrillRun {
    is_failed: bool,
    finished_at: DateTime<Utc>,
    runner_state: Option<Value>,
}

async fn read_drill(pool: &PgPool, sql: &'static str) -> Result<Option<DrillRun>, sqlx::Error> {
    sqlx::query(sql)
        .fetch_optional(pool)
        .await?
        .map(|row| -> Result<Option<DrillRun>, sqlx::Error> {
            let status: String = row.try_get("status")?;
            let finished_at: Option<DateTime<Utc>> = row.try_get("finishedAt")?;
            Ok(finished_at.map(|finished_at| DrillRun {
                is_failed: status == "failed",
                finished_at,
                runner_state: row.try_get("runnerState").ok().flatten(),
            }))
        })
        .transpose()
        .map(Option::flatten)
}

/// What the restore drills proved (`EnterpriseRestoreDrills.read`, #12907):
/// when one last passed and how long its restores took, and a drill since
/// that failed or could not run. None where the Enterprise Edition is not
/// loaded, backups are not set up, or no drill ever ran and none is
/// scheduled. Scheduled while drills and backups are on and the license
/// includes backups: nothing queues them otherwise.
pub async fn read_restore_drills(
    pool: &PgPool,
    is_enterprise: bool,
    is_licensed: bool,
) -> Result<Option<RestoreChecks>, sqlx::Error> {
    if !is_enterprise {
        return Ok(None);
    }
    let Some(setting) = read_backup_setting(pool).await? else {
        return Ok(None);
    };
    let passed = read_drill(
        pool,
        r#"SELECT "status", "finishedAt", "runnerState" FROM "BackupRun"
            WHERE "kind" = 'drill' AND "status" = 'succeeded' AND "deletedAt" IS NULL
              AND "finishedAt" IS NOT NULL
            ORDER BY "finishedAt" DESC LIMIT 1"#,
    )
    .await?;
    let newest = read_drill(
        pool,
        r#"SELECT "status", "finishedAt", "runnerState" FROM "BackupRun"
            WHERE "kind" = 'drill' AND "status" IN ('succeeded', 'failed') AND "deletedAt" IS NULL
              AND "finishedAt" IS NOT NULL
            ORDER BY "finishedAt" DESC LIMIT 1"#,
    )
    .await?;
    let first = read_drill(
        pool,
        r#"SELECT "status", "finishedAt", "runnerState" FROM "BackupRun"
            WHERE "kind" = 'drill' AND "status" IN ('succeeded', 'failed') AND "deletedAt" IS NULL
              AND "finishedAt" IS NOT NULL
            ORDER BY "finishedAt" ASC LIMIT 1"#,
    )
    .await?;
    let is_scheduled = setting.is_drill_enabled && setting.is_enabled && is_licensed;
    if newest.is_none() && !is_scheduled {
        return Ok(None);
    }
    let passed_at = passed.as_ref().map(|drill| drill.finished_at);
    // The newest that finished, when it failed after the newest that passed.
    let not_passed = newest.filter(|drill| {
        drill.is_failed && passed_at.is_none_or(|passed_at| drill.finished_at > passed_at)
    });
    let state = |drill: &DrillRun, key: &str| {
        drill
            .runner_state
            .as_ref()
            .and_then(|state| state.get(key))
            .cloned()
    };
    Ok(Some(RestoreChecks {
        is_scheduled,
        first_at: first.map(|drill| drill.finished_at),
        passed: passed.map(|drill| {
            (
                drill.finished_at,
                state(&drill, "restoreSeconds")
                    .as_ref()
                    .and_then(Value::as_u64),
            )
        }),
        not_passed: not_passed.map(|drill| {
            (
                drill.finished_at,
                state(&drill, "couldNotRun") == Some(Value::Bool(true)),
            )
        }),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or(DateTime::UNIX_EPOCH)
    }

    fn now() -> DateTime<Utc> {
        at("2026-12-16T12:00:00Z")
    }

    fn script(at_: &str, succeeded: bool) -> BackupScriptRun {
        BackupScriptRun {
            at: at(at_),
            succeeded,
            clickhouse: None,
            is_refused_for_room: false,
            offsite: None,
            restore_checks: None,
            is_kubernetes: false,
            is_told_with_node: false,
        }
    }

    fn scripted(run: BackupScriptRun) -> BackupFacts {
        BackupFacts {
            last_script_backup: Some(run),
            ..BackupFacts::default()
        }
    }

    /// The command changed with 18.8.0 (#18753). It is said once a nightly backup would have been
    /// told since, whether the last one worked, failed or is out of date.
    #[test]
    fn kubernetes_backups_that_say_nothing_since_the_upgrade_need_the_new_command() {
        let told = |at_: &str, succeeded: bool, is_told_with_node: bool| {
            let run = BackupScriptRun {
                is_kubernetes: true,
                is_told_with_node,
                ..script(at_, succeeded)
            };
            let check = evaluate_backups(&scripted(run), now());
            (check.status, check.is_command_changed)
        };
        let yesterday = "2026-12-15T03:00:00Z";
        assert_eq!(told(yesterday, true, true), (BackupsStatus::Done, true));
        assert_eq!(told(yesterday, false, true), (BackupsStatus::Failing, true));
        let last_week = "2026-12-08T03:00:00Z";
        assert_eq!(told(last_week, true, true), (BackupsStatus::Stale, true));
        // Told with the new command, or not missed yet.
        assert_eq!(told(last_week, true, false), (BackupsStatus::Stale, false));
        let last_night = "2026-12-16T03:00:00Z";
        assert_eq!(told(last_night, true, true), (BackupsStatus::Done, false));

        // `npm run backup` tells the server itself, whatever the release.
        let npm_run_backup = BackupScriptRun {
            is_told_with_node: true,
            ..script(last_week, true)
        };
        assert!(!evaluate_backups(&scripted(npm_run_backup), now()).is_command_changed);
    }

    #[test]
    fn nothing_backed_up_is_not_set_up_until_an_admin_confirms_it() {
        let none = evaluate_backups(&BackupFacts::default(), now());
        assert_eq!(none.status, BackupsStatus::NotSetUp);
        assert!(none.is_choice_applicable);
        assert_eq!(none.made_by, None);
        let confirmed = evaluate_backups(
            &BackupFacts {
                confirmed_at: Some(at("2026-12-10T00:00:00Z")),
                ..BackupFacts::default()
            },
            now(),
        );
        assert_eq!(confirmed.status, BackupsStatus::Confirmed);
        assert!(confirmed.is_finished());
    }

    #[test]
    fn npm_run_backup_is_done_out_of_date_or_failing_by_its_last_run() {
        let done = evaluate_backups(&scripted(script("2026-12-15T03:00:00Z", true)), now());
        assert_eq!(done.status, BackupsStatus::Done);
        assert_eq!(done.made_by, Some(BackupMadeBy::Script));
        assert_eq!(done.time, Some(at("2026-12-15T03:00:00Z")));
        assert_eq!(done.reason, None);

        let stale = evaluate_backups(&scripted(script("2026-12-08T03:00:00Z", true)), now());
        assert_eq!(stale.status, BackupsStatus::Stale);
        assert!(!stale.is_finished());
        assert!(stale.is_choice_applicable);

        let failed = evaluate_backups(&scripted(script("2026-12-15T03:00:00Z", false)), now());
        assert_eq!(failed.status, BackupsStatus::Failing);
        assert_eq!(failed.reason, Some(words::SCRIPT_FAILED));

        let no_room = evaluate_backups(
            &scripted(BackupScriptRun {
                is_refused_for_room: true,
                ..script("2026-12-15T03:00:00Z", false)
            }),
            now(),
        );
        assert_eq!(no_room.reason, Some(words::SCRIPT_NO_ROOM));
        assert!(no_room.is_refused_for_room);

        // ClickHouse's part failed: failing, said before a copy that failed.
        let clickhouse = evaluate_backups(
            &scripted(BackupScriptRun {
                clickhouse: Some(ClickhouseOutcome::Failed),
                offsite: Some(OffsiteOutcome::Failed),
                ..script("2026-12-15T03:00:00Z", true)
            }),
            now(),
        );
        assert_eq!(clickhouse.status, BackupsStatus::Failing);
        assert_eq!(clickhouse.reason, Some(words::SCRIPT_CLICKHOUSE_FAILED));
        assert_eq!(clickhouse.offsite, None);

        let copy = evaluate_backups(
            &scripted(BackupScriptRun {
                offsite: Some(OffsiteOutcome::Failed),
                ..script("2026-12-15T03:00:00Z", true)
            }),
            now(),
        );
        assert_eq!(copy.status, BackupsStatus::Failing);
        assert_eq!(copy.reason, Some(words::SCRIPT_COPY_FAILED));
        assert_eq!(copy.offsite, Some(OffsiteOutcome::Failed));

        let copied = evaluate_backups(
            &scripted(BackupScriptRun {
                offsite: Some(OffsiteOutcome::Ok),
                ..script("2026-12-15T03:00:00Z", true)
            }),
            now(),
        );
        assert_eq!(copied.status, BackupsStatus::Done);
        assert_eq!(copied.offsite, Some(OffsiteOutcome::Ok));

        // A Kubernetes install's own backups, in their words.
        let kubernetes = evaluate_backups(
            &scripted(BackupScriptRun {
                is_kubernetes: true,
                ..script("2026-12-15T03:00:00Z", false)
            }),
            now(),
        );
        assert_eq!(kubernetes.made_by, Some(BackupMadeBy::Kubernetes));
        assert_eq!(kubernetes.reason, Some(words::KUBERNETES_FAILED));

        // An admin's word, given since the run: confirmed.
        let confirmed = evaluate_backups(
            &BackupFacts {
                confirmed_at: Some(at("2026-12-16T00:00:00Z")),
                ..scripted(script("2026-12-15T03:00:00Z", false))
            },
            now(),
        );
        assert_eq!(confirmed.status, BackupsStatus::Confirmed);
        assert_eq!(confirmed.made_by, None);
    }

    fn schedule(is_enabled: bool, is_licensed: bool, next: Option<&str>) -> BackupSchedule {
        BackupSchedule {
            is_enabled,
            frequency: BackupFrequency::Daily,
            next_backup_at: next.map(at),
            is_licensed,
        }
    }

    fn server_backup(succeeded: bool, finished: &str) -> Option<LastBackup> {
        Some(LastBackup {
            succeeded,
            finished_at: Some(at(finished)),
            error: (!succeeded).then(|| "pg_dump: connection refused".to_string()),
        })
    }

    #[test]
    fn a_backup_the_server_made_is_judged_by_its_schedule() {
        let on_time = BackupFacts {
            last_backup: server_backup(true, "2026-12-16T02:00:00Z"),
            schedule: Some(schedule(true, true, Some("2026-12-17T02:00:00Z"))),
            has_scheduled_backups: true,
            ..BackupFacts::default()
        };
        let done = evaluate_backups(&on_time, now());
        assert_eq!(done.status, BackupsStatus::Done);
        assert_eq!(done.made_by, Some(BackupMadeBy::Schedule));
        assert_eq!(done.next_backup_at, Some(at("2026-12-17T02:00:00Z")));
        assert!(!done.is_choice_applicable);

        let late = BackupFacts {
            last_backup: server_backup(true, "2026-12-13T02:00:00Z"),
            ..on_time.clone()
        };
        let stale = evaluate_backups(&late, now());
        assert_eq!(stale.status, BackupsStatus::Stale);
        assert_eq!(stale.schedule_stop, Some(BackupScheduleStop::Late));
        assert!(stale.is_choice_applicable);
        // Next one an interval late, though the last is recent enough.
        let overdue = BackupFacts {
            schedule: Some(schedule(true, true, Some("2026-12-15T02:00:00Z"))),
            ..on_time.clone()
        };
        assert_eq!(
            evaluate_backups(&overdue, now()).schedule_stop,
            Some(BackupScheduleStop::Late)
        );
        let off = BackupFacts {
            schedule: Some(schedule(false, true, None)),
            ..on_time.clone()
        };
        assert_eq!(
            evaluate_backups(&off, now()).schedule_stop,
            Some(BackupScheduleStop::TurnedOff)
        );
        let unlicensed = BackupFacts {
            schedule: Some(schedule(true, false, None)),
            ..on_time.clone()
        };
        assert_eq!(
            evaluate_backups(&unlicensed, now()).schedule_stop,
            Some(BackupScheduleStop::Unlicensed)
        );
        // Stopped, and an admin said since that the server is backed up.
        let confirmed = BackupFacts {
            confirmed_at: Some(at("2026-12-14T00:00:00Z")),
            ..late
        };
        assert_eq!(
            evaluate_backups(&confirmed, now()).status,
            BackupsStatus::Confirmed
        );

        // A failed backup the server made fails, whatever an admin said.
        let failed = evaluate_backups(
            &BackupFacts {
                last_backup: server_backup(false, "2026-12-16T02:00:00Z"),
                confirmed_at: Some(at("2026-12-16T03:00:00Z")),
                ..on_time.clone()
            },
            now(),
        );
        assert_eq!(failed.status, BackupsStatus::Failing);
        assert_eq!(failed.error.as_deref(), Some("pg_dump: connection refused"));
        assert!(!failed.is_choice_applicable);

        // The newer of the script's run and the server's own backup decides.
        let newer_script = evaluate_backups(
            &BackupFacts {
                last_script_backup: Some(script("2026-12-16T05:00:00Z", false)),
                ..on_time.clone()
            },
            now(),
        );
        assert_eq!(newer_script.made_by, Some(BackupMadeBy::Script));
        let older_script = evaluate_backups(
            &BackupFacts {
                last_script_backup: Some(script("2026-12-10T05:00:00Z", false)),
                ..on_time
            },
            now(),
        );
        assert_eq!(older_script.made_by, Some(BackupMadeBy::Schedule));
        assert_eq!(older_script.status, BackupsStatus::Done);
    }

    #[test]
    fn restore_checks_say_when_one_last_passed_and_backups_none_proved_are_out_of_date() {
        let checks = RestoreChecks {
            is_scheduled: true,
            first_at: Some(at("2026-10-01T00:00:00Z")),
            passed: Some((at("2026-12-10T00:00:00Z"), Some(95))),
            not_passed: None,
        };
        let facts = scripted(BackupScriptRun {
            restore_checks: Some(checks.clone()),
            ..script("2026-12-15T03:00:00Z", true)
        });
        let proved = with_restore_checks(evaluate_backups(&facts, now()), &facts, now());
        assert_eq!(proved.status, BackupsStatus::Done);
        assert_eq!(
            proved.restore_checks.as_ref().and_then(restore_checks_json),
            Some(json!({ "passedAt": "2026-12-10T00:00:00.000Z", "restoreSeconds": 95 }))
        );
        // None passed in 30 days, the first long ago: out of date, and said why.
        let unproven_checks = RestoreChecks {
            passed: Some((at("2026-11-01T00:00:00Z"), None)),
            not_passed: Some((at("2026-12-12T00:00:00Z"), true)),
            ..checks
        };
        let unproven_facts = scripted(BackupScriptRun {
            restore_checks: Some(unproven_checks.clone()),
            ..script("2026-12-15T03:00:00Z", true)
        });
        let unproven = with_restore_checks(
            evaluate_backups(&unproven_facts, now()),
            &unproven_facts,
            now(),
        );
        assert_eq!(unproven.status, BackupsStatus::Stale);
        assert!(unproven.is_restore_unproven);
        // "This server is backed up" proves no restore: not offered for it.
        assert!(!unproven.is_choice_applicable);
        assert_eq!(
            unproven
                .restore_checks
                .as_ref()
                .and_then(restore_checks_json),
            Some(json!({
                "passedAt": "2026-11-01T00:00:00.000Z",
                "notPassedAt": "2026-12-12T00:00:00.000Z",
                "couldNotRun": true,
            }))
        );
        // In the first 30 days of checks, nothing is out of date yet.
        assert!(!is_restore_unproven(
            &RestoreChecks {
                first_at: Some(at("2026-12-01T00:00:00Z")),
                passed: None,
                ..unproven_checks.clone()
            },
            now()
        ));
        // Checks not on a schedule prove nothing either way.
        assert!(!is_restore_unproven(
            &RestoreChecks {
                is_scheduled: false,
                ..unproven_checks
            },
            now()
        ));
    }

    #[test]
    fn a_run_and_its_checks_are_read_whole_from_what_was_kept() {
        let kept = json!({
            "at": "2026-12-15T03:00:00.000Z",
            "succeeded": true,
            "sizeInBytes": 4096,
            "clickhouse": "ok",
            "offsite": "clickhouse-not-copied",
            "refused": "no-room",
            "restoreChecks": {
                "isScheduled": true,
                "firstAt": "2026-11-01T00:00:00.000Z",
                "passed": { "at": "2026-12-10T00:00:00.000Z", "restoreSeconds": 30 },
                "notPassed": null,
            },
        });
        let run = read_backup_script_run(Some(&kept));
        assert_eq!(
            run.as_ref()
                .map(|run| (run.succeeded, run.clickhouse, run.offsite)),
            Some((
                true,
                Some(ClickhouseOutcome::Ok),
                Some(OffsiteOutcome::ClickhouseNotCopied)
            ))
        );
        // Refused only a run that failed.
        assert_eq!(run.as_ref().map(|run| run.is_refused_for_room), Some(false));
        assert_eq!(
            run.and_then(|run| run.restore_checks)
                .and_then(|checks| checks.passed),
            Some((at("2026-12-10T00:00:00Z"), Some(30)))
        );
        assert_eq!(
            read_backup_script_run(Some(&json!({ "succeeded": true }))),
            None
        );
        assert_eq!(
            read_backup_script_run(Some(
                &json!({ "at": "2026-12-15T03:00:00Z", "succeeded": false, "source": "kubernetes" })
            ))
            .map(|run| (run.is_kubernetes, run.is_told_with_node)),
            Some((true, true))
        );
        let told_since = json!({ "at": "2026-12-15T03:00:00Z", "succeeded": true, "source": "kubernetes", "release": "18.8.0" });
        assert_eq!(
            read_backup_script_run(Some(&told_since)).map(|run| run.is_told_with_node),
            Some(false)
        );
        assert_eq!(
            BackupFrequency::parse(Some("every-6-hours")).interval(),
            Duration::hours(6)
        );
        assert_eq!(
            BackupFrequency::parse(Some("monthly")),
            BackupFrequency::Daily
        );
    }
}
