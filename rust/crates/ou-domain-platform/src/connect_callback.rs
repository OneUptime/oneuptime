//! What the Slack and Microsoft Teams connect flows share, as Node's
//! `ConnectCallback` and `WorkspaceOAuthCallbackAccess` shared it: the start's
//! answer (`{ authorizationUrl }`), a refusal the page is told by its code,
//! the start's question asked again of the person a state names when the
//! provider sends the browser back, and the person's own account in the
//! project (`WorkspaceUserAuthTokenService.refreshAuthToken`).

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::InteractionProps;
use ou_notifications::chat_members::{member_props, ChatRefusal};
use ou_notifications::voice_sms::provider_error_text;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

use crate::caller_guard::holds_any_of;
use crate::dashboards_integrations::{json_error_response, MANAGE_CONNECTION_PERMISSIONS};
use crate::oauth_state::{self, ConnectCallbackError, ConnectProvider, WorkspaceOAuthStateRecord};
use crate::state::PlatformDomainState;
use crate::RequestHeaders;

/// Why a connection was refused, as the page it started from is told
/// (`ConnectCallbackRefusal`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// The code the Dashboard's page reads.
    pub code: ConnectCallbackError,
    /// Why, for the log only.
    pub reason: String,
    /// The reason the provider gave, in its words, which no page shows.
    pub said: Option<String>,
}

impl Refusal {
    /// All of it, for the server's log.
    pub(crate) fn for_the_log(&self) -> String {
        match &self.said {
            Some(said) => format!("{} It said: {said}", self.reason),
            None => self.reason.clone(),
        }
    }
}

pub(crate) fn refused(code: ConnectCallbackError, reason: impl Into<String>) -> Refusal {
    Refusal {
        code,
        reason: reason.into(),
        said: None,
    }
}

/// Anything that is not a refusal of its own: a provider's error, a failed
/// exchange, a read or a write that failed.
pub(crate) fn could_not_finish(reason: impl Into<String>) -> Refusal {
    refused(ConnectCallbackError::CouldNotFinish, reason)
}

/// A link that cannot be used, or not any more: no page is known to go back
/// to.
pub(crate) fn unusable_link() -> Refusal {
    refused(
        ConnectCallbackError::LinkInvalid,
        "The connection state is unknown, expired, already used, issued for another flow, or brought back by another browser.",
    )
}

/// The refusal a provider sent the browser back with, instead of a code
/// (`ConnectCallback.refusalOfProviderError`).
pub(crate) fn provider_refusal(query: &HashMap<String, String>) -> Option<Refusal> {
    let code = oauth_state::provider_error_from_query(query)?;
    let sent = |name: &str| query.get(name).map(String::as_str);
    let spent = [
        sent("state").unwrap_or_default(),
        sent("code").unwrap_or_default(),
    ];
    let said = provider_error_text(sent("error"), sent("error_description"), &spent);
    Some(refused(
        code,
        format!(
            "The provider answered with an error: {}",
            said.unwrap_or_default()
        ),
    ))
}

/// What a form for a provider's token endpoint holds that no log line may.
pub(crate) fn secrets_of<'a>(form: &[(&str, &'a str)]) -> Vec<&'a str> {
    form.iter()
        .filter(|(name, _)| matches!(*name, "client_secret" | "code"))
        .map(|(_, value)| *value)
        .collect()
}

/// A provider's answer with an error status, and what it `said` of it.
pub(crate) fn error_answer(asked: &str, status: StatusCode, said: Option<String>) -> Refusal {
    Refusal {
        said,
        ..could_not_finish(format!("{asked} with HTTP {status}."))
    }
}

/// The page the connection started from, or the one for a link of which
/// nothing is known (no `record`), told why it was refused
/// (`ConnectCallback.answer`): the reason goes to the log only.
pub(crate) fn answer_refusal(
    state: &PlatformDomainState,
    provider: ConnectProvider,
    record: Option<&WorkspaceOAuthStateRecord>,
    refusal: &Refusal,
) -> Response {
    tracing::info!(
        error_code = refusal.code.as_str(),
        provider = provider.as_str(),
        "Connect callback refused: {}",
        refusal.for_the_log()
    );
    oauth_state::redirect_with_error(&state.config, provider, record, refusal.code)
}

/// `{ authorizationUrl }`, with the cookie that binds the state to this
/// browser.
pub(crate) fn authorization_answer(url: &str, set_cookie: &str) -> Response {
    let mut answer = Json(json!({ "authorizationUrl": url })).into_response();
    if let Ok(cookie) = HeaderValue::from_str(set_cookie) {
        answer.headers_mut().append(header::SET_COOKIE, cookie);
    }
    answer
}

/// The caller's project and person, once the route's checks passed.
pub(crate) fn caller_ids(headers: &RequestHeaders) -> Result<(Uuid, Uuid), Response> {
    let principal = headers.principal().ok_or_else(|| {
        json_error_response(
            StatusCode::UNAUTHORIZED,
            "Authentication required. Please sign in to access this resource.",
        )
    })?;
    let project = principal
        .project_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
        .ok_or_else(|| json_error_response(StatusCode::BAD_REQUEST, "Project ID is required."))?;
    let user = principal
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
        .ok_or_else(|| {
            json_error_response(
                StatusCode::UNAUTHORIZED,
                "Authentication required. Please sign in to access this resource.",
            )
        })?;
    Ok((project, user))
}

// ---------------------------------------------------------------------------
// Who started the flow, asked again at the callback (`WorkspaceOAuthCallbackAccess`)
// ---------------------------------------------------------------------------

/// The props of the person `record` names, in its project, as they are now
/// (`getStartedByProps`, by `WorkspaceActionAuthorization.getProjectMemberProps`):
/// their accepted memberships read from the database, neither the project
/// nor they blocked. Refused as `refused_as` when that is no longer so; a
/// read that failed is no refusal of theirs.
async fn started_by_props(
    pool: &PgPool,
    (project, user): (Uuid, Uuid),
    refused_as: ConnectCallbackError,
    message: &str,
) -> Result<InteractionProps, Refusal> {
    member_props(pool, None, project, user)
        .await
        .map_err(|refusal| match refusal {
            ChatRefusal::Unavailable(reason) => could_not_finish(reason),
            ChatRefusal::Said(said) => refused(refused_as, format!("{message} {said}")),
            ChatRefusal::NotConnected => refused(refused_as, message),
        })
}

/// The project and person a state names; refused as `refused_as` when they
/// are no ids.
fn started_by(
    record: &WorkspaceOAuthStateRecord,
    refused_as: ConnectCallbackError,
    message: &str,
) -> Result<(Uuid, Uuid), Refusal> {
    match (
        Uuid::parse_str(&record.project_id),
        Uuid::parse_str(&record.user_id),
    ) {
        (Ok(project), Ok(user)) => Ok((project, user)),
        _ => Err(refused(refused_as, message)),
    }
}

/// `assertStartedByMayManageConnection`: the person who started the flow is
/// still a member who holds one of the permissions that manage the
/// project's workspace connections, asked as the start asks it
/// (`CommonAPI.assertPermittedInProject`: a block with no labels takes its
/// permission away, a server admin passes), else the flow is refused as "no
/// permission" (`message` goes to the log).
pub(crate) async fn started_by_may_manage(
    state: &PlatformDomainState,
    record: &WorkspaceOAuthStateRecord,
    message: &str,
) -> Result<(), Refusal> {
    let Some(pool) = state.store.pg_pool() else {
        return Ok(());
    };
    let ids = started_by(record, ConnectCallbackError::NoPermission, message)?;
    let props = started_by_props(pool, ids, ConnectCallbackError::NoPermission, message).await?;
    let is_master_admin: bool = sqlx::query_scalar(
        r#"SELECT COALESCE("isMasterAdmin", false) FROM "User"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(ids.1)
    .fetch_optional(pool)
    .await
    .map_err(|err| could_not_finish(err.to_string()))?
    .unwrap_or(false);
    if is_master_admin || holds_any_of(&props, MANAGE_CONNECTION_PERMISSIONS, None, false) {
        Ok(())
    } else {
        Err(refused(ConnectCallbackError::NoPermission, message))
    }
}

/// `assertStartedByIsMember`: the person who started the sign-in is still a
/// member of the project.
pub(crate) async fn started_by_is_member(
    state: &PlatformDomainState,
    record: &WorkspaceOAuthStateRecord,
) -> Result<(), Refusal> {
    let Some(pool) = state.store.pg_pool() else {
        return Ok(());
    };
    let message = "The person who started the sign-in is no longer a member of the project.";
    let ids = started_by(record, ConnectCallbackError::NotAMember, message)?;
    started_by_props(pool, ids, ConnectCallbackError::NotAMember, message)
        .await
        .map(|_| ())
}

// ---------------------------------------------------------------------------
// The person's own account (`WorkspaceUserAuthTokenService.refreshAuthToken`)
// ---------------------------------------------------------------------------

/// The person's account in the project's `workspace_type` workspace, created
/// or updated, as a sign-in writes it: as OneUptime, naming no creator. A
/// link that names a creator was typed in through the API, and no read
/// counts it (`onlyLinksMadeBySignIn`), so it is never the one updated.
/// `token` is kept as given: encrypted by the caller, or empty.
pub(crate) async fn save_person_link(
    pool: &PgPool,
    project: Uuid,
    user: Uuid,
    workspace_type: &str,
    workspace_user_id: &str,
    token: &str,
    misc_data: &Value,
) -> Result<(), sqlx::Error> {
    let existing: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "WorkspaceUserAuthToken"
           WHERE "projectId" = $1 AND "userId" = $2 AND "workspaceType" = $3
             AND "createdByUserId" IS NULL AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project)
    .bind(user)
    .bind(workspace_type)
    .fetch_optional(pool)
    .await?;
    match existing {
        Some(id) => {
            sqlx::query(
                r#"UPDATE "WorkspaceUserAuthToken"
                   SET "authToken" = $2, "workspaceUserId" = $3, "miscData" = $4,
                       "updatedAt" = NOW(), "version" = "version" + 1
                   WHERE "_id" = $1"#,
            )
            .bind(id)
            .bind(token)
            .bind(workspace_user_id)
            .bind(misc_data)
            .execute(pool)
            .await?;
        }
        None => {
            sqlx::query(
                r#"INSERT INTO "WorkspaceUserAuthToken" (
                       "_id", "createdAt", "updatedAt", "version", "projectId", "userId",
                       "workspaceType", "workspaceUserId", "authToken", "miscData",
                       "createdByActorType"
                   ) VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, $7, 'System')"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(user)
            .bind(workspace_type)
            .bind(workspace_user_id)
            .bind(token)
            .bind(misc_data)
            .execute(pool)
            .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::caller::{with_callers, PlatformAuth};
    use crate::oauth_state::{ConnectStartPage, WorkspaceOAuthFlow};
    use axum::body::Body;
    use axum::http::Request;
    use axum::routing::get;
    use axum::Router;
    use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
    use ou_db_pg::{PlanType, UserPermission, UserTenantAccessPermission};
    use std::sync::Arc;
    use tokio::sync::Mutex;
    use tower::ServiceExt;

    pub(crate) async fn anonymous_request_headers(
        state: Arc<PlatformDomainState>,
    ) -> Result<RequestHeaders, Box<dyn std::error::Error>> {
        extract_request_headers(state, Arc::new(InMemoryAuthResolver::default()), &[]).await
    }

    pub(crate) async fn session_request_headers(
        state: Arc<PlatformDomainState>,
        user_id: &str,
        project_id: Option<&str>,
        perms: &[&str],
        is_master_admin: bool,
    ) -> Result<RequestHeaders, Box<dyn std::error::Error>> {
        let resolver = Arc::new(InMemoryAuthResolver::default());
        let claims = UserSessionClaims {
            user_id: user_id.to_string(),
            session_id: None,
            is_master_admin,
            exp: None,
        };
        let token = resolver
            .sign_user_jwt(&claims)
            .map_err(|e| format!("sign jwt: {e}"))?;
        let auth = format!("Bearer {token}");
        let mut hdrs: Vec<(&str, String)> = vec![("authorization", auth)];
        if let Some(pid) = project_id {
            resolver.add_project(ProjectAuthState {
                project_id: pid.to_string(),
                is_blocked: false,
                current_plan: Some(PlanType::Enterprise),
                is_subscription_unpaid: false,
                requires_sso: false,
            });
            if !perms.is_empty() {
                resolver.set_user_tenant_permissions(
                    user_id,
                    pid,
                    UserTenantAccessPermission {
                        permissions: perms.iter().map(|p| UserPermission::allow(*p)).collect(),
                        is_sso_sign_in_awaited: false,
                    },
                    Vec::new(),
                );
            }
            hdrs.push(("tenantid", pid.to_string()));
        }
        extract_request_headers(state, resolver, &hdrs).await
    }

    pub(crate) async fn api_key_request_headers(
        state: Arc<PlatformDomainState>,
        project_id: &str,
        is_read_only: bool,
    ) -> Result<RequestHeaders, Box<dyn std::error::Error>> {
        let resolver = Arc::new(InMemoryAuthResolver::default());
        let key = Uuid::new_v4();
        resolver.add_project(ProjectAuthState {
            project_id: project_id.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        resolver.add_project_api_key(
            key,
            project_id,
            Uuid::new_v4().to_string(),
            "Test API key",
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            is_read_only,
        );
        let hdrs = vec![
            ("apikey", key.to_string()),
            ("tenantid", project_id.to_string()),
        ];
        extract_request_headers(state, resolver, &hdrs).await
    }

    async fn extract_request_headers(
        state: Arc<PlatformDomainState>,
        resolver: Arc<dyn AuthResolver>,
        headers: &[(&str, String)],
    ) -> Result<RequestHeaders, Box<dyn std::error::Error>> {
        let slot: Arc<Mutex<Option<RequestHeaders>>> = Arc::new(Mutex::new(None));
        let slot_c = Arc::clone(&slot);
        let app = with_callers(
            Router::new().route(
                "/h",
                get(move |headers: RequestHeaders| {
                    let s = Arc::clone(&slot_c);
                    async move {
                        *s.lock().await = Some(headers);
                        StatusCode::OK
                    }
                }),
            ),
            PlatformAuth::new(resolver),
        )
        .with_state(state);
        let mut builder = Request::builder().uri("/h");
        for (name, val) in headers {
            builder = builder.header(*name, val.as_str());
        }
        let req = builder.body(Body::empty())?;
        let _ = app.oneshot(req).await?;
        let extracted = slot.lock().await.take();
        extracted.ok_or_else(|| "RequestHeaders not extracted".into())
    }

    #[tokio::test]
    async fn caller_ids_started_by_and_no_pg_fallbacks_work(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let state = Arc::new(PlatformDomainState::in_memory());
        let anon_headers = anonymous_request_headers(Arc::clone(&state)).await?;

        // Missing principal -> 401.
        let missing = caller_ids(&anon_headers);
        assert!(matches!(missing, Err(resp) if resp.status() == StatusCode::UNAUTHORIZED));

        // Invalid UUIDs in state record -> refused.
        let bad_rec = WorkspaceOAuthStateRecord {
            flow: WorkspaceOAuthFlow::SlackInstall,
            project_id: "not-uuid".to_string(),
            user_id: "also-not-uuid".to_string(),
            start_page: ConnectStartPage::ProjectSettings,
            browser_binding_hash: String::new(),
            expires_at: None,
            expires_at_ms: None,
            tenant_id: None,
            oidc_nonce: None,
            payload: None,
        };
        assert_eq!(
            started_by(&bad_rec, ConnectCallbackError::NoPermission, "denied")
                .err()
                .map(|r| r.code),
            Some(ConnectCallbackError::NoPermission)
        );

        // Without PG store, started_by_may_manage and started_by_is_member return Ok(()).
        assert!(started_by_may_manage(&state, &bad_rec, "msg").await.is_ok());
        assert!(started_by_is_member(&state, &bad_rec).await.is_ok());

        // answer_refusal produces 302 redirect containing the error code.
        let resp = answer_refusal(
            &state,
            ConnectProvider::Slack,
            Some(&bad_rec),
            &refused(ConnectCallbackError::NoPermission, "no perm"),
        );
        assert_eq!(resp.status(), StatusCode::FOUND);
        let loc = resp
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(loc.contains("error=no-permission"), "{loc}");
        Ok(())
    }
}
