use std::sync::Arc;

use ou_db_pg::{
    find_table, HookContext, InteractionProps, PgRow, PgService, PgServiceConfig, SqlxPgExecutor,
};
use serde_json::{json, Map};
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn ai_run_hooks_covers_anonymous_narrowing_carried_list_and_task_number_fallback(
) -> TestResult {
    // Anonymous caller rejected with NotAuthenticated
    let anon = InteractionProps::default();
    assert!(matches!(
        ai_run_narrowing(&anon),
        Err(DbError::NotAuthenticated(_))
    ));

    // carried_list deduplicates, lowercases, and ignores malformed / non-string items
    let id1 = Uuid::new_v4();
    let id2 = Uuid::new_v4();
    let mut row: PgRow = Map::new();
    row.insert(
        "carriedIncidentIds".to_string(),
        json!([
            id1.to_string().to_uppercase(),
            id1.to_string(),
            "not-a-uuid",
            42,
            format!("  {}  ", id2),
        ]),
    );
    let parsed = carried_list(&row, "carriedIncidentIds");
    assert_eq!(parsed, vec![id1.to_string(), id2.to_string()]);
    assert!(carried_list(&row, "missing").is_empty());

    // next_task_number error fallback when Project table is dropped
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    sqlx::query(r#"DROP TABLE "Project" CASCADE"#)
        .execute(&pool)
        .await?;
    let table = find_table("AIRun").ok_or("AIRun table missing")?;
    let ctx = HookContext {
        service: &db,
        table,
    };
    assert_eq!(next_task_number(&ctx, Uuid::new_v4()).await, None);

    Ok(())
}
