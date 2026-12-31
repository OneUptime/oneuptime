//! A CODE-FIX RUN'S ATTEMPT FAILED: TRY IT AGAIN BY ITSELF, OR LET IT FAIL (Node's
//! `CodeFixAutoRetry`).
//!
//! When the failure is one trying again can fix ([`TransientAIFailure`]) and the run has
//! attempts left ([`CodeTaskRetry`]), the run goes back to `Queued` in place - the same run,
//! so the same branch name - with a short wait (`nextAttemptAt`) no worker claims it before.
//! It never turns terminal in between, so nothing that waits for its end (an answer on GitHub,
//! the insight it fixes) hears of an attempt that will be tried again.
//!
//! Never a second pull request, never a second push: a run is tried again only when nothing
//! says it may already have written anything. It recorded no pull request, and its trail holds
//! none of the lines a Runner logs just before it writes to the repository or its host.
//!
//! A Runner that went away without a word is the stale-run sweep's (`settle_stale_runs`,
//! `ou-workers`), which looks at the whole task's pull requests too.

use chrono::{DateTime, Duration, Utc};
use ou_code_host::task_type::CodeFixTaskType;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::types::{CodeTaskRetry, TransientAIFailure, CODE_TASK_MAX_ATTEMPTS};

/// What a Runner logs just before it writes to a repository or its host
/// (`CODE_FIX_WRITE_MARKERS`).
pub const CODE_FIX_WRITE_MARKERS: [&str; 4] = [
    "Pushing ",
    "Posting review",
    "Pull request opened",
    "Opened pull request",
];

/// The longest failure kept on the run (`AIRun.retryReason`, varchar 500).
const MAX_RETRY_REASON_LENGTH: usize = 500;

/// The longest failure a retry's note in the conversation quotes.
const MAX_NOTE_REASON_LENGTH: usize = 200;

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let kept: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{kept}…")
}

/// What the conversation says when an attempt is tried again (`getNote`).
pub fn retry_note(attempt: i64, failure: &str, delay_in_minutes: i64) -> String {
    let failure = cut(failure.trim(), MAX_NOTE_REASON_LENGTH);
    format!(
        "Attempt {attempt} of {CODE_TASK_MAX_ATTEMPTS} failed{}{} Trying again by itself in {delay_in_minutes} {}.",
        if failure.is_empty() {
            String::new()
        } else {
            format!(": {failure}")
        },
        if failure.ends_with('.') { "" } else { "." },
        if delay_in_minutes == 1 {
            "minute"
        } else {
            "minutes"
        }
    )
}

/// Whether the run may already have written to its repository or host (`mayHaveWritten`):
/// then it is never tried again by itself.
async fn may_have_written(pool: &PgPool, run_id: Uuid) -> Result<bool, sqlx::Error> {
    let markers: Vec<String> = CODE_FIX_WRITE_MARKERS
        .iter()
        .map(|marker| format!("%{marker}%"))
        .collect();
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "AIAgentTaskPullRequest" AS "pr"
               JOIN "AIRun" AS "run" ON "run"."_id" = $1 AND "pr"."projectId" = "run"."projectId"
               WHERE "pr"."aiRunId" = $1 AND "pr"."deletedAt" IS NULL
           ) OR EXISTS (
               SELECT 1 FROM "AIRunEvent" AS "ev"
               JOIN "AIRun" AS "run" ON "run"."_id" = $1 AND "ev"."projectId" = "run"."projectId"
               WHERE "ev"."aiRunId" = $1
                 AND "ev"."deletedAt" IS NULL
                 AND (
                     ("ev"."eventType" = 'ProgressLog'
                      AND ("ev"."resultSummary"->>'message') LIKE ANY($2))
                     OR ("ev"."eventType" = 'ActionExecuted' AND "ev"."toolName" = 'open_pull_request')
                 )
           )"#,
    )
    .bind(run_id)
    .bind(markers)
    .fetch_one(pool)
    .await
}

/// [`may_have_written`], with every pull request of the run's task counted: what is asked
/// before a turn of `task_id` is started afresh, on a branch of its own - any pull request the
/// task has would then be a second.
pub async fn task_may_have_written(
    pool: &PgPool,
    run_id: Uuid,
    task_id: Uuid,
) -> Result<bool, sqlx::Error> {
    if may_have_written(pool, run_id).await? {
        return Ok(true);
    }
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "AIAgentTaskPullRequest" AS "pullRequest"
               JOIN "AIRun" AS "turn"
                 ON "turn"."_id" = "pullRequest"."aiRunId"
                AND "turn"."projectId" = "pullRequest"."projectId"
               WHERE "pullRequest"."deletedAt" IS NULL
                 AND COALESCE("turn"."codeTaskId", "turn"."_id") = $1
           )"#,
    )
    .bind(task_id)
    .fetch_one(pool)
    .await
}

/// Queues the run again for its next attempt, when it may be (`tryAgainLater`): the note its
/// conversation gets, or none when it should fail now - its failure is no passing one, it has
/// no attempts left, it may have written something, or something else ended it meanwhile.
pub async fn try_again_later(
    pool: &PgPool,
    run_id: Uuid,
    failure: &str,
    now: DateTime<Utc>,
) -> Result<Option<String>, sqlx::Error> {
    if TransientAIFailure::classify(Some(failure)).is_none() {
        return Ok(None);
    }
    let Some(row) = sqlx::query(
        r#"SELECT "codeFixTaskType", "autoRetryCount"::bigint AS "autoRetryCount"
           FROM "AIRun"
           WHERE "_id" = $1 AND "runType" = 'CodeFix' AND "status" = 'Running'
             AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
    let task_type: Option<String> = row.try_get("codeFixTaskType")?;
    let retries_done: i64 = row
        .try_get::<Option<i64>, _>("autoRetryCount")?
        .unwrap_or(0)
        .max(0);
    // A recipe the server runs itself has its own queue.
    if CodeFixTaskType::is_run_by_server(task_type.as_deref())
        || !CodeTaskRetry::may_try_again(retries_done)
        || may_have_written(pool, run_id).await?
    {
        return Ok(None);
    }
    let delay = CodeTaskRetry::get_delay_in_minutes(retries_done);
    let queued = sqlx::query(
        r#"UPDATE "AIRun"
           SET "status" = 'Queued',
               "autoRetryCount" = $2,
               "nextAttemptAt" = $3,
               "retryReason" = $4,
               "version" = "version" + 1,
               "updatedAt" = $5
           WHERE "_id" = $1 AND "status" = 'Running' AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .bind(i32::try_from(retries_done.saturating_add(1)).unwrap_or(i32::MAX))
    .bind(now + Duration::minutes(delay))
    .bind(ou_db_pg::StorableText::new(cut(
        failure,
        MAX_RETRY_REASON_LENGTH,
    )))
    .bind(now)
    .execute(pool)
    .await?;
    Ok((queued.rows_affected() > 0)
        .then(|| retry_note(retries_done.saturating_add(1), failure, delay)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_says_which_attempt_failed_why_and_when_the_next_one_starts() {
        assert_eq!(
            retry_note(1, " The provider is overloaded. ", 1),
            "Attempt 1 of 3 failed: The provider is overloaded. Trying again by itself in 1 minute."
        );
        assert_eq!(
            retry_note(2, "status 503", 4),
            "Attempt 2 of 3 failed: status 503. Trying again by itself in 4 minutes."
        );
        assert_eq!(
            retry_note(1, "", 1),
            "Attempt 1 of 3 failed. Trying again by itself in 1 minute."
        );
        let long = retry_note(1, &"x".repeat(400), 1);
        assert!(long.contains(&format!("{}….", "x".repeat(199))), "{long}");
    }
}
