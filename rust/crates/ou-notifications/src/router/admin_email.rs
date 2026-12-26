//! The master admin's email routes (`Notification/API/BroadcastEmail.ts`): a broadcast
//! sent first to one address to see it (`/send-test`), and the broadcast to every user
//! (`/send-to-all-users`), which goes on in the background. Node mounts them at
//! `/broadcast-email`, `/api/notification/broadcast-email` and `/api/admin/email`,
//! each behind `MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware`.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_base_api::{extract_user_access_token, AuthResolver};
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};

use super::answers;
use super::NotificationRouterState;
use crate::email_address::new_email;
use crate::email_service::{EmailSendError, EmailSendOptions, MailService, OutgoingEmail};
use crate::email_settings::{js_text, js_truthy};
use crate::email_templates::EmailEnvelope;

/// The template a broadcast is written with (`EmailTemplateType.SimpleMessage`).
pub const SIMPLE_MESSAGE_TEMPLATE: &str = "SimpleMessage.hbs";

/// How many users a broadcast reads at a time (`BATCH_SIZE`).
pub const BROADCAST_BATCH_SIZE: u32 = 100;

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
    let code = match error {
        DbError::NotAuthenticated(_) => ExceptionCode::NotAuthenticatedException,
        DbError::NotAuthorized(_) | DbError::Forbidden(_) => ExceptionCode::NotAuthorizedException,
        DbError::BadData(_) => ExceptionCode::BadDataException,
        DbError::NotFound(_) => ExceptionCode::NotFoundException,
        _ => ExceptionCode::ServerException,
    };
    (code, error.to_string())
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

/// Every user's address, a page at a time: `UserService.findBy` as root, selecting the
/// email, in the order the database keeps them.
#[async_trait]
pub trait UserEmails: Send + Sync + fmt::Debug {
    /// The addresses of the `limit` users after the first `skip`, `None` for one with
    /// no address.
    async fn page(&self, skip: u64, limit: u32) -> Result<Vec<Option<String>>, DbError>;
}

/// Every user's address on PostgreSQL, through the server's [`PgService`].
#[derive(Debug, Clone)]
pub struct PgUserEmails {
    service: Arc<PgService>,
}

impl PgUserEmails {
    /// The users read through `service`, as OneUptime itself (root).
    pub fn new(service: Arc<PgService>) -> Self {
        Self { service }
    }
}

#[async_trait]
impl UserEmails for PgUserEmails {
    async fn page(&self, skip: u64, limit: u32) -> Result<Vec<Option<String>>, DbError> {
        let missing = DbError::Database("No table is named User.".to_string());
        let mut select = Map::new();
        select.insert("email".to_string(), Value::Bool(true));
        let found = self
            .service
            .find_by(
                find_table("User").ok_or(missing)?,
                Map::new(),
                Some(&select),
                None,
                skip,
                limit,
                &InteractionProps::root(),
                false,
            )
            .await?;
        Ok(found
            .rows
            .iter()
            .map(|row| row.get("email").and_then(Value::as_str).map(str::to_string))
            .collect())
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

/// A broadcast's subject and its message as HTML, or what Node refuses the body with.
fn broadcast(body: &Value) -> Result<(String, String), EmailSendError> {
    let field = |name: &str| body.get(name).filter(|value| js_truthy(value)).map(js_text);
    let subject = field("subject")
        .ok_or_else(|| EmailSendError::BadData("Subject is required".to_string()))?;
    let message = field("message")
        .ok_or_else(|| EmailSendError::BadData("Message is required".to_string()))?;
    Ok((subject, ou_markdown::render_email_markdown(&message)))
}

/// The broadcast to `to_email` (`EmailTemplateType.SimpleMessage`, its subject literal).
fn broadcast_email(to_email: String, subject: &str, html: &str) -> OutgoingEmail {
    let mut vars = Map::new();
    vars.insert("subject".to_string(), Value::String(subject.to_string()));
    vars.insert("message".to_string(), Value::String(html.to_string()));
    OutgoingEmail {
        to_email,
        envelope: EmailEnvelope {
            subject: subject.to_string(),
            is_subject_literal: true,
            template_type: Some(SIMPLE_MESSAGE_TEMPLATE.to_string()),
            vars,
            body: Some(String::new()),
            language: None,
        },
        ..OutgoingEmail::default()
    }
}

/// The mail service, or the plain `Error` a server without one throws.
fn mail_service(state: &NotificationRouterState) -> Result<Arc<MailService>, EmailSendError> {
    state
        .mail_service
        .clone()
        .ok_or_else(|| EmailSendError::Failed("The mail service is not set up.".to_string()))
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
        let (subject, html) = broadcast(&body)?;
        let test_email = body.get("testEmail").filter(|value| js_truthy(value));
        if test_email.is_none() {
            return Err(EmailSendError::BadData(
                "Test email address is required".to_string(),
            ));
        }
        let to = new_email(test_email).map_err(EmailSendError::BadData)?;
        mail_service(&state)?
            .send(
                &broadcast_email(to, &subject, &html),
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

/// `POST /send-to-all-users`: answers once the broadcast has started, and sends it to
/// every user with an address in the background.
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
    if let Some(refused) = master_admin_answer(&state, &headers, &request_id).await {
        return refused;
    }
    let started = broadcast(&body).and_then(|(subject, html)| {
        let service = mail_service(&state)?;
        let users = state.user_emails.clone().ok_or_else(|| {
            EmailSendError::Failed("The users' addresses cannot be read.".to_string())
        })?;
        Ok((service, users, subject, html))
    });
    match started {
        Ok((service, users, subject, html)) => {
            ou_runtime::requests::spawn(async move {
                send_to_every_user(&service, users.as_ref(), &subject, &html).await;
            });
            (
                StatusCode::OK,
                Json(json!({ "message": BROADCAST_STARTED_MESSAGE })),
            )
                .into_response()
        }
        Err(error) => failure_answer(&error, &request_id),
    }
}

/// What a broadcast to every user did (`sendBroadcastEmailsInBackground`'s counts).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BroadcastCounts {
    /// The users read.
    pub total_users: usize,
    /// The emails that went.
    pub sent: usize,
    /// The emails that did not.
    pub errors: usize,
}

/// Sends the broadcast to every user with an address, a page at a time, as
/// `sendBroadcastEmailsInBackground` does: a failure is counted and logged, and a page
/// that cannot be read ends it.
pub async fn send_to_every_user(
    service: &MailService,
    users: &dyn UserEmails,
    subject: &str,
    html: &str,
) -> BroadcastCounts {
    let mut counts = BroadcastCounts::default();
    let mut skip = 0u64;
    loop {
        let page = match users.page(skip, BROADCAST_BATCH_SIZE).await {
            Ok(page) => page,
            Err(error) => {
                tracing::error!("Broadcast email background job failed: {error}");
                return counts;
            }
        };
        counts.total_users += page.len();
        for address in page.iter().flatten() {
            let email = broadcast_email(address.clone(), subject, html);
            match service.send(&email, &EmailSendOptions::default()).await {
                Ok(()) => counts.sent += 1,
                Err(error) => {
                    counts.errors += 1;
                    tracing::error!("Failed to send broadcast email to {address}: {error}");
                }
            }
        }
        if page.len() < BROADCAST_BATCH_SIZE as usize {
            break;
        }
        skip += page.len() as u64;
    }
    tracing::info!(
        "Broadcast email completed. Total users: {}, Sent: {}, Errors: {}",
        counts.total_users,
        counts.sent,
        counts.errors
    );
    counts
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
            db_error_to_session_exception(&DbError::NotAuthorized("b".to_owned())).0,
            ExceptionCode::NotAuthorizedException
        );
        assert_eq!(
            db_error_to_session_exception(&DbError::Forbidden("c".to_owned())).0,
            ExceptionCode::NotAuthorizedException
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
            db_error_to_session_exception(&DbError::Database("f".to_owned())).0,
            ExceptionCode::ServerException
        );
    }
}
