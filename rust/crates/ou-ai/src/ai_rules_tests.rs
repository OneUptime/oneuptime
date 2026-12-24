use chrono::Utc;
use ou_code_host::allowance::{CodeRepositoryAllowance, EVERY_CODE_REPOSITORY, NO_CODE_REPOSITORY};
use sqlx::PgPool;
use uuid::Uuid;

use super::{code_repository_allowance, postmortem_plan, PostmortemPlan, RuleEntity};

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

/// A project with an open incident and an open alert, both titled `Checkout is down`.
pub(crate) async fn project_with_signals(pool: &PgPool) -> Result<(Uuid, Uuid, Uuid), sqlx::Error> {
    sqlx::query_as(
        r##"WITH project AS (
                INSERT INTO "Project" (version, name, slug) VALUES (1, 'Acme', $1)
                RETURNING "_id" AS id),
            incident_state AS (
                INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order")
                SELECT 1, id, 'Identified', 'identified', '#ef4444', 1 FROM project
                RETURNING "_id" AS id),
            incident_severity AS (
                INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
                SELECT 1, id, 'Critical', 'critical', '#ef4444', 1 FROM project
                RETURNING "_id" AS id),
            alert_state AS (
                INSERT INTO "AlertState" (version, "projectId", name, color, "order")
                SELECT 1, id, 'Firing', '#ef4444', 1 FROM project
                RETURNING "_id" AS id),
            alert_severity AS (
                INSERT INTO "AlertSeverity" (version, "projectId", name, slug, color, "order")
                SELECT 1, id, 'Critical', 'critical', '#ef4444', 1 FROM project
                RETURNING "_id" AS id),
            incident AS (
                INSERT INTO "Incident" (version, "projectId", title, slug,
                       "currentIncidentStateId", "incidentSeverityId")
                SELECT 1, project.id, 'Checkout is down', 'checkout-is-down',
                       incident_state.id, incident_severity.id
                  FROM project, incident_state, incident_severity
                RETURNING "_id" AS id),
            alert AS (
                INSERT INTO "Alert" (version, "projectId", title, "currentAlertStateId",
                       "alertSeverityId")
                SELECT 1, project.id, 'Checkout is down', alert_state.id, alert_severity.id
                  FROM project, alert_state, alert_severity
                RETURNING "_id" AS id)
            SELECT project.id, incident.id, alert.id FROM project, incident, alert"##,
    )
    .bind(format!("acme-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

/// A code repository of the project.
pub(crate) async fn code_repository(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "CodeRepository" (version, "projectId", name, slug, "repositoryHostedAt",
               "organizationName", "repositoryName")
           VALUES (1, $1, $2, $2, 'GitHub', 'acme', $2) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(name)
    .fetch_one(pool)
    .await
}

/// An AI rule that investigates what `entity` has `title` in its title, and names
/// `repositories`.
async fn investigating_rule(
    pool: &PgPool,
    project_id: Uuid,
    entity: RuleEntity,
    title: &str,
    repositories: &[Uuid],
) -> Result<Uuid, sqlx::Error> {
    let rule: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType",
               "titlePattern", investigates, fixes)
           VALUES (1, $1, $2, $3, $2, TRUE, FALSE) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(title)
    .bind(entity.name())
    .fetch_one(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRuleCodeRepository" ("autoRemediationRuleId", "codeRepositoryId")
           SELECT $1, unnest($2::uuid[])"#,
    )
    .bind(rule)
    .bind(repositories)
    .execute(pool)
    .await?;
    Ok(rule)
}

#[tokio::test]
async fn an_investigation_may_read_the_code_repositories_its_rules_name(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, incident, alert) = project_with_signals(&pool).await?;
    let shop = code_repository(&pool, project_id, "shop").await?;
    let billing = code_repository(&pool, project_id, "billing").await?;
    let website = code_repository(&pool, project_id, "website").await?;
    let retired = code_repository(&pool, project_id, "retired").await?;
    sqlx::query(r#"UPDATE "CodeRepository" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(retired)
        .execute(&pool)
        .await?;
    let mut shop_and_website = vec![shop.to_string(), website.to_string()];
    shop_and_website.sort();

    for (entity, id) in [(RuleEntity::Incident, incident), (RuleEntity::Alert, alert)] {
        let allowance = || async {
            let mut allowed = code_repository_allowance(&pool, project_id, entity, id).await;
            allowed.repository_ids.sort();
            allowed
        };
        let rule = |title: &'static str, repositories: Vec<Uuid>| {
            let pool = pool.clone();
            async move { investigating_rule(&pool, project_id, entity, title, &repositories).await }
        };
        assert_eq!(allowance().await, EVERY_CODE_REPOSITORY, "{entity:?}");
        // A person has it investigated though no rule asks for it.
        rule("Search is slow", vec![billing]).await?;
        assert_eq!(allowance().await, EVERY_CODE_REPOSITORY, "{entity:?}");

        // Those of every rule that investigates it, and of no other.
        rule("Checkout", vec![shop, retired]).await?;
        rule("is down", vec![shop, website]).await?;
        let off = rule("Checkout is", vec![billing]).await?;
        let fixes = rule("Checkout is down", vec![billing]).await?;
        for (other, column) in [(off, "isEnabled"), (fixes, "investigates")] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "AutoRemediationRule" SET "{column}" = FALSE WHERE "_id" = $1"#
            )))
            .bind(other)
            .execute(&pool)
            .await?;
        }
        assert_eq!(
            allowance().await,
            CodeRepositoryAllowance {
                is_every_repository: false,
                repository_ids: shop_and_website.clone(),
            },
            "{entity:?}"
        );

        // One that names none allows them all.
        rule("down", Vec::new()).await?;
        assert_eq!(allowance().await, EVERY_CODE_REPOSITORY, "{entity:?}");

        // Of another project, or gone: a rule might have kept a repository out.
        for (project_id, id) in [(Uuid::new_v4(), id), (project_id, Uuid::new_v4())] {
            assert_eq!(
                code_repository_allowance(&pool, project_id, entity, id).await,
                NO_CODE_REPOSITORY,
                "{entity:?}"
            );
        }
    }

    // Rules that cannot be read may name repositories too.
    sqlx::query(r#"ALTER TABLE "AutoRemediationRule" RENAME TO "RulesElsewhere""#)
        .execute(&pool)
        .await?;
    assert_eq!(
        code_repository_allowance(&pool, project_id, RuleEntity::Incident, incident).await,
        NO_CODE_REPOSITORY
    );
    Ok(())
}
