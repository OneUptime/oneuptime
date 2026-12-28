use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use uuid::Uuid;

use super::PgAiPipelinesStore;
use crate::store::AiPipelineStore;

#[tokio::test]
async fn what_is_only_noted_is_not_listed_among_the_insights_in_front_of_people(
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

    for (minutes_ago, status) in [
        "Detected",
        "ActionRequired",
        "FixOpened",
        "Resolved",
        "Dismissed",
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            r#"INSERT INTO "AIInsight" (
                   "version", "projectId", "insightType", "status", "severity", "fingerprint",
                   "title", "detailMarkdown", "serviceName", "occurrenceCount", "firstSeenAt",
                   "lastSeenAt"
               ) VALUES (1, $1, 'NewException', $2, 'High', $2, $2, 'Details', 'api', 12, $3, $3)"#,
        )
        .bind(project_id)
        .bind(status)
        .bind(now - Duration::minutes(i64::try_from(minutes_ago)?))
        .execute(&pool)
        .await?;
    }

    // Read under a caller's own permissions, and as the server itself.
    let root = InteractionProps::root();
    for caller in [Some(&root), None] {
        let rows = store
            .list_asking_insights(&project_id.to_string(), caller, 10)
            .await?;
        let titles: Vec<&str> = rows.iter().map(|row| row.title.as_str()).collect();
        assert_eq!(titles, ["ActionRequired", "FixOpened"]);
        assert_eq!(rows[0].occurrence_count, Some(12));
    }
    Ok(())
}
