use std::collections::HashSet;

use chrono::Utc;
use uuid::Uuid;

use super::*;
use crate::ai_rules::RuleEntity;
use crate::auto_remediation::resource_type::AiResourceType;
use crate::auto_remediation::target_access::{
    ClusterAiAccessStatus, ResourceAiAccessStatus, TargetRemediationMode,
};
use crate::remediation::MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn make_subject<'p>(pool: &'p PgPool, project_id: Uuid, incident_id: Uuid) -> Subject<'p> {
    Subject {
        pool,
        project_id,
        entity: RuleEntity::Incident,
        id: incident_id,
        entries: Vec::new(),
        suggestion_ids: Vec::new(),
        execution_ids: Vec::new(),
        budget: 5,
    }
}

#[tokio::test]
async fn remediation_lanes_cover_cluster_and_resource_runs_breakers_holds_and_policy_denial(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();
    let project_id = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let other_inc_id = Uuid::new_v4();
    let cluster_id = Uuid::new_v4();
    let cloud_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ($1, 1, 'LanesProj', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("lanes-{}", project_id.simple()))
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
    for (iid, num, slug) in [(inc_id, 1, "inc-1"), (other_inc_id, 2, "inc-2")] {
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
           VALUES ($1, 1, $2, 'prod-eks', 'prod-eks', 'prod-eks')"#,
    )
    .bind(cluster_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let cluster_status = ClusterAiAccessStatus {
        cluster_id,
        cluster_name: "prod-eks".to_string(),
        cluster_identifier: "prod-eks".to_string(),
        runner: None,
        kubectl_allowlist: Vec::new(),
        is_investigation_enabled: true,
        remediation_mode: TargetRemediationMode::Automatic,
        gaps: Vec::new(),
        is_investigation_ready: true,
        is_remediation_ready: true,
    };
    let resource_status = ResourceAiAccessStatus {
        resource_type: AiResourceType::AwsAccount,
        resource_id: cloud_id,
        resource_name: "prod-aws".to_string(),
        is_ai_investigation_enabled: true,
        ai_remediation_mode: TargetRemediationMode::Automatic,
        ai_command_allowlist: Vec::new(),
        agent: None,
        gaps: Vec::new(),
        is_investigation_ready: true,
        is_remediation_ready: true,
    };

    // Bypass approval is the mode that would run a second round on its own.
    let bypass_cluster = ClusterAiAccessStatus {
        remediation_mode: TargetRemediationMode::BypassApproval,
        ..cluster_status.clone()
    };
    let bypass_resource = ResourceAiAccessStatus {
        ai_remediation_mode: TargetRemediationMode::BypassApproval,
        ..resource_status.clone()
    };

    let mut subj = make_subject(&pool, project_id, inc_id);

    // 1. No linked clusters/resources -> ClusterNoneLinked & ResourceNoneLinked
    assert_eq!(
        subj.apply_cluster_level_remediation(&HashSet::new(), false, None, None)
            .await?,
        0
    );
    assert_eq!(
        subj.apply_resource_level_remediation(&HashSet::new(), false, None, None)
            .await?,
        0
    );

    // 2. The first round runs on its own; a second one asks where an AI rule does.
    let (started_c1, code_c1) = subj
        .start_round((&cluster_status).into(), 1, None, None)
        .await?;
    assert!(started_c1);
    assert_eq!(code_c1, "ClusterRoundStarted");

    let (started_c2, code_c2) = subj
        .start_round((&bypass_cluster).into(), 2, Some("rule asks"), None)
        .await?;
    assert!(started_c2);
    assert_eq!(code_c2, "ClusterRoundStartedAsks");

    let (started_r1, code_r1) = subj
        .start_round((&resource_status).into(), 1, None, None)
        .await?;
    assert!(started_r1);
    assert_eq!(code_r1, "ResourceRoundStarted");

    let (started_r2, code_r2) = subj
        .start_round((&bypass_resource).into(), 2, Some("rule asks"), None)
        .await?;
    assert!(started_r2);
    assert_eq!(code_r2, "ResourceRoundStartedAsks");

    // 3. Hold by another incident -> downgraded to ClusterRoundStartedByHold & ResourceRoundStartedByHold
    let mut other_subj = make_subject(&pool, project_id, other_inc_id);
    let (started_ch, code_ch) = other_subj
        .start_round((&cluster_status).into(), 1, None, None)
        .await?;
    assert!(started_ch);
    assert_eq!(code_ch, "ClusterRoundStartedByHold");

    let (started_rh, code_rh) = other_subj
        .start_round((&resource_status).into(), 1, None, None)
        .await?;
    assert!(started_rh);
    assert_eq!(code_rh, "ResourceRoundStartedByHold");

    // 4. Trip hourly cluster & resource breakers -> downgraded to *ByBreaker!
    for _ in 0..=MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "incidentId",
                   "kubernetesClusterId", "status", "executionMode", "suggestionType"
               ) VALUES ($1, $2, $2, 1, $3, $4, $5, 'Planning', 'FullAuto', 'CommandPlan')"#,
        )
        .bind(Uuid::new_v4())
        .bind(now - chrono::Duration::minutes(1))
        .bind(project_id)
        .bind(inc_id)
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
        .bind(inc_id)
        .bind(cloud_id)
        .execute(&pool)
        .await?;
    }
    let (started_cb, code_cb) = subj
        .start_round((&cluster_status).into(), 1, None, None)
        .await?;
    assert!(started_cb);
    assert_eq!(code_cb, "ClusterRoundStartedByBreaker");

    let (started_rb, code_rb) = subj
        .start_round((&resource_status).into(), 1, None, None)
        .await?;
    assert!(started_rb);
    assert_eq!(code_rb, "ResourceRoundStartedByBreaker");

    // 5. Policy gateway fail-closed (drop ScheduledMaintenance so live context fails -> policy denies!)
    sqlx::query(r#"DROP TABLE "ScheduledMaintenance" CASCADE"#)
        .execute(&pool)
        .await?;
    let (denied_c, code_dc) = subj
        .start_round((&cluster_status).into(), 1, None, None)
        .await?;
    assert!(!denied_c);
    assert_eq!(code_dc, "ClusterRoundNotStarted");

    let (denied_r, code_dr) = subj
        .start_round((&resource_status).into(), 1, None, None)
        .await?;
    assert!(!denied_r);
    assert_eq!(code_dr, "ResourceRoundNotStarted");

    Ok(())
}
