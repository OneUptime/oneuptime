//! The code repositories a triage may read, on PostgreSQL (#17975).

use ou_code_host::allowance::{CodeRepositoryAllowance, EVERY_CODE_REPOSITORY, NO_CODE_REPOSITORY};
use sqlx::PgPool;
use uuid::Uuid;

use super::code_repositories_of_triage;

/// An AI rule about the project's `trigger` problems in the services that `services` matches,
/// naming the repository `repository`: one that investigates them, or that only fixes them.
async fn rule(
    pool: &PgPool,
    project_id: Uuid,
    (trigger, services): (&str, &str),
    investigates: bool,
    repository: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"WITH rule AS (
               INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType",
                      "serviceNamePattern", investigates, fixes)
               VALUES (1, $1, 'A rule', $2, $3, $4, NOT $4) RETURNING "_id")
           INSERT INTO "AutoRemediationRuleCodeRepository" ("autoRemediationRuleId", "codeRepositoryId")
           SELECT "_id", $5 FROM rule"#,
    )
    .bind(project_id)
    .bind(trigger)
    .bind(services)
    .bind(investigates)
    .bind(repository)
    .execute(pool)
    .await?;
    Ok(())
}

async fn switches(
    pool: &PgPool,
    project_id: Uuid,
    exceptions: bool,
    ai_insights: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "Project" SET "enableExceptionInsights" = $2, "enableAiInsights" = $3
            WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .bind(exceptions)
    .bind(ai_insights)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_triage_may_read_the_code_repositories_its_products_rules_name(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Acme', $1) RETURNING "_id""#,
    )
    .bind(format!("acme-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let repository = |name: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                r#"INSERT INTO "CodeRepository" (version, "projectId", name, slug,
                       "repositoryHostedAt", "organizationName", "repositoryName")
                   VALUES (1, $1, $2, $2, 'GitHub', 'acme', $2) RETURNING "_id""#,
            )
            .bind(project_id)
            .bind(name)
            .fetch_one(&pool)
            .await
        }
    };
    let shop = repository("shop").await?;
    let billing = repository("billing").await?;
    let website = repository("website").await?;
    let only_shop = CodeRepositoryAllowance {
        is_every_repository: false,
        repository_ids: vec![shop.to_string()],
    };
    // A new exception of the service `checkout`.
    let insight: Uuid = sqlx::query_scalar(
        r#"WITH service AS (
               INSERT INTO "Service" (version, "projectId", name, slug)
               VALUES (1, $1, 'checkout', 'checkout') RETURNING "_id")
           INSERT INTO "AIInsight" (version, "projectId", "insightType", status, severity,
                  fingerprint, title, "detailMarkdown", "telemetryServiceId", "firstSeenAt",
                  "lastSeenAt")
           SELECT 1, $1, 'NewException', 'ActionRequired', 'High', 'a-finding',
                  'New exception: Session expired', 'Seen 12 times.', "_id", now(), now()
             FROM service
           RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let allowed = || code_repositories_of_triage(&pool, project_id, insight);

    // With no rule, everything connected.
    switches(&pool, project_id, true, true).await?;
    assert_eq!(allowed().await, EVERY_CODE_REPOSITORY);
    // Rules set up, and none about this service: it is not theirs to investigate.
    rule(&pool, project_id, ("Exception", "search"), true, website).await?;
    assert_eq!(allowed().await, NO_CODE_REPOSITORY);
    // What the matching rules name that investigate it, and not where its fix may open.
    rule(&pool, project_id, ("Exception", "check"), true, shop).await?;
    rule(&pool, project_id, ("Exception", "checkout"), false, billing).await?;
    rule(&pool, project_id, ("Log", "checkout"), true, billing).await?;
    assert_eq!(allowed().await, only_shop);

    // AI Insights, which works on it while Exceptions' own AI is off, has no rules.
    switches(&pool, project_id, false, true).await?;
    assert_eq!(allowed().await, EVERY_CODE_REPOSITORY);
    switches(&pool, project_id, false, false).await?;
    assert_eq!(allowed().await, NO_CODE_REPOSITORY);
    switches(&pool, project_id, true, false).await?;
    assert_eq!(allowed().await, only_shop);

    // What cannot be read might have kept a repository out.
    assert_eq!(
        code_repositories_of_triage(&pool, project_id, Uuid::new_v4()).await,
        NO_CODE_REPOSITORY
    );
    assert_eq!(
        code_repositories_of_triage(&pool, Uuid::new_v4(), insight).await,
        NO_CODE_REPOSITORY
    );
    sqlx::query(r#"ALTER TABLE "AutoRemediationRule" RENAME TO "RulesElsewhere""#)
        .execute(&pool)
        .await?;
    assert_eq!(allowed().await, NO_CODE_REPOSITORY);
    Ok(())
}
