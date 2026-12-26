//! A service, a host or another resource with days of its own keeps its telemetry no longer than
//! its project may (#18912), through the hooks the app registers.

use ou_app::database::register_telemetry_validation_hooks;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

use crate::support::TestResult;

/// What saving a service of `project` with these days answers.
async fn saving(
    service: &PgService,
    project: Uuid,
    days: Value,
) -> TestResult<Result<(), DbError>> {
    let mut row: PgRow = serde_json::from_value(days)?;
    let name = format!("service-{}", Uuid::new_v4());
    for (column, text) in [
        ("projectId", project.to_string()),
        ("name", name.clone()),
        ("slug", name),
    ] {
        row.insert(column.to_string(), Value::String(text));
    }
    let mut props = InteractionProps::root();
    props.is_root = false;
    props.is_master_admin = true;
    props.tenant_id = Some(project.to_string());
    let table = find_table("Service").ok_or("no Service table")?;
    let created = service.create(table, row, &props, Vec::new()).await;
    Ok(created.map(|_| ()))
}

async fn run(pool: &PgPool, sql: &'static str) -> TestResult {
    sqlx::query(sql).execute(pool).await?;
    Ok(())
}

#[tokio::test]
async fn a_service_keeps_its_telemetry_no_longer_than_its_project_may() -> TestResult {
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let mut hooks = PgHookRegistry::new();
    register_telemetry_validation_hooks(&mut hooks, Some(pool.clone()))?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', 'acme')"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    run(
        &pool,
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "maxTelemetryRetentionInDays")
           VALUES ('00000000-0000-0000-0000-000000000000', 1, 30)
           ON CONFLICT ("_id") DO UPDATE SET "maxTelemetryRetentionInDays" = 30"#,
    )
    .await?;

    let of_all = json!({ "retainTelemetryDataForDays": 90 });
    let of_errors =
        json!({ "telemetryRetentionConfig": { "traces": { "byStatus": { "2": 90 } } } });
    for (days, what) in [
        (&of_all, "Telemetry Retention (Days)"),
        (&of_errors, "Traces (Error) retention"),
    ] {
        let why = format!("{what} (90\u{a0}days) cannot exceed this server's maximum telemetry retention of 30\u{a0}days. Set 30 or fewer days.");
        let answer = saving(&service, project, days.clone()).await?;
        assert_eq!(answer, Err(DbError::BadData(why)));
    }
    // How long session replays may be kept is a list of its own.
    let of_replays = json!({ "telemetryRetentionConfig": { "sessionReplay": { "default": 90 } } });
    assert_eq!(saving(&service, project, of_replays).await?, Ok(()));

    // With the maximum out of reach no days can be compared with it, so none are saved.
    let few = json!({ "retainTelemetryDataForDays": 7 });
    run(&pool, r#"ALTER TABLE "GlobalConfig" RENAME TO "Away""#).await?;
    let answer = saving(&service, project, few.clone()).await?;
    assert!(
        !matches!(answer, Ok(()) | Err(DbError::BadData(_))),
        "{answer:?}"
    );
    run(&pool, r#"ALTER TABLE "Away" RENAME TO "GlobalConfig""#).await?;
    assert_eq!(saving(&service, project, few).await?, Ok(()));

    // A project without a limit.
    run(
        &pool,
        r#"UPDATE "Project" SET "maxTelemetryRetentionInDays" = 0"#,
    )
    .await?;
    assert_eq!(saving(&service, project, of_all).await?, Ok(()));
    assert_eq!(saving(&service, project, of_errors).await?, Ok(()));
    Ok(())
}
