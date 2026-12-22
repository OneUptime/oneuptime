use chrono::Utc;
use uuid::Uuid;

use super::{postmortem_plan, PostmortemPlan};

#[tokio::test]
async fn postmortem_plan_covers_missing_incident_default_matching_and_non_matching_rules(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let sev_id = Uuid::new_v4();
    let other_sev_id = Uuid::new_v4();
    let state_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'Rules Test', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("rules-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // Missing incident -> None
    assert_eq!(postmortem_plan(&pool, project_id, inc_id).await?, None);

    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, $3, $3, 1, $2, 'Sev1', 'sev1', 1, '#ff0000'),
                  ($4, $3, $3, 1, $2, 'Sev3', 'sev3', 3, '#00ff00')"#,
    )
    .bind(sev_id)
    .bind(project_id)
    .bind(now)
    .bind(other_sev_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "order", "color", "isResolvedState")
           VALUES ($1, $3, $3, 1, $2, 'Resolved', 'resolved', 1, '#00ff00', TRUE)"#,
    )
    .bind(state_id)
    .bind(project_id)
    .bind(now)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId", "incidentNumber"
           ) VALUES ($1, $3, $3, 1, $2, 'Checkout outage', 'checkout-outage', $4, $5, 1)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(now)
    .bind(state_id)
    .bind(sev_id)
    .execute(&pool)
    .await?;

    // No rules configured -> default plan
    assert_eq!(
        postmortem_plan(&pool, project_id, inc_id).await?,
        Some(PostmortemPlan::default())
    );

    // Add a non-matching rule (requires other_sev_id) -> None
    let rule_non_match = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIPostmortemRule" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "isEnabled", "order")
           VALUES ($1, $3, $3, 1, $2, 'Sev3 Only', TRUE, 1)"#,
    )
    .bind(rule_non_match)
    .bind(project_id)
    .bind(now)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AIPostmortemRuleIncidentSeverity" ("aiPostmortemRuleId", "incidentSeverityId")
           VALUES ($1, $2)"#,
    )
    .bind(rule_non_match)
    .bind(other_sev_id)
    .execute(&pool)
    .await?;

    assert_eq!(postmortem_plan(&pool, project_id, inc_id).await?, None);

    // Add a matching rule (order 2, no severity filter) -> returns rule_name
    let rule_match = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIPostmortemRule" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "isEnabled", "order")
           VALUES ($1, $3, $3, 1, $2, 'All Sev1', TRUE, 2)"#,
    )
    .bind(rule_match)
    .bind(project_id)
    .bind(now)
    .execute(&pool)
    .await?;

    let matched = postmortem_plan(&pool, project_id, inc_id)
        .await?
        .ok_or("expected matching postmortem plan")?;
    assert_eq!(matched.rule_name.as_deref(), Some("All Sev1"));
    Ok(())
}
