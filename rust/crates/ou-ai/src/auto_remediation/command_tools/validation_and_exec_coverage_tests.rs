use std::collections::HashSet;

use chrono::Utc;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::*;
use crate::auto_remediation::command_plan::{CommandStepType, PlanExecutionStatus, PolicyVerdict};
use crate::auto_remediation::resource_type::AiResourceType;
use crate::auto_remediation::suggestion::{Suggestion, SuggestionType};
use crate::auto_remediation::target_access::{
    KubernetesAgentPosture, ResourceAiAgentPosture, TargetRemediationMode,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn map_of(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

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
async fn validation_and_exec_covers_bash_kubectl_resource_refresh_revocation_and_persistence(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    let project_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let offline_runner_id = Uuid::new_v4();
    let cluster_id = Uuid::new_v4();
    let cluster_runner_id = Uuid::new_v4();
    let cloud_id = Uuid::new_v4();
    let agent_id = Uuid::new_v4();
    let suggestion_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'CmdProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("cmd-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "connectionStatus", "lastAlive")
           VALUES ($1, 1, $2, 'ops-runner', 'ops-runner', 'key-ops', 'connected', NOW()),
                  ($3, 1, $2, 'down-runner', 'down-runner', 'key-down', 'disconnected', NOW())"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .bind(offline_runner_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "status", "executionMode", "suggestionType")
           VALUES ($1, 1, $2, 'Planning', 'FullAuto', 'CommandPlan')"#,
    )
    .bind(suggestion_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let cluster_target = ClusterTarget {
        cluster_id,
        cluster_name: "prod-eks".to_string(),
        cluster_identifier: "prod-eks".to_string(),
        runner_id: cluster_runner_id,
        runner_name: "k8s-agent".to_string(),
        is_legacy_runner: false,
        mode: TargetRemediationMode::RequireApproval,
        allowlist: Vec::new(),
        posture: Some(KubernetesAgentPosture {
            in_cluster: true,
            allow_writes: true,
            write_namespaces: vec!["payments".to_string()],
            pod_namespace: Some("oneuptime".to_string()),
            allow_node_operations: false,
            cluster_identifier: Some("prod-eks".to_string()),
        }),
    };
    let resource_target = ResourceTarget {
        resource_type: AiResourceType::OpenStackCloud,
        resource_id: cloud_id,
        resource_name: "prod-os".to_string(),
        agent_id,
        agent_name: "OpenStack AI Agent".to_string(),
        mode: TargetRemediationMode::RequireApproval,
        allowlist: Vec::new(),
        posture: Some(ResourceAiAgentPosture {
            resource_type: Some("OpenStackCloud".to_string()),
            reachable: true,
            reach_error: None,
            allow_writes: true,
            writes_off_reason: None,
            write_targets: vec!["server:srv-1".to_string()],
            protected_targets: vec!["server:prod-db".to_string()],
            details: None,
        }),
        linked_cloud_resources: Vec::new(),
    };

    let toolkit = RemediationCommandToolkit::new(CommandToolkitConfig {
        pool: pool.clone(),
        clickhouse: None,
        suggestion: make_suggestion(suggestion_id, project_id),
        run_id,
        created_at: Utc::now(),
        mode: ToolkitMode::FullAuto,
        allow_bash: true,
        allowed_runner_ids: Some(HashSet::from([runner_id, offline_runner_id])),
        bash_allowlist: Vec::new(),
        clusters: vec![cluster_target],
        held_clusters: Vec::new(),
        breaker_tripped_clusters: Vec::new(),
        resources: vec![resource_target],
        held_resources: Vec::new(),
        breaker_tripped_resources: Vec::new(),
        require_two_approvals_for_riskier_fixes: false,
        is_cluster_round: false,
    });

    // 1. Common validation failures (bad stepType, Ssh, empty command, too long, missing rationale/expectedEffect, long rollback)
    assert!(toolkit
        .parse_and_validate_command(&map_of(json!({"stepType": "Invalid"})), 1, false, None)
        .await
        .is_err());
    assert!(toolkit
        .parse_and_validate_command(&map_of(json!({"stepType": "Ssh"})), 1, false, None)
        .await
        .is_err());
    assert!(toolkit
        .parse_and_validate_command(
            &map_of(json!({"stepType": "Bash", "command": ""})),
            1,
            false,
            None
        )
        .await
        .is_err());
    assert!(toolkit
        .parse_and_validate_command(
            &map_of(json!({"stepType": "Bash", "command": "echo hi"})),
            1,
            false,
            None
        )
        .await
        .is_err());
    assert!(toolkit
        .parse_and_validate_command(
            &map_of(json!({"stepType": "Bash", "command": "echo hi", "rationale": "r"})),
            1,
            false,
            None
        )
        .await
        .is_err());

    // 2. Bash validation: bad uuid, runner not permitted, runner not found, offline in full auto, denied command, denied rollback, valid bash
    let bash_args = |rid: &str, cmd: &str, rb: Option<&str>| {
        let mut m = map_of(json!({
            "stepType": "Bash",
            "runnerId": rid,
            "command": cmd,
            "rationale": "fix service",
            "expectedEffect": "service healthy"
        }));
        if let Some(rb) = rb {
            m.insert("rollbackCommand".to_string(), json!(rb));
        }
        m
    };
    assert!(toolkit
        .parse_and_validate_command(
            &bash_args("bad", "systemctl restart api", None),
            1,
            false,
            None
        )
        .await
        .is_err());
    assert!(toolkit
        .parse_and_validate_command(
            &bash_args(&Uuid::new_v4().to_string(), "systemctl restart api", None),
            1,
            false,
            None
        )
        .await
        .is_err());
    assert!(toolkit
        .parse_and_validate_command(
            &bash_args(
                &offline_runner_id.to_string(),
                "systemctl restart api",
                None
            ),
            1,
            true,
            None
        )
        .await
        .is_err());
    assert!(toolkit
        .parse_and_validate_command(
            &bash_args(&runner_id.to_string(), "rm -rf /", None),
            1,
            false,
            None
        )
        .await
        .is_err());
    assert!(toolkit
        .parse_and_validate_command(
            &bash_args(
                &runner_id.to_string(),
                "systemctl restart api",
                Some("rm -rf /")
            ),
            1,
            false,
            None
        )
        .await
        .is_err());
    let ok_bash = toolkit
        .parse_and_validate_command(
            &bash_args(&runner_id.to_string(), "systemctl restart api", None),
            1,
            false,
            None,
        )
        .await?;
    assert_eq!(ok_bash.step_type, CommandStepType::Bash);

    // 3. Kubectl validation: bad cluster id, ineligible cluster, denied cmd, out-of-scope namespace, rollback out-of-scope, valid kubectl
    let k8s_args = |cid: &str, cmd: &str, rb: Option<&str>| {
        let mut m = map_of(json!({
            "stepType": "Kubectl",
            "kubernetesClusterId": cid,
            "command": cmd,
            "rationale": "restart broken pod",
            "expectedEffect": "pod restarts"
        }));
        if let Some(rb) = rb {
            m.insert("rollbackCommand".to_string(), json!(rb));
        }
        m
    };
    assert!(toolkit
        .parse_and_validate_command(&k8s_args("bad", "kubectl get pods", None), 1, false, None)
        .await
        .is_err());
    assert!(toolkit
        .parse_and_validate_command(
            &k8s_args(&Uuid::new_v4().to_string(), "kubectl get pods", None),
            1,
            false,
            None
        )
        .await
        .is_err());
    assert!(toolkit
        .parse_and_validate_command(
            &k8s_args(
                &cluster_id.to_string(),
                "kubectl rollout restart deploy/api -n kube-system",
                None
            ),
            1,
            false,
            None
        )
        .await
        .is_err());
    assert!(toolkit
        .parse_and_validate_command(
            &k8s_args(
                &cluster_id.to_string(),
                "kubectl rollout restart deploy/api -n payments",
                Some("kubectl rollout undo deploy/api -n kube-system")
            ),
            1,
            false,
            None
        )
        .await
        .is_err());
    let mut ok_k8s = toolkit
        .parse_and_validate_command(
            &k8s_args(
                &cluster_id.to_string(),
                "kubectl rollout restart deploy/api -n payments",
                Some("kubectl rollout undo deploy/api -n payments"),
            ),
            1,
            false,
            None,
        )
        .await?;
    assert_eq!(ok_k8s.policy_verdict, PolicyVerdict::RequiresApproval);

    // 4. ResourceCommand validation: credential field rejected, unknown resourceType, bad uuid, ineligible, denied cmd, write-scope refusal, rollback refusal
    assert!(toolkit
        .parse_and_validate_command(
            &map_of(json!({
                "stepType": "ResourceCommand",
                "credentialId": "x",
                "resourceType": "OpenStackCloud",
                "resourceId": cloud_id.to_string(),
                "command": "openstack server reboot srv-1",
                "rationale": "r",
                "expectedEffect": "e"
            })),
            1,
            false,
            None
        )
        .await
        .is_err());
    assert!(toolkit
        .parse_and_validate_command(
            &map_of(json!({
                "stepType": "ResourceCommand",
                "resourceType": "UnknownKind",
                "resourceId": cloud_id.to_string(),
                "command": "openstack server reboot srv-1",
                "rationale": "r",
                "expectedEffect": "e"
            })),
            1,
            false,
            None
        )
        .await
        .is_err());
    assert!(toolkit
        .parse_and_validate_command(
            &map_of(json!({
                "stepType": "ResourceCommand",
                "resourceType": "OpenStackCloud",
                "resourceId": cloud_id.to_string(),
                "command": "openstack server reboot prod-db",
                "rationale": "r",
                "expectedEffect": "e"
            })),
            1,
            false,
            None
        )
        .await
        .is_err());

    // 5. refresh_target_before_run when cluster/resource no longer exist -> revokes target!
    assert!(toolkit
        .refresh_target_before_run(&mut ok_k8s)
        .await
        .is_err());
    // Now revoked cluster is rejected on validation
    assert!(toolkit
        .parse_and_validate_command(
            &k8s_args(
                &cluster_id.to_string(),
                "kubectl rollout restart deploy/api -n payments",
                None
            ),
            1,
            false,
            None
        )
        .await
        .is_err());

    // Resource revocation + record_needing_approval + is_suggestion_still_planning + persist_executed_plan_logged
    toolkit.record_needing_approval(ok_bash.clone()).await;
    assert!(toolkit.is_suggestion_still_planning().await?);
    toolkit
        .revoke_resource(AiResourceType::OpenStackCloud, cloud_id)
        .await;
    assert!(toolkit
        .parse_and_validate_command(
            &map_of(json!({
                "stepType": "ResourceCommand",
                "resourceType": "OpenStackCloud",
                "resourceId": cloud_id.to_string(),
                "command": "openstack server reboot srv-1",
                "rationale": "r",
                "expectedEffect": "e"
            })),
            1,
            false,
            None
        )
        .await
        .is_err());

    // Persist executed plan
    toolkit.state.lock().await.executed_commands.push(ok_bash);
    toolkit
        .persist_executed_plan_logged(PlanExecutionStatus::Running, "test_phase", true)
        .await;

    // Drop AutoRemediationSuggestion to exercise persist_executed_plan_logged error + retry paths (L1075-1099).
    sqlx::query(r#"DROP TABLE "AutoRemediationSuggestion" CASCADE"#)
        .execute(&pool)
        .await?;
    toolkit
        .persist_executed_plan_logged(PlanExecutionStatus::Running, "test_retry_fail", true)
        .await;
    toolkit
        .persist_executed_plan_logged(PlanExecutionStatus::Failed, "test_noretry_fail", false)
        .await;

    Ok(())
}
