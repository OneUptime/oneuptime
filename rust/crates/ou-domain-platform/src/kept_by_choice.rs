//! What a project keeps of its own data only while a switch of its settings is on: the masked
//! samples of Data Security's findings, and the failing rows of Data Observability's checks.
//!
//! Once the switch is off nothing of it is left, whatever runs at that moment. What writes a row
//! that holds some asks the switch in the transaction that writes it ([`KeptByChoice::is_kept`]),
//! and what empties the rows waits first for those that were told it was on. Nobody edited these
//! rows: they keep their `updatedAt`, and no workflow starts.

use crate::data_security::jobs::EMPTY_MASKED_SAMPLES_JOB;
use crate::security_data_hooks::common::id_of;
use async_trait::async_trait;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{DbError, PgRow, PostgresErrorTranslator, UpdateBy};
use ou_workers::queues::QueueName;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Data that a project keeps by choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeptByChoice {
    /// The masked samples of its findings: kept until somebody turns that off.
    MaskedSamples,
    /// The rows that its checks found failing: kept once somebody turns that on.
    FailingRows,
}

impl KeptByChoice {
    /// The switch, a column of the project's settings.
    const fn switch(self) -> &'static str {
        match self {
            Self::MaskedSamples => "keepMaskedSamples",
            Self::FailingRows => "keepFailingRows",
        }
    }

    /// Whether the project keeps it, asked in the transaction that writes a row with it.
    pub(crate) async fn is_kept(
        self,
        connection: &mut PgConnection,
        project_id: Uuid,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended($1, 0))")
            .bind(self.lock_of(project_id))
            .execute(&mut *connection)
            .await?;
        // A statement of its own: it sees what was saved while this one waited.
        sqlx::query_scalar(match self {
            Self::MaskedSamples => {
                r#"SELECT NOT EXISTS (
                       SELECT 1 FROM "DataSecuritySetting"
                       WHERE "projectId" = $1 AND "keepMaskedSamples" = false AND "deletedAt" IS NULL)"#
            }
            Self::FailingRows => {
                r#"SELECT EXISTS (
                       SELECT 1 FROM "DataObservabilitySetting"
                       WHERE "projectId" = $1 AND "keepFailingRows" = true AND "deletedAt" IS NULL)"#
            }
        })
        .bind(project_id)
        .fetch_one(connection)
        .await
    }

    /// Waits until each row that was told it is kept is written. Those that ask later wait for the
    /// transaction `connection` is in, and then see what it saves.
    async fn wait_for_writes(
        self,
        connection: &mut PgConnection,
        project_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(self.lock_of(project_id))
            .execute(connection)
            .await
            .map(drop)
    }

    fn lock_of(self, project_id: Uuid) -> String {
        format!("kept-by-choice:{}:{project_id}", self.switch())
    }

    /// Has the rows emptied with an update that turns the switch off.
    pub(crate) fn go_with(self, update_by: &mut UpdateBy) {
        if update_by.data.contains_key(self.switch()) {
            update_by.writes.push(Arc::new(self));
        }
    }
}

/// Goes with the project's settings: with the switch off, its rows are emptied. The checks' go in
/// the same transaction. Findings can be many thousands, so a job empties them, and is tried until
/// it is done.
#[async_trait]
impl WritesWithRecord for KeptByChoice {
    fn columns(&self) -> &'static [&'static str] {
        match self {
            Self::MaskedSamples => &["projectId", "keepMaskedSamples"],
            Self::FailingRows => &["projectId", "keepFailingRows"],
        }
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        _before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let project_id = id_of(after, "projectId").and_then(|id| Uuid::parse_str(&id).ok());
        let is_off = after.get(self.switch()) == Some(&Value::Bool(false));
        let Some(project_id) = project_id.filter(|_| is_off) else {
            return Ok(());
        };
        let emptied = match self {
            Self::MaskedSamples => {
                let job = JobWithRecord {
                    queue: QueueName::Worker.as_str(),
                    // One for each time: a job that waits may start before this is saved.
                    idempotency_key: format!("data-security-empty-samples-{}", Uuid::new_v4()),
                    payload: json!({
                        "jobName": EMPTY_MASKED_SAMPLES_JOB,
                        "data": { "projectId": project_id },
                    }),
                    held_for: Duration::ZERO,
                };
                job.queue_until_done_on(connection).await
            }
            Self::FailingRows => empty_failing_rows(connection, project_id).await,
        };
        emptied.map_err(|error| PostgresErrorTranslator::translate_sqlx(&error, None))
    }
}

/// Deletes the rows that the project's checks kept.
async fn empty_failing_rows(
    connection: &mut PgConnection,
    project_id: Uuid,
) -> Result<(), sqlx::Error> {
    KeptByChoice::FailingRows
        .wait_for_writes(connection, project_id)
        .await?;
    sqlx::query(
        r#"UPDATE "DataCheck" SET "failingRowsSample" = NULL
           WHERE "projectId" = $1 AND "failingRowsSample" IS NOT NULL AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .execute(connection)
    .await
    .map(drop)
}

/// Empties the samples of all the project's findings, a store at a time, and answers how many
/// findings had some. Those found before the switch was turned off go, also when it is on again:
/// the next scan of a store brings new ones then.
pub(crate) async fn empty_masked_samples(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<u64, sqlx::Error> {
    let mut turn = pool.begin().await?;
    KeptByChoice::MaskedSamples
        .wait_for_writes(&mut turn, project_id)
        .await?;
    turn.commit().await?;
    let stores: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "dataStoreId" FROM "DataStoreFinding"
           WHERE "projectId" = $1 AND "maskedSamples" <> '[]'::jsonb"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let mut emptied = 0;
    for store in stores {
        emptied += sqlx::query(
            r#"UPDATE "DataStoreFinding" SET "maskedSamples" = '[]'::jsonb
               WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "maskedSamples" <> '[]'::jsonb"#,
        )
        .bind(project_id)
        .bind(store)
        .execute(pool)
        .await?
        .rows_affected();
    }
    Ok(emptied)
}

/// Goes with a finding that is written with samples: a project that keeps none any more has none in
/// it either.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SamplesWhileKept;

#[async_trait]
impl WritesWithRecord for SamplesWhileKept {
    fn columns(&self) -> &'static [&'static str] {
        &["_id", "projectId"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        _before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let id = |column: &str| Uuid::parse_str(&id_of(after, column)?).ok();
        let Some((finding_id, project_id)) = id("_id").zip(id("projectId")) else {
            return Ok(());
        };
        let failed = |error: sqlx::Error| {
            PostgresErrorTranslator::translate_sqlx(&error, Some("DataStoreFinding"))
        };
        let are_kept = KeptByChoice::MaskedSamples
            .is_kept(connection, project_id)
            .await
            .map_err(failed)?;
        if are_kept {
            return Ok(());
        }
        sqlx::query(
            r#"UPDATE "DataStoreFinding" SET "maskedSamples" = '[]'::jsonb WHERE "_id" = $1"#,
        )
        .bind(finding_id)
        .execute(connection)
        .await
        .map(drop)
        .map_err(failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error;

    /// Whether somebody waits for a lock in this test's database.
    async fn is_waited_for(pool: &PgPool) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                            WHERE datname = current_database() AND wait_event_type = 'Lock')",
        )
        .fetch_one(pool)
        .await
    }

    #[tokio::test]
    async fn samples_on_their_way_are_there_before_the_findings_are_emptied(
    ) -> Result<(), Box<dyn Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let [project, store, finding] = [(); 3].map(|()| Uuid::new_v4());
        for record in [
            format!(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
                   VALUES ('{project}', 1, 'Shop', 'shop')"#
            ),
            format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
                   VALUES ('{store}', 1, '{project}', 'Orders', 'orders', 'PostgreSQL')"#
            ),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(record))
                .execute(&pool)
                .await?;
        }
        let samples = KeptByChoice::MaskedSamples;

        // A scan was told that samples are kept, and somebody turns them off before it is done.
        let mut scan = pool.begin().await?;
        assert!(samples.is_kept(&mut scan, project).await?);
        sqlx::query(
            r#"INSERT INTO "DataSecuritySetting" ("version", "projectId", "keepMaskedSamples")
               VALUES (1, $1, false)"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        let emptying = tokio::spawn({
            let pool = pool.clone();
            async move { empty_masked_samples(&pool, project).await }
        });
        while !is_waited_for(&pool).await? {
            assert!(!emptying.is_finished());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        sqlx::query(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId",
                                               "findingKey", "dataTypeId", "location", "maskedSamples")
               VALUES ($1, 1, $2, $3, 'email', 'email-address', 'email', '["a***"]')"#,
        )
        .bind(finding)
        .bind(project)
        .bind(store)
        .execute(&mut *scan)
        .await?;
        scan.commit().await?;
        assert_eq!(emptying.await??, 1);
        let left: Value = sqlx::query_scalar(
            r#"SELECT "maskedSamples" FROM "DataStoreFinding" WHERE "_id" = $1"#,
        )
        .bind(finding)
        .fetch_one(&pool)
        .await?;
        assert_eq!(left, json!([]));

        // The next one is told that they are not.
        let mut scan = pool.begin().await?;
        assert!(!samples.is_kept(&mut scan, project).await?);
        Ok(())
    }
}
