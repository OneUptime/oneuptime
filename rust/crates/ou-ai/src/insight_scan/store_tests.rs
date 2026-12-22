use chrono::Utc;
use uuid::Uuid;

use super::{find_stranded_detected_insights, reroute_stranded_insights, STATUS_DETECTED};

#[tokio::test]
async fn list_and_reroute_stranded_insights_moves_detected_rows_to_action_required(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let insight_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'Stranded Insight Test', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("strand-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AIInsight" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "insightType", "status", "severity", "fingerprint", "title", "detailMarkdown",
               "occurrenceCount", "firstSeenAt", "lastSeenAt"
           ) VALUES ($1, $2, $2, 1, $3, 'ErrorSpike', $4, 'High', 'fp-strand-1',
                     'Stranded insight', 'Details', 5, $2, $2)"#,
    )
    .bind(insight_id)
    .bind(now)
    .bind(project_id)
    .bind(STATUS_DETECTED)
    .execute(&pool)
    .await?;

    let stranded = find_stranded_detected_insights(&pool, project_id).await?;
    assert_eq!(stranded, vec![insight_id]);

    let moved = reroute_stranded_insights(&pool, project_id).await?;
    assert_eq!(moved, 1);

    let after = find_stranded_detected_insights(&pool, project_id).await?;
    assert!(after.is_empty());
    Ok(())
}
