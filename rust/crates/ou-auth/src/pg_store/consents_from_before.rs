//! What somebody agreed to before consents named their provider (release 19.1.0 and earlier, on
//! OneUptime's cloud): their project's single sign-on, whichever provider it was.
//!
//! They were asked about one that was there, so the consent is carried over to it, as it is set
//! up now, where it can be told which one that is ([`provider_of_one_from_before`]). A job writes
//! that down for everybody soon after the update (`ou_workers::executors::sso_consents`), and
//! until it has, a sign-in asks the same. From then on it is a consent like any other. One whose
//! provider cannot be told stands for none: its person is asked again.

use super::sso_consent::provider_ids;
use super::*;
use crate::sso_consent::{ConsentProvider, ProviderToConfirm};

/// No later than when everybody could first read how a consent that names no provider falls
/// short. Until then nobody had a reason to edit a provider, or to sign in through another one,
/// because of it: only a session from before it can choose between several.
const KNOWN_SINCE: &str = "TIMESTAMPTZ '2027-01-01T00:00:00Z'";

/// Whether the consent `c` is one from before.
const IS_FROM_BEFORE: &str = r#"(c."projectSsoId" IS NULL AND c."projectOidcId" IS NULL
    AND c."deletedAt" IS NULL)"#;

/// Whether the person of the consent `c` is in its project.
pub(super) const IS_MEMBER: &str = r#"EXISTS (
    SELECT 1 FROM "TeamMember" m
    WHERE m."projectId" = c."projectId" AND m."userId" = c."userId"
      AND m."hasAcceptedInvitation" = true AND m."deletedAt" IS NULL)"#;

/// How many providers, and how many people of one, are gone through at a time.
const PAGE: i64 = 100;

/// The provider that `c`, a consent from before, stands for: its `"saml"` or its `"oidc"` id, and
/// when it was last edited. No row when that cannot be told.
///
/// It was there when they agreed, and nobody has edited it since the later of that and
/// [`KNOWN_SINCE`]. Their first session since they agreed that names a provider says which one it
/// is, sessions through one added later left out. Where none names any, it is the only one that is
/// left from that time. A provider that was removed leaves no row: a session that names it says
/// that it is not the one that stayed.
pub(super) fn provider_of_one_from_before() -> String {
    let providers = |table: &str, ids: &str| {
        format!(
            r#"SELECT {ids}, "_id"::text AS "id", "createdAt", "updatedAt" FROM "{table}"
               WHERE "projectId" = c."projectId" AND "deletedAt" IS NULL"#
        )
    };
    let saml = providers("ProjectSSO", r#""_id" AS "saml", NULL::uuid AS "oidc""#);
    let oidc = providers("ProjectOIDC", r#"NULL::uuid AS "saml", "_id" AS "oidc""#);
    format!(
        r#"(WITH "provider" AS ({saml} UNION ALL {oidc}),
            "there" AS (SELECT * FROM "provider" WHERE "createdAt" <= c."createdAt"),
            "first" AS (
                SELECT lower(s."additionalInfo"->>'ssoProviderId') AS "id",
                       s."createdAt" <= {KNOWN_SINCE} AS "isFromBefore"
                FROM "UserSession" s
                WHERE s."userId" = c."userId" AND s."createdAt" >= c."createdAt"
                  AND lower(s."additionalInfo"->>'projectId') = c."projectId"::text
                  AND s."additionalInfo"->>'ssoProviderId' IS NOT NULL
                  AND NOT EXISTS (
                      SELECT 1 FROM "provider" later
                      WHERE later."createdAt" > c."createdAt"
                        AND later."id" = lower(s."additionalInfo"->>'ssoProviderId'))
                ORDER BY s."createdAt" LIMIT 1)
            SELECT p."saml", p."oidc", p."updatedAt"
            FROM "there" p LEFT JOIN "first" f ON true
            WHERE p."updatedAt" <= GREATEST(c."createdAt", {KNOWN_SINCE})
              AND COALESCE(f."id", p."id") = p."id"
              AND (f."isFromBefore" OR (SELECT count(*) FROM "there") = 1))"#
    )
}

/// Whether `c`, a consent from before, can be carried over: to a provider `p` that is
/// `is_wanted`, for which its person has no consent of its own yet.
fn can_be_carried_over(is_wanted: &str) -> String {
    let provider = provider_of_one_from_before();
    format!(
        r#"({IS_MEMBER} AND EXISTS (
               SELECT 1 FROM {provider} p
               WHERE {is_wanted} AND NOT EXISTS (
                   SELECT 1 FROM "UserProjectSsoConsent" own
                   WHERE own."userId" = c."userId" AND own."deletedAt" IS NULL
                     AND own."projectSsoId" IS NOT DISTINCT FROM p."saml"
                     AND own."projectOidcId" IS NOT DISTINCT FROM p."oidc")))"#
    )
}

/// A provider of a project that has consents from before, as the job comes by it.
#[derive(Debug, Clone)]
pub struct ProviderOfConsentsFromBefore {
    /// Its id, which the next ones are asked for after.
    pub id: Uuid,
    project: Uuid,
    is_saml: bool,
    /// When it was last edited: the settings read after this are still its own while this stays.
    edited_at: DateTime<Utc>,
}

impl PgIdentityStore {
    /// The next providers, by their ids, whose projects have consents from before: those after
    /// `after`.
    ///
    /// # Errors
    ///
    /// When the database cannot be read.
    pub async fn providers_of_consents_from_before(
        &self,
        after: Uuid,
    ) -> Result<Vec<ProviderOfConsentsFromBefore>, AuthError> {
        let sql = format!(
            r#"SELECT p."_id", p."projectId", p."isSaml", p."updatedAt" FROM (
                   SELECT "_id", "projectId", true AS "isSaml", "updatedAt", "deletedAt"
                   FROM "ProjectSSO"
                   UNION ALL
                   SELECT "_id", "projectId", false, "updatedAt", "deletedAt" FROM "ProjectOIDC"
               ) p
               WHERE p."_id" > $1 AND p."deletedAt" IS NULL AND EXISTS (
                   SELECT 1 FROM "UserProjectSsoConsent" c
                   WHERE c."projectId" = p."projectId" AND {IS_FROM_BEFORE})
               ORDER BY p."_id" LIMIT {PAGE}"#
        );
        let found: Vec<(Uuid, Uuid, bool, DateTime<Utc>)> =
            sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(after)
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?;
        Ok(found
            .into_iter()
            .map(
                |(id, project, is_saml, edited_at)| ProviderOfConsentsFromBefore {
                    id,
                    project,
                    is_saml,
                    edited_at,
                },
            )
            .collect())
    }

    /// Carries the consents from before that stand for `provider` over to it, as it is set up
    /// now, and answers how many. Each keeps when it was given, and that no second step was asked
    /// for. Safe to run twice, and on two servers at once.
    ///
    /// # Errors
    ///
    /// When the database cannot be read or written.
    pub async fn carry_over_consents_from_before(
        &self,
        provider: &ProviderOfConsentsFromBefore,
    ) -> Result<u64, AuthError> {
        // A provider that is switched off, or whose project is blocked, may sign people in again.
        let (id, is_read_for) = (provider.id.to_string(), ProviderUse::SignOut);
        let as_it_is = if provider.is_saml {
            let found = self.pg_find_saml_provider(&id, is_read_for).await?;
            found.as_ref().map(ProviderToConfirm::from)
        } else {
            let found = self.pg_find_oidc_provider(&id, is_read_for).await?;
            found.as_ref().map(ProviderToConfirm::from)
        };
        // Removed meanwhile.
        let Some(as_it_is) = as_it_is else {
            return Ok(0);
        };
        let sql = format!(
            r#"SELECT DISTINCT c."userId" FROM "UserProjectSsoConsent" c
               WHERE c."projectId" = $1 AND c."userId" > $2 AND {IS_FROM_BEFORE}
               ORDER BY c."userId" LIMIT {PAGE}"#
        );
        let (mut carried_over, mut after) = (0, Uuid::nil());
        loop {
            let people: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(provider.project)
                .bind(after)
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?;
            let Some(last) = people.last() else {
                return Ok(carried_over);
            };
            after = *last;
            carried_over += self
                .carry_over_consents_of(&people, provider, &as_it_is.consent)
                .await?;
        }
    }

    async fn carry_over_consents_of(
        &self,
        people: &[Uuid],
        provider: &ProviderOfConsentsFromBefore,
        as_it_is: &ConsentProvider,
    ) -> Result<u64, AuthError> {
        let Some((saml, oidc)) = provider_ids(as_it_is) else {
            return Ok(0);
        };
        let mut write = self.pool.begin().await.map_err(failed)?;
        // Whatever gives or ends a consent holds its account too. Nobody waits for the other:
        // who is held now is left to the next run.
        let held: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "User" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL
               ORDER BY "_id" FOR NO KEY UPDATE SKIP LOCKED"#,
        )
        .bind(people)
        .fetch_all(&mut *write)
        .await
        .map_err(failed)?;
        let can_be = can_be_carried_over(
            r#"p."saml" IS NOT DISTINCT FROM $3 AND p."oidc" IS NOT DISTINCT FROM $4
               AND p."updatedAt" = $6"#,
        );
        let sql = format!(
            r#"UPDATE "UserProjectSsoConsent"
               SET "projectSsoId" = $3, "projectOidcId" = $4, "providerFingerprint" = $5,
                   "updatedAt" = now()
               WHERE "_id" IN (
                   SELECT DISTINCT ON (c."userId") c."_id" FROM "UserProjectSsoConsent" c
                   WHERE c."projectId" = $1 AND c."userId" = ANY($2)
                     AND {IS_FROM_BEFORE} AND {can_be}
                   ORDER BY c."userId", c."createdAt", c."_id")"#
        );
        let carried_over = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(provider.project)
            .bind(held)
            .bind(saml)
            .bind(oidc)
            .bind(&as_it_is.fingerprint)
            .bind(provider.edited_at)
            .execute(&mut *write)
            .await
            .map_err(failed)?;
        write.commit().await.map_err(failed)?;
        Ok(carried_over.rows_affected())
    }

    /// Ends the consents from before that stand for no provider, or for one that their person has
    /// a consent for already, and answers how many. Their people were asked again as it is: this
    /// keeps one from standing for a provider after all once the row of another is gone.
    ///
    /// # Errors
    ///
    /// When the database cannot be read or written.
    pub async fn end_consents_from_before(&self) -> Result<u64, AuthError> {
        let can_be = can_be_carried_over("true");
        let sql = format!(
            r#"UPDATE "UserProjectSsoConsent" SET "deletedAt" = now(), "updatedAt" = now()
               WHERE "deletedAt" IS NULL AND "_id" IN (
                   SELECT c."_id" FROM "UserProjectSsoConsent" c
                   WHERE {IS_FROM_BEFORE} AND NOT {can_be} LIMIT {PAGE})"#
        );
        let mut ended = 0;
        loop {
            let page = sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).execute(&self.pool);
            match page.await.map_err(failed)?.rows_affected() {
                0 => return Ok(ended),
                more => ended += more,
            }
        }
    }

    /// Whether there are consents from before.
    ///
    /// # Errors
    ///
    /// When the database cannot be read.
    pub async fn has_consents_from_before(&self) -> Result<bool, AuthError> {
        let sql = format!(
            r#"SELECT EXISTS (SELECT 1 FROM "UserProjectSsoConsent" c WHERE {IS_FROM_BEFORE})"#
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_one(&self.pool)
            .await
            .map_err(failed)
    }
}
