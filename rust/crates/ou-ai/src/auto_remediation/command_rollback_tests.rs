use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_db_pg::workspace_messaging::NotPortedWorkspaceMessaging;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::json;
use uuid::Uuid;

use super::{still_applied, undo_commands, Undone};
use crate::auto_remediation::command_plan::{CommandPlan, RollbackStatus};
use crate::auto_remediation::git_ops::{
    CommandGitOps, GitOpsController, RevertWatch, WatchedField,
};
use crate::auto_remediation::suggestion::{Suggestion, SuggestionType};
use crate::auto_remediation::RemediationServices;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn make_suggestion(id: Uuid, project_id: Uuid) -> Suggestion {
    Suggestion {
        id,
        project_id,
        incident_id: None,
        alert_id: None,
        ai_run_id: None,
        auto_remediation_rule_id: None,
        rule_name_snapshot: None,
        suggestion_type: SuggestionType::CommandPlan,
        command_plan: None,
        mcp_tool_call_plan: None,
        verification_window_minutes: None,
        resource_type: None,
        resource_id: None,
        kubernetes_cluster_id: None,
        created_at: None,
        updated_at: None,
        approved_at: None,
        runbook_id: None,
        runbook_name_snapshot: None,
        runbook_execution_id: None,
        runbook_track_record: None,
        verification_deadline_at: None,
        verification_note: None,
        auto_resolve_on_recovery: false,
    }
}

#[test]
fn undone_of_and_still_applied_cover_all_statuses_and_partial_gitops_reverts() -> TestResult {
    let base_plan_json = json!({
        "commands": [{
            "sequence": 1,
            "stepType": "Kubectl",
            "kubernetesClusterId": Uuid::new_v4().to_string(),
            "runnerId": Uuid::new_v4().to_string(),
            "runnerNameSnapshot": "k8s-agent",
            "command": "kubectl scale deploy/api --replicas=4 -n prod",
            "rollbackCommand": "kubectl scale deploy/api --replicas=2 -n prod",
            "summary": "scale",
            "reason": "load",
            "timeoutInMs": 5000,
            "policyVerdict": "RequiresApproval",
            "wasAutoExecuted": false,
            "execution": { "status": "Succeeded" }
        }]
    });
    let mut plan = CommandPlan::parse(Some(&base_plan_json)).ok_or("parse")?;

    // NotApplicable with no put-back
    plan.rollback_status = Some(RollbackStatus::NotApplicable);
    let na = Undone::of(&plan);
    assert!(na.summary.contains("Nothing was rolled back"));

    // NotAttempted -> None status
    plan.rollback_status = Some(RollbackStatus::NotAttempted);
    let unfinished = Undone::of(&plan);
    assert!(unfinished.status.is_none());

    // Partial put-back via still_applied: some fields put back, some still applied
    plan.commands[0].revert_watch = Some(RevertWatch {
        kind: "Deployment".to_string(),
        name: "api".to_string(),
        namespace: "prod".to_string(),
        deleted: false,
        fields: vec![
            WatchedField {
                path: "spec.replicas".to_string(),
                before: Some("2".to_string()),
                after: Some("4".to_string()),
            },
            WatchedField {
                path: "spec.template.metadata.annotations".to_string(),
                before: Some("{}".to_string()),
                after: Some("{\"a\":\"1\"}".to_string()),
            },
        ],
        more_fields: false,
        captured_at: "2026-06-01T00:00:00Z".to_string(),
        last_checked_at: None,
        put_back_at: Some("2026-06-01T00:05:00Z".to_string()),
        put_back_fields: vec!["spec.replicas".to_string()],
    });
    plan.commands[0].git_ops = Some(CommandGitOps {
        controller: GitOpsController::ArgoCd,
        owner_kind: "Application".to_string(),
        owner_name: "api-prod".to_string(),
        owner_namespace: Some("argocd".to_string()),
        evidence: "annotation".to_string(),
        repository_hint: None,
        object_kind: "Deployment".to_string(),
        object_name: "api".to_string(),
        object_namespace: "prod".to_string(),
        puts_back: true,
        reconciles_on_its_own: true,
        summary: "Argo CD".to_string(),
    });
    let partial = still_applied(&plan.commands[0], "kubectl scale ...");
    assert!(partial.as_deref().is_some_and(
        |s| s.contains("Still applied:") && s.contains("spec.template.metadata.annotations")
    ));

    // Deleted watch -> None (fully put back)
    if let Some(w) = plan.commands[0].revert_watch.as_mut() {
        w.deleted = true;
    }
    assert!(still_applied(&plan.commands[0], "kubectl scale ...").is_none());

    // Undone::of with put_back_at set & NotApplicable
    plan.rollback_status = Some(RollbackStatus::NotApplicable);
    let na_put_back = Undone::of(&plan);
    assert!(na_put_back.summary.contains("Nothing was rolled back:"));
    Ok(())
}

#[tokio::test]
async fn undo_commands_handles_already_settled_pending_reconcile_and_policy_refused() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let suffix = project_id.simple().to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ($1, 1, 'RB Proj', $2, true)"#,
    )
    .bind(project_id)
    .bind(format!("rb-{suffix}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "canRunAiCommands")
           VALUES ($1, 1, $2, 'RB Runner', $3, 'rk', TRUE)"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .bind(format!("rbr-{suffix}"))
    .execute(&pool)
    .await?;

    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let services =
        RemediationServices::new(pool.clone(), db, Arc::new(NotPortedWorkspaceMessaging));

    // 1. Suggestion with no commandPlan -> None
    let empty_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "suggestionType", "status", "executionMode")
           VALUES ($1, 1, $2, 'CommandPlan', 'AutoExecuted', 'Suggest')"#,
    )
    .bind(empty_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert!(
        undo_commands(&services, &make_suggestion(empty_id, project_id))
            .await
            .is_none()
    );

    // 2. Suggestion whose rollbackStatus is already Completed -> returns immediately
    let done_id = Uuid::new_v4();
    let done_plan = json!({
        "rollbackStatus": "Completed",
        "commands": [{
            "sequence": 1,
            "stepType": "Bash",
            "runnerId": runner_id.to_string(),
            "runnerNameSnapshot": "RB Runner",
            "command": "echo forward",
            "rollbackCommand": "echo back",
            "summary": "s",
            "reason": "r",
            "timeoutInMs": 5000,
            "policyVerdict": "RequiresApproval",
            "wasAutoExecuted": true,
            "execution": { "status": "Succeeded" },
            "rollbackExecution": { "status": "Succeeded" }
        }]
    });
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "suggestionType", "status", "executionMode", "commandPlan")
           VALUES ($1, 1, $2, 'CommandPlan', 'AutoExecuted', 'Suggest', $3)"#,
    )
    .bind(done_id)
    .bind(project_id)
    .bind(&done_plan)
    .execute(&pool)
    .await?;
    let res_done = undo_commands(&services, &make_suggestion(done_id, project_id)).await;
    assert_eq!(
        res_done.as_ref().and_then(|u| u.status),
        Some(RollbackStatus::Completed)
    );

    // 3. Multi-command plan exercising:
    //    - cmd 1: pending forward job that already TimedOut (wasTaken=true -> Ran::Unknown -> left for person!)
    //    - cmd 2: pending rollbackExecution with no job (forgotten & re-run!) and Bash undo that completes via background task
    //    - cmd 3: succeeded Kubectl command whose rollbackCommand is denied by kubectl policy (rm / delete)
    let multi_id = Uuid::new_v4();
    let timed_out_job = Uuid::new_v4();
    let cluster_id = Uuid::new_v4();
    let multi_plan = json!({
        "commands": [
            {
                "sequence": 1,
                "stepType": "Kubectl",
                "kubernetesClusterId": cluster_id.to_string(),
                "runnerId": runner_id.to_string(),
                "runnerNameSnapshot": "k8s",
                "command": "kubectl scale deploy/a --replicas=3",
                "rollbackCommand": "kubectl scale deploy/a --replicas=1",
                "summary": "s1",
                "reason": "r1",
                "timeoutInMs": 5000,
                "policyVerdict": "RequiresApproval",
                "wasAutoExecuted": true,
                "execution": { "status": "Running", "runnerJobId": timed_out_job.to_string() }
            },
            {
                "sequence": 2,
                "stepType": "Bash",
                "runnerId": runner_id.to_string(),
                "runnerNameSnapshot": "RB Runner",
                "command": "echo fwd",
                "rollbackCommand": "echo undo",
                "summary": "s2",
                "reason": "r2",
                "timeoutInMs": 5000,
                "policyVerdict": "RequiresApproval",
                "wasAutoExecuted": false,
                "execution": { "status": "Succeeded" },
                "rollbackExecution": { "status": "Pending" }
            },
            {
                "sequence": 3,
                "stepType": "Kubectl",
                "kubernetesClusterId": cluster_id.to_string(),
                "runnerId": runner_id.to_string(),
                "runnerNameSnapshot": "k8s",
                "command": "kubectl rollout restart deploy/b",
                "rollbackCommand": "kubectl delete namespace kube-system",
                "summary": "s3",
                "reason": "r3",
                "timeoutInMs": 5000,
                "policyVerdict": "RequiresApproval",
                "wasAutoExecuted": false,
                "execution": { "status": "Succeeded" }
            }
        ]
    });
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "suggestionType", "status", "executionMode", "commandPlan")
           VALUES ($1, 1, $2, 'CommandPlan', 'AutoExecuted', 'Suggest', $3)"#,
    )
    .bind(multi_id)
    .bind(project_id)
    .bind(&multi_plan)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "RunnerJob"
             ("_id", "version", "projectId", "stepId", "runsOnGlobalRunner", "status",
              "stepType", "origin", "script", "timeoutInMs", "claimDeadlineAt",
              "claimedAt", "autoRemediationSuggestionId")
           VALUES ($1, 1, $2, 'ai-command-1', FALSE, 'TimedOut', 'Kubectl', 'AiRemediation',
                   'kubectl scale', 5000, $3, $3, $4)"#,
    )
    .bind(timed_out_job)
    .bind(project_id)
    .bind(Utc::now() - Duration::minutes(1))
    .bind(multi_id)
    .execute(&pool)
    .await?;

    // Background completer finishes any newly enqueued ai-rollback-* RunnerJob within 30ms!
    let bg_pool = pool.clone();
    let bg = tokio::spawn(async move {
        for _ in 0..80 {
            let _ = sqlx::query(
                r#"UPDATE "RunnerJob"
                   SET "status" = 'Succeeded', "exitCode" = 0, "output" = 'undone', "completedAt" = now()
                   WHERE "autoRemediationSuggestionId" = $1 AND "stepId" LIKE 'ai-rollback-%' AND "status" = 'Pending'"#,
            )
            .bind(multi_id)
            .execute(&bg_pool)
            .await;
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    });

    let res_multi = undo_commands(&services, &make_suggestion(multi_id, project_id)).await;
    bg.abort();
    assert_eq!(
        res_multi.as_ref().and_then(|u| u.status),
        Some(RollbackStatus::Failed)
    );
    Ok(())
}
