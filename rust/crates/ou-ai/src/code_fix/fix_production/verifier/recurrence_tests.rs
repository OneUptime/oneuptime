use std::sync::Arc;

use chrono::Utc;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map};
use uuid::Uuid;

use super::super::super::check::FixProductionStatus;
use super::super::{FixProductionVerifier, FollowedFix};
use super::RecurrenceSubjectKind;

fn dummy_fix(project_id: Uuid, baseline: Map<String, serde_json::Value>) -> FollowedFix {
    FollowedFix {
        id: Uuid::new_v4(),
        project_id,
        ai_run_id: None,
        data_security_issue_id: None,
        created_by_user_id: None,
        code_repository_id: None,
        created_at: Some(Utc::now()),
        merge_commit_sha: None,
        merged_at: Some(Utc::now()),
        production_status: Some("Watching".to_string()),
        production_status_at: Some(Utc::now()),
        production_summary: None,
        production_check: Some("Recurrence".to_string()),
        production_baseline: baseline,
        pull_request_number: Some(12),
        pull_request_url: None,
        deployed_at: None,
        deployed_version: None,
        deployed_commit_sha: None,
        repo_organization_name: None,
        repo_name: None,
        repository: None,
        linked_fix_shown_written: false,
    }
}

#[tokio::test]
async fn recurrence_subject_reads_external_watch_monitor_ids_and_monitors_named(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let verifier = FixProductionVerifier::new(pool.clone(), db, ch);

    let project_id = Uuid::new_v4();
    let mon_status_id = Uuid::new_v4();
    let mon_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'Recurrence Test', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("rec-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "color", "priority", "isArchived")
           VALUES ($1, $2, $2, 1, $3, 'Up', 'up', '#00ff00', 1, FALSE)"#,
    )
    .bind(mon_status_id)
    .bind(now)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ($1, $2, $2, 1, $3, 'API Ping', 'api-ping', 'API', $4)"#,
    )
    .bind(mon_id)
    .bind(now)
    .bind(project_id)
    .bind(mon_status_id)
    .execute(&pool)
    .await?;

    // 1. External watch with targetMonitorIds resolves monitors_named()
    let mut baseline = Map::new();
    baseline.insert(
        "externalWatch".to_string(),
        json!({
            "mode": "Recurrence",
            "targetSubjectKind": "alert",
            "targetMonitorIds": [mon_id.to_string(), "not-a-uuid"]
        }),
    );
    let fix = dummy_fix(project_id, baseline);
    let subject = verifier.recurrence_subject(&fix).await?;
    match subject {
        Ok(sub) => {
            assert_eq!(sub.kind, RecurrenceSubjectKind::Alert);
            assert_eq!(sub.monitor_ids, vec![mon_id]);
            assert!(sub.monitor_label.contains("API Ping"));
        }
        Err(v) => return Err(format!("expected subject, got verdict: {}", v.summary).into()),
    }

    // 2. No run and no external watch -> Unverifiable
    let empty_fix = dummy_fix(project_id, Map::new());
    let missing = verifier.recurrence_subject(&empty_fix).await?;
    assert!(matches!(
        missing,
        Err(v) if v.status == FixProductionStatus::Unverifiable
    ));
    Ok(())
}
