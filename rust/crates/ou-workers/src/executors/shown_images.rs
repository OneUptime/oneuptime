//! THE IMAGES SHOWN BY RECORDS THAT A SERVER OF THE RELEASE BEFORE SAVED WHILE THE UPGRADE
//! ROLLED OUT, RECORDED A DAY LATER (Node's `ShownImagesMissedDuringUpgrade`, #11554).
//!
//! A private inline image's address opens it only for its uploader and for the people who may
//! read a record that shows it, and the image route finds those records in `ShownImage`. Every
//! write fills it, and the backfill (`BackfillShownImages1809187821479`) filled it once for the
//! records already there. A record a server of the release before saved after the backfill read
//! its table got no row: its newly pasted image opened for its uploader alone.
//!
//! So `ShownImages:RecordMissedDuringUpgrade`, a day after a server of this release first ran it
//! ([`SETTLE_PERIOD`], long past any rolling upgrade), reads every record saved since
//! [`SAVED_SINCE`] again, and records the images each shows by the rule the backfill and every
//! write follow: a file of the record's own project, not deleted, that the record's text names
//! by its address now, of a record not deleted. A row opens nothing by itself: every request for
//! an image reads each record the rows name again, as the person asking.
//!
//! Each table is read in one statement, on a connection of its own outside the app's pool, within
//! the run's time limit and a lock timeout of its own, so a table a migration is changing is left
//! for the next run. Each table read is recorded ([`table_marker`]), so it is read once, and once
//! every table is, [`RECORDED_MARKER`]: every run after it is one read of the `DataMigrations`
//! table. A table whose read fails is logged and read again at the next run; the others go on. A
//! row written twice is nothing (`ON CONFLICT DO NOTHING`), so two runs at once write each row
//! once.

use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_db_pg::metadata::{find_column, find_table};
use sqlx::{Connection, PgConnection, PgPool, Row};
use uuid::Uuid;

use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};

/// What the job is called, in the log and in each of its markers (`RECORD_MISSED_JOB_NAME`).
pub const RECORD_MISSED_JOB_NAME: &str = "ShownImages:RecordMissedDuringUpgrade";

/// Recorded at the job's first run on a server of this release: the day's wait starts.
pub const FIRST_RUN_MARKER: &str = "ShownImages:RecordMissedDuringUpgrade:FirstRun";

/// Recorded once every table is read: from then on every run does nothing.
pub const RECORDED_MARKER: &str = RECORD_MISSED_JOB_NAME;

/// Records saved since this are read again: builds recorded `ShownImage` rows from
/// 2026-11-28 (#11528), and a week before leaves room for a database clock that is behind.
pub const SAVED_SINCE: &str = "2026-11-21T00:00:00.000Z";

/// How long after the first run the tables are read: long past any rolling upgrade, so no
/// server of the release before can still be saving (`SETTLE_PERIOD_MS`).
pub const SETTLE_PERIOD: Duration = Duration::from_secs(24 * 60 * 60);

/// The longest one table's read may take: a sequential read of tens of gigabytes.
pub const TABLE_STATEMENT_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// How long a table's read waits for a lock before it is left for the next run.
pub const LOCK_TIMEOUT: Duration = Duration::from_secs(3);

/// A table's read is started only with at least this much of the run left.
pub const MIN_STATEMENT_TIME: Duration = Duration::from_secs(60);

/// How much longer than its statement timeout the connection waits for an answer: the database
/// stops the statement first, and says why.
pub const CLIENT_TIMEOUT_MARGIN: Duration = Duration::from_secs(15);

/// How the connection the tables are read on names itself to the database.
pub const APPLICATION_NAME: &str = "oneuptime-shown-images";

/// An inline image's address, capturing its token (`SHOWN_IMAGE_TOKEN_PATTERN`).
pub const SHOWN_IMAGE_TOKEN_PATTERN: &str = "/file/image/access-token/([a-fA-F0-9]+)";

/// A table whose records show images, the columns they show them in, and the column naming
/// the record's project (`ShownImageSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShownImageSource {
    /// The table.
    pub table: &'static str,
    /// Its columns that can show images.
    pub columns: &'static [&'static str],
    /// The column naming the record's project: `projectId` but on `Project`.
    pub tenant_column: &'static str,
}

const fn source(table: &'static str, columns: &'static [&'static str]) -> ShownImageSource {
    ShownImageSource {
        table,
        columns,
        tenant_column: "projectId",
    }
}

/// The tables and columns the backfill read (`SHOWN_IMAGE_SOURCES` of
/// `1809187821479-BackfillShownImages.ts`): each table whose records can show images, but the
/// feeds and the state and status timelines, which OneUptime writes itself.
pub const SHOWN_IMAGE_SOURCES: &[ShownImageSource] = &[
    source(
        "Alert",
        &[
            "description",
            "rootCause",
            "remediationNotes",
            "customFields",
        ],
    ),
    source(
        "AlertEpisode",
        &["description", "rootCause", "remediationNotes"],
    ),
    source("AlertEpisodeInternalNote", &["note"]),
    source("AlertInternalNote", &["note"]),
    source("AlertNoteTemplate", &["note"]),
    source("AutoRemediationRule", &["aiContext"]),
    source("DataAsset", &["description"]),
    source("DataPipeline", &["description"]),
    source(
        "DataSecurityAiProposal",
        &[
            "changeMarkdown",
            "reasonMarkdown",
            "proofMarkdown",
            "undoMarkdown",
        ],
    ),
    source("Form", &["description", "successMessage"]),
    source(
        "Incident",
        &[
            "description",
            "rootCause",
            "postmortemNote",
            "remediationNotes",
            "customFields",
        ],
    ),
    source(
        "IncidentEpisode",
        &[
            "description",
            "rootCause",
            "remediationNotes",
            "postmortemNote",
        ],
    ),
    source("IncidentEpisodeInternalNote", &["note"]),
    source("IncidentEpisodePublicNote", &["note", "pendingNote"]),
    source("IncidentInternalNote", &["note"]),
    source("IncidentNoteTemplate", &["note"]),
    source("IncidentPostmortemActionItem", &["description"]),
    source("IncidentPostmortemTemplate", &["postmortemNote"]),
    source("IncidentPublicNote", &["note", "pendingNote"]),
    source(
        "IncidentSlaRule",
        &["internalNoteReminderTemplate", "publicNoteReminderTemplate"],
    ),
    source("IncidentTemplate", &["description", "customFields"]),
    source("InventoryItem", &["customFields"]),
    source("Monitor", &["monitorSteps", "customFields"]),
    source("MonitorTemplate", &["monitorSteps", "customFields"]),
    source("OnCallDutyPolicy", &["customFields"]),
    ShownImageSource {
        table: "Project",
        columns: &["aiContext"],
        tenant_column: "_id",
    },
    source("ProjectUserProfile", &["customFields"]),
    source("ScheduledMaintenance", &["description", "customFields"]),
    source("ScheduledMaintenanceInternalNote", &["note"]),
    source("ScheduledMaintenanceNoteTemplate", &["note"]),
    source("ScheduledMaintenancePublicNote", &["note", "pendingNote"]),
    source(
        "ScheduledMaintenanceTemplate",
        &["description", "customFields"],
    ),
    source(
        "SecurityCase",
        &[
            "description",
            "closingNote",
            "aiTriageReport",
            "customFields",
        ],
    ),
    source("SecurityCaseNote", &["note"]),
    source("SecurityCaseNoteTemplate", &["note"]),
    source("SecurityDetection", &["description"]),
    source("SecurityPlaybook", &["steps"]),
    source(
        "ServiceLevelObjectiveBurnRateRule",
        &[
            "alertDescriptionTemplate",
            "alertRemediationNotes",
            "incidentDescriptionTemplate",
            "incidentRemediationNotes",
        ],
    ),
    source(
        "ServiceLevelObjectiveErrorBudgetPolicyTier",
        &[
            "whatWeDo",
            "alertDescriptionTemplate",
            "alertRemediationNotes",
            "incidentDescriptionTemplate",
            "incidentRemediationNotes",
        ],
    ),
    source("StatusPage", &["overviewPageDescription", "customFields"]),
    source("StatusPageAnnouncement", &["description"]),
    source("StatusPageAnnouncementTemplate", &["description"]),
    source("StatusPageGroup", &["description"]),
    source("StatusPageResource", &["displayDescription"]),
    source("StatusPageSubscriber", &["internalNote"]),
    source("Team", &["customFields"]),
];

/// Where a run stopped (`RecordMissedOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordMissedOutcome {
    /// Every table read before, and recorded so: nothing left to do, ever.
    AlreadyRecorded,
    /// Within the day after the first run: a server of the release before may still be saving.
    Waiting,
    /// Every table read now, and recorded so.
    Recorded,
    /// Some tables read, or none; the rest wait for the next run.
    NotDoneYet,
}

/// A table's marker: `ShownImages:RecordMissedDuringUpgrade:Incident` (`getTableMarkerName`).
pub fn table_marker(table: &str) -> String {
    format!("{RECORD_MISSED_JOB_NAME}:{table}")
}

/// A table a run reads, with the columns of it this server's schema still has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRead {
    /// The table.
    pub table: &'static str,
    /// Its columns that can show images, still there.
    pub columns: Vec<&'static str>,
    /// The column naming the record's project.
    pub tenant_column: &'static str,
}

/// The tables and columns a run reads (`getSources`): the backfill's, as far as this server's
/// schema still has them - a table, its project in the same column, and the columns of it
/// that are still there; a table none of whose columns is, is left out. Today that is the
/// backfill's list whole.
pub fn sources() -> Vec<SourceRead> {
    SHOWN_IMAGE_SOURCES
        .iter()
        .filter_map(|source| {
            let table = find_table(source.table)?;
            find_column(table, source.tenant_column)?;
            let columns: Vec<&'static str> = source
                .columns
                .iter()
                .copied()
                .filter(|column| find_column(table, column).is_some())
                .collect();
            (!columns.is_empty()).then_some(SourceRead {
                table: source.table,
                columns,
                tenant_column: source.tenant_column,
            })
        })
        .collect()
}

/// One table's records saved since `$1`, each with the images of its own project its text
/// names, recorded (`getRecordMissedSql`): the backfill's statement for that table, with the
/// records saved before `$1` left out before their text is read. Answers how many rows it
/// wrote.
pub fn record_missed_sql(source: &SourceRead) -> String {
    let table = source.table;
    let tenant = source.tenant_column;
    let text = format!(
        "concat_ws(' ', {})",
        source
            .columns
            .iter()
            .map(|column| format!(r#""{column}"::text"#))
            .collect::<Vec<_>>()
            .join(", ")
    );
    format!(
        r#"WITH "recorded" AS (INSERT INTO "ShownImage" ("projectId", "fileId", "recordTableName", "recordId", "version") SELECT DISTINCT "shown"."projectId", "file"."_id", "shown"."recordTableName", "shown"."recordId", 1 FROM (SELECT "{tenant}" AS "projectId", '{table}'::text AS "recordTableName", "_id" AS "recordId", (regexp_matches({text}, '{SHOWN_IMAGE_TOKEN_PATTERN}', 'g'))[1] AS "token" FROM "{table}" WHERE "deletedAt" IS NULL AND "updatedAt" >= $1::timestamptz AND {text} LIKE '%/file/image/access-token/%') AS "shown" INNER JOIN "File" AS "file" ON "file"."imageAccessToken" = "shown"."token" AND "file"."projectId" = "shown"."projectId" AND "file"."deletedAt" IS NULL WHERE "shown"."projectId" IS NOT NULL ON CONFLICT ("fileId", "recordTableName", "recordId") DO NOTHING RETURNING 1) SELECT count(*)::int AS "recorded" FROM "recorded""#
    )
}

/// How long the next table's read may take (`getStatementTimeoutInMs`):
/// [`TABLE_STATEMENT_TIMEOUT`], within what is left of the run. `None` when too little is left
/// to start one: the next run reads it.
pub fn statement_timeout(deadline: &JobDeadline, now: DateTime<Utc>) -> Option<Duration> {
    if deadline.has_passed() {
        return None;
    }
    let Some(remaining) = deadline.remaining_ms(now) else {
        return Some(TABLE_STATEMENT_TIMEOUT);
    };
    let usable = Duration::from_millis(remaining).checked_sub(CLIENT_TIMEOUT_MARGIN)?;
    (usable >= MIN_STATEMENT_TIME).then(|| usable.min(TABLE_STATEMENT_TIMEOUT))
}

/// The markers recorded, of these names: when each was first recorded (`readMarkers`).
async fn read_markers(
    pool: &PgPool,
    names: &[String],
) -> Result<HashMap<String, DateTime<Utc>>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "name", MIN("executedAt") AS "executedAt" FROM "DataMigrations"
           WHERE "name" = ANY($1::text[]) AND "executed" = true AND "deletedAt" IS NULL
           GROUP BY "name""#,
    )
    .bind(names)
    .fetch_all(pool)
    .await?;
    let mut found = HashMap::new();
    for row in rows {
        let name: String = row.try_get("name")?;
        let at: Option<DateTime<Utc>> = row.try_get("executedAt")?;
        if let Some(at) = at {
            found.insert(name, at);
        }
    }
    Ok(found)
}

/// A marker in the `DataMigrations` table, as the data migration runner records a migration
/// (`recordMarker`).
async fn record_marker(pool: &PgPool, name: &str, at: DateTime<Utc>) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "DataMigrations"
           ("_id", "createdAt", "updatedAt", "version", "name", "executed", "executedAt")
           VALUES ($1, NOW(), NOW(), 1, $2, TRUE, $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(name)
    .bind(at)
    .execute(pool)
    .await
    .map(|_| ())
}

/// One table's statement on a connection of its own (`runOnOwnConnection`: the app's server,
/// user and TLS, outside its pool), closed afterwards whatever happened. The connection waits a
/// little longer than the statement timeout, so the database stops the statement and says why.
/// How many rows it wrote.
async fn run_on_own_connection(
    pool: &PgPool,
    sql: &str,
    statement_timeout: Duration,
) -> Result<i64, sqlx::Error> {
    let options = pool
        .connect_options()
        .as_ref()
        .clone()
        .application_name(APPLICATION_NAME);
    let read = async {
        let mut connection = PgConnection::connect_with(&options).await?;
        let recorded = run_in_transaction(&mut connection, sql, statement_timeout).await;
        if let Err(error) = connection.close().await {
            tracing::debug!(%error, "{RECORD_MISSED_JOB_NAME}: closing its connection failed");
        }
        recorded
    };
    tokio::time::timeout(statement_timeout + CLIENT_TIMEOUT_MARGIN, read)
        .await
        .unwrap_or_else(|_| Err(std::io::Error::from(std::io::ErrorKind::TimedOut).into()))
}

/// The statement in a transaction of its own, whose statement and lock timeouts are set on it
/// alone (`runInTransaction`); rolled back if it fails. How many rows it wrote.
async fn run_in_transaction(
    connection: &mut PgConnection,
    sql: &str,
    statement_timeout: Duration,
) -> Result<i64, sqlx::Error> {
    let mut transaction = connection.begin().await?;
    for (setting, timeout) in [
        ("statement_timeout", statement_timeout),
        ("lock_timeout", LOCK_TIMEOUT),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SET LOCAL {setting} = {}",
            timeout.as_millis().max(1)
        )))
        .execute(&mut *transaction)
        .await?;
    }
    let recorded: i32 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(SAVED_SINCE)
        .fetch_one(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(i64::from(recorded))
}

/// One run (`ShownImagesMissedDuringUpgrade.run`): records the first run, waits out the day
/// after it, then reads each table not read yet, as far as the run's deadline goes, and once
/// every table is read, records [`RECORDED_MARKER`]. A table whose read fails is logged and
/// left for the next run. Answers where it stopped, and how many rows it recorded.
///
/// # Errors
///
/// Only when the markers cannot be read or written.
pub async fn record_missed(
    pool: &PgPool,
    now: DateTime<Utc>,
    deadline: &JobDeadline,
) -> Result<(RecordMissedOutcome, u64), sqlx::Error> {
    let sources = sources();
    let mut names = vec![RECORDED_MARKER.to_string(), FIRST_RUN_MARKER.to_string()];
    names.extend(sources.iter().map(|source| table_marker(source.table)));
    let markers = read_markers(pool, &names).await?;
    if markers.contains_key(RECORDED_MARKER) {
        return Ok((RecordMissedOutcome::AlreadyRecorded, 0));
    }
    let Some(first_run_at) = markers.get(FIRST_RUN_MARKER).copied() else {
        record_marker(pool, FIRST_RUN_MARKER, now).await?;
        tracing::info!(
            "{RECORD_MISSED_JOB_NAME}: the first run on a server of this release. A day from now, once no server of the release before can still be saving, the records saved since {SAVED_SINCE} are read again, and the images each shows are recorded for the people who may read it."
        );
        return Ok((RecordMissedOutcome::Waiting, 0));
    };
    let settled = (now - first_run_at)
        .to_std()
        .is_ok_and(|waited| waited >= SETTLE_PERIOD);
    if !settled {
        return Ok((RecordMissedOutcome::Waiting, 0));
    }
    let mut is_done = true;
    let mut recorded: u64 = 0;
    for source in &sources {
        let marker = table_marker(source.table);
        if markers.contains_key(&marker) {
            continue;
        }
        let Some(timeout) = statement_timeout(deadline, Utc::now()) else {
            is_done = false;
            break;
        };
        match run_on_own_connection(pool, &record_missed_sql(source), timeout).await {
            Ok(rows) => {
                recorded = recorded.saturating_add(u64::try_from(rows).unwrap_or(0));
                record_marker(pool, &marker, now).await?;
            }
            Err(error) => {
                is_done = false;
                tracing::error!(
                    %error,
                    "{RECORD_MISSED_JOB_NAME}: could not read the {} records saved since {SAVED_SINCE}; the next run reads them again, and the other tables go on.",
                    source.table
                );
            }
        }
    }
    if !is_done {
        return Ok((RecordMissedOutcome::NotDoneYet, recorded));
    }
    record_marker(pool, RECORDED_MARKER, now).await?;
    tracing::info!(
        "{RECORD_MISSED_JOB_NAME}: every record saved since {SAVED_SINCE} is read again, and the images it shows are recorded ({recorded} more in this run): a record a server of the release before saved while the upgrade rolled out shows its images to the people who may read it (#11554)."
    );
    Ok((RecordMissedOutcome::Recorded, recorded))
}

/// `ShownImages:RecordMissedDuringUpgrade` (`run_on_startup: true`): [`record_missed`] now, its
/// count of rows recorded.
///
/// # Errors
///
/// When its markers cannot be read or written: the next run tries again.
pub async fn record_missed_shown_images(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    let (_, recorded) = record_missed(&deps.pool, Utc::now(), deadline)
        .await
        .map_err(failed)?;
    Ok(recorded)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Today the tables read are the backfill's list whole. A release that drops a table or a
    /// column of it leaves it out here, and changes this.
    #[test]
    fn every_table_and_column_the_backfill_read_is_read() {
        let read = sources();
        assert_eq!(read.len(), SHOWN_IMAGE_SOURCES.len());
        for (read, source) in read.iter().zip(SHOWN_IMAGE_SOURCES) {
            assert_eq!(read.table, source.table);
            assert_eq!(read.columns, source.columns, "{}", source.table);
        }
        assert_eq!(read.len(), 46);
    }

    #[test]
    fn a_table_is_read_within_what_is_left_of_the_run() {
        let now = Utc::now();
        let left = |seconds: i64| {
            let deadline = JobDeadline::new(Some(now + chrono::Duration::seconds(seconds)));
            statement_timeout(&deadline, now)
        };
        assert_eq!(
            statement_timeout(&JobDeadline::none(), now),
            Some(TABLE_STATEMENT_TIMEOUT)
        );
        // The whole of a run of 45 minutes, and then less, down to the least worth starting.
        assert_eq!(left(45 * 60), Some(TABLE_STATEMENT_TIMEOUT));
        assert_eq!(left(10 * 60), Some(Duration::from_secs(585)));
        assert_eq!(left(75), Some(MIN_STATEMENT_TIME));
        assert_eq!(left(74), None);
        assert_eq!(left(5), None);
        assert_eq!(left(-1), None);
    }
}
