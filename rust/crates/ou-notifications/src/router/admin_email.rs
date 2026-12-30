//! The master admin's email routes (`Notification/API/BroadcastEmail.ts`): a broadcast
//! sent first to one address to see it (`/send-test`), and the broadcast to every user
//! (`/send-to-all-users`), which is written down and sent by a job
//! ([`crate::emails_to_all_users`]). Node mounts them at
//! `/broadcast-email`, `/api/notification/broadcast-email` and `/api/admin/email`,
//! each behind `MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware`. How far each
//! broadcast has come is read at `/api/admin/email/sent-to-all-users`.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_base_api::{extract_user_access_token, AuthResolver};
use ou_db_pg::DbError;
use ou_wire::ExceptionCode;
use serde_json::{json, Value};
use uuid::Uuid;

use super::answers;
use super::auth::require_master_admin;
use super::NotificationRouterState;
use crate::email_address::new_email;
use crate::email_service::{EmailSendError, EmailSendOptions, MailService};
use crate::email_settings::{js_text, js_truthy};
use crate::email_templates::SafeHtml;
use crate::emails_to_all_users::{announcement_email, EmailsToAllUsers};

/// What a request without a session is told (`NotAuthenticatedException`).
pub const ACCESS_TOKEN_REQUIRED_MESSAGE: &str = "Unauthorized: Access token is required.";

/// What a request whose token does not hold is told.
pub const INVALID_ACCESS_TOKEN_MESSAGE: &str = "Unauthorized: Invalid or expired access token.";

/// What a blocked user is told (`ExceptionMessages.UserBlocked`).
pub const USER_BLOCKED_MESSAGE: &str =
    "Your account has been blocked. Please contact your administrator.";

/// What a signed-in user who is not a master admin is told (`NotAuthorizedException`).
pub const MASTER_ADMIN_ONLY_MESSAGE: &str =
    "Unauthorized: Only master admins can perform this action.";

/// What the broadcast to every user answers once it has started.
pub const BROADCAST_STARTED_MESSAGE: &str =
    "Broadcast email job has been started. Emails will be sent in the background.";

/// What it is refused with while the server cannot send any email.
pub const NO_EMAIL_TO_ALL_USERS_MESSAGE: &str =
    "This server has no email set up, so nobody was emailed. Set it up in the Admin Dashboard, under Settings > Emails.";

/// A request's session, as Node's `UserMiddleware.readRequestSession` reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestSession {
    /// No access token came with it (`none`).
    None,
    /// Its token does not hold, or its session has ended (`invalid`).
    Invalid,
    /// Its user is blocked (`blocked`).
    Blocked,
    /// A signed-in user, a master admin or not (`user`).
    User {
        /// `isMasterAdmin`.
        is_master_admin: bool,
    },
}

/// Where a request's session is read: the server's user sessions.
#[async_trait]
pub trait RequestSessions: Send + Sync + fmt::Debug {
    /// The request's session, or the exception reading it threw.
    async fn read(&self, headers: &HeaderMap) -> Result<RequestSession, (ExceptionCode, String)>;
}

/// [`RequestSessions`] backed by [`ou_base_api::AuthResolver`] (e.g. `PgAuthResolver`),
/// matching Node's `UserMiddleware.readRequestSession`:
///
/// 1. Extracts `user-token` cookie first, then `Authorization: Bearer <token>`.
/// 2. Verifies the JWT and live session standing via [`AuthResolver::resolve_user_session`].
/// 3. Checks [`AuthResolver::is_user_blocked`] and returns `RequestSession::Blocked` for blocked
///    accounts or `RequestSession::User { is_master_admin }` for active users.
#[derive(Clone)]
pub struct AuthResolverSessions {
    resolver: Arc<dyn AuthResolver>,
}

impl fmt::Debug for AuthResolverSessions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthResolverSessions")
            .finish_non_exhaustive()
    }
}

impl AuthResolverSessions {
    /// Creates a [`RequestSessions`] adapter delegating session verification to `resolver`.
    pub fn new(resolver: Arc<dyn AuthResolver>) -> Self {
        Self { resolver }
    }
}

fn db_error_to_session_exception(error: &DbError) -> (ExceptionCode, String) {
    match error {
        DbError::Database(why) => {
            tracing::error!(error = %why, "session check failed in the database");
            (ExceptionCode::ServerException, String::new())
        }
        other => (other.exception_code(), other.to_string()),
    }
}

#[async_trait]
impl RequestSessions for AuthResolverSessions {
    async fn read(&self, headers: &HeaderMap) -> Result<RequestSession, (ExceptionCode, String)> {
        let Some(token) = extract_user_access_token(headers) else {
            return Ok(RequestSession::None);
        };
        let claims = match self.resolver.resolve_user_session(&token).await {
            Ok(claims) => claims,
            Err(DbError::NotAuthenticated(_)) => return Ok(RequestSession::Invalid),
            Err(error) => return Err(db_error_to_session_exception(&error)),
        };
        match self.resolver.is_user_blocked(&claims.user_id).await {
            Ok(true) => Ok(RequestSession::Blocked),
            Ok(false) => Ok(RequestSession::User {
                is_master_admin: claims.is_master_admin,
            }),
            Err(error) => Err(db_error_to_session_exception(&error)),
        }
    }
}

/// `isAuthorizedMasterAdminMiddleware`: nothing, for a master admin; else its answer.
pub(crate) async fn master_admin_answer(
    state: &NotificationRouterState,
    headers: &HeaderMap,
    request_id: &str,
) -> Option<Response> {
    let session = match &state.request_sessions {
        Some(sessions) => sessions.read(headers).await,
        None => Ok(RequestSession::None),
    };
    let refused = |code: ExceptionCode, message: &str| {
        Some(answers::error_response(code, message, request_id))
    };
    match session {
        Err((code, message)) => refused(code, &message),
        Ok(RequestSession::None) => refused(
            ExceptionCode::NotAuthenticatedException,
            ACCESS_TOKEN_REQUIRED_MESSAGE,
        ),
        Ok(RequestSession::Invalid) => refused(
            ExceptionCode::NotAuthenticatedException,
            INVALID_ACCESS_TOKEN_MESSAGE,
        ),
        Ok(RequestSession::Blocked) => refused(
            ExceptionCode::NotAuthenticatedException,
            USER_BLOCKED_MESSAGE,
        ),
        Ok(RequestSession::User {
            is_master_admin: false,
        }) => refused(
            ExceptionCode::NotAuthorizedException,
            MASTER_ADMIN_ONLY_MESSAGE,
        ),
        Ok(RequestSession::User {
            is_master_admin: true,
        }) => None,
    }
}

/// A broadcast's subject and its message in Markdown, or what Node refuses the body with.
fn broadcast(body: &Value) -> Result<(String, String), EmailSendError> {
    let field = |name: &str| body.get(name).filter(|value| js_truthy(value)).map(js_text);
    let subject = field("subject")
        .ok_or_else(|| EmailSendError::BadData("Subject is required".to_string()))?;
    let message = field("message")
        .ok_or_else(|| EmailSendError::BadData("Message is required".to_string()))?;
    Ok((subject, message))
}

/// The mail service, or the plain `Error` a server without one throws.
fn mail_service(state: &NotificationRouterState) -> Result<Arc<MailService>, EmailSendError> {
    state
        .mail_service
        .clone()
        .ok_or_else(|| EmailSendError::Failed("The mail service is not set up.".to_string()))
}

/// The database did not answer: its own words are for the server's log.
fn not_answered(error: DbError) -> EmailSendError {
    tracing::error!(%error, "The database did not answer for the emails to all users");
    EmailSendError::Store(error)
}

/// `next(err)`'s answer.
fn failure_answer(error: &EmailSendError, request_id: &str) -> Response {
    match error.exception_code() {
        Some(code) => answers::exception_answer(code, &error.to_string(), request_id),
        None => {
            tracing::error!("A broadcast email was not sent: {error}");
            answers::unexplained_answer(request_id)
        }
    }
}

/// `POST /send-test`: the broadcast, to the one address it is tried on.
pub(crate) async fn handle_send_test(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    // Express reads the body before any route's middleware runs.
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(body) => body,
        Err(answer) => return answer,
    };
    if let Some(refused) = master_admin_answer(&state, &headers, &request_id).await {
        return refused;
    }
    let sent = async {
        let (subject, message) = broadcast(&body)?;
        let test_email = body.get("testEmail").filter(|value| js_truthy(value));
        if test_email.is_none() {
            return Err(EmailSendError::BadData(
                "Test email address is required".to_string(),
            ));
        }
        let to = new_email(test_email).map_err(EmailSendError::BadData)?;
        let html = SafeHtml::new().markdown(&message);
        mail_service(&state)?
            .send(
                &announcement_email(to, &subject, &html),
                &EmailSendOptions::default(),
            )
            .await
    }
    .await;
    match sent {
        Ok(()) => (StatusCode::OK, Json(json!({}))).into_response(),
        Err(error) => failure_answer(&error, &request_id),
    }
}

/// Where the broadcasts to every user are written down.
fn emails_to_all_users(
    state: &NotificationRouterState,
) -> Result<&EmailsToAllUsers, EmailSendError> {
    let emails = state.emails_to_all_users.as_ref();
    emails.ok_or_else(|| {
        EmailSendError::Failed("The emails to all users are not kept anywhere.".to_string())
    })
}

/// `POST /send-to-all-users`: answers once the broadcast is written down, with everybody it goes
/// to and the job that sends it.
pub(crate) async fn handle_send_to_all_users(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    // Express reads the body before any route's middleware runs.
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(body) => body,
        Err(answer) => return answer,
    };
    let admin = match require_master_admin(&state, &headers, &request_id).await {
        Ok(admin) => admin,
        Err(refused) => return refused,
    };
    let written = async {
        let (subject, message) = broadcast(&body)?;
        let emails = emails_to_all_users(&state)?;
        let is_configured = mail_service(&state)?.is_server_email_configured().await;
        if !is_configured.map_err(not_answered)? {
            let refused = NO_EMAIL_TO_ALL_USERS_MESSAGE.to_string();
            return Err(EmailSendError::BadData(refused));
        }
        let admin = admin.user_id.and_then(|id| Uuid::parse_str(&id).ok());
        let written = emails.write_down(&subject, &message, admin).await;
        written.map(|_| ()).map_err(not_answered)
    }
    .await;
    match written {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "message": BROADCAST_STARTED_MESSAGE })),
        )
            .into_response(),
        Err(error) => failure_answer(&error, &request_id),
    }
}

/// `GET /sent-to-all-users`: the newest broadcasts to every user, and how far each has come.
pub(crate) async fn handle_sent_to_all_users(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
) -> Response {
    let request_id = answers::request_id(&headers);
    if let Some(refused) = master_admin_answer(&state, &headers, &request_id).await {
        return refused;
    }
    let newest = match emails_to_all_users(&state) {
        Ok(emails) => emails.newest().await.map_err(not_answered),
        Err(error) => Err(error),
    };
    match newest {
        Ok(emails) => (StatusCode::OK, Json(json!({ "emails": emails }))).into_response(),
        Err(error) => failure_answer(&error, &request_id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_error_to_session_exception_maps_all_variants() {
        assert_eq!(
            db_error_to_session_exception(&DbError::NotAuthenticated("a".to_owned())).0,
            ExceptionCode::NotAuthenticatedException
        );
        assert_eq!(
            db_error_to_session_exception(&DbError::PaymentRequired("p".to_owned())).0,
            ExceptionCode::PaymentRequiredException
        );
        assert_eq!(
            db_error_to_session_exception(&DbError::NotAuthorized("b".to_owned())).0,
            ExceptionCode::NotAuthorizedException
        );
        assert_eq!(
            db_error_to_session_exception(&DbError::Forbidden("c".to_owned())).0,
            ExceptionCode::ForbiddenException
        );
        assert_eq!(
            db_error_to_session_exception(&DbError::BadData("d".to_owned())).0,
            ExceptionCode::BadDataException
        );
        assert_eq!(
            db_error_to_session_exception(&DbError::NotFound("e".to_owned())).0,
            ExceptionCode::NotFoundException
        );
        assert_eq!(
            db_error_to_session_exception(&DbError::TenantNotFound("t".to_owned())).0,
            ExceptionCode::TenantNotFoundException
        );
        assert_eq!(
            db_error_to_session_exception(&DbError::SsoRequired("s".to_owned())).0,
            ExceptionCode::SsoAuthorizationException
        );
        assert_eq!(
            db_error_to_session_exception(&DbError::Conflict("x".to_owned())).0,
            ExceptionCode::ConflictException
        );
        assert_eq!(
            db_error_to_session_exception(&DbError::TooManyRequests("r".to_owned())).0,
            ExceptionCode::TooManyRequestsException
        );
        assert_eq!(
            db_error_to_session_exception(&DbError::ServiceUnavailable("u".to_owned())).0,
            ExceptionCode::ServiceUnavailableException
        );
        assert_eq!(
            db_error_to_session_exception(&DbError::QueryTimeout("q".to_owned())).0,
            ExceptionCode::QueryTimeoutException
        );
        let (db_code, db_msg) =
            db_error_to_session_exception(&DbError::Database("raw sql error".to_owned()));
        assert_eq!(db_code, ExceptionCode::ServerException);
        assert!(db_msg.is_empty(), "database detail leaked: {db_msg}");
    }
}
