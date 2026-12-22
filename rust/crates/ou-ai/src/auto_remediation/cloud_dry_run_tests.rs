use chrono::Utc;
use uuid::Uuid;

use super::*;
use crate::auto_remediation::command_plan::{CommandStepType, PlanCommand, PolicyVerdict};
use crate::auto_remediation::suggestion::{Suggestion, SuggestionType};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn stub_fix(id: Uuid, project_id: Uuid) -> Suggestion {
    Suggestion {
        id,
        project_id,
        incident_id: None,
        alert_id: None,
        ai_run_id: None,
        auto_remediation_rule_id: None,
        rule_name_snapshot: None,
        suggestion_type: SuggestionType::CommandPlan,
        runbook_id: None,
        runbook_name_snapshot: None,
        runbook_execution_id: None,
        kubernetes_cluster_id: None,
        resource_type: Some("AwsAccount".to_string()),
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

fn stub_change(runner_id: &str, resource_id: Option<String>, command: &str) -> PlanCommand {
    PlanCommand {
        sequence: 1,
        step_type: CommandStepType::ResourceCommand,
        runner_id: runner_id.to_string(),
        runner_name_snapshot: "aws-agent".to_string(),
        kubernetes_cluster_id: None,
        kubernetes_cluster_name_snapshot: None,
        kubectl_tier: None,
        resource_type: Some(AiResourceType::AwsAccount),
        resource_id,
        resource_name_snapshot: None,
        resource_command_tier: None,
        managed_as_code: None,
        command: command.to_string(),
        timeout_in_ms: 30_000,
        rationale: "scale".to_string(),
        expected_effect: "recover".to_string(),
        rollback_command: None,
        policy_verdict: PolicyVerdict::AutoApproved,
        rolled_back_change_id: None,
        was_auto_executed: false,
        git_ops: None,
        revert_watch: None,
        git_ops_lasting_fix: None,
        dry_run: None,
        reach: None,
        track_record: None,
        execution: None,
        rollback_execution: None,
    }
}

#[test]
fn refusal_reason_covers_plain_non_lead_single_line_and_multiline_cases() {
    assert_eq!(refusal_reason("plain error"), "plain error");
    assert_eq!(
        refusal_reason("Other prefix would be refused: quota exceeded"),
        "Other prefix would be refused: quota exceeded"
    );
    assert_eq!(
        refusal_reason(&format!(
            "{DRY_RUN_LEAD} scale-out{WOULD_BE_REFUSED}missing permission"
        )),
        "missing permission"
    );
    assert_eq!(
        refusal_reason(&format!(
            "{DRY_RUN_LEAD} scale-out{WOULD_BE_REFUSED}missing permission\ndetail line"
        )),
        "missing permission\ndetail line"
    );
}

#[tokio::test]
async fn hand_over_and_start_for_proposed_plan_cover_policy_agent_identifier_and_job_insert(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let sug_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ($1, 1, 'CloudDryRunProj', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("cdr-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    start_for_proposed_plan(&pool, sug_id, None);
    let empty_plan = CommandPlan {
        commands: Vec::new(),
        execution_status: None,
        execution_started_at: None,
        execution_completed_at: None,
        rollback_status: None,
        rollback_heartbeat_at: None,
        telemetry_verification_baseline: None,
    };
    start_for_proposed_plan(&pool, sug_id, Some(&empty_plan));

    let fix = stub_fix(sug_id, project_id);
    let ch = stub_change("not-a-uuid", None, "cloud dry-run scale-out --count 2");

    // 1. Denied command by policy
    let denied = hand_over(
        &pool,
        &fix,
        &ch,
        AiResourceType::AwsAccount,
        "rm -rf /",
        now,
    )
    .await;
    assert!(denied.is_err());

    // 2. Non-dry-run read command refused
    let not_dry = hand_over(
        &pool,
        &fix,
        &ch,
        AiResourceType::AwsAccount,
        "aws ecs describe-services --cluster prod --services api",
        now,
    )
    .await;
    assert!(not_dry.is_err());

    // 3. Dry-run command with invalid runner/resource UUID
    let bad_ids = hand_over(
        &pool,
        &fix,
        &ch,
        AiResourceType::AwsAccount,
        "cloud dry-run scale-out --service api --count 3",
        now,
    )
    .await;
    assert!(bad_ids.is_err());

    Ok(())
}
