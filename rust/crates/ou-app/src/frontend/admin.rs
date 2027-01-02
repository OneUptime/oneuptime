//! Who may load the Admin Dashboard's page (Node's
//! `ensureMasterAdminPageAccess`): anyone but someone signed in who is not a
//! master admin. The session is read as every route reads it (Node's
//! `readRequestSession`) from ou-auth's PostgreSQL store and the server's
//! Enterprise session lengths (`getSessionLengthEndReason`), so it is a master
//! admin's only while the account still is one and the session has not reached
//! its length or idle timeout. A request with no session, or with one that
//! does not verify, has expired or has ended, is served the page: the app then
//! signs in or renews. When the session or session lengths cannot be read, the
//! page is refused with the error, never served on the token's word.

use std::sync::Arc;

use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use ou_auth::crypto_tokens::{DecodeOptions, JsonWebToken, JsonWebTokenPurpose, TokenSigningKey};
use ou_auth::session_length::{SessionLengthSource, SessionLengths};
use ou_auth::store::IdentityStore;
use ou_auth::AuthError;
use ou_base_api::extract_user_access_token;
use ou_base_api::session_length::session_end_reached_by;
use ou_frontend_host::spa::{RequestSession, NOT_A_MASTER_ADMIN_MESSAGE};
use serde_json::Value;

/// Reads a request's session on the identity store, its token signed with
/// the installation's key, enforcing Enterprise session lengths when wired.
pub struct AdminPageAccess {
    store: Arc<dyn IdentityStore>,
    signing_key: TokenSigningKey,
    session_lengths: Option<Arc<dyn SessionLengthSource>>,
}

/// The store and the key are not printed.
impl std::fmt::Debug for AdminPageAccess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdminPageAccess").finish_non_exhaustive()
    }
}

fn finite_positive_ms(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|ms| ms.is_finite() && *ms > 0.0)
}

impl AdminPageAccess {
    /// Reads sessions from `store`, verifying their tokens with `signing_key`.
    pub fn new(store: Arc<dyn IdentityStore>, signing_key: TokenSigningKey) -> Self {
        Self {
            store,
            signing_key,
            session_lengths: None,
        }
    }

    /// Holds sessions to the server's Enterprise session lengths when present
    /// (Node's `getSessionLengthEndReason`).
    #[must_use]
    pub fn with_session_lengths(
        mut self,
        session_lengths: Option<Arc<dyn SessionLengthSource>>,
    ) -> Self {
        self.session_lengths = session_lengths;
        self
    }

    /// The session `headers` carry (Node's `readRequestSession`): none, one
    /// that does not verify or has ended (by Enterprise session lengths or
    /// revocation), or a signed-in person's, a master admin's only while their
    /// account still is one. A blocked person's is what its token says, as
    /// Node answers it.
    pub async fn read_session(&self, headers: &HeaderMap) -> Result<RequestSession, AuthError> {
        let Some(token) = extract_user_access_token(headers) else {
            return Ok(RequestSession::None);
        };
        let (key, purpose) = (&self.signing_key, JsonWebTokenPurpose::UserSession);
        let decoded =
            JsonWebToken::verify_for_purpose(key, &token, purpose, DecodeOptions::default());
        let Ok(decoded) = decoded else {
            return Ok(RequestSession::Invalid);
        };
        // Enforce Enterprise session lengths before standing/session lookup
        // (matching Node's `UserMiddleware.readRequestSession` & `PgAuthResolver`).
        if let (Some(signed_in_at_ms), Some(source)) = (
            finite_positive_ms(decoded.claims.get("signedInAt")),
            &self.session_lengths,
        ) {
            let last_active_at_ms = finite_positive_ms(decoded.claims.get("lastActiveAt"));
            let is_global_login = decoded.claims.get("isGlobalLogin") == Some(&Value::Bool(true));
            let lengths = source
                .user_session_lengths()
                .await?
                .and_then(SessionLengths::limits);
            if let Some(lengths) = lengths {
                if session_end_reached_by(
                    signed_in_at_ms,
                    last_active_at_ms,
                    is_global_login,
                    Some(&lengths),
                    Utc::now().timestamp_millis(),
                )
                .is_some()
                {
                    return Ok(RequestSession::Invalid);
                }
            }
        }
        // A session token names its person and its session (JSONWebToken.isFor).
        let claim = |name: &str| {
            decoded
                .claims
                .get(name)
                .and_then(Value::as_str)
                .unwrap_or("")
        };
        let (user_id, session_id) = (claim("userId"), claim("sessionId"));
        let says_master_admin = decoded.claims.get("isMasterAdmin") == Some(&Value::Bool(true));
        let user = self.store.find_user_by_id(user_id).await?;
        let (blocked, master_admin) =
            user.map_or((false, false), |u| (u.is_blocked, u.is_master_admin));
        if blocked {
            return Ok(RequestSession::Signed {
                is_master_admin: says_master_admin,
            });
        }
        let session = self.store.find_session_by_id(session_id).await?;
        if !session.is_some_and(|session| !session.is_revoked && session.user_id == user_id) {
            return Ok(RequestSession::Invalid);
        }
        let is_master_admin = says_master_admin && master_admin;
        Ok(RequestSession::Signed { is_master_admin })
    }

    /// The answer refusing the page to the request `headers` belong to, or
    /// `None` when it is served: Node's `NotAuthorizedException` (422) to
    /// someone signed in who is not a master admin, and the error when the
    /// session cannot be read.
    pub async fn refusal(&self, headers: &HeaderMap) -> Option<Response> {
        let error = match self.read_session(headers).await {
            Ok(RequestSession::Signed {
                is_master_admin: false,
            }) => AuthError::NotAuthorized(NOT_A_MASTER_ADMIN_MESSAGE.to_string()),
            Ok(_) => return None,
            Err(error) => {
                tracing::error!(%error, "the Admin Dashboard's page could not read the session");
                error
            }
        };
        let mut response = error.into_response();
        super::set_environment_cache_headers(response.headers_mut());
        Some(response)
    }
}
