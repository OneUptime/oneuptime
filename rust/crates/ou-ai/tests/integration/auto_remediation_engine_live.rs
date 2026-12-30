//! Live PostgreSQL behavioral tests for `#16197` (`AI-P2-4`):
//! - `auto_remediation/target_access.rs` (all cluster & resource readiness gap codes,
//!   legacy Runner fallback, direct & monitor-step subject linking, cloud account mapping,
//!   archived exclusion)
//! - `auto_remediation/chat_message.rs` (`refresh_kept_messages` across Waiting, FirstApproved,
//!   Approved 1/2-approver, and Dismissed states).

use chrono::Utc;
use ou_ai::auto_remediation::chat_message::refresh_kept_messages;
use ou_ai::auto_remediation::resource_type::AiResourceType;
use ou_ai::auto_remediation::suggestion::Subject;
use ou_ai::auto_remediation::target_access::{
    get_cluster_statuses_for_subject, get_clusters_for_subject, get_project_gates,
    get_resource_statuses_for_subject, get_resources_for_subject, get_status_for_cluster,
    get_status_for_resource, AiAccessGap, ProjectAiGates, TargetRemediationMode,
};
use ou_db_pg::testing::RecordedChannels;
use ou_model_hooks::resource_ai_access::{cluster_steps, readiness};
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// What keeps OneUptime AI from fixing, by its codes.
fn missing_for_fixes(gaps: &[AiAccessGap]) -> Vec<&'static str> {
    let blocking = gaps.iter().filter(|gap| gap.blocks_remediation());
    blocking.map(|gap| gap.code).collect()
}

async fn seed_incident_and_alert(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<(Uuid, Uuid), sqlx::Error> {
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let alert_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", color)
           VALUES ($1, 1, $2, 'Open', 'open', 1, TRUE, FALSE, FALSE, '#ff0000')"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, "order", color)
           VALUES ($1, 1, $2, 'Sev1', 'sev1', 1, '#ff0000')"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, description, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "declaredAt")
           VALUES ($1, 1, $2, 'Checkout Crash', 'checkout-crash', '5xx spike', $3, $4, 1, 'INC-1', NOW())"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", version, "projectId", name, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", color)
           VALUES ($1, 1, $2, 'Triggered', 1, TRUE, FALSE, FALSE, '#ff0000')"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", version, "projectId", name, slug, "order", color)
           VALUES ($1, 1, $2, 'Critical', 'critical', 1, '#ff0000')"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", version, "projectId", title, description, "currentAlertStateId", "alertSeverityId", "alertNumber", "alertNumberWithPrefix")
           VALUES ($1, 1, $2, 'High CPU', 'CPU > 95%', $3, $4, 1, 'ALT-1')"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .execute(pool)
    .await?;

    Ok((inc_id, alert_id))
}

/// What keeps OneUptime AI from a cluster of an incident comes with what a person does about it,
/// in the words of the cluster's AI agent page (#20485).
#[tokio::test]
async fn what_an_incidents_clusters_lack_comes_with_the_steps_of_their_page_live_pg() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let [project, runner, alone, silent, told, old] = std::array::from_fn(|_| Uuid::new_v4());
    // `alone` has no agent, that of `silent` is offline and that of `told` was given its
    // settings where it is installed; `old` has the Runner of an older chart.
    sqlx::raw_sql(AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", version, name, slug, "enableAi")
           VALUES ('{project}', 1, 'Shop', 'shop-{project}', FALSE);
           INSERT INTO "Runner" ("_id", version, "projectId", name, slug, key, "connectionStatus", "lastAlive", "canRunAiCommands", "hostInfo")
           VALUES ('{runner}', 1, '{project}', 'kubernetes-agent/old', 'old', '{runner}', 'disconnected', now(), FALSE,
                   '{{"kubernetes": {{"inCluster": true, "clusterIdentifier": "old", "allowWrites": false}}}}');
           INSERT INTO "KubernetesCluster" ("_id", version, "projectId", name, slug, "clusterIdentifier", "aiRemediationMode", "isAiInvestigationEnabled", "aiAccessRunnerId")
           VALUES ('{alone}', 1, '{project}', 'alone', 'alone', 'alone', 'Disabled', FALSE, NULL),
                  ('{silent}', 1, '{project}', 'silent', 'silent', 'silent', 'Automatic', TRUE, NULL),
                  ('{told}', 1, '{project}', 'told', 'told', 'told', 'Disabled', FALSE, NULL),
                  ('{old}', 1, '{project}', 'old', 'old', 'old', 'Automatic', TRUE, '{runner}');
           INSERT INTO "KubernetesAiAgent" (version, "projectId", "kubernetesClusterId", "connectionStatus", "lastAliveAt", posture)
           VALUES (1, '{project}', '{silent}', 'disconnected', now(),
                   '{{"inCluster": true, "allowWrites": false, "podNamespace": "monitoring"}}'),
                  (1, '{project}', '{told}', 'connected', now(),
                   '{{"inCluster": true, "allowWrites": true, "aiSettings": {{"isConfigured": true}}}}');"#
    )))
    .execute(&pool)
    .await?;
    let (incident, _) = seed_incident_and_alert(&pool, project).await?;
    sqlx::query(
        r#"INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId")
           SELECT $1, "_id" FROM "KubernetesCluster""#,
    )
    .bind(incident)
    .execute(&pool)
    .await?;

    let version = cluster_steps::running_version();
    let not_connected = cluster_steps::install_the_agent(version);
    let offline = cluster_steps::check_the_agent(Some("monitoring"));
    let expected = [
        (
            alone,
            vec![
                ("ai_agent_not_connected", not_connected),
                (
                    "investigation_disabled",
                    cluster_steps::turn_on_investigation(false),
                ),
                ("remediation_disabled", cluster_steps::turn_on_fixes(false)),
            ],
        ),
        (
            silent,
            vec![
                ("ai_agent_offline", offline),
                (
                    "remediation_write_access_missing",
                    cluster_steps::let_the_agent_make_changes(),
                ),
            ],
        ),
        (
            told,
            vec![
                (
                    "investigation_disabled",
                    cluster_steps::turn_on_investigation(true),
                ),
                ("remediation_disabled", cluster_steps::turn_on_fixes(true)),
            ],
        ),
        (
            old,
            vec![
                ("runner_offline", cluster_steps::replace_the_runner(version)),
                (
                    "runner_ai_commands_disabled",
                    cluster_steps::choose_the_runner_again(),
                ),
                (
                    "remediation_write_access_missing",
                    cluster_steps::let_the_runner_make_changes(),
                ),
            ],
        ),
    ];
    let statuses =
        get_cluster_statuses_for_subject(&pool, project, Subject::Incident(incident), None).await?;
    assert_eq!(statuses.len(), expected.len());
    for (cluster, mut steps) in expected {
        // The project lacks these on every one of them.
        steps.push(("project_ai_disabled", readiness::TURN_AI_ON.to_string()));
        steps.push((
            "llm_provider_missing",
            readiness::ADD_A_PROVIDER.to_string(),
        ));
        let mut its = statuses
            .iter()
            .filter(|status| status.cluster_id == cluster);
        let gaps = &its.next().ok_or("no status of a cluster")?.gaps;
        let told: Vec<_> = gaps
            .iter()
            .map(|gap| (gap.code, gap.next_step.clone()))
            .collect();
        assert_eq!(told, steps);
    }
    Ok(())
}

#[tokio::test]
async fn target_access_all_gap_codes_and_subject_linking_live_pg() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    // 1. Project gates: missing project, AI off & no provider, then enabled with provider
    let missing_gates = get_project_gates(&pool, Uuid::new_v4()).await?;
    assert!(!missing_gates.is_ai_enabled && !missing_gates.has_llm_provider);

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", version, name, slug, "enableAi", "enableAutomaticIncidentRemediation", "enableAutomaticAlertRemediation", "requireTwoApprovalsForRiskierFixes")
           VALUES ($1, 1, 'TargetAccess', $2, FALSE, TRUE, TRUE, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("ta-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let off_gates = get_project_gates(&pool, project_id).await?;
    assert!(!off_gates.is_ai_enabled && !off_gates.has_llm_provider);

    let (incident_id, alert_id) = seed_incident_and_alert(&pool, project_id).await?;
    let now = Utc::now();

    // 2. Clusters covering every single gap code + legacy Runner fallback + ready
    let c_missing = Uuid::new_v4();
    let c_offline = Uuid::new_v4();
    let c_readonly = Uuid::new_v4();
    let c_legacy = Uuid::new_v4();
    let c_archived = Uuid::new_v4();
    let legacy_runner_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", version, "projectId", name, slug, key, "connectionStatus", "lastAlive", "canRunAiCommands", "hostInfo")
           VALUES ($1, 1, $2, 'kubernetes-agent/c-legacy', $3, 'lr-1', 'connected', NOW(), TRUE,
                   '{"kubernetes":{"inCluster":true,"clusterIdentifier":"c-legacy","allowWrites":true}}')"#,
    )
    .bind(legacy_runner_id)
    .bind(project_id)
    .bind(format!("lr-{}", legacy_runner_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", version, "projectId", name, slug, "clusterIdentifier", "aiRemediationMode", "isAiInvestigationEnabled", "aiAccessRunnerId", "isArchived")
           VALUES
           ($1, 1, $6, '', 'c-miss', 'c-miss-id', 'Disabled', FALSE, NULL, FALSE),
           ($2, 1, $6, 'c-offline', 'c-offline', 'c-offline', 'Automatic', TRUE, NULL, FALSE),
           ($3, 1, $6, 'c-ro', 'c-ro', 'c-ro', 'RequireApproval', TRUE, NULL, FALSE),
           ($4, 1, $6, 'c-legacy', 'c-legacy', 'c-legacy', 'BypassApproval', TRUE, $7, FALSE),
           ($5, 1, $6, 'c-arch', 'c-arch', 'c-arch', 'Automatic', TRUE, $7, TRUE)"#,
    )
    .bind(c_missing)
    .bind(c_offline)
    .bind(c_readonly)
    .bind(c_legacy)
    .bind(c_archived)
    .bind(project_id)
    .bind(legacy_runner_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "KubernetesAiAgent" ("_id", version, "projectId", "kubernetesClusterId", "connectionStatus", "lastAliveAt", posture)
           VALUES
           (gen_random_uuid(), 1, $1, $2, 'disconnected', $4, '{"inCluster":true,"allowWrites":true}'::jsonb),
           (gen_random_uuid(), 1, $1, $3, 'connected', $4, '{"inCluster":true,"allowWrites":false,"writeNamespaces":["prod"],"podNamespace":"oneuptime","allowNodeOperations":true,"clusterIdentifier":"c-ro"}'::jsonb)"#,
    )
    .bind(project_id)
    .bind(c_offline)
    .bind(c_readonly)
    .bind(now)
    .execute(&pool)
    .await?;

    assert!(
        get_status_for_cluster(&pool, project_id, Uuid::new_v4(), None)
            .await?
            .is_none()
    );

    let st_miss = get_status_for_cluster(&pool, project_id, c_missing, Some(&off_gates))
        .await?
        .ok_or("missing cluster status")?;
    let miss_codes = missing_for_fixes(&st_miss.gaps);
    for code in [
        "ai_agent_not_connected",
        "remediation_disabled",
        "project_ai_disabled",
        "llm_provider_missing",
    ] {
        assert!(
            miss_codes.contains(&code),
            "expected {code} in {miss_codes:?}"
        );
    }
    assert!(st_miss
        .gaps
        .iter()
        .any(|g| g.code == "investigation_disabled"));
    assert!(!st_miss.remediation_gaps_summary().is_empty());

    // Enable AI + add LLM provider
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = TRUE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", version, "projectId", name, slug, "llmType", "isDefault", "isGlobalLlm", "costPerMillionTokensInUSDCents")
           VALUES (gen_random_uuid(), 1, $1, 'GPT', $2, 'OpenAI', TRUE, FALSE, 100)"#,
    )
    .bind(project_id)
    .bind(format!("llm-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let st_off = get_status_for_cluster(&pool, project_id, c_offline, None)
        .await?
        .ok_or("offline status")?;
    assert_eq!(missing_for_fixes(&st_off.gaps), ["ai_agent_offline"]);
    assert!(!st_off.is_remediation_ready);

    let st_ro = get_status_for_cluster(&pool, project_id, c_readonly, None)
        .await?
        .ok_or("ro status")?;
    assert_eq!(
        missing_for_fixes(&st_ro.gaps),
        ["remediation_write_access_missing"]
    );
    assert!(st_ro.is_investigation_ready && !st_ro.is_remediation_ready);

    let st_leg = get_status_for_cluster(&pool, project_id, c_legacy, None)
        .await?
        .ok_or("legacy status")?;
    assert!(
        st_leg.is_remediation_ready && st_leg.runner.as_ref().is_some_and(|r| r.is_legacy_runner)
    );
    assert_eq!(
        st_leg.remediation_mode,
        TargetRemediationMode::BypassApproval
    );
    assert!(st_leg.remediation_gaps_summary().contains("not ready"));
    // Its kubectl reaches the cluster it runs in: it is no way to another one bound to it.
    let st_arch = get_status_for_cluster(&pool, project_id, c_archived, None)
        .await?
        .ok_or("status of the other cluster")?;
    assert!(st_arch.runner.is_none());
    assert_eq!(missing_for_fixes(&st_arch.gaps), ["ai_agent_not_connected"]);

    // 3. get_clusters_for_subject: direct links (excluding archived) + monitorSteps fallback on Alert
    sqlx::query(
        r#"INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId")
           VALUES ($1, $2), ($1, $3)"#,
    )
    .bind(incident_id)
    .bind(c_legacy)
    .bind(c_archived)
    .execute(&pool)
    .await?;
    let inc_clusters =
        get_clusters_for_subject(&pool, project_id, Subject::Incident(incident_id)).await?;
    assert_eq!(inc_clusters, vec![c_legacy]);

    let mon_status = Uuid::new_v4();
    let mon_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", version, "projectId", name, slug, color, "isOperationalState", priority)
           VALUES ($1, 1, $2, 'Up', 'up', '#00ff00', TRUE, 1)"#,
    )
    .bind(mon_status)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", version, "projectId", name, slug, "monitorType", "currentMonitorStatusId", "monitorSteps")
           VALUES ($1, 1, $2, 'K8s Mon', 'k8s-mon', 'Kubernetes', $3,
                   '{"_type":"MonitorSteps","value":{"monitorStepsInstanceArray":[{"_type":"MonitorStep","value":{"kubernetesMonitor":{"clusterIdentifier":"c-legacy"}}}]}}'::jsonb)"#,
    )
    .bind(mon_id)
    .bind(project_id)
    .bind(mon_status)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "Alert" SET "monitorId" = $2 WHERE "_id" = $1"#)
        .bind(alert_id)
        .bind(mon_id)
        .execute(&pool)
        .await?;
    let alert_clusters =
        get_clusters_for_subject(&pool, project_id, Subject::Alert(alert_id)).await?;
    assert_eq!(alert_clusters, vec![c_legacy]);

    // 4. Resources covering every resource gap code + CloudAccount mapping + read-only IoTFleet
    let h_miss = Uuid::new_v4();
    let h_off = Uuid::new_v4();
    let h_unreach = Uuid::new_v4();
    let h_ready = Uuid::new_v4();
    let iot_id = Uuid::new_v4();
    let aws_id = Uuid::new_v4();
    let cr_id = Uuid::new_v4();

    for (hid, name, mode, inv) in [
        (h_miss, "h-miss", "Disabled", false),
        (h_off, "h-off", "Automatic", true),
        (h_unreach, "h-unreach", "RequireApproval", true),
        (h_ready, "h-ready", "Automatic", true),
    ] {
        sqlx::query(
            r#"INSERT INTO "Host" ("_id", version, "projectId", name, slug, "hostIdentifier", "aiRemediationMode", "isAiInvestigationEnabled")
               VALUES ($1, 1, $2, $3, $3, $3, $4, $5)"#,
        )
        .bind(hid)
        .bind(project_id)
        .bind(name)
        .bind(mode)
        .bind(inv)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "DatabaseServer" ("_id", version, "projectId", name, slug, "databaseIdentifier", "dbSystem")
           VALUES ($1, 1, $2, 'Orders DB', 'orders-db', 'orders-pg-1', 'postgresql')"#,
    )
    .bind(iot_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", version, "projectId", name, provider, "accountId", environment, "aiRemediationMode", "isAiInvestigationEnabled", "isAiLogReadEnabled")
           VALUES ($1, 1, $2, 'AWS Prod', 'aws', '111222333444', 'Production', 'Automatic', TRUE, TRUE)"#,
    )
    .bind(aws_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("_id", version, "projectId", name, slug, "resourceIdentifier", "providerResourceId", "cloudResourceKind", "cloudProvider", "cloudAccountId", "cloudRegion", "cloudResourceType", "cloudTags")
           VALUES ($1, 1, $2, 'orders-ecs', 'orders-ecs', 'arn:aws:ecs:us-east-1:111222333444:service/prod/orders', 'arn:aws:ecs:us-east-1:111222333444:service/prod/orders', 'resource', 'aws', '111222333444', 'us-east-1', 'ecs-service', '{"aws:cloudformation:stack-name":"orders-stack"}'::jsonb)"#,
    )
    .bind(cr_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent" ("_id", version, "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "lastAliveAt", posture)
           VALUES
           (gen_random_uuid(), 1, $1, 'Host', $2, 'h-off', 'disconnected', $5, '{"reachable":true,"allowWrites":true}'::jsonb),
           (gen_random_uuid(), 1, $1, 'Host', $3, 'h-unreach', 'connected', $5, '{"resourceType":"Host","resourceIdentifier":"h-unreach","reachable":false,"reachError":"dial tcp refused","allowWrites":false,"writesOffReason":"read-only mode"}'::jsonb),
           (gen_random_uuid(), 1, $1, 'Host', $4, 'h-ready', 'connected', $5, '{"resourceType":"Host","resourceIdentifier":"h-ready","reachable":true,"allowWrites":true,"writeTargets":["app-*"],"protectedTargets":["sshd"]}'::jsonb),
           (gen_random_uuid(), 1, $1, 'AwsAccount', $6, '111222333444', 'connected', $5, '{"resourceType":"AwsAccount","resourceIdentifier":"111222333444","reachable":true,"allowWrites":true}'::jsonb)"#,
    )
    .bind(project_id)
    .bind(h_off)
    .bind(h_unreach)
    .bind(h_ready)
    .bind(now)
    .bind(aws_id)
    .execute(&pool)
    .await?;

    assert!(get_status_for_resource(
        &pool,
        project_id,
        AiResourceType::Host,
        Uuid::new_v4(),
        None
    )
    .await?
    .is_none());

    let r_miss = get_status_for_resource(
        &pool,
        project_id,
        AiResourceType::Host,
        h_miss,
        Some(&off_gates),
    )
    .await?
    .ok_or("h_miss status")?;
    for code in [
        "ai_agent_not_connected",
        "remediation_disabled",
        "ai_disabled_for_project",
        "llm_provider_missing",
    ] {
        assert!(
            missing_for_fixes(&r_miss.gaps).contains(&code),
            "expected {code}"
        );
    }
    assert!(r_miss
        .gaps
        .iter()
        .any(|g| g.code == "investigation_disabled"));

    let r_off = get_status_for_resource(&pool, project_id, AiResourceType::Host, h_off, None)
        .await?
        .ok_or("h_off status")?;
    assert!(missing_for_fixes(&r_off.gaps).contains(&"ai_agent_offline"));

    let r_unreach =
        get_status_for_resource(&pool, project_id, AiResourceType::Host, h_unreach, None)
            .await?
            .ok_or("h_unreach status")?;
    assert_eq!(
        missing_for_fixes(&r_unreach.gaps),
        [
            "ai_agent_unreachable_resource",
            "remediation_write_access_missing"
        ]
    );

    let r_ready = get_status_for_resource(&pool, project_id, AiResourceType::Host, h_ready, None)
        .await?
        .ok_or("h_ready status")?;
    assert!(r_ready.is_remediation_ready && r_ready.is_investigation_ready);

    let r_aws =
        get_status_for_resource(&pool, project_id, AiResourceType::AwsAccount, aws_id, None)
            .await?
            .ok_or("aws status")?;
    assert!(r_aws.is_remediation_ready);
    let r_db = get_status_for_resource(
        &pool,
        project_id,
        AiResourceType::DatabaseServer,
        iot_id,
        None,
    )
    .await?
    .ok_or("db status")?;
    assert!(!r_db.is_remediation_ready);

    sqlx::query(r#"INSERT INTO "IncidentHost" ("incidentId", "hostId") VALUES ($1, $2)"#)
        .bind(incident_id)
        .bind(h_ready)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentCloudResource" ("incidentId", "cloudResourceId") VALUES ($1, $2)"#,
    )
    .bind(incident_id)
    .bind(cr_id)
    .execute(&pool)
    .await?;
    let inc_resources =
        get_resources_for_subject(&pool, project_id, Subject::Incident(incident_id)).await?;
    assert!(inc_resources
        .iter()
        .any(|r| r.resource_type == AiResourceType::Host && r.resource_id == h_ready));
    assert!(inc_resources
        .iter()
        .any(|r| r.resource_type == AiResourceType::AwsAccount && r.resource_id == aws_id));

    sqlx::query(r#"INSERT INTO "AlertHost" ("alertId", "hostId") VALUES ($1, $2)"#)
        .bind(alert_id)
        .bind(h_ready)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "AlertCloudResource" ("alertId", "cloudResourceId") VALUES ($1, $2)"#,
    )
    .bind(alert_id)
    .bind(cr_id)
    .execute(&pool)
    .await?;
    let alert_resources =
        get_resources_for_subject(&pool, project_id, Subject::Alert(alert_id)).await?;
    assert!(alert_resources.len() >= 2);

    let _ = ProjectAiGates {
        is_ai_enabled: true,
        has_llm_provider: true,
        automatic_incident_remediation: true,
        automatic_alert_remediation: true,
    };

    Ok(())
}

/// The account of a cloud resource that an incident or an alert is linked to is what OneUptime AI
/// reads and fixes. Its row names its cloud the way a connection's reads store it.
#[tokio::test]
async fn the_account_of_a_linked_resource_is_found_on_every_cloud() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Clouds', 'clouds') RETURNING "_id""#,
    )
    .fetch_one(&pool)
    .await?;
    let (incident_id, alert_id) = seed_incident_and_alert(&pool, project_id).await?;
    let mut accounts = Vec::new();
    for (kind, stored, account) in [
        (AiResourceType::AwsAccount, "aws", "123456789012"),
        (
            AiResourceType::AzureSubscription,
            "azure",
            "00000000-0000-0000-0000-000000000000",
        ),
        (AiResourceType::GoogleCloudProject, "gcp", "shop-prod"),
    ] {
        let row: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "CloudAccount" (version, "projectId", name, provider, "accountId")
               VALUES (1, $1, $2, $2, $3) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(stored)
        .bind(account)
        .fetch_one(&pool)
        .await?;
        let resource: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "CloudResource" (version, "projectId", name, slug, "resourceIdentifier",
                   "cloudResourceKind", "cloudProvider", "cloudAccountId")
               VALUES (1, $1, 'web', $2, $2, 'resource', $2, $3) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(stored)
        .bind(account)
        .fetch_one(&pool)
        .await?;
        for (table, column, id) in [
            ("IncidentCloudResource", "incidentId", incident_id),
            ("AlertCloudResource", "alertId", alert_id),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{table}" ("{column}", "cloudResourceId") VALUES ($1, $2)"#
            )))
            .bind(id)
            .bind(resource)
            .execute(&pool)
            .await?;
        }
        accounts.push((kind, row));
    }

    for subject in [Subject::Incident(incident_id), Subject::Alert(alert_id)] {
        let statuses = get_resource_statuses_for_subject(&pool, project_id, subject, None).await?;
        let found: Vec<_> = statuses
            .iter()
            .map(|status| (status.resource_type, status.resource_id))
            .collect();
        assert_eq!(found, accounts, "{subject:?}");
    }
    Ok(())
}

#[tokio::test]
async fn chat_message_refresh_kept_messages_all_states_live_pg() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", version, name, slug, "enableAi", "requireTwoApprovalsForRiskierFixes")
           VALUES ($1, 1, 'ChatRefresh', $2, TRUE, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("cr-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let (incident_id, _alert_id) = seed_incident_and_alert(&pool, project_id).await?;

    let user_a = Uuid::new_v4();
    let user_b = Uuid::new_v4();
    for (uid, name, slug) in [
        (user_a, "Alice Ops", format!("alice-{}", user_a.simple())),
        (user_b, "Bob SRE", format!("bob-{}", user_b.simple())),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", version, name, email, slug, "isEmailVerified", "isMasterAdmin")
               VALUES ($1, 1, $2, $3, $4, TRUE, FALSE)"#,
        )
        .bind(uid)
        .bind(name)
        .bind(format!("{slug}@example.test"))
        .bind(&slug)
        .execute(&pool)
        .await?;
    }
    let chat_sug = Uuid::new_v4();
    let rb_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", version, "projectId", name, slug, "isEnabled")
           VALUES ($1, 1, $2, 'Restart API', 'restart-api', TRUE)"#,
    )
    .bind(rb_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", status, "executionMode", "suggestionType", "runbookId", "runbookNameSnapshot")
           VALUES ($1, 1, $2, $3, 'Suggested', 'Suggest', 'Runbook', $4, 'Restart API')"#,
    )
    .bind(chat_sug)
    .bind(project_id)
    .bind(incident_id)
    .bind(rb_id)
    .execute(&pool)
    .await?;

    let channels = RecordedChannels::default();
    refresh_kept_messages(
        &pool,
        &channels,
        Some("https://ou.test"),
        "OneUptime",
        project_id,
        chat_sug,
    )
    .await;

    sqlx::query(r#"UPDATE "AutoRemediationSuggestion" SET status = 'Approved', "approvedByUserId" = $2 WHERE "_id" = $1"#)
        .bind(chat_sug)
        .bind(user_a)
        .execute(&pool)
        .await?;
    refresh_kept_messages(
        &pool,
        &channels,
        Some("https://ou.test"),
        "OneUptime",
        project_id,
        chat_sug,
    )
    .await;

    sqlx::query(r#"UPDATE "AutoRemediationSuggestion" SET status = 'Dismissed', "dismissedByUserId" = $2 WHERE "_id" = $1"#)
        .bind(chat_sug)
        .bind(user_b)
        .execute(&pool)
        .await?;
    refresh_kept_messages(
        &pool,
        &channels,
        Some("https://ou.test"),
        "OneUptime",
        project_id,
        chat_sug,
    )
    .await;

    refresh_kept_messages(
        &pool,
        &channels,
        None,
        "OneUptime",
        project_id,
        Uuid::new_v4(),
    )
    .await;
    Ok(())
}
