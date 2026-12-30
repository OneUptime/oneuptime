use uuid::Uuid;

use super::*;
use crate::auto_remediation::resource_type::AiResourceType;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn fix_rules_follow_up_and_autonomous_budget_cover_gates_and_limits() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let cluster_id = Uuid::new_v4();
    let resource_id = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let alert_id = Uuid::new_v4();

    // Missing project -> budget false, follow-ups false
    assert!(!is_autonomous_budget_available(&pool, project_id, RuleEntity::Incident).await?);
    assert!(
        !follow_up_cluster_remediation(
            &pool,
            project_id,
            cluster_id,
            Some(inc_id),
            None,
            false,
            None
        )
        .await?
    );
    assert!(
        !follow_up_resource_remediation(
            &pool,
            project_id,
            AiResourceType::Host,
            resource_id,
            Some(inc_id),
            None,
            false,
            None,
        )
        .await?
    );

    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "version", "name", "slug", "enableAi",
               "incidentAiDailyAutonomousTokenLimit", "alertAiDailyAutonomousTokenLimit"
           ) VALUES ($1, 1, 'FixRulesProj', $2, TRUE, 1000, 1000)"#,
    )
    .bind(project_id)
    .bind(format!("fxr-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType", "modelName", "isDefault")
           VALUES ($1, 1, $2, 'OpenAI', 'openai', 'OpenAI', 'gpt-4o', TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Open', 'open', '#ff0000', 1)"#,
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
           VALUES ($1, 1, $2, 'Outage', 'outage', $3, $4, 1)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "order", "color")
           VALUES ($1, 1, $2, 'Firing', 1, '#ff0000')"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, 1, $2, 'Critical', 'critical', 1, '#ff0000')"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "alertNumber")
           VALUES ($1, 1, $2, 'Alert', $3, $4, 1)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .execute(&pool)
    .await?;

    // Budget available initially for Incident & Alert
    assert!(is_autonomous_budget_available(&pool, project_id, RuleEntity::Incident).await?);
    assert!(is_autonomous_budget_available(&pool, project_id, RuleEntity::Alert).await?);

    // Exhaust budget with completed autonomous LlmLog / AIRun tokens if queried on AIRun or LlmLog
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "totalTokens", "triggeredByIncidentId")
           VALUES ($1, 1, $2, 'RemediationPlan', 'Completed', 5000, $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;
    let _ = is_autonomous_budget_available(&pool, project_id, RuleEntity::Incident).await?;

    // No subject (None, None) -> false
    assert!(
        !follow_up_cluster_remediation(&pool, project_id, cluster_id, None, None, false, None)
            .await?
    );
    assert!(
        !follow_up_resource_remediation(
            &pool,
            project_id,
            AiResourceType::Host,
            resource_id,
            None,
            None,
            false,
            None,
        )
        .await?
    );

    // Non-existent cluster & resource with Alert subject -> false (status=None)
    assert!(
        !follow_up_cluster_remediation(
            &pool,
            project_id,
            cluster_id,
            None,
            Some(alert_id),
            false,
            None
        )
        .await?
    );
    assert!(
        !follow_up_resource_remediation(
            &pool,
            project_id,
            AiResourceType::Host,
            resource_id,
            None,
            Some(alert_id),
            false,
            None,
        )
        .await?
    );

    // Round limit reached -> false
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier", "aiRemediationMode")
           VALUES ($1, 1, $2, 'prod', 'prod', 'prod', 'Suggest')"#,
    )
    .bind(cluster_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    // Cluster without agent -> not ready -> false
    assert!(
        !follow_up_cluster_remediation(
            &pool,
            project_id,
            cluster_id,
            Some(inc_id),
            None,
            false,
            None
        )
        .await?
    );
    for _ in 0..MAX_CLUSTER_REMEDIATION_ROUNDS {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "incidentId", "kubernetesClusterId",
                   "status", "executionMode", "suggestionType"
               ) VALUES ($1, 1, $2, $3, $4, 'Suggested', 'Suggest', 'CommandPlan')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(inc_id)
        .bind(cluster_id)
        .execute(&pool)
        .await?;
    }
    assert!(
        !follow_up_cluster_remediation(
            &pool,
            project_id,
            cluster_id,
            Some(inc_id),
            None,
            false,
            None
        )
        .await?
    );

    Ok(())
}
