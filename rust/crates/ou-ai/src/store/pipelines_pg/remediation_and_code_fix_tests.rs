use chrono::Utc;
use ou_db_pg::DbError;
use serde_json::json;
use uuid::Uuid;

use super::PgAiPipelinesStore;
use crate::store::{AiPipelineStore, AutoRemediationSuggestionRecord};

#[tokio::test]
async fn pg_upsert_remediation_suggestion_inserts_updates_and_rejects_deleted(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgAiPipelinesStore::new(pool.clone());

    let project_id = Uuid::new_v4();
    let suggestion_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'Upsert Rem Test', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("rem-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // 1. Insert via upsert
    let mut rec = AutoRemediationSuggestionRecord::new(
        suggestion_id.to_string(),
        project_id.to_string(),
        "Suggested",
    );
    rec.rule_name_snapshot = Some("Auto Scale Rule".to_string());
    rec.suggestion_type = "CommandPlan".to_string();
    rec.rationale_markdown = Some("Scale out web pods".to_string());
    rec.command_plan = Some(json!({"commands": []}));

    let created = store.upsert_remediation_suggestion(rec.clone()).await?;
    assert_eq!(created.id, suggestion_id.to_string());
    assert_eq!(created.status, "Suggested");

    // 2. Update existing row on conflict
    rec.status = "Approved".to_string();
    rec.rationale_markdown = Some("Approved by operator".to_string());
    let updated = store.upsert_remediation_suggestion(rec.clone()).await?;
    assert_eq!(updated.status, "Approved");
    assert_eq!(
        updated.rationale_markdown.as_deref(),
        Some("Approved by operator")
    );

    // 3. Soft-delete row -> upsert returns DbError::NotFound
    sqlx::query(r#"UPDATE "AutoRemediationSuggestion" SET "deletedAt" = $2 WHERE "_id" = $1"#)
        .bind(suggestion_id)
        .bind(now)
        .execute(&pool)
        .await?;

    let err = store.upsert_remediation_suggestion(rec).await;
    assert!(matches!(err, Err(DbError::NotFound(_))));
    Ok(())
}
