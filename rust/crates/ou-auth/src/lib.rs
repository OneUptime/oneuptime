//! OneUptime Identity, Sessions, Passkeys/WebAuthn, OIDC, Google/Microsoft Sign-In,
//! StatusPage/Dashboard/Form Private Auth, and Hardened SAML 2.0 Service Provider.
//!
//! Implements Phase 4.4 (#13733) and Phase 4.5 (#13734) with strict wire parity
//! to OneUptime's Node.js Identity feature set.

pub mod account_links;
pub mod account_mail;
pub mod after_answer;
pub mod attempt_limits;
pub mod attribution;
pub mod authenticator_codes;
pub mod confirmation_page;
pub mod crypto_tokens;
pub mod default_notification_settings;
pub mod failed_sign_ins;
pub mod first_admin;
pub mod identity_provider_sign_out;
pub mod invitation_email_window;
pub mod invitation_sso_sign_in;
pub mod joined_and_left;
pub mod member_set_up;
pub mod message_limits;
pub mod message_page;
pub mod oidc;
mod oidc_scopes;
pub mod oidc_sign_out_check;
pub mod passkeys;
pub mod password_rule;
pub mod pg_store;
pub mod private_user_invitations;
pub mod project_sso_confirmation;
pub mod reauthentication;
pub mod request_fields;
pub mod request_origin;
pub mod request_transport;
pub mod router;
pub mod saml;
pub mod second_step;
pub mod server_email;
pub mod server_sending;
pub mod session_audit;
pub mod session_length;
pub mod set_up_problems;
pub mod sign_up_attempt;
mod sso_change_lock;
pub mod sso_hooks;
pub mod sso_provider_writes;
pub mod store;
#[cfg(feature = "testing")]
pub mod testing;
pub mod two_factor_wrong_codes;
pub mod user_notification_rule_defaults;
pub mod verification_resend;
pub mod way_to_be_paged;
pub mod xml_dsig;

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_config::{ConfigWarning, EnvSource};
use ou_wire::error::{build_error_response, ErrorField, ExceptionCode};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use thiserror::Error;

/// HTTP protocol (`http://` or `https://`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HttpProtocol {
    /// Plain HTTP (`http://`).
    Http,
    /// HTTPS (`https://`).
    Https,
}

impl HttpProtocol {
    /// Returns `"http://"` or `"https://"`.
    pub const fn as_prefix(self) -> &'static str {
        match self {
            Self::Http => "http://",
            Self::Https => "https://",
        }
    }

    /// Returns `"http"` or `"https"`.
    pub const fn scheme(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }

    /// Returns `true` for HTTPS.
    pub const fn is_https(self) -> bool {
        matches!(self, Self::Https)
    }
}

/// Core authentication configuration for an OneUptime installation.
#[derive(Clone)]
pub struct AuthConfig {
    /// Host authority (e.g. `"oneuptime.example.com"` or `"localhost:8443"`).
    pub host: String,
    /// Protocol (`http://` or `https://`).
    pub protocol: HttpProtocol,
    /// Current `ENCRYPTION_SECRET` (used for password peppering and encryption).
    pub encryption_secret: String,
    /// Optional `ENCRYPTION_SECRET_PREVIOUS` during key rotation.
    pub previous_encryption_secret: Option<String>,
    /// Token signing key (operator secret or bootstrapped 64-hex installation key).
    pub token_signing_key: crypto_tokens::TokenSigningKey,
    /// Whether this is OneUptime Cloud (billing enabled -> project SSO confirmation required).
    pub is_billing_enabled: bool,
    /// Whether a sign-up that proves its address by email hands the welcome's
    /// verification token back in its answer: Node's test-only seam for the
    /// end-to-end stack, which has no mailbox (see
    /// [`exposes_verification_code_for_e2e`]). Off unless switched on.
    pub exposes_verification_code_for_e2e: bool,
    /// Optional Google Sign-In OAuth client credentials.
    pub google_sign_in: Option<oidc::GoogleSignInConfig>,
    /// Optional Microsoft Sign-In OAuth client credentials.
    pub microsoft_sign_in: Option<oidc::MicrosoftSignInConfig>,
    /// Optional SAML SP signing keypair (PKCS#8 DER private key + X.509 PEM certificate) for SLO.
    pub saml_signing_key: Option<saml::SamlSigningKey>,
    /// The server's environment, for the settings no field above holds: how the server sends
    /// email (`GLOBAL_EMAIL_*`), which decides whether a new account proves its address, and
    /// the headers that say where a request comes from (`TRUSTED_GEO_*_HEADER`).
    pub environment: EnvSource,
}

/// The encryption secrets and the environment are not printed; the keys and sign-in settings print
/// only what is safe.
impl std::fmt::Debug for AuthConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthConfig")
            .field("host", &self.host)
            .field("protocol", &self.protocol)
            .field("token_signing_key", &self.token_signing_key)
            .field("is_billing_enabled", &self.is_billing_enabled)
            .field(
                "exposes_verification_code_for_e2e",
                &self.exposes_verification_code_for_e2e,
            )
            .field("google_sign_in", &self.google_sign_in)
            .field("microsoft_sign_in", &self.microsoft_sign_in)
            .field("saml_signing_key", &self.saml_signing_key)
            .finish_non_exhaustive()
    }
}

impl AuthConfig {
    /// Builds a configuration for `host` and `protocol` with `encryption_secret`.
    pub fn new(
        host: impl Into<String>,
        protocol: HttpProtocol,
        encryption_secret: impl Into<String>,
    ) -> Self {
        let secret = encryption_secret.into();
        let token_signing_key =
            crypto_tokens::TokenSigningKey::from_encryption_secret(Some(&secret));
        Self {
            host: host.into(),
            protocol,
            encryption_secret: secret,
            previous_encryption_secret: None,
            token_signing_key,
            is_billing_enabled: false,
            exposes_verification_code_for_e2e: false,
            google_sign_in: None,
            microsoft_sign_in: None,
            saml_signing_key: None,
            environment: EnvSource::new(),
        }
    }

    /// Server base address (`"{protocol}{host}"`, e.g. `"https://oneuptime.example.com"`).
    pub fn server_address(&self) -> String {
        format!("{}{}", self.protocol.as_prefix(), self.host)
    }

    /// Identity base address (`"{server_address}/identity"`).
    pub fn identity_address(&self) -> String {
        format!("{}/identity", self.server_address())
    }
}

/// The setting that turns on Node's test-only seam: a sign-up on a server
/// that proves addresses by email acts on its address before it answers, and
/// hands a new address its welcome's verification token, which the
/// end-to-end stack follows as the email's link would. Unset in every
/// shipped configuration.
pub const EXPOSE_VERIFICATION_CODE_SETTING: &str =
    "EXPOSE_VERIFICATION_CODE_IN_API_RESPONSE_FOR_E2E";

/// Whether `env` switches the test-only seam on, read as Node reads it
/// (`parseBooleanEnvVar(..., false, { isExact: true })`): only `true`,
/// written exactly so. Any other value keeps it off, and `warnings` says so.
pub fn exposes_verification_code_for_e2e(
    env: &EnvSource,
    warnings: &mut Vec<ConfigWarning>,
) -> bool {
    env.parse_switch(EXPOSE_VERIFICATION_CODE_SETTING, false, true, warnings)
}

/// Unified authentication, authorization, OIDC, WebAuthn, and SAML error type.
#[derive(Debug, Error)]
pub enum AuthError {
    /// HTTP 400 Bad Data / Bad Request.
    #[error("{0}")]
    BadData(String),
    /// HTTP 401 Not Authenticated.
    #[error("{0}")]
    NotAuthenticated(String),
    /// HTTP 403 Forbidden.
    #[error("{0}")]
    Forbidden(String),
    /// HTTP 404 Not Found.
    #[error("{0}")]
    NotFound(String),
    /// HTTP 409 Conflict.
    #[error("{0}")]
    Conflict(String),
    /// HTTP 422 Not Authorized.
    #[error("{0}")]
    NotAuthorized(String),
    /// HTTP 429 Too Many Requests.
    #[error("{0}")]
    TooManyRequests(String),
    /// HTTP 500 Internal Server Error.
    #[error("{0}")]
    Internal(String),
    /// HTTP 503 Service Unavailable (fail-closed store / config outage).
    #[error("{0}")]
    ServiceUnavailable(String),
    /// HTTP 504 Query Timeout (PostgreSQL statement timeout / canceled query).
    #[error("{0}")]
    QueryTimeout(String),
    /// HTTP 400 Bad Data with structured wire details (e.g. `refusalCode`,
    /// `reauthenticationPurpose`), matching `ReauthenticationRequiredException` (#14490).
    #[error("{message}")]
    Refused {
        /// Human-readable refusal reason.
        message: String,
        /// Extra JSON fields serialized alongside `error`.
        details: Map<String, Value>,
    },
    /// A refusal its route throws, answered as Node's error handler answers
    /// one (`expressErrorHandler`): its words in `error`, and when it says
    /// when to come back, `Retry-After`
    /// (`PublicMessageRateLimit.setRetryAfterFor`).
    #[error("{error}")]
    Thrown {
        /// The refusal.
        error: Box<AuthError>,
        /// When to come back, in seconds.
        retry_after_seconds: Option<u64>,
    },
}

impl AuthError {
    /// `error`, thrown by its route ([`AuthError::Thrown`]).
    pub fn thrown(error: AuthError, retry_after_seconds: Option<u64>) -> Self {
        Self::Thrown {
            error: Box::new(error),
            retry_after_seconds,
        }
    }

    /// Maps this error to OneUptime's exact `ExceptionCode`.
    pub fn exception_code(&self) -> ExceptionCode {
        match self {
            Self::BadData(_) | Self::Refused { .. } => ExceptionCode::BadDataException,
            Self::NotAuthenticated(_) => ExceptionCode::NotAuthenticatedException,
            Self::Forbidden(_) => ExceptionCode::ForbiddenException,
            Self::NotFound(_) => ExceptionCode::NotFoundException,
            Self::Conflict(_) => ExceptionCode::ConflictException,
            Self::NotAuthorized(_) => ExceptionCode::NotAuthorizedException,
            Self::TooManyRequests(_) => ExceptionCode::TooManyRequestsException,
            Self::Internal(_) => ExceptionCode::ServerException,
            Self::ServiceUnavailable(_) => ExceptionCode::ServiceUnavailableException,
            Self::QueryTimeout(_) => ExceptionCode::QueryTimeoutException,
            Self::Thrown { error, .. } => error.exception_code(),
        }
    }

    /// HTTP status code matching `ExceptionCode`.
    pub fn status_code(&self) -> StatusCode {
        StatusCode::from_u16(self.exception_code().http_status())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
    }

    /// Builds a wire-parity JSON error body using `ou-wire`: the words in
    /// `message`, as a route that sends its refusal itself answers it
    /// (`Response.sendErrorResponse`), or in `error` for one it throws
    /// ([`AuthError::Thrown`]).
    pub fn to_wire_body(&self) -> Map<String, Value> {
        let (field, details) = match self {
            Self::Thrown { .. } => (ErrorField::Error, None),
            Self::Refused { details, .. } => (ErrorField::Error, Some(details)),
            _ => (ErrorField::Message, None),
        };
        let resp = build_error_response(
            self.exception_code(),
            &self.to_string(),
            field,
            details,
            None,
            None,
        );
        resp.body
    }

    /// The answer Node's error handler gives a refusal its route throws
    /// (`expressErrorHandler`): the words in `error`. A refusal a route
    /// sends itself (`Response.sendErrorResponse`) has them in `message`,
    /// as `into_response` answers.
    pub fn into_thrown_response(self) -> Response {
        match self {
            Self::Thrown { .. } => self.into_response(),
            error => Self::thrown(error, None).into_response(),
        }
    }
}

/// The status and body `to_wire_body` gives. `Retry-After` only for a
/// thrown refusal that says when to come back: Identity's other refusals
/// never do (Node throws its `ServiceUnavailableException`s here without
/// `retryAfterSeconds`).
impl IntoResponse for AuthError {
    fn into_response(self) -> Response {
        let body = Json(Value::Object(self.to_wire_body()));
        let mut response = (self.status_code(), body).into_response();
        if let Self::Thrown {
            retry_after_seconds: Some(seconds),
            ..
        } = self
        {
            let seconds = HeaderValue::from(seconds);
            response.headers_mut().insert(header::RETRY_AFTER, seconds);
        }
        response
    }
}

impl From<ou_crypto::CryptoError> for AuthError {
    fn from(err: ou_crypto::CryptoError) -> Self {
        Self::BadData(err.to_string())
    }
}

impl From<ou_cache::CacheError> for AuthError {
    fn from(err: ou_cache::CacheError) -> Self {
        Self::ServiceUnavailable(err.to_string())
    }
}

impl From<ou_http_kit::ssrf::SsrfError> for AuthError {
    fn from(err: ou_http_kit::ssrf::SsrfError) -> Self {
        Self::BadData(err.to_string())
    }
}

impl From<ou_http_kit::client::HttpClientError> for AuthError {
    fn from(err: ou_http_kit::client::HttpClientError) -> Self {
        match err {
            ou_http_kit::client::HttpClientError::Ssrf(e) => Self::BadData(e.to_string()),
            other => Self::ServiceUnavailable(other.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_config_protocol_and_all_error_variants() {
        assert_eq!(HttpProtocol::Http.scheme(), "http");
        assert_eq!(HttpProtocol::Https.scheme(), "https");
        assert!(!HttpProtocol::Http.is_https());
        assert!(HttpProtocol::Https.is_https());

        let cfg = AuthConfig::new("oneuptime.example.com", HttpProtocol::Https, "secret-xyz");
        assert_eq!(cfg.server_address(), "https://oneuptime.example.com");
        assert_eq!(
            cfg.identity_address(),
            "https://oneuptime.example.com/identity"
        );

        let cases = [
            (
                AuthError::BadData("bad".to_string()),
                StatusCode::BAD_REQUEST,
            ),
            (
                AuthError::NotAuthenticated("unauth".to_string()),
                StatusCode::UNAUTHORIZED,
            ),
            (
                AuthError::Forbidden("forbid".to_string()),
                StatusCode::FORBIDDEN,
            ),
            (AuthError::NotFound("nf".to_string()), StatusCode::NOT_FOUND),
            (
                AuthError::Conflict("conf".to_string()),
                StatusCode::CONFLICT,
            ),
            (
                AuthError::NotAuthorized("notauthz".to_string()),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                AuthError::TooManyRequests("rl".to_string()),
                StatusCode::TOO_MANY_REQUESTS,
            ),
            (
                AuthError::Internal("int".to_string()),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                AuthError::ServiceUnavailable("down".to_string()),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
        ];
        for (err, expected_status) in cases {
            assert_eq!(err.status_code(), expected_status);
            let body = err.to_wire_body();
            assert!(body.contains_key("message"));
            let resp = err.into_response();
            assert_eq!(resp.status(), expected_status);
        }
        // A refusal thrown says it in `error`, and when to come back if it can.
        let later = AuthError::thrown(AuthError::TooManyRequests("later".to_string()), Some(7));
        assert_eq!(later.to_string(), "later");
        assert!(later.to_wire_body().contains_key("error"));
        let resp = later.into_response();
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
        let retry_after = resp.headers().get(header::RETRY_AFTER);
        assert_eq!(retry_after, Some(&HeaderValue::from(7_u64)));

        let from_crypto: AuthError = ou_crypto::CryptoError::MalformedCiphertext.into();
        assert_eq!(from_crypto.status_code(), StatusCode::BAD_REQUEST);
        let from_cache: AuthError = ou_cache::CacheError::Backend("down".to_string()).into();
        assert_eq!(from_cache.status_code(), StatusCode::SERVICE_UNAVAILABLE);
        let from_ssrf: AuthError =
            ou_http_kit::ssrf::SsrfError::Blocked("blocked".to_string()).into();
        assert_eq!(from_ssrf.status_code(), StatusCode::BAD_REQUEST);
        let from_http_ssrf: AuthError = ou_http_kit::client::HttpClientError::Ssrf(
            ou_http_kit::ssrf::SsrfError::Blocked("blocked".to_string()),
        )
        .into();
        assert_eq!(from_http_ssrf.status_code(), StatusCode::BAD_REQUEST);
        let from_http_tx: AuthError =
            ou_http_kit::client::HttpClientError::Transport("timeout".to_string()).into();
        assert_eq!(from_http_tx.status_code(), StatusCode::SERVICE_UNAVAILABLE);
    }
}
