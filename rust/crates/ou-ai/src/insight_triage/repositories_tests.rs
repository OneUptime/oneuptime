//! The code repositories a triage may read (#17975), the MCP servers it may use (#18772) and the
//! rules whose notes it reads (#20588), on PostgreSQL.

use ou_code_host::allowance::{CodeRepositoryAllowance, EVERY_CODE_REPOSITORY};
use sqlx::PgPool;
use uuid::Uuid;

use super::allowance_of_triage;
use crate::ai_context::AiContextRule;
use crate::ai_rules::InvestigationAllowance;
use crate::external_mcp::toolkit::McpServerAllowance;

/// An AI rule about the project's `trigger` problems in the services that `services` matches,
/// naming a code repository and an MCP server, with notes: one that investigates them, or that
/// only fixes them. As a run reads its notes.
async fn rule(
    pool: &PgPool,
    project_id: Uuid,
    (trigger, services): (&str, &str),
    investigates: bool,
    (repository, server): (Uuid, Uuid),
) -> Result<AiContextRule, sqlx::Error> {
    let name = format!("{trigger}s of {services}");
    let ai_context = format!("What {services} depends on.");
    let id = sqlx::query_scalar(
        r#"WITH rule AS (
               INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType",
                      "serviceNamePattern", investigates, fixes, "aiContext")
               VALUES (1, $1, $7, $2, $3, $4, NOT $4, $8) RETURNING "_id"),
             repository AS (
               INSERT INTO "AutoRemediationRuleCodeRepository"
                      ("autoRemediationRuleId", "codeRepositoryId")
               SELECT "_id", $5 FROM rule)
           INSERT INTO "AutoRemediationRuleExternalMcpServer"
                  ("autoRemediationRuleId", "externalMcpServerId")
           SELECT "_id", $6 FROM rule RETURNING "autoRemediationRuleId""#,
    )
    .bind(project_id)
    .bind(trigger)
    .bind(services)
    .bind(investigates)
    .bind(repository)
    .bind(server)
    .bind(&name)
    .bind(&ai_context)
    .fetch_one(pool)
    .await?;
    Ok(AiContextRule {
        id,
        name,
        ai_context,
    })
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
async fn a_triage_may_use_the_code_repositories_and_mcp_servers_its_products_rules_name(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Acme', $1) RETURNING "_id""#,
    )
    .bind(format!("acme-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    // A code repository, and the MCP server of the same name.
    let connected = |name: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (Uuid, Uuid)>(
                r#"WITH repository AS (
                       INSERT INTO "CodeRepository" (version, "projectId", name, slug,
                              "repositoryHostedAt", "organizationName", "repositoryName")
                       VALUES (1, $1, $2, $2, 'GitHub', 'acme', $2) RETURNING "_id" AS id),
                     server AS (
                       INSERT INTO "ExternalMcpServer" (version, "projectId", name, url,
                              "authType", "isEnabled")
                       VALUES (1, $1, $2, 'https://mcp.example.com/mcp', 'None', TRUE)
                       RETURNING "_id" AS id)
                   SELECT repository.id, server.id FROM repository, server"#,
            )
            .bind(project_id)
            .bind(name)
            .fetch_one(&pool)
            .await
        }
    };
    let shop = connected("shop").await?;
    let billing = connected("billing").await?;
    let website = connected("website").await?;
    let everything = InvestigationAllowance {
        code_repositories: EVERY_CODE_REPOSITORY,
        mcp_servers: McpServerAllowance::Every,
        ai_context_rules: Vec::new(),
    };
    let ai_insights = InvestigationAllowance {
        code_repositories: EVERY_CODE_REPOSITORY,
        ..InvestigationAllowance::nothing()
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
    let allowed = || allowance_of_triage(&pool, project_id, insight);

    // With no rule, everything connected.
    switches(&pool, project_id, true, true).await?;
    assert_eq!(allowed().await, everything);
    // Rules set up, and none about this service: it is not theirs to investigate.
    rule(&pool, project_id, ("Exception", "search"), true, website).await?;
    assert_eq!(allowed().await, InvestigationAllowance::nothing());
    // What the matching rules name that investigate it, with their notes, and not where its fix
    // may open.
    let of_check = rule(&pool, project_id, ("Exception", "check"), true, shop).await?;
    rule(&pool, project_id, ("Exception", "checkout"), false, billing).await?;
    rule(&pool, project_id, ("Log", "checkout"), true, billing).await?;
    let only_shop = InvestigationAllowance {
        code_repositories: CodeRepositoryAllowance {
            is_every_repository: false,
            repository_ids: vec![shop.0.to_string()],
        },
        mcp_servers: McpServerAllowance::Only([shop.1].into()),
        ai_context_rules: vec![of_check],
    };
    assert_eq!(allowed().await, only_shop);

    // AI Insights, which works on it while Exceptions' own AI is off, has no rules.
    switches(&pool, project_id, false, true).await?;
    assert_eq!(allowed().await, ai_insights);
    switches(&pool, project_id, false, false).await?;
    assert_eq!(allowed().await, InvestigationAllowance::nothing());
    switches(&pool, project_id, true, false).await?;
    assert_eq!(allowed().await, only_shop);

    // What was deleted since is not named any more, as the rule's form shows it.
    sqlx::query(r#"UPDATE "ExternalMcpServer" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(shop.1)
        .execute(&pool)
        .await?;
    assert_eq!(
        allowed().await,
        InvestigationAllowance {
            mcp_servers: McpServerAllowance::Every,
            ..only_shop
        }
    );

    // What cannot be read might have kept something out.
    assert_eq!(
        allowance_of_triage(&pool, project_id, Uuid::new_v4()).await,
        InvestigationAllowance::nothing()
    );
    assert_eq!(
        allowance_of_triage(&pool, Uuid::new_v4(), insight).await,
        InvestigationAllowance::nothing()
    );
    sqlx::query(r#"ALTER TABLE "AutoRemediationRule" RENAME TO "RulesElsewhere""#)
        .execute(&pool)
        .await?;
    assert_eq!(allowed().await, InvestigationAllowance::nothing());
    Ok(())
}
