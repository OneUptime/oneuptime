use std::sync::Arc;

use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_workflow::{
    OpenStackFixProposalOutcome, OpenStackFixProposalRequest, OpenStackFixProposer, RunPrincipal,
};
use serde_json::json;
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn base_req(
    project_id: Uuid,
    alert_id: Option<Uuid>,
    command: &str,
) -> OpenStackFixProposalRequest {
    OpenStackFixProposalRequest {
        project_id,
        workflow_name: "Auto Heal Cloud".to_string(),
        alert_id,
        incident_id: None,
        cloud_id: None,
        command: command.to_string(),
        reason: "Compute node failing health checks".to_string(),
    }
}

#[tokio::test]
async fn openstack_workflow_fix_proposer_covers_all_refusal_dedupe_brake_and_proposal_paths(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let remediation =
        RemediationServices::new(pool.clone(), db, Arc::new(RecordedChannels::default()));
    let proposer = PgOpenStackFixProposer::new(remediation.clone());
    assert!(format!("{proposer:?}").contains("PgOpenStackFixProposer"));

    let project_id = Uuid::new_v4();
    let run = RunPrincipal {
        project_id: project_id.to_string(),
        workflow_id: Uuid::new_v4().to_string(),
        ..RunPrincipal::default()
    };
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let incident_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ($1, 1, 'OSProj', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("os-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Triggered', '#ff0000', 1, TRUE)"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', 'high', '#ff0000', 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "alertNumber")
           VALUES ($1, 1, $2, 'Hypervisor Down', $3, $4, 1)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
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
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber")
           VALUES ($1, 1, $2, 'Cloud Incident', 'cloud-incident', $3, $4, 1)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;

    let safe_write_cmd = "openstack server reboot --soft 22222222-2222-2222-2222-222222222222";

    // 1. Empty command refused
    assert!(matches!(
        proposer.propose(base_req(project_id, Some(alert_id), "   "), &run).await?,
        OpenStackFixProposalOutcome::Refused(msg) if msg.contains("no command")
    ));

    // 2. Neither or both alert & incident refused
    assert!(matches!(
        proposer.propose(base_req(project_id, None, safe_write_cmd), &run).await?,
        OpenStackFixProposalOutcome::Refused(msg) if msg.contains("not both")
    ));
    let mut both = base_req(project_id, Some(alert_id), safe_write_cmd);
    both.incident_id = Some(incident_id);
    assert!(matches!(
        proposer.propose(both, &run).await?,
        OpenStackFixProposalOutcome::Refused(msg) if msg.contains("not both")
    ));

    // 3. Denied command & Read command refused
    assert!(matches!(
        proposer.propose(base_req(project_id, Some(alert_id), "rm -rf /"), &run).await?,
        OpenStackFixProposalOutcome::Refused(msg) if msg.contains("can't propose")
    ));
    assert!(matches!(
        proposer.propose(base_req(project_id, Some(alert_id), "openstack server list"), &run).await?,
        OpenStackFixProposalOutcome::Refused(msg) if msg.contains("only reads")
    ));

    // 4. Non-existent alert / incident refused
    assert!(matches!(
        proposer.propose(base_req(project_id, Some(Uuid::new_v4()), safe_write_cmd), &run).await?,
        OpenStackFixProposalOutcome::Refused(msg) if msg.contains("no such alert")
    ));
    let mut missing_inc = base_req(project_id, None, safe_write_cmd);
    missing_inc.incident_id = Some(Uuid::new_v4());
    assert!(matches!(
        proposer.propose(missing_inc, &run).await?,
        OpenStackFixProposalOutcome::Refused(msg) if msg.contains("no such incident")
    ));

    // 5. Alert with no linked cloud & no explicit cloud_id refused
    assert!(matches!(
        proposer.propose(base_req(project_id, Some(alert_id), safe_write_cmd), &run).await?,
        OpenStackFixProposalOutcome::Refused(msg) if msg.contains("not linked to an OpenStack cloud")
    ));

    // 6. Explicit cloud_id not in project refused (after AI gate passes)
    let mut missing_cloud = base_req(project_id, Some(alert_id), safe_write_cmd);
    missing_cloud.cloud_id = Some(Uuid::new_v4());
    assert!(matches!(
        proposer.propose(missing_cloud, &run).await?,
        OpenStackFixProposalOutcome::Refused(msg) if msg.contains("not in this project")
    ));

    // Seed two OpenStackClouds linked to alert
    let cloud1 = Uuid::new_v4();
    let cloud2 = Uuid::new_v4();
    for (cid, name, mode) in [
        (cloud1, "prod-os-1", "RequireApproval"),
        (cloud2, "prod-os-2", "Disabled"),
    ] {
        sqlx::query(
            r#"INSERT INTO "OpenStackCloud" ("_id", "version", "projectId", "name", "slug", "aiRemediationMode", "isAiInvestigationEnabled")
               VALUES ($1, 1, $2, $3, $4, $5, TRUE)"#,
        )
        .bind(cid)
        .bind(project_id)
        .bind(name)
        .bind(format!("{name}-{}", cid.simple()))
        .bind(mode)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertOpenStackCloud" ("alertId", "openStackCloudId") VALUES ($1, $2)"#,
        )
        .bind(alert_id)
        .bind(cid)
        .execute(&pool)
        .await?;
    }

    // 7. Multiple linked clouds without explicit cloud_id refused
    assert!(matches!(
        proposer.propose(base_req(project_id, Some(alert_id), safe_write_cmd), &run).await?,
        OpenStackFixProposalOutcome::Refused(msg) if msg.contains("2 OpenStack clouds")
    ));

    // 8. Explicit cloud_id NOT in alert's linked clouds refused
    let mut wrong_cloud = base_req(project_id, Some(alert_id), safe_write_cmd);
    wrong_cloud.cloud_id = Some(Uuid::new_v4());
    assert!(matches!(
        proposer.propose(wrong_cloud, &run).await?,
        OpenStackFixProposalOutcome::Refused(msg) if msg.contains("not one this record is linked to")
    ));

    // 9. Cloud with AI disabled / not remediation-ready refused
    let mut disabled_cloud_req = base_req(project_id, Some(alert_id), safe_write_cmd);
    disabled_cloud_req.cloud_id = Some(cloud2);
    assert!(matches!(
        proposer.propose(disabled_cloud_req, &run).await?,
        OpenStackFixProposalOutcome::Refused(_)
    ));

    // 10. Project AI disabled gate refused
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let mut req_c1 = base_req(project_id, Some(alert_id), safe_write_cmd);
    req_c1.cloud_id = Some(cloud1);
    assert!(matches!(
        proposer.propose(req_c1.clone(), &run).await?,
        OpenStackFixProposalOutcome::Refused(msg) if msg.contains("AI was disabled")
    ));
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = TRUE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;

    // 11. Seed an LLM provider so project readiness passes, then test agent with allowWrites = false -> write scope refusal
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType", "isDefault", "isGlobalLlm", "costPerMillionTokensInUSDCents")
           VALUES ($1, 1, $2, 'Default LLM', $3, 'OpenAI', TRUE, FALSE, 100)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(format!("llm-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let agent_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent" ("_id", "version", "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "lastAliveAt", "posture")
           VALUES ($1, 1, $2, 'OpenStackCloud', $3, 'prod-os-1', 'connected', now(), $4)"#,
    )
    .bind(agent_id)
    .bind(project_id)
    .bind(cloud1)
    .bind(json!({"resourceType": "OpenStackCloud", "resourceIdentifier": "prod-os-1", "allowWrites": false}))
    .execute(&pool)
    .await?;
    assert!(matches!(
        proposer.propose(req_c1.clone(), &run).await?,
        OpenStackFixProposalOutcome::Refused(_)
    ));

    // 12. Enable writes on agent -> successful proposal on incident, then duplicate waiting returns was_already_waiting=true
    sqlx::query(r#"UPDATE "ResourceAiAgent" SET "posture" = $1 WHERE "_id" = $2"#)
        .bind(json!({"resourceType": "OpenStackCloud", "resourceIdentifier": "prod-os-1", "allowWrites": true, "writeScope": "all"}))
        .bind(agent_id)
        .execute(&pool)
        .await?;

    // Complete any OpenStack reach RunnerJob promptly so the proposal doesn't wait 60s on timeout.
    let responder_pool = pool.clone();
    let responder = tokio::spawn(async move {
        for _ in 0..80 {
            let _ = sqlx::query(
                r#"UPDATE "RunnerJob"
                   SET "status" = 'Succeeded', "output" = '{}', "exitCode" = 0, "completedAt" = now()
                   WHERE "projectId" = $1 AND "status" = 'Pending'"#,
            )
            .bind(project_id)
            .execute(&responder_pool)
            .await;
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    });

    let mut inc_req = base_req(project_id, None, safe_write_cmd);
    inc_req.incident_id = Some(incident_id);
    inc_req.cloud_id = Some(cloud1);
    inc_req.workflow_name = "   ".to_string();
    inc_req.reason = String::new();
    let created = proposer.propose(inc_req.clone(), &run).await?;
    responder.abort();
    let OpenStackFixProposalOutcome::Proposed {
        suggestion_id,
        tier_name: tname,
        was_already_waiting,
    } = created
    else {
        return Err(format!("expected Proposed, got {created:?}").into());
    };
    assert!(!was_already_waiting);
    assert_eq!(tname, "Safe");

    // Duplicate waiting proposal returns same suggestion_id with was_already_waiting = true
    let dup = proposer.propose(inc_req, &run).await?;
    assert_eq!(
        dup,
        OpenStackFixProposalOutcome::Proposed {
            suggestion_id,
            tier_name: "Safe".to_string(),
            was_already_waiting: true,
        }
    );

    // 13. Hourly 20/hr workflow proposal brake
    for idx in 0..MAX_OPENSTACK_WORKFLOW_PROPOSALS_PER_PROJECT_PER_HOUR {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "alertId", "status", "executionMode",
                   "suggestionType", "ruleNameSnapshot"
               ) VALUES ($1, 1, $2, $3, 'Dismissed', 'Suggest', 'CommandPlan', $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(alert_id)
        .bind(format!("{WORKFLOW_PROPOSAL_NAME_PREFIX}wf-{idx}\""))
        .execute(&pool)
        .await?;
    }
    let mut brake_req = base_req(
        project_id,
        Some(alert_id),
        "openstack compute service set --disable --disable-reason \"failing\" compute-02 nova-compute",
    );
    brake_req.cloud_id = Some(cloud1);
    assert!(matches!(
        proposer.propose(brake_req, &run).await?,
        OpenStackFixProposalOutcome::Refused(msg) if msg.contains("in the last hour")
    ));

    Ok(())
}
