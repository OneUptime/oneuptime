use std::sync::Arc;

use chrono::Utc;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use uuid::Uuid;

use super::ScopeReads;
use crate::code_fix::telemetry_scope::TelemetryScope;

#[tokio::test]
async fn telemetry_scope_reads_rum_applications_from_pg() -> Result<(), Box<dyn std::error::Error>>
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let project_id = Uuid::new_v4();
    let rum_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'Scope RUM Test', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("srum-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "RumApplication" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "appIdentifier")
           VALUES ($1, $2, $2, 1, $3, 'Storefront Web', 'storefront-web', 'com.acme.web')"#,
    )
    .bind(rum_id)
    .bind(now)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let scope = TelemetryScope::new(db, pool);
    let apps = scope.rum_applications(project_id).await?;
    assert_eq!(apps.len(), 1);
    assert_eq!(apps[0].id, rum_id);
    assert_eq!(apps[0].name, "Storefront Web");
    assert_eq!(apps[0].app_identifier, "com.acme.web");
    Ok(())
}
