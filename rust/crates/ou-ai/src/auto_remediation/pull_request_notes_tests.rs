use std::sync::Arc;

use async_trait::async_trait;
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::code_webhooks::ProductNameSource;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct StaticProductName(Option<String>);

#[async_trait]
impl ProductNameSource for StaticProductName {
    async fn product_name(&self) -> Option<String> {
        self.0.clone()
    }
}

#[tokio::test]
async fn fix_pull_request_notes_covers_gitops_cloud_reply_chain_and_non_web_urls() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let messaging = Arc::new(RecordedChannels::default());
    let notes = FixPullRequestNotes::new(
        pool.clone(),
        Arc::clone(&service),
        messaging.clone(),
        Some(Arc::new(StaticProductName(Some("AcmeOps".to_string())))),
    );
    assert!(format!("{notes:?}").contains("FixPullRequestNotes"));

    // Invalid UUIDs and missing runs no-op cleanly
    notes
        .opened("not-uuid", "not-uuid", "https://example.com/pr/1", "PR")
        .await;
    let project_id = Uuid::new_v4();
    notes
        .opened(
            &project_id.to_string(),
            &Uuid::new_v4().to_string(),
            "https://example.com/pr/1",
            "PR",
        )
        .await;

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'PrNotesProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("prnotes-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let state_id = Uuid::new_v4();
    let sev_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order")
           VALUES ($1, 1, $2, 'Triggered', '#ff0000', 1)"#,
    )
    .bind(state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "alertNumber")
           VALUES ($1, 1, $2, 'High CPU', $3, $4, 1)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(state_id)
    .bind(sev_id)
    .execute(&pool)
    .await?;

    let fix_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "alertId", "status", "executionMode", "suggestionType"
           ) VALUES ($1, 1, $2, $3, 'Approved', 'Suggest', 'CommandPlan')"#,
    )
    .bind(fix_id)
    .bind(project_id)
    .bind(alert_id)
    .execute(&pool)
    .await?;

    // 1. GitOps task + reply run (exercises codeTaskId follow + web address + non-web address)
    let gitops_task = Uuid::new_v4();
    let gitops_reply = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "triggeredByAutoRemediationSuggestionId", "taskContext"
           ) VALUES ($1, 1, $2, 'CodeFix', 'Completed', $3, $4)"#,
    )
    .bind(gitops_task)
    .bind(project_id)
    .bind(fix_id)
    .bind(json!({
        "declaredCodeChange": {
            "suggestionId": fix_id.to_string(),
            "sequence": 1,
            "managedAsCode": "Argo CD Application \"shop\"",
            "resourceType": "KubernetesCluster",
            "command": "kubectl scale deployment/checkout --replicas=5 -n prod"
        }
    }))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "codeTaskId")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed', $3)"#,
    )
    .bind(gitops_reply)
    .bind(project_id)
    .bind(gitops_task)
    .execute(&pool)
    .await?;

    notes
        .opened(
            &project_id.to_string(),
            &gitops_reply.to_string(),
            "https://github.com/acme/infra/pull/42",
            "Scale checkout",
        )
        .await;
    notes
        .opened(
            &project_id.to_string(),
            &gitops_task.to_string(),
            "pr-ref-local",
            "Scale checkout",
        )
        .await;

    // 2. Cloud Terraform task (exercises non-GitOps branch + default product name + web/non-web)
    let cloud_notes = FixPullRequestNotes::new(pool.clone(), Arc::clone(&service), messaging, None);
    let cloud_task = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "triggeredByAutoRemediationSuggestionId", "taskContext"
           ) VALUES ($1, 1, $2, 'CodeFix', 'Completed', $3, $4)"#,
    )
    .bind(cloud_task)
    .bind(project_id)
    .bind(fix_id)
    .bind(json!({
        "declaredCodeChange": {
            "suggestionId": fix_id.to_string(),
            "sequence": 1,
            "managedAsCode": "Terraform",
            "resourceType": "AwsAccount",
            "command": "cloud scale-out arn:aws:ecs:us-east-1:123456789012:service/prod/checkout-api --count 8"
        }
    }))
    .execute(&pool)
    .await?;

    cloud_notes
        .opened(
            &project_id.to_string(),
            &cloud_task.to_string(),
            "https://github.com/acme/tf/pull/99",
            "Scale ECS service",
        )
        .await;
    cloud_notes
        .opened(
            &project_id.to_string(),
            &cloud_task.to_string(),
            "not-a-url",
            "Scale ECS service",
        )
        .await;

    // 3. Run without declaredCodeChange no-ops cleanly
    let plain_task = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed')"#,
    )
    .bind(plain_task)
    .bind(project_id)
    .execute(&pool)
    .await?;
    cloud_notes
        .opened(
            &project_id.to_string(),
            &plain_task.to_string(),
            "https://github.com/acme/tf/pull/100",
            "Unrelated",
        )
        .await;

    let feed_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AlertFeed" WHERE "projectId" = $1 AND "alertId" = $2"#,
    )
    .bind(project_id)
    .bind(alert_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(feed_count, 4);

    Ok(())
}
