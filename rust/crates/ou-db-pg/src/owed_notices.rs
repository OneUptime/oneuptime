//! What people are still to be told. A notice is written down in the transaction of the change it
//! tells of: once the change is there, so is what is owed for it, whatever happens to the server
//! next. It is a job of its own in the queue, which runs again until everybody has the notice, and
//! no notice waits for another.
//!
//! Who has it is kept under the notice's name ([`take_reader`]), so that no run tells anybody a
//! second time. The workers' side is `ou_workers::owed_notices`.

use crate::props::DbError;
use crate::service::PgRow;
use crate::writes_with_record::WritesWithRecord;
use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use ou_runtime::app_metrics::worker::{count_enqueue, Enqueued};
use ou_runtime::own_telemetry::with_queueing_trace;
use ou_wire::{storable_json, storable_text};
use serde_json::{json, Value};
use sqlx::postgres::PgArguments;
use sqlx::query::Query;
use sqlx::{PgConnection, PgExecutor, PgPool, Postgres};
use std::borrow::Cow;
use std::time::Duration;

/// The queue the notices wait in.
const QUEUE: &str = "Worker";

/// How often a notice is tried. Each wait is twice the one before, [`TRIED_AGAIN_AFTER_MS`] the
/// first: a mail server that is away for some minutes costs some minutes, and the last try is
/// almost three days after the change.
const TRIES: i32 = 13;

/// How long the job waits before its second try.
const TRIED_AGAIN_AFTER_MS: u64 = 60_000;

/// How long it is known who has a notice: well past its last try, and past the time in which the
/// same change could be found once more.
const READERS_KEPT_DAYS: i32 = 40;

/// Something that people are to be told.
#[derive(Debug, Clone, PartialEq)]
pub struct OwedNotice {
    job: &'static str,
    name: String,
    /// While a notice of this key waits, no second is written: the name, unless another is given.
    key: Option<String>,
    data: Value,
    /// How long nobody is told of it.
    waits: Duration,
}

impl OwedNotice {
    /// The notice `name`, which the job `job` tells people from `data`. The name says what it
    /// tells of, and which time: a notice of the same name is the same notice, which is owed
    /// once, and which nobody is told twice.
    pub fn new(job: &'static str, name: impl Into<String>, data: Value) -> Self {
        Self {
            job,
            name: name.into(),
            key: None,
            data,
            waits: Duration::ZERO,
        }
    }

    /// The notice, which is not written down while another with `key` is still owed: that one
    /// says the same.
    #[must_use]
    pub fn unless_owed(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// The notice, whose job runs once `wait` is over: by then it may no longer be so.
    #[must_use]
    pub fn after(mut self, wait: Duration) -> Self {
        self.waits = wait;
        self
    }

    /// What its job is queued with.
    pub fn payload(&self) -> Value {
        json!({
            "jobName": self.job,
            "backoffDelayInMs": TRIED_AGAIN_AFTER_MS,
            "notice": self.name,
            "owedSince": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            "data": self.data,
        })
    }

    /// Writes it down on `connection`, in the transaction that one is in. A database without the
    /// queue's table, which only a unit test has, is left as it is.
    pub async fn write_on(&self, connection: &mut PgConnection) -> Result<(), sqlx::Error> {
        let has_queue: bool = sqlx::query_scalar(r#"SELECT to_regclass('ou_jobs') IS NOT NULL"#)
            .fetch_one(&mut *connection)
            .await?;
        if !has_queue {
            tracing::warn!(
                job = self.job,
                "there is no table of jobs, so nobody is told of a change"
            );
            return Ok(());
        }
        let queued = sqlx::query(
            r#"INSERT INTO "ou_jobs"
                   ("queue", "payload", "status", "max_attempts", "idempotency_key", "available_at")
               VALUES ($1, $2, 'queued', $3, $4, NOW() + make_interval(secs => $5))
               ON CONFLICT DO NOTHING"#,
        )
        .bind(QUEUE)
        .bind(&*storable_json(&with_queueing_trace(Cow::Owned(
            self.payload(),
        ))))
        .bind(TRIES)
        .bind(&*storable_text(self.key.as_deref().unwrap_or(&self.name)))
        .bind(self.waits.as_secs_f64())
        .execute(connection)
        .await;
        count_enqueue(
            QUEUE,
            Enqueued::of_insert(&queued.as_ref().map(|done| done.rows_affected())),
        );
        queued.map(|_| ())
    }

    /// Writes it down by itself, for what is no change of a row.
    pub async fn write_down(&self, pool: &PgPool) -> Result<(), sqlx::Error> {
        let mut connection = pool.acquire().await?;
        self.write_on(&mut connection).await
    }
}

/// Owed with the record a create writes, or with each row an update does: for one of a single row.
#[async_trait]
impl WritesWithRecord for OwedNotice {
    fn columns(&self) -> &'static [&'static str] {
        &["_id"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        _before: &PgRow,
        _after: &PgRow,
    ) -> Result<(), DbError> {
        self.write_on(connection)
            .await
            .map_err(|error| DbError::Database(error.to_string()))
    }
}

/// Makes `change`, the one statement a notice tells of, and writes down what is `owed` for it when
/// it changed anything. Whether it did.
pub async fn change_owing(
    pool: &PgPool,
    change: Query<'_, Postgres, PgArguments>,
    owed: Option<&OwedNotice>,
) -> Result<bool, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let is_changed = change.execute(&mut *transaction).await?.rows_affected() > 0;
    if let Some(owed) = owed.filter(|_| is_changed) {
        owed.write_on(&mut transaction).await?;
    }
    transaction.commit().await?;
    Ok(is_changed)
}

/// Notes that `reader` is told of `notice` now: a person, the channels, an address. False when
/// they have it, or a run that was cut off may have told them.
pub async fn take_reader(
    executor: impl PgExecutor<'_>,
    notice: &str,
    reader: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "ou_notice_readers" ("notice", "reader") VALUES ($1, $2)
           ON CONFLICT DO NOTHING"#,
    )
    .bind(notice)
    .bind(reader)
    .execute(executor)
    .await
    .map(|done| done.rows_affected() > 0)
}

/// Takes [`take_reader`] back: nothing took the message, so `reader` is still to be told.
pub async fn give_reader_back(
    pool: &PgPool,
    notice: &str,
    reader: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(r#"DELETE FROM "ou_notice_readers" WHERE "notice" = $1 AND "reader" = $2"#)
        .bind(notice)
        .bind(reader)
        .execute(pool)
        .await
        .map(|_| ())
}

/// Notes that no try reaches `reader`, whom [`take_reader`] took: they are not asked again, and
/// do not have `notice`.
pub async fn note_unreachable(
    pool: &PgPool,
    notice: &str,
    reader: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "ou_notice_readers" SET "is_told" = FALSE WHERE "notice" = $1 AND "reader" = $2"#,
    )
    .bind(notice)
    .bind(reader)
    .execute(pool)
    .await
    .map(|_| ())
}

/// How many readers have `notice`, of those whose names begin with `kind`.
pub async fn count_told(pool: &PgPool, notice: &str, kind: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ou_notice_readers"
           WHERE "notice" = $1 AND "is_told" AND starts_with("reader", $2)"#,
    )
    .bind(notice)
    .bind(kind)
    .fetch_one(pool)
    .await
}

/// Forgets who had the notices that are long over.
pub async fn forget_old_readers(pool: &PgPool) -> Result<u64, sqlx::Error> {
    sqlx::query(
        r#"DELETE FROM "ou_notice_readers"
           WHERE "told_at" < NOW() - make_interval(days => $1)"#,
    )
    .bind(READERS_KEPT_DAYS)
    .execute(pool)
    .await
    .map(|done| done.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::fresh_pool;
    use sqlx::Row;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn notice() -> OwedNotice {
        OwedNotice::new("Test:Tell", "test:1", json!({ "of": "a\u{0}b" }))
    }

    #[tokio::test]
    async fn a_notice_is_owed_with_its_change_or_not_at_all() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
        let owed = || async {
            let count = sqlx::query_scalar::<_, i64>(r#"SELECT COUNT(*) FROM "ou_jobs""#);
            count.fetch_one(&pool).await
        };

        let mut transaction = pool.begin().await?;
        notice().write_on(&mut transaction).await?;
        transaction.rollback().await?;
        assert_eq!(owed().await?, 0);

        let mut transaction = pool.begin().await?;
        notice().write_on(&mut transaction).await?;
        // The same notice is owed once.
        notice().write_on(&mut transaction).await?;
        transaction.commit().await?;
        assert_eq!(owed().await?, 1);

        let job = sqlx::query(r#"SELECT "queue", "payload", "max_attempts" FROM "ou_jobs""#)
            .fetch_one(&pool)
            .await?;
        assert_eq!(job.try_get::<String, _>("queue")?, "Worker");
        assert_eq!(job.try_get::<i32, _>("max_attempts")?, TRIES);
        let payload: Value = job.try_get("payload")?;
        assert_eq!(payload["jobName"], "Test:Tell");
        assert_eq!(payload["notice"], "test:1");
        assert_eq!(payload["data"]["of"], "a\u{fffd}b");

        // Another of the same key is not owed beside it either, one of its own is.
        let other = |name: &str| OwedNotice::new("Test:Tell", name, json!({}));
        other("test:2")
            .unless_owed("test:1")
            .write_down(&pool)
            .await?;
        assert_eq!(owed().await?, 1);
        other("test:2").write_down(&pool).await?;
        assert_eq!(owed().await?, 2);
        // Two of them can run at once, and one in a quarter of an hour.
        let later = other("test:3").after(Duration::from_secs(15 * 60));
        later.write_down(&pool).await?;
        let waiting = sqlx::query_as::<_, (i64, i64)>(
            r#"SELECT COUNT(*) FILTER (WHERE "available_at" <= NOW()),
                      COUNT(*) FILTER (WHERE "available_at" > NOW() + INTERVAL '14 minutes')
               FROM "ou_jobs""#,
        );
        assert_eq!(waiting.fetch_one(&pool).await?, (2, 1));
        Ok(())
    }

    #[tokio::test]
    async fn a_statement_that_changes_nothing_owes_nothing() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
        take_reader(&pool, "test:1", "a").await?;
        let change =
            || sqlx::query(r#"UPDATE "ou_notice_readers" SET "is_told" = FALSE WHERE "is_told""#);
        assert!(change_owing(&pool, change(), Some(&notice())).await?);
        let owed =
            sqlx::query_scalar::<_, String>(r#"SELECT "payload" ->> 'notice' FROM "ou_jobs""#);
        assert_eq!(owed.fetch_all(&pool).await?, ["test:1"]);

        let other = OwedNotice::new("Test:Tell", "test:2", json!({}));
        assert!(!change_owing(&pool, change(), Some(&other)).await?);
        let owed = sqlx::query_scalar::<_, i64>(r#"SELECT COUNT(*) FROM "ou_jobs""#);
        assert_eq!(owed.fetch_one(&pool).await?, 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_reader_is_told_of_a_notice_once_unless_nothing_took_the_message() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
        assert!(take_reader(&pool, "test:1", "a").await?);
        assert!(!take_reader(&pool, "test:1", "a").await?);
        assert!(take_reader(&pool, "test:1", "b").await?);
        assert_eq!(count_told(&pool, "test:1", "").await?, 2);
        assert_eq!(count_told(&pool, "test:1", "a").await?, 1);
        assert_eq!(count_told(&pool, "test:2", "").await?, 0);
        assert!(take_reader(&pool, "test:2", "a").await?);

        // No try reaches them: they do not count, and are not asked again.
        note_unreachable(&pool, "test:2", "a").await?;
        assert_eq!(count_told(&pool, "test:2", "").await?, 0);
        assert!(!take_reader(&pool, "test:2", "a").await?);

        give_reader_back(&pool, "test:1", "a").await?;
        assert!(take_reader(&pool, "test:1", "a").await?);

        assert_eq!(forget_old_readers(&pool).await?, 0);
        sqlx::query(
            r#"UPDATE "ou_notice_readers" SET "told_at" = NOW() - INTERVAL '41 days'
               WHERE "notice" = 'test:1'"#,
        )
        .execute(&pool)
        .await?;
        assert_eq!(forget_old_readers(&pool).await?, 2);
        assert!(!take_reader(&pool, "test:2", "a").await?);
        Ok(())
    }
}
