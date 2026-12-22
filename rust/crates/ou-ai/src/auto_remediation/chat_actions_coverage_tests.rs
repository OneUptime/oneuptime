use std::sync::Arc;

use chrono::Utc;
use ou_db_pg::workspace_messaging::NotPortedWorkspaceMessaging;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use uuid::Uuid;

use super::super::chat_message::{RemediationApprovalStep, RemediationChatFix};
use super::super::suggestion::{SuggestionStatus, SuggestionType};
use super::{AiRemediationApprovalPresses, LoadedFix};

#[tokio::test]
async fn chat_actions_read_subject_header_covers_alert_and_fallback_and_runbook_approvals(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let handler = AiRemediationApprovalPresses::new(
        pool.clone(),
        service,
        Arc::new(NotPortedWorkspaceMessaging),
        Some("https://dash.example.com/".to_string()),
        Some("OneUptime".to_string()),
    );
    assert!(format!("{handler:?}").contains("AiRemediationApprovalPresses"));

    let project_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let sev_id = Uuid::new_v4();
    let state_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'ChatAct Test', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("ca-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, $2, $2, 1, $3, 'High', 'high', 1, '#ff0000')"#,
    )
    .bind(sev_id)
    .bind(now)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "order", "color")
           VALUES ($1, $2, $2, 1, $3, 'Triggered', 1, '#ff0000')"#,
    )
    .bind(state_id)
    .bind(now)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Alert" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "title",
               "currentAlertStateId", "alertSeverityId", "alertNumber", "alertNumberWithPrefix"
           ) VALUES ($1, $2, $2, 1, $3, 'High CPU on web-1', $4, $5, 7, 'AL-7')"#,
    )
    .bind(alert_id)
    .bind(now)
    .bind(project_id)
    .bind(state_id)
    .bind(sev_id)
    .execute(&pool)
    .await?;

    let mut loaded = LoadedFix {
        fix: RemediationChatFix {
            suggestion_id: Uuid::new_v4(),
            project_id,
            incident_id: None,
            alert_id: Some(alert_id),
            suggestion_type: SuggestionType::Runbook,
            command_plan: None,
            raw_command_plan: None,
            mcp_tool_call_plan: None,
            raw_mcp_tool_call_plan: None,
            runbook_id: None,
            runbook_name: None,
            runbook_track_record: None,
            verification_window_minutes: None,
            approvals_needed: 1,
        },
        status: SuggestionStatus::Suggested,
        ai_run_id: None,
        approved_by_user_id: None,
        approved_at: None,
        first_approved_by_user_id: None,
        first_approved_plan_fingerprint: None,
        dismissed_by_user_id: None,
        dismissed_at: None,
    };

    // Runbook fix approvals short-circuit to Only/needed=1
    let approvals = handler.get_fix_approvals(&loaded).await;
    assert_eq!(approvals.needed, 1);
    assert_eq!(approvals.step, RemediationApprovalStep::Only);

    // Alert header lookup
    let (label, title) = handler.read_subject_header(&loaded).await;
    assert_eq!(label, "Alert AL-7");
    assert_eq!(title.as_deref(), Some("High CPU on web-1"));

    // Fallback when neither incident nor alert is set
    loaded.fix.alert_id = None;
    let (fallback, none_title) = handler.read_subject_header(&loaded).await;
    assert_eq!(fallback, "The fix");
    assert!(none_title.is_none());
    Ok(())
}
