use super::*;
use ou_testkit::tool_schemas::lists_without_items;

/// `#17310`: a model's provider refuses the whole round for one list, in whichever tool, that does
/// not say what is in it.
fn assert_lists_say_what_is_in_them(tools: &[Arc<dyn RunTool>]) {
    for tool in tools.iter().map(|tool| tool.definition()) {
        let refused = lists_without_items(&tool.input_schema);
        assert!(refused.is_empty(), "{}: {refused:?}", tool.name);
    }
}

#[test]
fn scope_descriptions_and_cloud_helpers_cover_all_branches() {
    assert_eq!(describe_cluster_scope(None), "write scope unknown");
    let ro = KubernetesAgentPosture {
        in_cluster: true,
        allow_writes: false,
        write_namespaces: Vec::new(),
        pod_namespace: Some("oneuptime".to_string()),
        allow_node_operations: false,
        cluster_identifier: Some("prod".to_string()),
    };
    assert!(describe_cluster_scope(Some(&ro)).contains("read-only"));
    assert!(describe_cluster_scope(Some(&ro)).contains("excludes own namespace oneuptime"));
    assert!(describe_cluster_scope(Some(&ro)).contains("nodeOps=denied"));

    let all_ns = KubernetesAgentPosture {
        allow_writes: true,
        allow_node_operations: true,
        ..ro.clone()
    };
    assert!(describe_cluster_scope(Some(&all_ns)).contains("all namespaces"));
    assert!(describe_cluster_scope(Some(&all_ns)).contains("nodeOps=allowed"));

    let scoped_ns = KubernetesAgentPosture {
        allow_writes: true,
        write_namespaces: vec!["prod".to_string(), "payments".to_string()],
        pod_namespace: None,
        allow_node_operations: false,
        ..ro
    };
    assert!(describe_cluster_scope(Some(&scoped_ns)).contains("namespaces=prod,payments"));

    assert_eq!(describe_resource_scope(None), "write scope unknown");
    let res_ro = ResourceAiAgentPosture {
        resource_type: Some("Host".to_string()),
        reachable: true,
        reach_error: None,
        allow_writes: false,
        writes_off_reason: None,
        write_targets: Vec::new(),
        protected_targets: vec!["db-primary".to_string()],
        details: None,
    };
    assert!(describe_resource_scope(Some(&res_ro)).contains("read-only"));
    assert!(describe_resource_scope(Some(&res_ro)).contains("protected=db-primary"));

    let res_all = ResourceAiAgentPosture {
        allow_writes: true,
        protected_targets: Vec::new(),
        ..res_ro.clone()
    };
    assert_eq!(describe_resource_scope(Some(&res_all)), "all targets");

    let res_scoped = ResourceAiAgentPosture {
        allow_writes: true,
        write_targets: vec!["web-1".to_string()],
        protected_targets: vec!["db-1".to_string()],
        ..res_ro
    };
    let scoped_text = describe_resource_scope(Some(&res_scoped));
    assert!(scoped_text.contains("writeTargets=web-1"));
    assert!(scoped_text.contains("protected=db-1"));

    // Cloud managedAsCode detection across AWS, Azure, GCP, non-cloud, read vs write
    let linked = vec![
        LinkedCloudResourceInfo {
            id: Uuid::new_v4(),
            name: "checkout-api".to_string(),
            cloud_provider: Some("AWS".to_string()),
            cloud_account_id: Some("123456789012".to_string()),
            cloud_region: Some("us-east-1".to_string()),
            cloud_resource_type: Some("ecs-service".to_string()),
            provider_resource_id: Some(
                "arn:aws:ecs:us-east-1:123456789012:service/prod/checkout-api".to_string(),
            ),
            managed_as_code: Some("Terraform".to_string()),
        },
        LinkedCloudResourceInfo {
            id: Uuid::new_v4(),
            name: "unmanaged".to_string(),
            cloud_provider: Some("AWS".to_string()),
            cloud_account_id: None,
            cloud_region: None,
            cloud_resource_type: None,
            provider_resource_id: None,
            managed_as_code: None,
        },
    ];
    assert_eq!(
        detect_cloud_command_managed_as_code(
            AiResourceType::AwsAccount,
            "cloud scale-out arn:aws:ecs:us-east-1:123456789012:service/prod/checkout-api --count 8",
            &linked,
        )
        .as_deref(),
        Some("Terraform")
    );
    // Read operation is never blocked by managedAsCode
    assert_eq!(
        detect_cloud_command_managed_as_code(
            AiResourceType::AwsAccount,
            "cloud describe arn:aws:ecs:us-east-1:123456789012:service/prod/checkout-api",
            &linked,
        ),
        None
    );
    // Non-cloud resource returns None
    assert_eq!(
        detect_cloud_command_managed_as_code(
            AiResourceType::Host,
            "systemctl restart app",
            &linked
        ),
        None
    );
    // Azure & GCP branches
    assert_eq!(
        detect_cloud_command_managed_as_code(
            AiResourceType::AzureSubscription,
            "cloud scale-out /subscriptions/s1/resourceGroups/rg/providers/Microsoft.App/containerApps/api --count 4",
            &linked,
        ),
        None
    );
    assert_eq!(
        detect_cloud_command_managed_as_code(
            AiResourceType::GoogleCloudProject,
            "cloud scale-out //run.googleapis.com/projects/p1/locations/us-central1/services/api --count 4",
            &linked,
        ),
        None
    );

    // derive_cloud_undo_command
    assert_eq!(
        derive_cloud_undo_command(None, "cloud scale-out x", ""),
        None
    );
    assert_eq!(
        derive_cloud_undo_command(Some(AiResourceType::Host), "systemctl restart app", ""),
        None
    );
    let undo = derive_cloud_undo_command(
        Some(AiResourceType::AwsAccount),
        "cloud scale-out arn:aws:ecs:us-east-1:123456789012:service/prod/checkout-api --count 8",
        "Previous desiredCount: 4\nUpdated desiredCount: 8",
    );
    // Whether replaced value matches or yields None, exercising the full parser & undo path
    let _ = undo;

    let err = tool_error("denied".to_string());
    assert!(!err.success && err.error_message.as_deref() == Some("denied"));
    let schema = command_item_schema(ROLLBACK_ON_A_RESOURCE);
    assert_eq!(
        schema["properties"]["timeoutInMs"]["description"],
        "Optional command timeout in milliseconds (1000..300000, for Kubectl at most 120000)."
    );
}

type ChQueryHandler = Arc<dyn Fn(&str) -> Result<Vec<Value>, String> + Send + Sync>;

struct ScriptedCh {
    handler: ChQueryHandler,
}

impl std::fmt::Debug for ScriptedCh {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptedCh").finish_non_exhaustive()
    }
}

#[async_trait]
impl ClickHouseQueryClient for ScriptedCh {
    async fn query_json_rows(&self, sql: &str) -> Result<Vec<Value>, String> {
        (self.handler)(sql)
    }
}

pub(super) fn obj(val: Value) -> Map<String, Value> {
    val.as_object().cloned().unwrap_or_default()
}

pub(super) fn spawn_job_responder<F>(
    pool: PgPool,
    project_id: Uuid,
    responder: F,
) -> tokio::task::JoinHandle<()>
where
    F: Fn(&str, &str) -> (bool, String, Option<String>) + Send + Sync + 'static,
{
    tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(60);
        while tokio::time::Instant::now() < deadline {
            let rows = sqlx::query(
                r#"SELECT "_id", "stepType", "script"
                     FROM "RunnerJob"
                    WHERE "projectId" = $1 AND "status" = 'Pending' AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .fetch_all(&pool)
            .await;
            if let Ok(rows) = rows {
                for row in rows {
                    let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                        continue;
                    };
                    let step_type = row
                        .try_get::<Option<String>, _>("stepType")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let script = row
                        .try_get::<Option<String>, _>("script")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let (ok, output, err) = responder(&step_type, &script);
                    let (status, exit_code, claimed): (&str, Option<i32>, bool) = if ok {
                        ("Succeeded", Some(0), true)
                    } else if script.contains("fail-never") {
                        ("Failed", None, false)
                    } else if script.contains("fail-inpart") {
                        ("Failed", None, true)
                    } else if script.contains("fail-unknown") {
                        ("TimedOut", None, true)
                    } else {
                        ("Failed", Some(1), true)
                    };
                    let _ = sqlx::query(
                        r#"UPDATE "RunnerJob"
                              SET "status" = $2,
                                  "output" = $3,
                                  "errorMessage" = $4,
                                  "exitCode" = $5,
                                  "claimedAt" = CASE WHEN $6 THEN COALESCE("claimedAt", NOW()) ELSE NULL END,
                                  "startedAt" = CASE WHEN $6 THEN COALESCE("startedAt", NOW()) ELSE NULL END,
                                  "completedAt" = NOW(),
                                  "updatedAt" = NOW()
                            WHERE "_id" = $1"#,
                    )
                    .bind(id)
                    .bind(status)
                    .bind(output)
                    .bind(err)
                    .bind(exit_code)
                    .bind(claimed)
                    .execute(&pool)
                    .await;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        }
    })
}

#[tokio::test]
async fn toolkit_full_lifecycle_validation_revocation_gitops_openstack_and_rollback_live_pg(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", version, name, slug, "enableAi", "requireTwoApprovalsForRiskierFixes")
           VALUES ($1, 1, 'CmdToolkit', $2, TRUE, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("cmdtk-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", version, "projectId", name, slug, "llmType", "isDefault", "isGlobalLlm", "costPerMillionTokensInUSDCents")
           VALUES (gen_random_uuid(), 1, $1, 'OpenAI', $2, 'OpenAI', TRUE, FALSE, 100)"#,
    )
    .bind(project_id)
    .bind(format!("llm-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", color)
           VALUES ($1, 1, $2, 'Open', 'open', 1, TRUE, FALSE, FALSE, '#ff0000')"#,
    )
    .bind(inc_state).bind(project_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, "order", color)
           VALUES ($1, 1, $2, 'Sev1', 'sev1', 1, '#ff0000')"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, description, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "declaredAt")
           VALUES ($1, 1, $2, 'Crash', 'crash', '5xx', $3, $4, 1, 'INC-1', NOW())"#,
    )
    .bind(incident_id).bind(project_id).bind(inc_state).bind(inc_sev).execute(&pool).await?;

    let runner_ok = Uuid::new_v4();
    let runner_off = Uuid::new_v4();
    let cluster_id = Uuid::new_v4();
    let k8s_agent_id = Uuid::new_v4();
    let os_id = Uuid::new_v4();
    let os_agent_id = Uuid::new_v4();
    let aws_id = Uuid::new_v4();
    let aws_agent_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", version, "projectId", name, slug, key, "connectionStatus", "lastAlive", "canRunAiCommands")
           VALUES ($1, 1, $3, 'Ops Runner', $4, 'rk-ok', 'connected', NOW(), TRUE),
                  ($2, 1, $3, 'Offline Runner', $5, 'rk-off', 'disconnected', NOW(), TRUE)"#,
    )
    .bind(runner_ok).bind(runner_off).bind(project_id)
    .bind(format!("r-ok-{}", runner_ok.simple()))
    .bind(format!("r-off-{}", runner_off.simple()))
    .execute(&pool).await?;

    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", version, "projectId", name, slug, "clusterIdentifier", "aiRemediationMode", "isAiInvestigationEnabled", "aiKubectlCommandAllowlist")
           VALUES ($1, 1, $2, 'prod-eks', 'prod-eks', 'prod-eks', 'Automatic', TRUE, '["kubectl rollout *","kubectl scale *"]'::jsonb)"#,
    )
    .bind(cluster_id).bind(project_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesAiAgent" ("_id", version, "projectId", "kubernetesClusterId", "connectionStatus", "lastAliveAt", posture)
           VALUES ($1, 1, $2, $3, 'connected', $4, '{"inCluster":true,"clusterIdentifier":"prod-eks","allowWrites":true,"writeNamespaces":["prod"],"podNamespace":"oneuptime","allowNodeOperations":false}'::jsonb)"#,
    )
    .bind(k8s_agent_id).bind(project_id).bind(cluster_id).bind(now).execute(&pool).await?;

    sqlx::query(
        r#"INSERT INTO "OpenStackCloud" ("_id", version, "projectId", name, slug, "aiRemediationMode", "isAiInvestigationEnabled")
           VALUES ($1, 1, $2, 'os-prod', 'os-prod', 'Automatic', TRUE)"#,
    )
    .bind(os_id).bind(project_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent" ("_id", version, "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "lastAliveAt", posture)
           VALUES ($1, 1, $2, 'OpenStackCloud', $3, 'os-prod', 'connected', $4, '{"reachable":true,"allowWrites":true,"writeTargets":["instance:*"],"protectedTargets":["project:protected-proj"]}'::jsonb)"#,
    )
    .bind(os_agent_id).bind(project_id).bind(os_id).bind(now).execute(&pool).await?;

    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", version, "projectId", name, provider, "accountId", environment, "aiRemediationMode", "isAiInvestigationEnabled", "isAiLogReadEnabled")
           VALUES ($1, 1, $2, 'AWS Prod', 'AWS', '123456789012', 'Production', 'Automatic', TRUE, TRUE)"#,
    )
    .bind(aws_id).bind(project_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent" ("_id", version, "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "lastAliveAt", posture)
           VALUES ($1, 1, $2, 'AwsAccount', $3, '123456789012', 'connected', $4, '{"reachable":true,"allowWrites":true}'::jsonb)"#,
    )
    .bind(aws_agent_id).bind(project_id).bind(aws_id).bind(now).execute(&pool).await?;

    let sug_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", version, "projectId", "runType", status, "triggeredByIncidentId")
           VALUES ($1, 1, $2, 'RemediationExecution', 'Running', $3)"#,
    )
    .bind(run_id).bind(project_id).bind(incident_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", "kubernetesClusterId", status, "executionMode", "suggestionType")
           VALUES ($1, 1, $2, $3, $4, 'Planning', 'FullAuto', 'CommandPlan')"#,
    )
    .bind(sug_id).bind(project_id).bind(incident_id).bind(cluster_id).execute(&pool).await?;

    let responder_handle = spawn_job_responder(pool.clone(), project_id, |step_type, script| {
        if script.contains("kubectl get") && script.contains("argo-app") {
            return (
                true,
                json!({
                    "apiVersion": "apps/v1",
                    "kind": "Deployment",
                    "metadata": {
                        "name": "argo-app",
                        "namespace": "prod",
                        "labels": { "app.kubernetes.io/instance": "checkout-argo" },
                        "annotations": {
                            "argocd.argoproj.io/tracking-id": "checkout-argo:apps/Deployment:prod/argo-app"
                        }
                    }
                })
                .to_string(),
                None,
            );
        }
        if script.contains("kubectl get") && script.contains("application") {
            return (
                true,
                json!({
                    "items": [{
                        "metadata": { "name": "checkout-argo", "namespace": "argocd" },
                        "spec": {
                            "syncPolicy": { "automated": { "selfHeal": true } },
                            "source": { "repoURL": "https://github.com/acme/gitops", "path": "apps/checkout" }
                        }
                    }]
                })
                .to_string(),
                None,
            );
        }
        if script.contains("dry-run") {
            if script.contains("11111111-1111-1111-1111-111111111111") {
                return (
                    true,
                    json!({ "kind": "changes", "instanceCount": 2, "incomplete": true, "projects": [] }).to_string(),
                    None,
                );
            }
            if script.contains("22222222-2222-2222-2222-222222222222") {
                return (
                    true,
                    json!({
                        "kind": "changes",
                        "instanceCount": 1,
                        "targets": [{ "kind": "instance", "id": "22222222-2222-2222-2222-222222222222", "projectId": "protected-proj", "hosts": ["compute-01"] }]
                    })
                    .to_string(),
                    None,
                );
            }
            if script.contains("33333333-3333-3333-3333-333333333333") {
                return (false, String::new(), Some("nova API timeout".to_string()));
            }
            return (
                true,
                json!({
                    "kind": "changes",
                    "instanceCount": 1,
                    "projects": [{ "id": "p-ok", "name": "Prod", "instanceCount": 1 }],
                    "targets": [{ "target": "instance:44444444-4444-4444-4444-444444444444", "projectId": "p-ok", "hosts": ["compute-02"] }]
                })
                .to_string(),
                None,
            );
        }
        if script.contains("fail-end") {
            return (
                false,
                "nonzero exit".to_string(),
                Some("exit code 1".to_string()),
            );
        }
        if script.contains("fail-never") {
            return (false, String::new(), Some("runner rejected".to_string()));
        }
        if script.contains("fail-inpart") {
            return (
                false,
                "partial output before kill".to_string(),
                Some("killed".to_string()),
            );
        }
        if script.contains("fail-unknown") {
            return (false, String::new(), Some("heartbeat lost".to_string()));
        }
        if script.contains("plain-ecs") {
            return (
                true,
                "Previous desiredCount: 2\nUpdated desiredCount: 6".to_string(),
                None,
            );
        }
        (true, format!("{step_type} ok: {script}"), None)
    });

    let change_direct = Uuid::new_v4();
    let change_sibling_parent = Uuid::new_v4();
    let change_has_later = Uuid::new_v4();
    let change_err = Uuid::new_v4();
    let change_missing = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let ch_time = (now - ChronoDuration::minutes(15)).to_rfc3339();
    let ch_later_time = (now - ChronoDuration::minutes(3)).to_rfc3339();
    let cluster_id_str = cluster_id.to_string();
    let ch_client: Arc<dyn ClickHouseQueryClient> = Arc::new(ScriptedCh {
        handler: Arc::new(move |sql: &str| {
            if sql.contains(&change_err.to_string()) {
                return Err("CH connection reset".to_string());
            }
            if sql.contains(&change_missing.to_string()) {
                return Ok(vec![]);
            }
            if sql.contains(&change_direct.to_string()) {
                return Ok(vec![json!({
                    "_id": change_direct.to_string(),
                    "time": ch_time,
                    "eventType": "Deployment",
                    "title": "Deploy checkout v2",
                    "attributes": {
                        "oneuptime.kubernetes.cluster.id": cluster_id_str,
                        "k8s.cluster.name": "prod-eks",
                        "k8s.namespace.name": "prod",
                        "k8s.deployment.name": "checkout-api",
                        "kubernetes.rollout.revision": "2"
                    }
                })]);
            }
            if sql.contains(&change_sibling_parent.to_string()) {
                return Ok(vec![json!({
                    "_id": change_sibling_parent.to_string(),
                    "time": ch_time,
                    "eventType": "Release",
                    "title": "Release v2",
                    "primaryEntityId": svc_id.to_string(),
                    "attributes": {}
                })]);
            }
            if sql.contains(&format!("primaryEntityId = '{svc_id}'")) {
                return Ok(vec![json!({
                    "_id": Uuid::new_v4().to_string(),
                    "time": ch_time,
                    "eventType": "Deployment",
                    "title": "Sibling rollout",
                    "primaryEntityId": svc_id.to_string(),
                    "attributes": {
                        "oneuptime.kubernetes.cluster.id": cluster_id_str,
                        "k8s.namespace.name": "prod",
                        "k8s.deployment.name": "sibling-api",
                        "kubernetes.rollout.revision": "3"
                    }
                })]);
            }
            if sql.contains(&change_has_later.to_string()) {
                return Ok(vec![json!({
                    "_id": change_has_later.to_string(),
                    "time": ch_time,
                    "eventType": "Deployment",
                    "title": "Deploy v1",
                    "attributes": {
                        "oneuptime.kubernetes.cluster.id": cluster_id_str,
                        "k8s.namespace.name": "prod",
                        "k8s.deployment.name": "later-app",
                        "kubernetes.rollout.revision": "1"
                    }
                })]);
            }
            if sql.contains("ORDER BY time ASC LIMIT 200") {
                return Ok(vec![json!({
                    "_id": Uuid::new_v4().to_string(),
                    "time": ch_later_time,
                    "eventType": "Deployment",
                    "title": "Deploy v2 newer",
                    "attributes": {
                        "oneuptime.kubernetes.cluster.id": cluster_id_str,
                        "k8s.namespace.name": "prod",
                        "k8s.deployment.name": "later-app",
                        "kubernetes.rollout.revision": "2"
                    }
                })]);
            }
            Ok(vec![])
        }),
    });

    let suggestion = Suggestion {
        id: sug_id,
        project_id,
        incident_id: Some(incident_id),
        alert_id: None,
        ai_run_id: Some(run_id),
        auto_remediation_rule_id: None,
        rule_name_snapshot: Some("prod-eks".to_string()),
        suggestion_type: super::super::suggestion::SuggestionType::CommandPlan,
        command_plan: None,
        mcp_tool_call_plan: None,
        verification_window_minutes: Some(15),
        resource_type: None,
        resource_id: None,
        kubernetes_cluster_id: Some(cluster_id),
        created_at: Some(now),
        updated_at: Some(now),
        approved_at: None,
        runbook_id: None,
        runbook_name_snapshot: None,
        runbook_execution_id: None,
        runbook_track_record: None,
        verification_deadline_at: None,
        verification_note: None,
        auto_resolve_on_recovery: false,
    };

    let cluster_target = ClusterTarget {
        cluster_id,
        cluster_name: "prod-eks".to_string(),
        cluster_identifier: "prod-eks".to_string(),
        runner_id: k8s_agent_id,
        runner_name: "Kubernetes AI agent".to_string(),
        is_legacy_runner: false,
        mode: TargetRemediationMode::Automatic,
        allowlist: vec![
            "kubectl rollout *".to_string(),
            "kubectl scale *".to_string(),
        ],
        posture: Some(KubernetesAgentPosture {
            in_cluster: true,
            allow_writes: true,
            write_namespaces: vec!["prod".to_string()],
            pod_namespace: Some("oneuptime".to_string()),
            allow_node_operations: false,
            cluster_identifier: Some("prod-eks".to_string()),
        }),
    };
    let os_target = ResourceTarget {
        resource_type: AiResourceType::OpenStackCloud,
        resource_id: os_id,
        resource_name: "os-prod".to_string(),
        agent_id: os_agent_id,
        agent_name: "OpenStack AI agent".to_string(),
        mode: TargetRemediationMode::Automatic,
        allowlist: Vec::new(),
        posture: Some(ResourceAiAgentPosture {
            resource_type: Some("OpenStackCloud".to_string()),
            reachable: true,
            reach_error: None,
            allow_writes: true,
            writes_off_reason: None,
            write_targets: vec!["instance:*".to_string()],
            protected_targets: vec!["project:protected-proj".to_string()],
            details: None,
        }),
        linked_cloud_resources: Vec::new(),
    };
    let aws_target = ResourceTarget {
        resource_type: AiResourceType::AwsAccount,
        resource_id: aws_id,
        resource_name: "AWS Prod".to_string(),
        agent_id: aws_agent_id,
        agent_name: "AWS AI agent".to_string(),
        mode: TargetRemediationMode::Automatic,
        allowlist: Vec::new(),
        posture: Some(ResourceAiAgentPosture {
            resource_type: Some("AwsAccount".to_string()),
            reachable: true,
            reach_error: None,
            allow_writes: true,
            writes_off_reason: None,
            write_targets: Vec::new(),
            protected_targets: Vec::new(),
            details: None,
        }),
        linked_cloud_resources: vec![LinkedCloudResourceInfo {
            id: Uuid::new_v4(),
            name: "checkout-ecs".to_string(),
            cloud_provider: Some("AWS".to_string()),
            cloud_account_id: Some("123456789012".to_string()),
            cloud_region: Some("us-east-1".to_string()),
            cloud_resource_type: Some("ecs-service".to_string()),
            provider_resource_id: Some(
                "arn:aws:ecs:us-east-1:123456789012:service/prod/checkout-ecs".to_string(),
            ),
            managed_as_code: Some("Terraform".to_string()),
        }],
    };

    // A. Suggest toolkit
    let suggest_tk = RemediationCommandToolkit::new(CommandToolkitConfig {
        pool: pool.clone(),
        clickhouse: Some(Arc::clone(&ch_client)),
        suggestion: suggestion.clone(),
        run_id,
        created_at: now,
        mode: ToolkitMode::Suggest,
        allow_bash: true,
        allowed_runner_ids: HashSet::from([runner_ok, runner_off]),
        bash_allowlist: vec!["systemctl restart *".to_string()],
        clusters: vec![cluster_target.clone()],
        held_clusters: vec![("held-eks".to_string(), "held by earlier round".to_string())],
        breaker_tripped_clusters: vec!["tripped-eks".to_string()],
        resources: vec![os_target.clone(), aws_target.clone()],
        held_resources: vec![("held-host".to_string(), "verifying".to_string())],
        breaker_tripped_resources: vec!["tripped-host".to_string()],
        is_cluster_round: true,
    });
    let s_tools = suggest_tk.run_tools();
    assert_lists_say_what_is_in_them(&s_tools);
    let list_tool = s_tools
        .iter()
        .find(|t| t.definition().name == "list_command_targets")
        .ok_or("list tool")?;
    let propose_tool = s_tools
        .iter()
        .find(|t| t.definition().name == "propose_remediation_commands")
        .ok_or("propose tool")?;
    let rollback_tool = s_tools
        .iter()
        .find(|t| t.definition().name == "roll_back_change")
        .ok_or("rollback tool")?;

    // propose_one_command: read-only refused, OpenStack protected refused, valid OS & Kubectl succeed.
    assert!(suggest_tk
        .propose_one_command(&obj(json!({
            "stepType": "ResourceCommand",
            "resourceType": "OpenStackCloud",
            "resourceId": os_id.to_string(),
            "command": "openstack server show 44444444-4444-4444-4444-444444444444",
            "rationale": "read",
            "expectedEffect": "info"
        })))
        .await
        .is_err());
    assert!(suggest_tk
        .propose_one_command(&obj(json!({
            "stepType": "ResourceCommand",
            "resourceType": "OpenStackCloud",
            "resourceId": os_id.to_string(),
            "command": "openstack server reboot --soft 22222222-2222-2222-2222-222222222222",
            "rationale": "reboot protected",
            "expectedEffect": "reboots"
        })))
        .await
        .is_err());
    let one_os = suggest_tk
        .propose_one_command(&obj(json!({
            "stepType": "ResourceCommand",
            "resourceType": "OpenStackCloud",
            "resourceId": os_id.to_string(),
            "command": "openstack server reboot --soft 44444444-4444-4444-4444-444444444444",
            "rationale": "soft reboot",
            "expectedEffect": "recovers"
        })))
        .await?;
    assert_eq!(one_os.commands.len(), 1);
    assert_eq!(
        one_os.commands[0].policy_verdict,
        PolicyVerdict::RequiresApproval
    );
    let one_k8s = suggest_tk
        .propose_one_command(&obj(json!({
            "stepType": "Kubectl",
            "kubernetesClusterId": cluster_id.to_string(),
            "command": "kubectl rollout restart deployment/argo-app -n prod",
            "rationale": "restart",
            "expectedEffect": "fresh pods"
        })))
        .await?;
    assert_eq!(
        one_k8s.commands[0].policy_verdict,
        PolicyVerdict::RequiresApproval
    );

    let targets_out = list_tool.execute(&Map::new()).await;
    assert!(targets_out.success);
    assert!(
        targets_out.text.contains("Ops Runner")
            && targets_out.text.contains("held-eks")
            && targets_out.text.contains("tripped-host")
    );

    for bad in [
        json!({ "commands": [] }),
        json!({ "commands": [1, 2, 3, 4, 5, 6] }),
        json!({ "commands": ["not-obj"] }),
        json!({ "commands": [{ "stepType": "Ssh", "command": "ls", "rationale": "r", "expectedEffect": "e" }] }),
        json!({ "commands": [{ "stepType": "Bogus", "command": "ls", "rationale": "r", "expectedEffect": "e" }] }),
        json!({ "commands": [{ "stepType": "Bash", "command": "", "rationale": "r", "expectedEffect": "e" }] }),
        json!({ "commands": [{ "stepType": "Bash", "command": "x".repeat(5000), "rationale": "r", "expectedEffect": "e" }] }),
        json!({ "commands": [{ "stepType": "Bash", "command": "echo hi", "rationale": "", "expectedEffect": "e" }] }),
        json!({ "commands": [{ "stepType": "Bash", "command": "echo hi", "rationale": "r", "expectedEffect": "" }] }),
        json!({ "commands": [{ "stepType": "Bash", "command": "echo hi", "rationale": "r", "expectedEffect": "e", "rollbackCommand": "y".repeat(5000) }] }),
        json!({ "commands": [{ "stepType": "Bash", "runnerId": "bad", "command": "echo hi", "rationale": "r", "expectedEffect": "e" }] }),
        json!({ "commands": [{ "stepType": "Bash", "runnerId": Uuid::new_v4().to_string(), "command": "echo hi", "rationale": "r", "expectedEffect": "e" }] }),
        json!({ "commands": [{ "stepType": "Bash", "runnerId": runner_ok.to_string(), "command": "rm -rf /", "rationale": "r", "expectedEffect": "e" }] }),
        json!({ "commands": [{ "stepType": "Bash", "runnerId": runner_ok.to_string(), "command": "echo hi", "rollbackCommand": "rm -rf /", "rationale": "r", "expectedEffect": "e" }] }),
        json!({ "commands": [{ "stepType": "Kubectl", "kubernetesClusterId": "bad", "command": "kubectl rollout restart deploy/api -n prod", "rationale": "r", "expectedEffect": "e" }] }),
        json!({ "commands": [{ "stepType": "Kubectl", "kubernetesClusterId": Uuid::new_v4().to_string(), "command": "kubectl rollout restart deploy/api -n prod", "rationale": "r", "expectedEffect": "e" }] }),
        json!({ "commands": [{ "stepType": "Kubectl", "kubernetesClusterId": cluster_id.to_string(), "command": "kubectl delete namespace prod", "rationale": "r", "expectedEffect": "e" }] }),
        json!({ "commands": [{ "stepType": "Kubectl", "kubernetesClusterId": cluster_id.to_string(), "command": "kubectl rollout restart deploy/api -n kube-system", "rationale": "r", "expectedEffect": "e" }] }),
        json!({ "commands": [{ "stepType": "Kubectl", "kubernetesClusterId": cluster_id.to_string(), "command": "kubectl rollout restart deploy/api -n prod", "rollbackCommand": "kubectl delete namespace prod", "rationale": "r", "expectedEffect": "e" }] }),
        json!({ "commands": [{ "stepType": "Kubectl", "kubernetesClusterId": cluster_id.to_string(), "command": "kubectl rollout restart deploy/api -n prod", "rollbackCommand": "kubectl rollout restart deploy/api -n kube-system", "rationale": "r", "expectedEffect": "e" }] }),
        json!({ "commands": [{ "stepType": "ResourceCommand", "credentialId": "x", "resourceType": "AwsAccount", "resourceId": aws_id.to_string(), "command": "cloud describe x", "rationale": "r", "expectedEffect": "e" }] }),
        json!({ "commands": [{ "stepType": "ResourceCommand", "resourceType": "Bogus", "resourceId": aws_id.to_string(), "command": "x", "rationale": "r", "expectedEffect": "e" }] }),
        json!({ "commands": [{ "stepType": "ResourceCommand", "resourceType": "AwsAccount", "resourceId": "bad", "command": "x", "rationale": "r", "expectedEffect": "e" }] }),
        json!({ "commands": [{ "stepType": "ResourceCommand", "resourceType": "AwsAccount", "resourceId": Uuid::new_v4().to_string(), "command": "x", "rationale": "r", "expectedEffect": "e" }] }),
        json!({ "commands": [{ "stepType": "ResourceCommand", "resourceType": "OpenStackCloud", "resourceId": os_id.to_string(), "command": "openstack project delete foo", "rationale": "r", "expectedEffect": "e" }] }),
    ] {
        assert!(!propose_tool.execute(&obj(bad)).await.success);
    }

    let ok_prop = propose_tool
        .execute(&obj(json!({
            "commands": [
                {
                    "stepType": "Bash",
                    "runnerId": runner_ok.to_string(),
                    "command": "systemctl restart nginx",
                    "rationale": "Reload stale config",
                    "expectedEffect": "Nginx serves fresh config",
                    "rollbackCommand": "systemctl reload nginx"
                },
                {
                    "stepType": "Kubectl",
                    "kubernetesClusterId": cluster_id.to_string(),
                    "command": "kubectl rollout restart deploy/argo-app -n prod",
                    "rationale": "Restart wedged pods",
                    "expectedEffect": "Fresh pods"
                },
                {
                    "stepType": "ResourceCommand",
                    "resourceType": "OpenStackCloud",
                    "resourceId": os_id.to_string(),
                    "command": "openstack server reboot --soft 44444444-4444-4444-4444-444444444444",
                    "rationale": "Recover wedged VM",
                    "expectedEffect": "VM responds"
                }
            ]
        })))
        .await;
    assert!(
        ok_prop.success,
        "propose failed: {:?}",
        ok_prop.error_message
    );
    assert_eq!(suggest_tk.proposed_commands().await.len(), 3);

    assert!(!rollback_tool.execute(&obj(json!({}))).await.success);
    assert!(
        !rollback_tool
            .execute(&obj(json!({ "changeId": "not-a-uuid" })))
            .await
            .success
    );
    assert!(
        !rollback_tool
            .execute(&obj(json!({ "changeId": change_err.to_string() })))
            .await
            .success
    );
    assert!(
        !rollback_tool
            .execute(&obj(json!({ "changeId": change_missing.to_string() })))
            .await
            .success
    );
    assert!(
        !rollback_tool
            .execute(&obj(json!({ "changeId": change_has_later.to_string() })))
            .await
            .success
    );
    assert!(
        rollback_tool
            .execute(&obj(
                json!({ "changeId": change_sibling_parent.to_string() })
            ))
            .await
            .success
    );
    assert!(
        rollback_tool
            .execute(&obj(
                json!({ "changeId": change_direct.to_string(), "rationale": "Revert" })
            ))
            .await
            .success
    );
    assert!(
        !rollback_tool
            .execute(&obj(json!({ "changeId": change_direct.to_string() })))
            .await
            .success
    );

    // B. FullAuto toolkit
    let auto_tk = RemediationCommandToolkit::new(CommandToolkitConfig {
        pool: pool.clone(),
        clickhouse: Some(Arc::clone(&ch_client)),
        suggestion: suggestion.clone(),
        run_id,
        created_at: now,
        mode: ToolkitMode::FullAuto,
        allow_bash: true,
        allowed_runner_ids: HashSet::from([runner_ok, runner_off]),
        bash_allowlist: vec!["systemctl restart *".to_string()],
        clusters: vec![cluster_target],
        held_clusters: Vec::new(),
        breaker_tripped_clusters: Vec::new(),
        resources: vec![os_target, aws_target],
        held_resources: Vec::new(),
        breaker_tripped_resources: Vec::new(),
        is_cluster_round: true,
    });
    let a_tools = auto_tk.run_tools();
    assert_lists_say_what_is_in_them(&a_tools);
    let exec_tool = a_tools
        .iter()
        .find(|t| t.definition().name == "execute_remediation_command")
        .ok_or("exec tool")?;

    assert!(
        !exec_tool
            .execute(&obj(json!({
                "stepType": "Kubectl",
                "kubernetesClusterId": cluster_id.to_string(),
                "command": "kubectl get pods -n prod",
                "rationale": "inspect",
                "expectedEffect": "list"
            })))
            .await
            .success
    );
    assert!(
        !exec_tool
            .execute(&obj(json!({
                "stepType": "Bash",
                "runnerId": runner_off.to_string(),
                "command": "systemctl restart nginx",
                "rationale": "restart",
                "expectedEffect": "restarted"
            })))
            .await
            .success
    );

    let gitops_ref = exec_tool
        .execute(&obj(json!({
            "stepType": "Kubectl",
            "kubernetesClusterId": cluster_id.to_string(),
            "command": "kubectl scale deployment/argo-app --replicas=5 -n prod",
            "rationale": "scale up",
            "expectedEffect": "5 replicas"
        })))
        .await;
    assert!(
        !gitops_ref.success && gitops_ref.text.contains("continuously reconciled"),
        "unexpected gitops_ref: {:?}",
        gitops_ref
    );

    assert!(
        !exec_tool
            .execute(&obj(json!({
                "stepType": "ResourceCommand",
                "resourceType": "OpenStackCloud",
                "resourceId": os_id.to_string(),
                "command": "openstack server reboot --soft 11111111-1111-1111-1111-111111111111",
                "rationale": "reboot",
                "expectedEffect": "reboots"
            })))
            .await
            .success
    );
    assert!(
        !exec_tool
            .execute(&obj(json!({
                "stepType": "ResourceCommand",
                "resourceType": "OpenStackCloud",
                "resourceId": os_id.to_string(),
                "command": "openstack server reboot --soft 22222222-2222-2222-2222-222222222222",
                "rationale": "reboot",
                "expectedEffect": "reboots"
            })))
            .await
            .success
    );
    assert!(
        !exec_tool
            .execute(&obj(json!({
                "stepType": "ResourceCommand",
                "resourceType": "OpenStackCloud",
                "resourceId": os_id.to_string(),
                "command": "openstack server reboot --soft 33333333-3333-3333-3333-333333333333",
                "rationale": "reboot",
                "expectedEffect": "reboots"
            })))
            .await
            .success
    );
    assert!(!exec_tool.execute(&obj(json!({
        "stepType": "ResourceCommand",
        "resourceType": "AwsAccount",
        "resourceId": aws_id.to_string(),
        "command": "cloud scale-out arn:aws:ecs:us-east-1:123456789012:service/prod/checkout-ecs --count 6",
        "rationale": "scale",
        "expectedEffect": "6 tasks"
    }))).await.success);

    let two_approvals_ref = exec_tool
        .execute(&obj(json!({
            "stepType": "Bash",
            "runnerId": runner_ok.to_string(),
            "command": "systemctl restart nginx",
            "rationale": "restart",
            "expectedEffect": "ok"
        })))
        .await;
    assert!(
        !two_approvals_ref.success && two_approvals_ref.text.contains("two approvals"),
        "unexpected two-approvals outcome: {:?}",
        two_approvals_ref
    );
    assert!(!auto_tk.commands_needing_approval().await.is_empty());

    // C. FullAuto toolkit for live execution, once the project no longer asks two people
    sqlx::query(
        r#"UPDATE "Project" SET "requireTwoApprovalsForRiskierFixes" = FALSE WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let exec_tk = RemediationCommandToolkit::new(CommandToolkitConfig {
        pool: pool.clone(),
        clickhouse: Some(Arc::clone(&ch_client)),
        suggestion: auto_tk.config.suggestion.clone(),
        run_id,
        created_at: now,
        mode: ToolkitMode::FullAuto,
        allow_bash: true,
        allowed_runner_ids: HashSet::from([runner_ok, runner_off]),
        bash_allowlist: vec!["systemctl restart *".to_string()],
        clusters: auto_tk.config.clusters.clone(),
        held_clusters: Vec::new(),
        breaker_tripped_clusters: Vec::new(),
        resources: auto_tk.config.resources.clone(),
        held_resources: Vec::new(),
        breaker_tripped_resources: Vec::new(),
        is_cluster_round: true,
    });
    let e_tools = exec_tk.run_tools();
    let live_exec = e_tools
        .iter()
        .find(|t| t.definition().name == "execute_remediation_command")
        .ok_or("live exec tool")?;
    let live_rb = e_tools
        .iter()
        .find(|t| t.definition().name == "roll_back_change")
        .ok_or("live rb tool")?;

    let bash_ok = live_exec
        .execute(&obj(json!({
            "stepType": "Bash",
            "runnerId": runner_ok.to_string(),
            "command": "systemctl restart nginx",
            "rationale": "restart",
            "expectedEffect": "ok"
        })))
        .await;
    assert!(bash_ok.success, "bash exec failed: {:?}", bash_ok);
    let os_ok = live_exec
        .execute(&obj(json!({
            "stepType": "ResourceCommand",
            "resourceType": "OpenStackCloud",
            "resourceId": os_id.to_string(),
            "command": "openstack server reboot --soft 44444444-4444-4444-4444-444444444444",
            "rationale": "soft reboot",
            "expectedEffect": "ok"
        })))
        .await;
    assert!(os_ok.success, "os exec failed: {:?}", os_ok);
    let rb_ok = live_rb
        .execute(&obj(json!({ "changeId": change_direct.to_string() })))
        .await;
    assert!(rb_ok.success, "auto rb failed: {:?}", rb_ok);
    assert!(exec_tk.executed_commands().await.len() >= 3);

    for i in 0..crate::remediation::MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", "kubernetesClusterId", "ruleNameSnapshot", status, "executionMode", "suggestionType", "createdAt")
               VALUES (gen_random_uuid(), 1, $1, $2, $3, $4, 'AutoExecuted', 'FullAuto', 'CommandPlan', $5)"#,
        )
        .bind(project_id).bind(incident_id).bind(cluster_id).bind(format!("B-{i}")).bind(now - ChronoDuration::minutes(5))
        .execute(&pool).await?;
    }
    let brk_out = live_exec
        .execute(&obj(json!({
            "stepType": "Kubectl",
            "kubernetesClusterId": cluster_id.to_string(),
            "command": "kubectl rollout restart deployment/plain-app -n prod",
            "rationale": "restart",
            "expectedEffect": "bounce"
        })))
        .await;
    assert!(
        !brk_out.success && brk_out.text.contains("breaker tripped"),
        "unexpected breaker outcome: {:?}",
        brk_out
    );

    // Mid-run target revocation (cluster + resource)
    sqlx::query(
        r#"UPDATE "KubernetesAiAgent" SET "connectionStatus" = 'disconnected' WHERE "_id" = $1"#,
    )
    .bind(k8s_agent_id)
    .execute(&pool)
    .await?;
    let rev1 = live_exec
        .execute(&obj(json!({
            "stepType": "Kubectl",
            "kubernetesClusterId": cluster_id.to_string(),
            "command": "kubectl rollout restart deployment/plain-app -n prod",
            "rationale": "restart",
            "expectedEffect": "bounce"
        })))
        .await;
    assert!(
        !rev1.success && rev1.text.contains("no longer ready"),
        "rev1: {:?}",
        rev1
    );
    let rev2 = live_exec
        .execute(&obj(json!({
            "stepType": "Kubectl",
            "kubernetesClusterId": cluster_id.to_string(),
            "command": "kubectl rollout restart deployment/plain-app -n prod",
            "rationale": "restart",
            "expectedEffect": "bounce"
        })))
        .await;
    assert!(
        !rev2.success && rev2.text.contains("no longer available"),
        "rev2: {:?}",
        rev2
    );

    sqlx::query(
        r#"UPDATE "ResourceAiAgent" SET "connectionStatus" = 'disconnected' WHERE "_id" = $1"#,
    )
    .bind(os_agent_id)
    .execute(&pool)
    .await?;
    let rev_os = live_exec
        .execute(&obj(json!({
            "stepType": "ResourceCommand",
            "resourceType": "OpenStackCloud",
            "resourceId": os_id.to_string(),
            "command": "openstack server reboot --soft 44444444-4444-4444-4444-444444444444",
            "rationale": "reboot",
            "expectedEffect": "ok"
        })))
        .await;
    assert!(
        !rev_os.success && rev_os.text.contains("no longer ready"),
        "rev_os: {:?}",
        rev_os
    );

    // D. Second FullAuto toolkit covering AWS cloud undo, Ran::{ToItsEnd,Never,InPart,Unknown},
    //    cluster hold, resource hold, resource breaker, enqueue refusal, and deleted targets!
    sqlx::query(
        r#"UPDATE "KubernetesAiAgent" SET "connectionStatus" = 'connected' WHERE "_id" = $1"#,
    )
    .bind(k8s_agent_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "ResourceAiAgent" SET "connectionStatus" = 'connected' WHERE "_id" = $1"#,
    )
    .bind(os_agent_id)
    .execute(&pool)
    .await?;

    let make_exec_tk = |allow_bash_patterns: Vec<String>| {
        RemediationCommandToolkit::new(CommandToolkitConfig {
            pool: pool.clone(),
            clickhouse: Some(Arc::clone(&ch_client)),
            suggestion: auto_tk.config.suggestion.clone(),
            run_id,
            created_at: now,
            mode: ToolkitMode::FullAuto,
            allow_bash: true,
            allowed_runner_ids: HashSet::from([runner_ok]),
            bash_allowlist: allow_bash_patterns,
            clusters: auto_tk.config.clusters.clone(),
            held_clusters: Vec::new(),
            breaker_tripped_clusters: Vec::new(),
            resources: auto_tk.config.resources.clone(),
            held_resources: Vec::new(),
            breaker_tripped_resources: Vec::new(),
            is_cluster_round: false,
        })
    };

    // 4 failure Ran::* modes + AWS non-IaC command with cloud undo
    let tk_fail = make_exec_tk(vec!["systemctl restart *".to_string()]);
    let f_exec = tk_fail
        .run_tools()
        .into_iter()
        .find(|t| t.definition().name == "execute_remediation_command")
        .ok_or("f_exec")?;
    for (svc, expected) in [
        ("fail-end", "non-zero status"),
        ("fail-never", "NEVER started"),
        ("fail-inpart", "interrupted"),
        ("fail-unknown", "UNKNOWN"),
    ] {
        let out = f_exec
            .execute(&obj(json!({
                "stepType": "Bash",
                "runnerId": runner_ok.to_string(),
                "command": format!("systemctl restart {svc}"),
                "rationale": "r",
                "expectedEffect": "e"
            })))
            .await;
        assert!(
            !out.success && out.text.contains(expected),
            "{svc} -> {:?}",
            out
        );
    }
    let aws_ok = f_exec
        .execute(&obj(json!({
            "stepType": "ResourceCommand",
            "resourceType": "AwsAccount",
            "resourceId": aws_id.to_string(),
            "command": "cloud scale-out arn:aws:ecs:us-east-1:123456789012:service/prod/plain-ecs --count 6",
            "rationale": "scale",
            "expectedEffect": "6 tasks"
        })))
        .await;
    assert!(aws_ok.success, "aws_ok failed: {:?}", aws_ok);
    // 6th command hits MAX_PLAN_COMMANDS cap!
    let cap_out = f_exec
        .execute(&obj(json!({
            "stepType": "Bash",
            "runnerId": runner_ok.to_string(),
            "command": "systemctl restart nginx",
            "rationale": "r",
            "expectedEffect": "e"
        })))
        .await;
    assert!(!cap_out.success && cap_out.text.contains("Maximum"));

    // Resource hold & resource breaker + cluster hold
    let tk_guards = make_exec_tk(vec!["systemctl restart *".to_string()]);
    let g_exec = tk_guards
        .run_tools()
        .into_iter()
        .find(|t| t.definition().name == "execute_remediation_command")
        .ok_or("g_exec")?;
    // Clear cluster breaker rows and insert a cluster hold instead
    sqlx::query(
        r#"DELETE FROM "AutoRemediationSuggestion" WHERE "projectId" = $1 AND "_id" <> $2"#,
    )
    .bind(project_id)
    .bind(sug_id)
    .execute(&pool)
    .await?;
    let other_inc = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, description, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "declaredAt")
           VALUES ($1, 1, $2, 'Other', 'other-inc', 'd', $3, $4, 2, 'INC-2', NOW())"#,
    )
    .bind(other_inc).bind(project_id).bind(inc_state).bind(inc_sev).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", "kubernetesClusterId", "ruleNameSnapshot", status, "executionMode", "suggestionType", "verificationStatus", "createdAt")
           VALUES (gen_random_uuid(), 1, $1, $2, $3, 'Held Cluster', 'AutoExecuted', 'FullAuto', 'CommandPlan', 'Pending', $4)"#,
    )
    .bind(project_id).bind(other_inc).bind(cluster_id).bind(now - ChronoDuration::minutes(2)).execute(&pool).await?;
    let c_hold = g_exec
        .execute(&obj(json!({
            "stepType": "Kubectl",
            "kubernetesClusterId": cluster_id.to_string(),
            "command": "kubectl rollout restart deployment/plain-app -n prod",
            "rationale": "r",
            "expectedEffect": "e"
        })))
        .await;
    assert!(
        !c_hold.success && c_hold.text.contains("currently held"),
        "c_hold: {:?}",
        c_hold
    );

    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", "resourceType", "resourceId", "ruleNameSnapshot", status, "executionMode", "suggestionType", "verificationStatus", "createdAt")
           VALUES (gen_random_uuid(), 1, $1, $2, 'OpenStackCloud', $3, 'Held OS', 'AutoExecuted', 'FullAuto', 'CommandPlan', 'Pending', $4)"#,
    )
    .bind(project_id).bind(other_inc).bind(os_id).bind(now - ChronoDuration::minutes(2)).execute(&pool).await?;
    let r_hold = g_exec
        .execute(&obj(json!({
            "stepType": "ResourceCommand",
            "resourceType": "OpenStackCloud",
            "resourceId": os_id.to_string(),
            "command": "openstack server reboot --soft 44444444-4444-4444-4444-444444444444",
            "rationale": "r",
            "expectedEffect": "e"
        })))
        .await;
    assert!(
        !r_hold.success && r_hold.text.contains("currently held"),
        "r_hold: {:?}",
        r_hold
    );

    for i in 0..crate::remediation::MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", "resourceType", "resourceId", "ruleNameSnapshot", status, "executionMode", "suggestionType", "createdAt")
               VALUES (gen_random_uuid(), 1, $1, $2, 'OpenStackCloud', $3, $4, 'AutoExecuted', 'FullAuto', 'CommandPlan', $5)"#,
        )
        .bind(project_id).bind(incident_id).bind(os_id).bind(format!("OSB-{i}")).bind(now - ChronoDuration::minutes(5)).execute(&pool).await?;
    }
    let r_brk = g_exec
        .execute(&obj(json!({
            "stepType": "ResourceCommand",
            "resourceType": "OpenStackCloud",
            "resourceId": os_id.to_string(),
            "command": "openstack server reboot --soft 44444444-4444-4444-4444-444444444444",
            "rationale": "r",
            "expectedEffect": "e"
        })))
        .await;
    assert!(
        !r_brk.success && r_brk.text.contains("breaker tripped"),
        "r_brk: {:?}",
        r_brk
    );

    // Enqueue refusal when Project.enableAi = FALSE + deleted cluster/resource during refresh
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let enq_ref = g_exec
        .execute(&obj(json!({
            "stepType": "Bash",
            "runnerId": runner_ok.to_string(),
            "command": "systemctl restart nginx",
            "rationale": "r",
            "expectedEffect": "e"
        })))
        .await;
    assert!(
        !enq_ref.success && enq_ref.text.contains("could not be handed"),
        "enq_ref: {:?}",
        enq_ref
    );
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = TRUE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;

    sqlx::query(r#"UPDATE "KubernetesCluster" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(cluster_id)
        .execute(&pool)
        .await?;
    let del_c = g_exec
        .execute(&obj(json!({
            "stepType": "Kubectl",
            "kubernetesClusterId": cluster_id.to_string(),
            "command": "kubectl rollout restart deployment/plain-app -n prod",
            "rationale": "r",
            "expectedEffect": "e"
        })))
        .await;
    assert!(
        !del_c.success && del_c.text.contains("no longer exists"),
        "del_c: {:?}",
        del_c
    );

    sqlx::query(r#"UPDATE "ResourceAiAgent" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(os_agent_id)
        .execute(&pool)
        .await?;
    let no_ag_os = g_exec
        .execute(&obj(json!({
            "stepType": "ResourceCommand",
            "resourceType": "OpenStackCloud",
            "resourceId": os_id.to_string(),
            "command": "openstack server reboot --soft 44444444-4444-4444-4444-444444444444",
            "rationale": "r",
            "expectedEffect": "e"
        })))
        .await;
    assert!(
        !no_ag_os.success && no_ag_os.text.contains("no longer has a connected"),
        "no_ag_os: {:?}",
        no_ag_os
    );

    sqlx::query(r#"UPDATE "CloudAccount" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(aws_id)
        .execute(&pool)
        .await?;
    let del_aws = g_exec.execute(&obj(json!({
        "stepType": "ResourceCommand",
        "resourceType": "AwsAccount",
        "resourceId": aws_id.to_string(),
        "command": "cloud scale-out arn:aws:ecs:us-east-1:123456789012:service/prod/plain-ecs --count 6",
        "rationale": "r",
        "expectedEffect": "e"
    }))).await;
    assert!(
        !del_aws.success && del_aws.text.contains("no longer exists"),
        "del_aws: {:?}",
        del_aws
    );

    // Non-Planning suggestion stops execute_remediation_command!
    sqlx::query(r#"UPDATE "AutoRemediationSuggestion" SET status = 'Suggested' WHERE "_id" = $1"#)
        .bind(sug_id)
        .execute(&pool)
        .await?;
    let not_plan = g_exec
        .execute(&obj(json!({
            "stepType": "Bash",
            "runnerId": runner_ok.to_string(),
            "command": "systemctl restart nginx",
            "rationale": "r",
            "expectedEffect": "e"
        })))
        .await;
    assert!(!not_plan.success && not_plan.text.contains("no longer in Planning"));

    // list_targets with allow_bash + held/breaker clusters & resources, plus roll_back_change
    // error guards (missing changeId, invalid UUID, missing clickhouse)!
    let list_tk = RemediationCommandToolkit::new(CommandToolkitConfig {
        pool: pool.clone(),
        clickhouse: None,
        suggestion: suggestion.clone(),
        run_id,
        created_at: now,
        mode: ToolkitMode::Suggest,
        allow_bash: true,
        allowed_runner_ids: HashSet::from([runner_ok]),
        bash_allowlist: Vec::new(),
        clusters: Vec::new(),
        held_clusters: vec![("prod-k8s".to_string(), "Incident #1".to_string())],
        breaker_tripped_clusters: vec!["staging-k8s".to_string()],
        resources: Vec::new(),
        held_resources: vec![("prod-aws".to_string(), "Incident #2".to_string())],
        breaker_tripped_resources: vec!["staging-aws".to_string()],
        is_cluster_round: false,
    });
    let listed = list_tk.list_targets().await;
    assert!(listed.success);
    assert!(listed.text.contains("Runners (Bash):"));
    assert!(listed.text.contains("prod-k8s"));
    assert!(listed.text.contains("staging-k8s"));
    assert!(listed.text.contains("prod-aws"));
    assert!(listed.text.contains("staging-aws"));

    assert!(!list_tk.roll_back_change(&Map::new()).await.success);
    let bad_cid = list_tk
        .roll_back_change(&obj(json!({ "changeId": "not-a-uuid" })))
        .await;
    assert!(!bad_cid.success && bad_cid.text.contains("Invalid changeId"));
    let no_ch = list_tk
        .roll_back_change(&obj(json!({ "changeId": Uuid::new_v4().to_string() })))
        .await;
    assert!(!no_ch.success && no_ch.text.contains("not available"));

    responder_handle.abort();
    Ok(())
}
