//! Unit and live PostgreSQL/ClickHouse tests covering `insight_scan/change_rollback.rs`.

use chrono::{Duration, Utc};
use ou_kubectl_policy::kubectl_write_scope::{
    KubectlWriteScopeNamespaceSource, KubectlWriteScopeRefusal, KubectlWriteScopeRefusalCode,
};
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::recent_changes::{ChangeFields, RecordedChange};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn sample_change(
    id: &str,
    time: DateTime<Utc>,
    cluster_id: Option<&str>,
    namespace: Option<&str>,
    deployment: Option<&str>,
    status: Option<&str>,
) -> RecordedChange {
    RecordedChange {
        id: id.to_string(),
        time,
        service_id: None,
        event_type: "deployment".to_string(),
        title: "Rollout api".to_string(),
        fields: ChangeFields {
            kubernetes_cluster_id: cluster_id.map(str::to_string),
            kubernetes_namespace: namespace.map(str::to_string),
            kubernetes_deployment: deployment.map(str::to_string),
            previous_version: Some("v1".to_string()),
            version: Some("v2".to_string()),
            previous_replica_set: Some("api-rs-1".to_string()),
            status: status.map(str::to_string),
            ..ChangeFields::default()
        },
    }
}

fn precise(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

fn to_sec(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%d %H:%M:%S").to_string()
}

#[test]
fn covers_validation_later_changes_all_scope_refusals_and_command_plan() {
    // Name validation & target resolution refusals.
    assert!(!is_kubernetes_namespace_name(""));
    assert!(!is_kubernetes_namespace_name(&"a".repeat(64)));
    assert!(!is_kubernetes_namespace_name("Bad_NS"));
    assert!(is_kubernetes_namespace_name("prod-1"));
    assert!(!is_kubernetes_deployment_name(""));
    assert!(!is_kubernetes_deployment_name(&"a".repeat(254)));
    assert!(is_kubernetes_deployment_name("api.v2-deploy"));

    let now = Utc::now();
    let cluster_uuid = Uuid::new_v4().to_string();
    assert!(matches!(
        read_kubernetes_rollback_target(&sample_change("c1", now, None, None, None, None)),
        KubernetesRollbackResolution::Refusal(_)
    ));
    assert!(matches!(
        read_kubernetes_rollback_target(&sample_change(
            "c1",
            now,
            None,
            Some("prod"),
            Some("api"),
            None
        )),
        KubernetesRollbackResolution::Refusal(_)
    ));
    assert!(matches!(
        read_kubernetes_rollback_target(&sample_change(
            "c1",
            now,
            Some(&cluster_uuid),
            None,
            Some("api"),
            None
        )),
        KubernetesRollbackResolution::Refusal(_)
    ));
    assert!(matches!(
        read_kubernetes_rollback_target(&sample_change(
            "c1",
            now,
            Some(&cluster_uuid),
            Some("prod"),
            Some("BAD_DEPLOY"),
            None
        )),
        KubernetesRollbackResolution::Refusal(_)
    ));
    assert!(matches!(
        read_kubernetes_rollback_target(&sample_change(
            "c1",
            now,
            Some(&cluster_uuid),
            Some("BAD_NS"),
            Some("api"),
            None
        )),
        KubernetesRollbackResolution::Refusal(_)
    ));
    assert!(matches!(
        read_kubernetes_rollback_target(&sample_change(
            "c1",
            now,
            Some("not-uuid"),
            Some("prod"),
            Some("api"),
            None
        )),
        KubernetesRollbackResolution::Refusal(_)
    ));

    let valid = match read_kubernetes_rollback_target(&sample_change(
        "c1",
        now,
        Some(&cluster_uuid),
        Some("prod"),
        Some("api"),
        None,
    )) {
        KubernetesRollbackResolution::Target(t) => *t,
        KubernetesRollbackResolution::Refusal(r) => {
            assert_eq!(r, "", "unexpected refusal");
            return;
        }
    };
    assert_eq!(
        build_kubernetes_rollback_command(&valid),
        "kubectl rollout undo deployment/api -n prod"
    );

    // find_later_change_of_deployment skips failed/cancelled & picks earliest succeeding later rollout.
    let changes = vec![
        sample_change(
            "c-fail",
            now + Duration::minutes(1),
            Some(&cluster_uuid),
            Some("prod"),
            Some("api"),
            Some("failed"),
        ),
        sample_change(
            "c-cancel",
            now + Duration::minutes(2),
            Some(&cluster_uuid),
            Some("prod"),
            Some("api"),
            Some("cancelled"),
        ),
        sample_change(
            "c-later",
            now + Duration::minutes(5),
            Some(&cluster_uuid),
            Some("prod"),
            Some("api"),
            Some("succeeded"),
        ),
    ];
    let later = find_later_change_of_deployment(&valid, &changes);
    assert_eq!(later.map(|c| c.id.as_str()), Some("c-later"));

    let (rat, eff) = describe_kubernetes_rollback(&valid, Some("Error rate tripled"));
    assert!(rat.contains("v1 → v2") && rat.contains("Error rate tripled"));
    assert!(eff.contains("api-rs-1"));

    // All 9 KubectlWriteScopeRefusalCode variants across AiAgent & Runner executors and namespace sources!
    let make_cluster = |kind: KubernetesExecutorKind, ready: bool, write_ns: Vec<String>| {
        ClusterRemediationStatus {
            cluster_id: cluster_uuid.clone(),
            cluster_name: "prod-eks".to_string(),
            cluster_identifier: "prod-eks".to_string(),
            remediation_mode: "SuggestOnly".to_string(),
            is_remediation_ready: ready,
            is_investigation_ready: true,
            runner: Some(KubernetesExecutorSummary {
                id: Uuid::new_v4().to_string(),
                name: String::new(),
                kind,
                is_online: true,
                posture: Some(KubernetesExecutorPosture {
                    cluster_identifier: Some("prod-eks".to_string()),
                    in_cluster: true,
                    allow_writes: true,
                    write_namespaces: write_ns,
                    has_write_namespaces: true,
                    pod_namespace: Some("oneuptime".to_string()),
                    allow_node_operations: Some(false),
                }),
            }),
        }
    };
    for kind in [
        KubernetesExecutorKind::AiAgent,
        KubernetesExecutorKind::Runner,
    ] {
        let cluster = make_cluster(kind, true, vec!["staging".to_string()]);
        for (code, ns_src, unc) in [
            (KubectlWriteScopeRefusalCode::NodeOperations, None, None),
            (
                KubectlWriteScopeRefusalCode::NodeOperations,
                None,
                Some("ambiguous"),
            ),
            (
                KubectlWriteScopeRefusalCode::ObjectsUncertain,
                None,
                Some("dynamic"),
            ),
            (
                KubectlWriteScopeRefusalCode::NamespaceUncertain,
                None,
                Some("unknown"),
            ),
            (KubectlWriteScopeRefusalCode::VerbMismatch, None, None),
            (
                KubectlWriteScopeRefusalCode::UnnamedNamespaceObjects,
                None,
                None,
            ),
            (KubectlWriteScopeRefusalCode::ClusterScoped, None, None),
            (KubectlWriteScopeRefusalCode::AllNamespaces, None, None),
            (KubectlWriteScopeRefusalCode::NoNamespace, None, None),
            (
                KubectlWriteScopeRefusalCode::OwnNamespace,
                Some(KubectlWriteScopeNamespaceSource::NamespaceObject),
                None,
            ),
            (
                KubectlWriteScopeRefusalCode::OwnNamespace,
                Some(KubectlWriteScopeNamespaceSource::DefaultNamespace),
                None,
            ),
            (
                KubectlWriteScopeRefusalCode::OutsideScope,
                Some(KubectlWriteScopeNamespaceSource::NamespaceObject),
                None,
            ),
            (
                KubectlWriteScopeRefusalCode::OutsideScope,
                Some(KubectlWriteScopeNamespaceSource::DefaultNamespace),
                None,
            ),
        ] {
            let refusal = KubectlWriteScopeRefusal {
                code,
                display_command: "kubectl rollout undo deployment/api -n prod".to_string(),
                write_namespaces: vec!["staging".to_string()],
                pod_namespace: "oneuptime".to_string(),
                namespace: Some("prod".to_string()),
                namespace_source: ns_src,
                uncertainty: unc.map(str::to_string),
                cluster_scoped_kinds: vec!["ClusterRole".to_string()],
                read_verb: "patch".to_string(),
                policy_verb: "apply".to_string(),
                fix: "Pass -n staging.".to_string(),
                reason: "refused".to_string(),
            };
            let text = describe_runner_scope_refusal(&refusal, &cluster);
            assert!(!text.is_empty());
        }
    }

    // build_kubernetes_rollback_command_plan: not ready, out-of-scope namespace refusal, and valid plan!
    let not_ready = make_cluster(
        KubernetesExecutorKind::AiAgent,
        false,
        vec!["prod".to_string()],
    );
    assert!(matches!(
        build_kubernetes_rollback_command_plan(&valid, &not_ready, None, None),
        KubernetesRollbackCommandPlanResult::Refusal(_)
    ));
    let out_of_scope = make_cluster(
        KubernetesExecutorKind::AiAgent,
        true,
        vec!["staging".to_string()],
    );
    assert!(matches!(
        build_kubernetes_rollback_command_plan(&valid, &out_of_scope, None, None),
        KubernetesRollbackCommandPlanResult::Refusal(_)
    ));
    let in_scope = make_cluster(
        KubernetesExecutorKind::AiAgent,
        true,
        vec!["prod".to_string()],
    );
    assert!(matches!(
        build_kubernetes_rollback_command_plan(&valid, &in_scope, Some("Regression"), None),
        KubernetesRollbackCommandPlanResult::Plan { .. }
    ));

    assert_eq!(
        KubernetesRollbackProposalStatus::Proposed.as_str(),
        "Proposed"
    );
    assert_eq!(
        KubernetesRollbackProposalStatus::AlreadyProposed.as_str(),
        "AlreadyProposed"
    );
    assert_eq!(
        KubernetesRollbackProposalStatus::NotKubernetesRollout.as_str(),
        "NotKubernetesRollout"
    );
    assert_eq!(
        KubernetesRollbackProposalStatus::ClusterNotReady.as_str(),
        "ClusterNotReady"
    );
    assert_eq!(
        KubernetesRollbackProposalStatus::Refused.as_str(),
        "Refused"
    );
}

#[tokio::test]
async fn covers_live_pg_ch_cluster_status_and_propose_kubernetes_rollback() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch, clickhouse)) =
        ou_db_ch::testing::fresh_clickhouse_tables(&["ChangeEventV1"]).await?
    else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let cluster_id = Uuid::new_v4();
    let agent_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{project_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'api', $3)"#)
        .bind(svc_id)
        .bind(project_id)
        .bind(format!("api-{svc_id}"))
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug",
               "clusterIdentifier", "aiRemediationMode", "isAiInvestigationEnabled", "isArchived", "complianceSummaryDueAt")
           VALUES ($1, 1, $2, 'prod-eks', $3, 'prod-eks-id', 'SuggestOnly', TRUE, FALSE, NOW())"#,
    )
    .bind(cluster_id)
    .bind(project_id)
    .bind(format!("eks-{cluster_id}"))
    .execute(&pool)
    .await?;

    // Seed non-K8s change & K8s rollout change in ClickHouse!
    let non_k8s_id = Uuid::new_v4();
    let k8s_change_id = Uuid::new_v4();
    let ch_rows = format!(
        "{}\n{}\n",
        json!({
            "_id": non_k8s_id.to_string(),
            "projectId": project_id.to_string(),
            "primaryEntityId": svc_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": precise(now - Duration::hours(2)),
            "eventType": "deployment",
            "title": "Lambda deploy",
            "attributes": { "commitSha": "aaaa1111" },
            "retentionDate": to_sec(now + Duration::days(30)),
            "createdAt": to_sec(now),
        }),
        json!({
            "_id": k8s_change_id.to_string(),
            "projectId": project_id.to_string(),
            "primaryEntityId": svc_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": precise(now - Duration::minutes(5)),
            "eventType": "deployment",
            "title": "Rollout api",
            "attributes": {
                "oneuptime.kubernetes.cluster.id": cluster_id.to_string(),
                "k8s.namespace.name": "prod",
                "k8s.deployment.name": "api",
                "version": "v2",
                "previousVersion": "v1"
            },
            "retentionDate": to_sec(now + Duration::days(30)),
            "createdAt": to_sec(now),
        })
    );
    clickhouse
        .insert_json_each_row_bytes("ChangeEventV1Local", ch_rows.as_bytes())
        .await?;

    // 1. NotKubernetesRollout for non-K8s change!
    let res_non = propose_kubernetes_rollback(
        &pool,
        Some(&clickhouse),
        None,
        project_id,
        &non_k8s_id.to_string(),
        None,
        None,
        None,
        false,
        now,
    )
    .await?;
    assert_eq!(
        res_non.status,
        KubernetesRollbackProposalStatus::NotKubernetesRollout
    );

    // 2. ClusterNotReady when no KubernetesAiAgent / Runner is online!
    let res_not_ready = propose_kubernetes_rollback(
        &pool,
        Some(&clickhouse),
        None,
        project_id,
        &k8s_change_id.to_string(),
        None,
        None,
        None,
        false,
        now,
    )
    .await?;
    assert_eq!(
        res_not_ready.status,
        KubernetesRollbackProposalStatus::ClusterNotReady
    );

    // 3. Seed project LlmProvider + online KubernetesAiAgent with allowWrites=true & writeNamespaces=["prod"] -> Proposed -> AlreadyProposed!
    sqlx::query(
        r#"INSERT INTO "LlmProvider" (
               "_id", "version", "projectId", "name", "slug", "llmType", "modelName",
               "isDefault", "isGlobalLlm", "costPerMillionTokensInUSDCents"
           )
           VALUES ($1, 1, $2, 'OpenAI', $3, 'OpenAI', 'gpt-4o', TRUE, FALSE, 100)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(format!("openai-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesAiAgent" ("_id", "version", "projectId", "kubernetesClusterId",
               "connectionStatus", "lastAliveAt", "posture")
           VALUES ($1, 1, $2, $3, 'connected', NOW(), $4)"#,
    )
    .bind(agent_id)
    .bind(project_id)
    .bind(cluster_id)
    .bind(json!({
        "clusterIdentifier": "prod-eks-id",
        "inCluster": true,
        "allowWrites": true,
        "writeNamespaces": ["prod"],
        "podNamespace": "oneuptime",
        "allowNodeOperations": false
    }))
    .execute(&pool)
    .await?;

    let status = read_cluster_remediation_status(&pool, None, project_id, cluster_id, now).await?;
    assert!(status.as_ref().is_some_and(|s| s.is_remediation_ready));

    let res_prop = propose_kubernetes_rollback(
        &pool,
        Some(&clickhouse),
        None,
        project_id,
        &k8s_change_id.to_string(),
        None,
        Some("Errors spiked"),
        Some("Rollback api"),
        true,
        now,
    )
    .await?;
    assert_eq!(res_prop.status, KubernetesRollbackProposalStatus::Proposed);
    assert!(res_prop.suggestion_id.is_some());

    // Second call deduplicates to AlreadyProposed!
    let res_dup = propose_kubernetes_rollback(
        &pool,
        Some(&clickhouse),
        None,
        project_id,
        &k8s_change_id.to_string(),
        None,
        Some("Errors spiked"),
        Some("Rollback api"),
        true,
        now,
    )
    .await?;
    assert_eq!(
        res_dup.status,
        KubernetesRollbackProposalStatus::AlreadyProposed
    );
    assert_eq!(res_dup.suggestion_id, res_prop.suggestion_id);

    // Missing changeId -> NotKubernetesRollout.
    let res_missing = propose_kubernetes_rollback(
        &pool,
        Some(&clickhouse),
        None,
        project_id,
        &Uuid::new_v4().to_string(),
        None,
        None,
        None,
        false,
        now,
    )
    .await?;
    assert_eq!(
        res_missing.status,
        KubernetesRollbackProposalStatus::NotKubernetesRollout
    );

    // 4. Runner-backed cluster remediation status (online Runner with canRunAiCommands & hostInfo.kubernetes, plus missing cluster -> None!)
    assert!(
        read_cluster_remediation_status(&pool, None, project_id, Uuid::new_v4(), now)
            .await?
            .is_none()
    );
    let runner_id = Uuid::new_v4();
    let runner_cluster_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runner" (
               "_id", "version", "projectId", "name", "slug", "key",
               "canRunAiCommands", "canRunCodeFixes", "canRunRunbooks",
               "isGlobalRunner", "isProjectDefault", "connectionStatus", "lastAlive", "hostInfo"
           )
           VALUES ($1, 1, $2, 'Prod Runner', $3, 'rk-1', TRUE, FALSE, FALSE, FALSE, FALSE, 'connected', NOW(), $4)"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .bind(format!("runner-{}", runner_id.simple()))
    .bind(json!({
        "kubernetes": {
            "clusterIdentifier": "runner-eks-id",
            "inCluster": true,
            "allowWrites": true,
            "writeNamespaces": ["prod"],
            "podNamespace": "oneuptime"
        }
    }))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" (
               "_id", "version", "projectId", "name", "slug", "clusterIdentifier",
               "aiAccessRunnerId", "isAiInvestigationEnabled", "aiRemediationMode",
               "isArchived", "complianceSummaryDueAt"
           )
           VALUES ($1, 1, $2, 'Runner EKS', $3, 'runner-eks-id', $4, TRUE, 'Suggest', FALSE, NOW())"#,
    )
    .bind(runner_cluster_id)
    .bind(project_id)
    .bind(format!("runner-eks-{}", runner_cluster_id.simple()))
    .bind(runner_id)
    .execute(&pool)
    .await?;
    let r_status = read_cluster_remediation_status(&pool, None, project_id, runner_cluster_id, now)
        .await?
        .ok_or("runner cluster status")?;
    assert!(r_status.is_remediation_ready);
    assert_eq!(
        r_status.runner.as_ref().map(|r| r.kind),
        Some(KubernetesExecutorKind::Runner)
    );

    // 5. Later change on same Deployment -> SupersededByLaterChange, however many other changes
    // were recorded between them.
    let rollout = |deployment: &str, minutes: i64| {
        json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": project_id.to_string(),
            "primaryEntityId": svc_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": precise(now - Duration::minutes(minutes)),
            "eventType": "deployment",
            "title": format!("Rollout {deployment} v3"),
            "attributes": {
                "oneuptime.kubernetes.cluster.id": cluster_id.to_string(),
                "k8s.namespace.name": "prod",
                "k8s.deployment.name": deployment,
                "version": "v3"
            },
            "retentionDate": to_sec(now + Duration::days(30)),
            "createdAt": to_sec(now),
        })
        .to_string()
    };
    let mut rollouts: Vec<String> = (0..=MAX_LATER_CHANGES_READ)
        .map(|number| rollout(&format!("worker-{number}"), 3))
        .collect();
    rollouts.push(rollout("api", 1));
    clickhouse
        .insert_json_each_row_bytes("ChangeEventV1Local", rollouts.join("\n").as_bytes())
        .await?;
    let res_superseded = propose_kubernetes_rollback(
        &pool,
        Some(&clickhouse),
        None,
        project_id,
        &k8s_change_id.to_string(),
        None,
        None,
        None,
        false,
        now,
    )
    .await?;
    assert_eq!(
        res_superseded.status,
        KubernetesRollbackProposalStatus::Refused
    );
    let refusal = res_superseded.refusal.unwrap_or_default();
    assert!(
        refusal.contains("Deployment prod/api changed again after this change"),
        "{refusal}"
    );

    // 6. Namespace not in writeNamespaces -> Refused!
    let other_ns_change = Uuid::new_v4();
    let other_ns_row = format!(
        "{}\n",
        json!({
            "_id": other_ns_change.to_string(),
            "projectId": project_id.to_string(),
            "primaryEntityId": svc_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": precise(now - Duration::minutes(2)),
            "eventType": "deployment",
            "title": "Rollout billing in payments ns",
            "attributes": {
                "oneuptime.kubernetes.cluster.id": cluster_id.to_string(),
                "k8s.namespace.name": "payments",
                "k8s.deployment.name": "billing"
            },
            "retentionDate": to_sec(now + Duration::days(30)),
            "createdAt": to_sec(now),
        })
    );
    clickhouse
        .insert_json_each_row_bytes("ChangeEventV1Local", other_ns_row.as_bytes())
        .await?;
    let res_scope = propose_kubernetes_rollback(
        &pool,
        Some(&clickhouse),
        None,
        project_id,
        &other_ns_change.to_string(),
        None,
        None,
        None,
        false,
        now,
    )
    .await?;
    assert_eq!(res_scope.status, KubernetesRollbackProposalStatus::Refused);

    // 7. Invalid non-UUID change_id, clickhouse=None, and unknown clusterId -> ClusterNotReady!
    let res_bad_id = propose_kubernetes_rollback(
        &pool,
        Some(&clickhouse),
        None,
        project_id,
        "not-a-uuid",
        None,
        None,
        None,
        false,
        now,
    )
    .await?;
    assert_eq!(
        res_bad_id.status,
        KubernetesRollbackProposalStatus::NotKubernetesRollout
    );
    let res_no_ch = propose_kubernetes_rollback(
        &pool,
        None,
        None,
        project_id,
        &k8s_change_id.to_string(),
        None,
        None,
        None,
        false,
        now,
    )
    .await?;
    assert_eq!(
        res_no_ch.status,
        KubernetesRollbackProposalStatus::NotKubernetesRollout
    );
    let unknown_cluster_change = Uuid::new_v4();
    let unknown_cluster_row = format!(
        "{}\n",
        json!({
            "_id": unknown_cluster_change.to_string(),
            "projectId": project_id.to_string(),
            "primaryEntityId": svc_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": precise(now - Duration::minutes(2)),
            "eventType": "deployment",
            "title": "Rollout ghost",
            "attributes": {
                "oneuptime.kubernetes.cluster.id": Uuid::new_v4().to_string(),
                "k8s.namespace.name": "prod",
                "k8s.deployment.name": "ghost"
            },
            "retentionDate": to_sec(now + Duration::days(30)),
            "createdAt": to_sec(now),
        })
    );
    clickhouse
        .insert_json_each_row_bytes("ChangeEventV1Local", unknown_cluster_row.as_bytes())
        .await?;
    let res_no_cluster = propose_kubernetes_rollback(
        &pool,
        Some(&clickhouse),
        None,
        project_id,
        &unknown_cluster_change.to_string(),
        None,
        None,
        None,
        false,
        now,
    )
    .await?;
    assert_eq!(
        res_no_cluster.status,
        KubernetesRollbackProposalStatus::ClusterNotReady
    );

    // 8. Pure helper branches: map_policy_tier, reports_write_scope, and cluster with runner=None!
    assert_eq!(map_policy_tier(KubectlCommandTier::Read), CommandTier::Read);
    assert_eq!(
        map_policy_tier(KubectlCommandTier::RiskyWrite),
        CommandTier::RiskyWrite
    );
    assert_eq!(
        map_policy_tier(KubectlCommandTier::Denied),
        CommandTier::Denied
    );
    assert!(reports_write_scope(Some(&KubernetesExecutorPosture {
        pod_namespace: Some("oneuptime".to_string()),
        ..KubernetesExecutorPosture::default()
    })));
    assert!(reports_write_scope(Some(&KubernetesExecutorPosture {
        allow_node_operations: Some(false),
        ..KubernetesExecutorPosture::default()
    })));
    let sample_k8s = sample_change(
        &k8s_change_id.to_string(),
        now,
        Some(&cluster_id.to_string()),
        Some("prod"),
        Some("api"),
        None,
    );
    let KubernetesRollbackResolution::Target(target) = read_kubernetes_rollback_target(&sample_k8s)
    else {
        return Err("expected k8s rollback target".into());
    };
    for cname in ["", "EKS Prod"] {
        let mut no_runner = r_status.clone();
        no_runner.cluster_name = cname.to_string();
        no_runner.runner = None;
        assert!(matches!(
            build_kubernetes_rollback_command_plan(&target, &no_runner, None, None),
            KubernetesRollbackCommandPlanResult::Refusal(_)
        ));
    }

    Ok(())
}
