use chrono::{Duration, Utc};
use uuid::Uuid;

use super::read_new_exception_types;

#[tokio::test]
async fn read_new_exception_types_loads_matching_release_exceptions_from_pg(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let exc_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'RepoProf Test', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("rp-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug")
           VALUES ($1, $2, $2, 1, $3, 'checkout', 'checkout')"#,
    )
    .bind(svc_id)
    .bind(now)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // The second was merged into the first, whose count holds its occurrences.
    for (id, fingerprint, count, merged_into) in [
        (exc_id, "fp-rp-1", 23, None),
        (Uuid::new_v4(), "fp-rp-2", 9, Some(exc_id)),
    ] {
        sqlx::query(
            r#"INSERT INTO "TelemetryException" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "primaryEntityId",
                   "exceptionType", "message", "stackTrace", "fingerprint", "occuranceCount",
                   "firstSeenAt", "lastSeenAt", "firstSeenInRelease",
                   "mergedIntoTelemetryExceptionId"
               ) VALUES ($1, $2, $2, 1, $3, $4, 'TypeError', 'undefined field',
                         '    at parse (src/a.ts:10:2)', $5, $6, $2, $2, 'v2.4.0', $7)"#,
        )
        .bind(id)
        .bind(now)
        .bind(project_id)
        .bind(svc_id)
        .bind(fingerprint)
        .bind(count)
        .bind(merged_into)
        .execute(&pool)
        .await?;
    }

    let rows = read_new_exception_types(
        &pool,
        project_id,
        svc_id,
        "v2.4.0",
        now - Duration::hours(1),
        now + Duration::hours(1),
    )
    .await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].exception_type, "TypeError");
    assert_eq!(rows[0].occurrence_count, 23);
    assert!(rows[0].stack_trace.is_some());
    Ok(())
}
