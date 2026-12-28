use std::sync::Arc;

use chrono::Utc;
use ou_code_host::allowance::CodeRepositoryAllowance;
use ou_db_pg::{DbError, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::json;
use uuid::Uuid;

use super::{
    has_connected_repository, is_ai_enabled, refused, run_llm_provider_id,
    run_repository_allowance, subject_service_name,
};

#[tokio::test]
async fn subject_run_helpers_cover_allowance_ai_enabled_connected_repo_and_alert_monitor_name(
) -> Result<(), Box<dyn std::error::Error>> {
    assert!(matches!(refused("nope"), DbError::BadData(m) if m == "nope"));

    let repo_id = Uuid::new_v4();
    let picked_ctx = json!({ "pickedCodeRepositoryId": repo_id.to_string() });
    let allowance = run_repository_allowance(Some(&picked_ctx));
    assert!(!allowance.is_every_repository);
    assert_eq!(allowance.repository_ids, vec![repo_id.to_string()]);
    assert_eq!(
        run_llm_provider_id(&format!("  {repo_id}  ")),
        Some(repo_id)
    );

    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    let project_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();
    let alert_state_id = Uuid::new_v4();
    let now = Utc::now();

    assert!(!is_ai_enabled(&pool, project_id).await?);

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug", "enableAi")
           VALUES ($1, $2, $2, 1, 'Subject Run Test', $3, TRUE)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("sub-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    assert!(is_ai_enabled(&pool, project_id).await?);

    // No connected repo yet
    assert!(!has_connected_repository(&service, &pool, project_id, None).await?);
    // Empty allowance returns false immediately
    let empty_allow = CodeRepositoryAllowance {
        is_every_repository: false,
        repository_ids: Vec::new(),
    };
    assert!(!has_connected_repository(&service, &pool, project_id, Some(&empty_allow)).await?);

    // Add GitHub repo with installation id
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug",
               "organizationName", "repositoryName", "repositoryHostedAt",
               "gitHubAppInstallationId"
           ) VALUES ($1, $2, $2, 1, $3, 'api', 'api', 'acme', 'api', 'GitHub', 'inst-1')"#,
    )
    .bind(repo_id)
    .bind(now)
    .bind(project_id)
    .execute(&pool)
    .await?;

    assert!(has_connected_repository(&service, &pool, project_id, Some(&allowance)).await?);

    // Alert monitor lookup for subject_service_name
    let mon_status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "color", "priority", "isArchived")
           VALUES ($1, $2, $2, 1, $3, 'Operational', 'operational', '#00ff00', 1, FALSE)"#,
    )
    .bind(mon_status_id)
    .bind(now)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ($1, $2, $2, 1, $3, 'Checkout Health', 'checkout-health', 'API', $4)"#,
    )
    .bind(monitor_id)
    .bind(now)
    .bind(project_id)
    .bind(mon_status_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, $2, $2, 1, $3, 'Crit', 'crit', 1, '#ff0000')"#,
    )
    .bind(alert_sev_id)
    .bind(now)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "order", "color")
           VALUES ($1, $2, $2, 1, $3, 'Triggered', 1, '#ff0000')"#,
    )
    .bind(alert_state_id)
    .bind(now)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Alert" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "title",
               "currentAlertStateId", "alertSeverityId", "monitorId", "alertNumber"
           ) VALUES ($1, $2, $2, 1, $3, 'High latency', $4, $5, $6, 1)"#,
    )
    .bind(alert_id)
    .bind(now)
    .bind(project_id)
    .bind(alert_state_id)
    .bind(alert_sev_id)
    .bind(monitor_id)
    .execute(&pool)
    .await?;

    assert_eq!(
        subject_service_name(&pool, project_id, None, Some(alert_id)).await?,
        Some("Checkout Health".to_string())
    );
    assert_eq!(
        subject_service_name(&pool, project_id, None, None).await?,
        None
    );
    Ok(())
}
