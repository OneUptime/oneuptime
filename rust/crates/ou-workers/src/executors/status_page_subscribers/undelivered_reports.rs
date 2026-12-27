//! What a status page's Email Reports card says of the last report that did not reach every
//! subscriber: when it was due, and what kept it from them. It says so from the first run that
//! could not send it to all of them until one did. A report that was given up, because the next
//! one was due, is named until the one after that is due.
//!
//! The Dashboard has each of the sentences here in its reader's language:
//! `packages/Common/Types/StatusPage/UndeliveredReport.ts`.

use crate::begun_notices::BegunNotice;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

/// What kept a report from the last subscribers when its run was stopped or ran out of time.
pub(super) const ENDED_TOO_SOON: &str = "Sending the report ended before its last subscriber.";

/// What kept a report from everyone when what it says could not be read.
pub(super) const NO_FIGURES: &str = "The report's figures could not be read.";

/// What kept a report from everyone when its page's own mail server cannot be used, and why.
pub(super) fn no_mail_server(problem: &str) -> String {
    let problem = problem.trim_end_matches('.');
    format!("The status page's own mail server cannot be used: {problem}.")
}

fn clean_problem(problem: &str) -> &str {
    let trimmed = problem.trim().trim_end_matches('.');
    if trimmed.is_empty() {
        "The email could not be sent"
    } else {
        trimmed
    }
}

/// What kept a report from every subscriber when none of them could be reached.
pub(super) fn went_to_nobody(problem: &str) -> String {
    let problem = clean_problem(problem);
    format!("The report did not reach any subscriber: {problem}.")
}

/// What kept a report from `count` subscribers while others were reached.
pub(super) fn not_reached(count: usize, problem: &str) -> String {
    let problem = clean_problem(problem);
    if count == 1 {
        format!("1 subscriber did not receive the report: {problem}.")
    } else {
        format!("{count} subscribers did not receive the report: {problem}.")
    }
}

/// A status page's report that did not reach every subscriber.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UndeliveredReport {
    /// When it was due.
    pub due_at: DateTime<Utc>,
    /// What kept it from them.
    pub problem: String,
    /// It is not tried again: the next report was due.
    pub is_given_up: bool,
}

/// The last report of `status_page` that did not reach every subscriber.
pub async fn undelivered_report(
    pool: &PgPool,
    status_page: Uuid,
) -> Result<Option<UndeliveredReport>, sqlx::Error> {
    let report: Option<(DateTime<Utc>, String, bool)> = sqlx::query_as(
        r#"SELECT "due_at", "problem", "given_up_at" IS NOT NULL FROM "ou_undelivered_reports"
           WHERE "status_page_id" = $1"#,
    )
    .bind(status_page)
    .fetch_optional(pool)
    .await?;
    Ok(
        report.map(|(due_at, problem, is_given_up)| UndeliveredReport {
            due_at,
            problem,
            is_given_up,
        }),
    )
}

/// Says that `problem` keeps the report `notice` from some of its subscribers. The server's log
/// says so once.
pub(super) async fn note(pool: &PgPool, notice: &BegunNotice, problem: &str) {
    let noted = sqlx::query(
        r#"INSERT INTO "ou_undelivered_reports" AS said ("status_page_id", "due_at", "problem")
           VALUES ($1, $2, $3)
           ON CONFLICT ("status_page_id") DO UPDATE
           SET "due_at" = EXCLUDED."due_at", "problem" = EXCLUDED."problem", "given_up_at" = NULL
           WHERE said."given_up_at" IS NOT NULL
              OR (said."due_at", said."problem") <> (EXCLUDED."due_at", EXCLUDED."problem")"#,
    )
    .bind(notice.about)
    .bind(notice.due_at)
    .bind(problem)
    .execute(pool)
    .await;
    match noted {
        Ok(noted) if noted.rows_affected() == 0 => {}
        Ok(_) => tracing::error!(
            status_page_id = %notice.about,
            problem,
            "A status page's report did not reach every subscriber: the next run goes on with it"
        ),
        Err(error) => tracing::error!(
            status_page_id = %notice.about,
            problem,
            %error,
            "A status page's report did not reach every subscriber, and its card cannot say so"
        ),
    }
}

/// Says that `problem` kept the report `notice` from some or all subscribers and no further retry
/// will reach them.
pub(super) async fn note_given_up(
    pool: &PgPool,
    notice: &BegunNotice,
    problem: &str,
    now: DateTime<Utc>,
) {
    let noted = sqlx::query(
        r#"INSERT INTO "ou_undelivered_reports" AS said
               ("status_page_id", "due_at", "problem", "given_up_at")
           VALUES ($1, $2, $3, $4)
           ON CONFLICT ("status_page_id") DO UPDATE
           SET "due_at" = EXCLUDED."due_at",
               "problem" = EXCLUDED."problem",
               "given_up_at" = EXCLUDED."given_up_at""#,
    )
    .bind(notice.about)
    .bind(notice.due_at)
    .bind(problem)
    .bind(now)
    .execute(pool)
    .await;
    match noted {
        Ok(_) => tracing::error!(
            status_page_id = %notice.about,
            problem,
            "A status page's report did not reach every subscriber, and will not be retried"
        ),
        Err(error) => tracing::error!(
            status_page_id = %notice.about,
            problem,
            %error,
            "A status page's report did not reach every subscriber, and its card cannot say so"
        ),
    }
}

/// Says no more of the report `notice`: it is over.
pub(super) async fn forget(pool: &PgPool, notice: &BegunNotice) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"DELETE FROM "ou_undelivered_reports" WHERE "status_page_id" = $1 AND "due_at" = $2"#,
    )
    .bind(notice.about)
    .bind(notice.due_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// Says what became of the reports before the one of `status_page` that is due now: `given_up`
/// did not reach every subscriber.
pub(super) async fn next_is_due(
    connection: &mut PgConnection,
    status_page: Uuid,
    given_up: Option<&BegunNotice>,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let Some(given_up) = given_up else {
        sqlx::query(r#"DELETE FROM "ou_undelivered_reports" WHERE "status_page_id" = $1"#)
            .bind(status_page)
            .execute(connection)
            .await?;
        return Ok(());
    };
    sqlx::query(
        r#"INSERT INTO "ou_undelivered_reports" AS said
               ("status_page_id", "due_at", "problem", "given_up_at")
           VALUES ($1, $2, $3, $4)
           ON CONFLICT ("status_page_id") DO UPDATE
           SET "problem" = CASE WHEN said."due_at" = EXCLUDED."due_at" THEN said."problem"
                                ELSE EXCLUDED."problem" END,
               "due_at" = EXCLUDED."due_at", "given_up_at" = EXCLUDED."given_up_at""#,
    )
    .bind(status_page)
    .bind(given_up.due_at)
    .bind(ENDED_TOO_SOON)
    .bind(now)
    .execute(connection)
    .await?;
    Ok(())
}
