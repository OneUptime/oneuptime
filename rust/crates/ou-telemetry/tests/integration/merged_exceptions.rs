//! An occurrence of a merged exception counts for the one it was merged into, whatever else the
//! project has merged (#17434).

use crate::logged::Logged;
use chrono::Utc;
use ou_telemetry::exception_store::{
    save_or_update_telemetry_exceptions_batch, TelemetryExceptionPayload,
};
use sqlx::PgPool;
use uuid::Uuid;

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// What is said when the merges of a project cannot be read.
const UNREAD: &str = "merged exceptions of the project could not be read";

pub(super) struct Project {
    pool: PgPool,
    id: Uuid,
    service: Uuid,
}

impl Project {
    pub(super) async fn new(pool: &PgPool) -> TestResult<Self> {
        let id = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Shop', $1::text, 1)"#)
            .bind(id)
            .execute(pool)
            .await?;
        Ok(Self {
            pool: pool.clone(),
            id,
            service: Uuid::new_v4(),
        })
    }

    /// An exception that was resolved, merged into another or not.
    pub(super) async fn exception(
        &self,
        fingerprint: Option<&str>,
        merged_into: Option<Uuid>,
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "TelemetryException"
                 ("_id", "version", "projectId", "primaryEntityId", "primaryEntityType", "fingerprint",
                  "message", "isResolved", "markedAsResolvedAt", "lastSeenAt", "mergedIntoTelemetryExceptionId")
               VALUES ($1, 1, $2, $3, 'Service', $4, 'Card declined', TRUE, NOW() - INTERVAL '1 hour',
                       NOW() - INTERVAL '2 hours', $5)"#,
        )
        .bind(id)
        .bind(self.id)
        .bind(self.service)
        .bind(fingerprint)
        .bind(merged_into)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    pub(super) fn occurrence(&self, fingerprint: &str) -> TelemetryExceptionPayload {
        TelemetryExceptionPayload {
            project_id: self.id.to_string(),
            primary_entity_id: self.service.to_string(),
            primary_entity_type: Some("Service".to_string()),
            fingerprint: fingerprint.to_string(),
            message: Some("Card declined".to_string()),
            stack_trace: None,
            exception_type: None,
            release: None,
            environment: None,
            unhandled: false,
            occurred_at: Some(Utc::now()),
            occurrences: 1,
        }
    }

    /// Whether an exception is still resolved, and how often it was seen.
    pub(super) async fn state(&self, id: Uuid) -> TestResult<(bool, i32)> {
        Ok(sqlx::query_as(
            r#"SELECT "isResolved", "occuranceCount" FROM "TelemetryException" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?)
    }
}

#[tokio::test]
async fn an_exception_without_a_fingerprint_stops_no_other_merge() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::new(&pool).await?;
    let survivor = project.exception(Some("survivor"), None).await?;
    let merged = project.exception(Some("merged"), Some(survivor)).await?;
    let of_nothing = project.exception(None, Some(survivor)).await?;
    let nameless = project.exception(None, None).await?;
    let into_nameless = project
        .exception(Some("into nameless"), Some(nameless))
        .await?;

    let batch = [
        project.occurrence("merged"),
        project.occurrence("into nameless"),
    ];
    save_or_update_telemetry_exceptions_batch(&pool, &batch, Utc::now()).await?;
    assert_eq!(project.state(survivor).await?, (false, 2));
    assert_eq!(project.state(merged).await?.1, 2);
    assert_eq!(project.state(into_nameless).await?.1, 2);
    assert_eq!(project.state(nameless).await?, (true, 1));
    assert_eq!(project.state(of_nothing).await?, (true, 1));

    // A project with too many merges to read them all with each batch.
    let other = project.exception(Some("other"), None).await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryException"
             ("version", "projectId", "primaryEntityId", "fingerprint", "mergedIntoTelemetryExceptionId")
           SELECT 1, $1, $2, 'more ' || n, $3 FROM generate_series(1, 5001) AS n"#,
    )
    .bind(project.id)
    .bind(project.service)
    .bind(other)
    .execute(&pool)
    .await?;
    save_or_update_telemetry_exceptions_batch(&pool, &batch, Utc::now()).await?;
    assert_eq!(project.state(survivor).await?, (false, 3));
    assert_eq!(project.state(nameless).await?, (true, 1));
    assert_eq!(project.state(other).await?, (true, 1));

    // Only the second read is told the fingerprints: PostgreSQL rejects NUL bytes in the
    // fingerprint filter (logging `UNREAD`), while the subsequent upsert sanitizes NUL to
    // U+FFFD so the batch still lands (#21944).
    let (logged, _guard) = Logged::start();
    let refused = [project.occurrence("merged\0")];
    let saved = save_or_update_telemetry_exceptions_batch(&pool, &refused, Utc::now()).await;
    assert!(saved.is_ok(), "{saved:?}");
    let said = logged.with(UNREAD);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains(&project.id.to_string()), "{said:?}");
    let sanitized_saved: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "TelemetryException"
           WHERE "projectId" = $1 AND "fingerprint" = $2"#,
    )
    .bind(project.id)
    .bind("merged\u{FFFD}")
    .fetch_one(&pool)
    .await?;
    assert_eq!(sanitized_saved, 1);
    Ok(())
}

#[tokio::test]
async fn merges_that_cannot_be_read_are_logged_with_their_project() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::new(&pool).await?;
    let batch = [project.occurrence("merged")];
    pool.close().await;
    let (logged, _guard) = Logged::start();
    let saved = save_or_update_telemetry_exceptions_batch(&pool, &batch, Utc::now()).await;
    assert!(saved.is_err());
    let said = logged.with(UNREAD);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains(&project.id.to_string()), "{said:?}");
    Ok(())
}
