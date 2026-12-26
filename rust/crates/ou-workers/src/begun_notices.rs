//! A notice to many people while it is on its way to them: a status page's report, the reminder
//! before a maintenance, a cloud cost report.
//!
//! It is noted as begun in the transaction that moves its date to the next one, and whom it is
//! sent to is noted before they are sent it. A run that could not make it, or that ended before
//! the last of them, leaves it to the next run, which goes on with those who were not sent it.

use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool};
use std::collections::BTreeMap;
use uuid::Uuid;

/// What a notice tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BegunNoticeKind {
    /// How a status page's resources were up, to its subscribers.
    StatusPageReport,
    /// That a maintenance starts soon, to the subscribers of its status pages.
    MaintenanceReminder,
    /// What a project's cloud accounts cost, to the people and channels the report names.
    CloudCostReport,
}

impl BegunNoticeKind {
    /// As it is stored.
    const fn name(self) -> &'static str {
        match self {
            Self::StatusPageReport => "status-page-report",
            Self::MaintenanceReminder => "maintenance-reminder",
            Self::CloudCostReport => "cloud-cost-report",
        }
    }
}

/// A notice that was begun and is not with everyone yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BegunNotice {
    id: i64,
    /// The status page, the maintenance or the cloud cost report.
    pub about: Uuid,
    /// When it was due.
    pub due_at: DateTime<Utc>,
    /// When a run first took it up.
    pub began_at: DateTime<Utc>,
    /// When the one before it was due, if that one was given up.
    pub given_up_due_at: Option<DateTime<Utc>>,
    /// An earlier run sent it to somebody.
    pub is_with_some: bool,
}

/// The columns of a notice, in [`Row`]'s order.
const COLUMNS: &str = r#"n."id", n."about", n."due_at", n."began_at", n."given_up_due_at", EXISTS (
    SELECT 1 FROM "ou_begun_notice_readers" r
    WHERE r."notice_id" = n."id" AND r."problem" IS NULL
)"#;

type Row = (
    i64,
    Uuid,
    DateTime<Utc>,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
    bool,
);

impl From<Row> for BegunNotice {
    fn from((id, about, due_at, began_at, given_up_due_at, is_with_some): Row) -> Self {
        Self {
            id,
            about,
            due_at,
            began_at,
            given_up_due_at,
            is_with_some,
        }
    }
}

impl BegunNotice {
    /// Notes that the notice of `kind` about `about`, which was due at `due_at`, is begun now.
    /// The one before it, if it is not with everyone yet, is given up: it is the answer.
    pub async fn begin(
        connection: &mut PgConnection,
        kind: BegunNoticeKind,
        about: Uuid,
        due_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Option<Self>, sqlx::Error> {
        let give_up = format!(
            r#"DELETE FROM "ou_begun_notices" n WHERE n."kind" = $1 AND n."about" = $2
               RETURNING {COLUMNS}"#
        );
        let given_up: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(give_up))
            .bind(kind.name())
            .bind(about)
            .fetch_optional(&mut *connection)
            .await?;
        let given_up = given_up.map(Self::from);
        sqlx::query(
            r#"INSERT INTO "ou_begun_notices"
                   ("kind", "about", "due_at", "began_at", "given_up_due_at")
               VALUES ($1, $2, $3, $4, $5)"#,
        )
        .bind(kind.name())
        .bind(about)
        .bind(due_at)
        .bind(now)
        .bind(given_up.as_ref().map(|before| before.due_at))
        .execute(connection)
        .await?;
        Ok(given_up)
    }

    /// The notice of `kind` that has waited longest for a run. The run that began at `now` is
    /// handed each of them once.
    pub async fn next(
        pool: &PgPool,
        kind: BegunNoticeKind,
        now: DateTime<Utc>,
    ) -> Result<Option<Self>, sqlx::Error> {
        let next = format!(
            r#"UPDATE "ou_begun_notices" n SET "tried_at" = $2
               WHERE n."id" = (
                   SELECT "id" FROM "ou_begun_notices"
                   WHERE "kind" = $1 AND ("tried_at" IS NULL OR "tried_at" < $2)
                   ORDER BY "tried_at" ASC NULLS FIRST, "id" ASC
                   LIMIT 1
               )
               RETURNING {COLUMNS}"#
        );
        let next: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(next))
            .bind(kind.name())
            .bind(now)
            .fetch_optional(pool)
            .await?;
        Ok(next.map(Self::from))
    }

    /// Notes that it is sent to `reader` now. False when they were sent it before: each of them
    /// is sent it once, whichever run comes to them.
    pub async fn take(&self, pool: &PgPool, reader: &str) -> Result<bool, sqlx::Error> {
        let taken = sqlx::query(
            r#"INSERT INTO "ou_begun_notice_readers" ("notice_id", "reader")
               SELECT "id", $2 FROM "ou_begun_notices" WHERE "id" = $1
               ON CONFLICT DO NOTHING"#,
        )
        .bind(self.id)
        .bind(reader)
        .execute(pool)
        .await?;
        Ok(taken.rows_affected() > 0)
    }

    /// Notes that `reader`, who was taken, was not reached, and why. No later run tries again.
    pub async fn miss(
        &self,
        pool: &PgPool,
        reader: &str,
        problem: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "ou_begun_notice_readers" SET "problem" = $3
               WHERE "notice_id" = $1 AND "reader" = $2"#,
        )
        .bind(self.id)
        .bind(reader)
        .bind(problem)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Notes that `reader`, who was taken, was not sent it after all: the next run tries again.
    pub async fn give_back(&self, pool: &PgPool, reader: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"DELETE FROM "ou_begun_notice_readers" WHERE "notice_id" = $1 AND "reader" = $2"#,
        )
        .bind(self.id)
        .bind(reader)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Everyone who was taken, with what kept it from them if they were not reached.
    pub async fn readers(
        &self,
        pool: &PgPool,
    ) -> Result<BTreeMap<String, Option<String>>, sqlx::Error> {
        let readers: Vec<(String, Option<String>)> = sqlx::query_as(
            r#"SELECT "reader", "problem" FROM "ou_begun_notice_readers" WHERE "notice_id" = $1"#,
        )
        .bind(self.id)
        .fetch_all(pool)
        .await?;
        Ok(readers.into_iter().collect())
    }

    /// Notes that it is over: no run goes on with it.
    pub async fn finish(&self, pool: &PgPool) -> Result<(), sqlx::Error> {
        sqlx::query(r#"DELETE FROM "ou_begun_notices" WHERE "id" = $1"#)
            .bind(self.id)
            .execute(pool)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn a_begun_notice_goes_once_to_each_reader_until_it_is_over() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let kind = BegunNoticeKind::StatusPageReport;
        let due: DateTime<Utc> = "2026-12-01T09:00:00Z".parse()?;
        let now = due + Duration::seconds(30);
        let (page, other) = (Uuid::new_v4(), Uuid::new_v4());
        let mut connection = pool.acquire().await?;
        for about in [page, other] {
            let given_up = BegunNotice::begin(&mut connection, kind, about, due, now).await?;
            assert_eq!(given_up, None);
        }

        // A run is handed each of its kind once, and none of another.
        let reminder = BegunNoticeKind::MaintenanceReminder;
        assert_eq!(BegunNotice::next(&pool, reminder, now).await?, None);
        let report = BegunNotice::next(&pool, kind, now).await?.ok_or("none")?;
        assert_eq!((report.about, report.due_at), (page, due));
        assert_eq!((report.began_at, report.is_with_some), (now, false));
        assert_eq!(report.given_up_due_at, None);
        let second = BegunNotice::next(&pool, kind, now).await?.ok_or("one")?;
        assert_eq!(second.about, other);
        assert_eq!(BegunNotice::next(&pool, kind, now).await?, None);

        // Ada is sent it once, Ben was not sent it after all, and Cleo's address took none.
        assert!(report.take(&pool, "ada").await?);
        assert!(!report.take(&pool, "ada").await?);
        assert!(report.take(&pool, "ben").await?);
        report.give_back(&pool, "ben").await?;
        assert!(report.take(&pool, "cleo").await?);
        report.miss(&pool, "cleo", "No such address.").await?;
        assert!(!report.take(&pool, "cleo").await?);
        let refused = Some("No such address.".to_owned());
        assert_eq!(
            report.readers(&pool).await?,
            BTreeMap::from([("ada".to_owned(), None), ("cleo".to_owned(), refused)])
        );

        // What is over goes to nobody, and the run after this one is not handed it.
        second.finish(&pool).await?;
        assert!(!second.take(&pool, "ada").await?);
        let later = now + Duration::minutes(1);
        let again = BegunNotice::next(&pool, kind, later).await?.ok_or("none")?;
        assert_eq!((again.about, again.is_with_some), (page, true));
        assert_eq!(BegunNotice::next(&pool, kind, later).await?, None);

        // The next one of a page gives up the one before it, and begins with nobody.
        let next_due = due + Duration::days(31);
        let given_up = BegunNotice::begin(&mut connection, kind, page, next_due, next_due).await?;
        assert_eq!(given_up, Some(again));
        let next = BegunNotice::next(&pool, kind, next_due)
            .await?
            .ok_or("none")?;
        assert_eq!((next.due_at, next.is_with_some), (next_due, false));
        assert_eq!(next.given_up_due_at, Some(due));
        assert!(next.take(&pool, "ada").await?);
        Ok(())
    }
}
