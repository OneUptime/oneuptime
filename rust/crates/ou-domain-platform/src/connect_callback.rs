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
use serde_json::{json, Value};
use sqlx::PgPool;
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
}

pub(crate) fn refused(code: ConnectCallbackError, reason: impl Into<String>) -> Refusal {
    Refusal {
        code,
        reason: reason.into(),
    }
}

/// Anything that is not a refusal of its own: a provider's error, a failed
/// exchange, a read or a write that failed.
pub(crate) fn could_not_finish(reason: impl Into<String>) -> Refusal {
    refused(ConnectCallbackError::CouldNotFinish, reason)
}

/// The page the connection started from, told why it was refused
/// (`ConnectCallback.answer`): the reason goes to the log only.
pub(crate) fn answer_refusal(
    state: &PlatformDomainState,
    provider: ConnectProvider,
    record: &WorkspaceOAuthStateRecord,
    refusal: &Refusal,
) -> Response {
    tracing::info!(
        code = refusal.code.as_str(),
        provider = provider.as_str(),
        "Connect callback refused: {}",
        refusal.reason
    );
    oauth_state::redirect_with_error(&state.config, provider, Some(record), refusal.code)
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
