use std::sync::Arc;

use chrono::Utc;
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::auto_remediation::suggestion::SuggestionType;
use crate::external_mcp::check::ExternalMcpSettings;
use crate::external_mcp::egress::McpEgress;
use crate::external_mcp::limits::McpTimeouts;
use crate::external_mcp::store::PgExternalMcpServerStore;
use crate::external_mcp::toolkit::ExternalMcpAccess;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn make_suggestion(id: Uuid, project_id: Uuid, incident_id: Option<Uuid>) -> Suggestion {
    Suggestion {
        id,
        project_id,
        incident_id,
        alert_id: None,
        ai_run_id: None,
        auto_remediation_rule_id: None,
        rule_name_snapshot: None,
        suggestion_type: SuggestionType::McpToolCalls,
        runbook_id: None,
        runbook_name_snapshot: None,
        runbook_execution_id: None,
        kubernetes_cluster_id: None,
        resource_type: None,
        resource_id: None,
        command_plan: None,
        mcp_tool_call_plan: None,
        verification_window_minutes: Some(15),
        created_at: Some(Utc::now()),
        updated_at: Some(Utc::now()),
        approved_at: None,
        runbook_track_record: None,
        verification_deadline_at: None,
        verification_note: None,
        auto_resolve_on_recovery: false,
    }
}

#[tokio::test]
async fn undo_mcp_changes_covers_missing_access_missing_row_already_attempted_and_fail_paths(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    let project_id = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'McpRbProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("mcprb-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Open', 'open', '#ff0000', 1)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber")
           VALUES ($1, 1, $2, 'Mcp outage', 'mcp-outage', $3, $4, 1)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;

    // 1. No external_mcp configured -> None
    let no_mcp_services = RemediationServices::new(
        pool.clone(),
        Arc::clone(&db),
        Arc::new(RecordedChannels::default()),
    );
    let missing_sug = make_suggestion(Uuid::new_v4(), project_id, Some(inc_id));
    assert!(undo_mcp_changes(&no_mcp_services, &missing_sug)
        .await
        .is_none());

    // 2. With external_mcp configured: missing suggestion row -> NoRollbackConfigured
    let store = Arc::new(PgExternalMcpServerStore::new(
        pool.clone(),
        Arc::clone(&db),
        "test-secret",
        None,
    ));
    let access = ExternalMcpAccess {
        store,
        settings: ExternalMcpSettings {
            timeouts: McpTimeouts::default(),
            egress: McpEgress::default(),
            app_version: None,
        },
    };
    let services = RemediationServices::new(
        pool.clone(),
        Arc::clone(&db),
        Arc::new(RecordedChannels::default()),
    )
    .with_external_mcp(Some(access.clone()));

    let missing_res = undo_mcp_changes(&services, &missing_sug)
        .await
        .ok_or("expected Undone")?;
    assert_eq!(missing_res.outcome, RollbackOutcome::NoRollbackConfigured);

    // 3. Undo::fail with rollback = None vs rollback = Some(...)
    let sug_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "incidentId", "status", "executionMode",
               "suggestionType", "mcpToolCallPlan", "verificationStatus"
           ) VALUES ($1, 1, $2, $3, 'AutoExecuted', 'FullAuto', 'McpToolCalls', $4, 'Failed')"#,
    )
    .bind(sug_id)
    .bind(project_id)
    .bind(inc_id)
    .bind(json!({"toolCalls": []}))
    .execute(&pool)
    .await?;

    let sug = make_suggestion(sug_id, project_id, Some(inc_id));

    let mut state_none = Undo {
        services: &services,
        access: &access,
        suggestion: &sug,
        plan: json!({"toolCalls": []}),
        rollback: None,
    };
    let fail_none = state_none.fail("unexpected transport error").await;
    assert_eq!(fail_none.outcome, RollbackOutcome::Failed);
    assert!(fail_none.summary.contains("unexpected transport error"));

    let mut state_some = Undo {
        services: &services,
        access: &access,
        suggestion: &sug,
        plan: json!({"toolCalls": []}),
        rollback: Some(RollbackPlan {
            status: RollbackStatus::Running,
            outcome: None,
            started_at: Some("2026-10-01T00:00:00Z".to_string()),
            completed_at: None,
            summary: None,
            error_message: None,
            steps: Vec::new(),
            skipped_calls: Vec::new(),
        }),
    };
    let fail_some = state_some.fail("downstream mcp server unreachable").await;
    assert_eq!(fail_some.outcome, RollbackOutcome::Failed);
    assert!(fail_some.summary.contains("Manual intervention"));

    Ok(())
}
