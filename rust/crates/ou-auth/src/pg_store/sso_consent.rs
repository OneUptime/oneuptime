//! Who lets which of a project's providers sign them in, on OneUptime's cloud
//! (`UserProjectSsoConsent`, [`crate::sso_consent`]).
//!
//! A link that asks for a consent, emailed or opened by a sign-in, is a row too, named by its token
//! and written as a deleted one: nothing that reads consents takes it for one, the release before
//! this included, and the daily cleanup of deleted rows takes those nobody answered.

use super::consents_from_before::{provider_of_one_from_before, IS_MEMBER};
use super::*;
use crate::sso_consent::{
    asked_since, AskedConsent, ConsentProvider, ProjectSsoConsent, OIDC, SAML,
};

/// The columns that name `provider`: a SAML one's (`projectSsoId`) and an OpenID Connect one's
/// (`projectOidcId`), one of which is empty. `None` for what is no provider's ID.
pub(super) fn provider_ids(provider: &ConsentProvider) -> Option<(Option<Uuid>, Option<Uuid>)> {
    let id = id_of(&provider.id)?;
    match provider.kind {
        SAML => Some((Some(id), None)),
        _ => Some((None, Some(id))),
    }
}

/// Whether the consent `c` names the provider `$3` (SAML) or `$4` (OpenID Connect).
const IS_FOR_PROVIDER: &str =
    r#"("projectSsoId" IS NOT DISTINCT FROM $3 AND "projectOidcId" IS NOT DISTINCT FROM $4)"#;

/// Holds the account `user` until `write` ends, or says that there is none. What ends an account's
/// consents writes the account first: one of the two waits here, and then finds what the other did.
async fn lock_account(write: &mut sqlx::PgConnection, user: Uuid) -> Result<bool, AuthError> {
    let account = sqlx::query(
        r#"SELECT 1 FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL FOR NO KEY UPDATE"#,
    );
    let account = account.bind(user).fetch_optional(write);
    Ok(account.await.map_err(failed)?.is_some())
}

impl PgIdentityStore {
    pub(super) async fn pg_find_project_sso_consent(
        &self,
        project_id: &str,
        user_id: &str,
        provider: &ConsentProvider,
    ) -> Result<Option<ProjectSsoConsent>, AuthError> {
        let (Some(project), Some(user), Some((saml, oidc))) =
            (id_of(project_id), id_of(user_id), provider_ids(provider))
        else {
            return Ok(None);
        };
        // One that names no provider is from before consents did.
        let (is_member, stands_for) = (IS_MEMBER, provider_of_one_from_before());
        let sql = format!(
            r#"SELECT c."isSecondStepPassed" FROM "UserProjectSsoConsent" c
               CROSS JOIN LATERAL (SELECT {is_member} AS "isMember") t
               WHERE c."projectId" = $1 AND c."userId" = $2 AND c."deletedAt" IS NULL
                 AND CASE
                     WHEN c."projectSsoId" IS NULL AND c."projectOidcId" IS NULL THEN
                         t."isMember" AND EXISTS (
                             SELECT 1 FROM {stands_for} p
                             WHERE p."saml" IS NOT DISTINCT FROM $3
                               AND p."oidc" IS NOT DISTINCT FROM $4)
                     ELSE c."projectSsoId" IS NOT DISTINCT FROM $3
                         AND c."projectOidcId" IS NOT DISTINCT FROM $4
                         AND c."providerFingerprint" = $5
                         AND (t."isMember" OR c."createdAt" > $6)
                     END
               ORDER BY c."isSecondStepPassed" DESC
               LIMIT 1"#
        );
        let found: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(project)
            .bind(user)
            .bind(saml)
            .bind(oidc)
            .bind(&provider.fingerprint)
            .bind(asked_since(Utc::now()))
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        Ok(found.map(|is_second_step_passed| ProjectSsoConsent {
            is_second_step_passed,
        }))
    }

    pub(super) async fn pg_ask_project_sso_consent(
        &self,
        asked: &AskedConsent,
    ) -> Result<(), AuthError> {
        let (Some(token), Some(project), Some(user), Some((saml, oidc))) = (
            id_of(&asked.token),
            id_of(&asked.project_id),
            id_of(&asked.user_id),
            provider_ids(&asked.provider),
        ) else {
            return Ok(());
        };
        sqlx::query(
            r#"INSERT INTO "UserProjectSsoConsent" ("_id", "projectId", "userId", "projectSsoId",
               "projectOidcId", "providerFingerprint", "version", "createdByActorType",
               "createdAt", "updatedAt", "deletedAt")
               VALUES ($1, $2, $3, $4, $5, $6, 1, $7, $8, $8, $8)"#,
        )
        .bind(token)
        .bind(project)
        .bind(user)
        .bind(saml)
        .bind(oidc)
        .bind(&asked.provider.fingerprint)
        .bind(SYSTEM_ACTOR)
        .bind(asked.asked_at)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    pub(super) async fn pg_find_asked_project_sso_consent(
        &self,
        token: &str,
    ) -> Result<Option<AskedConsent>, AuthError> {
        let Some(id) = id_of(token) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "projectId", "userId", "projectSsoId", "projectOidcId",
                   "providerFingerprint", "createdAt"
               FROM "UserProjectSsoConsent"
               WHERE "_id" = $1 AND "deletedAt" IS NOT NULL
                 AND "providerFingerprint" IS NOT NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let uuid = |column: &str| uuid_text(&row, column).map_err(failed);
        let (kind, provider) = match uuid("projectSsoId")? {
            Some(saml) => (SAML, Some(saml)),
            None => (OIDC, uuid("projectOidcId")?),
        };
        let (Some(provider), Some(project_id), Some(user_id)) =
            (provider, uuid("projectId")?, uuid("userId")?)
        else {
            return Ok(None);
        };
        Ok(Some(AskedConsent {
            token: id.to_string(),
            user_id,
            project_id,
            provider: ConsentProvider {
                kind,
                id: provider,
                fingerprint: text(&row, "providerFingerprint").map_err(failed)?,
            },
            asked_at: row.try_get("createdAt").map_err(failed)?,
        }))
    }

    pub(super) async fn pg_give_project_sso_consent(
        &self,
        project_id: &str,
        user_id: &str,
        provider: &ConsentProvider,
        is_second_step_passed: bool,
        spends: Option<&str>,
    ) -> Result<bool, AuthError> {
        let (Some(project), Some(user), Some((saml, oidc))) =
            (id_of(project_id), id_of(user_id), provider_ids(provider))
        else {
            return Ok(false);
        };
        let mut write = self.pool.begin().await.map_err(failed)?;
        if !lock_account(&mut write, user).await? {
            return Ok(false);
        }
        if let Some(token) = spends {
            let sql = format!(
                r#"DELETE FROM "UserProjectSsoConsent"
                   WHERE "projectId" = $1 AND "userId" = $2 AND {IS_FOR_PROVIDER}
                     AND "providerFingerprint" = $5 AND "_id" = $6 AND "deletedAt" IS NOT NULL
                     AND "createdAt" > $7"#
            );
            let spent = sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(project)
                .bind(user)
                .bind(saml)
                .bind(oidc)
                .bind(&provider.fingerprint)
                .bind(id_of(token))
                .bind(asked_since(Utc::now()))
                .execute(&mut *write)
                .await
                .map_err(failed)?;
            if spent.rows_affected() == 0 {
                return Ok(false);
            }
        }
        let sql = format!(
            r#"DELETE FROM "UserProjectSsoConsent"
               WHERE "projectId" = $1 AND "userId" = $2 AND {IS_FOR_PROVIDER}"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(project)
            .bind(user)
            .bind(saml)
            .bind(oidc)
            .execute(&mut *write)
            .await
            .map_err(failed)?;
        // Under an ID of its own: the link's was emailed.
        sqlx::query(
            r#"INSERT INTO "UserProjectSsoConsent" ("_id", "projectId", "userId", "projectSsoId",
               "projectOidcId", "providerFingerprint", "isSecondStepPassed", "version",
               "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, 1, $8, now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(user)
        .bind(saml)
        .bind(oidc)
        .bind(&provider.fingerprint)
        .bind(is_second_step_passed)
        .bind(SYSTEM_ACTOR)
        .execute(&mut *write)
        .await
        .map_err(failed)?;
        write.commit().await.map_err(failed)?;
        Ok(true)
    }
}
