//! An ingestion key's own budgets, written through `PgService` with its hooks
//! (`OU_TEST_PG_URL`; skipped without it): within what its project may send (#17538).

use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_model_hooks::resource_defaults::TelemetryIngestionKeyHooks;
use ou_telemetry::budget_ceiling::KeyBudgetHooks;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const TABLE: &str = "TelemetryIngestionKey";

fn service(pool: &PgPool) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    hooks.register(TABLE, Arc::new(TelemetryIngestionKeyHooks::new(None)))?;
    hooks.register_additional(TABLE, Arc::new(KeyBudgetHooks))?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

#[tokio::test]
async fn a_keys_budgets_are_within_its_projects() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, without_budgets) = (Uuid::new_v4(), Uuid::new_v4());
    // Of its 20 GB a day the project may send 10 GB of logs, and its admins gave metrics 4 GB.
    for sql in [
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "totalIngestionRateLimitInMBPerSecond")
           VALUES ('00000000-0000-0000-0000-000000000000', 1, 5)"#
            .to_string(),
        format!(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "logsDailyIngestionBudgetInGB",
                 "totalDailyIngestionBudgetInGB", "projectMetricsDailyIngestionBudgetInGB")
               VALUES ('{project}', 1, 'Acme', 'acme', 10, 20, 4),
                      ('{without_budgets}', 1, 'Free', 'free', NULL, NULL, NULL)"#
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await?;
    }
    let service = service(&pool)?;
    let table = ou_db_pg::find_table(TABLE).ok_or(TABLE)?;
    let root = InteractionProps::root();
    let row = |value: Value| value.as_object().cloned().unwrap_or_default();
    let add = |project: Uuid, data: Value| {
        let mut data = row(data);
        data.insert("name".to_string(), json!("Checkout"));
        data.insert("projectId".to_string(), json!(project));
        service.create(table, data, &root, Vec::new())
    };
    let logs = "logsDailyIngestionBudgetInGB";
    let created = add(project, json!({ logs: "10" })).await?.record;
    let id = Uuid::parse_str(created["_id"].as_str().unwrap_or_default())?;
    let edit = |data: Value| service.update_one_by_id(table, id, row(data), None, &root);

    for (data, refusal) in [
        (
            json!({ logs: "50" }),
            "This key's daily logs budget (50 GB) is more than the project's (10 GB). A key's budget can only subdivide its project's: set 10 GB or less, or leave it empty to use the project's.",
        ),
        (
            json!({ "tracesDailyIngestionBudgetInGB": 25 }),
            "This key's daily traces budget (25 GB) is more than the project's (20 GB). A key's budget can only subdivide its project's: set 20 GB or less, or leave it empty to use the project's.",
        ),
        (
            json!({ "metricsDailyIngestionBudgetInGB": 5 }),
            "This key's daily metrics budget (5 GB) is more than the project's (4 GB). A key's budget can only subdivide its project's: set 4 GB or less, or leave it empty to use the project's.",
        ),
        (
            json!({ "securityEventsIngestionRateLimitInMBPerSecond": 8 }),
            "This key's security events rate limit (8 MB per second) is more than the project's (5 MB per second). A key's limit can only subdivide its project's: set 5 MB per second or less, or leave it empty to use the project's.",
        ),
    ] {
        let refused = Err(DbError::BadData(refusal.to_string()));
        assert_eq!(add(project, data.clone()).await.map(|_| ()), refused);
        assert_eq!(edit(data).await.map(|_| ()), refused);
    }
    assert_eq!(
        edit(json!({ logs: 7.5, "metricsDailyIngestionBudgetInGB": 4 })).await,
        Ok(1)
    );
    add(without_budgets, json!({ logs: 5000 })).await?;

    // The project's budget is lowered later: that does not lock the key.
    sqlx::query(r#"UPDATE "Project" SET "logsDailyIngestionBudgetInGB" = 1"#)
        .execute(&pool)
        .await?;
    assert_eq!(edit(json!({ "name": "Checkout EU" })).await, Ok(1));
    assert_eq!(edit(json!({ logs: null })).await, Ok(1));
    Ok(())
}
