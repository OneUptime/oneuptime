//! The backup an upgrade takes before its schema migrations run (#12908), as
//! the Node release takes it (`Server/Infrastructure/Postgres/PreUpgradeBackup.ts`,
//! with its judgement in `Types/Backup/PreUpgradeBackup.ts`).
//!
//! An upgrade's schema migrations change the database in place. One that
//! goes wrong, or a release that has to be rolled back, is undone by
//! restoring a backup taken just before, and the newest scheduled backup can
//! be a day old. So with the Enterprise Edition's backups set up, a backup is
//! taken first, and nothing is migrated until it succeeded:
//!
//! 1. Backups not set up (no `BackupSetting`, or its table not there yet: a
//!    new installation): nothing to do. Set up with scheduled backups turned
//!    off: nothing either, said in the log.
//! 2. `SKIP_PRE_UPGRADE_BACKUP=true`: migrate without it, saying so.
//! 3. A backup taken before an upgrade that already covers the database as
//!    it is (`npm run update` had it taken before it replaced the app):
//!    migrate.
//! 4. Otherwise queue a run (kind backup, trigger before-upgrade,
//!    PostgreSQL), or wait for one already queued or running. The release
//!    that runs meanwhile takes it: its worker's scheduler claims it within a
//!    minute. Its progress is said every 30 seconds, and the run's row in
//!    `MigrationRun` shows the step (`PreUpgradeBackup`).
//! 5. Succeeded: migrate. Refused for the license: migrate, saying so. Taken
//!    by nothing for three minutes: withdraw it, and migrate, saying so.
//!    Failed, cancelled, its worker gone, or still not done after
//!    `DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES` (60): refuse, with the
//!    backup's own error. Nothing is migrated, and the migrate job exits 1.
//!
//! The schema migration runner takes it in its turn
//! ([`ou_db_pg::run_schema_migrations_then`], [`before_applying`]), as Node's
//! runner does in its `SchemaMigrationRunnerLock` turn, so two processes never
//! queue two backups. Only plain SQL runs here, on tables every release with
//! backups has.
//!
//! One thing differs from Node's: this release's own migrations are recorded
//! in `ou_schema_migrations`, not in TypeORM's `migrations`, which is all a
//! backup's manifest names. So a backup covers the database only while none
//! of those was applied after it started, too ([`covers_this_release`]).

use crate::run_record::{RunPhase, RunRecorder};
use chrono::{DateTime, Utc};
use ou_config::{js, ConfigWarning, EnvSource};
use ou_db_pg::SendFuture;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::time::Duration;
use uuid::Uuid;

/// The setting that lets one upgrade migrate without the backup.
pub const SKIP_PRE_UPGRADE_BACKUP_SETTING: &str = "SKIP_PRE_UPGRADE_BACKUP";

/// The setting that bounds the wait for it, in minutes.
pub const PRE_UPGRADE_BACKUP_TIMEOUT_SETTING: &str = "DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES";

/// The wait's bound when the setting says nothing.
pub const DEFAULT_PRE_UPGRADE_BACKUP_TIMEOUT_MINUTES: i64 = 60;

/// How long after it finished a backup taken before an upgrade covers the
/// database, while no migration ran since: the time `npm run update` takes
/// to pull the new images and start them.
pub const PRE_UPGRADE_BACKUP_COVERS_FOR_MS: i64 = 6 * 60 * 60 * 1000;

/// How long a queued backup waits for a worker, while no other run showed one
/// at work, before nothing is taken to be there to take it: Docker Compose's
/// app replaced before the backup was taken, or a Community Edition image.
/// The scheduler looks every minute.
pub const PRE_UPGRADE_BACKUP_UNCLAIMED_AFTER_MS: i64 = 3 * 60 * 1000;

/// How old a running backup's heartbeat is once its worker is gone: the
/// scheduler's three minutes, and a margin.
pub const PRE_UPGRADE_BACKUP_STOPPED_AFTER_MS: i64 = 5 * 60 * 1000;

/// Where a run's `runnerState` keeps the upgrade it was taken before.
pub const PRE_UPGRADE_BACKUP_STATE_KEY: &str = "beforeUpgrade";

/// The error the scheduler writes to a run the license does not allow
/// (`BACKUP_LICENSE_REQUIRED_MESSAGE`).
pub const BACKUP_LICENSE_REQUIRED_MESSAGE: &str =
    "Backups need an Enterprise license that includes backups. Restoring and deleting backups still work.";

/// The statuses a run's row holds (`BackupRunStatus`).
pub mod run_status {
    /// Waiting for a worker.
    pub const QUEUED: &str = "queued";
    /// Taken by a worker.
    pub const RUNNING: &str = "running";
    /// Done.
    pub const SUCCEEDED: &str = "succeeded";
    /// Stopped by an error.
    pub const FAILED: &str = "failed";
    /// Stopped on request.
    pub const CANCELLED: &str = "cancelled";
}

const FIND_TABLES: &str = r#"SELECT
  to_regclass('"BackupSetting"') IS NOT NULL AS "hasSetting",
  to_regclass('"BackupRun"') IS NOT NULL AS "hasRun",
  to_regclass('public.migrations') IS NOT NULL AS "hasMigrations",
  to_regclass('public.ou_schema_migrations') IS NOT NULL AS "hasOwnMigrations""#;

const READ_SETTING: &str = r#"SELECT "isEnabled" FROM "BackupSetting"
 WHERE "deletedAt" IS NULL ORDER BY "createdAt" DESC LIMIT 1"#;

// As the backup's manifest records it (PostgresBackupEngine.getContents).
const READ_NEWEST_MIGRATION: &str =
    "SELECT name FROM public.migrations ORDER BY timestamp DESC, id DESC LIMIT 1";

// When this release last applied a migration of its own.
const READ_NEWEST_OWN_MIGRATION_AT: &str =
    r#"SELECT max("appliedAt") AS "appliedAt" FROM public.ou_schema_migrations"#;

const READ_RECENT_RUNS: &str = r#"SELECT r."_id" AS "id", r."status", r."error", r."steps",
  r."createdAt", r."startedAt", r."heartbeatAt", r."finishedAt",
  r."manifest" -> 'postgres' ->> 'lastMigration' AS "lastMigration",
  now() AS "now"
  FROM "BackupRun" r
 WHERE r."kind" = 'backup' AND r."trigger" = 'before-upgrade' AND r."deletedAt" IS NULL
 ORDER BY r."createdAt" DESC LIMIT 10"#;

const QUEUE_RUN: &str = r#"INSERT INTO "BackupRun"
  ("version", "kind", "trigger", "status", "includesPostgres", "includesClickhouse", "runnerState")
VALUES (1, 'backup', 'before-upgrade', 'queued', true, false, $1::jsonb)
RETURNING "_id" AS "id""#;

// The run, and the last sign of a worker at work on another run: a
// heartbeat, or a run that ended.
const READ_RUN: &str = r#"SELECT r."_id" AS "id", r."status", r."error", r."steps",
  r."createdAt", r."startedAt", r."heartbeatAt", r."finishedAt",
  r."manifest" -> 'postgres' ->> 'lastMigration' AS "lastMigration",
  now() AS "now",
  (SELECT max(GREATEST(o."heartbeatAt", o."finishedAt")) FROM "BackupRun" o
    WHERE o."_id" <> r."_id" AND o."deletedAt" IS NULL) AS "otherActivityAt"
  FROM "BackupRun" r
 WHERE r."_id" = $1"#;

// A queued run that nothing took is withdrawn, unless a worker took it meanwhile.
const WITHDRAW_RUN: &str = r#"WITH withdrawn AS (
  DELETE FROM "BackupRun" WHERE "_id" = $1 AND "status" = 'queued' RETURNING "_id"
) SELECT count(*)::int AS "withdrawn" FROM withdrawn"#;

const CANCEL_RUN: &str = r#"WITH asked AS (
  UPDATE "BackupRun" SET "cancelRequestedAt" = now(), "updatedAt" = now()
   WHERE "_id" = $1 AND "cancelRequestedAt" IS NULL RETURNING "_id"
) SELECT count(*)::int AS "asked" FROM asked"#;

/// A run of the backup, as its row has it: times in milliseconds, by the
/// database's clock (`PreUpgradeBackupRun`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreUpgradeBackupRun {
    /// Its status ([`run_status`]), or a newer release's.
    pub status: String,
    /// Its error, if it says one.
    pub error: Option<String>,
    /// When it was queued.
    pub created_at_ms: i64,
    /// When a worker took it.
    pub started_at_ms: Option<i64>,
    /// When its worker last said it was at work on it.
    pub heartbeat_at_ms: Option<i64>,
    /// When it ended.
    pub finished_at_ms: Option<i64>,
    /// The newest schema migration the backed-up database had (its manifest).
    pub last_migration: Option<String>,
}

/// What to do about the backup after one more look at its row
/// (`PreUpgradeBackupVerdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Queued or running: look again.
    Wait,
    /// It succeeded.
    Succeeded,
    /// The license does not include backups: migrate without one.
    NotLicensed,
    /// Nothing took it: migrate without one, saying so.
    NoWorker,
    /// It failed.
    Failed,
    /// It was cancelled.
    Cancelled,
    /// Its worker stopped answering.
    Stopped,
    /// It ran out of `DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES`.
    TimedOut,
}

/// Whether a backup taken before an upgrade already covers the database as
/// it is (`isCoveringPreUpgradeBackup`): it succeeded within
/// [`PRE_UPGRADE_BACKUP_COVERS_FOR_MS`], and the database has run no
/// migration since. A database whose migrations cannot be read is covered by
/// none.
pub fn is_covering(run: &PreUpgradeBackupRun, newest_migration: Option<&str>, now_ms: i64) -> bool {
    run.status == run_status::SUCCEEDED
        && newest_migration.is_some_and(|newest| !newest.is_empty())
        && run.last_migration.as_deref() == newest_migration
        && run
            .finished_at_ms
            .is_some_and(|finished| now_ms - finished <= PRE_UPGRADE_BACKUP_COVERS_FOR_MS)
}

/// [`is_covering`], with this release's own migrations counted too: none of
/// them was applied after the backup started (`newest_own_migration_at_ms`,
/// when the newest was). They are recorded in `ou_schema_migrations`, which
/// no backup's manifest names.
pub fn covers_this_release(
    run: &PreUpgradeBackupRun,
    newest_migration: Option<&str>,
    newest_own_migration_at_ms: Option<i64>,
    now_ms: i64,
) -> bool {
    let started = run.started_at_ms.unwrap_or(run.created_at_ms);
    is_covering(run, newest_migration, now_ms)
        && newest_own_migration_at_ms.is_none_or(|applied| applied < started)
}

/// Whether a run another process queued is one to wait for rather than queue
/// a second (`isPreUpgradeBackupUnderWay`): queued, or running with a worker
/// that still answers.
pub fn is_under_way(run: &PreUpgradeBackupRun, now_ms: i64) -> bool {
    run.status == run_status::QUEUED
        || (run.status == run_status::RUNNING && !is_stopped(run, now_ms))
}

fn is_stopped(run: &PreUpgradeBackupRun, now_ms: i64) -> bool {
    let last_sign = run
        .heartbeat_at_ms
        .or(run.started_at_ms)
        .unwrap_or(run.created_at_ms);
    now_ms - last_sign > PRE_UPGRADE_BACKUP_STOPPED_AFTER_MS
}

/// What to do about the backup after one more look at its row
/// (`judgePreUpgradeBackup`). `waited_ms` is how long this process has
/// waited; `last_worker_sign_ms` when a worker was last seen at work on
/// another run (a heartbeat, or an end).
pub fn judge(
    run: &PreUpgradeBackupRun,
    now_ms: i64,
    waited_ms: i64,
    timeout_ms: i64,
    last_worker_sign_ms: Option<i64>,
) -> Verdict {
    match run.status.as_str() {
        run_status::SUCCEEDED => return Verdict::Succeeded,
        run_status::FAILED => {
            return if is_license_refusal(run.error.as_deref()) {
                Verdict::NotLicensed
            } else {
                Verdict::Failed
            };
        }
        run_status::CANCELLED => return Verdict::Cancelled,
        _ => {}
    }

    if waited_ms >= timeout_ms {
        return Verdict::TimedOut;
    }

    if run.status == run_status::QUEUED {
        let unclaimed_since = run
            .created_at_ms
            .max(last_worker_sign_ms.unwrap_or(run.created_at_ms));
        return if now_ms - unclaimed_since >= PRE_UPGRADE_BACKUP_UNCLAIMED_AFTER_MS {
            Verdict::NoWorker
        } else {
            Verdict::Wait
        };
    }

    if run.status == run_status::RUNNING && is_stopped(run, now_ms) {
        return Verdict::Stopped;
    }

    // Running with a worker that answers, or a status this release does not
    // know: a newer release's. Wait for it.
    Verdict::Wait
}

fn is_license_refusal(error: Option<&str>) -> bool {
    error.is_some_and(|error| js::trim(error) == BACKUP_LICENSE_REQUIRED_MESSAGE)
}

/// Why the migrations do not run, for a verdict that stops them
/// (`describePreUpgradeBackupRefusal`): the error the migrate job exits
/// with, which names the backup's own error and the way past it.
pub fn describe_refusal(verdict: Verdict, error: Option<&str>, timeout_minutes: i64) -> String {
    let reason = match verdict {
        Verdict::Cancelled => "it was cancelled".to_string(),
        Verdict::Stopped => "the worker taking it stopped answering".to_string(),
        Verdict::TimedOut => format!(
            "it did not finish within {timeout_minutes}\u{a0}minutes ({PRE_UPGRADE_BACKUP_TIMEOUT_SETTING})"
        ),
        _ => "it failed".to_string(),
    };
    let said = match error.map(js::trim).filter(|error| !error.is_empty()) {
        Some(error) => format!(": {}", error.strip_suffix('.').unwrap_or(error)),
        None => String::new(),
    };
    format!(
        "No migration ran: the backup an upgrade takes before its migrations did not succeed, as {reason}{said}. The Admin Dashboard's Settings > Backups shows the run. Fix what stopped it and upgrade again, or set {SKIP_PRE_UPGRADE_BACKUP_SETTING}=true for this one upgrade to migrate without that backup."
    )
}

/// A span of time as the log says it (`formatPreUpgradeBackupDuration`):
/// "45 s", "1 min 30 s", "12 min", "2 h 5 min".
pub fn format_duration(ms: i64) -> String {
    // Math.max(0, Math.round(ms / 1000)).
    let seconds = if ms < 0 { 0 } else { (ms + 500) / 1000 };

    if seconds < 60 {
        return format!("{seconds} s");
    }

    let minutes = seconds / 60;

    if minutes < 10 && seconds % 60 > 0 {
        return format!("{minutes} min {} s", seconds % 60);
    }

    if minutes < 60 {
        format!("{minutes} min")
    } else {
        format!("{} h {} min", minutes / 60, minutes % 60)
    }
}

/// A gibibyte, in bytes.
const GIB: f64 = 1_073_741_824.0;

/// `bytes` as the log says it (`formatBytes`): "1.2 GB" from a gigabyte on,
/// "512 MB" below.
fn format_bytes(bytes: f64) -> String {
    if bytes >= GIB {
        let gib = bytes / GIB;
        if gib >= 1e21 {
            // toFixed writes a number this large as String() writes it.
            let text = format!("{gib:e}").replacen('e', "e+", 1);
            return format!("{text} GB");
        }
        // (bytes / 2^30).toFixed(1).
        let tenths = round_half_up(bytes, 10, 30);
        return format!("{}.{} GB", tenths / 10, tenths % 10);
    }
    // Math.round(bytes / 2^20).
    format!("{} MB", round_half_up(bytes, 1, 20))
}

/// `value * times / 2^shift` to the integer nearest, the larger on a tie,
/// worked out exactly: as JavaScript's `toFixed` and `Math.round` round the
/// exact value of a double, where Rust's formatting rounds a tie to even.
/// For a `value` that is finite, not below zero and below 2^100.
fn round_half_up(value: f64, times: u8, shift: i32) -> u128 {
    // value = mantissa * 2^exponent, exactly.
    let bits = value.to_bits();
    let biased = i32::try_from((bits >> 52) & 0x7ff).unwrap_or(0);
    let fraction = u128::from(bits & ((1 << 52) - 1));
    let (mantissa, exponent) = if biased == 0 {
        (fraction, -1074)
    } else {
        (fraction | (1 << 52), biased - 1075)
    };
    // value * times / 2^shift = (mantissa * times * 2^64) / 2^down.
    let wide = (mantissa * u128::from(times)) << 64;
    let down = u32::try_from(64 + shift - exponent).unwrap_or(0);
    let half = 1u128.checked_shl(down.wrapping_sub(1)).unwrap_or(0);
    (wide + half).checked_shr(down).unwrap_or(0)
}

const STEP_KEYS: [&str; 12] = [
    "check-destination",
    "back-up-postgres",
    "back-up-clickhouse",
    "verify-backup",
    "delete-old-backups",
    "check-backup",
    "back-up-current-data",
    "restore-postgres",
    "restore-clickhouse",
    "switch-over",
    "upgrade-restored-data",
    "clean-up",
];

const STEP_STATUSES: [&str; 5] = ["pending", "running", "succeeded", "failed", "skipped"];

fn step_words(key: &str) -> &str {
    match key {
        "check-destination" => "checking the destination",
        "back-up-postgres" => "backing up PostgreSQL",
        "back-up-clickhouse" => "backing up ClickHouse",
        "verify-backup" => "checking the backup",
        "delete-old-backups" => "deleting the backups older than the retention",
        other => other,
    }
}

/// A count a step's progress holds (`readCount`): a number, not below zero.
fn read_count(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|count| count.is_finite() && *count >= 0.0)
}

/// Where a running backup is, in a few words (`describeBackupProgress`):
/// "backing up PostgreSQL, 1.2 GB of 3.4 GB". Its steps as the page reads
/// them (`readBackupSteps`): what is not a step of this product is left out.
pub fn describe_progress(steps: Option<&Value>) -> String {
    let Some(steps) = steps.and_then(Value::as_array) else {
        return String::new();
    };
    let running = steps.iter().filter_map(Value::as_object).find(|step| {
        let key = step.get("key").and_then(Value::as_str);
        let status = step.get("status").and_then(Value::as_str);
        key.is_some_and(|key| STEP_KEYS.contains(&key))
            && status.is_some_and(|status| STEP_STATUSES.contains(&status))
            && status == Some("running")
    });
    let Some(running) = running else {
        return String::new();
    };
    let words = step_words(
        running
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    let progress = running.get("progress").and_then(Value::as_object);
    let done = read_count(progress.and_then(|progress| progress.get("doneBytes")));
    let total = read_count(progress.and_then(|progress| progress.get("totalBytes")));

    match (done, total) {
        (Some(done), Some(total)) if total > 0.0 => {
            format!("{words}, {} of {}", format_bytes(done), format_bytes(total))
        }
        _ => words.to_string(),
    }
}

/// What the settings say of the backup (`SkipPreUpgradeBackup`,
/// `PreUpgradeBackupTimeoutMinutes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreUpgradeBackupSettings {
    /// `SKIP_PRE_UPGRADE_BACKUP=true`: migrate without it.
    pub is_skipped: bool,
    /// `DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES`.
    pub timeout_minutes: i64,
}

impl PreUpgradeBackupSettings {
    /// The settings in `env`, read as Node's `parseBooleanEnvVar` and
    /// `parseIntEnvVar` read them: what they refuse goes to `warnings`, in
    /// Node's words.
    pub fn from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Self {
        Self {
            is_skipped: env.parse_switch(SKIP_PRE_UPGRADE_BACKUP_SETTING, false, false, warnings),
            timeout_minutes: parse_minutes(env, warnings),
        }
    }

    /// The longest the migrations wait for the backup (`timeoutInMs`): the
    /// minutes, at least one.
    pub fn timeout(&self) -> Duration {
        let minutes = u64::try_from(self.timeout_minutes.max(1)).unwrap_or(1);
        Duration::from_millis(minutes.saturating_mul(60_000))
    }
}

/// `parseIntEnvVar(PRE_UPGRADE_BACKUP_TIMEOUT_SETTING, 60)`: a whole number,
/// at least 1; anything else is the default, with Node's warning.
fn parse_minutes(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> i64 {
    let key = PRE_UPGRADE_BACKUP_TIMEOUT_SETTING;
    let default = DEFAULT_PRE_UPGRADE_BACKUP_TIMEOUT_MINUTES;
    let Some(raw) = env.get(key) else {
        return default;
    };
    let trimmed = js::trim(raw);
    if trimmed.is_empty() {
        return default;
    }
    let digits = trimmed.strip_prefix('-').unwrap_or(trimmed);
    let reason = if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        "expected an integer >= 1"
    } else {
        // Number(trimmed), which must be a safe integer.
        match trimmed.parse::<i64>() {
            Ok(minutes) if minutes.unsigned_abs() <= MAX_SAFE_INTEGER => {
                if minutes >= 1 {
                    return minutes;
                }
                "must be at least 1"
            }
            _ => "integer is out of safe range",
        }
    };
    ou_config::record_invalid_setting(key);
    warnings.push(ConfigWarning {
        key: key.to_string(),
        message: format!(
            "Invalid environment variable {key}=\"{raw}\" ({reason}). Falling back to default {default}."
        ),
    });
    default
}

/// JavaScript's `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// How [`take_before_migrating`] runs (`PreUpgradeBackupOptions`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupOptions {
    /// Migrate without the backup.
    pub is_skipped: bool,
    /// The longest wait for it.
    pub timeout: Duration,
    /// How often its row is read: 5 seconds.
    pub poll_interval: Duration,
    /// How often its progress is said: 30 seconds.
    pub log_interval: Duration,
    /// How long reads may fail in a row before the wait gives up: a minute.
    pub read_failure_tolerance: Duration,
    /// The version the upgrade goes to, for the run's label.
    pub app_version: String,
    /// The machine that asks for it, for the run's label.
    pub host_name: String,
}

impl BackupOptions {
    /// Node's, with `settings`, for an upgrade to `app_version`, from this
    /// machine.
    pub fn new(settings: &PreUpgradeBackupSettings, app_version: &str) -> Self {
        Self {
            is_skipped: settings.is_skipped,
            timeout: settings.timeout(),
            poll_interval: Duration::from_secs(5),
            log_interval: Duration::from_secs(30),
            read_failure_tolerance: Duration::from_secs(60),
            app_version: app_version.to_string(),
            host_name: crate::host_name(),
        }
    }
}

/// How a line is said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// `logger.info`.
    Info,
    /// `logger.warn`.
    Warn,
    /// `logger.debug`.
    Debug,
}

/// The clock the wait reads and sleeps on, and where it says what it does:
/// the process's ([`SystemEffects`]), or a test's.
pub trait WaitEffects: Send + Sync {
    /// Milliseconds since a moment of its choosing, on a clock that never
    /// goes back.
    fn now_ms(&self) -> i64;
    /// Waits `duration`.
    fn sleep(&self, duration: Duration) -> SendFuture<'_, ()>;
    /// Says `line`, at `level`; for the operator (`OPERATOR_NOTICE`) when
    /// `notice`.
    fn say(&self, level: Level, line: &str, notice: bool);
}

/// The process's clock and log.
#[derive(Debug)]
pub struct SystemEffects {
    started: std::time::Instant,
}

impl Default for SystemEffects {
    fn default() -> Self {
        Self {
            started: std::time::Instant::now(),
        }
    }
}

impl WaitEffects for SystemEffects {
    fn now_ms(&self) -> i64 {
        i64::try_from(self.started.elapsed().as_millis()).unwrap_or(i64::MAX)
    }

    fn sleep(&self, duration: Duration) -> SendFuture<'_, ()> {
        Box::pin(tokio::time::sleep(duration))
    }

    fn say(&self, level: Level, line: &str, notice: bool) {
        match (level, notice) {
            (Level::Info, true) => tracing::info!(operator_notice = true, "{line}"),
            (Level::Info, false) => tracing::info!("{line}"),
            (Level::Warn, true) => tracing::warn!(operator_notice = true, "{line}"),
            (Level::Warn, false) => tracing::warn!("{line}"),
            (Level::Debug, _) => tracing::debug!("{line}"),
        }
    }
}

/// What became of the backup (`PreUpgradeBackupOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupOutcome {
    /// No backups set up, or their tables not there yet.
    NotSetUp,
    /// Set up, with scheduled backups turned off.
    Off,
    /// `SKIP_PRE_UPGRADE_BACKUP=true`.
    Skipped,
    /// A backup taken before this upgrade covers the database already.
    AlreadyTaken,
    /// Taken.
    Taken,
    /// The license does not include backups.
    NotLicensed,
    /// No worker took it.
    NoWorker,
}

impl BackupOutcome {
    /// As Node names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotSetUp => "not-set-up",
            Self::Off => "off",
            Self::Skipped => "skipped",
            Self::AlreadyTaken => "already-taken",
            Self::Taken => "taken",
            Self::NotLicensed => "not-licensed",
            Self::NoWorker => "no-worker",
        }
    }
}

/// What [`take_before_migrating`] did (`PreUpgradeBackupResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupTaken {
    /// What became of the backup.
    pub outcome: BackupOutcome,
    /// The run taken, or found, before this upgrade.
    pub backup_run_id: Option<String>,
}

impl BackupTaken {
    fn without_run(outcome: BackupOutcome) -> Self {
        Self {
            outcome,
            backup_run_id: None,
        }
    }
}

/// A run's row: the run, its steps, and the database's clock.
struct RunRow {
    id: Uuid,
    run: PreUpgradeBackupRun,
    steps: Option<Value>,
    now_ms: i64,
}

fn ms(at: Option<DateTime<Utc>>) -> Option<i64> {
    at.map(|at| at.timestamp_millis())
}

/// `textOf`: a string with something in it, as it is.
fn text_of(value: Option<String>) -> Option<String> {
    value.filter(|value| !js::trim(value).is_empty())
}

fn run_row(row: &PgRow) -> Result<RunRow, sqlx::Error> {
    Ok(RunRow {
        id: row.try_get("id")?,
        run: PreUpgradeBackupRun {
            status: row.try_get("status")?,
            error: text_of(row.try_get("error")?),
            created_at_ms: ms(row.try_get("createdAt")?).unwrap_or(0),
            started_at_ms: ms(row.try_get("startedAt")?),
            heartbeat_at_ms: ms(row.try_get("heartbeatAt")?),
            finished_at_ms: ms(row.try_get("finishedAt")?),
            last_migration: text_of(row.try_get("lastMigration")?),
        },
        steps: row.try_get::<Option<Value>, _>("steps").ok().flatten(),
        now_ms: ms(row.try_get("now")?).unwrap_or_else(|| Utc::now().timestamp_millis()),
    })
}

fn said(err: impl std::fmt::Display) -> String {
    err.to_string()
}

fn millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

/// `Math.round(timeoutInMs / 60000)`.
fn round_minutes(duration: Duration) -> i64 {
    millis(duration).saturating_add(30_000) / 60_000
}

/// Has the backup taken before the `pending` schema migrations apply, or
/// says why none is (`takeBeforeMigrating`): see the module's docs. An error
/// is why the migrations must not run: a refusal in Node's words, or what
/// PostgreSQL said.
pub async fn take_before_migrating(
    pool: &PgPool,
    pending: &[String],
    options: &BackupOptions,
    effects: &dyn WaitEffects,
    recorder: Option<&RunRecorder>,
) -> Result<BackupTaken, String> {
    if pending.is_empty() {
        return Ok(BackupTaken::without_run(BackupOutcome::NotSetUp));
    }

    let tables = sqlx::query(FIND_TABLES)
        .fetch_one(pool)
        .await
        .map_err(said)?;
    let has = |column: &str| tables.try_get::<bool, _>(column).unwrap_or(false);
    if !has("hasSetting") || !has("hasRun") {
        return Ok(BackupTaken::without_run(BackupOutcome::NotSetUp));
    }

    let Some(setting) = sqlx::query(READ_SETTING)
        .fetch_optional(pool)
        .await
        .map_err(said)?
    else {
        return Ok(BackupTaken::without_run(BackupOutcome::NotSetUp));
    };

    let what = format!("the {} pending schema migration(s)", pending.len());

    if setting
        .try_get::<Option<bool>, _>("isEnabled")
        .map_err(said)?
        == Some(false)
    {
        effects.say(
            Level::Info,
            &format!("Scheduled backups are off, so no backup is taken before {what} run. Take one with Back up now (Admin Dashboard > Settings > Backups) before an upgrade."),
            true,
        );
        return Ok(BackupTaken::without_run(BackupOutcome::Off));
    }

    if options.is_skipped {
        effects.say(
            Level::Warn,
            &format!("{SKIP_PRE_UPGRADE_BACKUP_SETTING}=true: no backup is taken before {what} run. Set it back to false once this upgrade is done."),
            true,
        );
        return Ok(BackupTaken::without_run(BackupOutcome::Skipped));
    }

    let newest_migration: Option<String> = if has("hasMigrations") {
        text_of(
            sqlx::query_scalar(READ_NEWEST_MIGRATION)
                .fetch_optional(pool)
                .await
                .map_err(said)?,
        )
    } else {
        None
    };
    let newest_own_migration_at: Option<DateTime<Utc>> = if has("hasOwnMigrations") {
        sqlx::query_scalar(READ_NEWEST_OWN_MIGRATION_AT)
            .fetch_one(pool)
            .await
            .map_err(said)?
    } else {
        None
    };
    let recent = sqlx::query(READ_RECENT_RUNS)
        .fetch_all(pool)
        .await
        .map_err(said)?
        .iter()
        .map(run_row)
        .collect::<Result<Vec<_>, _>>()
        .map_err(said)?;
    let now_ms = recent
        .first()
        .map_or_else(|| Utc::now().timestamp_millis(), |row| row.now_ms);

    let covering = recent.iter().find(|row| {
        covers_this_release(
            &row.run,
            newest_migration.as_deref(),
            ms(newest_own_migration_at),
            now_ms,
        )
    });
    if let Some(covering) = covering {
        let ago = format_duration(now_ms - covering.run.finished_at_ms.unwrap_or(now_ms));
        effects.say(
            Level::Info,
            &format!("The backup taken before this upgrade {ago} ago covers the database: applying {what}."),
            true,
        );
        return Ok(BackupTaken {
            outcome: BackupOutcome::AlreadyTaken,
            backup_run_id: Some(covering.id.to_string()),
        });
    }

    let under_way = recent.iter().find(|row| is_under_way(&row.run, now_ms));
    let backup_run_id = match under_way {
        Some(under_way) => {
            effects.say(
                Level::Info,
                &format!(
                    "Waiting for the backup queued before this upgrade ({}) to finish before {what} run.",
                    under_way.id
                ),
                true,
            );
            under_way.id
        }
        None => {
            let label = json!({
                PRE_UPGRADE_BACKUP_STATE_KEY: {
                    "toVersion": options.app_version,
                    "pendingMigrationCount": pending.len(),
                    "firstPendingMigration": pending.first().filter(|name| !name.is_empty()),
                    "requestedBy": options.host_name,
                },
            });
            let queued: Option<Uuid> = sqlx::query_scalar(QUEUE_RUN)
                .bind(label.to_string())
                .fetch_optional(pool)
                .await
                .map_err(said)?;
            let Some(queued) = queued else {
                return Err("No migration ran: the backup an upgrade takes before its migrations could not be queued.".to_string());
            };
            effects.say(
                Level::Info,
                &format!(
                    "Backing up PostgreSQL before {what} run: queued backup {queued}, which the running release's worker takes. The migrations wait for it, at most {} minutes ({PRE_UPGRADE_BACKUP_TIMEOUT_SETTING}).",
                    round_minutes(options.timeout)
                ),
                true,
            );
            queued
        }
    };

    let waited = wait_for(pool, backup_run_id, &what, options, effects, recorder).await;
    if let (Err(error), Some(recorder)) = (&waited, recorder) {
        // The run's row says why, as for a migration that failed.
        recorder.fail(error).await;
    }
    waited
}

/// Waits for the run `id` to end, and judges how it did (`waitFor`).
async fn wait_for(
    pool: &PgPool,
    id: Uuid,
    what: &str,
    options: &BackupOptions,
    effects: &dyn WaitEffects,
    recorder: Option<&RunRecorder>,
) -> Result<BackupTaken, String> {
    let timeout_ms = millis(options.timeout);
    let poll_interval = options.poll_interval;
    let log_interval_ms = millis(options.log_interval);
    let tolerance_ms = millis(options.read_failure_tolerance);
    if let Some(recorder) = recorder {
        recorder.enter_phase(RunPhase::PreUpgradeBackup).await;
    }

    let started_at = effects.now_ms();
    let mut last_said_at = started_at;
    let mut last_worker_sign_ms: Option<i64> = None;
    let mut failing_since: Option<i64> = None;

    let outcome = loop {
        let read = sqlx::query(READ_RUN).bind(id).fetch_optional(pool).await;
        let row = match read {
            Ok(row) => {
                failing_since = None;
                row
            }
            Err(error) => {
                let since = *failing_since.get_or_insert_with(|| effects.now_ms());
                if effects.now_ms() - since >= tolerance_ms {
                    return Err(said(error));
                }
                effects.say(
                    Level::Warn,
                    &format!("Could not read the backup taken before this upgrade ({id}); reading it again."),
                    false,
                );
                effects.say(Level::Debug, &said(error), false);
                effects.sleep(poll_interval).await;
                continue;
            }
        };

        let Some(row) = row else {
            return Err(format!(
                "No migration ran: the backup an upgrade takes before its migrations ({id}) is no longer listed. Upgrade again to take another, or set {SKIP_PRE_UPGRADE_BACKUP_SETTING}=true for this one upgrade to migrate without it."
            ));
        };
        let other_activity_ms = ms(row
            .try_get::<Option<DateTime<Utc>>, _>("otherActivityAt")
            .map_err(said)?);
        let row = run_row(&row).map_err(said)?;
        let (run, now_ms) = (&row.run, row.now_ms);

        if let Some(other) = other_activity_ms {
            if last_worker_sign_ms.is_none_or(|last| other > last) {
                last_worker_sign_ms = Some(other);
            }
        }

        let verdict = judge(
            run,
            now_ms,
            effects.now_ms() - started_at,
            timeout_ms,
            last_worker_sign_ms,
        );

        match verdict {
            Verdict::Wait => {
                if effects.now_ms() - last_said_at >= log_interval_ms {
                    last_said_at = effects.now_ms();
                    effects.say(
                        Level::Info,
                        &describe_wait(run, row.steps.as_ref(), now_ms),
                        true,
                    );
                }
                effects.sleep(poll_interval).await;
            }
            Verdict::Succeeded => {
                let took = format_duration(
                    run.finished_at_ms.unwrap_or(now_ms)
                        - run.started_at_ms.unwrap_or(run.created_at_ms),
                );
                effects.say(
                    Level::Info,
                    &format!("The backup taken before this upgrade succeeded in {took}: applying {what}."),
                    true,
                );
                break BackupOutcome::Taken;
            }
            Verdict::NotLicensed => {
                effects.say(
                    Level::Warn,
                    &format!("No backup was taken before {what} run: the Enterprise license does not include backups. Applying them without one."),
                    true,
                );
                break BackupOutcome::NotLicensed;
            }
            Verdict::NoWorker => {
                let withdrawn: i32 = sqlx::query_scalar(WITHDRAW_RUN)
                    .bind(id)
                    .fetch_one(pool)
                    .await
                    .map_err(said)?;
                if withdrawn == 0 {
                    // A worker took it meanwhile.
                    continue;
                }
                let ago = format_duration(now_ms - run.created_at_ms);
                effects.say(
                    Level::Warn,
                    &format!("No backup was taken before {what} run: no OneUptime worker took the backup queued {ago} ago, so the release that ran before this one is not running. On Docker Compose, npm run update and npm run upgrade take it before they replace the app. Applying the migrations without it."),
                    true,
                );
                break BackupOutcome::NoWorker;
            }
            Verdict::TimedOut => {
                let asked: Result<i32, sqlx::Error> = sqlx::query_scalar(CANCEL_RUN)
                    .bind(id)
                    .fetch_one(pool)
                    .await;
                if let Err(error) = asked {
                    effects.say(
                        Level::Warn,
                        &format!("Could not ask for the backup taken before this upgrade ({id}) to be cancelled."),
                        false,
                    );
                    effects.say(Level::Debug, &said(error), false);
                }
                return Err(describe_refusal(
                    verdict,
                    None,
                    round_minutes(options.timeout),
                ));
            }
            Verdict::Failed | Verdict::Cancelled | Verdict::Stopped => {
                return Err(describe_refusal(
                    verdict,
                    run.error.as_deref(),
                    round_minutes(options.timeout),
                ));
            }
        }
    };

    if let Some(recorder) = recorder {
        recorder.migrations_ended().await;
    }
    Ok(BackupTaken {
        outcome,
        backup_run_id: Some(id.to_string()),
    })
}

/// How the wait goes, every 30 seconds (`describeWait`).
fn describe_wait(run: &PreUpgradeBackupRun, steps: Option<&Value>, now_ms: i64) -> String {
    if run.status == run_status::QUEUED {
        return format!(
            "Still waiting for a worker to take the backup queued before this upgrade, {} so far.",
            format_duration(now_ms - run.created_at_ms)
        );
    }

    let progress = describe_progress(steps);
    let progress = if progress.is_empty() {
        String::new()
    } else {
        format!(": {progress}")
    };
    format!(
        "Still backing up before this upgrade{progress}, {} so far.",
        format_duration(now_ms - run.started_at_ms.unwrap_or(run.created_at_ms))
    )
}

/// The step a schema migration run takes in its turn, once it found
/// migrations pending and before it applies the first
/// ([`ou_db_pg::BeforeApplying`]): this backup, after which the run is on the
/// schema again.
pub fn before_applying<'a>(
    pool: &'a PgPool,
    options: &'a BackupOptions,
    effects: &'a dyn WaitEffects,
    recorder: Option<&'a RunRecorder>,
) -> impl Fn(Vec<String>) -> SendFuture<'a, Result<(), String>> + Send + Sync + 'a {
    move |pending: Vec<String>| {
        Box::pin(async move {
            take_before_migrating(pool, &pending, options, effects, recorder).await?;
            if let Some(recorder) = recorder {
                recorder.enter_phase(RunPhase::PostgresSchema).await;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{migrated, TestResult};
    use ou_db_pg::{run_schema_migrations_then, Baseline, MigrationOptions, PgError, SqlMigration};
    use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
    use std::sync::{Mutex, MutexGuard, PoisonError};

    const SECOND: i64 = 1000;
    const MINUTE: i64 = 60 * SECOND;
    const HOUR: Duration = Duration::from_secs(60 * 60);

    /// `Date.parse("2026-12-06T02:00:00.000Z")`, the moment Node's tests
    /// judge at.
    const NOW: i64 = 1_796_522_400_000;

    /// The newest migration a backup's manifest names, in Node's tests.
    const NEWEST: &str = "AddCustomDomainCertificateNotice1809330010000";

    /// Migrations an upgrade has pending.
    const FOO: &str = "AddFoo1809273000000";
    const BAR: &str = "AddBar1809273010000";

    /// The scheduler's license refusal, as a worker may space it.
    const SPACED_LICENSE_REFUSAL: &str = " \u{a0}Backups need an Enterprise license that includes backups. Restoring and deleting backups still work.\n";

    /// What every refusal says after its reason.
    const WAY_PAST: &str = " The Admin Dashboard's Settings > Backups shows the run. Fix what stopped it and upgrade again, or set SKIP_PRE_UPGRADE_BACKUP=true for this one upgrade to migrate without that backup.";

    fn run(status: &str) -> PreUpgradeBackupRun {
        PreUpgradeBackupRun {
            status: status.to_string(),
            error: None,
            created_at_ms: NOW,
            started_at_ms: None,
            heartbeat_at_ms: None,
            finished_at_ms: None,
            last_migration: None,
        }
    }

    fn judged(candidate: &PreUpgradeBackupRun, waited_ms: i64, last_sign: Option<i64>) -> Verdict {
        judge(candidate, NOW, waited_ms, 60 * MINUTE, last_sign)
    }

    #[test]
    fn a_backup_that_succeeded_lately_of_the_database_as_it_is_covers_it() {
        let succeeded = PreUpgradeBackupRun {
            finished_at_ms: Some(NOW - 30 * MINUTE),
            last_migration: Some(NEWEST.to_string()),
            ..run(run_status::SUCCEEDED)
        };
        assert!(is_covering(&succeeded, Some(NEWEST), NOW));
        // Not once a migration ran since it.
        assert!(!is_covering(&succeeded, Some("AddFoo1809340000000"), NOW));
        // Not once it is older than the hours an update takes.
        let finished = NOW - 30 * MINUTE;
        assert!(is_covering(
            &succeeded,
            Some(NEWEST),
            finished + PRE_UPGRADE_BACKUP_COVERS_FOR_MS
        ));
        assert!(!is_covering(
            &succeeded,
            Some(NEWEST),
            NOW + PRE_UPGRADE_BACKUP_COVERS_FOR_MS
        ));
        // Not one that failed, nor one with no end.
        let failed = PreUpgradeBackupRun {
            status: run_status::FAILED.to_string(),
            ..succeeded.clone()
        };
        assert!(!is_covering(&failed, Some(NEWEST), NOW));
        let unended = PreUpgradeBackupRun {
            finished_at_ms: None,
            ..succeeded.clone()
        };
        assert!(!is_covering(&unended, Some(NEWEST), NOW));
        // Nor any when the database's migrations cannot be read.
        let unread = PreUpgradeBackupRun {
            last_migration: None,
            ..succeeded.clone()
        };
        assert!(!is_covering(&unread, None, NOW));
        let blank = PreUpgradeBackupRun {
            last_migration: Some(String::new()),
            ..succeeded
        };
        assert!(!is_covering(&blank, Some(""), NOW));
    }

    #[test]
    fn nor_once_this_release_applied_a_migration_of_its_own_since_it_started() {
        let succeeded = PreUpgradeBackupRun {
            created_at_ms: NOW - 20 * MINUTE,
            started_at_ms: Some(NOW - 19 * MINUTE),
            finished_at_ms: Some(NOW - 12 * MINUTE),
            last_migration: Some(NEWEST.to_string()),
            ..run(run_status::SUCCEEDED)
        };
        let started = NOW - 19 * MINUTE;
        assert!(covers_this_release(&succeeded, Some(NEWEST), None, NOW));
        assert!(covers_this_release(
            &succeeded,
            Some(NEWEST),
            Some(started - 1),
            NOW
        ));
        assert!(!covers_this_release(
            &succeeded,
            Some(NEWEST),
            Some(started),
            NOW
        ));
        assert!(!covers_this_release(
            &succeeded,
            Some(NEWEST),
            Some(NOW - 15 * MINUTE),
            NOW
        ));
        // One with no start counts from when it was queued.
        let unstarted = PreUpgradeBackupRun {
            started_at_ms: None,
            ..succeeded.clone()
        };
        let queued = NOW - 20 * MINUTE;
        assert!(covers_this_release(
            &unstarted,
            Some(NEWEST),
            Some(queued - 1),
            NOW
        ));
        assert!(!covers_this_release(
            &unstarted,
            Some(NEWEST),
            Some(queued),
            NOW
        ));
        // And what Node's check refuses, it refuses.
        assert!(!covers_this_release(
            &succeeded,
            Some("AddFoo1809340000000"),
            None,
            NOW
        ));
    }

    #[test]
    fn a_queued_run_and_a_running_one_whose_worker_answers_are_waited_for() {
        assert!(is_under_way(&run(run_status::QUEUED), NOW));
        let answering = PreUpgradeBackupRun {
            heartbeat_at_ms: Some(NOW - MINUTE),
            ..run(run_status::RUNNING)
        };
        assert!(is_under_way(&answering, NOW));
        // A running one whose worker stopped, and one that ended, are not.
        let stopped = PreUpgradeBackupRun {
            heartbeat_at_ms: Some(NOW - PRE_UPGRADE_BACKUP_STOPPED_AFTER_MS - 1),
            ..run(run_status::RUNNING)
        };
        assert!(!is_under_way(&stopped, NOW));
        assert!(!is_under_way(&run(run_status::FAILED), NOW));
        // With no heartbeat, from when it started, else when it was queued.
        let started = PreUpgradeBackupRun {
            created_at_ms: NOW - 10 * MINUTE,
            started_at_ms: Some(NOW - MINUTE),
            ..run(run_status::RUNNING)
        };
        assert!(is_under_way(&started, NOW));
        let unstarted = PreUpgradeBackupRun {
            created_at_ms: NOW - 10 * MINUTE,
            ..run(run_status::RUNNING)
        };
        assert!(!is_under_way(&unstarted, NOW));
    }

    #[test]
    fn a_run_that_ended_says_how() {
        assert_eq!(
            judged(&run(run_status::SUCCEEDED), 0, None),
            Verdict::Succeeded
        );
        let failed = PreUpgradeBackupRun {
            error: Some("Disk full.".to_string()),
            ..run(run_status::FAILED)
        };
        assert_eq!(judged(&failed, 0, None), Verdict::Failed);
        assert_eq!(judged(&run(run_status::FAILED), 0, None), Verdict::Failed);
        assert_eq!(
            judged(&run(run_status::CANCELLED), 0, None),
            Verdict::Cancelled
        );
        // One the license refused lets the migrations through.
        for error in [BACKUP_LICENSE_REQUIRED_MESSAGE, SPACED_LICENSE_REFUSAL] {
            let refused = PreUpgradeBackupRun {
                error: Some(error.to_string()),
                ..run(run_status::FAILED)
            };
            assert_eq!(judged(&refused, 0, None), Verdict::NotLicensed);
        }
    }

    #[test]
    fn a_queued_run_is_waited_for_until_nothing_took_it_for_three_minutes() {
        let queued = |ago: i64| PreUpgradeBackupRun {
            created_at_ms: NOW - ago,
            ..run(run_status::QUEUED)
        };
        let unclaimed = PRE_UPGRADE_BACKUP_UNCLAIMED_AFTER_MS;
        assert_eq!(judged(&queued(unclaimed - 1), 0, None), Verdict::Wait);
        assert_eq!(judged(&queued(unclaimed), 0, None), Verdict::NoWorker);
        // A worker seen at work on another run since keeps it waiting.
        assert_eq!(
            judged(&queued(20 * MINUTE), 0, Some(NOW - MINUTE)),
            Verdict::Wait
        );
        assert_eq!(
            judged(&queued(20 * MINUTE), 0, Some(NOW - 4 * MINUTE)),
            Verdict::NoWorker
        );
        // A sign from before it was queued counts for nothing.
        assert_eq!(
            judged(&queued(4 * MINUTE), 0, Some(NOW - 20 * MINUTE)),
            Verdict::NoWorker
        );
    }

    #[test]
    fn a_running_one_is_waited_for_while_its_worker_answers() {
        let beating = |ago: i64| PreUpgradeBackupRun {
            started_at_ms: Some(NOW - 30 * MINUTE),
            heartbeat_at_ms: Some(NOW - ago),
            ..run(run_status::RUNNING)
        };
        assert_eq!(judged(&beating(15 * SECOND), 0, None), Verdict::Wait);
        assert_eq!(
            judged(&beating(PRE_UPGRADE_BACKUP_STOPPED_AFTER_MS), 0, None),
            Verdict::Wait
        );
        assert_eq!(judged(&beating(6 * MINUTE), 0, None), Verdict::Stopped);
    }

    #[test]
    fn the_wait_is_bounded_but_a_run_that_ended_meanwhile_still_counts() {
        let running = PreUpgradeBackupRun {
            heartbeat_at_ms: Some(NOW),
            ..run(run_status::RUNNING)
        };
        assert_eq!(judged(&running, 60 * MINUTE - 1, None), Verdict::Wait);
        assert_eq!(judged(&running, 60 * MINUTE, None), Verdict::TimedOut);
        assert_eq!(
            judged(&run(run_status::QUEUED), 60 * MINUTE, None),
            Verdict::TimedOut
        );
        assert_eq!(
            judged(&run(run_status::SUCCEEDED), 60 * MINUTE, None),
            Verdict::Succeeded
        );
        // A status a newer release writes is waited for.
        assert_eq!(judged(&run("verifying"), 0, None), Verdict::Wait);
    }

    #[test]
    fn a_refusal_names_the_backups_own_error_where_to_see_it_and_the_way_past_it() {
        // Pinned with Node's describePreUpgradeBackupRefusal.
        let cases = [
            (Verdict::Failed, Some("Could not reach the destination: getaddrinfo ENOTFOUND minio."), 60, "it failed: Could not reach the destination: getaddrinfo ENOTFOUND minio."),
            (Verdict::Failed, Some("Disk full."), 60, "it failed: Disk full."),
            (Verdict::Cancelled, Some("  Cancelled by a master admin..  "), 60, "it was cancelled: Cancelled by a master admin.."),
            (Verdict::Stopped, Some(" \n "), 60, "the worker taking it stopped answering."),
            (Verdict::Stopped, None, 60, "the worker taking it stopped answering."),
            (Verdict::TimedOut, None, 2, "it did not finish within 2\u{a0}minutes (DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES)."),
        ];
        for (verdict, error, minutes, reason) in cases {
            assert_eq!(
                describe_refusal(verdict, error, minutes),
                format!("No migration ran: the backup an upgrade takes before its migrations did not succeed, as {reason}{WAY_PAST}")
            );
        }
    }

    #[test]
    fn a_span_of_time_reads_as_nodes_log_says_it() {
        // Pinned with Node's formatPreUpgradeBackupDuration.
        let cases = [
            (-1500, "0 s"),
            (-1, "0 s"),
            (0, "0 s"),
            (499, "0 s"),
            (500, "1 s"),
            (1499, "1 s"),
            (1500, "2 s"),
            (59_499, "59 s"),
            (59_500, "1 min"),
            (60_000, "1 min"),
            (90_000, "1 min 30 s"),
            (539_499, "8 min 59 s"),
            (539_500, "9 min"),
            (599_000, "9 min 59 s"),
            (599_500, "10 min"),
            (600_000, "10 min"),
            (605_000, "10 min"),
            (3_599_499, "59 min"),
            (3_599_500, "1 h 0 min"),
            (3_600_000, "1 h 0 min"),
            (7_500_000, "2 h 5 min"),
            (86_400_000, "24 h 0 min"),
        ];
        for (ms, said) in cases {
            assert_eq!(format_duration(ms), said, "{ms}");
        }
    }

    #[test]
    fn progress_names_the_running_step_and_how_much_of_it_is_done() {
        // Pinned with Node's describeBackupProgress, ties and all: JavaScript
        // rounds a tie up, where Rust's formatting rounds it to even.
        let g = 1_073_741_824.0_f64;
        let m = 1_048_576.0_f64;
        let postgres = |done: Value, total: Value| json!([{"key": "back-up-postgres", "status": "running", "progress": {"doneBytes": done, "totalBytes": total}}]);
        let cases = [
            (
                json!([
                    {"key": "check-destination", "status": "succeeded"},
                    {"key": "back-up-postgres", "status": "running", "progress": {"doneBytes": 3.0 * g, "totalBytes": 12.0 * g}}
                ]),
                "backing up PostgreSQL, 3.0 GB of 12.0 GB",
            ),
            (
                postgres(json!(512.0 * m), json!(2.0 * g)),
                "backing up PostgreSQL, 512 MB of 2.0 GB",
            ),
            (
                postgres(json!(1.25 * g), json!(2.75 * g)),
                "backing up PostgreSQL, 1.3 GB of 2.8 GB",
            ),
            (
                postgres(json!(2.5 * m), json!(1023.5 * m)),
                "backing up PostgreSQL, 3 MB of 1024 MB",
            ),
            (
                postgres(json!(1_073_741_823), json!(1_073_741_824)),
                "backing up PostgreSQL, 1024 MB of 1.0 GB",
            ),
            (
                postgres(json!(1_127_428_915), json!(1_181_116_006)),
                "backing up PostgreSQL, 1.0 GB of 1.1 GB",
            ),
            (
                postgres(json!(0), json!(5e-324)),
                "backing up PostgreSQL, 0 MB of 0 MB",
            ),
            (
                postgres(json!(1e25), json!(1e40)),
                "backing up PostgreSQL, 9313225746154786.0 GB of 9.313225746154785e+30 GB",
            ),
            (
                postgres(json!(1e21 * g), json!(1e21 * g - 1e6 * g)),
                "backing up PostgreSQL, 1e+21 GB of 999999999999998951424.0 GB",
            ),
            (postgres(json!(5), json!(0)), "backing up PostgreSQL"),
            (postgres(json!(-1), json!(5.0 * g)), "backing up PostgreSQL"),
            (
                postgres(json!("5"), json!(5.0 * g)),
                "backing up PostgreSQL",
            ),
            (
                json!([{"key": "back-up-postgres", "status": "running", "progress": [1, 2]}]),
                "backing up PostgreSQL",
            ),
            (
                json!([{"key": "verify-backup", "status": "running"}]),
                "checking the backup",
            ),
            (
                json!([{"key": "check-destination", "status": "running"}]),
                "checking the destination",
            ),
            (
                json!([{"key": "delete-old-backups", "status": "running"}]),
                "deleting the backups older than the retention",
            ),
            (
                json!([{"key": "restore-postgres", "status": "running", "progress": {"doneBytes": g, "totalBytes": 3.0 * g}}]),
                "restore-postgres, 1.0 GB of 3.0 GB",
            ),
            // What is not a step of this release is left out.
            (
                json!([
                    null,
                    7,
                    [],
                    {"key": "upload-elsewhere", "status": "running"},
                    {"key": "back-up-clickhouse", "status": "verifying"},
                    {"key": "back-up-clickhouse", "status": "running", "progress": {"doneFiles": 3, "totalFiles": 9}}
                ]),
                "backing up ClickHouse",
            ),
            (json!({"key": "back-up-postgres", "status": "running"}), ""),
            (
                json!([{"key": "back-up-postgres", "status": "succeeded"}]),
                "",
            ),
            (Value::Null, ""),
        ];
        for (steps, said) in cases {
            assert_eq!(describe_progress(Some(&steps)), said, "{steps}");
        }
        assert_eq!(describe_progress(None), "");
    }

    #[test]
    fn the_settings_are_read_as_node_reads_them() {
        // Pinned with Node's parseIntEnvVar and parseBooleanEnvVar.
        let invalid = |raw: &str, reason: &str| {
            format!("Invalid environment variable DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES=\"{raw}\" ({reason}). Falling back to default 60.")
        };
        let minutes = [
            (None, 60, None),
            (Some(""), 60, None),
            (Some("   "), 60, None),
            (Some("90"), 90, None),
            (Some(" 90 "), 90, None),
            (Some("\u{a0}12\u{a0}"), 12, None),
            (Some("007"), 7, None),
            (Some("1"), 1, None),
            (Some("9007199254740991"), 9_007_199_254_740_991, None),
            (Some("0"), 60, Some("must be at least 1")),
            (Some("-0"), 60, Some("must be at least 1")),
            (Some("-5"), 60, Some("must be at least 1")),
            (Some("abc"), 60, Some("expected an integer >= 1")),
            (Some("1.5"), 60, Some("expected an integer >= 1")),
            (Some("+5"), 60, Some("expected an integer >= 1")),
            (Some("-"), 60, Some("expected an integer >= 1")),
            (Some("1e3"), 60, Some("expected an integer >= 1")),
            (
                Some("9007199254740992"),
                60,
                Some("integer is out of safe range"),
            ),
            (
                Some("99999999999999999999"),
                60,
                Some("integer is out of safe range"),
            ),
        ];
        for (raw, expected, reason) in minutes {
            let env = raw.map_or_else(EnvSource::default, |raw| {
                EnvSource::from_pairs([(PRE_UPGRADE_BACKUP_TIMEOUT_SETTING, raw)])
            });
            let mut warnings = Vec::new();
            let settings = PreUpgradeBackupSettings::from_env(&env, &mut warnings);
            assert_eq!(settings.timeout_minutes, expected, "{raw:?}");
            assert!(!settings.is_skipped);
            let said: Vec<(String, String)> =
                warnings.into_iter().map(|w| (w.key, w.message)).collect();
            let expected_warnings: Vec<(String, String)> = raw
                .zip(reason)
                .map(|(raw, reason)| {
                    (
                        PRE_UPGRADE_BACKUP_TIMEOUT_SETTING.to_string(),
                        invalid(raw, reason),
                    )
                })
                .into_iter()
                .collect();
            assert_eq!(said, expected_warnings, "{raw:?}");
        }

        let switches = [
            (None, false, false),
            (Some(""), false, false),
            (Some("true"), true, false),
            (Some(" TRUE "), true, false),
            (Some("false"), false, false),
            (Some("yes"), false, true),
            (Some("1"), false, true),
        ];
        for (raw, expected, warns) in switches {
            let env = raw.map_or_else(EnvSource::default, |raw| {
                EnvSource::from_pairs([(SKIP_PRE_UPGRADE_BACKUP_SETTING, raw)])
            });
            let mut warnings = Vec::new();
            let settings = PreUpgradeBackupSettings::from_env(&env, &mut warnings);
            assert_eq!(settings.is_skipped, expected, "{raw:?}");
            assert_eq!(settings.timeout_minutes, 60);
            let said: Vec<String> = warnings.into_iter().map(|w| w.message).collect();
            let expected_warnings: Vec<String> = raw
                .filter(|_| warns)
                .map(|raw| format!("Invalid environment variable SKIP_PRE_UPGRADE_BACKUP=\"{raw}\" (expected true or false). Falling back to default false. Set SKIP_PRE_UPGRADE_BACKUP=true or SKIP_PRE_UPGRADE_BACKUP=false."))
                .into_iter()
                .collect();
            assert_eq!(said, expected_warnings, "{raw:?}");
        }
    }

    #[test]
    fn the_wait_is_bounded_by_the_minutes_set_at_least_one() {
        let settings = |timeout_minutes| PreUpgradeBackupSettings {
            is_skipped: false,
            timeout_minutes,
        };
        assert_eq!(settings(90).timeout(), Duration::from_secs(90 * 60));
        assert_eq!(settings(0).timeout(), Duration::from_secs(60));
        assert_eq!(settings(-5).timeout(), Duration::from_secs(60));
        assert_eq!(
            BackupOptions::new(&settings(90), "11.2.0"),
            BackupOptions {
                is_skipped: false,
                timeout: Duration::from_secs(90 * 60),
                poll_interval: Duration::from_secs(5),
                log_interval: Duration::from_secs(30),
                read_failure_tolerance: Duration::from_secs(60),
                app_version: "11.2.0".to_string(),
                host_name: crate::host_name(),
            }
        );
    }

    #[test]
    fn the_outcomes_are_named_as_node_names_them() {
        let outcomes = [
            BackupOutcome::NotSetUp,
            BackupOutcome::Off,
            BackupOutcome::Skipped,
            BackupOutcome::AlreadyTaken,
            BackupOutcome::Taken,
            BackupOutcome::NotLicensed,
            BackupOutcome::NoWorker,
        ];
        assert_eq!(
            outcomes.map(BackupOutcome::as_str),
            [
                "not-set-up",
                "off",
                "skipped",
                "already-taken",
                "taken",
                "not-licensed",
                "no-worker"
            ]
        );
    }

    #[tokio::test]
    async fn the_process_clock_sleeps_and_says_each_kind_of_line() -> TestResult {
        ou_testkit::trace_everything();
        let effects = SystemEffects::default();
        let before = effects.now_ms();
        tokio::time::timeout(
            Duration::from_secs(10),
            effects.sleep(Duration::from_millis(5)),
        )
        .await?;
        assert!(effects.now_ms() >= before + 5);
        for level in [Level::Info, Level::Warn, Level::Debug] {
            for notice in [true, false] {
                effects.say(level, "A line the test says.", notice);
            }
        }
        Ok(())
    }

    // The wait, on a real database, with the release that runs meanwhile
    // played by the test.

    /// What the worker of the release that runs meanwhile does at its `n`th
    /// look: once each time the wait sleeps.
    type Worker<'a> =
        Box<dyn Fn(u32) -> SendFuture<'a, Result<(), sqlx::Error>> + Send + Sync + 'a>;

    fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A wait's clock and log, on which time passes only as it sleeps: for
    /// the runs too, whose times move back by as much, after which the
    /// worker looks.
    struct Fake<'a> {
        pool: &'a PgPool,
        worker: Worker<'a>,
        now: AtomicI64,
        looks: AtomicU32,
        sleeps: Mutex<Vec<i64>>,
        said: Mutex<Vec<(Level, String, bool)>>,
        failures: Mutex<Vec<String>>,
    }

    impl<'a> Fake<'a> {
        fn new(pool: &'a PgPool, worker: Worker<'a>) -> Self {
            Self {
                pool,
                worker,
                now: AtomicI64::new(0),
                looks: AtomicU32::new(0),
                sleeps: Mutex::new(Vec::new()),
                said: Mutex::new(Vec::new()),
                failures: Mutex::new(Vec::new()),
            }
        }

        fn lines(&self, level: Level) -> Vec<String> {
            lock(&self.said)
                .iter()
                .filter(|(said_at, _, _)| *said_at == level)
                .map(|(_, line, _)| line.clone())
                .collect()
        }

        fn said(&self) -> Vec<(Level, String, bool)> {
            lock(&self.said).clone()
        }

        fn sleeps(&self) -> Vec<i64> {
            lock(&self.sleeps).clone()
        }

        fn looks(&self) -> u32 {
            self.looks.load(Ordering::SeqCst)
        }

        /// What the test's own statements could not do: none, or the test
        /// shows nothing.
        fn failures(&self) -> Vec<String> {
            lock(&self.failures).clone()
        }

        async fn pass(&self, ms: i64, look: u32) -> Result<(), sqlx::Error> {
            age(self.pool, ms).await?;
            (self.worker)(look).await
        }
    }

    impl WaitEffects for Fake<'_> {
        fn now_ms(&self) -> i64 {
            self.now.load(Ordering::SeqCst)
        }

        fn sleep(&self, duration: Duration) -> SendFuture<'_, ()> {
            Box::pin(async move {
                let ms = millis(duration);
                self.now.fetch_add(ms, Ordering::SeqCst);
                lock(&self.sleeps).push(ms);
                let look = self.looks.fetch_add(1, Ordering::SeqCst) + 1;
                if let Err(err) = self.pass(ms, look).await {
                    lock(&self.failures).push(err.to_string());
                }
            })
        }

        fn say(&self, level: Level, line: &str, notice: bool) {
            lock(&self.said).push((level, line.to_string(), notice));
        }
    }

    /// `ms` pass for the runs: every time they hold moves back by as much.
    async fn age(pool: &PgPool, ms: i64) -> Result<(), sqlx::Error> {
        let back = format!("interval '{ms} milliseconds'");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"DO $$ BEGIN IF to_regclass('public."BackupRun"') IS NOT NULL THEN
                 UPDATE public."BackupRun" SET "createdAt" = "createdAt" - {back},
                   "startedAt" = "startedAt" - {back}, "heartbeatAt" = "heartbeatAt" - {back},
                   "finishedAt" = "finishedAt" - {back};
               END IF; END $$"#
        )))
        .execute(pool)
        .await?;
        Ok(())
    }

    /// The run the worker is on: the newest before-upgrade run queued or running.
    const OURS: &str = r#"(SELECT _id FROM "BackupRun" WHERE trigger = 'before-upgrade' AND status IN ('queued', 'running') ORDER BY "createdAt" DESC LIMIT 1)"#;

    /// What a worker backing up PostgreSQL says of it.
    const BACKING_UP: &str = r#"[{"key": "back-up-postgres", "status": "running", "progress": {"doneBytes": 536870912, "totalBytes": 2147483648}}]"#;

    /// The worker takes the run, saying what it is at (`steps`).
    async fn claim(pool: &PgPool, steps: Option<&str>) -> Result<(), sqlx::Error> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "BackupRun" SET status = 'running', "startedAt" = now(), "heartbeatAt" = now(), steps = $1::jsonb
                WHERE status = 'queued' AND _id = {OURS}"#
        )))
        .bind(steps)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// The worker says it is still at work on the run.
    async fn beat(pool: &PgPool) -> Result<(), sqlx::Error> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "BackupRun" SET "heartbeatAt" = now() WHERE status = 'running' AND _id = {OURS}"#
        )))
        .execute(pool)
        .await?;
        Ok(())
    }

    /// The worker ends the run: `status`, with `error`, and the newest
    /// migration of the database it backed up (its manifest).
    async fn end(
        pool: &PgPool,
        status: &str,
        error: Option<&str>,
        last_migration: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "BackupRun" SET status = $1, error = $2, "finishedAt" = now(),
                 manifest = CASE WHEN $3::text IS NULL THEN NULL
                   ELSE jsonb_build_object('postgres', jsonb_build_object('lastMigration', $3::text)) END
                WHERE _id = {OURS}"#
        )))
        .bind(status)
        .bind(error)
        .bind(last_migration)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// The release that runs meanwhile, as the scheduler has it: it takes the
    /// run at its first look, backing up PostgreSQL and beating, and at look
    /// `finish_at` ends it.
    fn finishing<'a>(
        pool: &'a PgPool,
        finish_at: u32,
        status: &'static str,
        error: Option<&'static str>,
        last_migration: Option<String>,
    ) -> Worker<'a> {
        Box::new(move |look| {
            let last_migration = last_migration.clone();
            Box::pin(async move {
                claim(pool, Some(BACKING_UP)).await?;
                beat(pool).await?;
                if look >= finish_at {
                    end(pool, status, error, last_migration.as_deref()).await?;
                }
                Ok(())
            })
        })
    }

    /// No release runs meanwhile.
    fn idle<'a>() -> Worker<'a> {
        Box::new(|_| Box::pin(async { Ok(()) }))
    }

    async fn run_sql(pool: &PgPool, sql: &str) -> Result<(), sqlx::Error> {
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
        Ok(())
    }

    /// Backups set up, with scheduled ones on or off.
    async fn set_up(pool: &PgPool, is_enabled: bool) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"INSERT INTO "BackupSetting" (version, "destinationType", "isEnabled") VALUES (1, 'local', $1)"#,
        )
        .bind(is_enabled)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// The newest migration the database ran, as a backup's manifest names it.
    async fn newest(pool: &PgPool) -> Result<String, sqlx::Error> {
        sqlx::query_scalar(READ_NEWEST_MIGRATION)
            .fetch_one(pool)
            .await
    }

    /// A run an earlier process or the scheduler left: its times as how long
    /// ago (`"19 minutes"`), and the newest migration its manifest names.
    struct Past {
        trigger: &'static str,
        status: &'static str,
        created: &'static str,
        started: Option<&'static str>,
        heartbeat: Option<&'static str>,
        finished: Option<&'static str>,
        last_migration: Option<String>,
    }

    impl Past {
        fn new(trigger: &'static str, status: &'static str, created: &'static str) -> Self {
            Self {
                trigger,
                status,
                created,
                started: None,
                heartbeat: None,
                finished: None,
                last_migration: None,
            }
        }
    }

    async fn add_run(pool: &PgPool, past: Past) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            r#"INSERT INTO "BackupRun" (version, kind, trigger, status, "createdAt", "startedAt", "heartbeatAt", "finishedAt", manifest)
               VALUES (1, 'backup', $1, $2, now() - $3::text::interval, now() - $4::text::interval,
                 now() - $5::text::interval, now() - $6::text::interval,
                 CASE WHEN $7::text IS NULL THEN NULL
                   ELSE jsonb_build_object('postgres', jsonb_build_object('lastMigration', $7::text)) END)
               RETURNING _id"#,
        )
        .bind(past.trigger)
        .bind(past.status)
        .bind(past.created)
        .bind(past.started)
        .bind(past.heartbeat)
        .bind(past.finished)
        .bind(past.last_migration)
        .fetch_one(pool)
        .await
    }

    /// A run as the table lists it.
    #[derive(Debug)]
    struct Listed {
        id: Uuid,
        status: String,
        runner_state: Option<Value>,
        cancel_asked: bool,
    }

    /// The backups' runs, oldest first.
    async fn runs(pool: &PgPool) -> Result<Vec<Listed>, sqlx::Error> {
        sqlx::query(
            r#"SELECT _id, status, "runnerState", "cancelRequestedAt" IS NOT NULL AS asked
                 FROM "BackupRun" ORDER BY "createdAt""#,
        )
        .fetch_all(pool)
        .await?
        .iter()
        .map(|row| {
            Ok(Listed {
                id: row.try_get("_id")?,
                status: row.try_get("status")?,
                runner_state: row.try_get("runnerState")?,
                cancel_asked: row.try_get("asked")?,
            })
        })
        .collect()
    }

    /// The only run.
    async fn only_run(pool: &PgPool) -> Result<Listed, Box<dyn std::error::Error + Send + Sync>> {
        let mut listed = runs(pool).await?;
        match (listed.pop(), listed.is_empty()) {
            (Some(only), true) => Ok(only),
            _ => Err(format!("expected one run, found {}", listed.len() + 1).into()),
        }
    }

    fn options(timeout: Duration, is_skipped: bool) -> BackupOptions {
        BackupOptions {
            is_skipped,
            timeout,
            poll_interval: Duration::from_secs(5),
            log_interval: Duration::from_secs(30),
            read_failure_tolerance: Duration::from_secs(60),
            app_version: "11.2.0".to_string(),
            host_name: "ou-migrate-7".to_string(),
        }
    }

    fn pending(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_string()).collect()
    }

    fn taken(outcome: BackupOutcome, id: Option<Uuid>) -> BackupTaken {
        BackupTaken {
            outcome,
            backup_run_id: id.map(|id| id.to_string()),
        }
    }

    /// The line that says a backup was queued.
    fn queued_line(count: usize, id: Uuid, minutes: i64) -> String {
        format!("Backing up PostgreSQL before the {count} pending schema migration(s) run: queued backup {id}, which the running release's worker takes. The migrations wait for it, at most {minutes} minutes (DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES).")
    }

    #[tokio::test]
    async fn with_backups_set_up_the_migrations_wait_for_a_before_upgrade_backup_that_succeeds(
    ) -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        let fake = Fake::new(
            &pool,
            finishing(&pool, 9, run_status::SUCCEEDED, None, None),
        );

        let result = take_before_migrating(
            &pool,
            &pending(&[FOO, BAR]),
            &options(HOUR, false),
            &fake,
            None,
        )
        .await?;

        let ours = only_run(&pool).await?;
        assert_eq!(result, taken(BackupOutcome::Taken, Some(ours.id)));
        assert_eq!(ours.status, "succeeded");
        // Labelled with the upgrade it was taken before.
        assert_eq!(
            ours.runner_state,
            Some(json!({"beforeUpgrade": {
                "toVersion": "11.2.0",
                "pendingMigrationCount": 2,
                "firstPendingMigration": FOO,
                "requestedBy": "ou-migrate-7",
            }}))
        );
        // Read every 5 seconds until it was done.
        assert_eq!(fake.sleeps(), vec![5000; 9]);
        assert_eq!(
            fake.said(),
            vec![
                (Level::Info, queued_line(2, ours.id, 60), true),
                (Level::Info, "Still backing up before this upgrade: backing up PostgreSQL, 512 MB of 2.0 GB, 25 s so far.".to_string(), true),
                (Level::Info, "The backup taken before this upgrade succeeded in 40 s: applying the 2 pending schema migration(s).".to_string(), true),
            ]
        );
        assert_eq!(fake.failures(), Vec::<String>::new());
        Ok(())
    }

    #[tokio::test]
    async fn it_says_how_far_the_backup_is_every_30_seconds() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        let fake = Fake::new(
            &pool,
            finishing(&pool, 20, run_status::SUCCEEDED, None, None),
        );

        take_before_migrating(&pool, &pending(&[FOO]), &options(HOUR, false), &fake, None).await?;

        let still: Vec<String> = fake
            .lines(Level::Info)
            .into_iter()
            .filter(|line| line.starts_with("Still"))
            .collect();
        assert_eq!(
            still,
            [
                "Still backing up before this upgrade: backing up PostgreSQL, 512 MB of 2.0 GB, 25 s so far.",
                "Still backing up before this upgrade: backing up PostgreSQL, 512 MB of 2.0 GB, 55 s so far.",
                "Still backing up before this upgrade: backing up PostgreSQL, 512 MB of 2.0 GB, 1 min 25 s so far.",
            ]
        );
        assert_eq!(
            fake.lines(Level::Info).last().map(String::as_str),
            Some("The backup taken before this upgrade succeeded in 1 min 35 s: applying the 1 pending schema migration(s).")
        );
        assert_eq!(fake.failures(), Vec::<String>::new());
        Ok(())
    }

    #[tokio::test]
    async fn and_how_long_a_run_has_waited_for_a_worker_to_take_it() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        // Busy for half a minute; then ours.
        let later = finishing(&pool, 7, run_status::SUCCEEDED, None, None);
        let worker: Worker<'_> = Box::new(move |look| {
            if look < 7 {
                Box::pin(async { Ok(()) })
            } else {
                later(look)
            }
        });
        let fake = Fake::new(&pool, worker);

        let result =
            take_before_migrating(&pool, &pending(&[FOO]), &options(HOUR, false), &fake, None)
                .await?;

        assert_eq!(result.outcome, BackupOutcome::Taken);
        assert_eq!(
            fake.lines(Level::Info),
            [
                queued_line(1, only_run(&pool).await?.id, 60),
                "Still waiting for a worker to take the backup queued before this upgrade, 30 s so far.".to_string(),
                "The backup taken before this upgrade succeeded in 0 s: applying the 1 pending schema migration(s).".to_string(),
            ]
        );
        assert_eq!(fake.failures(), Vec::<String>::new());
        Ok(())
    }

    #[tokio::test]
    async fn a_backup_that_fails_stops_the_migrations_with_the_backups_own_error() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        let error = "Could not write to s3://backups/oneuptime/: Access Denied.";
        let fake = Fake::new(
            &pool,
            finishing(&pool, 3, run_status::FAILED, Some(error), None),
        );

        let refused =
            take_before_migrating(&pool, &pending(&[FOO]), &options(HOUR, false), &fake, None)
                .await;

        assert_eq!(
            refused,
            Err(format!("No migration ran: the backup an upgrade takes before its migrations did not succeed, as it failed: Could not write to s3://backups/oneuptime/: Access Denied.{WAY_PAST}"))
        );
        assert_eq!(fake.failures(), Vec::<String>::new());
        Ok(())
    }

    #[tokio::test]
    async fn one_cancelled_stops_them_too() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        let fake = Fake::new(
            &pool,
            finishing(
                &pool,
                1,
                run_status::CANCELLED,
                Some("Cancelled by a master admin."),
                None,
            ),
        );

        let refused =
            take_before_migrating(&pool, &pending(&[FOO]), &options(HOUR, false), &fake, None)
                .await;

        assert_eq!(
            refused,
            Err(format!("No migration ran: the backup an upgrade takes before its migrations did not succeed, as it was cancelled: Cancelled by a master admin.{WAY_PAST}"))
        );
        Ok(())
    }

    #[tokio::test]
    async fn with_nothing_pending_nothing_is_read_or_taken() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        let fake = Fake::new(&pool, idle());
        // Whatever it read would fail.
        pool.close().await;

        let result = take_before_migrating(&pool, &[], &options(HOUR, false), &fake, None).await?;

        assert_eq!(result, taken(BackupOutcome::NotSetUp, None));
        assert_eq!(fake.said(), Vec::new());
        Ok(())
    }

    #[tokio::test]
    async fn with_backups_not_set_up_or_their_tables_not_there_yet_nothing_is_taken() -> TestResult
    {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        let fake = Fake::new(&pool, idle());
        let (names, options) = (pending(&[FOO]), options(HOUR, false));
        let take = || take_before_migrating(&pool, &names, &options, &fake, None);
        let not_set_up = Ok(taken(BackupOutcome::NotSetUp, None));

        assert_eq!(take().await, not_set_up);
        // A setting that was deleted is none.
        set_up(&pool, true).await?;
        run_sql(&pool, r#"UPDATE "BackupSetting" SET "deletedAt" = now()"#).await?;
        assert_eq!(take().await, not_set_up);
        // Nor is anything taken while either table is missing.
        run_sql(&pool, r#"UPDATE "BackupSetting" SET "deletedAt" = NULL"#).await?;
        run_sql(
            &pool,
            r#"ALTER TABLE "BackupRun" RENAME TO "BackupRunLater""#,
        )
        .await?;
        assert_eq!(take().await, not_set_up);
        run_sql(
            &pool,
            r#"ALTER TABLE "BackupRunLater" RENAME TO "BackupRun""#,
        )
        .await?;
        run_sql(
            &pool,
            r#"ALTER TABLE "BackupSetting" RENAME TO "BackupSettingLater""#,
        )
        .await?;
        assert_eq!(take().await, not_set_up);

        assert!(runs(&pool).await?.is_empty());
        assert_eq!(fake.said(), Vec::new());
        Ok(())
    }

    #[tokio::test]
    async fn with_scheduled_backups_turned_off_nothing_is_taken_and_the_log_says_so() -> TestResult
    {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, false).await?;
        let fake = Fake::new(&pool, idle());

        let result =
            take_before_migrating(&pool, &pending(&[FOO]), &options(HOUR, false), &fake, None)
                .await?;

        assert_eq!(result, taken(BackupOutcome::Off, None));
        assert!(runs(&pool).await?.is_empty());
        assert_eq!(
            fake.said(),
            [(Level::Info, "Scheduled backups are off, so no backup is taken before the 1 pending schema migration(s) run. Take one with Back up now (Admin Dashboard > Settings > Backups) before an upgrade.".to_string(), true)]
        );
        Ok(())
    }

    #[tokio::test]
    async fn skip_pre_upgrade_backup_lets_the_migrations_through_without_one_saying_so(
    ) -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        let fake = Fake::new(&pool, idle());

        let result =
            take_before_migrating(&pool, &pending(&[FOO]), &options(HOUR, true), &fake, None)
                .await?;

        assert_eq!(result, taken(BackupOutcome::Skipped, None));
        assert!(runs(&pool).await?.is_empty());
        assert_eq!(
            fake.said(),
            [(Level::Warn, "SKIP_PRE_UPGRADE_BACKUP=true: no backup is taken before the 1 pending schema migration(s) run. Set it back to false once this upgrade is done.".to_string(), true)]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_backup_npm_run_update_had_taken_before_this_upgrade_covers_the_database(
    ) -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        let covering = add_run(
            &pool,
            Past {
                started: Some("19 minutes"),
                finished: Some("12 minutes"),
                last_migration: Some(newest(&pool).await?),
                ..Past::new("before-upgrade", run_status::SUCCEEDED, "20 minutes")
            },
        )
        .await?;
        let fake = Fake::new(&pool, idle());

        let result =
            take_before_migrating(&pool, &pending(&[FOO]), &options(HOUR, false), &fake, None)
                .await?;

        assert_eq!(result, taken(BackupOutcome::AlreadyTaken, Some(covering)));
        assert_eq!(runs(&pool).await?.len(), 1);
        assert_eq!(
            fake.said(),
            [(Level::Info, "The backup taken before this upgrade 12 min ago covers the database: applying the 1 pending schema migration(s).".to_string(), true)]
        );
        Ok(())
    }

    #[tokio::test]
    async fn one_taken_before_migrations_ran_since_or_too_long_ago_covers_nothing() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        add_run(
            &pool,
            Past {
                finished: Some("25 minutes"),
                last_migration: Some("AddBackupSettingRestoreDrill1809283010000".to_string()),
                ..Past::new("before-upgrade", run_status::SUCCEEDED, "30 minutes")
            },
        )
        .await?;
        add_run(
            &pool,
            Past {
                finished: Some("7 hours"),
                last_migration: Some(newest(&pool).await?),
                ..Past::new("before-upgrade", run_status::SUCCEEDED, "8 hours")
            },
        )
        .await?;
        let fake = Fake::new(
            &pool,
            finishing(&pool, 2, run_status::SUCCEEDED, None, None),
        );

        let result =
            take_before_migrating(&pool, &pending(&[FOO]), &options(HOUR, false), &fake, None)
                .await?;

        assert_eq!(result.outcome, BackupOutcome::Taken);
        assert_eq!(runs(&pool).await?.len(), 3);
        Ok(())
    }

    #[tokio::test]
    async fn nor_one_taken_before_this_release_applied_a_migration_of_its_own() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        let newest = newest(&pool).await?;
        let first = add_run(
            &pool,
            Past {
                started: Some("19 minutes"),
                finished: Some("12 minutes"),
                last_migration: Some(newest.clone()),
                ..Past::new("before-upgrade", run_status::SUCCEEDED, "20 minutes")
            },
        )
        .await?;
        run_sql(
            &pool,
            r#"INSERT INTO public.ou_schema_migrations (name, "timestamp", "appliedAt")
               VALUES ('AddOuTestOwn1900000000001', 1900000000001, now() - interval '30 minutes')"#,
        )
        .await?;
        let fake = Fake::new(
            &pool,
            finishing(&pool, 2, run_status::SUCCEEDED, None, Some(newest)),
        );
        let (names, options) = (pending(&[FOO]), options(HOUR, false));
        let take = || take_before_migrating(&pool, &names, &options, &fake, None);

        // One applied before the backup started is in it.
        assert_eq!(
            take().await?,
            taken(BackupOutcome::AlreadyTaken, Some(first))
        );
        // One applied after it started may not be: another is taken.
        run_sql(
            &pool,
            r#"UPDATE public.ou_schema_migrations SET "appliedAt" = now() - interval '15 minutes'"#,
        )
        .await?;
        let second = take().await?;
        assert_eq!(second.outcome, BackupOutcome::Taken);
        assert_eq!(runs(&pool).await?.len(), 2);
        // Without the table of this release's migrations, none was applied.
        run_sql(&pool, "DROP TABLE public.ou_schema_migrations").await?;
        assert_eq!(
            take().await?,
            BackupTaken {
                outcome: BackupOutcome::AlreadyTaken,
                ..second
            }
        );
        assert_eq!(fake.failures(), Vec::<String>::new());
        Ok(())
    }

    #[tokio::test]
    async fn without_the_migrations_a_backup_names_no_backup_covers_the_database() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        add_run(
            &pool,
            Past {
                started: Some("19 minutes"),
                finished: Some("12 minutes"),
                last_migration: Some(newest(&pool).await?),
                ..Past::new("before-upgrade", run_status::SUCCEEDED, "20 minutes")
            },
        )
        .await?;
        run_sql(
            &pool,
            "ALTER TABLE public.migrations RENAME TO migrations_later",
        )
        .await?;
        let fake = Fake::new(
            &pool,
            finishing(&pool, 1, run_status::SUCCEEDED, None, None),
        );

        let result =
            take_before_migrating(&pool, &pending(&[FOO]), &options(HOUR, false), &fake, None)
                .await?;

        assert_eq!(result.outcome, BackupOutcome::Taken);
        assert_eq!(runs(&pool).await?.len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn one_already_queued_is_waited_for_never_queued_twice() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        let queued = add_run(
            &pool,
            Past::new("before-upgrade", run_status::QUEUED, "30 seconds"),
        )
        .await?;
        let fake = Fake::new(
            &pool,
            finishing(&pool, 4, run_status::SUCCEEDED, None, None),
        );

        let result =
            take_before_migrating(&pool, &pending(&[FOO]), &options(HOUR, false), &fake, None)
                .await?;

        assert_eq!(result, taken(BackupOutcome::Taken, Some(queued)));
        assert_eq!(runs(&pool).await?.len(), 1);
        assert_eq!(
            fake.lines(Level::Info).first(),
            Some(&format!("Waiting for the backup queued before this upgrade ({queued}) to finish before the 1 pending schema migration(s) run."))
        );
        Ok(())
    }

    #[tokio::test]
    async fn one_whose_worker_stopped_is_not_waited_for_another_is_queued() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        let stopped = add_run(
            &pool,
            Past {
                started: Some("39 minutes"),
                heartbeat: Some("20 minutes"),
                ..Past::new("before-upgrade", run_status::RUNNING, "40 minutes")
            },
        )
        .await?;
        let fake = Fake::new(
            &pool,
            finishing(&pool, 2, run_status::SUCCEEDED, None, None),
        );

        let result =
            take_before_migrating(&pool, &pending(&[FOO]), &options(HOUR, false), &fake, None)
                .await?;

        assert_eq!(result.outcome, BackupOutcome::Taken);
        assert_ne!(result.backup_run_id, Some(stopped.to_string()));
        assert_eq!(runs(&pool).await?.len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn a_license_that_does_not_include_backups_lets_the_migrations_through_without_one(
    ) -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        let fake = Fake::new(
            &pool,
            finishing(
                &pool,
                1,
                run_status::FAILED,
                Some(SPACED_LICENSE_REFUSAL),
                None,
            ),
        );

        let result =
            take_before_migrating(&pool, &pending(&[FOO]), &options(HOUR, false), &fake, None)
                .await?;

        assert_eq!(
            result,
            taken(BackupOutcome::NotLicensed, Some(only_run(&pool).await?.id))
        );
        assert_eq!(
            fake.lines(Level::Warn),
            ["No backup was taken before the 1 pending schema migration(s) run: the Enterprise license does not include backups. Applying them without one."]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_run_nothing_takes_for_three_minutes_is_withdrawn_and_the_migrations_go_on(
    ) -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        let fake = Fake::new(&pool, idle());

        let result =
            take_before_migrating(&pool, &pending(&[FOO]), &options(HOUR, false), &fake, None)
                .await?;

        assert_eq!(result.outcome, BackupOutcome::NoWorker);
        // Withdrawn: nothing at the destination, nothing in the list.
        assert!(runs(&pool).await?.is_empty());
        assert_eq!(fake.sleeps().iter().sum::<i64>(), 3 * MINUTE);
        let waiting = |so_far: &str| {
            format!("Still waiting for a worker to take the backup queued before this upgrade, {so_far} so far.")
        };
        assert_eq!(
            fake.lines(Level::Info).get(1..),
            Some(
                &[
                    waiting("30 s"),
                    waiting("1 min"),
                    waiting("1 min 30 s"),
                    waiting("2 min"),
                    waiting("2 min 30 s")
                ][..]
            )
        );
        assert_eq!(
            fake.lines(Level::Warn),
            ["No backup was taken before the 1 pending schema migration(s) run: no OneUptime worker took the backup queued 3 min ago, so the release that ran before this one is not running. On Docker Compose, npm run update and npm run upgrade take it before they replace the app. Applying the migrations without it."]
        );
        assert_eq!(fake.failures(), Vec::<String>::new());
        Ok(())
    }

    #[tokio::test]
    async fn one_a_worker_takes_as_it_is_withdrawn_is_waited_for() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        // The worker takes the run in the moment the wait withdraws it.
        run_sql(
            &pool,
            r#"CREATE FUNCTION ou_test_take_instead() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN
                 UPDATE "BackupRun" SET status = 'running', "startedAt" = now(), "heartbeatAt" = now() WHERE _id = OLD._id;
                 RETURN NULL;
               END $$"#,
        )
        .await?;
        run_sql(
            &pool,
            r#"CREATE TRIGGER ou_test_take_instead BEFORE DELETE ON "BackupRun"
               FOR EACH ROW EXECUTE FUNCTION ou_test_take_instead()"#,
        )
        .await?;
        let pool_ref = &pool;
        let worker: Worker<'_> = Box::new(move |look| {
            Box::pin(async move {
                if look > 36 {
                    end(pool_ref, run_status::SUCCEEDED, None, None).await?;
                }
                Ok(())
            })
        });
        let fake = Fake::new(&pool, worker);

        let result =
            take_before_migrating(&pool, &pending(&[FOO]), &options(HOUR, false), &fake, None)
                .await?;

        assert_eq!(result.outcome, BackupOutcome::Taken);
        assert_eq!(only_run(&pool).await?.status, "succeeded");
        assert_eq!(fake.lines(Level::Warn), Vec::<String>::new());
        assert_eq!(fake.looks(), 37);
        Ok(())
    }

    #[tokio::test]
    async fn a_worker_busy_with_another_backup_is_waited_for_however_long_the_queued_run_waits(
    ) -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        add_run(
            &pool,
            Past {
                started: Some("1 minute"),
                heartbeat: Some("0 seconds"),
                ..Past::new("scheduled", run_status::RUNNING, "1 minute")
            },
        )
        .await?;
        let pool_ref = &pool;
        // The scheduled backup runs for over four minutes, beating; then ours is taken.
        let ours = finishing(&pool, 51, run_status::SUCCEEDED, None, None);
        let worker: Worker<'_> = Box::new(move |look| {
            if look <= 50 {
                Box::pin(run_sql(
                    pool_ref,
                    r#"UPDATE "BackupRun" SET "heartbeatAt" = now() WHERE trigger = 'scheduled'"#,
                ))
            } else {
                let ours = ours(look);
                Box::pin(async move {
                    run_sql(pool_ref, r#"UPDATE "BackupRun" SET status = 'succeeded', "finishedAt" = now() WHERE trigger = 'scheduled'"#).await?;
                    ours.await
                })
            }
        });
        let fake = Fake::new(&pool, worker);

        let result =
            take_before_migrating(&pool, &pending(&[FOO]), &options(HOUR, false), &fake, None)
                .await?;

        assert_eq!(result.outcome, BackupOutcome::Taken);
        assert_eq!(fake.looks(), 51);
        assert_eq!(fake.failures(), Vec::<String>::new());
        Ok(())
    }

    /// The worker takes the run and beats, and never ends it.
    fn never_ending(pool: &PgPool) -> Worker<'_> {
        Box::new(move |_| {
            Box::pin(async move {
                claim(pool, Some(BACKING_UP)).await?;
                beat(pool).await
            })
        })
    }

    #[tokio::test]
    async fn a_backup_still_running_after_the_timeout_is_cancelled_and_the_migrations_do_not_run(
    ) -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        let fake = Fake::new(&pool, never_ending(&pool));

        let refused = take_before_migrating(
            &pool,
            &pending(&[FOO]),
            &options(Duration::from_secs(120), false),
            &fake,
            None,
        )
        .await;

        assert_eq!(
            refused,
            Err(format!("No migration ran: the backup an upgrade takes before its migrations did not succeed, as it did not finish within 2\u{a0}minutes (DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES).{WAY_PAST}"))
        );
        assert_eq!(fake.looks(), 24);
        let ours = only_run(&pool).await?;
        assert!(ours.cancel_asked);
        assert_eq!(ours.status, "running");
        assert_eq!(
            fake.lines(Level::Info).first(),
            Some(&queued_line(1, ours.id, 2))
        );
        assert_eq!(fake.failures(), Vec::<String>::new());
        Ok(())
    }

    #[tokio::test]
    async fn one_that_cannot_be_asked_to_stop_still_stops_the_migrations_saying_so() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        // A release whose runs cannot be cancelled.
        run_sql(
            &pool,
            r#"ALTER TABLE "BackupRun" RENAME COLUMN "cancelRequestedAt" TO "cancelAskedAt""#,
        )
        .await?;
        let fake = Fake::new(&pool, never_ending(&pool));

        let refused = take_before_migrating(
            &pool,
            &pending(&[FOO]),
            &options(Duration::from_secs(60), false),
            &fake,
            None,
        )
        .await;

        assert!(refused
            .is_err_and(|refusal| refusal.contains("as it did not finish within 1\u{a0}minutes")));
        let id: Uuid = sqlx::query_scalar(r#"SELECT _id FROM "BackupRun""#)
            .fetch_one(&pool)
            .await?;
        assert_eq!(
            fake.lines(Level::Warn),
            [format!(
                "Could not ask for the backup taken before this upgrade ({id}) to be cancelled."
            )]
        );
        let debug = fake.lines(Level::Debug);
        assert_eq!(debug.len(), 1);
        assert!(
            debug.iter().all(|line| line.contains("cancelRequestedAt")),
            "{debug:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_backup_whose_worker_stops_answering_stops_the_migrations() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        // Takes it, says nothing of what it is at, and is gone.
        let pool_ref = &pool;
        let worker: Worker<'_> = Box::new(move |look| {
            Box::pin(async move {
                if look == 1 {
                    claim(pool_ref, None).await?;
                }
                Ok(())
            })
        });
        let fake = Fake::new(&pool, worker);

        let refused =
            take_before_migrating(&pool, &pending(&[FOO]), &options(HOUR, false), &fake, None)
                .await;

        assert_eq!(
            refused,
            Err(format!("No migration ran: the backup an upgrade takes before its migrations did not succeed, as the worker taking it stopped answering.{WAY_PAST}"))
        );
        assert_eq!(
            fake.lines(Level::Info).get(1),
            Some(&"Still backing up before this upgrade, 25 s so far.".to_string())
        );
        assert_eq!(fake.failures(), Vec::<String>::new());
        Ok(())
    }

    /// The table of runs goes away at the worker's look `from`, and comes
    /// back at `back`, if ever; from then on the worker takes the run.
    fn away<'a>(pool: &'a PgPool, from: u32, back: Option<u32>) -> Worker<'a> {
        let ours = finishing(
            pool,
            back.map_or(u32::MAX, |back| back + 2),
            run_status::SUCCEEDED,
            None,
            None,
        );
        Box::new(move |look| {
            if look == from {
                Box::pin(run_sql(
                    pool,
                    r#"ALTER TABLE "BackupRun" RENAME TO "BackupRunAway""#,
                ))
            } else if Some(look) == back {
                Box::pin(run_sql(
                    pool,
                    r#"ALTER TABLE "BackupRunAway" RENAME TO "BackupRun""#,
                ))
            } else if back.is_some_and(|back| look > back) {
                ours(look)
            } else {
                Box::pin(async { Ok(()) })
            }
        })
    }

    #[tokio::test]
    async fn a_read_that_fails_for_a_moment_does_not_end_the_wait() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        let fake = Fake::new(&pool, away(&pool, 1, Some(4)));

        let result =
            take_before_migrating(&pool, &pending(&[FOO]), &options(HOUR, false), &fake, None)
                .await?;

        let ours = only_run(&pool).await?;
        assert_eq!(result, taken(BackupOutcome::Taken, Some(ours.id)));
        let again = format!(
            "Could not read the backup taken before this upgrade ({}); reading it again.",
            ours.id
        );
        assert_eq!(
            fake.lines(Level::Warn),
            [again.clone(), again.clone(), again]
        );
        let debug = fake.lines(Level::Debug);
        assert_eq!(debug.len(), 3);
        assert!(
            debug
                .iter()
                .all(|line| line.contains(r#"relation "BackupRun" does not exist"#)),
            "{debug:?}"
        );
        assert_eq!(fake.failures(), Vec::<String>::new());
        Ok(())
    }

    #[tokio::test]
    async fn reads_that_keep_failing_do() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        let fake = Fake::new(&pool, away(&pool, 1, None));

        let refused =
            take_before_migrating(&pool, &pending(&[FOO]), &options(HOUR, false), &fake, None)
                .await;

        assert!(
            refused
                .as_ref()
                .is_err_and(|error| error.contains(r#"relation "BackupRun" does not exist"#)),
            "{refused:?}"
        );
        // For a minute: the first failed read, and every 5 seconds after.
        assert_eq!(fake.lines(Level::Warn).len(), 12);
        Ok(())
    }

    #[tokio::test]
    async fn a_run_deleted_while_it_is_waited_for_stops_the_migrations() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        let deleted = Mutex::new(Vec::new());
        let (pool_ref, deleted_ref) = (&pool, &deleted);
        let worker: Worker<'_> = Box::new(move |_| {
            Box::pin(async move {
                let ids: Vec<Uuid> = sqlx::query_scalar(r#"DELETE FROM "BackupRun" RETURNING _id"#)
                    .fetch_all(pool_ref)
                    .await?;
                lock(deleted_ref).extend(ids);
                Ok(())
            })
        });
        let fake = Fake::new(&pool, worker);

        let refused =
            take_before_migrating(&pool, &pending(&[FOO]), &options(HOUR, false), &fake, None)
                .await;

        let ids = lock(&deleted).clone();
        assert_eq!(ids.len(), 1);
        let id = ids.first().map(Uuid::to_string).unwrap_or_default();
        assert_eq!(
            refused,
            Err(format!("No migration ran: the backup an upgrade takes before its migrations ({id}) is no longer listed. Upgrade again to take another, or set SKIP_PRE_UPGRADE_BACKUP=true for this one upgrade to migrate without it."))
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_run_that_could_not_be_queued_stops_the_migrations() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        // An insert that a trigger turns into nothing.
        run_sql(
            &pool,
            "CREATE FUNCTION ou_test_nothing() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN NULL; END'",
        )
        .await?;
        run_sql(
            &pool,
            r#"CREATE TRIGGER ou_test_nothing BEFORE INSERT ON "BackupRun" FOR EACH ROW EXECUTE FUNCTION ou_test_nothing()"#,
        )
        .await?;
        let fake = Fake::new(&pool, idle());

        let refused =
            take_before_migrating(&pool, &pending(&[FOO]), &options(HOUR, false), &fake, None)
                .await;

        assert_eq!(
            refused,
            Err("No migration ran: the backup an upgrade takes before its migrations could not be queued.".to_string())
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_schema_run_waits_for_it_in_its_turn_and_the_runs_row_says_the_step() -> TestResult
    {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        set_up(&pool, true).await?;
        let recorder = RunRecorder::with_heartbeat("11.2.0", "ou-migrate-7", HOUR);
        recorder.use_pool(&pool).await;
        recorder.enter_phase(RunPhase::PostgresSchema).await;
        let read_row = || {
            sqlx::query_as::<_, (Option<String>, String, Option<String>)>(
                r#"SELECT phase, status, "errorMessage" FROM "MigrationRun""#,
            )
            .fetch_one(&pool)
        };
        // What the run's row said at each look of the worker.
        let phases = Mutex::new(Vec::new());
        let (pool_ref, phases_ref) = (&pool, &phases);
        let ours = finishing(&pool, 2, run_status::SUCCEEDED, None, None);
        let worker: Worker<'_> = Box::new(move |look| {
            let ours = ours(look);
            Box::pin(async move {
                let phase: Option<String> =
                    sqlx::query_scalar(r#"SELECT phase FROM "MigrationRun""#)
                        .fetch_one(pool_ref)
                        .await?;
                lock(phases_ref).push(phase);
                ours.await
            })
        });
        let fake = Fake::new(&pool, worker);
        let failing = Fake::new(
            &pool,
            finishing(&pool, 1, run_status::FAILED, Some("Disk full."), None),
        );
        let options = options(HOUR, false);
        let first = SqlMigration {
            timestamp: 1_900_000_000_001,
            name: "AddOuTestBackedUp1900000000001".to_string(),
            sql: "CREATE TABLE public.ou_test_backed_up (id integer)".to_string(),
            non_transactional: false,
        };
        let second = SqlMigration {
            timestamp: 1_900_000_000_002,
            name: "AddOuTestNotApplied1900000000002".to_string(),
            sql: "CREATE TABLE public.ou_test_not_applied (id integer)".to_string(),
            non_transactional: false,
        };
        let both = [first.clone(), second];
        let baseline = Baseline::embedded()?;

        let report = {
            let hook = before_applying(&pool, &options, &fake, Some(&recorder));
            run_schema_migrations_then(
                &pool,
                baseline,
                std::slice::from_ref(&first),
                MigrationOptions::default(),
                &hook,
            )
            .await?
        };

        assert_eq!(report.applied, std::slice::from_ref(&first.name));
        assert_eq!(
            lock(&phases).clone(),
            vec![Some("PreUpgradeBackup".to_string()); 2]
        );
        // Then the run is on the schema again.
        assert_eq!(
            read_row().await?,
            (
                Some("PostgresSchema".to_string()),
                "Running".to_string(),
                None
            )
        );

        // The next release's backup fails: none of its migrations is applied,
        // and the run failed, saying why.
        let refused = {
            let hook = before_applying(&pool, &options, &failing, Some(&recorder));
            run_schema_migrations_then(&pool, baseline, &both, MigrationOptions::default(), &hook)
                .await
        };

        let refusal = format!("No migration ran: the backup an upgrade takes before its migrations did not succeed, as it failed: Disk full.{WAY_PAST}");
        match refused {
            Err(PgError::BeforeApplying(said)) => assert_eq!(said, refusal),
            other => return Err(format!("expected the refusal, got {other:?}").into()),
        }
        let applied: Vec<String> =
            sqlx::query_scalar("SELECT name::text FROM public.ou_schema_migrations ORDER BY name")
                .fetch_all(&pool)
                .await?;
        assert_eq!(applied, [first.name]);
        assert_eq!(
            read_row().await?,
            (
                Some("PreUpgradeBackup".to_string()),
                "Failed".to_string(),
                Some(refusal)
            )
        );
        assert_eq!(fake.failures(), Vec::<String>::new());
        assert_eq!(failing.failures(), Vec::<String>::new());
        Ok(())
    }
}
