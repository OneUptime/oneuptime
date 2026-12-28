use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::auto_remediation::command_plan::{CommandStepType, PlanCommand, PolicyVerdict};
use crate::auto_remediation::git_ops::GitOpsController;
use crate::auto_remediation::suggestion::{Suggestion, SuggestionType};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn sample_plan_cmd(
    step_type: CommandStepType,
    command: &str,
    cluster_id: Option<Uuid>,
) -> PlanCommand {
    PlanCommand {
        sequence: 1,
        step_type,
        runner_id: String::new(),
        runner_name_snapshot: String::new(),
        kubernetes_cluster_id: cluster_id.map(|id| id.to_string()),
        kubernetes_cluster_name_snapshot: None,
        kubectl_tier: None,
        resource_type: None,
        resource_id: None,
        resource_name_snapshot: None,
        resource_command_tier: None,
        managed_as_code: None,
        command: command.to_string(),
        timeout_in_ms: 10_000,
        rationale: "scale".to_string(),
        expected_effect: "scale".to_string(),
        rollback_command: None,
        policy_verdict: PolicyVerdict::RequiresApproval,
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
fn git_ops_inspector_target_of_and_found_cover_all_branches() {
    // target_of: non-kubectl, read, denied, secret/pod, cluster-scoped, valid deployment
    assert!(target_of(&sample_plan_cmd(
        CommandStepType::ResourceCommand,
        "docker restart web",
        None
    ))
    .is_none());
    assert!(target_of(&sample_plan_cmd(
        CommandStepType::Kubectl,
        "kubectl get pods -n prod",
        None
    ))
    .is_none());
    assert!(target_of(&sample_plan_cmd(
        CommandStepType::Kubectl,
        "kubectl delete secret db-pass -n prod",
        None
    ))
    .is_none());
    let target = target_of(&sample_plan_cmd(
        CommandStepType::Kubectl,
        "kubectl scale deployment/checkout --replicas=4 -n prod",
        None,
    ));
    assert!(target.is_some());

    // found: succeeded stdout+stderr JSON, invalid JSON, failed NotFound (Gone), failed other (Unknown)
    let job_ok = AgentJob {
        id: Uuid::new_v4(),
        status: "Succeeded".to_string(),
        output: Some("[stdout]\n{\"kind\":\"Deployment\"}\n[stderr]\nwarning".to_string()),
        exit_code: Some(0),
        error_message: None,
        was_taken: true,
        claim_deadline_at: None,
        lease_expires_at: None,
    };
    assert!(matches!(found(&job_ok), Read::Found(_)));

    let job_bad_json = AgentJob {
        output: Some("not-json".to_string()),
        ..job_ok.clone()
    };
    assert!(matches!(found(&job_bad_json), Read::Unknown));

    let job_gone = AgentJob {
        status: "Failed".to_string(),
        output: Some("Error from server (NotFound): deployments.apps \"x\" not found".to_string()),
        exit_code: Some(1),
        error_message: None,
        ..job_ok.clone()
    };
    assert!(matches!(found(&job_gone), Read::Gone));

    let job_unknown = AgentJob {
        status: "TimedOut".to_string(),
        output: None,
        exit_code: None,
        error_message: Some("timeout".to_string()),
        ..job_ok
    };
    assert!(matches!(found(&job_unknown), Read::Unknown));
}

#[tokio::test]
async fn git_ops_inspector_inspect_changed_and_put_back_now_cover_live_agent_reads() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let cluster_id = Uuid::new_v4();
    let agent_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    let fix_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi") VALUES ($1, 1, 'GitOpsProj', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("gitops-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier", "aiRemediationMode")
           VALUES ($1, 1, $2, 'prod-k8s', 'prod-k8s', 'prod-k8s', 'RequireApproval')"#,
    )
    .bind(cluster_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesAiAgent" ("_id", "version", "projectId", "kubernetesClusterId", "connectionStatus", "lastAliveAt")
           VALUES ($1, 1, $2, $3, 'connected', now())"#,
    )
    .bind(agent_id)
    .bind(project_id)
    .bind(cluster_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status")
           VALUES ($1, 1, $2, 'RemediationExecution', 'Running')"#,
    )
    .bind(run_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "status", "executionMode", "suggestionType", "aiRunId")
           VALUES ($1, 1, $2, 'Approved', 'Suggest', 'CommandPlan', $3)"#,
    )
    .bind(fix_id)
    .bind(project_id)
    .bind(run_id)
    .execute(&pool)
    .await?;

    let fix = Suggestion {
        id: fix_id,
        project_id,
        incident_id: None,
        alert_id: None,
        ai_run_id: Some(run_id),
        auto_remediation_rule_id: None,
        rule_name_snapshot: None,
        suggestion_type: SuggestionType::CommandPlan,
        command_plan: None,
        mcp_tool_call_plan: None,
        verification_window_minutes: None,
        resource_type: None,
        resource_id: None,
        kubernetes_cluster_id: Some(cluster_id),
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
    };
    let cmd = sample_plan_cmd(
        CommandStepType::Kubectl,
        "kubectl scale deployment/checkout --replicas=5 -n prod",
        Some(cluster_id),
    );

    // No ai_run_id -> None immediately
    let mut no_run_fix = fix.clone();
    no_run_fix.ai_run_id = None;
    assert!(inspect(&pool, &no_run_fix, &cmd).await.is_none());

    // Background agent responder: answers before (replicas=2 + ArgoCD annotation), after (replicas=5), verify (replicas=2 -> reverted!)
    let rpool = pool.clone();
    let responder = tokio::spawn(async move {
        let before_obj = json!({
            "kind": "Deployment",
            "metadata": {
                "name": "checkout",
                "namespace": "prod",
                "annotations": { "argocd.argoproj.io/tracking-id": "shop:apps/Deployment:prod/checkout" }
            },
            "spec": { "replicas": 2 }
        })
        .to_string();
        let after_obj = json!({
            "kind": "Deployment",
            "metadata": { "name": "checkout", "namespace": "prod" },
            "spec": { "replicas": 5 }
        })
        .to_string();
        for _ in 0..120 {
            let rows: Vec<(Uuid, String)> = sqlx::query_as(
                r#"SELECT "_id", "stepId" FROM "RunnerJob" WHERE "projectId" = $1 AND "status" = 'Pending'"#,
            )
            .bind(project_id)
            .fetch_all(&rpool)
            .await
            .unwrap_or_default();
            for (jid, step_id) in rows {
                let body = if step_id.ends_with("-after") {
                    &after_obj
                } else {
                    &before_obj
                };
                let _ = sqlx::query(
                    r#"UPDATE "RunnerJob" SET "status" = 'Succeeded', "output" = $2, "exitCode" = 0, "completedAt" = now()
                       WHERE "_id" = $1"#,
                )
                .bind(jid)
                .bind(body)
                .execute(&rpool)
                .await;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    });

    let inspected = inspect(&pool, &fix, &cmd)
        .await
        .ok_or("expected inspection")?;
    assert!(inspected.git_ops.is_some());

    let watch = inspected
        .changed(&pool, &fix, &cmd)
        .await
        .ok_or("expected revert watch")?;
    let reverted = put_back_now(&pool, &fix, &cmd, &watch)
        .await
        .ok_or("expected put_back_now result")?;
    assert!(!reverted.is_empty());

    responder.abort();

    // Multi-hop owner chain: ReplicaSet -> Deployment (owned by ArgoCD).
    let rs_cmd = sample_plan_cmd(
        CommandStepType::Kubectl,
        "kubectl scale replicaset/checkout-rs --replicas=5 -n prod",
        Some(cluster_id),
    );
    let rpool2 = pool.clone();
    let responder2 = tokio::spawn(async move {
        let rs_obj = json!({
            "kind": "ReplicaSet",
            "metadata": {
                "name": "checkout-rs",
                "namespace": "prod",
                "ownerReferences": [{ "kind": "Deployment", "name": "checkout", "controller": true }]
            },
            "spec": { "replicas": 2 }
        })
        .to_string();
        let deploy_obj = json!({
            "kind": "Deployment",
            "metadata": {
                "name": "checkout",
                "namespace": "prod",
                "annotations": { "argocd.argoproj.io/tracking-id": "shop:apps/Deployment:prod/checkout" }
            }
        })
        .to_string();
        for _ in 0..120 {
            let rows: Vec<(Uuid, String)> = sqlx::query_as(
                r#"SELECT "_id", "stepId" FROM "RunnerJob" WHERE "projectId" = $1 AND "status" = 'Pending'"#,
            )
            .bind(project_id)
            .fetch_all(&rpool2)
            .await
            .unwrap_or_default();
            for (jid, step_id) in rows {
                let body = if step_id.ends_with("-owner-1") {
                    &deploy_obj
                } else {
                    &rs_obj
                };
                let _ = sqlx::query(
                    r#"UPDATE "RunnerJob" SET "status" = 'Succeeded', "output" = $2, "exitCode" = 0, "completedAt" = now()
                       WHERE "_id" = $1"#,
                )
                .bind(jid)
                .bind(body)
                .execute(&rpool2)
                .await;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    });

    let multi = inspect(&pool, &fix, &rs_cmd)
        .await
        .ok_or("expected multi-hop inspection")?;
    let git_ops = multi
        .git_ops
        .ok_or("expected ArgoCD owner from Deployment")?;
    assert_eq!(git_ops.object_kind, "deployment");
    assert_eq!(git_ops.object_name, "checkout");
    assert_eq!(git_ops.controller, GitOpsController::ArgoCd);
    responder2.abort();

    Ok(())
}
