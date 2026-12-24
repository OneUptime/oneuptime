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

/// What the incident's feed says last.
async fn last_told(pool: &PgPool, incident_id: Uuid) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed" WHERE "incidentId" = $1
            ORDER BY "postedAt" DESC, "createdAt" DESC LIMIT 1"#,
    )
    .bind(incident_id)
    .fetch_one(pool)
    .await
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
    let no_rounds = HashSet::new();
    let started = subj.apply_cluster_level_remediation(&no_rounds, false, None, None);
    assert_eq!(started.await, 0);
    let started = subj.apply_resource_level_remediation(false, false, None, None);
    assert_eq!(started.await, 0);

    // 2. The first round runs on its own; a second one asks where an AI rule does.
    let automatic: [Target<'_>; 2] = [(&cluster_status).into(), (&resource_status).into()];
    for target in automatic {
        let round = subj.start_round(target, 1, None, None).await?;
        assert_eq!(round, Round::Started);
    }
    for target in [Target::from(&bypass_cluster), (&bypass_resource).into()] {
        let round = subj.start_round(target, 2, Some("rule asks"), None).await?;
        assert_eq!(round, Round::StartedAsking);
    }

    // 3. A round of another incident is at work there: this one's asks.
    let mut other_subj = make_subject(&pool, project_id, other_inc_id);
    for target in automatic {
        let round = other_subj.start_round(target, 1, None, None).await?;
        assert_eq!(round, Round::StartedAsking);
        let told = last_told(&pool, other_inc_id).await?;
        assert!(
            told.contains("asks first because another OneUptime AI round on this "),
            "{told}"
        );
    }

    // 4. As many as may run on their own in an hour did: the next one asks.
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
    for target in automatic {
        let round = subj.start_round(target, 1, None, None).await?;
        assert_eq!(round, Round::StartedAsking);
        let told = last_told(&pool, inc_id).await?;
        assert!(told.contains(" already had "), "{told}");
    }

    // 5. Policy gateway fail-closed (drop ScheduledMaintenance so live context fails -> policy denies!)
    sqlx::query(r#"DROP TABLE "ScheduledMaintenance" CASCADE"#)
        .execute(&pool)
        .await?;
    for target in automatic {
        let round = subj.start_round(target, 1, None, None).await?;
        assert_eq!(round, Round::NotStarted);
    }

    Ok(())
}
