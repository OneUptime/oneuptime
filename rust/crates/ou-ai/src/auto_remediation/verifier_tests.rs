use chrono::Utc;
use uuid::Uuid;

use super::*;
use crate::auto_remediation::command_plan::{CommandPlan, PlanExecutionStatus};
use crate::auto_remediation::runbook_rollback::ForwardRun;
use crate::auto_remediation::suggestion::{Suggestion, SuggestionType};
use crate::auto_remediation::telemetry_signals::RunTimes;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn stub_sug(id: Uuid, project_id: Uuid, runbook_exec_id: Option<Uuid>) -> Suggestion {
    Suggestion {
        id,
        project_id,
        incident_id: None,
        alert_id: None,
        ai_run_id: None,
        auto_remediation_rule_id: None,
        rule_name_snapshot: None,
        suggestion_type: SuggestionType::Runbook,
        runbook_id: Some(Uuid::new_v4()),
        runbook_name_snapshot: Some("Restart API".to_string()),
        runbook_execution_id: runbook_exec_id,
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

#[test]
fn report_summary_and_look_at_runbook_and_commands_cover_all_branches() {
    let report = VerificationReport {
        verified: 2,
        failed: 1,
        skipped: 3,
        waiting: 4,
        taken_up: 1,
        errors: 2,
        first_error: Some("err".to_string()),
    };
    let s = report.summary();
    assert!(s.contains("2 fix(es) helped"));
    assert!(s.contains("1 did not"));
    assert!(s.contains("2 could not be looked at"));

    let pid = Uuid::new_v4();
    let no_exec = stub_sug(Uuid::new_v4(), pid, None);
    assert!(matches!(
        look_at_runbook(&no_exec, None, false),
        Ran::Settled(_)
    ));

    let with_exec = stub_sug(Uuid::new_v4(), pid, Some(Uuid::new_v4()));
    assert!(matches!(
        look_at_runbook(&with_exec, None, false),
        Ran::Settled(_)
    ));

    let mk_run = |status: &str| RunbookRun {
        status: status.to_string(),
        times: RunTimes {
            started_at: Some(Utc::now()),
            ended_at: Some(Utc::now()),
        },
        run: ForwardRun {
            runbook_id: with_exec.runbook_id,
            trigger_details: None,
        },
    };
    assert!(matches!(
        look_at_runbook(&with_exec, Some(&mk_run("Failed")), false),
        Ran::Settled(_)
    ));
    assert!(matches!(
        look_at_runbook(&with_exec, Some(&mk_run("Cancelled")), false),
        Ran::Settled(_)
    ));
    assert!(matches!(
        look_at_runbook(&with_exec, Some(&mk_run("Completed")), false),
        Ran::Done(_)
    ));
    assert!(matches!(
        look_at_runbook(&with_exec, Some(&mk_run("Running")), true),
        Ran::Settled(_)
    ));
    assert!(matches!(
        look_at_runbook(&with_exec, Some(&mk_run("Running")), false),
        Ran::Running
    ));

    // look_at_commands
    assert!(matches!(look_at_commands(None, false), Ran::Settled(_)));
    let failed_plan = CommandPlan {
        commands: Vec::new(),
        execution_status: Some(PlanExecutionStatus::Failed),
        execution_started_at: None,
        execution_completed_at: None,
        rollback_status: None,
        rollback_heartbeat_at: None,
        telemetry_verification_baseline: None,
    };
    assert!(matches!(
        look_at_commands(Some(&failed_plan), false),
        Ran::Settled(_)
    ));
}

#[tokio::test]
async fn add_to_note_persists_and_logs_on_missing_table() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let sug_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'VerNoteProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("vn-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "status", "executionMode", "suggestionType"
           ) VALUES ($1, 1, $2, 'AutoExecuted', 'FullAuto', 'Runbook')"#,
    )
    .bind(sug_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let sug = stub_sug(sug_id, project_id, None);
    add_to_note(&pool, &sug, "Did not help.", "Rollback ran.").await;
    let note: Option<String> = sqlx::query_scalar(
        r#"SELECT "verificationNote" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
    )
    .bind(sug_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(note.as_deref(), Some("Did not help. Rollback ran."));

    sqlx::query(r#"DROP TABLE "AutoRemediationSuggestion" CASCADE"#)
        .execute(&pool)
        .await?;
    add_to_note(&pool, &sug, "x", "y").await;
    Ok(())
}
