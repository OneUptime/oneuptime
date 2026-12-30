//! A team's or a label's ingestion budget written through `PgService` with its hooks
//! (`OU_TEST_PG_URL`; skipped without it): what Node's
//! `TelemetryIngestionTeamLabelBudgetService` refused.

use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_telemetry::team_label_budget::{
    TeamLabelBudgetHooks, NEEDS_A_BUDGET, NEEDS_ONE_TARGET, TARGET_CANNOT_CHANGE,
};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[tokio::test]
async fn a_team_budget_is_one_teams_and_within_the_projects() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, team, label) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let other_team = Uuid::new_v4();
    // The project may send 10 GB of logs a day, and 20 GB of everything.
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "logsDailyIngestionBudgetInGB", "totalDailyIngestionBudgetInGB")
           VALUES ($1, 1, 'Acme', 'acme', 10, 20)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    for (id, name) in [(team, "Payments"), (other_team, "Search")] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, $3, lower($3), 1)"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version") VALUES ($1, $2, 'EU', 'eu', '#3b82f6', 1)"#,
    )
    .bind(label)
    .bind(project)
    .execute(&pool)
    .await?;
    let mut hooks = PgHookRegistry::new();
    let budgets = TeamLabelBudgetHooks::new(Some(pool.clone()));
    hooks.register("TelemetryIngestionTeamLabelBudget", Arc::new(budgets))?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let table = ou_db_pg::find_table("TelemetryIngestionTeamLabelBudget").ok_or("the table")?;
    let root = InteractionProps::root();
    let row = |value: Value| value.as_object().cloned().unwrap_or_default();
    let add = |data: Value| {
        let mut data = row(data);
        data.insert("projectId".to_string(), json!(project));
        service.create(table, data, &root, Vec::new())
    };
    let logs = "logsDailyIngestionBudgetInGB";
    for (data, refusal) in [
        (json!({ logs: 5 }), NEEDS_ONE_TARGET.to_string()),
        (json!({ "teamId": team, "labelId": label, logs: 5 }), NEEDS_ONE_TARGET.to_string()),
        (json!({ "teamId": team, logs: "" }), NEEDS_A_BUDGET.to_string()),
        (
            json!({ "teamId": team, logs: "12" }),
            "This daily logs budget (12 GB) is more than the project's (10 GB). A team's or a label's budget can only subdivide its project's: set 10 GB or less, or leave it empty to use the project's.".to_string(),
        ),
        (
            json!({ "teamId": team, "tracesDailyIngestionBudgetInGB": 25 }),
            "This daily traces budget (25 GB) is more than the project's (20 GB). A team's or a label's budget can only subdivide its project's: set 20 GB or less, or leave it empty to use the project's.".to_string(),
        ),
    ] {
        let refused = add(data).await.map(|_| ());
        assert_eq!(refused, Err(DbError::BadData(refusal)));
    }

    let created = add(json!({ "teamId": team, logs: "7.5" })).await?;
    let id = Uuid::parse_str(created.record["_id"].as_str().unwrap_or_default())?;
    let edit = |data: Value| service.update_one_by_id(table, id, row(data), None, &root);
    // A budget for another team of the project is a new one.
    assert_eq!(
        edit(json!({ "teamId": other_team })).await,
        Err(DbError::BadData(TARGET_CANNOT_CHANGE.to_string()))
    );
    let cleared = json!({
        logs: null,
        "tracesDailyIngestionBudgetInGB": null,
        "metricsDailyIngestionBudgetInGB": null,
        "profilesDailyIngestionBudgetInGB": null,
    });
    assert_eq!(
        edit(cleared).await,
        Err(DbError::BadData(NEEDS_A_BUDGET.to_string()))
    );
    assert_eq!(edit(json!({ logs: 10 })).await, Ok(1));
    let kept: f64 = sqlx::query_scalar(
        r#"SELECT "logsDailyIngestionBudgetInGB"::float8 FROM "TelemetryIngestionTeamLabelBudget" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(&pool)
    .await?;
    assert!((kept - 10.0).abs() < f64::EPSILON, "{kept}");
    Ok(())
}
