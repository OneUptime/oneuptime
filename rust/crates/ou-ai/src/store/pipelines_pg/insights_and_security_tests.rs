use std::sync::Arc;

use chrono::Utc;
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use uuid::Uuid;

use super::PgAiPipelinesStore;
use crate::store::AiPipelineStore;

#[tokio::test]
async fn pg_list_open_insights_via_service_and_encryption_keys(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let store = PgAiPipelinesStore::with_service(pool.clone(), Arc::clone(&service))
        .with_encryption_keys("primary-secret", Some("prev-secret".to_string()));

    assert!(store.pg_pool().is_some());
    assert!(store.pg_service().is_some());
    assert_eq!(
        store.encryption_keys(),
        Some(("primary-secret", Some("prev-secret")))
    );

    let project_id = Uuid::new_v4();
    let insight_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'Insights Service Test', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("ins-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AIInsight" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "insightType", "status", "severity", "fingerprint", "title", "detailMarkdown",
               "serviceName", "occurrenceCount", "firstSeenAt", "lastSeenAt"
           ) VALUES ($1, $2, $2, 1, $3, 'ErrorSpike', 'ActionRequired', 'High', 'fp-open-1',
                     'Elevated 500s on API', 'Details', 'api', 12, $2, $2)"#,
    )
    .bind(insight_id)
    .bind(now)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let root = InteractionProps::root();
    let rows = store
        .list_open_insights(&project_id.to_string(), Some(&root), 10)
        .await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, insight_id.to_string());
    assert_eq!(rows[0].title, "Elevated 500s on API");
    assert_eq!(rows[0].occurrence_count, Some(12));

    // Also exercise the raw-SQL path when caller is None
    let raw_rows = store
        .list_open_insights(&project_id.to_string(), None, 10)
        .await?;
    assert_eq!(raw_rows.len(), 1);
    assert_eq!(raw_rows[0].id, insight_id.to_string());
    assert_eq!(raw_rows[0].title, "Elevated 500s on API");
    assert_eq!(raw_rows[0].occurrence_count, Some(12));
    Ok(())
}
