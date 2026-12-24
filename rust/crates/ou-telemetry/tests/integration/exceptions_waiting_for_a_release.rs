//! An exception that was resolved in the next release waits for it: what the release that it was
//! resolved after still sends leaves it resolved. One that was resolved plainly waits for none.

use crate::merged_exceptions::{Project, TestResult};
use chrono::Utc;
use ou_telemetry::exception_store::{
    save_or_update_telemetry_exceptions_batch, TelemetryExceptionPayload,
};

#[tokio::test]
async fn an_exception_is_reopened_by_the_releases_that_its_resolve_leaves() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::new(&pool).await?;
    for (resolved_after, seen_in, is_reopened) in [
        (None, None, true),
        (None, Some("1.4.0"), true),
        (Some("1.4.0"), Some("1.4.0"), false),
        (Some("1.4.0"), None, false),
        (Some("1.4.0"), Some("1.3.0"), true),
        (Some("1.4.0"), Some("1.5.0"), true),
    ] {
        let case = format!("resolved after {resolved_after:?}, seen in {seen_in:?}");
        let exception = project.exception(Some(&case), None).await?;
        sqlx::query(
            r#"UPDATE "TelemetryException" SET "resolvedInReleaseAfter" = $2 WHERE "_id" = $1"#,
        )
        .bind(exception)
        .bind(resolved_after)
        .execute(&pool)
        .await?;
        let occurrence = TelemetryExceptionPayload {
            release: seen_in.map(str::to_string),
            ..project.occurrence(&case)
        };
        save_or_update_telemetry_exceptions_batch(&pool, &[occurrence], Utc::now()).await?;
        assert_eq!(project.state(exception).await?, (!is_reopened, 2), "{case}");
    }
    Ok(())
}
