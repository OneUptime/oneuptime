//! A service, a host or another resource with days of its own keeps its telemetry no longer than
//! its project may (#18912), through the hooks the app registers.

use ou_app::database::register_telemetry_validation_hooks;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor,
};
use ou_telemetry::{resolve_telemetry_retention_days, TelemetryPillar};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

use crate::support::TestResult;

/// An administrator of the server, at work in `project`.
fn administrator_in(project: Uuid) -> InteractionProps {
    let mut props = InteractionProps::root();
    props.is_root = false;
    props.is_master_admin = true;
    props.tenant_id = Some(project.to_string());
    props
}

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
    let table = find_table("Service").ok_or("no Service table")?;
    let created = service
        .create(table, row, &administrator_in(project), Vec::new())
        .await;
    Ok(created.map(|_| ()))
}

async fn run(pool: &PgPool, sql: &'static str) -> TestResult {
    sqlx::query(sql).execute(pool).await?;
    Ok(())
}

/// A service with the app's hooks, and a project whose server keeps telemetry for 30 days at
/// most.
async fn a_project(pool: &PgPool) -> TestResult<(PgService, Uuid)> {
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
    .execute(pool)
    .await?;
    run(
        pool,
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "maxTelemetryRetentionInDays")
           VALUES ('00000000-0000-0000-0000-000000000000', 1, 30)
           ON CONFLICT ("_id") DO UPDATE SET "maxTelemetryRetentionInDays" = 30"#,
    )
    .await?;
    Ok((service, project))
}

/// 0 days are none of its own (#20816): the released versions save them, and Terraform, a
/// script or a form sends back what is stored with whatever else it changes.
#[tokio::test]
async fn a_service_with_0_days_keeps_those_of_its_project() -> TestResult {
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (service, project) = a_project(&pool).await?;
    let of_its_own = |days: Value| {
        json!({
            "retainTelemetryDataForDays": days,
            "telemetryRetentionConfig": { "logs": { "default": days, "bySeverity": { "Error": days } } },
        })
    };
    assert_eq!(
        saving(&service, project, of_its_own(json!(0))).await?,
        Ok(())
    );
    let stored: (Uuid, Option<i32>, Option<Value>) = sqlx::query_as(
        r#"SELECT "_id", "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "Service""#,
    )
    .fetch_one(&pool)
    .await?;
    let config = of_its_own(json!(0))["telemetryRetentionConfig"].clone();
    assert_eq!((stored.1, stored.2), (Some(0), Some(config.clone())));

    // Kept as long as its project keeps its own.
    for severity in ["Error", "Information"] {
        let days = resolve_telemetry_retention_days(
            TelemetryPillar::Logs,
            Some(severity),
            Some(&config),
            stored.1.map(i64::from),
            None,
            Some(21),
            None,
        );
        assert_eq!(days, 21, "{severity}");
    }

    // Sent back with a new name.
    let table = find_table("Service").ok_or("no Service table")?;
    let mut sent: PgRow = serde_json::from_value(of_its_own(json!(0)))?;
    sent.insert("name".to_string(), json!("Checkout"));
    service
        .update_one_by_id(table, stored.0, sent, None, &administrator_in(project))
        .await?;
    let name: String = sqlx::query_scalar(r#"SELECT "name" FROM "Service""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(name, "Checkout");

    // What is no number of days is refused, in either column.
    for days in [json!(-1), json!(3651)] {
        for column in ["retainTelemetryDataForDays", "telemetryRetentionConfig"] {
            let mut sent = of_its_own(days.clone());
            let sent = json!({ column: sent[column].take() });
            let answer = saving(&service, project, sent).await?;
            assert!(
                matches!(answer, Err(DbError::BadData(_))),
                "{column} {days}: {answer:?}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_service_keeps_its_telemetry_no_longer_than_its_project_may() -> TestResult {
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (service, project) = a_project(&pool).await?;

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
