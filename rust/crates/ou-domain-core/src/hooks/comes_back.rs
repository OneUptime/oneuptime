//! Whoever signs in through a project's single sign-on and is not in the project is put on teams of
//! it, without anybody's doing, and so is whoever its identity provider updates by SCIM. Somebody
//! who left the project so comes back to it by themselves.

use super::{EnterpriseFeatures, SCIM_FEATURE};
use ou_db_pg::{DbError, PostgresErrorTranslator};
use sqlx::PgPool;
use uuid::Uuid;

/// Whether one of the ways into the project `$1` puts people on teams of it, and not on `$2`: its
/// own SAML and OIDC providers, the server's that are on for it, its SCIM connections, and, where
/// it was bought on the Vercel Marketplace, a person's role there, which picks one of two teams by
/// name. SCIM puts people on a connection's Default Teams where it works on the server (`$3`), no
/// groups are pushed and, on a server that bills its projects (`$4`), the plan has it.
const COMES_BACK_WITHOUT: &str = r#"
    SELECT EXISTS (
        SELECT FROM (
            SELECT sso."_id" AS "signIn", joined."teamId"
            FROM "ProjectSSO" sso
            JOIN "ProjectSsoTeam" joined ON joined."projectSsoId" = sso."_id"
            WHERE sso."projectId" = $1 AND sso."isEnabled" AND sso."deletedAt" IS NULL
            UNION ALL
            SELECT oidc."_id", joined."teamId"
            FROM "ProjectOIDC" oidc
            JOIN "ProjectOidcTeam" joined ON joined."projectOidcId" = oidc."_id"
            WHERE oidc."projectId" = $1 AND oidc."isEnabled" AND oidc."deletedAt" IS NULL
            UNION ALL
            SELECT here."_id", joined."teamId"
            FROM "GlobalSSOProject" here
            JOIN "GlobalSSO" sso
              ON sso."_id" = here."globalSsoId" AND sso."isEnabled" AND sso."deletedAt" IS NULL
            JOIN "GlobalSSOProjectTeam" joined ON joined."globalSsoProjectId" = here."_id"
            WHERE here."projectId" = $1 AND here."isEnabled" AND here."deletedAt" IS NULL
            UNION ALL
            SELECT here."_id", joined."teamId"
            FROM "GlobalOIDCProject" here
            JOIN "GlobalOIDC" oidc
              ON oidc."_id" = here."globalOidcId" AND oidc."isEnabled" AND oidc."deletedAt" IS NULL
            JOIN "GlobalOIDCProjectTeam" joined ON joined."globalOidcProjectId" = here."_id"
            WHERE here."projectId" = $1 AND here."isEnabled" AND here."deletedAt" IS NULL
            UNION ALL
            SELECT scim."_id", joined."teamId"
            FROM "ProjectSCIM" scim
            JOIN "Project" project
              ON project."_id" = scim."projectId"
             AND (NOT $4 OR project."planName" IN ('Scale', 'Enterprise'))
            JOIN "ProjectScimTeam" joined ON joined."projectScimId" = scim."_id"
            WHERE $3 AND scim."projectId" = $1 AND scim."enablePushGroups" IS NOT TRUE
              AND scim."deletedAt" IS NULL
            UNION ALL
            SELECT team."_id", team."_id"
            FROM "Team" team
            JOIN "MarketplaceSubscription" bought
              ON bought."projectId" = team."projectId" AND bought."marketplace" = 'Vercel'
             AND lower(bought."status") NOT IN ('cancelled', 'canceled')
             AND bought."deletedAt" IS NULL
            WHERE team."projectId" = $1 AND team."name" IN ('Admin', 'Members')
        ) joins
        JOIN "Team" team
          ON team."_id" = joins."teamId" AND team."projectId" = $1 AND team."deletedAt" IS NULL
        GROUP BY joins."signIn"
        HAVING NOT bool_or(team."_id" = $2)
    )"#;

/// Whether somebody who leaves `team_id`, the only team of `project_id` they are in, can be back in
/// the project without it, and so without what it blocks for them, as soon as they sign in or SCIM
/// updates them. SCIM counts as working where nobody handed over the server's `features`.
pub(crate) async fn comes_back_without(
    pool: Option<&PgPool>,
    project_id: &str,
    team_id: &str,
    features: Option<&dyn EnterpriseFeatures>,
    is_billing_enabled: bool,
) -> Result<bool, DbError> {
    let id = |text: &str| Uuid::parse_str(text.trim()).ok();
    let (Some(pool), Some(project), Some(team)) = (pool, id(project_id), id(team_id)) else {
        return Ok(false);
    };
    sqlx::query_scalar(COMES_BACK_WITHOUT)
        .bind(project)
        .bind(team)
        .bind(features.is_none_or(|features| features.is_feature_active(SCIM_FEATURE)))
        .bind(is_billing_enabled)
        .fetch_one(pool)
        .await
        .map_err(|err| PostgresErrorTranslator::translate_sqlx(&err, None))
}
