//! Whether a person, their session and a project may go on, read and kept as Node keeps
//! them: `UserService.getAccountStanding`, `UserSessionService.isSessionLive`,
//! `ProjectService.readAccessRules`, `GlobalConfigService.getRequireSsoForLogin` and
//! `ProjectService.getCurrentPlan`; and a session's access token read as
//! `UserMiddleware.readRequestSession` reads it.

use super::PgAuthResolver;
use crate::auth::{ProjectAuthState, ProjectPlan, UserSessionClaims};
use crate::session_length::session_end_reached_by;
use crate::session_token::{decode_session_token, SessionToken};
use crate::signing_key::database_error;
use ou_auth::session_length::{SessionEndReason, SessionLengths};
use ou_auth::AuthError;
use ou_db_pg::{DbError, PlanType};

/// `ACCOUNT_STANDING_CACHE_TTL_MS`.
const ACCOUNT_STANDING_TTL_MS: i64 = 60_000;
/// `LIVE_SESSION_CACHE_TTL_MS`.
const LIVE_SESSION_TTL_MS: i64 = 60_000;
/// `ENDED_SESSION_CACHE_TTL_MS`: as long as any access token of a session can live.
const ENDED_SESSION_TTL_MS: i64 = 15 * 60_000;
/// How long a project's access rules, its sign-in rules and its plan are kept.
const PROJECT_TTL_MS: i64 = 60_000;
/// How long the server's own Require SSO to Sign In is kept.
const REQUIRE_SSO_TTL_MS: i64 = 60_000;

/// What `resolve_user_session` answers for every token it cannot use; the pipeline answers
/// them all in one message.
const INVALID_TOKEN_MESSAGE: &str = "AccessToken is invalid or expired. Please refresh your token.";

/// `AccountStanding`: whether a person is blocked, and whether they are a master admin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AccountStanding {
    pub(crate) is_blocked: bool,
    pub(crate) is_master_admin: bool,
}

/// `SessionStanding`: whether a session goes on, and whose it is (lower-cased).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionStanding {
    pub(crate) is_live: bool,
    pub(crate) user_key: String,
}

/// A project's row, as far as the checks read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectAccess {
    pub(crate) is_blocked: bool,
    pub(crate) require_sso_for_login: bool,
    pub(crate) require_sso_with_provider_id: Option<String>,
    pub(crate) plan_id: Option<String>,
    pub(crate) subscription_status: Option<String>,
    pub(crate) metered_subscription_status: Option<String>,
}

/// The columns of `ProjectAccess`, in its order.
type ProjectRow = (
    bool,
    bool,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// `ProjectBillingRefusals.noPlanYet`.
const NO_PLAN_YET_MESSAGE: &str = "This project has no plan yet, so OneUptime cannot tell what it may use. Choose a plan in Project Settings > Billing and Invoices > Billing.";

fn invalid_token() -> DbError {
    DbError::NotAuthenticated(INVALID_TOKEN_MESSAGE.to_string())
}

/// What a request is answered when the session lengths cannot be read: the error their source
/// gave, as Node's middleware sends what `EnterpriseEdition.getUserSessionLengths` threw.
fn lengths_unread(error: AuthError) -> DbError {
    match error {
        AuthError::BadData(message) | AuthError::Refused { message, .. } => {
            DbError::BadData(message)
        }
        AuthError::NotAuthenticated(message) => DbError::NotAuthenticated(message),
        AuthError::Forbidden(message) => DbError::Forbidden(message),
        AuthError::NotFound(message) => DbError::NotFound(message),
        AuthError::Conflict(message) => DbError::Conflict(message),
        AuthError::NotAuthorized(message) => DbError::NotAuthorized(message),
        AuthError::TooManyRequests(message) => DbError::TooManyRequests(message),
        AuthError::Internal(message) => DbError::Database(message),
        AuthError::ServiceUnavailable(message) => DbError::ServiceUnavailable(message),
        AuthError::QueryTimeout(message) => DbError::QueryTimeout(message),
        AuthError::Thrown { error, .. } => lengths_unread(*error),
    }
}

/// Whether a project's subscription, or its metered one, is unpaid (`getCurrentPlan`).
fn is_unpaid(access: &ProjectAccess) -> bool {
    !is_subscription_active(access.subscription_status.as_deref())
        || !is_subscription_active(access.metered_subscription_status.as_deref())
}

/// `SubscriptionStatusUtil.isSubscriptionActive`: no status, or one Stripe still collects on.
pub(crate) fn is_subscription_active(status: Option<&str>) -> bool {
    match status {
        None | Some("") => true,
        Some(status) => matches!(status, "active" | "trialing" | "past_due"),
    }
}

impl PgAuthResolver {
    /// `UserMiddleware.readRequestSession`: the token must verify and be a session's; the
    /// session must not have outlived its length (Enterprise Edition); a blocked person is
    /// answered as blocked (the pipeline asks next), before their session is looked at; and the
    /// session must still be live and theirs. A master admin is one the token names and the
    /// database still holds.
    pub(super) async fn read_request_session(
        &self,
        raw_token: &str,
    ) -> Result<UserSessionClaims, DbError> {
        let now_ms = self.now_ms();
        let token =
            decode_session_token(raw_token, &self.signing_key, now_ms).map_err(|refusal| {
                tracing::debug!(?refusal, "An access token was refused.");
                invalid_token()
            })?;
        if let Some(reason) = self.session_length_end_reason(&token, now_ms).await? {
            tracing::debug!(
                reason = reason.revoked_reason(),
                "The session this access token belongs to has reached the server's session length or idle timeout."
            );
            return Err(invalid_token());
        }
        let account = self.account_standing(&token.user_id).await?;
        let claims = UserSessionClaims {
            user_id: token.user_id.clone(),
            session_id: Some(token.session_id.clone()),
            is_master_admin: token.is_master_admin && account.is_master_admin,
            exp: token.exp,
        };
        if !account.is_blocked && !self.is_session_live(&token).await? {
            return Err(invalid_token());
        }
        Ok(claims)
    }

    /// `UserMiddleware.getSessionLengthEndReason`: why the server's session lengths, as they are
    /// now, have ended the session a token belongs to, or `None`. A token that does not say when
    /// its session began is held to its own expiry; no lengths set holds it to none. Lengths that
    /// cannot be read are an error, never a pass.
    async fn session_length_end_reason(
        &self,
        token: &SessionToken,
        now_ms: i64,
    ) -> Result<Option<SessionEndReason>, DbError> {
        let (Some(signed_in_at_ms), Some(source)) = (token.signed_in_at_ms, &self.session_lengths)
        else {
            return Ok(None);
        };
        let lengths = source
            .user_session_lengths()
            .await
            .map_err(lengths_unread)?
            .and_then(SessionLengths::limits);
        Ok(lengths.and_then(|lengths| {
            session_end_reached_by(
                signed_in_at_ms,
                token.last_active_at_ms,
                token.is_global_login,
                Some(&lengths),
                now_ms,
            )
        }))
    }

    /// `UserService.getAccountStanding`: one that is not there is neither blocked nor a master
    /// admin.
    pub(super) async fn account_standing(&self, user_id: &str) -> Result<AccountStanding, DbError> {
        let key = user_id.to_lowercase();
        let timed_pool = self.timed_pool.clone();
        let id = user_id.to_string();
        self.accounts
            .get_or_load(
                &key,
                &key,
                self.clock_fn(),
                |_| Some(ACCOUNT_STANDING_TTL_MS),
                async move {
                    let row: Option<(bool, bool)> = timed_pool
                        .execute_with(move |conn| {
                            Box::pin(async move {
                                sqlx::query_as(
                                    r#"SELECT "isBlocked", "isMasterAdmin" FROM "User"
                                    WHERE "_id" = $1::uuid AND "deletedAt" IS NULL"#,
                                )
                                .bind(id)
                                .fetch_optional(conn)
                                .await
                            })
                        })
                        .await
                        .map_err(database_error)?;
                    Ok(AccountStanding {
                        is_blocked: row.is_some_and(|(blocked, _)| blocked),
                        is_master_admin: row.is_some_and(|(_, admin)| admin),
                    })
                },
            )
            .await
    }

    /// `UserSessionService.isSessionLive`: the session is there, not revoked, and the person's.
    async fn is_session_live(&self, token: &SessionToken) -> Result<bool, DbError> {
        let key = token.session_id.to_lowercase();
        let user_key = token.user_id.to_lowercase();
        let timed_pool = self.timed_pool.clone();
        let id = key.clone();
        let standing = self
            .sessions
            .get_or_load(
                &key,
                &user_key,
                self.clock_fn(),
                |standing: &SessionStanding| {
                    Some(if standing.is_live {
                        LIVE_SESSION_TTL_MS
                    } else {
                        ENDED_SESSION_TTL_MS
                    })
                },
                async move {
                    let row: Option<(String, bool)> = timed_pool
                        .execute_with(move |conn| {
                            Box::pin(async move {
                                sqlx::query_as(
                                    r#"SELECT "userId"::text, "isRevoked" FROM "UserSession"
                                    WHERE "_id" = $1::uuid AND "deletedAt" IS NULL"#,
                                )
                                .bind(id)
                                .fetch_optional(conn)
                                .await
                            })
                        })
                        .await
                        .map_err(database_error)?;
                    Ok(SessionStanding {
                        is_live: row.as_ref().is_some_and(|(_, revoked)| !revoked),
                        user_key: row.map(|(user, _)| user.to_lowercase()).unwrap_or_default(),
                    })
                },
            )
            .await?;
        Ok(standing.is_live && standing.user_key == user_key)
    }

    /// A project's row (`ProjectService.readAccessRules`, and the plan `getCurrentPlan` reads),
    /// kept while it is there.
    pub(super) async fn project_access(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectAccess>, DbError> {
        let key = project_id.to_lowercase();
        let timed_pool = self.timed_pool.clone();
        let id = project_id.to_string();
        self.projects
            .get_or_load(
                &key,
                "",
                self.clock_fn(),
                |access: &Option<ProjectAccess>| access.as_ref().map(|_| PROJECT_TTL_MS),
                async move {
                    let row: Option<ProjectRow> = timed_pool
                        .execute_with(move |conn| {
                            Box::pin(async move {
                                sqlx::query_as(
                                    r#"SELECT "isBlocked", "requireSsoForLogin",
                                        "requireSsoWithSsoProviderId"::text,
                                        "paymentProviderPlanId", "paymentProviderSubscriptionStatus",
                                        "paymentProviderMeteredSubscriptionStatus"
                                    FROM "Project" WHERE "_id" = $1::uuid AND "deletedAt" IS NULL"#,
                                )
                                .bind(id)
                                .fetch_optional(conn)
                                .await
                            })
                        })
                        .await
                        .map_err(database_error)?;
                    Ok(row.map(
                        |(blocked, sso, provider, plan, status, metered)| ProjectAccess {
                            is_blocked: blocked,
                            require_sso_for_login: sso,
                            require_sso_with_provider_id: provider,
                            plan_id: plan,
                            subscription_status: status,
                            metered_subscription_status: metered,
                        },
                    ))
                },
            )
            .await
    }

    /// `GlobalConfigService.getRequireSsoForLogin`: the server's own Require SSO to Sign In.
    pub(super) async fn global_require_sso(&self) -> Result<bool, DbError> {
        let timed_pool = self.timed_pool.clone();
        self.require_sso
            .get_or_load(
                "global",
                "",
                self.clock_fn(),
                |_| Some(REQUIRE_SSO_TTL_MS),
                async move {
                    let flag: Option<Option<bool>> = timed_pool
                        .execute_with(|conn| {
                            Box::pin(async move {
                                sqlx::query_scalar(
                                    r#"SELECT "requireSsoForLogin" FROM "GlobalConfig"
                                    WHERE "_id" = '00000000-0000-0000-0000-000000000000'
                                      AND "deletedAt" IS NULL"#,
                                )
                                .fetch_optional(conn)
                                .await
                            })
                        })
                        .await
                        .map_err(database_error)?;
                    Ok(flag.flatten().unwrap_or(false))
                },
            )
            .await
    }

    /// What the pipeline needs of a project: whether it is blocked, whether it asks for SSO
    /// (its own rule, or the server's), and, when billing is on, its plan.
    ///
    /// A plan that cannot be read (no plan yet, or one `SUBSCRIPTION_PLAN_*` does not define)
    /// is answered as the lowest: Node refuses what needs a plan then, and lets the rest by.
    pub(super) async fn project_state(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectAuthState>, DbError> {
        let Some(access) = self.project_access(project_id).await? else {
            return Ok(None);
        };
        let requires_sso = access.require_sso_for_login || self.global_require_sso().await?;
        // A plan that cannot be read is no plan here (`None`, unknown): a request held to it is
        // refused before it gets anywhere (`check_project_plan`), and no one else is held to it.
        let (current_plan, is_subscription_unpaid) = if self.settings.billing_enabled {
            (self.plan_of(&access), is_unpaid(&access))
        } else {
            (None, false)
        };
        Ok(Some(ProjectAuthState {
            project_id: project_id.to_string(),
            is_blocked: access.is_blocked,
            current_plan,
            is_subscription_unpaid,
            requires_sso,
        }))
    }

    /// `ProjectService.getCurrentPlan`, billing on: the plan `project_id` is on, or what Node
    /// refuses with when it cannot tell. A plan read is kept with the project, a minute; a
    /// refusal never is (Node reads such a project again every time it is asked), so a project
    /// whose plan cannot be told is read again before it is refused.
    pub(super) async fn current_plan(&self, project_id: &str) -> Result<ProjectPlan, DbError> {
        let kept = self.project_access(project_id).await?;
        if let Some(plan) = kept.as_ref().and_then(|access| self.project_plan(access)) {
            return Ok(plan);
        }
        self.projects.forget(&project_id.to_lowercase());
        let access = self.project_access(project_id).await?.ok_or_else(|| {
            DbError::BadData(format!(
                "Project {project_id} is not on this server any more, so nothing was changed or charged."
            ))
        })?;
        if access.plan_id.as_deref().unwrap_or_default().is_empty() {
            return Err(DbError::BadData(NO_PLAN_YET_MESSAGE.to_string()));
        }
        self.project_plan(&access)
            .ok_or_else(|| DbError::BadData("Plan ID is invalid".to_string()))
    }

    /// The plan of a project read, when it is on one the environment defines.
    fn project_plan(&self, access: &ProjectAccess) -> Option<ProjectPlan> {
        Some(ProjectPlan {
            plan: self.plan_of(access)?,
            is_subscription_unpaid: is_unpaid(access),
        })
    }

    /// `SubscriptionPlan.getPlanType` of the project's plan, if it has one the environment
    /// defines.
    pub(super) fn plan_of(&self, access: &ProjectAccess) -> Option<PlanType> {
        let plan_id = access.plan_id.as_deref().filter(|id| !id.is_empty())?;
        self.settings
            .subscription_plans
            .iter()
            .find(|plan| plan.monthly_plan_id == plan_id || plan.yearly_plan_id == plan_id)
            .and_then(|plan| PlanType::parse(&plan.name))
    }

    /// `AccountChanged`: whether they are blocked or a master admin, and who the master admin
    /// the master API key acts as is.
    pub(super) fn forget_account(&self, user_id: &str) {
        self.accounts.forget(&user_id.to_lowercase());
        self.master_admin.clear();
    }

    /// `SessionsEnded` (`forgetEndedSessions`, `forgetSessionsOfUser`): the sessions named are
    /// ended here at once, and a person's live sessions are read again.
    pub(super) fn forget_ended_sessions(&self, user_id: Option<&str>, session_ids: &[String]) {
        let now_ms = self.now_ms();
        for session_id in session_ids {
            let key = session_id.to_lowercase();
            let (known, asker) = self.sessions.known(&key, now_ms);
            if known.is_none() && asker.is_none() {
                continue;
            }
            let user_key = known
                .map(|standing| standing.user_key)
                .filter(|user_key| !user_key.is_empty())
                .or(asker)
                .unwrap_or_default();
            self.sessions.put(
                &key,
                SessionStanding {
                    is_live: false,
                    user_key,
                },
                ENDED_SESSION_TTL_MS,
                now_ms,
            );
        }
        if let Some(user_id) = user_id {
            let user_key = user_id.to_lowercase();
            self.sessions.forget_tagged(&user_key, |standing| {
                standing.is_live && standing.user_key == user_key
            });
        }
    }

    /// `SignInRulesChanged`: a project's rules and its providers, or the server's rule and its
    /// providers.
    pub(super) fn forget_sign_in_rules(&self, project_id: Option<&str>) {
        match project_id {
            Some(project_id) => {
                let key = project_id.to_lowercase();
                self.projects.forget(&key);
                let prefix = format!("{key}:");
                self.provider_standing
                    .forget_keys(|kept| kept.starts_with(&prefix));
            }
            None => {
                self.require_sso.clear();
                self.global_trust.clear();
                self.global_attachments.clear();
            }
        }
    }
}
