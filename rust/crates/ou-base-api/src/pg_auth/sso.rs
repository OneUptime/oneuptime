//! Whether a person's SSO sign-in lets them into a project that asks for one, as
//! `UserMiddleware.isSsoSatisfiedForProject` answers: a sign-in through one of the project's
//! own providers (an `sso-*` cookie, or the `x-sso-tokens` header), still on and not ended
//! since; or through one of the server's providers (the `global-sso-token` cookie, or the
//! `x-global-sso-token` header) that governs the project. A project that names the provider
//! to sign in with takes only that one.

use super::PgAuthResolver;
use crate::auth::{node_header, request_cookies, SsoCheckStatus, SsoEvidence, SsoShown};
use crate::session_token::{decode_sso_sign_in, is_uuid_text, SsoSignIn, SSO_PROVIDER_TYPES};
use crate::signing_key::database_error;
use chrono::{DateTime, Utc};
use http::HeaderMap;
use ou_db_pg::DbError;
use serde_json::{Map, Value};
use std::collections::HashMap;

/// `PROJECT_SSO_PROVIDER_STANDING_CACHE_TTL_MS`, `GLOBAL_SSO_AUTHORIZATION_CACHE_TTL_MS`.
const PROVIDER_TTL_MS: i64 = 60_000;
/// `CookieUtil.getSSOKey()`: the cookies of a project's sign-ins start so.
const PROJECT_SSO_COOKIE_PREFIX: &str = "sso-";
/// `CookieUtil.getGlobalSSOKey()`.
const GLOBAL_SSO_COOKIE: &str = "global-sso-token";
/// `LIMIT_PER_PROJECT`.
const LIMIT_PER_PROJECT: i64 = 10_000;

/// `ProjectSsoProviderStandingValue`: whether a project's provider is on, and since when the
/// sign-ins it gave before are ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProviderStanding {
    is_on: bool,
    sign_ins_ended_at_ms: Option<i64>,
}

/// `GlobalProviderTrust`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GlobalTrust {
    is_usable: bool,
    restrict_to_attached_projects: bool,
    sign_ins_ended_at_ms: Option<i64>,
}

/// `GlobalProviderAttachments`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Attachments {
    has_any_attachment_rows: bool,
    enabled_project_ids: Vec<String>,
}

/// `SsoSignInsEnded.doesProviderVouchFor`.
fn does_vouch_for(is_on: bool, ended_at_ms: Option<i64>, issued_at_ms: Option<f64>) -> bool {
    is_on
        && ended_at_ms.is_none_or(|ended| issued_at_ms.is_some_and(|issued| issued > ended as f64))
}

/// `isSsoProviderSatisfied`: the provider the project names, when it names one.
fn is_provider_satisfied(sign_in: &SsoSignIn, pinned: Option<&str>) -> bool {
    pinned.is_none_or(|pinned| sign_in.sso_provider_id.as_deref() == Some(pinned))
}

fn is_global_kind(sign_in: &SsoSignIn) -> bool {
    matches!(
        sign_in.sso_provider_type.as_deref(),
        Some("GlobalSSO" | "GlobalOIDC")
    )
}

/// `McpOAuthSso.toEvidence`: the sign-in's provider and when it lapses. One that names no kind of
/// provider OneUptime knows, or cannot say when it lapses, is no evidence.
fn to_evidence(sign_in: SsoSignIn, captured_at: Option<DateTime<Utc>>) -> Option<SsoEvidence> {
    let provider_type = sign_in
        .sso_provider_type
        .filter(|kind| SSO_PROVIDER_TYPES.contains(&kind.as_str()))?;
    Some(SsoEvidence {
        provider_type,
        provider_id: sign_in.sso_provider_id.filter(|id| is_uuid_text(id)),
        expires_at: DateTime::from_timestamp_millis(sign_in.expires_at_ms? as i64)?,
        captured_at,
    })
}

impl PgAuthResolver {
    /// `McpOAuthSso.getRequirement`: the provider a person has to have signed in with for the
    /// project (`Some(None)`: any of them), and `None` where they need not have at all. The
    /// project's own switch asks everybody; the server's, everybody but master admins.
    async fn sso_requirement(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Option<Option<String>>, DbError> {
        let access = self.project_access(project_id).await?;
        let is_asked = access.as_ref().is_some_and(|a| a.require_sso_for_login)
            || (self.global_require_sso().await?
                && !self.account_standing(user_id).await?.is_master_admin);
        Ok(is_asked.then(|| access.and_then(|a| a.require_sso_with_provider_id)))
    }

    /// `sso_shown`: the sign-in the request satisfies the project's requirement with, copied.
    pub(super) async fn sign_in_shown(
        &self,
        user_id: &str,
        project_id: &str,
        headers: &HeaderMap,
    ) -> Result<SsoShown, DbError> {
        let Some(pinned) = self.sso_requirement(user_id, project_id).await? else {
            return Ok(SsoShown::NotAsked);
        };
        let sign_in = self
            .sign_in_that_satisfies(headers, project_id, user_id, pinned.as_deref())
            .await?;
        let captured_at = DateTime::from_timestamp_millis(self.now_ms());
        Ok(sign_in
            .and_then(|sign_in| to_evidence(sign_in, captured_at))
            .map_or(SsoShown::Awaited, SsoShown::Shown))
    }

    /// `is_sso_satisfied_by`: the copy has not lapsed, is of the provider the project names when
    /// it names one, and that provider still vouches for it - on, and not turned off since the
    /// copy was made, as the sign-in was given before then.
    pub(super) async fn is_evidence_satisfied(
        &self,
        user_id: &str,
        project_id: &str,
        evidence: Option<&SsoEvidence>,
    ) -> Result<bool, DbError> {
        let Some(pinned) = self.sso_requirement(user_id, project_id).await? else {
            return Ok(true);
        };
        let Some(evidence) =
            evidence.filter(|evidence| evidence.expires_at.timestamp_millis() > self.now_ms())
        else {
            return Ok(false);
        };
        let sign_in = SsoSignIn {
            user_id: user_id.to_string(),
            project_id: Some(project_id.to_string()),
            sso_provider_id: evidence.provider_id.clone(),
            sso_provider_type: Some(evidence.provider_type.clone()),
            issued_at_ms: evidence
                .captured_at
                .map(|captured| captured.timestamp_millis() as f64),
            expires_at_ms: None,
        };
        if !is_provider_satisfied(&sign_in, pinned.as_deref()) {
            return Ok(false);
        }
        if is_global_kind(&sign_in) {
            self.does_global_provider_govern(&sign_in, project_id).await
        } else {
            self.does_project_provider_vouch(&sign_in, project_id).await
        }
    }

    /// `check_project_sso`: a master admin is not held to the server's own Require SSO to Sign
    /// In, only to a project's.
    pub(super) async fn sso_status(
        &self,
        user_id: &str,
        project_id: &str,
        headers: &HeaderMap,
    ) -> Result<SsoCheckStatus, DbError> {
        let access = self.project_access(project_id).await?;
        let project_asks = access.as_ref().is_some_and(|a| a.require_sso_for_login);
        if !project_asks && self.account_standing(user_id).await?.is_master_admin {
            return Ok(SsoCheckStatus::Satisfied);
        }
        let pinned = access.and_then(|a| a.require_sso_with_provider_id);
        let sign_in = self
            .sign_in_that_satisfies(headers, project_id, user_id, pinned.as_deref())
            .await?;
        Ok(if sign_in.is_some() {
            SsoCheckStatus::Satisfied
        } else {
            SsoCheckStatus::Awaited
        })
    }

    /// `answerIsSsoSatisfiedForProject`: the sign-in that lets them in, a project's own first (a
    /// failure to read its provider is answered only when the server's does not let them in
    /// either).
    async fn sign_in_that_satisfies(
        &self,
        headers: &HeaderMap,
        project_id: &str,
        user_id: &str,
        pinned: Option<&str>,
    ) -> Result<Option<SsoSignIn>, DbError> {
        let now_ms = self.now_ms();
        let mut lookup_error = None;
        let project_sign_in = self
            .project_sign_ins(headers, now_ms)
            .remove(project_id)
            .filter(|sign_in| {
                !is_global_kind(sign_in)
                    && sign_in.project_id.as_deref() == Some(project_id)
                    && sign_in.user_id == user_id
                    && is_provider_satisfied(sign_in, pinned)
            });
        if let Some(sign_in) = project_sign_in {
            match self.does_project_provider_vouch(&sign_in, project_id).await {
                Ok(true) => return Ok(Some(sign_in)),
                Ok(false) => {}
                Err(error) => lookup_error = Some(error),
            }
        }
        let global_sign_in = self
            .global_sign_in(headers, now_ms)
            .filter(|sign_in| sign_in.user_id == user_id && is_provider_satisfied(sign_in, pinned));
        if let Some(sign_in) = global_sign_in {
            if self
                .does_global_provider_govern(&sign_in, project_id)
                .await?
            {
                return Ok(Some(sign_in));
            }
        }
        lookup_error.map_or(Ok(None), Err)
    }

    /// `getSsoTokens`: the project sign-ins the request carries, by the project each is for;
    /// the header's, for the project it files each under, over the cookies'.
    fn project_sign_ins(&self, headers: &HeaderMap, now_ms: i64) -> HashMap<String, SsoSignIn> {
        let decode = |token: &str| decode_sso_sign_in(token, &self.signing_key, now_ms).ok();
        let mut sign_ins = HashMap::new();
        for (name, value) in request_cookies(headers) {
            if !name.starts_with(PROJECT_SSO_COOKIE_PREFIX) {
                continue;
            }
            if let Some(sign_in) = decode(&value) {
                if let Some(project_id) = sign_in.project_id.clone() {
                    sign_ins.insert(project_id, sign_in);
                }
            }
        }
        let header = node_header(headers, "x-sso-tokens")
            .and_then(|text| serde_json::from_str::<Map<String, Value>>(&text).ok())
            .unwrap_or_default();
        for (project_id, token) in header {
            let sign_in = token
                .as_str()
                .and_then(decode)
                .filter(|sign_in| sign_in.project_id.as_deref() == Some(project_id.as_str()));
            if let Some(sign_in) = sign_in {
                sign_ins.insert(project_id, sign_in);
            }
        }
        sign_ins
    }

    /// `getGlobalSsoTokenData`: the server's sign-in, by its cookie or else its header.
    fn global_sign_in(&self, headers: &HeaderMap, now_ms: i64) -> Option<SsoSignIn> {
        let token = request_cookies(headers)
            .into_iter()
            .find(|(name, value)| name == GLOBAL_SSO_COOKIE && !value.is_empty())
            .map(|(_, value)| value)
            .or_else(|| {
                node_header(headers, "x-global-sso-token").filter(|value| !value.is_empty())
            })?;
        decode_sso_sign_in(&token, &self.signing_key, now_ms)
            .ok()
            .filter(is_global_kind)
    }

    /// `isProjectScopedSsoSignInAuthorizedForProject`: the project's provider that gave it is
    /// still on, and has not ended its sign-ins since.
    async fn does_project_provider_vouch(
        &self,
        sign_in: &SsoSignIn,
        project_id: &str,
    ) -> Result<bool, DbError> {
        let Some(provider_id) = sign_in
            .sso_provider_id
            .as_deref()
            .filter(|id| is_uuid_text(id))
        else {
            return Ok(false);
        };
        let table = match sign_in.sso_provider_type.as_deref() {
            Some("ProjectSSO") => "ProjectSSO",
            Some("ProjectOIDC") => "ProjectOIDC",
            _ => return Ok(false),
        };
        let key = format!(
            "{}:{table}:{}",
            project_id.to_lowercase(),
            provider_id.to_lowercase()
        );
        let pool = self.pool.clone();
        let (provider, project) = (provider_id.to_string(), project_id.to_string());
        let standing = self
            .provider_standing
            .get_or_load(
                &key,
                "",
                self.clock_fn(),
                |_| Some(PROVIDER_TTL_MS),
                async move {
                    let query = format!(
                        r#"SELECT "isEnabled", "signInsEndedAt" FROM "{table}"
                    WHERE "_id" = $1::uuid AND "projectId" = $2::uuid AND "deletedAt" IS NULL
                    ORDER BY "createdAt" DESC, "_id" ASC LIMIT 1"#
                    );
                    let row: Option<(bool, Option<DateTime<Utc>>)> =
                        sqlx::query_as(sqlx::AssertSqlSafe(query.as_str()))
                            .bind(provider)
                            .bind(project)
                            .fetch_optional(&pool)
                            .await
                            .map_err(database_error)?;
                    Ok(ProviderStanding {
                        is_on: row.is_some_and(|(enabled, _)| enabled),
                        sign_ins_ended_at_ms: row
                            .and_then(|(_, ended)| ended)
                            .map(|ended| ended.timestamp_millis()),
                    })
                },
            )
            .await?;
        Ok(does_vouch_for(
            standing.is_on,
            standing.sign_ins_ended_at_ms,
            sign_in.issued_at_ms,
        ))
    }

    /// `isGlobalSsoTokenAuthorizedForProject`: the server's provider that gave it is usable,
    /// has not ended its sign-ins since, and governs the project (every project, unless it is
    /// kept to the projects attached to it).
    async fn does_global_provider_govern(
        &self,
        sign_in: &SsoSignIn,
        project_id: &str,
    ) -> Result<bool, DbError> {
        let Some(provider_id) = sign_in.sso_provider_id.clone().filter(|id| !id.is_empty()) else {
            return Ok(false);
        };
        // Node looks the provider up by the id as it is, and its query refuses one that is
        // not a UUID (`UUIDColumnFilter`), so the request is answered 400.
        if !is_uuid_text(&provider_id) {
            return Err(DbError::BadData(format!(
                "Invalid ID for \"_id\" in the query: {}. An ID is a UUID, such as \"550e8400-e29b-41d4-a716-446655440000\".",
                Value::from(provider_id)
            )));
        }
        let (kind, table, link_table, link_column) =
            if sign_in.sso_provider_type.as_deref() == Some("GlobalOIDC") {
                ("oidc", "GlobalOIDC", "GlobalOIDCProject", "globalOidcId")
            } else {
                ("sso", "GlobalSSO", "GlobalSSOProject", "globalSsoId")
            };
        let key = format!("{kind}:{provider_id}");
        let pool = self.pool.clone();
        let id = provider_id.clone();
        let trust = self
            .global_trust
            .get_or_load(
                &key,
                "",
                self.clock_fn(),
                |_| Some(PROVIDER_TTL_MS),
                async move {
                    let query = format!(
                        r#"SELECT "isEnabled", "restrictToAttachedProjects", "signInsEndedAt"
                    FROM "{table}" WHERE "_id" = $1::uuid AND "deletedAt" IS NULL
                    ORDER BY "createdAt" DESC, "_id" ASC LIMIT 1"#
                    );
                    let row: Option<(bool, bool, Option<DateTime<Utc>>)> =
                        sqlx::query_as(sqlx::AssertSqlSafe(query.as_str()))
                            .bind(id)
                            .fetch_optional(&pool)
                            .await
                            .map_err(database_error)?;
                    Ok(GlobalTrust {
                        is_usable: row.is_some_and(|(enabled, _, _)| enabled),
                        restrict_to_attached_projects: row.is_some_and(|(_, restrict, _)| restrict),
                        sign_ins_ended_at_ms: row
                            .and_then(|(_, _, ended)| ended)
                            .map(|ended| ended.timestamp_millis()),
                    })
                },
            )
            .await?;
        if !trust.is_usable
            || !does_vouch_for(true, trust.sign_ins_ended_at_ms, sign_in.issued_at_ms)
        {
            return Ok(false);
        }
        if !trust.restrict_to_attached_projects {
            return Ok(true);
        }
        let pool = self.pool.clone();
        let attachments = self
            .global_attachments
            .get_or_load(
                &key,
                "",
                self.clock_fn(),
                |_| Some(PROVIDER_TTL_MS),
                async move {
                    let query = format!(
                        r#"SELECT "projectId"::text, "isEnabled" FROM "{link_table}"
                    WHERE "{link_column}" = $1::uuid AND "deletedAt" IS NULL
                    ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#
                    );
                    let rows: Vec<(String, bool)> =
                        sqlx::query_as(sqlx::AssertSqlSafe(query.as_str()))
                            .bind(provider_id)
                            .bind(LIMIT_PER_PROJECT)
                            .fetch_all(&pool)
                            .await
                            .map_err(database_error)?;
                    Ok(Attachments {
                        has_any_attachment_rows: !rows.is_empty(),
                        enabled_project_ids: rows
                            .into_iter()
                            .filter(|(_, enabled)| *enabled)
                            .map(|(project, _)| project)
                            .collect(),
                    })
                },
            )
            .await?;
        Ok(!attachments.has_any_attachment_rows
            || attachments
                .enabled_project_ids
                .iter()
                .any(|id| id == project_id))
    }
}
