use chrono::{Duration, Utc};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use serde_json::json;
use uuid::Uuid;

use super::{finite_number, FixProductionSideEffectGuard};

#[test]
fn finite_number_parses_numbers_and_numeric_strings_and_rejects_invalid() {
    assert_eq!(finite_number(Some(&json!(2.5))), Some(2.5));
    assert_eq!(finite_number(Some(&json!(" 14.25 "))), Some(14.25));
    assert_eq!(finite_number(Some(&json!("   "))), None);
    assert_eq!(finite_number(Some(&json!("NaN"))), None);
    assert_eq!(finite_number(Some(&json!(true))), None);
    assert_eq!(finite_number(None), None);
}

#[tokio::test]
async fn read_new_exception_types_filters_excluded_fingerprints_and_maps_rows(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let guard = FixProductionSideEffectGuard::new(ch, pool.clone());

    let project_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'SideEffect Guard', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("seg-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug")
           VALUES ($1, $2, $2, 1, $3, 'orders', 'orders')"#,
    )
    .bind(svc_id)
    .bind(now)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let kept = Uuid::new_v4();
    // The last was merged into the first, whose count holds its occurrences.
    for (id, fp, ex_type, cnt, merged_into) in [
        (kept, "fp-keep", "RangeError", 12i32, None),
        (Uuid::new_v4(), "fp-skip", "OldError", 99i32, None),
        (Uuid::new_v4(), "fp-merged", "RangeError", 7i32, Some(kept)),
    ] {
        sqlx::query(
            r#"INSERT INTO "TelemetryException" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "primaryEntityId",
                   "exceptionType", "message", "fingerprint", "occuranceCount",
                   "firstSeenAt", "lastSeenAt", "firstSeenInRelease",
                   "mergedIntoTelemetryExceptionId"
               ) VALUES ($1, $2, $2, 1, $3, $4, $5, 'msg', $6, $7, $2, $2, 'v3.0.0', $8)"#,
        )
        .bind(id)
        .bind(now)
        .bind(project_id)
        .bind(svc_id)
        .bind(ex_type)
        .bind(fp)
        .bind(cnt)
        .bind(merged_into)
        .execute(&pool)
        .await?;
    }

    let found = guard
        .read_new_exception_types(
            project_id,
            svc_id,
            "v3.0.0",
            now - Duration::hours(1),
            now + Duration::hours(1),
            &["fp-skip".to_string()],
        )
        .await?;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].exception_type, "RangeError");
    assert_eq!(found[0].occurrence_count, 12);
    Ok(())
}
