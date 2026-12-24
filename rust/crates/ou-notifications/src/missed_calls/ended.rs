//! The end of a call that no phone tells of, as none was ringing: its caller hung up while a text
//! was read to them, before the first person was rung or between two. What becomes of a phone that
//! rings is told by itself, and it ends the call when it is told first.

use super::{tell_owners_of_missed_call, END_CALL_JOB, END_NOT_TOLD};
use crate::router::incoming_call::{announce_call_log, was_missed_now, write_call_log};
use crate::router::IncomingCallLogPatch;
use chrono::{DateTime, TimeDelta, Utc};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::DbError;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

/// For how long a call that is over waits for what became of the phone that rang: a provider
/// tells both at once, in any order.
const WAITS_FOR: Duration = Duration::from_secs(60);

/// How long a call can go on, and be told of by the SIP voice gateway after its end: one that is
/// open for longer has ended.
const LASTS_AT_MOST: TimeDelta = TimeDelta::hours(26);

/// How long after its start the owners are still told of a call nobody told the end of.
const IS_NEWS_FOR: TimeDelta = TimeDelta::hours(48);

/// How many calls nobody told the end of are ended at once.
const AT_ONCE: i64 = 500;

/// A call its provider says is over.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallEnd {
    pub incoming_call_policy_id: Uuid,
    /// How the provider names the call.
    pub call_provider_call_id: String,
    pub ended_at: DateTime<Utc>,
}

impl CallEnd {
    /// The job that ends the call, unless it has ended by then.
    pub(crate) fn job(&self) -> JobWithRecord {
        JobWithRecord {
            queue: "Worker",
            idempotency_key: format!(
                "end-call-{}-{}",
                self.incoming_call_policy_id, self.call_provider_call_id
            ),
            payload: json!({ "jobName": END_CALL_JOB, "data": self }),
            held_for: WAITS_FOR,
        }
    }

    /// Ends the call if it is still open, and answers how many logs of it that were.
    pub async fn write(&self, pool: &PgPool) -> Result<u64, DbError> {
        let open: Vec<Uuid> = sqlx::query_scalar(
            r#"
            SELECT "_id" FROM "IncomingCallLog"
            WHERE "callProviderCallId" = $1 AND "incomingCallPolicyId" = $2
              AND "endedAt" IS NULL AND "deletedAt" IS NULL
            "#,
        )
        .bind(&self.call_provider_call_id)
        .bind(self.incoming_call_policy_id)
        .fetch_all(pool)
        .await
        .map_err(database)?;
        let mut ended = 0;
        for id in open {
            let how = Ended {
                at: Some(self.ended_at),
                message: None,
                is_news: true,
            };
            ended += u64::from(how.write(pool, id).await?);
        }
        Ok(ended)
    }
}

/// Ends the calls that began longer ago than one can last, and answers how many: nobody told
/// OneUptime of their end.
pub async fn end_forgotten_calls(pool: &PgPool, now: DateTime<Utc>) -> Result<u64, DbError> {
    let open: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(
        r#"
        SELECT "_id", "startedAt" FROM "IncomingCallLog"
        WHERE "startedAt" < $1 AND "endedAt" IS NULL AND "deletedAt" IS NULL
        ORDER BY "startedAt" DESC
        LIMIT $2
        "#,
    )
    .bind(now - LASTS_AT_MOST)
    .bind(AT_ONCE)
    .fetch_all(pool)
    .await
    .map_err(database)?;
    let mut ended = 0;
    for (id, started_at) in open {
        let how = Ended {
            at: None,
            message: Some(END_NOT_TOLD),
            is_news: started_at > now - IS_NEWS_FOR,
        };
        ended += u64::from(how.write(pool, id).await?);
    }
    Ok(ended)
}

/// How a call ended whose caller hung up.
struct Ended {
    /// When; else the last time OneUptime heard of the call.
    at: Option<DateTime<Utc>>,
    message: Option<&'static str>,
    /// Whether the owners are told, and the workflows that wait for it run.
    is_news: bool,
}

impl Ended {
    /// Ends the call of the log `id`, unless it has ended: then this is `false`.
    async fn write(&self, pool: &PgPool, id: Uuid) -> Result<bool, DbError> {
        let mut transaction = pool.begin().await.map_err(database)?;
        let last_heard_of: Option<DateTime<Utc>> = sqlx::query_scalar(
            r#"
            SELECT "updatedAt" FROM "IncomingCallLog"
            WHERE "_id" = $1 AND "endedAt" IS NULL AND "deletedAt" IS NULL
            FOR UPDATE
            "#,
        )
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(database)?;
        let Some(last_heard_of) = last_heard_of else {
            return Ok(false);
        };
        let ended_at = self.at.unwrap_or(last_heard_of);
        // Somebody did answer, when only the end of the call could not be written.
        let answered_by: Option<Option<Uuid>> = sqlx::query_scalar(
            r#"
            SELECT "userId" FROM "IncomingCallLogItem"
            WHERE "incomingCallLogId" = $1 AND "isAnswered" AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC
            LIMIT 1
            "#,
        )
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(database)?;
        // Whoever was to be rung after the text is not any more. When nobody knows how long the
        // caller waited, their attempt has no end either.
        sqlx::query(
            r#"
            UPDATE "IncomingCallLogItem"
            SET "status" = 'CallerHungUp',
                "endedAt" = CASE WHEN $2::timestamptz IS NOT NULL THEN GREATEST($2, "startedAt") END,
                "updatedAt" = NOW()
            WHERE "incomingCallLogId" = $1 AND "status" = 'Ringing' AND "deletedAt" IS NULL
            "#,
        )
        .bind(id)
        .bind(self.at)
        .execute(&mut *transaction)
        .await
        .map_err(database)?;
        let is_answered = answered_by.is_some();
        let status = if is_answered {
            "Completed"
        } else {
            "CallerHungUp"
        };
        let patch = IncomingCallLogPatch {
            status: Some(status.to_owned()),
            status_message: self.message.filter(|_| !is_answered).map(str::to_owned),
            answered_by_user_id: answered_by.flatten().map(|user| user.to_string()),
            ended_at: Some(ended_at),
            ..IncomingCallLogPatch::default()
        };
        let written = write_call_log(&mut transaction, id, &patch).await?;
        let is_missed = (written.as_ref()).is_some_and(|(before, now)| was_missed_now(before, now));
        if self.is_news && is_missed {
            (tell_owners_of_missed_call(id).queue_on(&mut transaction))
                .await
                .map_err(database)?;
        }
        transaction.commit().await.map_err(database)?;
        if self.is_news {
            announce_call_log(id, written.as_ref()).await;
        }
        Ok(written.is_some())
    }
}

fn database(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}
