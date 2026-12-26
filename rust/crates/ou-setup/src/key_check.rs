//! Whether ENCRYPTION_SECRET is the key the database was encrypted with,
//! checked as the Node release's migrate job checks it before it writes
//! anything (`InstanceEncryptionKeyCheckService.checkAtBoot`,
//! `Server/Utils/EncryptionKeyCheck.ts`).
//!
//! The database keeps a value encrypted with its key
//! (`InstanceEncryptionKeyCheck.keyCheck`). When it holds one, the key reads
//! it or the run stops: a wrong key would leave stored credentials reading
//! as empty and write new ones no other server reads. When it holds none (a
//! new database, or one from before the check), a few stored encrypted
//! values are sampled instead, and if the key reads every one, the check is
//! written down with this key. Then a rotation of ENCRYPTION_SECRET that has
//! finished is ended (`EncryptionSecretRotation/RotationEnd.ts`).

use crate::quote_identifier;
use ou_config::setup::{EncryptionSettings, InstallKind};
use ou_crypto::{decrypt_strict, encrypt, ENCRYPTED_VALUE_PREFIX};
use serde::Serialize;
use sqlx::{PgPool, Row};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// The text the check value encrypts (`ENCRYPTION_KEY_CHECK_TEXT`).
pub const ENCRYPTION_KEY_CHECK_TEXT: &str = "oneuptime-encryption-key-check";

/// The most stored values sampled (`KEY_CHECK_SAMPLE_SIZE`).
pub const KEY_CHECK_SAMPLE_SIZE: usize = 12;

/// The most stored values sampled from one column (`KEY_CHECK_SAMPLE_PER_COLUMN`).
pub const KEY_CHECK_SAMPLE_PER_COLUMN: usize = 3;

/// How long one column's sample may take (`KEY_CHECK_SAMPLE_STATEMENT_TIMEOUT_MS`).
pub const KEY_CHECK_SAMPLE_STATEMENT_TIMEOUT_MS: u64 = 2000;

/// How long the whole sample may take (`KEY_CHECK_SAMPLE_TIME_BUDGET_MS`).
pub const KEY_CHECK_SAMPLE_TIME_BUDGET: Duration = Duration::from_secs(10);

/// The tables sampled first, the ones most installations hold credentials
/// in (`KEY_CHECK_SAMPLE_FIRST_TABLES`).
pub const KEY_CHECK_SAMPLE_FIRST_TABLES: [&str; 12] = [
    "GlobalConfig",
    "ProjectSMTPConfig",
    "ProjectCallSMSConfig",
    "Probe",
    "TelemetryIngestionKey",
    "ProjectOIDC",
    "GlobalOIDC",
    "WorkflowVariable",
    "MonitorSecret",
    "LlmProvider",
    "WorkspaceProjectAuthToken",
    "CodeRepository",
];

/// The table of the rotations' leftovers (`PENDING_REHASH_TABLE`).
const PENDING_REHASH_TABLE: &str = "EncryptionSecretPendingRehash";

/// `ENCRYPTION_SECRET_MISMATCH_PROBLEM`.
pub const ENCRYPTION_SECRET_MISMATCH_PROBLEM: &str = "ENCRYPTION_SECRET is not the key this database was encrypted with: stored credentials read as empty, password sign-ins fail, and API, probe and ingestion keys do not match.";

const MISMATCH_FIX: &str = "Set ENCRYPTION_SECRET back to the value it had when the data was written (your config.env backup, the <release>-secrets Secret, or your secret store).";

const MISMATCH_FIX_ON_QUICKSTART: &str = "Set ENCRYPTION_SECRET back to the value it had when the data was written: the quickstart keeps it in its server-secrets volume, which oneuptime-secrets.tar backs up (tar -x -O -f oneuptime-secrets.tar oneuptime-secrets/ENCRYPTION_SECRET prints it). Put that value in ENCRYPTION_SECRET in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d --force-recreate app ingress.";

const ADOPT_STEP: &str = "npm run adopt-encryption-secret on Docker Compose, or Adopt ENCRYPTION_SECRET on OneUptime Health";

const ADOPT_STEP_ON_QUICKSTART: &str = "Adopt ENCRYPTION_SECRET on OneUptime Health";

/// What the check found (`EncryptionKeyCheckVerdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verdict {
    /// The key reads the stored check.
    Matches,
    /// The key does not read the stored check.
    DoesNotMatch,
    /// No check is stored, and the key reads every stored value sampled.
    SampleMatches,
    /// No check is stored, and the key does not read some stored values sampled.
    SampleDoesNotMatch,
    /// It could not be told.
    Unknown,
}

/// How many stored values a sample read and did not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SampleCount {
    /// Read with the key.
    pub read: usize,
    /// Not read with it.
    pub unread: usize,
}

/// The check's result (`EncryptionKeyCheckResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyCheckResult {
    /// What it found.
    pub verdict: Verdict,
    /// What the sample read, when there was one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample: Option<SampleCount>,
    /// Why it could not tell.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl KeyCheckResult {
    fn of(verdict: Verdict) -> Self {
        Self {
            verdict,
            sample: None,
            reason: None,
        }
    }

    fn unknown(reason: String) -> Self {
        Self {
            verdict: Verdict::Unknown,
            sample: None,
            reason: Some(reason),
        }
    }
}

/// How loud a line of the check is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    /// `logger.error`.
    Error,
    /// `logger.warn`.
    Warn,
}

/// What a start does with a result (`EncryptionKeyCheckBootAction`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootAction {
    /// The run stops.
    pub refuses_to_start: bool,
    /// What it logs.
    pub log: Option<(LogLevel, String)>,
}

/// How a rotation of ENCRYPTION_SECRET ended (`RotationEndOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RotationEndOutcome {
    /// ENCRYPTION_SECRET_PREVIOUS is set: the rotation goes on.
    PreviousKeySet,
    /// No rotation had finished.
    NothingToEnd,
    /// Ended now.
    Ended,
    /// Another process ended it first.
    EndedElsewhere,
    /// It could not be read or ended; the next start tries again.
    Failed,
}

/// What the check did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyCheckReport {
    /// What it found.
    #[serde(flatten)]
    pub result: KeyCheckResult,
    /// It wrote the check down (or, in a dry run, would).
    pub wrote_check: bool,
    /// What became of a finished rotation, once the key matched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation: Option<RotationEndOutcome>,
}

/// The text `ciphertext` holds, read with `secret` and nothing else
/// (`Encryption.readsWith`).
fn reads_with(ciphertext: &str, secret: &str) -> Option<String> {
    decrypt_strict(ciphertext, secret)
}

/// Whether `secret` reads the check value (`Encryption.readsCheckValue`).
fn reads_check(check_value: &str, secret: &str) -> bool {
    reads_with(check_value, secret).as_deref() == Some(ENCRYPTION_KEY_CHECK_TEXT)
}

/// What the stored check says of the key, or of the key it replaces while
/// a rotation is under way (`EncryptionKeyCheck.readStoredCheck`).
pub fn read_stored_check(check_value: &str, settings: &EncryptionSettings) -> KeyCheckResult {
    let matches = reads_check(check_value, &settings.secret)
        || settings
            .previous
            .as_deref()
            .is_some_and(|previous| reads_check(check_value, previous));
    KeyCheckResult::of(if matches {
        Verdict::Matches
    } else {
        Verdict::DoesNotMatch
    })
}

/// What a sample of stored values says of the key (`judgeSample`).
pub fn judge_sample(ciphertexts: &[String], settings: &EncryptionSettings) -> KeyCheckResult {
    let mut sample = SampleCount { read: 0, unread: 0 };
    for ciphertext in ciphertexts {
        let text = reads_with(ciphertext, &settings.secret).or_else(|| {
            settings
                .previous
                .as_deref()
                .and_then(|previous| reads_with(ciphertext, previous))
        });
        if text.is_some_and(|text| !text.is_empty()) {
            sample.read += 1;
        } else {
            sample.unread += 1;
        }
    }
    KeyCheckResult {
        verdict: if sample.unread == 0 {
            Verdict::SampleMatches
        } else {
            Verdict::SampleDoesNotMatch
        },
        sample: Some(sample),
        reason: None,
    }
}

/// What a start does with `result` (`EncryptionKeyCheck.getBootAction`).
pub fn boot_action(
    result: &KeyCheckResult,
    allow_mismatch: bool,
    install_kind: InstallKind,
) -> BootAction {
    let quickstart = install_kind == InstallKind::DockerComposeQuickstart;
    let fix = if quickstart {
        MISMATCH_FIX_ON_QUICKSTART
    } else {
        MISMATCH_FIX
    };
    let mismatch = format!("{ENCRYPTION_SECRET_MISMATCH_PROBLEM} {fix}");
    let (refuses_to_start, log) = match result.verdict {
        Verdict::DoesNotMatch if allow_mismatch => {
            let adopt = if quickstart { ADOPT_STEP_ON_QUICKSTART } else { ADOPT_STEP };
            (
                false,
                Some((
                    LogLevel::Error,
                    format!("{mismatch} ALLOW_ENCRYPTION_SECRET_MISMATCH is true, so OneUptime starts anyway, and what it encrypts from now on is encrypted with this key. Take ALLOW_ENCRYPTION_SECRET_MISMATCH out once ENCRYPTION_SECRET is right - or, if the key the data was written with is lost for good, once this key is adopted as the database's ({adopt}), which lists the stored values to enter again."),
                )),
            )
        }
        Verdict::DoesNotMatch => (
            true,
            Some((
                LogLevel::Error,
                format!("{mismatch} OneUptime did not start, so nothing is written with the wrong key. To start it with this key anyway, set ALLOW_ENCRYPTION_SECRET_MISMATCH to true."),
            )),
        ),
        Verdict::SampleDoesNotMatch => {
            let sample = result.sample.unwrap_or(SampleCount { read: 0, unread: 0 });
            (
                false,
                Some((
                    LogLevel::Error,
                    format!(
                        "{mismatch} ({} of {} stored values sampled do not decrypt with it.)",
                        sample.unread,
                        sample.read + sample.unread
                    ),
                )),
            )
        }
        Verdict::Unknown => (
            false,
            Some((
                LogLevel::Warn,
                format!(
                    "OneUptime could not check whether ENCRYPTION_SECRET is the key this database was encrypted with{}.",
                    result
                        .reason
                        .as_deref()
                        .filter(|reason| !reason.is_empty())
                        .map(|reason| format!(": {reason}"))
                        .unwrap_or_default()
                ),
            )),
        ),
        Verdict::Matches | Verdict::SampleMatches => (false, None),
    };
    BootAction {
        refuses_to_start,
        log,
    }
}

/// An error's words with the ciphertexts in them taken out (`reasonOf`).
pub fn reason_of(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut rest = message;
    while let Some(at) = rest.find(ENCRYPTED_VALUE_PREFIX) {
        out.push_str(&rest[..at]);
        out.push_str("[ciphertext]");
        let after = &rest[at + ENCRYPTED_VALUE_PREFIX.len()..];
        let end = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=')))
            .unwrap_or(after.len());
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// A count as `toLocaleString("en-US")` writes it: `1,234`.
fn with_thousands(count: u64) -> String {
    let digits = count.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// What the log says when a rotation ends (`rotationEndedLine`).
pub fn rotation_ended_line(removed: u64) -> String {
    let ended = "The rotation of ENCRYPTION_SECRET has ended, as OneUptime started without ENCRYPTION_SECRET_PREVIOUS once it had finished.";
    if removed == 0 {
        return format!("{ended} Every password, API key and token it listed had been hashed again with ENCRYPTION_SECRET.");
    }
    let listed = if removed == 1 {
        "1 password, API key or token".to_string()
    } else {
        format!("{} passwords, API keys or tokens", with_thousands(removed))
    };
    format!("{ended} {listed} it listed as not presented since it began may still be hashed with the key it replaced: from now on, an API key or token among them is refused, and a user among them signs in only after resetting their password. To accept them again, set ENCRYPTION_SECRET_PREVIOUS to that key again and restart OneUptime: each is then hashed again with ENCRYPTION_SECRET when it is presented.")
}

/// The columns sampled, in the order they are: encrypted text columns, the
/// tables of [`KEY_CHECK_SAMPLE_FIRST_TABLES`] first
/// (`InstanceEncryptionKeyCheckService.getSampleColumns`).
pub fn sample_columns() -> Vec<(&'static str, &'static str)> {
    let mut columns: Vec<(usize, &'static str, &'static str)> = Vec::new();
    for table in ou_schema_ir::pg_tables() {
        let rank = KEY_CHECK_SAMPLE_FIRST_TABLES
            .iter()
            .position(|first| *first == table.table_name)
            .unwrap_or(KEY_CHECK_SAMPLE_FIRST_TABLES.len());
        for column in table.columns() {
            if column.encrypted && column.column_type != Some("JSON") {
                columns.push((rank, table.table_name, column.name));
            }
        }
    }
    // A stable sort keeps each rank's columns in the order they were found.
    columns.sort_by_key(|(rank, _, _)| *rank);
    columns
        .into_iter()
        .map(|(_, table, column)| (table, column))
        .collect()
}

/// The check value the database keeps, if any.
async fn read_stored(pool: &PgPool) -> Result<Option<String>, sqlx::Error> {
    let value: Option<Option<String>> = sqlx::query_scalar(
        "SELECT \"keyCheck\" FROM \"InstanceEncryptionKeyCheck\" WHERE \"_id\" = $1",
    )
    .bind(Uuid::nil())
    .fetch_optional(pool)
    .await?;
    Ok(value.flatten().filter(|value| !value.is_empty()))
}

/// Up to [`KEY_CHECK_SAMPLE_SIZE`] stored encrypted values, and why not every
/// column could be asked within `budget`, if one could not (`readSample`).
async fn read_sample(pool: &PgPool, budget: Duration) -> (Vec<String>, Option<String>) {
    let mut values: Vec<String> = Vec::new();
    let mut unread = None;
    let deadline = Instant::now() + budget;
    for (table, column) in sample_columns() {
        if values.len() >= KEY_CHECK_SAMPLE_SIZE {
            break;
        }
        if Instant::now() >= deadline {
            unread.get_or_insert_with(|| "it took too long".to_string());
            break;
        }
        match sample_column(pool, table, column).await {
            Ok(found) => values.extend(found),
            Err(err) => {
                let why = format!("{table}.{column}: {}", reason_of(&err.to_string()));
                tracing::debug!("EncryptionKeyCheck: could not sample {why}");
                unread.get_or_insert(why);
            }
        }
    }
    values.truncate(KEY_CHECK_SAMPLE_SIZE);
    (values, unread)
}

/// Up to [`KEY_CHECK_SAMPLE_PER_COLUMN`] encrypted values of `table`.`column`,
/// each column in a transaction of its own that waits at most
/// [`KEY_CHECK_SAMPLE_STATEMENT_TIMEOUT_MS`].
async fn sample_column(
    pool: &PgPool,
    table: &str,
    column: &str,
) -> Result<Vec<String>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SET LOCAL statement_timeout = {KEY_CHECK_SAMPLE_STATEMENT_TIMEOUT_MS}"
    )))
    .execute(&mut *tx)
    .await?;
    let column = quote_identifier(column);
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {column}::text AS \"value\" FROM {} WHERE {column}::text LIKE '{ENCRYPTED_VALUE_PREFIX}%' LIMIT {KEY_CHECK_SAMPLE_PER_COLUMN}",
        quote_identifier(table)
    )))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .iter()
        .filter_map(|row| row.try_get::<Option<String>, _>("value").ok().flatten())
        .collect())
}

/// What a sample says of the key, or why none could be read.
async fn sample_or_unknown(pool: &PgPool, settings: &EncryptionSettings) -> KeyCheckResult {
    let (values, unread) = read_sample(pool, KEY_CHECK_SAMPLE_TIME_BUDGET).await;
    match unread {
        Some(why) if values.is_empty() => {
            KeyCheckResult::unknown(format!("no stored value could be read to sample: {why}"))
        }
        _ => judge_sample(&values, settings),
    }
}

/// What OneUptime Health reads of the key
/// (`InstanceEncryptionKeyCheckService.readForHealth`): the stored check, or,
/// with none stored, a sample of the stored values. Never written down, and
/// a check that cannot be read is unknown, never a match.
pub async fn read_for_health(pool: &PgPool, settings: &EncryptionSettings) -> KeyCheckResult {
    match read_stored(pool).await {
        Ok(Some(stored)) => read_stored_check(&stored, settings),
        Ok(None) => sample_or_unknown(pool, settings).await,
        Err(err) => KeyCheckResult::unknown(format!(
            "the InstanceEncryptionKeyCheck table could not be read: {}",
            reason_of(&err.to_string())
        )),
    }
}

/// What the Health page reads of `result` (`EncryptionKeyCheck.toHealthAnswer`):
/// a check or a sample that does not decrypt is a mismatch either way.
pub fn health_answer(result: &KeyCheckResult) -> &'static str {
    match result.verdict {
        Verdict::DoesNotMatch | Verdict::SampleDoesNotMatch => "mismatch",
        Verdict::Unknown => "unknown",
        Verdict::Matches | Verdict::SampleMatches => "matches",
    }
}

/// Writes `check_value` down unless a check is stored, and reads back the
/// one stored (`writeCheckUnlessStored`).
async fn write_check_unless_stored(
    pool: &PgPool,
    check_value: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query(
        "INSERT INTO \"InstanceEncryptionKeyCheck\" (\"_id\", \"keyCheck\", \"version\") \
           VALUES ($1, $2, 1) \
           ON CONFLICT (\"_id\") DO NOTHING",
    )
    .bind(Uuid::nil())
    .bind(check_value)
    .execute(pool)
    .await?;
    read_stored(pool).await
}

/// The check (`InstanceEncryptionKeyCheckService.check`): the stored one, or
/// a sample, written down when the key reads it (never in a dry run).
/// Whether it was written (or would be) comes with it.
async fn check(
    pool: &PgPool,
    settings: &EncryptionSettings,
    dry_run: bool,
) -> (KeyCheckResult, bool) {
    match read_stored(pool).await {
        Ok(Some(stored)) => return (read_stored_check(&stored, settings), false),
        Ok(None) => {}
        Err(err) => {
            return (
                KeyCheckResult::unknown(format!(
                    "the InstanceEncryptionKeyCheck table could not be read: {}",
                    reason_of(&err.to_string())
                )),
                false,
            )
        }
    }
    let sampled = sample_or_unknown(pool, settings).await;
    if sampled.verdict != Verdict::SampleMatches || settings.previous.is_some() {
        return (sampled, false);
    }
    if dry_run {
        return (sampled, true);
    }
    match write_check_unless_stored(pool, &encrypt(ENCRYPTION_KEY_CHECK_TEXT, &settings.secret))
        .await
    {
        Ok(Some(written)) => {
            let result = read_stored_check(&written, settings);
            if result.verdict == Verdict::Matches {
                let read = sampled.sample.map_or(0, |sample| sample.read);
                tracing::info!(
                    "ENCRYPTION_SECRET reads the {read} stored values sampled, so it is written down as the key this database is encrypted with (the InstanceEncryptionKeyCheck table). OneUptime checks it at every start from now on."
                );
            }
            (result, true)
        }
        Ok(None) => (
            KeyCheckResult::unknown(
                "the check could not be read back after it was written".to_string(),
            ),
            true,
        ),
        Err(err) => (
            KeyCheckResult::unknown(format!(
                "the check could not be written: {}",
                reason_of(&err.to_string())
            )),
            false,
        ),
    }
}

/// Checks ENCRYPTION_SECRET before anything is written with it, as the
/// Node release's migrate job does (`checkAtBoot`): logs what it found, and
/// stops the run with an error when the key is not the database's and
/// ALLOW_ENCRYPTION_SECRET_MISMATCH is not set. A dry run writes nothing,
/// and says whether the check would be written.
pub async fn check_at_boot(
    pool: &PgPool,
    settings: &EncryptionSettings,
    install_kind: InstallKind,
    dry_run: bool,
) -> Result<KeyCheckReport, String> {
    let (result, wrote_check) = check(pool, settings, dry_run).await;
    let action = boot_action(&result, settings.allow_mismatch, install_kind);
    match &action.log {
        Some((LogLevel::Error, message)) => tracing::error!("{message}"),
        Some((LogLevel::Warn, message)) => tracing::warn!("{message}"),
        None => {}
    }
    if action.refuses_to_start {
        return Err(format!(
            "{ENCRYPTION_SECRET_MISMATCH_PROBLEM} OneUptime did not start."
        ));
    }
    let rotation = if result.verdict == Verdict::Matches && !dry_run {
        Some(end_rotation_if_over(pool, settings).await)
    } else {
        None
    };
    Ok(KeyCheckReport {
        result,
        wrote_check,
        rotation,
    })
}

/// Ends a rotation of ENCRYPTION_SECRET that has finished: one whose
/// rotation check the key reads, started without ENCRYPTION_SECRET_PREVIOUS
/// (`RotationEnd.endIfOver`).
pub async fn end_rotation_if_over(
    pool: &PgPool,
    settings: &EncryptionSettings,
) -> RotationEndOutcome {
    if settings.previous.is_some() {
        return RotationEndOutcome::PreviousKeySet;
    }
    let rotation_check = match read_rotation_check(pool, &settings.secret).await {
        Ok(Some(rotation_check)) => rotation_check,
        Ok(None) => return RotationEndOutcome::NothingToEnd,
        Err(err) => {
            tracing::warn!(
                "Could not read whether a rotation of ENCRYPTION_SECRET has ended ({}). OneUptime reads it again at its next start.",
                reason_of(&err.to_string())
            );
            return RotationEndOutcome::Failed;
        }
    };
    match end_rotation(pool, &rotation_check).await {
        Ok(Some(removed)) => {
            if removed == 0 {
                tracing::info!("{}", rotation_ended_line(removed));
            } else {
                tracing::warn!("{}", rotation_ended_line(removed));
            }
            RotationEndOutcome::Ended
        }
        Ok(None) => RotationEndOutcome::EndedElsewhere,
        Err(err) => {
            tracing::warn!(
                "Could not end the rotation of ENCRYPTION_SECRET, which has finished, though OneUptime started without ENCRYPTION_SECRET_PREVIOUS ({}). It tries again at its next start.",
                reason_of(&err.to_string())
            );
            RotationEndOutcome::Failed
        }
    }
}

/// The rotation check, when a rotation has finished: the key reads it and
/// the key check both.
async fn read_rotation_check(pool: &PgPool, secret: &str) -> Result<Option<String>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT \"keyCheck\", \"rotationKeyCheck\" FROM \"InstanceEncryptionKeyCheck\" WHERE \"_id\" = $1",
    )
    .bind(Uuid::nil())
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let key_check: Option<String> = row.try_get("keyCheck")?;
    let rotation: Option<String> = row.try_get("rotationKeyCheck")?;
    Ok(rotation.filter(|rotation| {
        reads_check(rotation, secret)
            && key_check
                .as_deref()
                .is_some_and(|key_check| reads_check(key_check, secret))
    }))
}

/// Forgets what the rotation listed and its check, in one transaction;
/// how many listed rows were removed, or none when another process ended
/// it first.
async fn end_rotation(pool: &PgPool, rotation_check: &str) -> Result<Option<u64>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let removed: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "WITH \"removed\" AS (DELETE FROM {} RETURNING 1) SELECT count(*) AS \"count\" FROM \"removed\"",
        quote_identifier(PENDING_REHASH_TABLE)
    )))
    .fetch_one(&mut *tx)
    .await?;
    let ended: i64 = sqlx::query_scalar(
        "WITH \"ended\" AS (UPDATE \"InstanceEncryptionKeyCheck\" SET \"rotationKeyCheck\" = NULL WHERE \"_id\" = $1 AND \"rotationKeyCheck\" = $2 RETURNING 1) SELECT count(*) AS \"count\" FROM \"ended\"",
    )
    .bind(Uuid::nil())
    .bind(rotation_check)
    .fetch_one(&mut *tx)
    .await?;
    if ended == 0 {
        tx.rollback().await?;
        return Ok(None);
    }
    tx.commit().await?;
    Ok(Some(u64::try_from(removed).unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{allow, encryption, migrated, node_fixture, refuse, TestResult};
    use ou_testkit::TestPgDatabase;
    use serde_json::Value;

    #[test]
    fn the_check_the_node_release_wrote_is_read_with_its_key() -> TestResult {
        let fixture = node_fixture()?;
        let stored = fixture["runs"][0]["rows"]["instanceEncryptionKeyChecks"][0]["keyCheck"]
            .as_str()
            .unwrap_or_default();
        let secret = fixture["encryptionSecret"].as_str().unwrap_or_default();
        assert_eq!(
            read_stored_check(stored, &encryption(secret, None)).verdict,
            Verdict::Matches
        );
        assert_eq!(
            read_stored_check(stored, &encryption("another key", None)).verdict,
            Verdict::DoesNotMatch
        );
        Ok(())
    }

    async fn stored_check(pool: &PgPool) -> Result<Option<Value>, sqlx::Error> {
        sqlx::query_scalar("SELECT row_to_json(k) FROM \"InstanceEncryptionKeyCheck\" k")
            .fetch_optional(pool)
            .await
    }

    #[tokio::test]
    async fn the_key_is_written_down_at_the_first_start_and_checked_at_every_other() -> TestResult {
        ou_testkit::trace_everything();
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        let key = encryption("key-one", None);
        // A dry run says what it would do, and writes nothing.
        let planned = check_at_boot(&pool, &key, InstallKind::Unknown, true).await?;
        assert_eq!(planned.result.verdict, Verdict::SampleMatches);
        assert!(planned.wrote_check);
        assert_eq!(planned.rotation, None);
        assert_eq!(stored_check(&pool).await?, None);

        // A stored value the key reads is sampled.
        sqlx::query("UPDATE \"GlobalConfig\" SET \"smtpPassword\" = $1")
            .bind(encrypt("smtp", "key-one"))
            .execute(&pool)
            .await?;
        let first = check_at_boot(&pool, &key, InstallKind::Unknown, false).await?;
        assert_eq!(first.result.verdict, Verdict::Matches);
        assert!(first.wrote_check);
        assert_eq!(first.rotation, Some(RotationEndOutcome::NothingToEnd));
        let row = stored_check(&pool).await?.unwrap_or_default();
        assert_eq!(row["version"], 1);
        assert_eq!(row["rotationKeyCheck"], Value::Null);
        assert_eq!(row["_id"], Uuid::nil().to_string());
        assert!(reads_check(
            row["keyCheck"].as_str().unwrap_or_default(),
            "key-one"
        ));

        let again = check_at_boot(&pool, &key, InstallKind::Unknown, false).await?;
        assert_eq!(again.result.verdict, Verdict::Matches);
        assert!(!again.wrote_check);

        // Another key is refused, unless that is allowed.
        let wrong = encryption("key-two", None);
        let refused =
            check_at_boot(&pool, &wrong, InstallKind::DockerComposeQuickstart, false).await;
        assert_eq!(
            refused.err(),
            Some(format!(
                "{ENCRYPTION_SECRET_MISMATCH_PROBLEM} OneUptime did not start."
            ))
        );
        let allowed = check_at_boot(
            &pool,
            &EncryptionSettings {
                allow_mismatch: true,
                ..wrong
            },
            InstallKind::Unknown,
            false,
        )
        .await?;
        assert_eq!(allowed.result.verdict, Verdict::DoesNotMatch);
        assert_eq!(allowed.rotation, None);

        // The key it replaces reads it while a rotation is under way.
        let rotating = encryption("key-two", Some("key-one"));
        let rotated = check_at_boot(&pool, &rotating, InstallKind::Unknown, false).await?;
        assert_eq!(rotated.result.verdict, Verdict::Matches);
        assert_eq!(rotated.rotation, Some(RotationEndOutcome::PreviousKeySet));
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_sample_that_does_not_read_is_said_and_never_written_down() -> TestResult {
        ou_testkit::trace_everything();
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        sqlx::query("UPDATE \"GlobalConfig\" SET \"smtpPassword\" = $1, \"twilioAuthToken\" = $2")
            .bind(encrypt("smtp", "key-one"))
            .bind(encrypt("twilio", "key-zero"))
            .execute(&pool)
            .await?;
        let report = check_at_boot(
            &pool,
            &encryption("key-one", None),
            InstallKind::Unknown,
            false,
        )
        .await?;
        assert_eq!(report.result.verdict, Verdict::SampleDoesNotMatch);
        assert_eq!(
            report.result.sample,
            Some(SampleCount { read: 1, unread: 1 })
        );
        assert!(!report.wrote_check);
        // While a rotation is under way, a sample the keys read is not written down either.
        let rotating = check_at_boot(
            &pool,
            &encryption("key-one", Some("key-zero")),
            InstallKind::Unknown,
            false,
        )
        .await?;
        assert_eq!(rotating.result.verdict, Verdict::SampleMatches);
        assert!(!rotating.wrote_check);
        assert_eq!(stored_check(&pool).await?, None);

        // Out of time before the first column: nothing could be read.
        let (values, unread) = read_sample(&pool, Duration::ZERO).await;
        assert!(values.is_empty());
        assert_eq!(unread.as_deref(), Some("it took too long"));

        // Three a column, and at most twelve.
        sqlx::query(
            "DO $body$ DECLARE c record; BEGIN \
               FOR c IN SELECT conname FROM pg_constraint WHERE conrelid = '\"GlobalConfig\"'::regclass AND contype = 'u' LOOP \
                 EXECUTE format('ALTER TABLE \"GlobalConfig\" DROP CONSTRAINT %I', c.conname); \
               END LOOP; \
             END $body$",
        )
        .execute(&pool)
        .await?;
        for _ in 0..2 {
            sqlx::query(
                "INSERT INTO \"GlobalConfig\" SELECT (jsonb_populate_record(NULL::\"GlobalConfig\", to_jsonb(g) || jsonb_build_object('_id', uuid_generate_v4()))).* FROM \"GlobalConfig\" g LIMIT 1",
            )
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            "UPDATE \"GlobalConfig\" SET \"smtpPassword\" = $1, \"smtpClientSecret\" = $1, \"twilioAuthToken\" = $1, \"callAndSmsGatewaySecret\" = $1, \"smsProviderSecrets\" = $1",
        )
        .bind(encrypt("value", "key-one"))
        .execute(&pool)
        .await?;
        let (values, unread) = read_sample(&pool, KEY_CHECK_SAMPLE_TIME_BUDGET).await;
        assert_eq!(values.len(), KEY_CHECK_SAMPLE_SIZE);
        assert_eq!(unread, None);
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_database_that_cannot_be_asked_is_said_and_not_refused() -> TestResult {
        ou_testkit::trace_everything();
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let key = encryption("key-one", None);
        // No table for the check.
        let unread = check_at_boot(&pool, &key, InstallKind::Unknown, false).await?;
        assert_eq!(unread.result.verdict, Verdict::Unknown);
        assert!(unread
            .result
            .reason
            .as_deref()
            .is_some_and(|reason| reason
                .starts_with("the InstanceEncryptionKeyCheck table could not be read: ")));
        // The table, and no table to sample.
        sqlx::query(
            "CREATE TABLE \"InstanceEncryptionKeyCheck\" (\"_id\" uuid PRIMARY KEY, \"keyCheck\" varchar(500) NOT NULL, \"rotationKeyCheck\" varchar(500), \"version\" integer NOT NULL)",
        )
        .execute(&pool)
        .await?;
        let unsampled = check_at_boot(&pool, &key, InstallKind::Unknown, false).await?;
        // With the first table that is not there.
        assert!(unsampled
            .result
            .reason
            .as_deref()
            .is_some_and(
                |reason| reason.starts_with("no stored value could be read to sample: ")
                    && reason.contains("does not exist")
            ));
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_check_that_cannot_be_written_or_read_back_is_said() -> TestResult {
        ou_testkit::trace_everything();
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        let key = encryption("key-one", None);
        refuse(&pool, "InstanceEncryptionKeyCheck", "INSERT").await?;
        let unwritten = check_at_boot(&pool, &key, InstallKind::Unknown, false).await?;
        assert_eq!(unwritten.result.verdict, Verdict::Unknown);
        assert!(unwritten
            .result
            .reason
            .as_deref()
            .is_some_and(|reason| reason.starts_with("the check could not be written: ")));
        assert!(!unwritten.wrote_check);
        allow(&pool, "InstanceEncryptionKeyCheck", "INSERT").await?;

        // A check that reads back empty.
        sqlx::query(
            "CREATE FUNCTION ou_test_blank() RETURNS trigger LANGUAGE plpgsql AS $body$ BEGIN NEW.\"keyCheck\" := ''; RETURN NEW; END $body$",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "CREATE TRIGGER ou_test_blank BEFORE INSERT ON \"InstanceEncryptionKeyCheck\" FOR EACH ROW EXECUTE FUNCTION ou_test_blank()",
        )
        .execute(&pool)
        .await?;
        let unread = check_at_boot(&pool, &key, InstallKind::Unknown, false).await?;
        assert_eq!(
            unread.result.reason.as_deref(),
            Some("the check could not be read back after it was written")
        );
        assert!(unread.wrote_check);

        // Another process, with another key, wrote its check first: theirs
        // is the one read back, and this key does not read it.
        let theirs = encrypt(ENCRYPTION_KEY_CHECK_TEXT, "key-two");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE OR REPLACE FUNCTION ou_test_blank() RETURNS trigger LANGUAGE plpgsql AS $body$ BEGIN NEW.\"keyCheck\" := '{theirs}'; RETURN NEW; END $body$",
        )))
        .execute(&pool)
        .await?;
        sqlx::query("DELETE FROM \"InstanceEncryptionKeyCheck\"")
            .execute(&pool)
            .await?;
        let (raced, wrote) = check(&pool, &key, false).await;
        assert_eq!(raced.verdict, Verdict::DoesNotMatch);
        assert!(wrote);
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_finished_rotation_is_ended_once() -> TestResult {
        ou_testkit::trace_everything();
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        let key = encryption("key-two", None);
        // No check yet: no rotation either.
        assert_eq!(
            end_rotation_if_over(&pool, &key).await,
            RotationEndOutcome::NothingToEnd
        );
        let new_check = encrypt(ENCRYPTION_KEY_CHECK_TEXT, "key-two");
        sqlx::query(
            "INSERT INTO \"InstanceEncryptionKeyCheck\" (\"_id\", \"keyCheck\", \"version\") VALUES ($1, $2, 1)",
        )
        .bind(Uuid::nil())
        .bind(&new_check)
        .execute(&pool)
        .await?;
        let set_rotation = "UPDATE \"InstanceEncryptionKeyCheck\" SET \"rotationKeyCheck\" = $1";
        let list = "INSERT INTO \"EncryptionSecretPendingRehash\" (\"version\", \"credentialTable\", \"credentialColumn\", \"credentialId\") VALUES (1, 'User', 'password', uuid_generate_v4())";

        // Nothing listed: said as info.
        sqlx::query(sqlx::AssertSqlSafe(set_rotation))
            .bind(&new_check)
            .execute(&pool)
            .await?;
        let ended = check_at_boot(&pool, &key, InstallKind::Unknown, false).await?;
        assert_eq!(ended.rotation, Some(RotationEndOutcome::Ended));
        // Values still listed: forgotten, and warned of.
        sqlx::query(sqlx::AssertSqlSafe(set_rotation))
            .bind(&new_check)
            .execute(&pool)
            .await?;
        sqlx::query(sqlx::AssertSqlSafe(list))
            .execute(&pool)
            .await?;
        assert_eq!(
            end_rotation_if_over(&pool, &key).await,
            RotationEndOutcome::Ended
        );
        let listed: i64 =
            sqlx::query_scalar("SELECT count(*) FROM \"EncryptionSecretPendingRehash\"")
                .fetch_one(&pool)
                .await?;
        assert_eq!(listed, 0);
        let check: Option<String> =
            sqlx::query_scalar("SELECT \"rotationKeyCheck\" FROM \"InstanceEncryptionKeyCheck\"")
                .fetch_one(&pool)
                .await?;
        assert_eq!(check, None);
        assert_eq!(
            end_rotation_if_over(&pool, &key).await,
            RotationEndOutcome::NothingToEnd
        );
        // A rotation check the key does not read is no finished rotation.
        sqlx::query(sqlx::AssertSqlSafe(set_rotation))
            .bind(encrypt(ENCRYPTION_KEY_CHECK_TEXT, "key-one"))
            .execute(&pool)
            .await?;
        assert_eq!(
            end_rotation_if_over(&pool, &key).await,
            RotationEndOutcome::NothingToEnd
        );

        // Another process ended it first.
        sqlx::query(sqlx::AssertSqlSafe(set_rotation))
            .bind(&new_check)
            .execute(&pool)
            .await?;
        assert_eq!(end_rotation(&pool, "another check").await?, None);
        sqlx::query(
            "CREATE FUNCTION ou_test_skip() RETURNS trigger LANGUAGE plpgsql AS $body$ BEGIN RETURN NULL; END $body$",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "CREATE TRIGGER ou_test_skip BEFORE UPDATE ON \"InstanceEncryptionKeyCheck\" FOR EACH ROW EXECUTE FUNCTION ou_test_skip()",
        )
        .execute(&pool)
        .await?;
        assert_eq!(
            end_rotation_if_over(&pool, &key).await,
            RotationEndOutcome::EndedElsewhere
        );
        sqlx::query("DROP TRIGGER ou_test_skip ON \"InstanceEncryptionKeyCheck\"")
            .execute(&pool)
            .await?;

        // What cannot be done is tried again at the next start.
        sqlx::query("DROP TABLE \"EncryptionSecretPendingRehash\"")
            .execute(&pool)
            .await?;
        assert_eq!(
            end_rotation_if_over(&pool, &key).await,
            RotationEndOutcome::Failed
        );
        sqlx::query("DROP TABLE \"InstanceEncryptionKeyCheck\"")
            .execute(&pool)
            .await?;
        assert_eq!(
            end_rotation_if_over(&pool, &key).await,
            RotationEndOutcome::Failed
        );
        pool.close().await;
        Ok(())
    }

    fn settings(secret: &str, previous: Option<&str>) -> EncryptionSettings {
        EncryptionSettings {
            secret: secret.to_string(),
            previous: previous.map(str::to_string),
            allow_mismatch: false,
            is_insecure: false,
        }
    }

    #[test]
    fn a_stored_check_is_read_with_the_key_or_the_one_it_replaces() {
        let check = encrypt(ENCRYPTION_KEY_CHECK_TEXT, "key-one");
        assert_eq!(
            read_stored_check(&check, &settings("key-one", None)).verdict,
            Verdict::Matches
        );
        assert_eq!(
            read_stored_check(&check, &settings("key-two", None)).verdict,
            Verdict::DoesNotMatch
        );
        assert_eq!(
            read_stored_check(&check, &settings("key-two", Some("key-one"))).verdict,
            Verdict::Matches
        );
        // A value the key reads that is not the check text is no match.
        let other = encrypt("something else", "key-one");
        assert_eq!(
            read_stored_check(&other, &settings("key-one", None)).verdict,
            Verdict::DoesNotMatch
        );
    }

    #[test]
    fn a_sample_counts_what_the_keys_read() {
        let values = vec![
            encrypt("smtp", "key-one"),
            encrypt("twilio", "key-zero"),
            "U2FsdGVkX1not-base64".to_string(),
        ];
        assert_eq!(
            judge_sample(&values, &settings("key-one", Some("key-zero"))),
            KeyCheckResult {
                verdict: Verdict::SampleDoesNotMatch,
                sample: Some(SampleCount { read: 2, unread: 1 }),
                reason: None
            }
        );
        assert_eq!(
            judge_sample(&values[..1], &settings("key-one", None)).verdict,
            Verdict::SampleMatches
        );
        assert_eq!(
            judge_sample(&[], &settings("key-one", None)).sample,
            Some(SampleCount { read: 0, unread: 0 })
        );
    }

    #[test]
    fn a_start_does_what_the_node_release_does_with_each_verdict() {
        let mismatch = KeyCheckResult::of(Verdict::DoesNotMatch);
        let refused = boot_action(&mismatch, false, InstallKind::Kubernetes);
        assert!(refused.refuses_to_start);
        assert_eq!(
            refused.log,
            Some((
                LogLevel::Error,
                format!("{ENCRYPTION_SECRET_MISMATCH_PROBLEM} {MISMATCH_FIX} OneUptime did not start, so nothing is written with the wrong key. To start it with this key anyway, set ALLOW_ENCRYPTION_SECRET_MISMATCH to true.")
            ))
        );
        let allowed = boot_action(&mismatch, true, InstallKind::DockerComposeQuickstart);
        assert!(!allowed.refuses_to_start);
        assert!(allowed.log.as_ref().is_some_and(|(level, message)| {
            *level == LogLevel::Error
                && message.contains(MISMATCH_FIX_ON_QUICKSTART)
                && message.contains("(Adopt ENCRYPTION_SECRET on OneUptime Health)")
        }));
        let allowed_elsewhere = boot_action(&mismatch, true, InstallKind::DockerCompose);
        assert!(allowed_elsewhere
            .log
            .is_some_and(|(_, message)| message.contains(ADOPT_STEP)));

        let sampled = KeyCheckResult {
            verdict: Verdict::SampleDoesNotMatch,
            sample: Some(SampleCount { read: 2, unread: 1 }),
            reason: None,
        };
        let action = boot_action(&sampled, false, InstallKind::Unknown);
        assert!(!action.refuses_to_start);
        assert!(action.log.is_some_and(|(_, message)| message
            .ends_with("(1 of 3 stored values sampled do not decrypt with it.)")));
        let unsampled = KeyCheckResult::of(Verdict::SampleDoesNotMatch);
        assert!(boot_action(&unsampled, false, InstallKind::Unknown)
            .log
            .is_some_and(|(_, message)| message
                .ends_with("(0 of 0 stored values sampled do not decrypt with it.)")));

        assert_eq!(
            boot_action(&KeyCheckResult::unknown("why".into()), false, InstallKind::Unknown).log,
            Some((
                LogLevel::Warn,
                "OneUptime could not check whether ENCRYPTION_SECRET is the key this database was encrypted with: why.".to_string()
            ))
        );
        assert_eq!(
            boot_action(&KeyCheckResult::of(Verdict::Unknown), false, InstallKind::Unknown).log,
            Some((
                LogLevel::Warn,
                "OneUptime could not check whether ENCRYPTION_SECRET is the key this database was encrypted with.".to_string()
            ))
        );
        for quiet in [Verdict::Matches, Verdict::SampleMatches] {
            assert_eq!(
                boot_action(&KeyCheckResult::of(quiet), false, InstallKind::Unknown),
                BootAction {
                    refuses_to_start: false,
                    log: None
                }
            );
        }
    }

    #[test]
    fn ciphertexts_are_taken_out_of_reasons() {
        assert_eq!(
            reason_of("bad value U2FsdGVkX1abc+/= near U2FsdGVkX1 end"),
            "bad value [ciphertext] near [ciphertext] end"
        );
        assert_eq!(reason_of("nothing"), "nothing");
    }

    #[test]
    fn the_rotation_ended_line_counts_as_the_node_release_counts() {
        assert!(rotation_ended_line(0).ends_with("had been hashed again with ENCRYPTION_SECRET."));
        assert!(rotation_ended_line(1).contains(" 1 password, API key or token it listed"));
        assert!(
            rotation_ended_line(1234).contains(" 1,234 passwords, API keys or tokens it listed")
        );
        assert_eq!(with_thousands(1_234_567), "1,234,567");
        assert_eq!(with_thousands(999), "999");
    }

    #[test]
    fn credentials_are_sampled_first() {
        let columns = sample_columns();
        assert_eq!(
            columns.first().map(|(table, _)| *table),
            Some("GlobalConfig")
        );
        assert!(columns.contains(&("GlobalConfig", "smtpPassword")));
        assert!(columns.contains(&("LlmProvider", "apiKey")));
        assert!(columns.contains(&("Runner", "key")));
        let ranked: Vec<usize> = columns
            .iter()
            .map(|(table, _)| {
                KEY_CHECK_SAMPLE_FIRST_TABLES
                    .iter()
                    .position(|first| first == table)
                    .unwrap_or(KEY_CHECK_SAMPLE_FIRST_TABLES.len())
            })
            .collect();
        assert!(ranked.windows(2).all(|pair| pair[0] <= pair[1]));
        assert_eq!(quote_identifier("a\"b"), "\"a\"\"b\"");
    }

    #[test]
    fn results_serialize_as_the_report_shows_them() -> Result<(), serde_json::Error> {
        let report = KeyCheckReport {
            result: judge_sample(&[], &settings("key-one", None)),
            wrote_check: true,
            rotation: Some(RotationEndOutcome::NothingToEnd),
        };
        assert_eq!(
            serde_json::to_value(&report)?,
            serde_json::json!({
                "verdict": "sample-matches",
                "sample": {"read": 0, "unread": 0},
                "wroteCheck": true,
                "rotation": "nothing-to-end"
            })
        );
        assert_eq!(
            health_answer(&KeyCheckResult::of(Verdict::Matches)),
            "matches"
        );
        assert_eq!(
            health_answer(&KeyCheckResult::of(Verdict::SampleMatches)),
            "matches"
        );
        assert_eq!(
            health_answer(&KeyCheckResult::of(Verdict::DoesNotMatch)),
            "mismatch"
        );
        assert_eq!(
            health_answer(&KeyCheckResult::of(Verdict::SampleDoesNotMatch)),
            "mismatch"
        );
        assert_eq!(
            health_answer(&KeyCheckResult::unknown("offline".to_string())),
            "unknown"
        );
        Ok(())
    }

    #[tokio::test]
    async fn read_for_health_handles_missing_stored_present_and_unreachable_db(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let enc = settings("health-check-key", None);
        // 1. No stored check row yet -> falls back to sample_or_unknown (matches on empty DB).
        let before = read_for_health(&pool, &enc).await;
        assert_eq!(health_answer(&before), "matches");
        assert_eq!(before.verdict, Verdict::SampleMatches);

        // 2. Write stored check via check_at_boot -> read_for_health reads stored check directly.
        let startup = check_at_boot(&pool, &enc, InstallKind::DockerCompose, false).await?;
        assert!(startup.wrote_check);
        let stored_ok = read_for_health(&pool, &enc).await;
        assert_eq!(stored_ok.verdict, Verdict::Matches);
        assert_eq!(health_answer(&stored_ok), "matches");
        let wrong_key = read_for_health(&pool, &settings("wrong-key", None)).await;
        assert_eq!(wrong_key.verdict, Verdict::DoesNotMatch);
        assert_eq!(health_answer(&wrong_key), "mismatch");

        // 3. Closed pool -> returns Unknown rather than panicking or matching.
        pool.close().await;
        let offline = read_for_health(&pool, &enc).await;
        assert_eq!(offline.verdict, Verdict::Unknown);
        assert_eq!(health_answer(&offline), "unknown");
        Ok(())
    }
}
