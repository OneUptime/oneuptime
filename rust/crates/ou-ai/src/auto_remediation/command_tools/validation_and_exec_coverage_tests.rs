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
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "connectionStatus", "lastAlive", "canRunAiCommands")
           VALUES ($1, 1, $2, 'ops-runner', 'ops-runner', 'key-ops', 'connected', NOW(), TRUE),
                  ($3, 1, $2, 'down-runner', 'down-runner', 'key-down', 'disconnected', NOW(), TRUE)"#,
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
    };

    let toolkit = RemediationCommandToolkit::new(CommandToolkitConfig {
        pool: pool.clone(),
        clickhouse: None,
        suggestion: make_suggestion(suggestion_id, project_id),
        run_id,
        created_at: Utc::now(),
        mode: ToolkitMode::FullAuto,
        allow_bash: true,
        allowed_runner_ids: HashSet::from([runner_id, offline_runner_id]),
        bash_allowlist: Vec::new(),
        clusters: vec![cluster_target],
        held_clusters: Vec::new(),
        breaker_tripped_clusters: Vec::new(),
        resources: vec![resource_target],
        held_resources: Vec::new(),
        breaker_tripped_resources: Vec::new(),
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
    // The cluster's agent ends a kubectl after two minutes: a longer wish is held to that.
    let mut patient = k8s_args(
        &cluster_id.to_string(),
        "kubectl rollout status deploy/api -n payments",
        None,
    );
    patient.insert("timeoutInMs".to_string(), json!(300_000));
    let patient = toolkit
        .parse_and_validate_command(&patient, 1, false, None)
        .await?;
    assert_eq!(patient.timeout_in_ms, 120_000);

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
    let reason = "a person decides".to_string();
    toolkit
        .record_needing_approval(ok_bash.clone(), reason)
        .await;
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

#[tokio::test]
async fn acquire_slot_guards_and_record_and_run_cover_breakers_holds_missing_ids_and_enqueue_fail(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();
    let project_id = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_a = Uuid::new_v4();
    let inc_b = Uuid::new_v4();
    let cluster_id = Uuid::new_v4();
    let cloud_id = Uuid::new_v4();
    let sug_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'SlotProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("slot-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Created', 'created', '#ff0000', 1, TRUE)"#,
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
    for (iid, num, slug) in [(inc_a, 1, "slot-a"), (inc_b, 2, "slot-b")] {
        sqlx::query(
            r#"INSERT INTO "Incident" (
                   "_id", "version", "projectId", "title", "slug",
                   "currentIncidentStateId", "incidentSeverityId", "incidentNumber"
               ) VALUES ($1, 1, $2, 'Outage', $5, $3, $4, $6)"#,
        )
        .bind(iid)
        .bind(project_id)
        .bind(inc_state)
        .bind(inc_sev)
        .bind(slug)
        .bind(num)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier")
           VALUES ($1, 1, $2, 'slot-k8s', 'slot-k8s', 'slot-k8s')"#,
    )
    .bind(cluster_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "incidentId",
               "status", "executionMode", "suggestionType"
           ) VALUES ($1, $2, $2, 1, $3, $4, 'Planning', 'FullAuto', 'CommandPlan')"#,
    )
    .bind(sug_id)
    .bind(now)
    .bind(project_id)
    .bind(inc_a)
    .execute(&pool)
    .await?;

    let mut sug = make_suggestion(sug_id, project_id);
    sug.incident_id = Some(inc_a);
    let toolkit = RemediationCommandToolkit::new(CommandToolkitConfig {
        pool: pool.clone(),
        clickhouse: None,
        suggestion: sug,
        run_id,
        created_at: now,
        mode: ToolkitMode::FullAuto,
        allow_bash: true,
        allowed_runner_ids: HashSet::new(),
        bash_allowlist: Vec::new(),
        clusters: Vec::new(),
        held_clusters: Vec::new(),
        breaker_tripped_clusters: Vec::new(),
        resources: Vec::new(),
        held_resources: Vec::new(),
        breaker_tripped_resources: Vec::new(),
    });

    let base_cmd = |step_type: CommandStepType,
                    cid: Option<String>,
                    rtype: Option<AiResourceType>,
                    rid: Option<String>| PlanCommand {
        sequence: 1,
        step_type,
        runner_id: Uuid::new_v4().to_string(),
        runner_name_snapshot: "agent".to_string(),
        kubernetes_cluster_id: cid,
        kubernetes_cluster_name_snapshot: Some("slot-k8s".to_string()),
        kubectl_tier: None,
        resource_type: rtype,
        resource_id: rid,
        resource_name_snapshot: Some("slot-aws".to_string()),
        resource_command_tier: None,
        managed_as_code: None,
        command: "kubectl rollout restart deploy/api -n prod".to_string(),
        timeout_in_ms: 5_000,
        rationale: "fix".to_string(),
        expected_effect: "healthy".to_string(),
        rollback_command: None,
        policy_verdict: PolicyVerdict::AutoApproved,
        rolled_back_change_id: None,
        was_auto_executed: false,
        git_ops: None,
        revert_watch: None,
        git_ops_lasting_fix: None,
        reach: None,
        dry_run: None,
        track_record: None,
        execution: None,
        rollback_execution: None,
    };

    // 1. Bash & Ssh acquire no slot lock
    assert!(toolkit
        .acquire_target_slot_and_check_guards(&base_cmd(CommandStepType::Bash, None, None, None))
        .await
        .map_err(|_| "bash failed")?
        .is_none());
    assert!(toolkit
        .acquire_target_slot_and_check_guards(&base_cmd(CommandStepType::Ssh, None, None, None))
        .await
        .map_err(|_| "ssh failed")?
        .is_none());

    // 2. Missing kubernetesClusterId / resourceType+resourceId -> refused
    assert!(matches!(
        toolkit
            .acquire_target_slot_and_check_guards(&base_cmd(
                CommandStepType::Kubectl,
                None,
                None,
                None
            ))
            .await,
        Err(NotHandedOver::Refused(_))
    ));
    assert!(matches!(
        toolkit
            .acquire_target_slot_and_check_guards(&base_cmd(
                CommandStepType::ResourceCommand,
                None,
                None,
                None
            ))
            .await,
        Err(NotHandedOver::Refused(_))
    ));

    // 3. Clean Kubectl & ResourceCommand lock acquisition + release
    let k8s_cmd = base_cmd(
        CommandStepType::Kubectl,
        Some(cluster_id.to_string()),
        None,
        None,
    );
    if let Some(lock) = toolkit
        .acquire_target_slot_and_check_guards(&k8s_cmd)
        .await
        .map_err(|_| "k8s lock failed")?
    {
        lock.release().await;
    }
    let res_cmd = base_cmd(
        CommandStepType::ResourceCommand,
        None,
        Some(AiResourceType::AwsAccount),
        Some(cloud_id.to_string()),
    );
    if let Some(lock) = toolkit
        .acquire_target_slot_and_check_guards(&res_cmd)
        .await
        .map_err(|_| "res lock failed")?
    {
        lock.release().await;
    }

    // 4. record_and_run with nonexistent runner -> nothing ran, and the fix records nothing
    let out_enq_fail = toolkit.record_and_run(k8s_cmd.clone(), None).await;
    assert!(!out_enq_fail.success);
    assert!(out_enq_fail.text.contains("could not be handed"));
    assert!(toolkit.executed_commands().await.is_empty());
    let stored: Option<Value> = sqlx::query_scalar(
        r#"SELECT "commandPlan" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
    )
    .bind(sug_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored, None);

    // 5. Hold by another incident -> record_and_run leaves the change to a person
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "incidentId",
               "kubernetesClusterId", "status", "executionMode", "suggestionType"
           ) VALUES ($1, $2, $2, 1, $3, $4, $5, 'Planning', 'FullAuto', 'CommandPlan')"#,
    )
    .bind(Uuid::new_v4())
    .bind(now - chrono::Duration::seconds(5))
    .bind(project_id)
    .bind(inc_b)
    .bind(cluster_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "incidentId",
               "resourceType", "resourceId", "status", "executionMode", "suggestionType"
           ) VALUES ($1, $2, $2, 1, $3, $4, 'AwsAccount', $5, 'Planning', 'FullAuto', 'CommandPlan')"#,
    )
    .bind(Uuid::new_v4())
    .bind(now - chrono::Duration::seconds(5))
    .bind(project_id)
    .bind(inc_b)
    .bind(cloud_id)
    .execute(&pool)
    .await?;

    let out_held_k8s = toolkit.record_and_run(k8s_cmd.clone(), None).await;
    assert!(!out_held_k8s.success);
    assert!(out_held_k8s.text.contains("currently held"));
    let out_held_res = toolkit.record_and_run(res_cmd.clone(), None).await;
    assert!(!out_held_res.success);
    assert!(out_held_res.text.contains("currently held"));

    // 6. The hour's fixes that nobody approved are used up -> left to a person too
    for _ in 0..=crate::remediation::MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "incidentId",
                   "kubernetesClusterId", "status", "executionMode", "suggestionType"
               ) VALUES ($1, $2, $2, 1, $3, $4, $5, 'Planning', 'FullAuto', 'CommandPlan')"#,
        )
        .bind(Uuid::new_v4())
        .bind(now - chrono::Duration::minutes(1))
        .bind(project_id)
        .bind(inc_a)
        .bind(cluster_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "incidentId",
                   "resourceType", "resourceId", "status", "executionMode", "suggestionType"
               ) VALUES ($1, $2, $2, 1, $3, $4, 'AwsAccount', $5, 'Planning', 'FullAuto', 'CommandPlan')"#,
        )
        .bind(Uuid::new_v4())
        .bind(now - chrono::Duration::minutes(1))
        .bind(project_id)
        .bind(inc_a)
        .bind(cloud_id)
        .execute(&pool)
        .await?;
    }
    let out_brk_k8s = toolkit.record_and_run(k8s_cmd, None).await;
    assert!(!out_brk_k8s.success);
    assert!(out_brk_k8s
        .text
        .contains("The hourly limit on unattended AI fixes for"));
    let out_brk_res = toolkit.record_and_run(res_cmd, None).await;
    assert!(!out_brk_res.success);
    assert!(out_brk_res
        .text
        .contains("The hourly limit on unattended AI fixes for"));

    // 7. Real Bash Runner record_and_run: Succeeded with an output of more than a page AND Failed
    //    (Ran::ToItsEnd) with background RunnerJob completion poller!
    let live_runner_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key")
           VALUES ($1, 1, $2, 'LiveBashRunner', $3, 'live-key')"#,
    )
    .bind(live_runner_id)
    .bind(project_id)
    .bind(format!("lbr-{}", live_runner_id.simple()))
    .execute(&pool)
    .await?;

    let mut bash_ok = base_cmd(CommandStepType::Bash, None, None, None);
    bash_ok.runner_id = live_runner_id.to_string();
    bash_ok.command = "echo ok".to_string();

    let poller_pool = pool.clone();
    let ok_poller = tokio::spawn(async move {
        let big_output = format!("{}THE-END", "line-ok\n".repeat(6_000));
        for _ in 0..100 {
            let res = sqlx::query(
                r#"UPDATE "RunnerJob"
                   SET "status" = 'Succeeded', "exitCode" = 0, "output" = $2,
                       "startedAt" = now(), "completedAt" = now()
                   WHERE "projectId" = $1 AND "status" = 'Pending'"#,
            )
            .bind(project_id)
            .bind(&big_output)
            .execute(&poller_pool)
            .await;
            if res.is_ok_and(|r| r.rows_affected() > 0) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    });
    let out_ok = toolkit.record_and_run(bash_ok.clone(), None).await;
    let _ = ok_poller.await;
    assert!(out_ok.success, "expected Bash success: {}", out_ok.text);
    assert!(out_ok.text.contains("SUCCEEDED"));
    // Its first page, and the rest where the model reads on.
    assert!(out_ok.text.contains("outputId=\"out-1\"") && !out_ok.text.contains("THE-END"));
    let asked = json!({ "outputId": "out-1", "offset": -20 });
    let end = toolkit
        .run_shared()
        .read_output(asked.as_object().ok_or("an object")?);
    assert!(end.text.contains("THE-END"), "{}", end.text);

    // Failed Bash command (Ran::ToItsEnd, non-zero exit code)
    let mut bash_fail = bash_ok.clone();
    bash_fail.command = "exit 2".to_string();
    let fail_pool = pool.clone();
    let fail_poller = tokio::spawn(async move {
        for _ in 0..100 {
            let res = sqlx::query(
                r#"UPDATE "RunnerJob"
                   SET "status" = 'Failed', "exitCode" = 2, "output" = 'boom',
                       "errorMessage" = 'command exited 2', "startedAt" = now(), "completedAt" = now()
                   WHERE "projectId" = $1 AND "status" = 'Pending'"#,
            )
            .bind(project_id)
            .execute(&fail_pool)
            .await;
            if res.is_ok_and(|r| r.rows_affected() > 0) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    });
    let out_fail = toolkit.record_and_run(bash_fail, None).await;
    let _ = fail_poller.await;
    // It ran, and ended with an error: evidence, which did not succeed.
    assert!(out_fail.success && out_fail.row_count == 0, "{out_fail:?}");
    assert!(out_fail
        .text
        .contains("FAILED (exit code: 2, error: command exited 2)."));
    assert!(out_fail.text.contains("boom"));

    // 8. Pre-enqueue persist_executed_plan failure (dropped AutoRemediationSuggestion -> rolls back in-memory push)
    sqlx::query(r#"DROP TABLE "AutoRemediationSuggestion" CASCADE"#)
        .execute(&pool)
        .await?;
    let out_drop = toolkit.record_and_run(bash_ok, None).await;
    assert!(!out_drop.success);
    assert!(out_drop.text.contains("Could not persist command plan"));

    Ok(())
}
