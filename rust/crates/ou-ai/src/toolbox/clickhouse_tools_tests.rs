use std::sync::Arc;

use chrono::Utc;
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use uuid::Uuid;

use super::executor::{PgClickHouseToolExecutor, ToolCallerContext};

#[tokio::test]
async fn read_feature_flag_service_names_uses_viewer_resource_access_and_handles_empty_ids(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let project_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'FF Service Names', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("ffsn-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug")
           VALUES ($1, $2, $2, 1, $3, 'Checkout API', 'checkout-api')"#,
    )
    .bind(svc_id)
    .bind(now)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let caller = ToolCallerContext {
        project_id,
        user_id: None,
        ai_run_id: None,
        allow_mutations: false,
        shared_report_of: None,
    };
    let executor = PgClickHouseToolExecutor::new(pool.clone(), None, caller)
        .with_viewer_resource_access(db, InteractionProps::root());

    // Invalid/empty IDs return empty map cleanly
    assert!(executor
        .read_feature_flag_service_names(&["not-a-uuid".to_string()])
        .await
        .is_empty());

    // Valid UUID resolves via PgService::find_by
    let names = executor
        .read_feature_flag_service_names(&[svc_id.to_string(), svc_id.to_string().to_uppercase()])
        .await;
    assert_eq!(
        names
            .get(&svc_id.to_string().to_lowercase())
            .map(String::as_str),
        Some("Checkout API")
    );

    // Direct SQL path when viewer_resource_access is None (both happy path and DB error)
    let raw_executor = PgClickHouseToolExecutor::new(
        pool.clone(),
        None,
        ToolCallerContext {
            project_id,
            user_id: None,
            ai_run_id: None,
            allow_mutations: false,
            shared_report_of: None,
        },
    );
    let raw_names = raw_executor
        .read_feature_flag_service_names(&[svc_id.to_string()])
        .await;
    assert_eq!(
        raw_names
            .get(&svc_id.to_string().to_lowercase())
            .map(String::as_str),
        Some("Checkout API")
    );

    sqlx::query(r#"DROP TABLE "Service" CASCADE"#)
        .execute(&pool)
        .await?;
    assert!(raw_executor
        .read_feature_flag_service_names(&[svc_id.to_string()])
        .await
        .is_empty());
    Ok(())
}
