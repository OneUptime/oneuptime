//! Complete Axum Identity Routers covering:
//! - `/api/identity` (and `/` alias): Auth, Sessions, 2FA, Passkeys, Mobile PKCE, Google/Microsoft
//!   Sign-In, Reseller, First Account, Sign-In Methods, Project SSO Confirmation, SAML Signing Cert,
//!   all 5 SAML scopes (including Project/Global SLO), and all 5 OIDC scopes.
//! - `/status-page/*` and `/api/identity/status-page/*`: StatusPage Private User Auth.
//! - `/api/dashboard/private-user/*`: Public Dashboard Private User Auth.
//! - `/api/form/private-user/*`: Public Form Private User Auth.
//! - `/api/user-webauthn/*`: Authenticated WebAuthn/Passkey Registration.

pub use crate::store::*;

use crate::account_links::{
    has_expired, hash_link_token, is_hyphenated_uuid, read_magic_link_token,
    EMAIL_CHANGE_ADDRESS_TAKEN_MESSAGE, INCOMPLETE_RESET_LINK_MESSAGE,
    INCOMPLETE_VERIFICATION_LINK_MESSAGE, MAGIC_LINK_EXPIRY_MINUTES, MAGIC_LINK_INVALID_MESSAGE,
    MAGIC_LINK_TURNED_OFF_MESSAGE, REGISTRATION_LINK_EXPIRY_DAYS, RESET_LINK_EXPIRED_MESSAGE,
    RESET_LINK_INVALID_MESSAGE, RESET_PASSWORD_LINK_EXPIRY_DAYS, SET_PASSWORD_LINK_EXPIRY_DAYS,
    STATUS_PAGE_MAGIC_LINK_NOT_AVAILABLE_MESSAGE, STATUS_PAGE_MAGIC_LINK_SSO_REQUIRED_MESSAGE,
    STATUS_PAGE_MAGIC_LINK_TURNED_OFF_MESSAGE, UNVERIFIED_SIGN_IN_MESSAGE,
    VERIFICATION_EMAIL_RESEND_INVALID_MESSAGE, VERIFICATION_LINK_EXPIRED_MESSAGE,
    VERIFICATION_LINK_INVALID_MESSAGE, VERIFY_EMAIL_LINK_EXPIRY_DAYS,
};
use crate::account_mail::{
    AccountMail, AccountMailKind, AccountMailer, AccountSecurityEvent, AccountSecurityMail,
    ExtendedAccountMail, ExtendedAccountMailKind, SsoSignInProjectLink, StatusPageEmailDelivery,
    UndeliveredAccountMailer, PRODUCT_NAME,
};
use crate::after_answer::AfterAnswer;
use crate::attempt_limits::{count_attempt, AttemptLimits};
use crate::attribution::{
    SignUpAttribution, SIGN_IN_ATTRIBUTION_COOKIE_NAME, SIGN_IN_ATTRIBUTION_COOKIE_PATH,
};
use crate::confirmation_page;
use crate::crypto_tokens::{
    build_all_cookies_removal, build_dashboard_private_user_cookies,
    build_dashboard_private_user_removal, build_form_private_user_cookies,
    build_form_private_user_removal, build_global_sso_cookie, build_project_sso_cookie,
    build_status_page_session_cookies, build_status_page_session_removal,
    build_status_page_sign_out_removal, build_user_session_cookies, cookie_names,
    generate_backup_codes, generate_opaque_token, generate_totp_secret, hash_backup_code,
    parse_cookie_header, totp_otp_url, verify_totp_code, BuiltCookie, CredentialGuard,
    DashboardPrivateUserSessionClaims, DecodeOptions, FormPrivateUserSessionClaims, JsonWebToken,
    JsonWebTokenPurpose, MasterAdminTwoFactorRequirement, PasswordHash, ResellerClaims,
    SessionSignOutClaims, SsoSignInClaims, StatusPageSessionClaims, StatusPageSignOutClaims,
    TwoFactorRequirementAccount, UserSessionClaims, UserSessionCookieInput,
    DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS, SIGN_IN_AUTHENTICATOR_APP_NAME,
};
use crate::failed_sign_ins::{AttemptedSignIn, FailedSignIns};
use crate::first_admin::{self, FIRST_ACCOUNT_MADE_MESSAGE};
use crate::identity_provider_sign_out::{
    post_logout_redirect_uri, OidcSessionSignIn, GLOBAL_OIDC, PROJECT_OIDC,
};
use crate::invitation_email_window::InvitationEmailWindow;
use crate::invitation_sso_sign_in;
use crate::message_limits::{MessageKind, MessageLimits, MessagePermit};
use crate::message_page;
use crate::oidc::{
    build_oidc_authorization_url, build_oidc_state_cookie,
    complete_oidc_code_exchange_with_name_claim, discover_oidc_provider,
    evaluate_provider_sign_in_gate, is_valid_email, verify_oidc_state_cookie, ExistingProviderUser,
    GoogleSignIn, MicrosoftSignIn, MobileSsoExchangeRequest, MobileSsoHandOff, MobileSsoSignIn,
    OidcAuthParameters, OidcEmailVerificationGate, OidcHttpFetcher, OidcScope,
    OidcStateCookiePayload, ProviderSignInAccountCheck, ProviderSignInDecision,
    MOBILE_SSO_HAND_OFF_EXPIRED_ERROR, MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE,
    MOBILE_SSO_HAND_OFF_FAILED_ERROR, OIDC_RESPONSE_REFUSAL, OIDC_STATE_COOKIE_TTL_SECONDS,
    SSO_REQUIRED_SIGN_IN_MESSAGE, SSO_REQUIRED_SIGN_UP_MESSAGE,
};
use crate::passkeys::{
    assert_passkey_origin, build_passkey_login_cookie, challenge_keys,
    generate_passkey_authentication_options, generate_registration_options,
    generate_security_key_authentication_options, is_valid_b64url_32,
    verify_authentication_assertion, verify_registration_response, AuthenticationAssertionPayload,
    ChallengeStore, MobilePasskeyExchangeRequest, MobilePasskeyLogin, MobilePasskeyRequest,
    RegistrationResponsePayload, RelyingPartyConfig, StoredWebAuthnCredential,
    UserVerificationPolicy,
};
use crate::password_rule::{password_validation_error, supplied_password_error};
use crate::project_sso_confirmation::{
    confirm_account_page, confirm_new_account_page, expired_link_page, invalid_link_page,
    is_confirmation_signature_valid, is_project_sso_kind, outcome_page, project_name,
    read_new_account_token, request_confirmation, request_confirmation_for_new_account,
    PROJECT_SSO_NEW_ACCOUNT_PARAMETER,
};
use crate::reauthentication::is_reauthentication_confirmed;
use crate::request_fields::{self, present_password, typed_text, TextType};
use crate::request_origin::{
    create_saml_sign_in_again_request_id, extract_device_info, judge_sign_in_again, read_auth_time,
    read_saml_sign_in_again_request_id, read_state_requested_at, RequestDeviceInfo, RequestOrigin,
    SecondFactor, SessionSignIn, SessionSignInAgain, SignInMethod, TrustedGeoHeaderNames,
    UserAgentDevice, REAUTHENTICATION_WINDOW_IN_MINUTES,
};
use crate::request_transport::request_cookie_protocol;
use crate::saml::{
    create_saml_request_url, encode_uri_component, filter_project_teams,
    is_usable_single_logout_url, verify_saml_response, GlobalSsoAttachment, GlobalSsoProvisioning,
    ProjectSsoGateOutcome, ProjectSsoGateReason, ProjectSsoGateUser, ProjectSsoIdentityBinding,
    ProjectSsoSignInGate, SamlAssertionOneTimeUse, SamlLogoutMessageKind, SamlNameId,
    SamlProviderKind, SamlServiceProvider, SamlSingleLogout, SsoTeamMembershipOutcome,
    PROJECT_SSO_CONFIRMATION_REQUIRED_ERROR, PROJECT_SSO_CONFIRMATION_REQUIRED_MESSAGE,
    PROJECT_SSO_CONFIRMATION_REQUIRED_TITLE, PROJECT_SSO_IDENTITY_MISMATCH_ERROR,
    PROJECT_SSO_SIGN_IN_REFUSED_ERROR, PROJECT_SSO_SIGN_IN_REFUSED_TITLE,
    SAML_SIGN_OUT_NOT_CONFIRMED_MESSAGE, SAML_SIGN_OUT_NOT_CONFIRMED_TITLE,
    SAML_SIGN_OUT_NOT_SET_UP_MESSAGE, SAML_SIGN_OUT_NOT_SET_UP_TITLE,
    SAML_SIGN_OUT_REQUEST_REFUSED_MESSAGE, SAML_SIGN_OUT_REQUEST_REFUSED_TITLE,
    SAML_STATUS_REQUESTER, SAML_STATUS_RESPONDER, SAML_STATUS_SUCCESS,
};
use crate::second_step;
use crate::server_sending::{
    NoSeatLimit, SeatLimitChecker, PASSWORD_RESET_CANNOT_BE_EMAILED_MESSAGE,
    REGISTRATION_LINK_CANNOT_BE_EMAILED_MESSAGE, SIGN_IN_LINK_CANNOT_BE_EMAILED_MESSAGE,
    SSO_SIGN_IN_LINKS_CANNOT_BE_EMAILED_MESSAGE,
};
use crate::session_length::{
    access_token_lifetime_in_seconds, decide_renewal, session_end, sso_sign_in_lifetime_in_seconds,
    NoSessionLengths, Renewal, RenewalReport, SessionEndReason, SessionFacts, SessionLengthSource,
    SessionLengths, REPORTS_ACTIVITY_WHILE_IN_USE_FIELD,
};
use crate::sign_up_attempt::{self, SignUpAttemptKind};
use crate::two_factor_wrong_codes::{CodeCheck, TwoFactorCodeKind, TwoFactorWrongCodes};
use crate::verification_resend::{
    evaluate, fence_retry_after_seconds, generate_sign_up_resend_token, resend_reply,
    verify_resend_token, verify_sign_up_resend_token, ResendDecision, SignUpResendTokenClaims,
    VERIFICATION_EMAIL_RESEND_COOLDOWN_SECONDS, VERIFICATION_EMAIL_RESEND_FENCE_NAMESPACE,
    VERIFICATION_EMAIL_RESEND_HISTORY_LIMIT, VERIFICATION_EMAIL_RESEND_MAX_LINK_AGE_DAYS,
    VERIFICATION_EMAIL_RESEND_TOKEN_EXPIRY_SECONDS, VERIFICATION_EMAIL_RESEND_WINDOW_SECONDS,
};
use crate::{AuthConfig, AuthError, HttpProtocol};
use async_trait::async_trait;
use axum::extract::rejection::FormRejection;
use axum::extract::{ConnectInfo, FromRequestParts, Path, Query, RawQuery, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, MethodRouter};
use axum::{Form, Json, Router};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_config::{js, EnvSource};
use ou_db_pg::session_audit::SignInFailureReason;
use ou_db_pg::{PermissionRefreshRelay, PermissionRefresher};
use ou_runtime::app_metrics::access::{count_auth_attempt, AuthMethod};
use ou_security::disposable_email::DISPOSABLE_EMAIL_SIGN_IN_TITLE;
use ou_security::email_domain_blocklist;
use ou_security::{
    build_rate_limit_response, ip_allowlist_allows, CaptchaVerifier, IdentityRateLimitBucket,
    SameOriginRequest,
};
use ou_wire::pagination::{DEFAULT_LIMIT, LIMIT_PER_PROJECT};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

/// Whose consent a project SSO sign-in asks after when no account has its
/// address (Node's `NO_ACCOUNT_CONSENT_STAND_IN`): nobody's, so the answer is
/// always no, and the read takes the time a real one does.
pub const NO_ACCOUNT_CONSENT_STAND_IN: &str = "00000000-0000-4000-8000-000000000000";

/// Details of a newly created user account passed to [`UserCreatedObserver`]
/// (`UserService.onCreateSuccess`, #14691).
#[derive(Debug, Clone)]
pub struct CreatedUserEvent {
    /// New user's UUID string.
    pub user_id: String,
    /// User's normalized email address.
    pub email: String,
    /// User's full name (empty if omitted).
    pub name: String,
    /// Optional company phone number captured at sign-up.
    pub company_phone_number: Option<String>,
    /// Optional company name captured at sign-up.
    pub company_name: Option<String>,
    /// Optional marketing attribution captured at sign-up.
    pub attribution: Option<SignUpAttribution>,
}

/// Observer invoked in the background after a new user account is created in `ou-auth`
/// (e.g. posting to `NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER`, #14691).
#[async_trait]
pub trait UserCreatedObserver: Send + Sync + std::fmt::Debug {
    /// Called after a user account row has been inserted. Never fails the sign-up.
    async fn on_user_created(&self, event: CreatedUserEvent);
}

/// Shared state passed to all Identity Axum handlers.
#[derive(Debug, Clone)]
pub struct IdentityAppState {
    /// Installation authentication config.
    pub config: AuthConfig,
    /// WebAuthn Relying Party configuration derived from `config`.
    pub rp: RelyingPartyConfig,
    /// Persistence backend (`IdentityStore`).
    pub store: Arc<dyn IdentityStore>,
    /// Atomic challenge / replay / mobile-code store (`ChallengeStore`).
    pub challenges: Arc<dyn ChallengeStore>,
    /// SSRF-guarded HTTP fetcher for OIDC & social providers.
    pub oidc_fetcher: Arc<dyn OidcHttpFetcher>,
    /// Delivers the account emails (`AccountMailer`): nothing is delivered
    /// until one is set with [`IdentityAppState::with_mailer`].
    pub mailer: Arc<dyn AccountMailer>,
    /// Work started after an answer has gone (`AfterAnswer`).
    pub after_answer: AfterAnswer,
    /// What the credential routes' attempts are counted by (Node's
    /// `IdentityRateLimit`): by default Node's limits, counted in this
    /// process ([`AttemptLimits::default`]).
    pub attempt_limits: Arc<AttemptLimits>,
    /// Where the server's session lengths come from: none until one is set
    /// with [`IdentityAppState::with_session_lengths`], as in Node's
    /// Community Edition.
    pub session_length_source: Arc<dyn SessionLengthSource>,
    /// What the emails the routes send to an address their caller names are
    /// counted by (Node's `PublicMessageRateLimit`): by default Node's
    /// limits, counted in this process ([`MessageLimits::default`]).
    pub message_limits: Arc<MessageLimits>,
    /// What builds the permissions of whoever signs in, for every server
    /// (`AccessTokenService.refreshUserAllPermissions`): nothing is built
    /// until [`IdentityAppState::with_permission_refresher`] fills it.
    pub permissions: PermissionRefreshRelay,
    /// Operator-configured CDN geolocation header names
    /// (`TRUSTED_GEO_*_HEADER`): none are read unless configured.
    pub trusted_geo_headers: TrustedGeoHeaderNames,
    /// Enterprise seat-limit check run before creating a new user (`#13938`):
    /// a no-op until set with [`IdentityAppState::with_seat_limit_checker`].
    pub seat_limit_checker: Arc<dyn SeatLimitChecker>,
    /// The wrong second-step codes of each account: counted in this process
    /// until set with [`IdentityAppState::with_wrong_codes`].
    pub wrong_codes: Arc<TwoFactorWrongCodes>,
    /// The hCaptcha check of the routes Node asks one of (`CaptchaUtil`):
    /// signing up, the first step of signing in with a password, and asking
    /// for a sign-in link or for SSO sign-in links. Off until set with
    /// [`IdentityAppState::with_captcha`] (`CAPTCHA_ENABLED`).
    pub captcha: CaptchaVerifier,
    /// The installation's SAML signing key once read from the store: it never changes while a
    /// process runs (Node's `InstanceSamlSigningKeyService`).
    pub instance_saml_signing_key: Arc<tokio::sync::OnceCell<Option<crate::saml::SamlSigningKey>>>,
    /// Where failed sign-ins to existing accounts are counted and recorded for the audit log
    /// (issue #6788): nowhere until [`IdentityAppState::with_failed_sign_ins`] says, as on a
    /// server without the Enterprise Edition's audit log.
    pub failed_sign_ins: Option<FailedSignIns>,
    /// Optional observer notified in the background whenever a new user account is created
    /// (`NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER`, #14691).
    pub user_created_observer: Option<Arc<dyn UserCreatedObserver>>,
}

impl IdentityAppState {
    /// Builds `IdentityAppState`, deriving `RelyingPartyConfig` from `config`.
    pub fn new(
        config: AuthConfig,
        store: Arc<dyn IdentityStore>,
        challenges: Arc<dyn ChallengeStore>,
        oidc_fetcher: Arc<dyn OidcHttpFetcher>,
    ) -> Result<Self, AuthError> {
        let rp = RelyingPartyConfig::from_host(config.protocol, &config.host)?;
        let env = EnvSource::new();
        Ok(Self {
            config,
            rp,
            store,
            challenges,
            oidc_fetcher,
            mailer: Arc::new(UndeliveredAccountMailer),
            after_answer: AfterAnswer::default(),
            attempt_limits: Arc::new(AttemptLimits::default()),
            session_length_source: Arc::new(NoSessionLengths),
            message_limits: Arc::new(MessageLimits::default()),
            permissions: PermissionRefreshRelay::new(),
            trusted_geo_headers: TrustedGeoHeaderNames::from_env(&env),
            seat_limit_checker: Arc::new(NoSeatLimit),
            wrong_codes: Arc::new(TwoFactorWrongCodes::default()),
            captcha: CaptchaVerifier::new(false, None),
            instance_saml_signing_key: Arc::default(),
            failed_sign_ins: None,
            user_created_observer: None,
        })
    }

    /// The same state, notifying `observer` in the background whenever a new user account is created.
    pub fn with_user_created_observer(mut self, observer: Arc<dyn UserCreatedObserver>) -> Self {
        self.user_created_observer = Some(observer);
        self
    }

    /// Notifies the configured [`UserCreatedObserver`] in the background via [`AfterAnswer`].
    pub(crate) fn notify_user_created(&self, event: CreatedUserEvent) {
        let Some(observer) = self.user_created_observer.clone() else {
            return;
        };
        self.after_answer.run(async move {
            observer.on_user_created(event).await;
        });
    }

    /// The same state, recording failed sign-ins to existing accounts with `failed_sign_ins`.
    pub fn with_failed_sign_ins(mut self, failed_sign_ins: FailedSignIns) -> Self {
        self.failed_sign_ins = Some(failed_sign_ins);
        self
    }

    /// Records a failed attempt on the account `user_id` for the audit log once the answer has
    /// gone ([`FailedSignIns::record`]): nothing where no audit log records it.
    pub fn record_failed_sign_in(
        &self,
        user_id: &str,
        reason: SignInFailureReason,
        sign_in: AttemptedSignIn,
        origin: &RequestOrigin,
    ) {
        if let Some(failed) = &self.failed_sign_ins {
            failed.record(&self.after_answer, user_id, reason, sign_in, origin);
        }
    }

    /// The SAML signing key this server signs with: the configured one, else the installation's
    /// own, read from the store or made there by whichever server asks first (Node's
    /// `InstanceSamlSigningKeyService.getKeyPair`). `None` where no key can be kept.
    pub async fn saml_signing_key(&self) -> Result<Option<crate::saml::SamlSigningKey>, AuthError> {
        if let Some(key) = &self.config.saml_signing_key {
            return Ok(Some(key.clone()));
        }
        let read = self
            .instance_saml_signing_key
            .get_or_try_init(|| self.store.instance_saml_signing_key())
            .await?;
        Ok(read.clone())
    }

    /// The same state, counting each account's wrong second-step codes in
    /// `wrong_codes`, which every server shares.
    pub fn with_wrong_codes(mut self, wrong_codes: TwoFactorWrongCodes) -> Self {
        self.wrong_codes = Arc::new(wrong_codes);
        self
    }

    /// The same state, checking the captcha of the routes Node asks one of
    /// with `captcha`.
    pub fn with_captcha(mut self, captcha: CaptchaVerifier) -> Self {
        self.captcha = captcha;
        self
    }

    /// The same state, enforcing Enterprise license seat limits with `checker`.
    pub fn with_seat_limit_checker(mut self, checker: Arc<dyn SeatLimitChecker>) -> Self {
        self.seat_limit_checker = checker;
        self
    }

    /// The same state, reading CDN location headers from `headers`.
    pub fn with_trusted_geo_headers(mut self, headers: TrustedGeoHeaderNames) -> Self {
        self.trusted_geo_headers = headers;
        self
    }

    /// The same state, building the permissions of whoever signs in with
    /// `refresher`.
    pub fn with_permission_refresher(self, refresher: Arc<dyn PermissionRefresher>) -> Self {
        self.permissions.relay_to(refresher);
        self
    }

    /// The same state, delivering account email with `mailer`.
    pub fn with_mailer(mut self, mailer: Arc<dyn AccountMailer>) -> Self {
        self.mailer = mailer;
        self
    }

    /// The same state, counting the credential routes' attempts by `limits`.
    pub fn with_attempt_limits(mut self, limits: AttemptLimits) -> Self {
        self.attempt_limits = Arc::new(limits);
        self
    }

    /// The same state, counting the emails the routes send to an address
    /// their caller names by `limits`.
    pub fn with_message_limits(mut self, limits: MessageLimits) -> Self {
        self.message_limits = Arc::new(limits);
        self
    }

    /// The same state, holding sessions to the lengths `source` sets (the
    /// Enterprise Edition's `getUserSessionLengths`).
    pub fn with_session_lengths(mut self, source: Arc<dyn SessionLengthSource>) -> Self {
        self.session_length_source = source;
        self
    }

    /// The server's session lengths as Node takes them
    /// (`EnterpriseEdition.getUserSessionLengths`): each value out of its
    /// range unset, and none when nothing is left set. An error when they
    /// cannot be read: a session is never let last longer than it may.
    pub async fn session_lengths(&self) -> Result<Option<SessionLengths>, AuthError> {
        let lengths = self.session_length_source.user_session_lengths().await?;
        Ok(lengths.and_then(SessionLengths::limits))
    }
}

/// Mounts the complete OneUptime Identity HTTP router tree:
/// - `/api/identity/*` and `/*` alias
/// - `/api/identity/status-page/*` and `/status-page/*`
/// - `/api/dashboard/private-user/*`
/// - `/api/form/private-user/*`
/// - `/api/user-webauthn/*`
pub fn build_identity_router(state: Arc<IdentityAppState>) -> Router {
    let limits = &state.attempt_limits;
    let core = identity_core_routes(limits);
    let status_page = status_page_routes(limits);
    let dashboard_private = dashboard_private_routes(limits);
    let form_private = form_private_routes(limits);
    let webauthn = user_webauthn_routes();

    Router::new()
        .nest("/api/identity/status-page", status_page.clone())
        .nest("/status-page", status_page)
        .nest("/api/identity", core.clone())
        .nest("/api/dashboard/private-user", dashboard_private)
        .nest("/api/form/private-user", form_private)
        .nest("/api/user-webauthn", webauthn)
        .merge(core)
        .with_state(state)
}

type IdentityRoute = MethodRouter<Arc<IdentityAppState>>;

/// Per-request transport, client IP, and origin metadata derived from the
/// HTTP request's headers, URI, and peer address (#14044, #14043).
#[derive(Debug, Clone)]
struct RequestMeta {
    /// Whether cookies on this response carry `; Secure` (`RequestTransport.isHttps`).
    cookie_protocol: HttpProtocol,
    /// Client IP resolved through `TRUSTED_PROXY_HOPS`.
    client_ip: Option<String>,
    /// Origin metadata (`ip_address`, CDN `location`, `UserAgentDevice` description).
    origin: RequestOrigin,
}

impl FromRequestParts<Arc<IdentityAppState>> for RequestMeta {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<IdentityAppState>,
    ) -> Result<Self, Self::Rejection> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ConnectInfo(address)| address.ip());
        let hops = state.attempt_limits.trusted_proxy_hops();
        let cookie_protocol =
            request_cookie_protocol(&state.config, &parts.headers, Some(&parts.uri), hops);
        let client_ip = state.attempt_limits.resolve_client_ip(&parts.headers, peer);
        let origin = RequestOrigin::from_headers(
            &parts.headers,
            client_ip.clone(),
            &state.trusted_geo_headers,
        );
        Ok(Self {
            cookie_protocol,
            client_ip,
            origin,
        })
    }
}

/// Who a request's emails are counted for ([`MessageLimits::client_of`]):
/// its address, as the trusted proxies tell it.
struct MessageClient(String);

impl FromRequestParts<Arc<IdentityAppState>> for MessageClient {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<IdentityAppState>,
    ) -> Result<Self, Self::Rejection> {
        let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>();
        let peer = peer.map(|ConnectInfo(address)| address.ip());
        Ok(Self(state.message_limits.client_of(&parts.headers, peer)))
    }
}

/// What every dashboard and form sign-in route refuses before anything else.
#[derive(Debug, Clone, Copy)]
struct SignInGuard {
    /// The refusal of a request another site's page had a browser send.
    foreign_page_message: &'static str,
    /// Whether the route takes a body, and so takes only JSON.
    takes_body: bool,
}

impl SignInGuard {
    /// A dashboard's sign-in route.
    const fn dashboard(takes_body: bool) -> Self {
        let foreign_page_message = "This dashboard can only be signed in to from its own page.";
        Self {
            foreign_page_message,
            takes_body,
        }
    }

    /// A form's sign-in route.
    const fn form(takes_body: bool) -> Self {
        let foreign_page_message = "This form can only be signed in to from its own page.";
        Self {
            foreign_page_message,
            takes_body,
        }
    }
}

/// `route`, refusing first a request a browser sent from a page that is not
/// the host's own (Node's `refuseForeignPageRequests`: the page is served on
/// the host the request goes to), and then, for a route that takes a body,
/// one that is not JSON (`requireJsonBody`): the one kind no page of another
/// site can have a browser send without a preflight.
fn guarded(route: IdentityRoute, guard: SignInGuard) -> IdentityRoute {
    route.route_layer(from_fn_with_state(guard, refuse_what_the_page_did_not_send))
}

async fn refuse_what_the_page_did_not_send(
    State(guard): State<SignInGuard>,
    request: Request,
    next: Next,
) -> Response {
    let headers = request.headers();
    let host = request_hostname(headers, request.uri());
    if SameOriginRequest::is_foreign_page_request_to_host(headers, host.as_deref()) {
        let refusal = AuthError::Forbidden(guard.foreign_page_message.to_string());
        return never_cached(refusal.into_response());
    }
    if guard.takes_body && !SameOriginRequest::is_json_content_type(headers) {
        let refusal = AuthError::BadData("The request must be a JSON object.".to_string());
        return never_cached(refusal.into_response());
    }
    next.run(request).await
}

/// The host a request was sent to, as Node's `getRequestHost` reads it: the
/// `Host` header's hostname, lower-cased and without a trailing dot, or
/// `None` when it names no host. An HTTP/2 request names it in its
/// `:authority` instead.
fn request_hostname(headers: &HeaderMap, uri: &Uri) -> Option<String> {
    let authority = match headers.get(http::header::HOST) {
        Some(host) => host.to_str().ok()?.trim().to_string(),
        None => uri.authority()?.to_string(),
    };
    let is_refused = |c: char| c.is_whitespace() || "@,/?#".contains(c);
    if authority.is_empty() || authority.contains(is_refused) {
        return None;
    }
    let url = url::Url::parse(&format!("http://{authority}")).ok()?;
    let host = url.host_str()?.to_ascii_lowercase();
    Some(host.strip_suffix('.').unwrap_or(&host).to_string()).filter(|host| !host.is_empty())
}

/// `response`, with the headers that keep it out of every cache
/// (`Response.setNoCacheHeaders`).
fn never_cached(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    headers.insert(http::header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(http::header::EXPIRES, HeaderValue::from_static("0"));
    response
}

/// `route`, counting each attempt against `bucket` before anything else
/// (Node's `IdentityRateLimit.getMiddleware(bucket)`, the route's first
/// handler).
fn limited(
    route: IdentityRoute,
    limits: &Arc<AttemptLimits>,
    bucket: IdentityRateLimitBucket,
) -> IdentityRoute {
    route.route_layer(from_fn_with_state(
        (Arc::clone(limits), bucket),
        count_attempt,
    ))
}

/// Counts each sign-in attempt by `method` once it is answered (`trackAuthAttempt`).
async fn count_sign_in_attempt(
    State(method): State<AuthMethod>,
    request: Request,
    next: Next,
) -> Response {
    let response = next.run(request).await;
    count_auth_attempt(method, response.status().as_u16());
    response
}

/// `route`, its attempts counted as sign-ins by `method`: inside the rate limit, as Node counted
/// them in the route's handler, so an attempt the limit refused is not one.
fn sign_in(route: IdentityRoute, method: AuthMethod) -> IdentityRoute {
    route.route_layer(from_fn_with_state(method, count_sign_in_attempt))
}

fn identity_core_routes(limits: &Arc<AttemptLimits>) -> Router<Arc<IdentityAppState>> {
    use IdentityRateLimitBucket as Bucket;
    let limited = |route, bucket| limited(route, limits, bucket);
    Router::new()
        // Core authentication & account lifecycle
        .route(
            "/login",
            limited(
                sign_in(post(handle_login), AuthMethod::Password),
                Bucket::Login,
            ),
        )
        .route(
            "/login-with-magic-link",
            limited(
                sign_in(post(handle_login_with_magic_link), AuthMethod::MagicLink),
                Bucket::MagicLink,
            ),
        )
        .route(
            "/signup",
            limited(
                sign_in(post(handle_signup), AuthMethod::SignUp),
                Bucket::SignUp,
            ),
        )
        .route(
            "/sign-up-invitation",
            limited(post(handle_sign_up_invitation), Bucket::SignUpInvitation),
        )
        .route(
            "/sign-up-invitation/sso",
            limited(
                post(handle_sign_up_invitation_sso),
                Bucket::SignUpInvitation,
            ),
        )
        .route(
            "/invitation-sso-sign-in",
            limited(
                post(handle_invitation_sso_sign_in),
                Bucket::SignUpInvitation,
            ),
        )
        .route("/forgot-password", post(handle_forgot_password))
        .route("/reset-password", post(handle_reset_password))
        .route("/send-magic-link", post(handle_send_magic_link))
        .route("/verify-email", post(handle_verify_email))
        .route(
            "/resend-verification-email",
            limited(
                post(handle_resend_verification_email),
                Bucket::VerificationEmailResend,
            ),
        )
        .route(
            "/refresh-token",
            limited(
                sign_in(post(handle_refresh_token), AuthMethod::RefreshToken),
                Bucket::RefreshToken,
            ),
        )
        .route("/logout", post(handle_logout))
        // Second factor & Passkeys
        .route(
            "/verify-totp-auth",
            limited(post(handle_verify_totp_auth), Bucket::TwoFactor),
        )
        .route(
            "/verify-webauthn-auth",
            limited(post(handle_verify_webauthn_auth), Bucket::TwoFactor),
        )
        .route(
            "/security-key-sign-in-options",
            limited(post(handle_security_key_sign_in_options), Bucket::TwoFactor),
        )
        .route(
            "/verify-totp-enrolment",
            limited(post(handle_verify_totp_enrolment), Bucket::TwoFactor),
        )
        .route(
            "/security-key-enrolment-options",
            limited(
                post(handle_security_key_enrolment_options),
                Bucket::TwoFactor,
            ),
        )
        .route(
            "/verify-security-key-enrolment",
            limited(
                post(handle_verify_security_key_enrolment),
                Bucket::TwoFactor,
            ),
        )
        .route(
            "/verify-backup-code",
            limited(post(handle_verify_backup_code), Bucket::BackupCode),
        )
        .route(
            "/mobile-passkey-enrolment-options",
            limited(
                post(handle_mobile_passkey_enrolment_options),
                Bucket::Passkey,
            ),
        )
        .route(
            "/passkey-login-options",
            limited(post(handle_passkey_login_options), Bucket::Passkey),
        )
        .route(
            "/passkey-login",
            limited(
                sign_in(post(handle_passkey_login), AuthMethod::Passkey),
                Bucket::Passkey,
            ),
        )
        .route(
            "/mobile-passkey-exchange",
            limited(post(handle_mobile_passkey_exchange), Bucket::Passkey),
        )
        // First account, sign-in methods, reseller, mobile SSO exchange
        .route("/first-account", post(handle_first_account))
        .route("/sign-in-methods", get(handle_sign_in_methods))
        .route(
            "/project-sign-in-methods/{projectId}",
            get(handle_project_sign_in_methods),
        )
        .route(
            "/send-sso-sign-in-links",
            post(handle_send_sso_sign_in_links),
        )
        .route(
            "/reseller/auth/{resellerid}",
            limited(post(handle_reseller_auth), Bucket::Login),
        )
        .route(
            "/mobile-sso-exchange",
            limited(post(handle_mobile_sso_exchange), Bucket::MobileSsoExchange),
        )
        // Active session management
        .route("/sessions", get(handle_list_sessions))
        .route(
            "/sessions/revoke-others",
            post(handle_revoke_other_sessions),
        )
        .route("/sessions/{id}/revoke", post(handle_revoke_session))
        // Google & Microsoft Sign-In
        .route("/google/sign-in", get(handle_google_sign_in))
        .route("/google/callback", get(handle_google_callback))
        .route("/microsoft/sign-in", get(handle_microsoft_sign_in))
        .route("/microsoft/callback", get(handle_microsoft_callback))
        // SAML signing cert & Project SSO Confirmation
        .route(
            "/saml-signing-certificate",
            get(handle_saml_signing_certificate),
        )
        .route(
            "/sso-sign-in-confirmation/{kind}/{projectId}/{providerId}",
            get(handle_project_sso_confirmation_get).post(handle_project_sso_confirmation_post),
        )
        // SAML Scope 1: Project SSO + SLO
        .route("/service-provider-login", get(handle_project_saml_sp_login))
        .route(
            "/sso/{projectId}/{projectSsoId}",
            get(handle_project_saml_start),
        )
        .route(
            "/idp-login/{projectId}/{projectSsoId}",
            get(handle_project_saml_acs).post(handle_project_saml_acs),
        )
        .route(
            "/idp-logout/{projectId}/{projectSsoId}",
            get(handle_project_saml_slo_get).post(handle_project_saml_slo_post),
        )
        // SAML Scope 2: Global SSO + SLO
        .route(
            "/global-sso/service-provider-login",
            get(handle_global_saml_sp_login),
        )
        .route("/global-sso/{globalSsoId}", get(handle_global_saml_start))
        .route(
            "/global-idp-login/{globalSsoId}",
            get(handle_global_saml_acs).post(handle_global_saml_acs),
        )
        .route(
            "/global-idp-logout/{globalSsoId}",
            get(handle_global_saml_slo_get).post(handle_global_saml_slo_post),
        )
        // SAML Scope 3: StatusPage SSO
        .route(
            "/status-page-sso/{statusPageId}/{statusPageSsoId}",
            get(handle_status_page_saml_start),
        )
        .route(
            "/status-page-idp-login/{statusPageId}/{statusPageSsoId}",
            post(handle_status_page_saml_acs),
        )
        // SAML Scope 4: Dashboard SSO
        .route(
            "/dashboard-sso/{dashboardId}/{dashboardSsoId}",
            get(handle_dashboard_saml_start),
        )
        .route(
            "/dashboard-idp-login/{dashboardId}/{dashboardSsoId}",
            post(handle_dashboard_saml_acs),
        )
        // SAML Scope 5: Form SSO
        .route(
            "/form-sso/{formId}/{formSsoId}",
            get(handle_form_saml_start),
        )
        .route(
            "/form-idp-login/{formId}/{formSsoId}",
            post(handle_form_saml_acs),
        )
        // OIDC Scope 1: Project OIDC
        .route(
            "/service-provider-login-oidc",
            get(handle_project_oidc_sp_login),
        )
        .route(
            "/oidc/{projectId}/{projectOidcId}",
            get(handle_project_oidc_start),
        )
        .route(
            "/oidc-callback/{projectId}/{projectOidcId}",
            get(handle_project_oidc_callback),
        )
        // OIDC Scope 2: Global OIDC
        .route(
            "/global-oidc/service-provider-login",
            get(handle_global_oidc_sp_login),
        )
        .route("/global-oidc/{globalOidcId}", get(handle_global_oidc_start))
        .route(
            "/global-oidc-callback/{globalOidcId}",
            get(handle_global_oidc_callback),
        )
        // OIDC Scope 3: StatusPage OIDC
        .route(
            "/status-page-oidc/{statusPageId}/{statusPageOidcId}",
            get(handle_status_page_oidc_start),
        )
        .route(
            "/status-page-oidc-callback/{statusPageId}/{statusPageOidcId}",
            get(handle_status_page_oidc_callback),
        )
        // OIDC Scope 4: Dashboard OIDC
        .route(
            "/dashboard-oidc/{dashboardId}/{dashboardOidcId}",
            get(handle_dashboard_oidc_start),
        )
        .route(
            "/dashboard-oidc-callback/{dashboardId}/{dashboardOidcId}",
            get(handle_dashboard_oidc_callback),
        )
        // OIDC Scope 5: Form OIDC
        .route(
            "/form-oidc/{formId}/{formOidcId}",
            get(handle_form_oidc_start),
        )
        .route(
            "/form-oidc-callback/{formId}/{formOidcId}",
            get(handle_form_oidc_callback),
        )
}

fn status_page_routes(limits: &Arc<AttemptLimits>) -> Router<Arc<IdentityAppState>> {
    let bucket = IdentityRateLimitBucket::StatusPageLogin;
    Router::new()
        .route("/login", limited(post(handle_sp_login), limits, bucket))
        .route("/logout/{statuspageid}", post(handle_sp_logout))
        .route("/refresh-token/{statuspageid}", post(handle_sp_refresh))
        .route("/forgot-password", post(handle_sp_forgot_password))
        .route("/reset-password", post(handle_sp_reset_password))
        .route("/send-magic-link", post(handle_sp_send_magic_link))
        .route(
            "/login-with-magic-link/{statuspageid}",
            post(handle_sp_login_magic_link),
        )
        .route(
            "/exchange-login-code/{statuspageid}",
            post(handle_sp_exchange_code),
        )
}

fn dashboard_private_routes(limits: &Arc<AttemptLimits>) -> Router<Arc<IdentityAppState>> {
    let bucket = IdentityRateLimitBucket::DashboardPrivateUserLogin;
    let (body, no_body) = (SignInGuard::dashboard(true), SignInGuard::dashboard(false));
    let login = limited(post(handle_dash_login), limits, bucket);
    Router::new()
        .route("/login/{dashboardId}", guarded(login, body))
        .route(
            "/logout/{dashboardId}",
            guarded(post(handle_dash_logout), no_body),
        )
        .route(
            "/refresh-token/{dashboardId}",
            guarded(post(handle_dash_refresh), no_body),
        )
        .route(
            "/forgot-password/{dashboardId}",
            guarded(post(handle_dash_forgot_password), body),
        )
        .route(
            "/reset-password/{dashboardId}",
            guarded(post(handle_dash_reset_password), body),
        )
        .route(
            "/exchange-login-code/{dashboardId}",
            guarded(post(handle_dash_exchange_code), body),
        )
        .route(
            "/sign-in-methods/{dashboardId}",
            post(handle_dash_sign_in_methods),
        )
}

fn form_private_routes(limits: &Arc<AttemptLimits>) -> Router<Arc<IdentityAppState>> {
    let bucket = IdentityRateLimitBucket::FormPrivateUserLogin;
    let (body, no_body) = (SignInGuard::form(true), SignInGuard::form(false));
    let login = limited(post(handle_form_login), limits, bucket);
    Router::new()
        .route("/login/{formId}", guarded(login, body))
        .route(
            "/logout/{formId}",
            guarded(post(handle_form_logout), no_body),
        )
        .route(
            "/refresh-token/{formId}",
            guarded(post(handle_form_refresh), no_body),
        )
        .route(
            "/forgot-password/{formId}",
            guarded(post(handle_form_forgot_password), body),
        )
        .route(
            "/reset-password/{formId}",
            guarded(post(handle_form_reset_password), body),
        )
        .route(
            "/exchange-login-code/{formId}",
            guarded(post(handle_form_exchange_code), body),
        )
        .route(
            "/sign-in-methods/{formId}",
            post(handle_form_sign_in_methods),
        )
}

fn user_webauthn_routes() -> Router<Arc<IdentityAppState>> {
    Router::new()
        .route(
            "/generate-registration-options",
            post(handle_webauthn_gen_reg_options),
        )
        .route("/verify-registration", post(handle_webauthn_verify_reg))
}

// ============================================================================
// Shared HTTP Helpers
// ============================================================================

/// What Express's body parsers leave on `req.body`: a posted form's fields
/// as text (a field sent more than once as a list, as the `qs` parser lists
/// it), a JSON body as it is, and no fields (`{}`) for anything else.
pub(crate) fn posted_fields(headers: &HeaderMap, body: &[u8]) -> Result<Value, AuthError> {
    let content_type = headers
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if content_type.starts_with("application/x-www-form-urlencoded") {
        let mut fields = serde_json::Map::new();
        for (name, value) in url::form_urlencoded::parse(body) {
            let value = Value::String(value.into_owned());
            match fields.entry(name.into_owned()) {
                serde_json::map::Entry::Vacant(slot) => {
                    slot.insert(value);
                }
                serde_json::map::Entry::Occupied(mut slot) => match slot.get_mut() {
                    Value::Array(values) => values.push(value),
                    first => *first = Value::Array(vec![first.take(), value]),
                },
            }
        }
        return Ok(Value::Object(fields));
    }
    if content_type.starts_with("application/json") {
        return serde_json::from_slice(body)
            .map_err(|e| AuthError::BadData(format!("Invalid JSON body: {e}")));
    }
    Ok(Value::Object(serde_json::Map::new()))
}

fn payload_data(body: &Value) -> &Value {
    body.get("data").filter(|v| v.is_object()).unwrap_or(body)
}

fn field_str<'a>(val: &'a Value, key: &str) -> Option<&'a str> {
    val.get(key).and_then(Value::as_str)
}

/// Node's `CaptchaUtil.verifyCaptcha` on a route that asks for one: the
/// token in `miscDataProps.captchaToken`, or else in `captchaToken`, checked
/// against hCaptcha with the caller's address while the server turns captcha
/// on (`CAPTCHA_ENABLED`). Node throws its refusal, so it is in `error`.
///
/// Without it a script signs up, and asks for sign-in links, as fast as it
/// likes: in December 2026 one person signed up to OneUptime Cloud again and
/// again with disposable inboxes, from a script, and used the trial project
/// each account made for abuse.
async fn verify_captcha(
    state: &IdentityAppState,
    body: &Value,
    client_ip: Option<&str>,
) -> Result<(), Response> {
    let token = field_str(&body["miscDataProps"], "captchaToken")
        .filter(|token| !token.is_empty())
        .or_else(|| field_str(body, "captchaToken"));
    state
        .captcha
        .verify(token, client_ip)
        .await
        .map_err(|refusal| AuthError::BadData(refusal.to_string()).into_thrown_response())
}

fn request_cookies(headers: &HeaderMap) -> BTreeMap<String, String> {
    headers
        .get(http::header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .map(parse_cookie_header)
        .unwrap_or_default()
}

/// Adds `cookies` as `Set-Cookie` headers; values are percent-encoded where
/// they need it, so each makes a header value (one that could not is left
/// out).
fn attach_cookies(mut resp: Response, cookies: &[BuiltCookie]) -> Response {
    let values = cookies
        .iter()
        .filter_map(|c| HeaderValue::from_str(&c.to_header_value()).ok());
    for val in values {
        resp.headers_mut().append(http::header::SET_COOKIE, val);
    }
    resp
}

fn json_with_cookies(status: StatusCode, body: Value, cookies: &[BuiltCookie]) -> Response {
    attach_cookies((status, Json(body)).into_response(), cookies)
}

/// Node's `Response.sendEmptySuccessResponse`: `200` with `{}`. What a reset
/// or sign-in link request answers for every address, the token going to the
/// account's inbox only: in the answer, it would let anyone sign in as
/// anyone (`Authentication.ts` `/forgot-password`, `/send-magic-link`).
fn empty_success() -> Response {
    (StatusCode::OK, Json(json!({}))).into_response()
}

/// Express's `res.redirect(location)`, setting `cookies` as it goes.
fn redirect_with_cookies(location: &str, cookies: &[BuiltCookie]) -> Result<Response, AuthError> {
    found(location).map(|redirect| attach_cookies(redirect, cookies))
}

async fn authenticate_session(
    state: &IdentityAppState,
    headers: &HeaderMap,
) -> Result<(UserRecord, UserSessionRecord), AuthError> {
    let cookies = request_cookies(headers);
    let token = cookies
        .get(cookie_names::USER_TOKEN)
        .map(String::as_str)
        .or_else(|| {
            headers
                .get(http::header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| {
                    s.strip_prefix("Bearer ")
                        .or_else(|| s.strip_prefix("bearer "))
                })
                .map(str::trim)
        })
        .ok_or_else(|| AuthError::NotAuthenticated("Authentication required.".to_string()))?;

    let claims: UserSessionClaims = JsonWebToken::decode_typed(
        &state.config.token_signing_key,
        token,
        JsonWebTokenPurpose::UserSession,
        DecodeOptions::default(),
    )
    .map_err(|_| AuthError::NotAuthenticated("AccessToken is invalid or expired".to_string()))?;

    let session = state
        .store
        .find_session_by_id(&claims.session_id)
        .await?
        .filter(|s| !s.is_revoked && s.user_id == claims.user_id)
        .ok_or_else(|| AuthError::NotAuthenticated("Session has ended.".to_string()))?;

    let lengths = state.session_lengths().await?;
    let (ends_at, reason) = session_end(&SessionFacts::of(&session), lengths.as_ref());
    if Utc::now() >= ends_at {
        return Err(AuthError::NotAuthenticated(reason.message().to_string()));
    }

    let user = state
        .store
        .find_user_by_id(&claims.user_id)
        .await?
        .filter(|u| !u.is_blocked)
        .ok_or_else(|| AuthError::NotAuthenticated("User not found or blocked.".to_string()))?;

    Ok((user, session))
}

/// `AccessTokenService.refreshUserAllPermissions`, which Node's sign-ins
/// call before they make the session: `user`'s permissions built again in
/// every project they are in, for every server. A failure fails the
/// sign-in, as Node's does, and no session is made.
pub(crate) async fn refresh_all_permissions(
    state: &IdentityAppState,
    user: &UserRecord,
) -> Result<(), AuthError> {
    let refreshed = state.permissions.refresh_all_permissions(&user.id).await;
    refreshed.map_err(|error| {
        tracing::error!(%error, "A person's permissions could not be built at sign-in: the sign-in fails.");
        AuthError::Internal(String::new())
    })
}

async fn issue_user_session(
    state: &IdentityAppState,
    user: &UserRecord,
    is_global_login: bool,
    headers: &HeaderMap,
    meta: &RequestMeta,
    device: RequestDeviceInfo,
    sign_in: Option<SessionSignIn>,
) -> Result<(UserSessionRecord, String, Vec<BuiltCookie>), AuthError> {
    let ua = headers
        .get(http::header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(ToString::to_string);
    let session = state
        .store
        .create_session_with_options(CreateSessionInput {
            user_id: user.id.clone(),
            is_global_login,
            user_agent: ua,
            ip_address: meta.client_ip.clone(),
            device,
            sign_in,
            origin: Some(meta.origin.clone()),
        })
        .await?;

    let access_token = JsonWebToken::sign_user_login_token(
        &state.config.token_signing_key,
        &UserSessionClaims {
            user_id: user.id.clone(),
            email: user.email.clone(),
            name: user.name.clone(),
            timezone: user.timezone.clone(),
            is_master_admin: user.is_master_admin,
            is_global_login,
            session_id: session.id.clone(),
            signed_in_at: Some(session.created_at.timestamp_millis()),
            last_active_at: Some(session.last_active_at.timestamp_millis()),
        },
        DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS,
        None,
    )?;

    let refresh_ttl = (session.refresh_token_expires_at - Utc::now())
        .num_seconds()
        .max(60);
    let sign_out_token = JsonWebToken::sign_session_sign_out_token(
        &state.config.token_signing_key,
        &SessionSignOutClaims {
            user_id: user.id.clone(),
            session_id: session.id.clone(),
        },
        refresh_ttl,
        None,
    )?;

    let cookies = build_user_session_cookies(&UserSessionCookieInput {
        user_id: &user.id,
        email: &user.email,
        name: &user.name,
        timezone: user.timezone.as_deref(),
        is_master_admin: user.is_master_admin,
        profile_pic_id: user.profile_pic_id.as_deref(),
        access_token: &access_token,
        access_token_ttl_seconds: DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS,
        refresh_token: &session.refresh_token,
        refresh_token_ttl_seconds: refresh_ttl,
        sign_out_token: &sign_out_token,
        protocol: meta.cookie_protocol,
    });

    Ok((session, access_token, cookies))
}

/// The account a second step proves again: by the sign-in link it carries
/// again (`magicLinkToken`, spent only once every step has passed), or by
/// its email and password, for `client`.
async fn verify_primary_credentials(
    state: &IdentityAppState,
    data: &Value,
    client: &str,
    origin: &RequestOrigin,
) -> Result<UserRecord, AuthError> {
    match read_magic_link_token(data) {
        Some(token) => link_account_that_may_sign_in(state, &token, origin).await,
        None => verify_password_credentials(state, data, client, origin).await,
    }
}

/// The account whose live sign-in link `token` is
/// (`UserService.findByMagicLinkToken`), if it may sign in with one now: not
/// while sign-in links are turned off, not blocked, and not refused for
/// lack of single sign-on.
async fn link_account_that_may_sign_in(
    state: &IdentityAppState,
    token: &str,
    origin: &RequestOrigin,
) -> Result<UserRecord, AuthError> {
    let settings = state.store.get_global_settings().await?;
    // While a master admin has sign-in links turned off, none signs anybody
    // in - one sent before they were turned off included, at every step -
    // and the link is not looked up.
    if settings.disable_magic_link_login {
        return Err(AuthError::BadData(
            MAGIC_LINK_TURNED_OFF_MESSAGE.to_string(),
        ));
    }
    let user = find_sign_in_link_account(state, token).await?;
    if user.password_hash.is_empty() {
        PasswordHash::spend_verification_time(
            "",
            &state.config.encryption_secret,
            state.config.previous_encryption_secret.as_deref(),
        )?;
        return Err(AuthError::BadData(
            "Email or password does not match.".to_string(),
        ));
    }
    let link = AttemptedSignIn::by(SignInMethod::SignInLink);
    if user.is_blocked {
        let reason = SignInFailureReason::AccountBlocked;
        state.record_failed_sign_in(&user.id, reason, link, origin);
        return Err(AuthError::BadData(USER_BLOCKED_MESSAGE.to_string()));
    }
    if settings.is_sso_required && !user.is_master_admin {
        let reason = SignInFailureReason::SingleSignOnRequired;
        state.record_failed_sign_in(&user.id, reason, link, origin);
        return Err(AuthError::BadData(SSO_REQUIRED_SIGN_IN_MESSAGE.to_string()));
    }
    Ok(user)
}

/// The account whose sign-in link `token` is, while the link works, or
/// Node's refusal of a link that does not: one that is not a token, is not
/// the account's latest, has been used, or has run out.
async fn find_sign_in_link_account(
    state: &IdentityAppState,
    token: &str,
) -> Result<UserRecord, AuthError> {
    let hashed = hash_link_token(token, &state.config.encryption_secret);
    let user = state.store.find_user_by_magic_link_token(&hashed).await?;
    match user {
        Some(user) if is_link_live(user.magic_link_expires_at) => Ok(user),
        _ => Err(AuthError::BadData(MAGIC_LINK_INVALID_MESSAGE.to_string())),
    }
}

/// Spends the sign-in link a second step carries again, if it carries one,
/// before the session the step finishes is issued.
async fn spend_link_carried(
    state: &IdentityAppState,
    user: &mut UserRecord,
    data: &Value,
) -> Result<(), AuthError> {
    match read_magic_link_token(data) {
        Some(token) => spend_sign_in_link(state, user, &token).await,
        None => Ok(()),
    }
}

/// Spends the sign-in link `token` that signs `user` in, so it signs in
/// once (`UserService.consumeMagicLinkToken`), and marks the address it
/// proved as verified.
async fn spend_sign_in_link(
    state: &IdentityAppState,
    user: &mut UserRecord,
    token: &str,
) -> Result<(), AuthError> {
    let secret = &state.config.encryption_secret;
    spend_link_in(state.store.as_ref(), secret, user, token).await
}

/// [`spend_sign_in_link`] in `store`, whose links are hashed with `secret`.
async fn spend_link_in(
    store: &dyn IdentityStore,
    secret: &str,
    user: &mut UserRecord,
    token: &str,
) -> Result<(), AuthError> {
    let hashed = hash_link_token(token, secret);
    if !store
        .consume_magic_link_token(&user.id, &hashed, Utc::now())
        .await?
    {
        return Err(AuthError::BadData(MAGIC_LINK_INVALID_MESSAGE.to_string()));
    }
    user.magic_link_token = None;
    user.magic_link_expires_at = None;
    if !user.is_email_verified {
        let read = user.clone();
        user.is_email_verified = true;
        if let Err(error) = store.update_user(&read, user).await {
            tracing::error!(
                %error,
                user_id = %user.id,
                "Failed to mark email verified after spending sign-in link."
            );
        }
    }
    Ok(())
}

/// Whether a link that stops working at `expires_at` still works.
fn is_link_live(expires_at: Option<DateTime<Utc>>) -> bool {
    expires_at.is_some_and(|at| !has_expired(at, Utc::now()))
}

/// The account `data`'s email and password prove (what `/login` takes:
/// never a sign-in link), for `client`.
async fn verify_password_credentials(
    state: &IdentityAppState,
    data: &Value,
    client: &str,
    origin: &RequestOrigin,
) -> Result<UserRecord, AuthError> {
    let settings = state.store.get_global_settings().await?;
    let email = request_fields::email(data, "email")?;
    let password = request_fields::password(data, "password")?;

    let user_opt = state.store.find_user_by_email(email).await?;
    let Some(user) = user_opt else {
        PasswordHash::spend_verification_time(
            password,
            &state.config.encryption_secret,
            state.config.previous_encryption_secret.as_deref(),
        )?;
        return Err(AuthError::BadData(
            "Invalid login: Email or password does not match.".to_string(),
        ));
    };

    if user.password_hash.is_empty() {
        PasswordHash::spend_verification_time(
            password,
            &state.config.encryption_secret,
            state.config.previous_encryption_secret.as_deref(),
        )?;
        return Err(AuthError::BadData(
            "Invalid login: Email or password does not match.".to_string(),
        ));
    }

    let outcome = PasswordHash::verify_with_rotation(
        password,
        &user.password_hash,
        user.password_salt.as_deref(),
        &state.config.encryption_secret,
        state.config.previous_encryption_secret.as_deref(),
    )?;
    // A failed attempt on this account, for the audit log of every project its person is a
    // member of (issue #6788), recorded once the answer has gone ([`FailedSignIns`]).
    let failed = |reason: SignInFailureReason| {
        let password = AttemptedSignIn::by(SignInMethod::Password);
        state.record_failed_sign_in(&user.id, reason, password, origin);
    };
    if !outcome.matched {
        failed(SignInFailureReason::WrongPassword);
        return Err(AuthError::BadData(
            "Invalid login: Email or password does not match.".to_string(),
        ));
    }
    if outcome.needs_upgrade {
        let user_id = user.id.as_str();
        let stored_hash = user.password_hash.as_str();
        let stored_salt = user.password_salt.as_deref();
        store_password_again(state, password, |hash, salt| async move {
            let store = state.store.as_ref();
            store
                .upgrade_password_hash(user_id, stored_hash, stored_salt, &hash, &salt)
                .await
        })
        .await;
    }

    // `ExceptionMessages.UserBlocked`, then `SsoRequiredSignIn`: each a
    // `BadDataException`, told only to whoever proved the account.
    if user.is_blocked {
        failed(SignInFailureReason::AccountBlocked);
        return Err(AuthError::BadData(USER_BLOCKED_MESSAGE.to_string()));
    }
    if settings.is_sso_required && !user.is_master_admin {
        failed(SignInFailureReason::SingleSignOnRequired);
        return Err(AuthError::BadData(SSO_REQUIRED_SIGN_IN_MESSAGE.to_string()));
    }
    if !user.is_email_verified {
        failed(SignInFailureReason::EmailNotVerified);
        // The link is the "please verify" email a sign-up sends, so it is
        // counted with them: an address is sent so many in an hour, from
        // sign-ups and sign-ins together, however many clients ask.
        let kind = MessageKind::SignUpEmail;
        let limits = &state.message_limits;
        limits.assert_may_send(client, kind, &user.email).await?;
        send_verification_email(state, &user).await?;
        return Err(AuthError::BadData(UNVERIFIED_SIGN_IN_MESSAGE.to_string()));
    }
    Ok(user)
}

/// Stores a password a sign-in proved under a hash older than today's again,
/// hashed under today's, as Node's `verifyHashedColumnValue` does: `write`
/// stores the new hash and salt over only the hash and salt the sign-in
/// proved. A write that fails is logged, not refused, as Node logs it, and the
/// sign-in goes on with the hash and salt it read.
async fn store_password_again<W, F>(state: &IdentityAppState, password: &str, write: W)
where
    W: FnOnce(String, String) -> F,
    F: std::future::Future<Output = Result<(), AuthError>>,
{
    let salt = PasswordHash::generate_salt();
    let written = async move {
        let hash = PasswordHash::hash(password, &salt, &state.config.encryption_secret)?;
        write(hash, salt).await
    };
    if let Err(error) = written.await {
        tracing::error!(%error, "A password could not be stored again under today's hash.");
    }
}

/// Mails `user` a fresh link to verify their address, working for a day
/// (`AuthenticationEmail.sendVerificationEmail`): what a sign-in with the
/// password of an account whose address is not verified yet is sent.
async fn send_verification_email(
    state: &IdentityAppState,
    user: &UserRecord,
) -> Result<(), AuthError> {
    let token = mint_email_link(state, user, VERIFY_EMAIL_LINK_EXPIRY_DAYS).await?;
    let server = state.config.server_address();
    state
        .mailer
        .send(AccountMail {
            kind: AccountMailKind::SignUpWelcome,
            to: user.email.clone(),
            subject: "Please verify email.".to_string(),
            link: Some(format!("{server}/accounts/verify-email/{token}")),
        })
        .await;
    Ok(())
}

async fn requires_two_factor(
    state: &IdentityAppState,
    user: &UserRecord,
) -> Result<bool, AuthError> {
    let account = TwoFactorRequirementAccount {
        is_master_admin: user.is_master_admin,
        enable_two_factor_auth: user.enable_two_factor_auth,
        is_password_generated: user.is_password_generated,
    };
    if account.enable_two_factor_auth {
        return Ok(true);
    }
    if !MasterAdminTwoFactorRequirement::is_covered(account) {
        return Ok(false);
    }
    let settings = state.store.get_global_settings().await?;
    MasterAdminTwoFactorRequirement::is_required_of(account, || {
        Ok(settings.require_two_factor_for_master_admins)
    })
}

/// Refuses setting up a first second step at sign-in to anyone but the holder
/// of an account that must have one and has none
/// ([`second_step::assert_may_enrol`]). Every enrolment asks it first, at
/// each of its requests: a password, or a sign-in link, must never be enough
/// to put a second step of its holder's choosing on an account.
async fn assert_may_enrol_second_step(
    state: &IdentityAppState,
    user: &UserRecord,
    data: &Value,
    origin: &RequestOrigin,
) -> Result<(), AuthError> {
    let is_required = requires_two_factor(state, user).await?;
    let allowed = second_step::assert_may_enrol(state.store.as_ref(), user, is_required).await;
    record_if_sso_manages(state, user, &allowed, primary_method_of(data), origin);
    allowed
}

/// A refusal because single sign-on manages `user`'s sign-in is a failed sign-in, filed as
/// single sign-on required; any other refusal, or a rule that could not be read, is not: nothing
/// was decided about the account (`assertMayEnrolASecondStep`).
fn record_if_sso_manages(
    state: &IdentityAppState,
    user: &UserRecord,
    allowed: &Result<(), AuthError>,
    method: SignInMethod,
    origin: &RequestOrigin,
) {
    if matches!(allowed, Err(AuthError::BadData(message)) if message == second_step::SSO_MANAGED_SIGN_IN_MESSAGE)
    {
        let reason = SignInFailureReason::SingleSignOnRequired;
        state.record_failed_sign_in(&user.id, reason, AttemptedSignIn::by(method), origin);
    }
}

/// A security key's answer refused - not a store that failed - is a failed sign-in.
fn record_if_key_refused(
    state: &IdentityAppState,
    user: &UserRecord,
    error: &AuthError,
    data: &Value,
    origin: &RequestOrigin,
) {
    if matches!(error, AuthError::BadData(_)) {
        let reason = SignInFailureReason::SecurityKeyNotAccepted;
        let sign_in = AttemptedSignIn::by(primary_method_of(data));
        state.record_failed_sign_in(&user.id, reason, sign_in, origin);
    }
}

/// The account's unverified authenticator app, or a new one it is asked to
/// enrol (`getOrCreatePendingTotpEnrolment`).
async fn pending_totp_enrolment(
    state: &IdentityAppState,
    user: &UserRecord,
    authenticators: Vec<TotpAuthenticatorRecord>,
) -> Result<TotpAuthenticatorRecord, AuthError> {
    if let Some(pending) = authenticators
        .into_iter()
        .find(|a| !a.is_verified && !a.otp_url.is_empty())
    {
        return Ok(pending);
    }
    let secret = generate_totp_secret();
    let pending = TotpAuthenticatorRecord {
        id: Uuid::new_v4().to_string(),
        user_id: user.id.clone(),
        name: SIGN_IN_AUTHENTICATOR_APP_NAME.to_string(),
        otp_url: totp_otp_url(&secret, &user.email),
        secret,
        is_verified: false,
    };
    state.store.save_totp_authenticator(pending.clone()).await?;
    Ok(pending)
}

/// New backup codes for an account that has no unspent ones, as they are
/// shown once (`UserTwoFactorBackupCodeService.generateForUserIfNone`); none
/// for an account that has some.
///
/// They sign the account in, so its owner is told of them at its address:
/// whoever set the second step up may be somebody else.
async fn backup_codes_if_none(
    state: &IdentityAppState,
    user: &UserRecord,
    origin: &RequestOrigin,
) -> Result<Vec<String>, AuthError> {
    if state.store.count_unused_backup_codes(&user.id).await? > 0 {
        return Ok(Vec::new());
    }
    let generated = generate_backup_codes(&user.id, &state.config.encryption_secret);
    let hashes: Vec<String> = generated.iter().map(|(_, hash)| hash.clone()).collect();
    state.store.add_backup_codes(&user.id, &hashes).await?;
    let count = hashes.len();
    tell_owner(
        state,
        user,
        AccountSecurityEvent::BackupCodesCreated { count },
        origin,
    );
    Ok(generated.into_iter().map(|(display, _)| display).collect())
}

/// Emails `user` what was just done with their account from `origin`, after
/// the answer: nothing about the email changes what the caller is told.
fn tell_owner(
    state: &IdentityAppState,
    user: &UserRecord,
    event: AccountSecurityEvent,
    origin: &RequestOrigin,
) {
    let mail = AccountSecurityMail {
        to: user.email.clone(),
        event,
        origin: origin.to_email_vars(Utc::now()),
    };
    let mailer = Arc::clone(&state.mailer);
    state
        .after_answer
        .run(async move { mailer.send_security(mail).await });
}

/// The wrong codes in a row a code of `kind` makes of `user`'s, counted
/// before it is checked; or the answer to one that may not be checked now.
/// Asked only once the first step has passed ([`TwoFactorWrongCodes`]).
async fn count_code(
    state: &IdentityAppState,
    user: &UserRecord,
    kind: TwoFactorCodeKind,
    data: &Value,
    origin: &RequestOrigin,
) -> Result<u64, Box<Response>> {
    let now = Utc::now().timestamp_millis();
    match state.wrong_codes.start_check(kind, &user.id, now).await {
        CodeCheck::Allowed {
            wrong_codes_in_a_row,
        } => Ok(wrong_codes_in_a_row),
        CodeCheck::Waiting { wait_seconds } => {
            // No code is checked while it waits: a failed sign-in all the same.
            let reason = SignInFailureReason::TooManyWrongCodes;
            let sign_in = AttemptedSignIn::by(primary_method_of(data));
            state.record_failed_sign_in(&user.id, reason, sign_in, origin);
            Err(Box::new(build_rate_limit_response(
                StatusCode::TOO_MANY_REQUESTS,
                &kind.waiting_message(wait_seconds),
                Some(wait_seconds),
            )))
        }
        CodeCheck::Unavailable => {
            let (_, unavailable) = IdentityRateLimitBucket::TwoFactor.refusal_messages();
            Err(Box::new(build_rate_limit_response(
                StatusCode::SERVICE_UNAVAILABLE,
                unavailable,
                None,
            )))
        }
    }
}

/// After a counted code that did not sign `user` in: once each next one
/// waits, its owner is told, at most once a day.
async fn tell_owner_of_wrong_codes(
    state: &IdentityAppState,
    user: &UserRecord,
    in_a_row: u64,
    data: &Value,
    origin: &RequestOrigin,
) {
    if !state
        .wrong_codes
        .should_tell_owner(&user.id, in_a_row)
        .await
    {
        return;
    }
    tracing::warn!(user_id = %user.id, in_a_row, "Wrong two-factor codes in a row: each next code now waits.");
    let event = AccountSecurityEvent::WrongTwoFactorCodes {
        in_a_row,
        is_link_sign_in: read_magic_link_token(data).is_some(),
    };
    tell_owner(state, user, event, origin);
}

/// A sign-in's second step has passed and the sign-in is decided: the
/// account's wrong codes are forgotten, and two-factor authentication the
/// server alone asked of it is its own from now on
/// (`MasterAdminTwoFactorRequirement.turnOnForAccountSignedInWithIt`), so it
/// stays when the server stops asking. Never fails the sign-in.
async fn finish_second_step(state: &IdentityAppState, user: &mut UserRecord) {
    state.wrong_codes.forget(&user.id).await;
    if user.enable_two_factor_auth {
        return;
    }
    let read = user.clone();
    let turned_on = async {
        if requires_two_factor(state, &read).await? {
            user.enable_two_factor_auth = true;
            state.store.update_user(&read, user).await?;
        }
        Ok::<(), AuthError>(())
    };
    if let Err(error) = turned_on.await {
        user.enable_two_factor_auth = false;
        tracing::error!(%error, user_id = %read.id, "Two-factor authentication could not be turned on for an account that signed in with it.");
    }
}

/// Node's `TWO_FACTOR_MESSAGES` (Common/Types/Accounts/SignInMessages).
const TWO_FACTOR_WRONG_CODE_MESSAGE: &str =
    "That code is not right. Enter the 6-digit code your authenticator app shows now.";
const TWO_FACTOR_WRONG_BACKUP_CODE_MESSAGE: &str =
    "That backup code is not right, or it was already used. Each backup code works once.";
const TWO_FACTOR_AUTHENTICATOR_GONE_MESSAGE: &str =
    "This authenticator is no longer set up for your account. Go back and sign in again.";
/// A second step asked of an account that needs none.
const TWO_FACTOR_NOT_ENABLED_MESSAGE: &str =
    "Two factor authentication is not enabled for this account.";
/// Node's `ExceptionMessages.UserBlocked`.
const USER_BLOCKED_MESSAGE: &str =
    "Your account has been blocked. Please contact your administrator.";

async fn finish_login_response(
    state: &IdentityAppState,
    user: &UserRecord,
    headers: &HeaderMap,
    meta: &RequestMeta,
    device: RequestDeviceInfo,
    sign_in: SessionSignIn,
) -> Result<Response, AuthError> {
    if requires_two_factor(state, user).await? {
        return second_step_answer(state, user, sign_in.method, &meta.origin).await;
    }
    sign_in_answer(state, user, headers, meta, device, sign_in, None).await
}

/// A value of one of Node's types, as its JSON carries it.
fn typed(kind: &str, value: &str) -> Value {
    json!({ "_type": kind, "value": value })
}

/// The account as the sign-in pages and the mobile app read it:
/// `BaseModel.toJSON(UserResponse.toResponseUser(user), User)`, with
/// Node's `_miscData` beside it, if any (`Response.sendEntityResponse`).
fn user_answer(user: &UserRecord, misc: Option<Value>) -> Value {
    let mut answer = json!({
        "_id": user.id,
        "name": (!user.name.is_empty()).then(|| typed("Name", &user.name)),
        "email": typed("Email", &user.email),
        "isEmailVerified": user.is_email_verified,
        "profilePictureId": user.profile_pic_id.as_deref().map(|id| typed("ObjectID", id)),
        "timezone": user.timezone,
        "clockFormat": user.clock_format,
        "isMasterAdmin": user.is_master_admin,
        "enableTwoFactorAuth": user.enable_two_factor_auth,
    });
    if let Some(misc) = misc {
        answer["_miscData"] = misc;
    }
    answer
}

/// What a password or sign-in link that needs a second step is answered
/// (`login`): the authenticator apps and security keys to pick from, and how
/// many backup codes are left - left out when they cannot be counted, which
/// is unknown, not none; or, with none set up, the authenticator app to
/// enrol. No session is made.
async fn second_step_answer(
    state: &IdentityAppState,
    user: &UserRecord,
    method: SignInMethod,
    origin: &RequestOrigin,
) -> Result<Response, AuthError> {
    let keys = state.store.list_webauthn_credentials(&user.id).await?;
    let authenticators = state.store.list_totp_authenticators(&user.id).await?;
    if keys.is_empty() && !authenticators.iter().any(|a| a.is_verified) {
        // Not while single sign-on manages the person's sign-in: they are told
        // to sign in with it, before anything is made for them.
        let allowed =
            second_step::assert_may_change_local_sign_in(state.store.as_ref(), user).await;
        record_if_sso_manages(state, user, &allowed, method, origin);
        allowed?;
        let pending = pending_totp_enrolment(state, user, authenticators).await?;
        let mut misc = json!({
            "twoFactorEnrolmentRequired": true,
            "twoFactorAuthId": pending.id,
            "twoFactorOtpUrl": pending.otp_url,
        });
        // Only a server reached over HTTPS can run the phone's passkey prompt.
        if state.config.protocol.is_https() {
            misc["mobilePasskeyEnrolment"] = json!(true);
        }
        return Ok((StatusCode::OK, Json(user_answer(user, Some(misc)))).into_response());
    }
    let totp: Vec<Value> = authenticators
        .iter()
        .filter(|a| a.is_verified)
        .map(|a| json!({ "_id": a.id, "name": a.name, "userId": typed("ObjectID", &a.user_id) }))
        .collect();
    let keys: Vec<Value> = keys
        .iter()
        .map(|k| {
            let user_id = typed("ObjectID", &k.user_id);
            json!({ "_id": k.id, "name": k.name, "isPasskey": k.is_passkey, "userId": user_id })
        })
        .collect();
    let mut misc = json!({ "totpAuthList": totp, "webAuthnList": keys });
    match state.store.count_unused_backup_codes(&user.id).await {
        Ok(count) => misc["backupCodeCount"] = json!(count),
        Err(error) => tracing::error!(%error, "Backup codes could not be counted."),
    }
    Ok((StatusCode::OK, Json(user_answer(user, Some(misc)))).into_response())
}

/// A finished sign-in (`finalizeUserLogin`, then `sendEntityResponse`): the
/// session's cookies, and the account with the tokens a mobile app keeps
/// in `_miscData`. A sign-in that has just enrolled a second step shows
/// the backup codes it minted, once, or says the account has some already.
#[allow(clippy::too_many_arguments)]
async fn sign_in_answer(
    state: &IdentityAppState,
    user: &UserRecord,
    headers: &HeaderMap,
    meta: &RequestMeta,
    device: RequestDeviceInfo,
    sign_in: SessionSignIn,
    enrolment_codes: Option<Vec<String>>,
) -> Result<Response, AuthError> {
    refresh_all_permissions(state, user).await?;
    let (session, access_token, cookies) =
        issue_user_session(state, user, true, headers, meta, device, Some(sign_in)).await?;
    let mut misc = session_tokens(&session, &access_token);
    match enrolment_codes {
        Some(codes) if codes.is_empty() => misc["hasBackupCodes"] = json!(true),
        Some(codes) => misc["backupCodes"] = json!(codes),
        None => {}
    }
    Ok(json_with_cookies(
        StatusCode::OK,
        user_answer(user, Some(misc)),
        &cookies,
    ))
}

/// The tokens of a session made or renewed, as Node answers them.
fn session_tokens(session: &UserSessionRecord, access_token: &str) -> Value {
    let expires_at = session.refresh_token_expires_at;
    json!({
        "accessToken": access_token,
        "refreshToken": session.refresh_token,
        "refreshTokenExpiresAt": expires_at.to_rfc3339_opts(SecondsFormat::Millis, true),
    })
}

/// A passkey sign-in's answer: Node's passkey sign-ins do not load
/// `enableTwoFactorAuth`, so the account they answer leaves it out.
fn passkey_answer(user: &UserRecord, session: &UserSessionRecord, access_token: &str) -> Value {
    let mut answer = user_answer(user, Some(session_tokens(session, access_token)));
    let _ = answer
        .as_object_mut()
        .and_then(|fields| fields.remove("enableTwoFactorAuth"));
    answer
}

/// What a finished sign-up is answered (`signInNewAccount`): the account,
/// signed in by its cookies; or, when it must set up a second step first,
/// the account not signed in and told so (`SIGN_UP_TWO_FACTOR_REQUIRED_FIELD`),
/// for the sign-up page to send its person to sign in.
async fn sign_up_answer(
    state: &IdentityAppState,
    user: &UserRecord,
    headers: &HeaderMap,
    meta: &RequestMeta,
    device: RequestDeviceInfo,
) -> Result<Response, AuthError> {
    if requires_two_factor(state, user).await? {
        let misc = json!({ "twoFactorAuthRequired": true });
        return Ok((StatusCode::OK, Json(user_answer(user, Some(misc)))).into_response());
    }
    refresh_all_permissions(state, user).await?;
    let (_, _, cookies) = issue_user_session(
        state,
        user,
        true,
        headers,
        meta,
        device,
        Some(SessionSignIn::simple(SignInMethod::Password)),
    )
    .await?;
    Ok(json_with_cookies(
        StatusCode::OK,
        user_answer(user, None),
        &cookies,
    ))
}

// ============================================================================
// 1. Core Auth, Account Lifecycle, 2FA & Passkey Handlers
// ============================================================================

/// The password step of a sign-in. Only this step asks for the captcha: its token works once,
/// so the second step cannot carry it again.
async fn handle_login(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    MessageClient(client): MessageClient,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    // The first step of a sign-in with a password asks for the captcha; the
    // second steps, which carry the password again, do not (Node's `login`).
    if let Err(refusal) = verify_captcha(&state, &body, meta.client_ip.as_deref()).await {
        return Ok(refusal);
    }
    let data = payload_data(&body);
    let user = verify_password_credentials(&state, data, &client, &meta.origin).await?;
    let device = extract_device_info(&headers, Some(&body));
    finish_login_response(
        &state,
        &user,
        &headers,
        &meta,
        device,
        SessionSignIn::simple(SignInMethod::Password),
    )
    .await
}

async fn handle_login_with_magic_link(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let token = read_magic_link_token(payload_data(&body)).unwrap_or_default();
    let mut user = link_account_that_may_sign_in(&state, &token, &meta.origin).await?;
    // A second step to come carries the link again, and spends it.
    if !requires_two_factor(&state, &user).await? {
        spend_sign_in_link(&state, &mut user, &token).await?;
    }
    let device = extract_device_info(&headers, Some(&body));
    finish_login_response(
        &state,
        &user,
        &headers,
        &meta,
        device,
        SessionSignIn::simple(SignInMethod::SignInLink),
    )
    .await
}

/// Node's `/signup`. On OneUptime's cloud, where an address is proved by
/// email (`EmailProvedSignUp.isProvedByEmail`), every address is answered
/// alike - "check your email" - before anything that depends on it is done,
/// and only then acted on ([`act_on_address`]): the answer and how long it
/// takes say nothing about whether the address has an account. A server
/// that does not prove addresses signs a new account in at once, and so
/// cannot avoid refusing a taken address as taken.
///
/// The answer carries what lets the "check your email" page ask for the
/// email again without a session: a resend token naming this sign-up's
/// attempt, never an account (`verificationEmailResendToken`), and how soon
/// it may (`verificationEmailResendAvailableInSeconds`).
///
/// With the test-only seam on ([`AuthConfig::exposes_verification_code_for_e2e`]),
/// the address is acted on before the answer, and a new address's answer
/// carries its welcome's token (`emailVerificationToken`).
///
/// A self-hosted server's first account becomes its admin, and only with
/// the server's setup token in `miscDataProps.setupToken` (#12837): with it,
/// even while sign-up is turned off (`isFirstAdminSignUp`).
async fn handle_signup(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    MessageClient(client): MessageClient,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let settings = state.store.get_global_settings().await?;
    // While the server requires single sign-on, a sign-up makes no account:
    // one is made by signing in with SSO, or by an invitation
    // (`assertSignUpAllowed`). Node throws the refusal, so it is in `error`.
    if settings.is_sso_required {
        let refusal = AuthError::BadData(SSO_REQUIRED_SIGN_UP_MESSAGE.to_string());
        return Ok(refusal.into_thrown_response());
    }
    if let Err(refusal) = verify_captcha(&state, &body, meta.client_ip.as_deref()).await {
        return Ok(refusal);
    }
    let setup_token = first_admin::read_setup_token(&body["miscDataProps"]);
    let registration_token = field_str(&body["miscDataProps"], "registrationToken")
        .map(str::trim)
        .filter(|tok| is_hyphenated_uuid(tok));
    let invitation_project_id = field_str(
        &body["miscDataProps"],
        invitation_sso_sign_in::SIGN_UP_INVITATION_PROJECT_KEY,
    )
    .map(str::trim)
    .filter(|id| is_hyphenated_uuid(id));
    let is_first =
        !state.config.is_billing_enabled && state.store.is_awaiting_first_account().await?;
    let expected_token = settings.first_account_setup_token.as_deref();
    let is_creating_first_admin = is_first
        && setup_token
            .zip(expected_token)
            .is_some_and(|(given, expected)| first_admin::setup_token_matches(expected, given));
    if settings.disable_signup && !is_creating_first_admin && registration_token.is_none() {
        let data = payload_data(&body);
        if let Some(raw_email) = field_str(data, "email")
            .map(str::trim)
            .filter(|e| !e.is_empty() && is_valid_email(e))
            .map(str::to_ascii_lowercase)
        {
            let bg_state = state.clone();
            let bg_client = client.clone();
            let after_answer = state.after_answer.clone();
            after_answer.run(async move {
                refuse_while_sign_up_is_off_notify(&bg_state, &bg_client, &raw_email).await;
            });
        }
        return Err(AuthError::BadData(SIGN_UP_TURNED_OFF_MESSAGE.to_string()));
    }
    let data = payload_data(&body);
    // The rule for a new password, before anything else is read from the
    // form. Node throws its refusal, so it is in `error`.
    if let Some(refusal) = supplied_password_error(&data["password"]) {
        return Ok(AuthError::BadData(refusal.to_string()).into_thrown_response());
    }
    let email = request_fields::email(data, "email")?;
    let password = request_fields::password(data, "password")?;
    let name =
        CredentialGuard::assert_present(typed_text(data, "name", TextType::Name), "Name", None)?;
    if !is_valid_email(email) {
        return Err(AuthError::BadData("Invalid email address.".to_string()));
    }
    // OneUptime Cloud makes no account at a disposable email service
    // (`DisposableEmailDomain`), and no server makes one at a domain its
    // master admin blocked (`email_domain_blocklist`), an invitation's
    // included: refused alike for every address at the domain, before the
    // account the address has is looked up or an invitation's token is
    // spent. Node throws the refusal, so it is in `error`.
    if let Some(refusal) = email_domain_blocklist::account_refusal(
        email,
        state.config.is_billing_enabled,
        settings.blocked_email_domains.as_deref(),
    ) {
        return Ok(AuthError::BadData(refusal.to_string()).into_thrown_response());
    }
    let attribution = SignUpAttribution::from_signup_data(data);
    let profile = extract_sign_up_profile(data);
    let account = NewAccount {
        email: email.to_ascii_lowercase(),
        name: name.to_string(),
        password: password.to_string(),
        is_first,
        attribution,
        profile,
    };

    // An invitation's registration token proves ownership of the invited mailbox
    // and claims an unclaimed account directly (`Authentication.ts:1052`, #13904),
    // even while public sign-up is turned off.
    if let Some(reg_token) = registration_token {
        let existing = state.store.find_user_by_email(&account.email).await?;
        let consumed = invitation_sso_sign_in::consume_registration_token(
            state.store.as_ref(),
            reg_token,
            &account.email,
        )
        .await?;
        if let Some(read) = existing.filter(|u| consumed && u.password_hash.is_empty()) {
            let mut unclaimed = read.clone();
            if unclaimed.is_blocked {
                return Err(AuthError::BadData(
                    "This user is blocked. Please contact support.".to_string(),
                ));
            }
            second_step::assert_may_change_local_sign_in(state.store.as_ref(), &unclaimed).await?;
            let salt = PasswordHash::generate_salt();
            unclaimed.password_hash =
                PasswordHash::hash(&account.password, &salt, &state.config.encryption_secret)?;
            unclaimed.password_salt = Some(salt);
            unclaimed.is_password_generated = false;
            unclaimed.name = account.name;
            unclaimed.is_email_verified = true;
            unclaimed.reset_password_token = None;
            unclaimed.reset_password_expires_at = None;
            unclaimed.magic_link_token = None;
            unclaimed.magic_link_expires_at = None;
            state.store.update_user(&read, &unclaimed).await?;
            let saved = unclaimed;
            if account.profile.has_values() {
                let _ = state
                    .store
                    .update_user_signup_profile(&saved.id, &account.profile)
                    .await;
            }
            let _ = state.store.revoke_all_sessions(&saved.id).await;
            if let Some(project_id) = invitation_project_id {
                let _ = state
                    .store
                    .accept_project_invitations_for_user(project_id, &saved.id)
                    .await;
            }
            let device = extract_device_info(&headers, Some(&body));
            return sign_up_answer(&state, &saved, &headers, &meta, device).await;
        }
    }
    // A registration token that claimed nothing, while sign-up is turned off.
    if settings.disable_signup && !is_creating_first_admin {
        return Err(AuthError::BadData(SIGN_UP_TURNED_OFF_MESSAGE.to_string()));
    }

    let limits = &state.message_limits;
    // `EmailProvedSignUp.isProvedByEmail`: Cloud always proves addresses by
    // email; a self-hosted server does so once email can send publicly, except
    // for its very first account (which becomes its admin).
    let is_proved_by_email = if state.config.is_billing_enabled {
        true
    } else if is_first {
        false
    } else {
        state.store.can_send_email_publicly().await.unwrap_or(false)
    };
    if is_proved_by_email {
        // Enterprise seat limit: a fact about the server, checked before the
        // answer alike for every address (`Authentication.ts:1096`).
        if let Err(refusal) = state
            .seat_limit_checker
            .assert_seat_available_for_new_user()
            .await
        {
            return Ok(refusal.into_thrown_response());
        }
        assert_fits_an_account(data, ColumnRefusal::BeforeAnswer)?;
        // Every sign-up here emails its address once, whichever email it is,
        // so it is counted before the answer, alike for every address.
        let permit = limits.assert_may_send(&client, MessageKind::SignUpEmail, email);
        let permit = permit.await?;
        let existing = state.store.find_user_by_email(&account.email).await?;
        let attempt_id = sign_up_attempt::new_attempt_id();
        let welcome_token = Uuid::new_v4().to_string();
        let key = &state.config.token_signing_key;
        let token = generate_sign_up_resend_token(key, email, &attempt_id, Utc::now());
        let mut answer = json!({
            "emailVerificationRequired": true,
            "verificationEmailResendToken": token,
            "verificationEmailResendAvailableInSeconds": VERIFICATION_EMAIL_RESEND_COOLDOWN_SECONDS,
        });
        // The test-only seam: the address is acted on before the answer, so
        // the token is kept before the end-to-end stack follows it.
        let sign_up = SignUp {
            account,
            welcome_token,
            attempt_id,
            permit,
        };
        if state.config.exposes_verification_code_for_e2e {
            let is_new = existing.is_none();
            let welcome_token = sign_up.welcome_token.clone();
            act_on_address(&state, sign_up, existing).await;
            if is_new {
                answer["emailVerificationToken"] = Value::String(welcome_token);
            }
        } else {
            let after_answer = state.after_answer.clone();
            after_answer.run(async move {
                act_on_address(&state, sign_up, existing).await;
            });
        }
        let answer = json!({ "_miscData": answer });
        return Ok((StatusCode::OK, Json(answer)).into_response());
    }

    if let Some(existing) = state.store.find_user_by_email(email).await? {
        if !existing.password_hash.is_empty() {
            return Err(AuthError::BadData(format!(
                "An account with {} already exists. Sign in instead, or reset your password if you have forgotten it.",
                account.email
            )));
        }
        // Unclaimed invited account without an invitation link on a server
        // that does not prove addresses by email (`signUpWithoutProvingTheAddress`).
        if state
            .store
            .is_email_known_not_set_up()
            .await
            .unwrap_or(false)
        {
            return Err(AuthError::BadData(
                REGISTRATION_LINK_CANNOT_BE_EMAILED_MESSAGE.to_string(),
            ));
        }
        let _permit = limits
            .assert_may_send(&client, MessageKind::SignUpEmail, email)
            .await?;
        let mail = complete_registration_mail(&state, &existing).await?;
        state.mailer.send(mail).await;
        return Ok((
            StatusCode::OK,
            Json(json!({ "_miscData": { "registrationEmailSent": true } })),
        )
            .into_response());
    }
    // A new account's sign-up is counted first, so nothing is made for one
    // that is refused; one that makes nothing gives the address its count
    // back.
    let permit = limits.assert_may_send(&client, MessageKind::SignUpEmail, email);
    let permit = permit.await?;
    let made = async {
        // `createUserOnSignup`: the first account only with the setup token.
        if let Some(expected) = expected_token.filter(|_| account.is_first) {
            first_admin::assert_setup_token(expected, setup_token)?;
        }
        assert_fits_an_account(data, ColumnRefusal::AtCreate)?;
        state
            .seat_limit_checker
            .assert_seat_available_for_new_user()
            .await?;
        create_account(&state, &account, true).await
    };
    let user = given_back_unless_made(&state, permit, made.await).await?;
    if state.store.can_send_email_publicly().await.unwrap_or(false) {
        let server = state.config.server_address();
        state
            .mailer
            .send(AccountMail {
                kind: AccountMailKind::EmailVerified,
                to: user.email.clone(),
                subject: format!("Welcome to {PRODUCT_NAME}. Your account is ready."),
                link: Some(format!("{server}/dashboard")),
            })
            .await;
    }
    let device = extract_device_info(&headers, Some(&body));
    sign_up_answer(&state, &user, &headers, &meta, device).await
}

/// What a sign-up made, when it made it; when it made nothing, nothing goes
/// to the address, so it gets its count back (`permit.giveBack`). The
/// client's count stays spent.
async fn given_back_unless_made<T>(
    state: &IdentityAppState,
    permit: MessagePermit,
    made: Result<T, AuthError>,
) -> Result<T, AuthError> {
    if made.is_err() {
        state.message_limits.give_back(permit).await;
    }
    made
}

/// What a sign-up is refused with while sign-up is turned off
/// (`SIGN_UP_TURNED_OFF_MESSAGE`).
const SIGN_UP_TURNED_OFF_MESSAGE: &str = "Sign up is turned off on this OneUptime server. If you were invited, use the link in your invitation email. Otherwise, ask your server's admin to turn it on.";

/// The account columns a sign-up's form may fill that hold text of a bounded
/// length, in the account table's order, with the name Node's refusal gives
/// each and its length (`SIGNUP_USER_COLUMNS`, `getMaxLengthFromTableColumnType`).
const SIGN_UP_COLUMN_LENGTHS: [(&str, &str, usize); 19] = [
    ("name", "name", 50),
    ("email", "Email", 100),
    ("companyName", "companyName", 100),
    ("jobRole", "jobRole", 100),
    ("companySize", "companySize", 100),
    ("referral", "referral", 100),
    ("companyPhoneNumber", "Phone Number", 30),
    ("utmSource", "utmSource", 500),
    ("utmMedium", "utmMedium", 500),
    ("utmCampaign", "utmCampaign", 500),
    ("utmTerm", "utmTerm", 500),
    ("utmContent", "utmContent", 500),
    ("utmId", "utmId", 500),
    ("utmSourcePlatform", "utmSourcePlatform", 500),
    ("utmCreativeFormat", "utmCreativeFormat", 500),
    ("utmMarketingTactic", "utmMarketingTactic", 500),
    ("gadSource", "Google Ads Source", 500),
    ("gadCampaignId", "Google Ads Campaign ID", 500),
    ("utmUrl", "utmUrl", 500),
];

/// Whose words refuse a value longer than its column.
#[derive(Clone, Copy)]
enum ColumnRefusal {
    /// `EmailProvedSignUp.assertFitsAnAccount`'s, before a sign-up's
    /// answer: the account is made only after it, alike for every address.
    BeforeAnswer,
    /// The create's own (`DatabaseService.checkMaxLengthOfFields`), on a
    /// server whose sign-up makes the account at once.
    AtCreate,
}

/// What creating the account would refuse the form for: a value longer
/// than its column. Lengths are counted as JavaScript counts them, in
/// UTF-16 units.
fn assert_fits_an_account(data: &Value, refusal: ColumnRefusal) -> Result<(), AuthError> {
    for (column, title, max_length) in SIGN_UP_COLUMN_LENGTHS {
        let text = match &data[column] {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            typed => text_of(typed, "value").to_string(),
        };
        if text.encode_utf16().count() > max_length {
            return Err(AuthError::BadData(match refusal {
                ColumnRefusal::BeforeAnswer => format!(
                    "{title} can be at most {max_length} characters long. Shorten it and try again."
                ),
                ColumnRefusal::AtCreate => {
                    format!("{column} length cannot be more than {max_length} characters")
                }
            }));
        }
    }
    Ok(())
}

/// What a sign-up asks for: the account's address, name and password,
/// optional marketing attribution, optional company/profile fields, and
/// whether it is the server's first account, which becomes its master admin.
struct NewAccount {
    email: String,
    name: String,
    password: String,
    is_first: bool,
    attribution: Option<SignUpAttribution>,
    profile: SignUpProfile,
}

fn extract_sign_up_profile(data: &Value) -> SignUpProfile {
    let opt = |field: &str| {
        data.get(field)
            .and_then(|v| match v {
                Value::String(s) => Some(s.as_str()),
                Value::Object(obj) => obj.get("value").and_then(Value::as_str),
                _ => None,
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    SignUpProfile {
        company_name: opt("companyName"),
        company_phone_number: opt("companyPhoneNumber"),
        job_role: opt("jobRole"),
        company_size: opt("companySize"),
        referral: opt("referral"),
    }
}

/// Best-effort completion email sent when sign-up is turned off and an invited
/// person types their address into the sign-up form (`refuseWhileSignUpIsOff`).
async fn refuse_while_sign_up_is_off_notify(state: &IdentityAppState, client: &str, email: &str) {
    let Ok(Some(account)) = state.store.find_user_by_email(email).await else {
        return;
    };
    if !account.password_hash.is_empty() {
        return;
    }
    let Ok(true) = state.store.has_pending_team_invitation(&account.id).await else {
        return;
    };
    if state
        .store
        .is_email_known_not_set_up()
        .await
        .unwrap_or(false)
    {
        return;
    }
    if state
        .message_limits
        .assert_may_send(client, MessageKind::SignUpEmail, email)
        .await
        .is_err()
    {
        return;
    }
    if let Ok(mail) = complete_registration_mail(state, &account).await {
        state.mailer.send(mail).await;
    }
}

/// Saves `account` as a new account, its address verified or not, along with
/// any sanitized visitor attribution (#14045) and sign-up profile fields.
async fn create_account(
    state: &IdentityAppState,
    account: &NewAccount,
    is_email_verified: bool,
) -> Result<UserRecord, AuthError> {
    let salt = PasswordHash::generate_salt();
    let hash = PasswordHash::hash(&account.password, &salt, &state.config.encryption_secret)?;
    let user = UserRecord {
        id: Uuid::new_v4().to_string(),
        email: account.email.clone(),
        name: account.name.clone(),
        timezone: None,
        clock_format: None,
        profile_pic_id: None,
        password_hash: hash,
        password_salt: Some(salt),
        is_password_generated: false,
        is_email_verified,
        is_blocked: false,
        is_master_admin: account.is_first,
        enable_two_factor_auth: false,
        reset_password_token: None,
        reset_password_expires_at: None,
        magic_link_token: None,
        magic_link_expires_at: None,
    };
    let attribution = account.attribution.as_ref();
    let store = &state.store;
    let saved = if account.is_first {
        let made = store.create_first_user(user, attribution).await?;
        made.ok_or_else(|| AuthError::BadData(FIRST_ACCOUNT_MADE_MESSAGE.to_string()))?
    } else {
        store
            .create_user_with_attribution(user, attribution)
            .await?
    };
    if account.profile.has_values() {
        state
            .store
            .update_user_signup_profile(&saved.id, &account.profile)
            .await?;
    }
    state.notify_user_created(CreatedUserEvent {
        user_id: saved.id.clone(),
        email: saved.email.clone(),
        name: saved.name.clone(),
        company_phone_number: account.profile.company_phone_number.clone(),
        company_name: account.profile.company_name.clone(),
        attribution: account.attribution.clone(),
    });
    Ok(saved)
}

/// What a sign-up does with its address once every address has had the same
/// answer (`EmailProvedSignUp.actOnAddress`), `existing` being the account
/// the sign-up found for it:
///
/// - no account: one is made, its address unverified, and its welcome asks
///   it to verify the address with `welcome_token` - signing in waits for
///   that;
/// - an account that has signed up: nothing is made or changed, and its
///   owner is told someone tried to sign up with their address;
/// - an account nobody has signed up to yet (an invitation's): its link to
///   finish setting up.
///
/// Which it was is kept under `attempt_id` once its email is sent
/// ([`sign_up_attempt::record`]), for the resend token the answer carried.
/// Whoever signed up has had their answer, so a failure is logged.
async fn act_on_address(state: &IdentityAppState, sign_up: SignUp, existing: Option<UserRecord>) {
    let acted = email_the_address(state, sign_up, existing).await;
    acted.unwrap_or_else(|error| tracing::error!(%error, "A sign-up was not acted on."));
}

/// What a sign-up that proves its address by email acts on after its
/// answer (`EmailProvedSignUp.actOnAddress`).
struct SignUp {
    /// The account it asks for.
    account: NewAccount,
    /// The token of a new account's welcome email.
    welcome_token: String,
    /// What its resend token names it by (`SignUpAttempt`).
    attempt_id: String,
    /// Its count of emails to the address, given back when none goes.
    permit: MessagePermit,
}

async fn email_the_address(
    state: &IdentityAppState,
    sign_up: SignUp,
    existing: Option<UserRecord>,
) -> Result<(), AuthError> {
    let SignUp {
        account,
        welcome_token,
        attempt_id,
        permit,
    } = sign_up;
    let (mail, user_id, kind) = match existing {
        None => {
            let made = create_account(state, &account, false).await;
            let user = given_back_unless_made(state, permit, made).await?;
            let token =
                keep_email_link(state, &user, &welcome_token, VERIFY_EMAIL_LINK_EXPIRY_DAYS)
                    .await?;
            let server = state.config.server_address();
            let mail = AccountMail {
                kind: AccountMailKind::SignUpWelcome,
                to: user.email,
                subject: format!("Welcome to {PRODUCT_NAME}. Please verify your email."),
                link: Some(format!("{server}/accounts/verify-email/{token}")),
            };
            (mail, user.id, SignUpAttemptKind::NewAccount)
        }
        Some(user) if !user.password_hash.is_empty() => {
            let mail = account_already_exists_mail(state, &user);
            (mail, user.id, SignUpAttemptKind::ExistingAccount)
        }
        Some(user) => {
            let mail = complete_registration_mail(state, &user).await?;
            (mail, user.id, SignUpAttemptKind::UnclaimedAccount)
        }
    };
    state.mailer.send(mail).await;
    sign_up_attempt::record(&*state.challenges, &attempt_id, &user_id, kind).await
}

/// What an account that has signed up is told when somebody signs up with
/// its address (`AuthenticationEmail.sendAccountAlreadyExistsEmail`).
fn account_already_exists_mail(state: &IdentityAppState, user: &UserRecord) -> AccountMail {
    let server = state.config.server_address();
    AccountMail {
        kind: AccountMailKind::AccountAlreadyExists,
        to: user.email.clone(),
        subject: format!("You already have a {PRODUCT_NAME} account"),
        link: Some(format!("{server}/accounts/login")),
    }
}

/// An account nobody has signed up to yet, sent a new link to finish setting
/// up (`AuthenticationEmail.sendCompleteRegistrationEmail`).
async fn complete_registration_mail(
    state: &IdentityAppState,
    user: &UserRecord,
) -> Result<AccountMail, AuthError> {
    let token = mint_email_link(state, user, REGISTRATION_LINK_EXPIRY_DAYS).await?;
    let server = state.config.server_address();
    let email = encode_uri_component(&user.email);
    Ok(AccountMail {
        kind: AccountMailKind::CompleteRegistration,
        to: user.email.clone(),
        subject: format!("Finish setting up your {PRODUCT_NAME} account"),
        link: Some(format!(
            "{server}/accounts/register?email={email}&token={token}"
        )),
    })
}

/// A new link emailed to `user`'s address, working for `days`
/// (`EmailVerificationToken`): its token.
async fn mint_email_link(
    state: &IdentityAppState,
    user: &UserRecord,
    days: i64,
) -> Result<String, AuthError> {
    keep_email_link(state, user, &Uuid::new_v4().to_string(), days).await
}

/// `token`, kept as a link emailed to `user`'s address that works for `days`.
async fn keep_email_link(
    state: &IdentityAppState,
    user: &UserRecord,
    token: &str,
    days: i64,
) -> Result<String, AuthError> {
    let record = EmailVerificationTokenRecord {
        token: token.to_string(),
        user_id: user.id.clone(),
        email: user.email.clone(),
        expires_at: Utc::now() + ChronoDuration::days(days),
        created_at: Utc::now(),
    };
    state.store.save_email_verification_token(record).await?;
    Ok(token.to_string())
}

/// Node's `/first-account`: whether the server awaits its first account
/// (`isWaitingForFirstAccount`), for the Accounts page to offer the first
/// admin's sign-up. Never on OneUptime's cloud; when it cannot tell, it
/// says no, and the usual sign-in page shows. The account itself is made
/// by `/signup`, with the server's setup token.
async fn handle_first_account(State(state): State<Arc<IdentityAppState>>) -> Response {
    let is_awaiting = !state.config.is_billing_enabled
        && state
            .store
            .is_awaiting_first_account()
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "Could not tell whether this server has an account yet; showing the usual sign-in page.");
                false
            });
    let answer = Json(json!({ "isAwaitingFirstAccount": is_awaiting }));
    ([(http::header::CACHE_CONTROL, "no-store")], answer).into_response()
}

/// `POST /sign-up-invitation` (`SignUpInvitationUtil.read`, #13904): read-only
/// lookup of what an invitation's sign-up page may display (`{ "invitation": ... | null }`),
/// gated by a live registration token for the invited address. Never spends the
/// token, never creates an account, and never sets a password.
async fn handle_sign_up_invitation(
    State(state): State<Arc<IdentityAppState>>,
    Json(body): Json<Value>,
) -> Response {
    let data = payload_data(&body);
    let email = typed_text(data, "email", TextType::Email)
        .or_else(|| field_str(&body, "email"))
        .unwrap_or_default()
        .trim();
    let token = field_str(data, "token")
        .or_else(|| field_str(&body, "token"))
        .unwrap_or_default()
        .trim();
    let invitation = read_sign_up_invitation(&state, email, token)
        .await
        .unwrap_or_else(|err| {
            tracing::warn!(%err, "Could not read sign-up invitation details.");
            None
        });
    let answer = Json(json!({ "invitation": invitation })).into_response();
    never_cached(answer)
}

async fn read_sign_up_invitation(
    state: &IdentityAppState,
    email: &str,
    token: &str,
) -> Result<Option<Value>, AuthError> {
    let Some(live) =
        invitation_sso_sign_in::find_live_registration_token(state.store.as_ref(), token, email)
            .await?
    else {
        return Ok(None);
    };
    let Some(user) = state.store.find_user_by_email(email).await? else {
        return Ok(None);
    };
    if user.id != live.user_id || !user.password_hash.is_empty() || user.is_blocked {
        return Ok(None);
    }
    let Some(details) = state
        .store
        .find_sign_up_invitation_details(&user.id)
        .await?
    else {
        return Ok(None);
    };
    let display_name = details.invitee_name.or_else(|| {
        let trimmed = user.name.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    });
    let sso_sign_in = if user.is_master_admin {
        None
    } else {
        let pending = state.store.find_pending_invitations(&user.email).await?;
        if invitation_sso_sign_in::is_managed_by_projects_once_in(
            state.store.as_ref(),
            &user,
            &pending,
            &details.project_id,
        )
        .await
        .unwrap_or(false)
        {
            let rule = state
                .store
                .find_project_sign_in_rule(&details.project_id)
                .await
                .ok()
                .flatten();
            let providers =
                collect_project_sso_providers(state, &details.project_id, rule.as_ref())
                    .await
                    .unwrap_or_default();
            Some(json!({ "providers": providers }))
        } else {
            None
        }
    };
    Ok(Some(json!({
        "projectId": details.project_id,
        "projectName": details.project_name,
        "inviterName": details.inviter_name,
        "name": display_name,
        "isAccepted": details.is_accepted,
        "ssoSignIn": sso_sign_in,
    })))
}

/// `POST /sign-up-invitation/sso` (`SignUpInvitationUtil.confirmSsoSignIn`, #13904):
/// on OneUptime Cloud, takes the sign-up page's registration token as mailbox
/// confirmation for `projectId`'s SSO when the invitee chooses a project SSO
/// provider. Always answers `200 OK {}` with `Cache-Control: no-store`.
async fn handle_sign_up_invitation_sso(
    State(state): State<Arc<IdentityAppState>>,
    Json(body): Json<Value>,
) -> Response {
    let data = payload_data(&body);
    let email = typed_text(data, "email", TextType::Email)
        .or_else(|| field_str(&body, "email"))
        .unwrap_or_default();
    let token = field_str(data, "token")
        .or_else(|| field_str(&body, "token"))
        .unwrap_or_default();
    let project_id = field_str(data, "projectId")
        .or_else(|| field_str(&body, "projectId"))
        .unwrap_or_default();
    invitation_sso_sign_in::confirm_sign_up_invitation_sso(&state, email, token, project_id).await;
    never_cached(empty_success())
}

/// `POST /invitation-sso-sign-in` (`Authentication.ts`): the project's SSO
/// page an invitation opened, as its person picks one of the project's
/// providers, with the invitation's single-use link - its `token` and
/// `signature` - and the `projectId`, at the top of the body as the page
/// sends them. On OneUptime's cloud the link is taken as the mailbox's
/// confirmation of that project's single sign-on
/// ([`invitation_sso_sign_in::confirm`]). Every request is answered alike -
/// the same empty success, never cached - whatever came of it, so asking
/// tells nobody whether a link is live, which project it is for, or whether
/// its address has an account.
async fn handle_invitation_sso_sign_in(
    State(state): State<Arc<IdentityAppState>>,
    Json(body): Json<Value>,
) -> Response {
    let text = |name: &str| field_str(&body, name).unwrap_or_default();
    invitation_sso_sign_in::confirm(&state, text("token"), text("signature"), text("projectId"))
        .await;
    never_cached(empty_success())
}

/// Node's `/forgot-password`: an account with a password is emailed a link
/// to choose a new one, for a day; one with none yet, a link to set its
/// first, for a week. The link's token is kept only as its hash. An account
/// whose sign-in single sign-on manages - everyone but a master admin, while
/// the server requires it - is sent nothing, and every address gets the
/// same answer.
///
/// Only whether there is such an account is asked before the answer: what an
/// account costs on top - a token written, an email sent - comes after it,
/// so the time the answer takes tells one address from another no more than
/// its words do. A server that cannot send email says so, to every address.
async fn handle_forgot_password(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    MessageClient(client): MessageClient,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let email = request_fields::email(data, "email")?;
    if let Some(refusal) =
        refusal_without_email(&state, PASSWORD_RESET_CANNOT_BE_EMAILED_MESSAGE).await
    {
        return Ok(refusal);
    }
    // Each request may email the address a link, so it is counted first -
    // before the token is replaced, so the link in the latest email still
    // works, and before the address is looked up, so a refusal says
    // nothing about an account.
    let limits = &state.message_limits;
    let kind = MessageKind::PasswordReset;
    limits.assert_may_send(&client, kind, email).await?;
    if let Some(user) = state.store.find_user_by_email(email).await? {
        let after_answer = state.after_answer.clone();
        after_answer.run(async move {
            let sent = email_password_link(&state, user, &meta.origin).await;
            sent.unwrap_or_else(|error| tracing::error!(%error, "A password link was not sent."));
        });
    }
    Ok(empty_success())
}

/// The refusal, in `message`, of a link this server cannot email: a fact
/// about the server, so every address is told it. Node throws it, so it is in
/// `error`. A server whose email settings cannot be read goes on, and the
/// email is what fails.
async fn refusal_without_email(state: &IdentityAppState, message: &str) -> Option<Response> {
    let is_not_set_up = state.store.is_email_known_not_set_up().await;
    is_not_set_up
        .unwrap_or(false)
        .then(|| AuthError::BadData(message.to_string()).into_thrown_response())
}

/// Emails `user` the link to choose a password, asked for from `origin`:
/// nothing while single sign-on manages their sign-in.
async fn email_password_link(
    state: &IdentityAppState,
    mut user: UserRecord,
    origin: &RequestOrigin,
) -> Result<(), AuthError> {
    if state.store.is_user_managed_by_sso(&user).await? {
        return Ok(());
    }
    let read = user.clone();
    let (lifetime, page, kind, subject) = if user.password_hash.is_empty() {
        let subject = format!("Set Your Password for {PRODUCT_NAME}");
        let lifetime = ChronoDuration::days(SET_PASSWORD_LINK_EXPIRY_DAYS);
        (
            lifetime,
            "set-password",
            AccountMailKind::SetPassword,
            subject,
        )
    } else {
        let subject = format!("Password Reset Request for {PRODUCT_NAME}");
        let lifetime = ChronoDuration::days(RESET_PASSWORD_LINK_EXPIRY_DAYS);
        (
            lifetime,
            "reset-password",
            AccountMailKind::ForgotPassword,
            subject,
        )
    };
    let token = Uuid::new_v4().to_string();
    user.reset_password_token = Some(hash_link_token(&token, &state.config.encryption_secret));
    user.reset_password_expires_at = Some(Utc::now() + lifetime);
    state.store.update_user(&read, &user).await?;
    let link = format!("{}/accounts/{page}/{token}", state.config.server_address());
    let mail = AccountMail {
        kind,
        to: user.email,
        subject,
        link: Some(link),
    };
    let origin = origin.to_email_vars(Utc::now());
    state.mailer.send_asked_from(mail, origin).await;
    Ok(())
}

/// Node's `/reset-password`: the link's token, while it works, sets the
/// account's password once, verifies its address and ends its sessions.
async fn handle_reset_password(
    State(state): State<Arc<IdentityAppState>>,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let token = CredentialGuard::assert_present(
        field_str(data, "resetPasswordToken"),
        "Reset password token",
        Some(INCOMPLETE_RESET_LINK_MESSAGE),
    )?;
    let password = request_fields::password(data, "password")?;
    let hashed = hash_link_token(token, &state.config.encryption_secret);
    let mut user = state
        .store
        .find_user_by_reset_token(&hashed)
        .await?
        .ok_or_else(|| AuthError::BadData(RESET_LINK_INVALID_MESSAGE.to_string()))?;
    if !is_link_live(user.reset_password_expires_at) {
        return Err(AuthError::BadData(RESET_LINK_EXPIRED_MESSAGE.to_string()));
    }
    if let Some(refusal) = password_validation_error(password) {
        return Err(AuthError::BadData(refusal.to_string()));
    }
    let read = user.clone();
    let salt = PasswordHash::generate_salt();
    user.password_hash = PasswordHash::hash(password, &salt, &state.config.encryption_secret)?;
    user.password_salt = Some(salt);
    user.is_password_generated = false;
    user.reset_password_token = None;
    user.reset_password_expires_at = None;
    user.magic_link_token = None;
    user.magic_link_expires_at = None;
    user.is_email_verified = true;
    state.store.update_user(&read, &user).await?;
    // Whoever held the old password entered the wrong codes after it.
    state.wrong_codes.forget(&user.id).await;
    state.store.revoke_all_sessions(&user.id).await?;
    Ok(empty_success())
}

/// Node's `/send-magic-link`: an account a link could sign in now - one with
/// a password, not blocked, and not refused for lack of single sign-on - is
/// emailed one, which works once, for fifteen minutes, and replaces the
/// last. Its token is kept only as its hash, and every address gets the same
/// answer.
///
/// As at "Forgot password", a link is made and sent only after the answer.
async fn handle_send_magic_link(
    State(state): State<Arc<IdentityAppState>>,
    MessageClient(client): MessageClient,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    if let Err(refusal) = verify_captcha(&state, &body, meta.client_ip.as_deref()).await {
        return Ok(refusal);
    }
    let data = payload_data(&body);
    let email = request_fields::email(data, "email")?;
    let settings = state.store.get_global_settings().await?;
    // No link goes while a master admin has them turned off, to any
    // address. Node throws the refusal, so it is in `error`.
    if settings.disable_magic_link_login {
        let refusal = AuthError::BadData(MAGIC_LINK_TURNED_OFF_MESSAGE.to_string());
        return Ok(refusal.into_thrown_response());
    }
    if let Some(refusal) =
        refusal_without_email(&state, SIGN_IN_LINK_CANNOT_BE_EMAILED_MESSAGE).await
    {
        return Ok(refusal);
    }
    let limits = &state.message_limits;
    limits
        .assert_may_send(&client, MessageKind::MagicLink, email)
        .await?;
    let found = state.store.find_user_by_email(email).await?;
    let may_sign_in = |user: &UserRecord| {
        let is_refused_without_sso = settings.is_sso_required && !user.is_master_admin;
        !(user.password_hash.is_empty() || user.is_blocked || is_refused_without_sso)
    };
    if let Some(user) = found.filter(may_sign_in) {
        let after_answer = state.after_answer.clone();
        after_answer.run(async move {
            let sent = email_sign_in_link(&state, user, &meta.origin).await;
            sent.unwrap_or_else(|error| tracing::error!(%error, "A sign-in link was not sent."));
        });
    }
    Ok(empty_success())
}

/// Emails `user` a link that signs them in, asked for from `origin`: it
/// replaces the last one.
async fn email_sign_in_link(
    state: &IdentityAppState,
    mut user: UserRecord,
    origin: &RequestOrigin,
) -> Result<(), AuthError> {
    let token = Uuid::new_v4().to_string();
    let read = user.clone();
    user.magic_link_token = Some(hash_link_token(&token, &state.config.encryption_secret));
    user.magic_link_expires_at =
        Some(Utc::now() + ChronoDuration::minutes(MAGIC_LINK_EXPIRY_MINUTES));
    state.store.update_user(&read, &user).await?;
    let link = format!(
        "{}/accounts/magic-link-login/{token}",
        state.config.server_address()
    );
    let mail = AccountMail {
        kind: AccountMailKind::MagicLink,
        to: user.email,
        subject: format!("Sign in to {PRODUCT_NAME}"),
        link: Some(link),
    };
    let origin = origin.to_email_vars(Utc::now());
    state.mailer.send_asked_from(mail, origin).await;
    Ok(())
}

/// Node's `/verify-email`: the link a new account's welcome carries
/// (`EmailVerificationToken`), while it works, verifies the address it was
/// sent to, for the account it was sent for.
async fn handle_verify_email(
    State(state): State<Arc<IdentityAppState>>,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let token = CredentialGuard::assert_present(
        typed_text(data, "token", TextType::ObjectId)
            .or_else(|| field_str(data, "verificationToken")),
        "Verification token",
        Some(INCOMPLETE_VERIFICATION_LINK_MESSAGE),
    )?;
    let invalid = || AuthError::BadData(VERIFICATION_LINK_INVALID_MESSAGE.to_string());
    let link = state
        .store
        .find_email_verification_token(token)
        .await?
        .ok_or_else(invalid)?;
    if has_expired(link.expires_at, Utc::now()) {
        return Err(AuthError::BadData(
            VERIFICATION_LINK_EXPIRED_MESSAGE.to_string(),
        ));
    }
    // Check pending email-change confirmation first (`confirmEmailChange`, #14490).
    if let Some(pending_email) = state
        .store
        .find_user_pending_email_change(&link.user_id)
        .await?
    {
        if pending_email.eq_ignore_ascii_case(&link.email) {
            if let Some(holder) = state.store.find_user_by_email(&link.email).await? {
                if !holder.id.eq_ignore_ascii_case(&link.user_id) {
                    return Err(AuthError::BadData(
                        EMAIL_CHANGE_ADDRESS_TAKEN_MESSAGE.to_string(),
                    ));
                }
            }
            let Some((old_email, updated)) = state
                .store
                .confirm_user_email_change(&link.user_id, &link.email)
                .await?
            else {
                return Err(invalid());
            };
            let _ = state
                .store
                .delete_email_verification_token(&link.token)
                .await;
            if !old_email.is_empty() && !old_email.eq_ignore_ascii_case(&updated.email) {
                state
                    .mailer
                    .send(AccountMail {
                        kind: AccountMailKind::EmailVerified,
                        to: old_email,
                        subject: "Your email address has been changed.".to_string(),
                        link: None,
                    })
                    .await;
            }
            let answer = json!({
                "_miscData": {
                    "emailChanged": true,
                    "email": updated.email,
                }
            });
            return Ok((StatusCode::OK, Json(answer)).into_response());
        }
    }
    let mut user = state
        .store
        .find_user_by_email(&link.email)
        .await?
        .ok_or_else(invalid)?;
    if !user.id.eq_ignore_ascii_case(&link.user_id) {
        return Err(AuthError::BadData(
            EMAIL_CHANGE_ADDRESS_TAKEN_MESSAGE.to_string(),
        ));
    }
    let read = user.clone();
    user.is_email_verified = true;
    state.store.update_user(&read, &user).await?;
    let _ = state.store.on_email_verified(&user.id).await;
    state
        .mailer
        .send(AccountMail {
            kind: AccountMailKind::EmailVerified,
            to: user.email.clone(),
            subject: "Email Verified.".to_string(),
            link: None,
        })
        .await;
    let answer = json!({ "_miscData": { "email": user.email } });
    Ok((StatusCode::OK, Json(answer)).into_response())
}

/// Node's `/resend-verification-email`: another verification email for the
/// account a resend token or the link it was sent names - once a minute,
/// five times an hour, three times per credential - answered
/// `{emailSent, alreadyVerified, retryAfterSeconds}`. Never for an address
/// alone, which anyone could type to fill its owner's inbox. A fence in the
/// challenge store keeps two requests from both sending; it is read first,
/// so a request during a cooldown touches nothing else. A sign-up's resend
/// token is read first, and sends what the sign-up sent
/// ([`resend_sign_up_email`]). Node's route throws every refusal, so each is
/// answered in `error` (`expressErrorHandler`).
async fn handle_resend_verification_email(
    State(state): State<Arc<IdentityAppState>>,
    MessageClient(client): MessageClient,
    body: Option<Json<Value>>,
) -> Response {
    let resent = resend_verification_email(&state, &client, body).await;
    resent.unwrap_or_else(AuthError::into_thrown_response)
}

/// [`handle_resend_verification_email`]'s answer for `client`, or its
/// refusal.
async fn resend_verification_email(
    state: &IdentityAppState,
    client: &str,
    body: Option<Json<Value>>,
) -> Result<Response, AuthError> {
    let now = Utc::now();
    let invalid = || AuthError::BadData(VERIFICATION_EMAIL_RESEND_INVALID_MESSAGE.to_string());
    let data = body
        .as_ref()
        .and_then(|Json(body)| body.get("data"))
        .filter(|data| data.is_object())
        .ok_or_else(invalid)?;
    let supplied = |field: &str| data[field].as_str().filter(|value| !value.is_empty());
    let (user_id, email, issued_at) = match (supplied("resendToken"), supplied("verificationToken"))
    {
        (Some(token), None) => {
            let key = &state.config.token_signing_key;
            if let Some(claims) = verify_sign_up_resend_token(key, token, now) {
                return resend_sign_up_email(state, client, claims, now).await;
            }
            let claims = verify_resend_token(key, token, now).ok_or_else(invalid)?;
            (claims.user_id, claims.email, claims.issued_at)
        }
        (None, Some(token)) => {
            let link = Uuid::parse_str(token).map_err(|_| invalid())?;
            let link = state
                .store
                .find_email_verification_token(&link.to_string())
                .await?
                .filter(|link| {
                    now - link.created_at
                        <= ChronoDuration::days(VERIFICATION_EMAIL_RESEND_MAX_LINK_AGE_DAYS)
                })
                .ok_or_else(invalid)?;
            (link.user_id, link.email, link.created_at)
        }
        _ => return Err(invalid()),
    };
    let user = state
        .store
        .find_user_by_id(&user_id)
        .await?
        .filter(|user| !user.password_hash.is_empty() && user.email.eq_ignore_ascii_case(&email))
        .ok_or_else(invalid)?;
    if user.is_blocked {
        return Err(AuthError::BadData(USER_BLOCKED_MESSAGE.to_string()));
    }
    let reply = resend_answer;
    if user.is_email_verified {
        return Ok(reply(false, true, 0));
    }
    // Cheap first: during a cooldown the fence is the only store touched.
    if let Some(retry_after_seconds) = resend_fence_wait(state, &user.id, now).await? {
        return Ok(reply(false, false, retry_after_seconds));
    }
    let window = ChronoDuration::seconds(VERIFICATION_EMAIL_RESEND_WINDOW_SECONDS);
    let since = issued_at.min(now - window);
    let limit = VERIFICATION_EMAIL_RESEND_HISTORY_LIMIT;
    let sent = state
        .store
        .email_verification_send_times(&user.id, since, limit)
        .await?;
    match evaluate(&sent, issued_at, now) {
        ResendDecision::CredentialExhausted => return Err(invalid()),
        ResendDecision::CoolingDown {
            retry_after_seconds,
        } => return Ok(reply(false, false, retry_after_seconds)),
        ResendDecision::Allowed => {}
    }
    let send = send_verification_email(state, &user);
    let sent = send_behind_resend_fence(state, &user.id, now, send).await?;
    if sent {
        tracing::info!(user_id = %user.id, "Verification email resent");
    }
    Ok(reply(
        sent,
        false,
        VERIFICATION_EMAIL_RESEND_COOLDOWN_SECONDS,
    ))
}

/// A resend's answer: whether an email went, whether the address was
/// verified already, and how many seconds until another may be asked for.
fn resend_answer(email_sent: bool, already_verified: bool, retry_after_seconds: i64) -> Response {
    let answer = resend_reply(email_sent, already_verified, retry_after_seconds);
    Json(answer).into_response()
}

/// Node's `resendSignUpEmail` (#9816): the email the sign-up `claims` name
/// sent, sent again, whichever it was - a new account's verification link
/// (or, verified since, it is told so), "you already have an account", or
/// an unclaimed account's link to finish setting up (claimed since, "you
/// already have an account") - and answered alike. Only to the address the
/// sign-up typed, while its account still has it. Held to the token's own
/// caps, read from the attempt rather than the account's emails, so they
/// are the same whoever owns the address, and counted for `client` with
/// the sign-up emails; the fence makes the send atomic, keyed by the
/// account as for any other resend.
async fn resend_sign_up_email(
    state: &IdentityAppState,
    client: &str,
    claims: SignUpResendTokenClaims,
    now: DateTime<Utc>,
) -> Result<Response, AuthError> {
    let invalid = || AuthError::BadData(VERIFICATION_EMAIL_RESEND_INVALID_MESSAGE.to_string());
    let attempt = sign_up_attempt::read(&*state.challenges, &claims.attempt_id).await;
    // Nothing kept for it: a day gone by, or a cache that lost it.
    let attempt = attempt
        .map_err(resend_fence_unavailable)?
        .ok_or_else(invalid)?;
    let user = state
        .store
        .find_user_by_id(&attempt.user_id)
        .await?
        .filter(|user| user.email.eq_ignore_ascii_case(&claims.email))
        .ok_or_else(invalid)?;
    let reply = resend_answer;
    if attempt.kind == SignUpAttemptKind::NewAccount && user.is_email_verified {
        return Ok(reply(false, true, 0));
    }
    if let Some(retry_after_seconds) = resend_fence_wait(state, &user.id, now).await? {
        return Ok(reply(false, false, retry_after_seconds));
    }
    // The sign-up's own email, then each resend of it.
    let sent: Vec<DateTime<Utc>> = std::iter::once(claims.issued_at)
        .chain(attempt.resent_at.iter().copied())
        .collect();
    match evaluate(&sent, claims.issued_at, now) {
        ResendDecision::CredentialExhausted => return Err(invalid()),
        ResendDecision::CoolingDown {
            retry_after_seconds,
        } => return Ok(reply(false, false, retry_after_seconds)),
        ResendDecision::Allowed => {}
    }
    let limits = &state.message_limits;
    let kind = MessageKind::SignUpEmail;
    limits.assert_may_send(client, kind, &claims.email).await?;
    let cooldown = VERIFICATION_EMAIL_RESEND_COOLDOWN_SECONDS;
    let send = send_sign_up_email_again(state, attempt.kind, &user);
    if !send_behind_resend_fence(state, &user.id, now, send).await? {
        return Ok(reply(false, false, cooldown));
    }
    // Counted toward the token's caps. A cache that fails here has sent the
    // email already: the fence still holds the cooldown.
    let expires_at =
        claims.issued_at + ChronoDuration::seconds(VERIFICATION_EMAIL_RESEND_TOKEN_EXPIRY_SECONDS);
    let challenges = &*state.challenges;
    let attempt_id = &claims.attempt_id;
    let noted = sign_up_attempt::note_resend(challenges, attempt_id, &attempt, now, expires_at);
    if let Err(error) = noted.await {
        tracing::error!(%error, "A sign-up's resend was not counted.");
    }
    tracing::info!(user_id = %user.id, "Sign-up email resent");
    Ok(reply(true, false, cooldown))
}

/// What a sign-up of `kind` sent `user`, sent again: a new account its
/// verification link; an account that has a password "you already have an
/// account"; one that has none yet its link to finish setting up.
async fn send_sign_up_email_again(
    state: &IdentityAppState,
    kind: SignUpAttemptKind,
    user: &UserRecord,
) -> Result<(), AuthError> {
    if kind == SignUpAttemptKind::NewAccount {
        return send_verification_email(state, user).await;
    }
    let mail = if user.password_hash.is_empty() {
        complete_registration_mail(state, user).await?
    } else {
        account_already_exists_mail(state, user)
    };
    state.mailer.send(mail).await;
    Ok(())
}

/// The cache key of the fence a resend for `user_id` claims.
fn resend_fence_key(user_id: &str) -> String {
    format!("{VERIFICATION_EMAIL_RESEND_FENCE_NAMESPACE}-{user_id}")
}

/// What a resend answers while the fence cannot be reached
/// (`runVerificationEmailResendFenceOperation`): 503, in the limiter's words.
/// Without the fence, two requests could both send.
fn resend_fence_unavailable(_: AuthError) -> AuthError {
    let (_, message) = IdentityRateLimitBucket::VerificationEmailResend.refusal_messages();
    AuthError::ServiceUnavailable(message.to_string())
}

/// How long a resend for `user_id` waits while another request's claim on
/// the fence stands ([`fence_retry_after_seconds`]), or `None` when no claim
/// can be read there.
async fn resend_fence_wait(
    state: &IdentityAppState,
    user_id: &str,
    now: DateTime<Utc>,
) -> Result<Option<i64>, AuthError> {
    let fence = state.challenges.get(&resend_fence_key(user_id)).await;
    let fence = fence.map_err(resend_fence_unavailable)?;
    Ok(fence.and_then(|fence| fence_retry_after_seconds(&fence, now)))
}

/// Claims the fence for `user_id`, and then sends with `send`, which runs
/// only once the claim is this request's: whether it sent. While another
/// request holds the fence, nothing is sent. The claim
/// (`<claimed-at epoch ms>:<uuid>`, as Node writes it) is this request's
/// alone, so a send that fails takes back only its own claim, and nobody
/// waits for an email that never went. Taking it back is best effort: the
/// fence runs out on its own.
async fn send_behind_resend_fence(
    state: &IdentityAppState,
    user_id: &str,
    now: DateTime<Utc>,
    send: impl std::future::Future<Output = Result<(), AuthError>>,
) -> Result<bool, AuthError> {
    let fence = resend_fence_key(user_id);
    let claim = format!("{}:{}", now.timestamp_millis(), Uuid::new_v4());
    let held = Duration::from_secs(VERIFICATION_EMAIL_RESEND_COOLDOWN_SECONDS.unsigned_abs());
    let claimed = state.challenges.set_nx(&fence, claim.clone(), held).await;
    if !claimed.map_err(resend_fence_unavailable)? {
        return Ok(false);
    }
    if let Err(error) = send.await {
        if let Err(release) = state.challenges.take_if_equals(&fence, &claim).await {
            tracing::error!(%release, "The verification email fence was not released.");
        }
        return Err(error);
    }
    Ok(true)
}

/// Node's `/refresh-token`: the refresh token from its cookie, or else the
/// body's `refreshToken` (the mobile app's). Every refusal takes away every
/// cookie the request sent (`CookieUtil.removeAllCookies`) and ends the
/// session it names when there is one, for Node's reason. A session the
/// server's lengths have ended is ended where its person was last active,
/// and refused in Node's words for why (`SessionEndedException`); its
/// renewal keeps when its person was last active, as the refresh reports
/// it, and gives an access token that lives no longer than the session.
async fn handle_refresh_token(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    body: Option<Json<Value>>,
) -> Result<Response, AuthError> {
    let body = body.map(|Json(body)| body).unwrap_or(Value::Null);
    let cookie_header = headers.get(http::header::COOKIE);
    let cookie_header = cookie_header.and_then(|v| v.to_str().ok());
    let removed = build_all_cookies_removal(cookie_header, meta.cookie_protocol);
    let refuse = |error: AuthError| Ok(attach_cookies(error.into_response(), &removed));
    let cookies = request_cookies(&headers);
    let cookie_token = cookies.get(cookie_names::USER_REFRESH_TOKEN);
    let body_token = body["refreshToken"].as_str();
    let refresh_token = cookie_token.map(String::as_str).filter(|t| !t.is_empty());
    let Some(refresh_token) = refresh_token.or(body_token).filter(|t| !t.is_empty()) else {
        let signed_out = "You are signed out. Please sign in again.";
        return refuse(AuthError::NotAuthenticated(signed_out.to_string()));
    };

    let store = &state.store;
    let Some(session) = store
        .find_live_session_by_refresh_token(refresh_token)
        .await?
    else {
        return refuse(ended_session_refusal(&state, refresh_token).await?);
    };
    let expired = || AuthError::NotAuthenticated(SESSION_EXPIRED_MESSAGE.to_string());
    if session.refresh_token_expires_at <= Utc::now() {
        store
            .end_session(&session.id, "Refresh token expired", None)
            .await?;
        return refuse(expired());
    }
    let Some(user) = store.find_user_by_id(&session.user_id).await? else {
        store
            .end_session(&session.id, "User not found", None)
            .await?;
        let gone = "Account no longer exists.";
        return refuse(AuthError::NotAuthenticated(gone.to_string()));
    };
    if user.is_blocked {
        store.end_session(&session.id, "User blocked", None).await?;
        let blocked = USER_BLOCKED_MESSAGE.to_string();
        return refuse(AuthError::NotAuthenticated(blocked));
    }

    let lengths = state.session_lengths().await?;
    let now = Utc::now();
    let facts = SessionFacts::of(&session);
    let report = RenewalReport::read(&body);
    let last_active_at = match decide_renewal(&facts, lengths.as_ref(), &report, now) {
        Renewal::Ended {
            reason,
            last_active_at,
        } => {
            let revoked_reason = reason.revoked_reason();
            let ended_at = Some(last_active_at);
            store
                .end_session(&session.id, revoked_reason, ended_at)
                .await?;
            return refuse(AuthError::NotAuthenticated(reason.message().to_string()));
        }
        Renewal::Renewed { last_active_at } => last_active_at,
    };
    let device = extract_device_info(&headers, Some(&body));
    let renewal = SessionRenewal {
        last_active_at,
        reports_activity_while_in_use: body[REPORTS_ACTIVITY_WHILE_IN_USE_FIELD] == true,
        user_agent: headers
            .get(http::header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .filter(|v| !v.is_empty())
            .map(ToString::to_string),
        ip_address: meta.client_ip.clone(),
        device_name: device.device_name,
        device_type: device.device_type,
        device_os: device.device_os,
        device_browser: device.device_browser,
    };
    let Some(session) = store.renew_session(&session.id, &renewal).await? else {
        return refuse(ended_session_refusal(&state, refresh_token).await?);
    };

    let renewed = SessionFacts::of(&session);
    let access_token_ttl = access_token_lifetime_in_seconds(&renewed, lengths.as_ref(), now);
    let access_token = JsonWebToken::sign_user_login_token(
        &state.config.token_signing_key,
        &UserSessionClaims {
            user_id: user.id.clone(),
            email: user.email.clone(),
            name: user.name.clone(),
            timezone: user.timezone.clone(),
            is_master_admin: user.is_master_admin,
            is_global_login: session.is_global_login,
            session_id: session.id.clone(),
            signed_in_at: Some(session.created_at.timestamp_millis()),
            last_active_at: Some(session.last_active_at.timestamp_millis()),
        },
        access_token_ttl,
        None,
    )?;
    let refresh_ttl = (session.refresh_token_expires_at - Utc::now())
        .num_seconds()
        .max(60);
    let sign_out_token = JsonWebToken::sign_session_sign_out_token(
        &state.config.token_signing_key,
        &SessionSignOutClaims {
            user_id: user.id.clone(),
            session_id: session.id.clone(),
        },
        refresh_ttl,
        None,
    )?;
    let out_cookies = build_user_session_cookies(&UserSessionCookieInput {
        user_id: &user.id,
        email: &user.email,
        name: &user.name,
        timezone: user.timezone.as_deref(),
        is_master_admin: user.is_master_admin,
        profile_pic_id: user.profile_pic_id.as_deref(),
        access_token: &access_token,
        access_token_ttl_seconds: access_token_ttl,
        refresh_token: &session.refresh_token,
        refresh_token_ttl_seconds: refresh_ttl,
        sign_out_token: &sign_out_token,
        protocol: meta.cookie_protocol,
    });
    Ok(json_with_cookies(
        StatusCode::OK,
        session_tokens(&session, &access_token),
        &out_cookies,
    ))
}

/// What Node's refresh says when `refresh_token` names no live session
/// (`refuseEndedSession`): why the server's lengths ended it when they did
/// (`getSessionLengthEndReason`), or that it has expired.
async fn ended_session_refusal(
    state: &IdentityAppState,
    refresh_token: &str,
) -> Result<AuthError, AuthError> {
    let revoked_reason = state.store.session_end_reason(refresh_token).await?;
    let reason = revoked_reason
        .as_deref()
        .and_then(SessionEndReason::from_revoked_reason);
    let message = reason.map_or(SESSION_EXPIRED_MESSAGE, SessionEndReason::message);
    Ok(AuthError::NotAuthenticated(message.to_string()))
}

/// What a refresh of a session that has ended is told
/// (`"Session expired. Please sign in again."`).
const SESSION_EXPIRED_MESSAGE: &str = "Session expired. Please sign in again.";

/// Node's `/logout`: ends the session the request holds, and leaves the
/// browser none of the cookies it sent, whoever's they are. A session that
/// could not be ended is answered as a failure, its cookies gone all the
/// same: the next person on the browser is not signed in.
async fn handle_logout(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    body: bytes::Bytes,
) -> Response {
    let cookie_header = headers.get(http::header::COOKIE);
    let cookie_header = cookie_header.and_then(|v| v.to_str().ok());
    let removed = build_all_cookies_removal(cookie_header, meta.cookie_protocol);
    // The phone app sends its refresh token in the body; a browser sends its
    // in a cookie, and any body or none.
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let answer = match end_session_signed_out_of(&state, &headers, &body).await {
        Ok(ended) => {
            let mut answer = json!({ "loggedOut": true });
            // The OneUptime session has ended: the browser may now be sent on to the identity
            // provider to end its session there too (Node's `IdentityProviderSignOut`).
            if let Some(url) = identity_provider_sign_out_url(&state, ended).await {
                answer["identityProviderSignOutUrl"] = json!(url);
            }
            (StatusCode::OK, Json(answer)).into_response()
        }
        Err(error) => error.into_response(),
    };
    attach_cookies(answer, &removed)
}

/// Where a browser whose session a project's or the server's provider gave is sent, once that
/// session has ended, to sign out at the provider too (Node's
/// `IdentityProviderSignOut.getSignOutUrl`) - only while the provider is on and still asks to
/// sign people out of it. `None` otherwise, and whenever it cannot be worked out: the person is
/// signed out of OneUptime either way. What the session kept for it is forgotten then: the
/// session has ended.
async fn identity_provider_sign_out_url(
    state: &IdentityAppState,
    ended: Option<UserSessionRecord>,
) -> Option<String> {
    let session = ended?;
    let url = match (session.oidc_sign_in, session.saml_sign_in) {
        (Some(sign_in), _) => oidc_sign_out_url(state, sign_in).await,
        (None, Some(sign_in)) => saml_sign_out_url(state, sign_in).await,
        (None, None) => return None,
    };
    if let Err(error) = state
        .store
        .forget_identity_provider_sign_out(&session.id)
        .await
    {
        tracing::warn!(%error, "What an ended session kept for its sign-out at its identity provider could not be forgotten.");
    }
    url
}

/// An OpenID Connect provider's `end_session_endpoint`, with the sign-in's ID token as
/// `id_token_hint`, the client OneUptime signs in as and the way back to OneUptime, while the
/// provider is on and asks for it (`IdentityProviderSignOut.getOidcSignOutUrl`).
async fn oidc_sign_out_url(state: &IdentityAppState, sign_in: OidcSessionSignIn) -> Option<String> {
    let provider = state
        .store
        .find_oidc_provider(&sign_in.provider_id)
        .await
        .ok()??;
    let is_global = sign_in.provider_type == GLOBAL_OIDC;
    if is_global != provider.owner_id.is_none()
        || !provider.is_enabled
        || !provider.sign_out_of_identity_provider
    {
        return None;
    }
    sign_in.sign_out_url(
        &provider.client_id,
        &post_logout_redirect_uri(&state.config.server_address()),
    )
}

/// A SAML provider's Sign Out URL with a `LogoutRequest` naming the person and their session,
/// signed with the installation's key, while the provider is on and asks for it
/// (`IdentityProviderSignOut.getSamlSignOutUrl`).
async fn saml_sign_out_url(state: &IdentityAppState, sign_in: SamlSessionSignIn) -> Option<String> {
    let provider = state
        .store
        .find_saml_provider(&sign_in.provider_id)
        .await
        .ok()??;
    let owner = provider.owner_id.clone();
    let is_global = sign_in.provider_type == "GlobalSSO";
    if is_global != owner.is_none() {
        return None;
    }
    let (provider, sign_out_url) =
        find_saml_provider_that_signs_out(state, &sign_in.provider_id, owner.as_deref())
            .await
            .ok()??;
    let sp = match owner.as_deref() {
        Some(project) => SamlServiceProvider::for_project_sso(
            state.config.protocol,
            &state.config.host,
            project,
            &provider.id,
        ),
        None => SamlServiceProvider::for_global_sso(
            state.config.protocol,
            &state.config.host,
            &provider.id,
        ),
    };
    let key = state.saml_signing_key().await.ok()??;
    let name_id = SamlNameId {
        value: sign_in.name_id,
        format: None,
        name_qualifier: None,
        sp_name_qualifier: None,
    };
    SamlSingleLogout::build_logout_request_url(
        &sign_out_url,
        &sp.entity_id,
        &sign_in.provider_type,
        &sign_in.provider_id,
        &name_id,
        sign_in.session_index.as_deref(),
        &key,
        Utc::now(),
    )
    .ok()
    .map(|(_, url)| url)
}

/// Ends the live session a sign-out holds, by the first of its credentials
/// that names one:
///
/// - its refresh token;
/// - its access token, expired or not, when a renewal whose answer never came
///   back gave the session another refresh token (#8592);
/// - the browser's sign-out cookie, once the access token's cookie is gone
///   too (#8638).
///
/// The session it ended, as it was read before it ended, for the sign-out at the identity
/// provider that gave it.
async fn end_session_signed_out_of(
    state: &IdentityAppState,
    headers: &HeaderMap,
    body: &Value,
) -> Result<Option<UserSessionRecord>, AuthError> {
    let store = &state.store;
    let key = &state.config.token_signing_key;
    let cookies = request_cookies(headers);
    let cookie = |name: &str| cookies.get(name).map(String::as_str);
    let is_sent = |token: &&str| !token.is_empty();

    let refresh_token = cookie(cookie_names::USER_REFRESH_TOKEN).filter(is_sent);
    let refresh_token = refresh_token.or(body["refreshToken"].as_str().filter(is_sent));
    if let Some(refresh_token) = refresh_token {
        let session = store
            .find_live_session_by_refresh_token(refresh_token)
            .await?;
        if let Some(session) = session {
            let user = Some(session.user_id.as_str());
            if store.revoke_session(&session.id, user).await? {
                return Ok(Some(session));
            }
        }
    }
    // A session named by its id, read before it ends.
    let session_of = |session_id: String| async move {
        store.find_session_by_id(&session_id).await.ok().flatten()
    };

    let bearer = headers
        .get(http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if let Some(access_token) = bearer.or(cookie(cookie_names::USER_TOKEN)) {
        // Its signature says whose session it is; nothing else it says counts.
        let expired_too = DecodeOptions {
            accept_expired: true,
            now: None,
        };
        let purpose = JsonWebTokenPurpose::UserSession;
        let claims: Result<UserSessionClaims, _> =
            JsonWebToken::decode_typed(key, access_token, purpose, expired_too);
        if let Ok(claims) = claims {
            let user = Some(claims.user_id.as_str());
            let session = session_of(claims.session_id.clone()).await;
            if store.revoke_session(&claims.session_id, user).await? {
                return Ok(session);
            }
        }
    }

    if let Some(sign_out_token) = cookie(cookie_names::USER_SIGN_OUT) {
        let purpose = JsonWebTokenPurpose::UserSessionSignOut;
        let claims: Result<SessionSignOutClaims, _> =
            JsonWebToken::decode_typed(key, sign_out_token, purpose, DecodeOptions::default());
        if let Ok(claims) = claims {
            let user = Some(claims.user_id.as_str());
            let session = session_of(claims.session_id.clone()).await;
            if store.revoke_session(&claims.session_id, user).await? {
                return Ok(session);
            }
        }
    }
    Ok(None)
}

fn primary_method_of(data: &Value) -> SignInMethod {
    if read_magic_link_token(data).is_some() {
        SignInMethod::SignInLink
    } else {
        SignInMethod::Password
    }
}

async fn handle_verify_totp_auth(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    MessageClient(client): MessageClient,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let mut user = verify_primary_credentials(&state, data, &client, &meta.origin).await?;
    let kind = TwoFactorCodeKind::AuthenticatorCode;
    let in_a_row = match count_code(&state, &user, kind, data, &meta.origin).await {
        Ok(in_a_row) => in_a_row,
        Err(refusal) => return Ok(*refusal),
    };
    if let Err(refusal) = check_authenticator_code(&state, &user, data).await {
        // Counted as a wrong code, whichever way it went wrong.
        let reason = SignInFailureReason::WrongAuthenticatorCode;
        let sign_in = AttemptedSignIn::by(primary_method_of(data));
        state.record_failed_sign_in(&user.id, reason, sign_in, &meta.origin);
        tell_owner_of_wrong_codes(&state, &user, in_a_row, data, &meta.origin).await;
        return Err(refusal);
    }
    spend_link_carried(&state, &mut user, data).await?;
    finish_second_step(&state, &mut user).await;
    let device = extract_device_info(&headers, Some(&body));
    let sign_in =
        SessionSignIn::with_second_factor(primary_method_of(data), SecondFactor::AuthenticatorApp);
    sign_in_answer(&state, &user, &headers, &meta, device, sign_in, None).await
}

/// Whether `data`'s code is one the app it names (`twoFactorAuthId`) of
/// `user`'s shows now.
async fn check_authenticator_code(
    state: &IdentityAppState,
    user: &UserRecord,
    data: &Value,
) -> Result<(), AuthError> {
    let code = field_str(data, "code").unwrap_or_default();
    let named = field_str(data, "twoFactorAuthId");
    let authenticator = state
        .store
        .list_totp_authenticators(&user.id)
        .await?
        .into_iter()
        .filter(|a| a.is_verified)
        .find(|a| named.is_none_or(|id| a.id.eq_ignore_ascii_case(id)))
        .ok_or_else(|| AuthError::BadData(TWO_FACTOR_AUTHENTICATOR_GONE_MESSAGE.to_string()))?;
    if !verify_totp_code(&authenticator.secret, code, Utc::now().timestamp() as u64) {
        return Err(AuthError::BadData(
            TWO_FACTOR_WRONG_CODE_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

async fn handle_verify_totp_enrolment(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    MessageClient(client): MessageClient,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let mut user = verify_primary_credentials(&state, data, &client, &meta.origin).await?;
    assert_may_enrol_second_step(&state, &user, data, &meta.origin).await?;
    let named = CredentialGuard::assert_present(
        field_str(data, "twoFactorAuthId"),
        "Two factor auth id",
        None,
    )?;
    let code = CredentialGuard::assert_present(field_str(data, "code"), "Code", None)?;
    let mut pending = state
        .store
        .list_totp_authenticators(&user.id)
        .await?
        .into_iter()
        .find(|a| !a.is_verified && a.id.eq_ignore_ascii_case(named))
        .ok_or_else(|| AuthError::BadData(TWO_FACTOR_AUTHENTICATOR_GONE_MESSAGE.to_string()))?;
    if !verify_totp_code(&pending.secret, code, Utc::now().timestamp() as u64) {
        let reason = SignInFailureReason::WrongAuthenticatorCode;
        let sign_in = AttemptedSignIn::by(primary_method_of(data));
        state.record_failed_sign_in(&user.id, reason, sign_in, &meta.origin);
        return Err(AuthError::BadData(
            TWO_FACTOR_WRONG_CODE_MESSAGE.to_string(),
        ));
    }
    // Spend any carried sign-in link BEFORE mutating TOTP enrolment or backup codes (#14490).
    spend_link_carried(&state, &mut user, data).await?;
    pending.is_verified = true;
    state.store.save_totp_authenticator(pending).await?;
    state
        .store
        .delete_unverified_totp_authenticators(&user.id)
        .await?;
    let display_codes = backup_codes_if_none(&state, &user, &meta.origin).await?;
    let read = user.clone();
    user.enable_two_factor_auth = true;
    state.store.update_user(&read, &user).await?;
    finish_second_step(&state, &mut user).await;

    let device = extract_device_info(&headers, Some(&body));
    let sign_in =
        SessionSignIn::with_second_factor(primary_method_of(data), SecondFactor::AuthenticatorApp);
    sign_in_answer(
        &state,
        &user,
        &headers,
        &meta,
        device,
        sign_in,
        Some(display_codes),
    )
    .await
}

async fn handle_verify_backup_code(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    MessageClient(client): MessageClient,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let mut user = verify_primary_credentials(&state, data, &client, &meta.origin).await?;
    if !requires_two_factor(&state, &user).await? {
        return Err(AuthError::BadData(
            TWO_FACTOR_NOT_ENABLED_MESSAGE.to_string(),
        ));
    }
    let keys = state.store.list_webauthn_credentials(&user.id).await?;
    let authenticators = state.store.list_totp_authenticators(&user.id).await?;
    if keys.is_empty() && !authenticators.iter().any(|a| a.is_verified) {
        return Err(AuthError::BadData(
            "Two factor authentication is not set up for this account.".to_string(),
        ));
    }
    let code = CredentialGuard::assert_present(field_str(data, "backupCode"), "Backup code", None)?;
    let kind = TwoFactorCodeKind::BackupCode;
    let in_a_row = match count_code(&state, &user, kind, data, &meta.origin).await {
        Ok(in_a_row) => in_a_row,
        Err(refusal) => return Ok(*refusal),
    };
    // Spend any carried sign-in link BEFORE burning a one-time backup code (#14490).
    spend_link_carried(&state, &mut user, data).await?;
    let presented_hash = hash_backup_code(code, &user.id, &state.config.encryption_secret);
    let spent = state
        .store
        .consume_backup_code(&user.id, &presented_hash)
        .await;
    if !matches!(spent, Ok(true)) {
        tell_owner_of_wrong_codes(&state, &user, in_a_row, data, &meta.origin).await;
        spent?;
        let reason = SignInFailureReason::WrongBackupCode;
        let sign_in = AttemptedSignIn::by(primary_method_of(data));
        state.record_failed_sign_in(&user.id, reason, sign_in, &meta.origin);
        return Err(AuthError::BadData(
            TWO_FACTOR_WRONG_BACKUP_CODE_MESSAGE.to_string(),
        ));
    }
    // The code is gone for good: nothing from here on may fail the sign-in
    // it bought but the session itself.
    tell_owner_of_backup_code_used(&state, &user, &meta.origin);
    finish_second_step(&state, &mut user).await;
    let device = extract_device_info(&headers, Some(&body));
    let sign_in =
        SessionSignIn::with_second_factor(primary_method_of(data), SecondFactor::BackupCode);
    sign_in_answer(&state, &user, &headers, &meta, device, sign_in, None).await
}

/// Emails `user` that one of their backup codes signed somebody in from
/// `origin`, and how many are left, after the answer.
fn tell_owner_of_backup_code_used(
    state: &Arc<IdentityAppState>,
    user: &UserRecord,
    origin: &RequestOrigin,
) {
    let (state, user, origin) = (Arc::clone(state), user.clone(), origin.clone());
    let after_answer = state.after_answer.clone();
    after_answer.run(async move {
        match state.store.count_unused_backup_codes(&user.id).await {
            Ok(remaining) => {
                let event = AccountSecurityEvent::BackupCodeUsed { remaining };
                tell_owner(&state, &user, event, &origin);
            }
            Err(error) => {
                tracing::error!(%error, "Backup codes could not be counted, so their owner was not told that one was used.");
            }
        }
    });
}

async fn handle_security_key_sign_in_options(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    MessageClient(client): MessageClient,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let user = verify_primary_credentials(&state, data, &client, &meta.origin).await?;
    if !requires_two_factor(&state, &user).await? {
        return Err(AuthError::BadData(
            TWO_FACTOR_NOT_ENABLED_MESSAGE.to_string(),
        ));
    }
    let creds = state.store.list_webauthn_credentials(&user.id).await?;
    let (options, _challenge) = generate_security_key_authentication_options(
        state.challenges.as_ref(),
        &state.rp,
        &user.id,
        &creds,
    )
    .await?;
    Ok((StatusCode::OK, Json(json!({ "options": options }))).into_response())
}

async fn handle_verify_webauthn_auth(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    MessageClient(client): MessageClient,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let mut user = verify_primary_credentials(&state, data, &client, &meta.origin).await?;
    let verified = async {
        let assertion = AuthenticationAssertionPayload::from_browser_json(&data["credential"])
            .ok_or_else(|| AuthError::BadData("Invalid WebAuthn assertion payload.".to_string()))?;
        let expected_challenge = state
            .challenges
            .take(&challenge_keys::security_key_login(&user.id))
            .await?
            .ok_or_else(|| AuthError::BadData("Security key challenge expired.".to_string()))?;
        let cred = state
            .store
            .find_webauthn_credential_by_cred_id(&assertion.id)
            .await?
            .filter(|c| c.user_id == user.id)
            .ok_or_else(|| {
                AuthError::BadData("Security key not registered for user.".to_string())
            })?;
        let new_cnt = verify_authentication_assertion(
            &state.rp,
            &expected_challenge,
            UserVerificationPolicy::Preferred,
            &cred,
            &assertion,
            false,
        )?;
        Ok::<_, AuthError>((cred, new_cnt))
    }
    .await;
    let (mut cred, new_cnt) = match verified {
        Ok(verified) => verified,
        Err(error) => {
            record_if_key_refused(&state, &user, &error, data, &meta.origin);
            return Err(error);
        }
    };
    // Spend any carried sign-in link BEFORE persisting the updated authenticator counter (#14490).
    spend_link_carried(&state, &mut user, data).await?;
    cred.counter = new_cnt;
    state.store.save_webauthn_credential(cred).await?;
    finish_second_step(&state, &mut user).await;

    let device = extract_device_info(&headers, Some(&body));
    let sign_in =
        SessionSignIn::with_second_factor(primary_method_of(data), SecondFactor::SecurityKey);
    sign_in_answer(&state, &user, &headers, &meta, device, sign_in, None).await
}

async fn handle_security_key_enrolment_options(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    MessageClient(client): MessageClient,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let user = verify_primary_credentials(&state, data, &client, &meta.origin).await?;
    assert_may_enrol_second_step(&state, &user, data, &meta.origin).await?;
    let is_passkey = data.get("mobileHandOff").and_then(Value::as_bool) == Some(true);
    if is_passkey && !state.config.protocol.is_https() {
        return Err(AuthError::BadData(
            second_step::PASSKEY_NEEDS_HTTPS_MESSAGE.to_string(),
        ));
    }
    let existing = state.store.list_webauthn_credentials(&user.id).await?;
    let (options, _chal) = generate_registration_options(
        state.challenges.as_ref(),
        &state.rp,
        &user.id,
        &user.email,
        &user.name,
        is_passkey,
        &existing,
    )
    .await?;

    if is_passkey {
        let hand_off_id = generate_opaque_token();
        state
            .challenges
            .set(
                &format!("mobile-passkey-enrolment-{hand_off_id}"),
                options.to_string(),
                Duration::from_secs(300),
            )
            .await?;
        return Ok((
            StatusCode::OK,
            Json(json!({ "handOffId": hand_off_id, "options": options })),
        )
            .into_response());
    }
    Ok((StatusCode::OK, Json(json!({ "options": options }))).into_response())
}

async fn handle_mobile_passkey_enrolment_options(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    assert_passkey_origin(
        headers
            .get(http::header::ORIGIN)
            .and_then(|v| v.to_str().ok()),
        &state.rp.origin,
    )?;
    let data = payload_data(&body);
    let hand_off_id =
        CredentialGuard::assert_present(field_str(data, "handOffId"), "Hand-Off ID", None)?;
    let raw = state
        .challenges
        .take(&format!("mobile-passkey-enrolment-{hand_off_id}"))
        .await?
        .ok_or_else(|| {
            AuthError::BadData(
                "This passkey setup has expired or was already used. Return to the app and start again."
                    .to_string(),
            )
        })?;
    let options: Value = serde_json::from_str(&raw)
        .map_err(|_| AuthError::BadData("Invalid mobile enrolment options.".to_string()))?;
    Ok((StatusCode::OK, Json(json!({ "options": options }))).into_response())
}

async fn handle_verify_security_key_enrolment(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    MessageClient(client): MessageClient,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let mut user = verify_primary_credentials(&state, data, &client, &meta.origin).await?;
    assert_may_enrol_second_step(&state, &user, data, &meta.origin).await?;
    let registered = async {
        let payload = RegistrationResponsePayload::from_browser_json(&data["credential"])
            .ok_or_else(|| AuthError::BadData("Invalid registration credential.".to_string()))?;
        let verified =
            verify_registration_response(state.challenges.as_ref(), &state.rp, &user.id, &payload)
                .await?;
        Ok::<_, AuthError>((payload, verified))
    }
    .await;
    let (payload, (cred_id, cose_bytes, counter, is_passkey)) = match registered {
        Ok(registered) => registered,
        Err(error) => {
            record_if_key_refused(&state, &user, &error, data, &meta.origin);
            return Err(error);
        }
    };

    // Spend any carried sign-in link BEFORE persisting the credential or minting backup codes (#14490).
    spend_link_carried(&state, &mut user, data).await?;
    state
        .store
        .save_webauthn_credential(StoredWebAuthnCredential {
            id: Uuid::new_v4().to_string(),
            user_id: user.id.clone(),
            credential_id: URL_SAFE_NO_PAD.encode(cred_id),
            public_key_cose_b64: URL_SAFE_NO_PAD.encode(cose_bytes),
            counter,
            is_passkey,
            // Nobody types a name while signing in: the profile lists it by
            // Node's, which its person can change there.
            name: if is_passkey {
                second_step::SIGN_IN_PASSKEY_NAME.to_string()
            } else {
                second_step::SIGN_IN_SECURITY_KEY_NAME.to_string()
            },
            transports: payload.transports,
        })
        .await?;
    // An app the first step offered and nobody finished is dead weight now,
    // holding a secret nobody uses.
    state
        .store
        .delete_unverified_totp_authenticators(&user.id)
        .await?;

    let display = backup_codes_if_none(&state, &user, &meta.origin).await?;
    let read = user.clone();
    user.enable_two_factor_auth = true;
    state.store.update_user(&read, &user).await?;
    finish_second_step(&state, &mut user).await;

    let device = extract_device_info(&headers, Some(&body));
    let sign_in =
        SessionSignIn::with_second_factor(primary_method_of(data), SecondFactor::SecurityKey);
    sign_in_answer(
        &state,
        &user,
        &headers,
        &meta,
        device,
        sign_in,
        Some(display),
    )
    .await
}

async fn handle_passkey_login_options(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    body: Option<Json<Value>>,
) -> Result<Response, AuthError> {
    assert_passkey_origin(
        headers
            .get(http::header::ORIGIN)
            .and_then(|v| v.to_str().ok()),
        &state.rp.origin,
    )?;
    let mobile_ctx = match body.as_ref().and_then(|Json(b)| b.get("mobileAuth")) {
        Some(v) if !v.is_null() => {
            let req: MobilePasskeyRequest = serde_json::from_value(v.clone()).map_err(|_| {
                AuthError::BadData(crate::passkeys::MOBILE_PASSKEY_HANDOFF_ERROR.to_string())
            })?;
            Some(MobilePasskeyLogin::validate_request(&req, &state.rp)?)
        }
        _ => None,
    };

    let (options, challenge_id) =
        generate_passkey_authentication_options(state.challenges.as_ref(), &state.rp).await?;
    if let Some(ctx) = mobile_ctx {
        MobilePasskeyLogin::store_challenge_context(state.challenges.as_ref(), &challenge_id, &ctx)
            .await?;
    }
    let cookie = build_passkey_login_cookie(&challenge_id, meta.cookie_protocol);
    Ok(json_with_cookies(
        StatusCode::OK,
        json!({ "options": options }),
        &[cookie],
    ))
}

async fn handle_passkey_login(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    assert_passkey_origin(
        headers
            .get(http::header::ORIGIN)
            .and_then(|v| v.to_str().ok()),
        &state.rp.origin,
    )?;
    let cookies = request_cookies(&headers);
    let challenge_id = cookies
        .get(cookie_names::PASSKEY_LOGIN)
        .ok_or_else(|| AuthError::BadData(crate::passkeys::PASSKEY_LOGIN_ERROR.to_string()))?;
    let expected_challenge = state
        .challenges
        .take(&challenge_keys::passkey_login(challenge_id))
        .await?
        .ok_or_else(|| AuthError::BadData(crate::passkeys::PASSKEY_LOGIN_ERROR.to_string()))?;

    let data = payload_data(&body);
    let assertion = AuthenticationAssertionPayload::from_browser_json(&data["credential"])
        .ok_or_else(|| AuthError::BadData(crate::passkeys::PASSKEY_LOGIN_ERROR.to_string()))?;

    let mut cred = state
        .store
        .find_webauthn_credential_by_cred_id(&assertion.id)
        .await?
        .filter(|c| c.is_passkey)
        .ok_or_else(|| AuthError::BadData(crate::passkeys::PASSKEY_LOGIN_ERROR.to_string()))?;
    let new_cnt = verify_authentication_assertion(
        &state.rp,
        &expected_challenge,
        UserVerificationPolicy::Required,
        &cred,
        &assertion,
        true,
    )?;
    cred.counter = new_cnt;
    let user_id = cred.user_id.clone();
    state.store.save_webauthn_credential(cred).await?;

    let user = state
        .store
        .find_user_by_id(&user_id)
        .await?
        .filter(|u| u.is_email_verified && !u.is_blocked)
        .ok_or_else(|| AuthError::BadData(crate::passkeys::PASSKEY_LOGIN_ERROR.to_string()))?;
    // Before a mobile sign-in is handed its code.
    assert_non_sso_sign_in_allowed(&state, &user).await?;

    if let Some(mobile_ctx) = MobilePasskeyLogin::consume_challenge_context(
        state.challenges.as_ref(),
        challenge_id,
        &state.rp,
    )
    .await?
    {
        let (_, callback_url) = MobilePasskeyLogin::create_authorization_code(
            state.challenges.as_ref(),
            &user.id,
            &mobile_ctx,
            &state.rp,
        )
        .await?;
        let answer = json!({ "mobileAuth": { "callbackUrl": callback_url } });
        return Ok((StatusCode::OK, Json(answer)).into_response());
    }
    refresh_all_permissions(&state, &user).await?;
    let device = extract_device_info(&headers, Some(&body));
    let (session, access_token, cookies) = issue_user_session(
        &state,
        &user,
        true,
        &headers,
        &meta,
        device,
        Some(SessionSignIn::simple(SignInMethod::Passkey)),
    )
    .await?;
    let answer = passkey_answer(&user, &session, &access_token);
    Ok(json_with_cookies(StatusCode::OK, answer, &cookies))
}

/// `SsoRequiredSignIn.assertNonSsoSignInAllowed`: while the server requires
/// single sign-on, only a master admin signs in without it - whose sign-in
/// does not read the rule at all. Asked once the account is proved, so only
/// its holder is told why.
async fn assert_non_sso_sign_in_allowed(
    state: &IdentityAppState,
    user: &UserRecord,
) -> Result<(), AuthError> {
    if user.is_master_admin || !state.store.get_global_settings().await?.is_sso_required {
        return Ok(());
    }
    Err(AuthError::BadData(SSO_REQUIRED_SIGN_IN_MESSAGE.to_string()))
}

async fn handle_mobile_passkey_exchange(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let req: MobilePasskeyExchangeRequest = serde_json::from_value(body.clone()).map_err(|_| {
        AuthError::BadData(crate::passkeys::MOBILE_PASSKEY_HANDOFF_ERROR.to_string())
    })?;
    let user_id =
        MobilePasskeyLogin::exchange_authorization_code(state.challenges.as_ref(), &req, &state.rp)
            .await?;
    let user = state
        .store
        .find_user_by_id(&user_id)
        .await?
        .filter(|u| u.is_email_verified && !u.is_blocked)
        .ok_or_else(|| AuthError::BadData(crate::passkeys::PASSKEY_LOGIN_ERROR.to_string()))?;
    // Or the server may have come to require SSO since.
    assert_non_sso_sign_in_allowed(&state, &user).await?;
    refresh_all_permissions(&state, &user).await?;
    // The app keeps the tokens: no cookies are set (`setCookie: false`).
    let device = extract_device_info(&headers, Some(&body));
    let (session, access_token, _) = issue_user_session(
        &state,
        &user,
        true,
        &headers,
        &meta,
        device,
        Some(SessionSignIn::simple(SignInMethod::Passkey)),
    )
    .await?;
    let answer = passkey_answer(&user, &session, &access_token);
    Ok((StatusCode::OK, Json(answer)).into_response())
}

/// What every sign-in page asks first (`GET /sign-in-methods`,
/// `SsoSignInMethods.getSignInMethods`): whether the server requires single
/// sign-on, its enabled global providers by name, whether any project has
/// one (asked only while single sign-on is required), and which other ways
/// in are on. Never kept by a cache.
async fn handle_sign_in_methods(
    State(state): State<Arc<IdentityAppState>>,
) -> Result<Response, AuthError> {
    let settings = state.store.get_global_settings().await?;
    let is_sso_required = settings.is_sso_required;
    let saml = state.store.list_global_saml_providers().await?;
    let oidc = state.store.list_global_oidc_providers().await?;
    let mut providers = sign_in_providers("GlobalSSO", saml.iter().map(saml_row));
    providers.extend(sign_in_providers("GlobalOIDC", oidc.iter().map(oidc_row)));
    providers.sort_by(by_name);
    let has_project_sso_providers =
        is_sso_required && state.store.has_enabled_project_sso_providers().await?;
    let mut answer = Json(json!({
        "isSsoRequired": is_sso_required,
        "ssoProviders": providers,
        "hasProjectSsoProviders": has_project_sso_providers,
        "isMagicLinkLoginEnabled": !is_sso_required && !settings.disable_magic_link_login,
        "isGoogleSignInEnabled": state.config.google_sign_in.is_some(),
        "isMicrosoftSignInEnabled": state.config.microsoft_sign_in.is_some(),
        "isMobileSsoHandOffSupported": true,
    }))
    .into_response();
    message_page::set_no_cache_headers(&mut answer);
    Ok(answer)
}

/// A provider as a sign-in page lists it (`SsoSignInProvider`).
#[derive(Debug, Serialize)]
struct SignInProvider {
    #[serde(rename = "type")]
    kind: &'static str,
    id: String,
    name: String,
    description: String,
}

/// A SAML provider's `_id`, name and description.
fn saml_row(provider: &SamlProviderConfig) -> (&str, &str, &str) {
    (&provider.id, &provider.name, &provider.description)
}

/// An OIDC provider's `_id`, name and description.
fn oidc_row(provider: &OidcProviderConfig) -> (&str, &str, &str) {
    (&provider.id, &provider.name, &provider.description)
}

/// Providers as a sign-in page lists them (`toProvider`), from the first
/// `LIMIT_PER_PROJECT` by ID that Node reads: the name and description
/// trimmed, and none without an ID or a name.
fn sign_in_providers<'a>(
    kind: &'static str,
    rows: impl Iterator<Item = (&'a str, &'a str, &'a str)>,
) -> Vec<SignInProvider> {
    let mut rows: Vec<_> = rows.collect();
    rows.sort_by_key(|(id, _, _)| id.to_ascii_lowercase());
    rows.truncate(LIMIT_PER_PROJECT as usize);
    rows.into_iter()
        .map(|(id, name, description)| SignInProvider {
            kind,
            id: id.to_string(),
            name: js::trim(name).to_string(),
            description: js::trim(description).to_string(),
        })
        .filter(|provider| !provider.id.is_empty() && !provider.name.is_empty())
        .collect()
}

/// The order a sign-in page lists providers in (`byName`): by name as
/// `localeCompare` with base sensitivity orders it - case and accents
/// aside - then by type, then by ID.
fn by_name(a: &SignInProvider, b: &SignInProvider) -> Ordering {
    collation_key(&a.name)
        .cmp(&collation_key(&b.name))
        .then_with(|| a.kind.cmp(b.kind))
        .then_with(|| a.id.cmp(&b.id))
}

/// White space, punctuation and symbols in the order ICU's root collation
/// gives the ASCII ones; they all come before digits, and digits before
/// letters.
const ASCII_VARIABLE_ORDER: &[u8] = b"\t\n\x0b\x0c\r _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

/// What base-sensitivity collation compares of a name: each character's
/// kind and rank, a letter by its lower case without its accents. Beyond
/// ASCII, characters of a kind follow the ASCII ones by code point.
fn collation_key(name: &str) -> Vec<(u8, u32)> {
    name.nfd()
        .filter(|ch| !is_combining_mark(*ch))
        .map(|ch| {
            let variable = u8::try_from(ch)
                .ok()
                .and_then(|byte| ASCII_VARIABLE_ORDER.iter().position(|&o| o == byte));
            match variable {
                Some(rank) => (0, rank as u32),
                None if ch.is_alphabetic() => (3, ch.to_lowercase().next().map_or(0, u32::from)),
                None if ch.is_numeric() => (2, u32::from(ch)),
                None => (1, u32::from(ch)),
            }
        })
        .collect()
}

/// The providers one project's sign-in page offers
/// (`GET /project-sign-in-methods/:projectId`,
/// `SsoSignInMethods.getProjectSignInMethods`): its own enabled ones, then
/// the enabled global ones that reach it, each group by name - only the one
/// its people must sign in through, when it names one. Never kept by a
/// cache.
async fn handle_project_sign_in_methods(
    State(state): State<Arc<IdentityAppState>>,
    Path(project_id): Path<String>,
) -> Result<Response, AuthError> {
    let mut answer = project_sign_in_methods(&state, &project_id).await?;
    message_page::set_no_cache_headers(&mut answer);
    Ok(answer)
}

async fn project_sign_in_methods(
    state: &IdentityAppState,
    project_id: &str,
) -> Result<Response, AuthError> {
    if !is_uuid(project_id) {
        return Ok(AuthError::BadData("Invalid project id.".to_string()).into_response());
    }
    // A project that is not there is thrown (`ProjectGoneException`).
    let Some(rule) = state.store.find_project_sign_in_rule(project_id).await? else {
        let gone = format!(
            "Project {} is not on this server any more, so nothing was changed or charged.",
            project_id.to_ascii_lowercase()
        );
        return Ok(AuthError::BadData(gone).into_thrown_response());
    };
    let providers = collect_project_sso_providers(state, project_id, Some(&rule)).await?;
    Ok(Json(json!({ "ssoProviders": providers })).into_response())
}

async fn collect_project_sso_providers(
    state: &IdentityAppState,
    project_id: &str,
    rule: Option<&ProjectSignInRule>,
) -> Result<Vec<SignInProvider>, AuthError> {
    project_sso_providers_in(state.store.as_ref(), project_id, rule).await
}

/// The names of the providers that sign people in to `project_id`, as its sign-in page
/// lists them (`SsoSignInMethods.getProjectSignInMethods(..).ssoProviders`): its own that
/// are on, then the server's that reach it, only the one it requires when it requires one.
/// None for a project that is not there.
///
/// # Errors
///
/// When `store` cannot read them.
pub async fn project_sso_provider_names(
    store: &dyn IdentityStore,
    project_id: &str,
) -> Result<Vec<String>, AuthError> {
    let Some(rule) = store.find_project_sign_in_rule(project_id).await? else {
        return Ok(Vec::new());
    };
    let providers = project_sso_providers_in(store, project_id, Some(&rule)).await?;
    Ok(providers
        .into_iter()
        .map(|provider| provider.name)
        .collect())
}

/// The names of the server's own providers that are on, as the sign-in page lists them
/// while the server requires single sign-on (`SsoSignInMethods.getInstanceWideProviders`).
///
/// # Errors
///
/// When `store` cannot read them.
pub async fn instance_wide_sso_provider_names(
    store: &dyn IdentityStore,
) -> Result<Vec<String>, AuthError> {
    let saml = store.list_global_saml_providers().await?;
    let oidc = store.list_global_oidc_providers().await?;
    let mut providers = sign_in_providers("GlobalSSO", saml.iter().map(saml_row));
    providers.extend(sign_in_providers("GlobalOIDC", oidc.iter().map(oidc_row)));
    providers.sort_by(by_name);
    Ok(providers
        .into_iter()
        .map(|provider| provider.name)
        .collect())
}

async fn project_sso_providers_in(
    store: &dyn IdentityStore,
    project_id: &str,
    rule: Option<&ProjectSignInRule>,
) -> Result<Vec<SignInProvider>, AuthError> {
    let own_saml = store.list_scoped_saml_providers(project_id).await?;
    let own_oidc = store.list_scoped_oidc_providers(project_id).await?;
    let global_saml = store.list_global_saml_providers().await?;
    let global_oidc = store.list_global_oidc_providers().await?;
    let kept = store
        .list_global_providers_kept_to_attached_projects()
        .await?;
    // `doesProviderGovernProject`: a provider with no attachment rows
    // reaches every project; one with rows, the projects attached and on.
    let reaches = |id: &str, attachments: &[GlobalSsoAttachment]| {
        !kept.contains(id)
            || attachments.is_empty()
            || attachments
                .iter()
                .any(|a| a.is_enabled && a.project_id.eq_ignore_ascii_case(project_id))
    };
    let required_provider = rule.and_then(|r| r.required_provider_id.as_deref());
    let keep = |mut providers: Vec<SignInProvider>| {
        if let Some(required) = required_provider {
            providers.retain(|provider| provider.id.eq_ignore_ascii_case(required));
        }
        providers.sort_by(by_name);
        providers
    };
    let mut own = sign_in_providers("ProjectSSO", own_saml.iter().map(saml_row));
    own.extend(sign_in_providers(
        "ProjectOIDC",
        own_oidc.iter().map(oidc_row),
    ));
    let reaching_saml = global_saml
        .iter()
        .filter(|p| reaches(&p.id, &p.global_attachments));
    let reaching_oidc = global_oidc
        .iter()
        .filter(|p| reaches(&p.id, &p.global_attachments));
    let mut global = sign_in_providers("GlobalSSO", reaching_saml.map(saml_row));
    global.extend(sign_in_providers("GlobalOIDC", reaching_oidc.map(oidc_row)));
    let mut providers = keep(own);
    providers.extend(keep(global));
    Ok(providers)
}

/// Whether `text` is a UUID as `ObjectID.isValidUUID` reads one: 8, 4, 4,
/// 4 and 12 hexadecimal digits, joined by hyphens, either case.
fn is_uuid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(group, len)| group.len() == len && group.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// `POST /send-sso-sign-in-links` (`SsoSignInLinks.ts`, #13904): emails an
/// account the SSO sign-in links of the organizations it has joined (accepted
/// memberships only) whose own SAML or OIDC providers are enabled. Lookups and
/// delivery run in the background after the answer so every address receives
/// the same `200 OK {}` response.
async fn handle_send_sso_sign_in_links(
    State(state): State<Arc<IdentityAppState>>,
    MessageClient(client): MessageClient,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    if let Err(refusal) = verify_captcha(&state, &body, meta.client_ip.as_deref()).await {
        return Ok(refusal);
    }
    let email = request_fields::email(payload_data(&body), "email")?;
    if state
        .store
        .is_email_known_not_set_up()
        .await
        .unwrap_or(false)
    {
        return Err(AuthError::BadData(
            SSO_SIGN_IN_LINKS_CANNOT_BE_EMAILED_MESSAGE.to_string(),
        ));
    }
    // Counted before anything is looked up, whether or not the address has
    // an account, so a refusal says nothing about one.
    state
        .message_limits
        .assert_may_send(&client, MessageKind::SsoSignInLinks, email)
        .await?;
    let email_owned = email.to_string();
    let origin = meta.origin;
    let state_bg = state.clone();
    state.after_answer.run(async move {
        send_sso_sign_in_links_in_background(&state_bg, &email_owned, &origin).await;
    });
    Ok(empty_success())
}

async fn send_sso_sign_in_links_in_background(
    state: &IdentityAppState,
    email: &str,
    origin: &RequestOrigin,
) {
    let user = match state.store.find_user_by_email(email).await {
        Ok(Some(user)) if !user.is_blocked && !user.is_master_admin => user,
        Ok(_) => return,
        Err(error) => {
            tracing::error!(%error, "The SSO sign-in links were not emailed: the account could not be read.");
            return;
        }
    };
    let max_projects = invitation_sso_sign_in::MAX_EMAILED_SSO_PROJECTS;
    let mut projects = match state
        .store
        .find_user_sso_projects(&user.id, max_projects + 1)
        .await
    {
        Ok(projects) => projects,
        Err(error) => {
            tracing::error!(user_id = %user.id, %error, "The SSO sign-in links were not emailed: projects could not be read.");
            return;
        }
    };
    if projects.is_empty() {
        return;
    }
    let has_more = projects.len() > max_projects;
    projects.truncate(max_projects);
    let server = state.config.server_address();
    let sso_projects: Vec<SsoSignInProjectLink> = projects
        .into_iter()
        .map(|p| SsoSignInProjectLink {
            project_name: p.project_name.trim().to_string(),
            sign_in_url: format!("{server}/accounts/sso/{}", p.project_id),
        })
        .collect();
    state
        .mailer
        .send_extended(ExtendedAccountMail {
            kind: ExtendedAccountMailKind::SsoSignInLinks,
            to: user.email,
            subject: format!("Your {PRODUCT_NAME} SSO sign-in links"),
            link: None,
            home_url: None,
            resource_name: None,
            project_id: None,
            origin: Some(origin.to_email_vars(Utc::now())),
            status_page_delivery: None,
            sso_projects,
            has_more_sso_projects: has_more,
        })
        .await;
}

/// Node's `Reseller.ts`: a reseller partner signs in with the username and
/// password OneUptime staff set for it, and gets a token that names it, for a
/// year, as `access`. Every wrong answer is the same refusal.
async fn handle_reseller_auth(
    State(state): State<Arc<IdentityAppState>>,
    Path(reseller_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    const REFUSED: &str = "Reseller not found or username and password is incorrect";
    const RESELLER_TOKEN_LIFETIME_SECONDS: i64 = 365 * 24 * 60 * 60;
    let present = |key: &str| field_str(&body, key).filter(|s| !s.is_empty());
    let username =
        present("username").ok_or_else(|| AuthError::BadData("Username not found".to_string()))?;
    let password =
        present("password").ok_or_else(|| AuthError::BadData("Password not found".to_string()))?;
    let reseller = state
        .store
        .find_reseller(&reseller_id)
        .await?
        .filter(|r| r.username == username && !r.password.is_empty())
        .ok_or_else(|| AuthError::BadData(REFUSED.to_string()))?;
    if !PasswordHash::timing_safe_equal(password, &reseller.password) {
        return Err(AuthError::BadData(REFUSED.to_string()));
    }
    let token = JsonWebToken::sign_reseller_token(
        &state.config.token_signing_key,
        &ResellerClaims {
            reseller_id: reseller.id,
        },
        RESELLER_TOKEN_LIFETIME_SECONDS,
        None,
    )?;
    Ok((StatusCode::OK, Json(json!({ "access": token }))).into_response())
}

async fn handle_mobile_sso_exchange(
    State(state): State<Arc<IdentityAppState>>,
    Json(req): Json<MobileSsoExchangeRequest>,
) -> Result<Response, AuthError> {
    let sign_in =
        MobileSsoHandOff::exchange_authorization_code(state.challenges.as_ref(), &req).await?;
    Ok((StatusCode::OK, Json(sign_in)).into_response())
}

// ============================================================================
// 2. Active Session Management (`/sessions`, `/sessions/revoke-others`, `/sessions/{id}/revoke`)
// ============================================================================

fn to_public_session_json(session: &UserSessionRecord, current_session_id: &str) -> Value {
    let parsed = session
        .user_agent
        .as_deref()
        .map(|ua| UserAgentDevice::read(Some(ua), None))
        .unwrap_or_default();
    let parsed_browser = parsed
        .browser
        .map(|browser| match parsed.browser_version.as_deref() {
            Some(version) => format!("{browser} {version}"),
            None => browser.to_string(),
        })
        .or_else(|| parsed.program.map(ToString::to_string));

    let device_type = session
        .device_type
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| parsed.device_kind.map(|k| k.as_lower_str().to_string()));
    let device_os = session
        .device_os
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| parsed.operating_system.map(|os| os.as_str().to_string()));
    let device_browser = session
        .device_browser
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or(parsed_browser);

    let is_current_session = session.id.eq_ignore_ascii_case(current_session_id);

    json!({
        "id": session.id,
        "deviceName": session.device_name.as_deref().filter(|s| !s.is_empty()),
        "deviceType": device_type,
        "deviceOS": device_os,
        "deviceBrowser": device_browser,
        "ipAddress": session.ip_address.as_deref().filter(|s| !s.is_empty()),
        "lastActiveAt": session.last_active_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        "createdAt": session.created_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        "isCurrentSession": is_current_session,
    })
}

async fn handle_list_sessions(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
) -> Result<Response, AuthError> {
    let (user, current) = authenticate_session(&state, &headers).await?;
    let mut sessions = state.store.list_user_sessions(&user.id).await?;
    sessions.sort_by(|first, second| {
        let first_current = first.id.eq_ignore_ascii_case(&current.id);
        let second_current = second.id.eq_ignore_ascii_case(&current.id);
        if first_current != second_current {
            return if first_current {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        second.last_active_at.cmp(&first.last_active_at)
    });
    let list: Vec<Value> = sessions
        .iter()
        .map(|s| to_public_session_json(s, &current.id))
        .collect();
    Ok(never_cached(
        (StatusCode::OK, Json(json!({ "sessions": list }))).into_response(),
    ))
}

async fn handle_revoke_other_sessions(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
) -> Result<Response, AuthError> {
    let (user, current) = authenticate_session(&state, &headers).await?;
    let revoked = state
        .store
        .revoke_other_sessions(&user.id, &current.id)
        .await?;
    Ok(never_cached(
        (StatusCode::OK, Json(json!({ "revokedCount": revoked }))).into_response(),
    ))
}

async fn handle_revoke_session(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    Path(session_id): Path<String>,
) -> Result<Response, AuthError> {
    let (user, current) = authenticate_session(&state, &headers).await?;
    if !is_hyphenated_uuid(&session_id) {
        return Err(AuthError::BadData(
            "The session ID is not valid.".to_string(),
        ));
    }
    let revoked = state
        .store
        .revoke_session(&session_id, Some(&user.id))
        .await?;
    if !revoked {
        return Err(AuthError::NotFound("Session not found.".to_string()));
    }
    let is_current_session = session_id.eq_ignore_ascii_case(&current.id);
    Ok(never_cached(
        (
            StatusCode::OK,
            Json(json!({ "revoked": true, "isCurrentSession": is_current_session })),
        )
            .into_response(),
    ))
}

// ============================================================================
// 3. Google & Microsoft Sign-In (`/google/*`, `/microsoft/*`)
// ============================================================================

async fn handle_google_sign_in(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let is_mobile = query.get("mobile").map(String::as_str) == Some("true");
    let Some(cfg) = state.config.google_sign_in.as_ref() else {
        return Ok(provider_not_offered(&GOOGLE, is_mobile));
    };
    if let Some(refusal) = provider_sso_refusal(&state, &GOOGLE, is_mobile).await {
        return Ok(refusal);
    }
    let mobile_flow_id = match start_provider_mobile_flow(&state, &query, is_mobile).await {
        Ok(flow_id) => flow_id,
        Err(redirect) => return Ok(redirect),
    };
    let params = OidcAuthParameters::generate();
    let is_again = is_sign_in_again_requested(&query) && !is_mobile;
    let auth_url = GoogleSignIn::build_authorization_url(cfg, &params, is_again)?;
    let state_cookie = build_provider_state_cookie(
        &state,
        &GOOGLE,
        &params,
        meta.cookie_protocol,
        is_mobile,
        mobile_flow_id,
        is_again.then(|| Utc::now().timestamp_millis()),
    )?;
    redirect_with_cookies(&auth_url, &[state_cookie])
}

async fn handle_google_callback(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let client = state
        .config
        .google_sign_in
        .as_ref()
        .map(|cfg| ProviderClient {
            client_id: &cfg.client_id,
            client_secret: &cfg.client_secret,
            redirect_uri: &cfg.redirect_uri,
        });
    provider_callback(&state, &headers, &meta, &query, &GOOGLE, client).await
}

async fn handle_microsoft_sign_in(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let is_mobile = query.get("mobile").map(String::as_str) == Some("true");
    let Some(cfg) = state.config.microsoft_sign_in.as_ref() else {
        return Ok(provider_not_offered(&MICROSOFT, is_mobile));
    };
    if let Some(refusal) = provider_sso_refusal(&state, &MICROSOFT, is_mobile).await {
        return Ok(refusal);
    }
    let mobile_flow_id = match start_provider_mobile_flow(&state, &query, is_mobile).await {
        Ok(flow_id) => flow_id,
        Err(redirect) => return Ok(redirect),
    };
    let params = OidcAuthParameters::generate();
    let is_again = is_sign_in_again_requested(&query) && !is_mobile;
    let auth_url = MicrosoftSignIn::build_authorization_url(cfg, &params, is_again)?;
    let state_cookie = build_provider_state_cookie(
        &state,
        &MICROSOFT,
        &params,
        meta.cookie_protocol,
        is_mobile,
        mobile_flow_id,
        is_again.then(|| Utc::now().timestamp_millis()),
    )?;
    redirect_with_cookies(&auth_url, &[state_cookie])
}

/// Starts a mobile PKCE hand-off flow for Google or Microsoft sign-in when
/// `is_mobile` is true (`ProviderSignIn.ts` lines 420-439). Returns
/// `Err(deep_link_redirect)` if the PKCE parameters are invalid or the
/// challenge store cannot accept the flow.
async fn start_provider_mobile_flow(
    state: &IdentityAppState,
    query: &HashMap<String, String>,
    is_mobile: bool,
) -> Result<Option<String>, Response> {
    if !is_mobile {
        return Ok(None);
    }
    let started = async {
        let Some(hand_off) = MobileSsoHandOff::read_request(query)? else {
            return Ok(None);
        };
        let flow_id = MobileSsoHandOff::start_flow(state.challenges.as_ref(), &hand_off).await?;
        Ok::<Option<String>, AuthError>(Some(flow_id))
    }
    .await;
    match started {
        Ok(flow_id) => Ok(flow_id),
        Err(error) => {
            let desc = error.to_string();
            let desc = if desc.is_empty() {
                MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE
            } else {
                desc.as_str()
            };
            let url =
                MobileSsoHandOff::build_error_url(MOBILE_SSO_HAND_OFF_FAILED_ERROR, Some(desc));
            Err(found(&url).unwrap_or_else(IntoResponse::into_response))
        }
    }
}

async fn handle_microsoft_callback(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let client = state
        .config
        .microsoft_sign_in
        .as_ref()
        .map(|cfg| ProviderClient {
            client_id: &cfg.client_id,
            client_secret: &cfg.client_secret,
            redirect_uri: &cfg.redirect_uri,
        });
    provider_callback(&state, &headers, &meta, &query, &MICROSOFT, client).await
}

/// How this server signs in with a provider: its client, as configured.
struct ProviderClient<'a> {
    client_id: &'a str,
    client_secret: &'a str,
    redirect_uri: &'a str,
}

/// Renders an error/status message as Node's `ProviderSignIn.ts` `renderMessage`:
/// redirects back to `oneuptime://sso-callback?error=...&errorDescription=...`
/// for mobile sign-ins, or renders the HTML message page for browser sign-ins.
fn provider_message(title: &str, message: &str, is_mobile: bool) -> Response {
    if is_mobile {
        let url = MobileSsoHandOff::build_error_url(title, Some(message));
        return found(&url).unwrap_or_else(IntoResponse::into_response);
    }
    message_page::response(title, message)
}

/// Node's `renderNotOffered`: the page (or mobile deep link) for a provider
/// this server has no app for.
fn provider_not_offered(provider: &SocialProvider, is_mobile: bool) -> Response {
    let name = provider.name;
    provider_message(
        &format!("Sign in with {name} is not available."),
        &format!("This OneUptime server does not offer Sign in with {name}. Please sign in with your email and password."),
        is_mobile,
    )
}

/// Node's `refuseWhileSsoIsRequired`: a provider's sign-in is not single
/// sign-on, so while the server requires SSO it signs nobody in, nor when
/// that cannot be read. The page (or mobile deep link) to answer, or none to go on.
async fn provider_sso_refusal(
    state: &IdentityAppState,
    provider: &SocialProvider,
    is_mobile: bool,
) -> Option<Response> {
    let name = provider.name;
    match state.store.get_global_settings().await {
        Ok(settings) if !settings.is_sso_required => None,
        Ok(_) => Some(provider_message(
            "Sign in with SSO instead.",
            SSO_REQUIRED_SIGN_IN_MESSAGE,
            is_mobile,
        )),
        Err(error) => {
            tracing::error!(%error, provider = name, "Whether SSO is required could not be read.");
            Some(provider_message(
                &format!("We could not sign you in with {name}."),
                "Something went wrong. Please try again in a moment.",
                is_mobile,
            ))
        }
    }
}

/// Decodes the signed provider state cookie without checking `query["state"]`
/// yet, so `isMobile` and `mobileFlowId` are recovered before any refusal runs
/// (`ProviderSignIn.ts` lines 480-496).
fn decode_provider_state_cookie(
    state: &IdentityAppState,
    headers: &HeaderMap,
    provider: &SocialProvider,
) -> Option<OidcStateCookiePayload> {
    let cookies = request_cookies(headers);
    let raw = cookies.get(&provider.state_cookie_name())?;
    verify_oidc_state_cookie(&state.config.token_signing_key, raw, None).ok()
}

/// Where Google or Microsoft sends a sign-in back (`ProviderSignIn`'s
/// callback). Whatever stops it is shown on Node's message page (or routed
/// back to the mobile app via `oneuptime://sso-callback` when `isMobile`).
/// Once the server offers the provider, every answer takes the sign-in's state
/// cookie and the sign-up's attribution cookie away.
async fn provider_callback(
    state: &IdentityAppState,
    headers: &HeaderMap,
    meta: &RequestMeta,
    query: &HashMap<String, String>,
    provider: &SocialProvider,
    client: Option<ProviderClient<'_>>,
) -> Response {
    let decoded_state = decode_provider_state_cookie(state, headers, provider);
    let is_mobile = decoded_state.as_ref().is_some_and(|s| s.is_mobile);
    let Some(client) = client else {
        return provider_not_offered(provider, is_mobile);
    };
    let cookies = request_cookies(headers);
    let attribution = SignUpAttribution::from_sign_in_cookie(
        cookies
            .get(SIGN_IN_ATTRIBUTION_COOKIE_NAME)
            .map(String::as_str),
    );
    let answer = provider_callback_answer(
        state,
        headers,
        meta,
        query,
        provider,
        &client,
        decoded_state,
        attribution,
    );
    let protocol = meta.cookie_protocol;
    let spent = [
        BuiltCookie::removal(
            provider.state_cookie_name(),
            provider.state_cookie_path(),
            protocol,
            false,
        ),
        BuiltCookie::removal(
            SIGN_IN_ATTRIBUTION_COOKIE_NAME,
            SIGN_IN_ATTRIBUTION_COOKIE_PATH,
            protocol,
            false,
        ),
    ];
    attach_cookies(answer.await, &spent)
}

/// The callback's answer for a provider this server offers, in Node's
/// order: SSO, a sign-in the visitor cancelled, one whose state is not
/// this browser's, the provider's answer, then the account. What went
/// wrong with the provider is logged; the visitor is told the provider's
/// own words for what they can act on, and "please try again" otherwise.
#[allow(clippy::too_many_arguments)]
async fn provider_callback_answer(
    state: &IdentityAppState,
    headers: &HeaderMap,
    meta: &RequestMeta,
    query: &HashMap<String, String>,
    provider: &SocialProvider,
    client: &ProviderClient<'_>,
    decoded_state: Option<OidcStateCookiePayload>,
    attribution: Option<SignUpAttribution>,
) -> Response {
    let name = provider.name;
    let is_mobile = decoded_state.as_ref().is_some_and(|s| s.is_mobile);
    let mobile_flow_id = decoded_state
        .as_ref()
        .and_then(|s| s.mobile_flow_id.clone())
        .filter(|id| !id.is_empty());

    // Turned on while this sign-in was at the provider: it finishes nowhere.
    if let Some(refusal) = provider_sso_refusal(state, provider, is_mobile).await {
        return refusal;
    }
    if query.contains_key("error") {
        return provider_message(
            "Sign in was cancelled.",
            &format!("{name} did not sign you in. Please try again, or sign in with your email and password."),
            is_mobile,
        );
    }
    let stored = decoded_state.filter(|s| {
        query
            .get("state")
            .is_some_and(|sent| bool::from(s.state.as_bytes().ct_eq(sent.as_bytes())))
    });
    let Some((stored, code)) = stored.zip(query.get("code")) else {
        return provider_message(
            "Your sign-in expired.",
            &format!("Please start signing in with {name} again."),
            is_mobile,
        );
    };
    let identity = async {
        let claims =
            exchange_provider_code_for_claims(state, provider, client, code, &stored).await?;
        let auth_time = read_auth_time(&claims);
        let (email, person) = (provider.read_identity)(&claims, &stored.nonce)?;
        Ok::<(String, Option<String>, Option<DateTime<Utc>>), AuthError>((email, person, auth_time))
    }
    .await;
    let (email, person, auth_time) = match identity {
        Ok(identity) => identity,
        Err(error) => {
            tracing::error!(%error, provider = name, "A provider sign-in failed.");
            // `GoogleSignInError.userMessage`, and its default.
            let shown = error.to_string();
            let message = if PROVIDER_SIGN_IN_USER_MESSAGES.contains(&shown.as_str()) {
                shown
            } else {
                format!("We could not sign you in with {name}. Please try again, or sign in with your email and password.")
            };
            return provider_message(
                &format!("We could not sign you in with {name}."),
                &message,
                is_mobile,
            );
        }
    };
    let now = Utc::now();
    let sign_in_again = read_state_requested_at(stored.sign_in_again_requested_at, now)
        .map(|requested_at| judge_sign_in_again(requested_at, auth_time, now));
    finish_social_provider_sign_in(
        state,
        provider,
        &email,
        person.as_deref(),
        headers,
        meta,
        attribution.as_ref(),
        is_mobile,
        mobile_flow_id.as_deref(),
        sign_in_again,
    )
    .await
    .unwrap_or_else(|error| {
        tracing::error!(%error, provider = name, "A provider sign-in failed.");
        provider_message(
            &format!("We could not sign you in with {name}."),
            "Something went wrong. Please try again, or sign in with your email and password.",
            is_mobile,
        )
    })
}

/// What Google and Microsoft sign-ins tell a visitor about their own
/// account, rather than "please try again" (`GoogleSignInError` and
/// `MicrosoftSignInError`'s `userMessage`s).
const PROVIDER_SIGN_IN_USER_MESSAGES: [&str; 5] = [
    "Your Google account did not share an email address with OneUptime. Please sign in with your email and password.",
    "Google has not verified your Google account's email address, so OneUptime cannot sign you in with it. Please sign in with your email and password.",
    "Your Google account uses an email address from another provider, which Google cannot confirm is still yours, so OneUptime cannot sign you in with it. Please sign in with your email and password.",
    "Your Microsoft account did not share an email address with OneUptime. Please sign in with your email and password.",
    "Your organization's Microsoft account does not confirm this email address, so OneUptime cannot sign you in with it. Please sign in with your email and password.",
];

fn build_provider_state_cookie(
    state: &IdentityAppState,
    provider: &SocialProvider,
    params: &OidcAuthParameters,
    protocol: HttpProtocol,
    is_mobile: bool,
    mobile_flow_id: Option<String>,
    sign_in_again_requested_at: Option<i64>,
) -> Result<BuiltCookie, AuthError> {
    let payload = OidcStateCookiePayload {
        state: params.state.clone(),
        nonce: params.nonce.clone(),
        code_verifier: params.code_verifier.clone(),
        is_mobile,
        mobile_flow_id,
        sign_in_again_requested_at,
    };
    let key = &state.config.token_signing_key;
    let claims = crate::crypto_tokens::to_claim_map(&payload)?;
    let signed = JsonWebToken::sign_json_payload(key, claims, OIDC_STATE_COOKIE_TTL_SECONDS, None)?;
    Ok(
        BuiltCookie::new(provider.state_cookie_name(), signed, protocol)
            .http_only(true)
            .path(provider.state_cookie_path())
            .max_age(OIDC_STATE_COOKIE_TTL_SECONDS),
    )
}

/// Where Continue with Google or Sign in with Microsoft trades its code,
/// and whose ID tokens it takes.
struct SocialProvider {
    /// The provider's name, as its pages give it.
    name: &'static str,
    /// Its part of every address and of its state cookie's name, and what
    /// the Dashboard's mark of a sign-up with it names it
    /// (`SignedUpWithGoogle`, `SignedUpWithMicrosoft`).
    path: &'static str,
    token_url: &'static str,
    jwks_url: &'static str,
    /// The issuers its ID tokens name; none for Microsoft, whose every
    /// tenant is its own (`MicrosoftSignIn::read_identity` checks it).
    issuers: &'static [&'static str],
    /// The address and name a verified ID token of its signs in, read by
    /// its own rules, for the sign-in whose nonce is given.
    read_identity: ReadProviderIdentity,
}

type ReadProviderIdentity =
    fn(&serde_json::Map<String, Value>, &str) -> Result<(String, Option<String>), AuthError>;

impl SocialProvider {
    /// The cookie that holds a sign-in's state while the visitor is at the
    /// provider.
    fn state_cookie_name(&self) -> String {
        format!("oneuptime-{}-sign-in", self.path)
    }

    /// Where that cookie is sent: the provider's own routes.
    fn state_cookie_path(&self) -> String {
        format!("/identity/{}", self.path)
    }
}

const GOOGLE: SocialProvider = SocialProvider {
    name: "Google",
    path: "google",
    token_url: "https://oauth2.googleapis.com/token",
    jwks_url: "https://www.googleapis.com/oauth2/v3/certs",
    issuers: crate::oidc::GOOGLE_ISSUERS,
    read_identity: |claims, nonce| {
        GoogleSignIn::read_identity(claims, nonce).map(|identity| (identity.email, identity.name))
    },
};

const MICROSOFT: SocialProvider = SocialProvider {
    name: "Microsoft",
    path: "microsoft",
    token_url: "https://login.microsoftonline.com/common/oauth2/v2.0/token",
    jwks_url: "https://login.microsoftonline.com/common/discovery/v2.0/keys",
    issuers: &[],
    read_identity: |claims, nonce| {
        MicrosoftSignIn::read_identity(claims, nonce)
            .map(|identity| (identity.email, identity.name))
    },
};

/// The verified claims of the ID token `provider` trades `code` for, for
/// the sign-in `stored` holds the state of. The token is read as Node's
/// `RemoteJwtVerifier` reads it: signed with RS256, by the key it names
/// ([`crate::oidc::provider_signing_keys`]).
async fn exchange_provider_code_for_claims(
    state: &IdentityAppState,
    provider: &SocialProvider,
    client: &ProviderClient<'_>,
    code: &str,
    stored: &OidcStateCookiePayload,
) -> Result<serde_json::Map<String, Value>, AuthError> {
    let SocialProvider {
        token_url,
        jwks_url,
        ..
    } = provider;
    let body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id", client.client_id)
        .append_pair("client_secret", client.client_secret)
        .append_pair("grant_type", "authorization_code")
        .append_pair("code", code)
        .append_pair("redirect_uri", client.redirect_uri)
        .append_pair("code_verifier", &stored.code_verifier)
        .finish();
    let mut hdrs = HeaderMap::new();
    hdrs.insert(
        http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-www-form-urlencoded"),
    );
    let tok_resp = state
        .oidc_fetcher
        .fetch(
            http::Method::POST,
            token_url,
            hdrs,
            Some(bytes::Bytes::from(body)),
        )
        .await?;
    let tok_json: Value = serde_json::from_slice(&tok_resp.body)
        .map_err(|_| AuthError::BadData("Invalid token endpoint response.".to_string()))?;
    let id_token = tok_json["id_token"]
        .as_str()
        .ok_or_else(|| AuthError::BadData("Missing id_token.".to_string()))?;
    let jwks_resp = state
        .oidc_fetcher
        .fetch(http::Method::GET, jwks_url, HeaderMap::new(), None)
        .await?;
    let jwks: crate::oidc::JwkSet = serde_json::from_slice(&jwks_resp.body)
        .map_err(|_| AuthError::BadData("Invalid JWKS response.".to_string()))?;
    let name = provider.name;
    let keys = crate::oidc::provider_signing_keys(id_token, &jwks).map_err(|refusal| {
        AuthError::BadData(format!("The {name} ID token is not valid: {refusal}"))
    })?;
    crate::oidc::verify_asymmetric_id_token(
        id_token,
        &keys,
        &crate::oidc::IdTokenValidation {
            allowed_algs: &["RS256".to_string()],
            expected_issuers: provider.issuers,
            expected_audience: client.client_id,
            expected_nonce: Some(&stored.nonce),
            clock_tolerance_seconds: crate::oidc::ID_TOKEN_CLOCK_TOLERANCE_SECONDS,
            now: None,
        },
    )
}

#[allow(clippy::too_many_arguments)]
async fn finish_social_provider_sign_in(
    state: &IdentityAppState,
    provider: &SocialProvider,
    email: &str,
    name: Option<&str>,
    headers: &HeaderMap,
    meta: &RequestMeta,
    attribution: Option<&SignUpAttribution>,
    is_mobile: bool,
    mobile_flow_id: Option<&str>,
    sign_in_again: Option<SessionSignInAgain>,
) -> Result<Response, AuthError> {
    let provider_name = provider.name;
    let settings = state.store.get_global_settings().await?;
    let existing = state.store.find_user_by_email(email).await?;
    // `mayProviderSignInCreateAccount`: never the server's first account.
    let awaiting_first =
        !state.config.is_billing_enabled && state.store.is_awaiting_first_account().await?;

    let decision = evaluate_provider_sign_in_gate(
        provider_name,
        ProviderSignInAccountCheck {
            is_sso_required: settings.is_sso_required,
            awaiting_first_account: awaiting_first,
            disable_signup: settings.disable_signup,
        },
        existing.as_ref().map(|u| ExistingProviderUser {
            is_blocked: u.is_blocked,
            enable_two_factor_auth: u.enable_two_factor_auth,
            is_master_admin: u.is_master_admin,
            is_email_verified: u.is_email_verified,
        }),
    );

    if let ProviderSignInDecision::Refuse { title, message } = decision {
        // The gate's "Email not verified.": that account is sent its link
        // again, as Node's findOrCreateUser sends it.
        let is_unverified = |u: &UserRecord| {
            !u.is_blocked && !u.enable_two_factor_auth && !u.is_master_admin && !u.is_email_verified
        };
        if let Some(unverified) = existing.filter(is_unverified) {
            send_verification_email(state, &unverified).await?;
        }
        return Ok(provider_message(&title, &message, is_mobile));
    }
    // Past the gate, an address with an account signs in as it
    // (SignInExisting) and one with none gets one (CreateAndSignIn).
    let is_new_account = existing.is_none();
    // OneUptime Cloud makes no account at a disposable email service
    // (`DisposableEmailDomain`), and no server makes one at a domain its
    // master admin blocked (`email_domain_blocklist`): a Google or Microsoft
    // account can be made for any address, a disposable one too.
    let account_refusal = is_new_account
        .then(|| {
            email_domain_blocklist::account_refusal(
                email,
                state.config.is_billing_enabled,
                settings.blocked_email_domains.as_deref(),
            )
        })
        .flatten();
    if let Some(refusal) = account_refusal {
        return Ok(provider_message(
            DISPOSABLE_EMAIL_SIGN_IN_TITLE,
            refusal,
            is_mobile,
        ));
    }
    let user = match existing {
        Some(existing) => existing,
        None => create_sso_or_provider_user(state, email, name, attribution).await?,
    };

    let sign_in_method = if provider.path == "google" {
        SignInMethod::Google
    } else {
        SignInMethod::Microsoft
    };
    let sign_in = SessionSignIn {
        method: sign_in_method,
        second_factor: None,
        sso_provider_name: None,
        sso_provider_id: None,
        sso_project_id: None,
        sign_in_again,
    };
    let device = extract_device_info(headers, None);
    let (session, access_token, cookies) =
        issue_user_session(state, &user, true, headers, meta, device, Some(sign_in)).await?;

    if is_mobile {
        return respond_to_mobile_sso_success(
            state,
            mobile_flow_id,
            MobileSsoSignIn {
                access_token,
                refresh_token: session.refresh_token,
                refresh_token_expires_at: session
                    .refresh_token_expires_at
                    .to_rfc3339_opts(SecondsFormat::Millis, true),
                user_id: user.id,
                email: user.email,
                name: user.name,
                is_master_admin: user.is_master_admin,
                global_sso_token: None,
                sso_token: None,
                project_id: None,
            },
        )
        .await;
    }

    // A sign-up, which the Dashboard reports (`SignedUpWithQueryParam`).
    let to = if is_new_account {
        format!("/dashboard?signed_up_with={}", provider.path)
    } else {
        "/dashboard".to_string()
    };
    redirect_with_cookies(&to, &cookies)
}

// ============================================================================
// A sign-in a marketplace vouches for (Sign in from Vercel)
// ============================================================================

/// The account a sign-in a cloud marketplace vouches for signs in as (`VercelSignIn`'s
/// `findOrCreateUser`), or why there is none. Printing it prints no secret of the account's.
#[derive(Clone, Debug)]
pub enum MarketplaceAccount {
    /// The account at the address the marketplace verified, or a new one there.
    Found(Box<UserRecord>),
    /// No account to sign in: the page's title and words, which say why.
    Refused {
        /// The page's title.
        title: String,
        /// What it says.
        message: String,
    },
}

impl MarketplaceAccount {
    fn refused(title: &str, message: impl Into<String>) -> Self {
        Self::Refused {
            title: title.to_string(),
            message: message.into(),
        }
    }
}

/// What a sign-in a cloud marketplace vouches for asks of the identity routes (the Enterprise
/// Edition's Sign in from Vercel, Node's `ee/Server/CloudMarketplace/API/VercelSignIn.ts`): the
/// server's sign-in rule, the account at a verified address - a new one where sign-up is open -
/// and a session. The marketplace's own checks (its token, the person's place in its team) are
/// the caller's.
impl IdentityAppState {
    /// Whether the whole server requires single sign-on (`SsoRequiredSignIn.isSsoRequired`): a
    /// marketplace's sign-in is not single sign-on, and signs nobody in then.
    pub async fn is_sso_required(&self) -> Result<bool, AuthError> {
        Ok(self.store.get_global_settings().await?.is_sso_required)
    }

    /// The account at `email`, an address the marketplace verified (`findOrCreateUser`): one
    /// that is blocked is refused; one whose own address was never verified is sent a
    /// verification link first, as with every other sign-in, as it may have been registered by
    /// someone other than the address's owner - `then` says what to do once it is verified;
    /// with none, a new account (its address verified, a random password) where sign-up is open
    /// and the address's domain is not refused for an account.
    pub async fn marketplace_account(
        &self,
        email: &str,
        name: Option<&str>,
        then: &str,
    ) -> Result<MarketplaceAccount, AuthError> {
        if let Some(existing) = self.store.find_user_by_email(email).await? {
            if existing.is_blocked {
                return Ok(MarketplaceAccount::refused(
                    "Account blocked.",
                    USER_BLOCKED_MESSAGE,
                ));
            }
            if !existing.is_email_verified {
                send_verification_email(self, &existing).await?;
                return Ok(MarketplaceAccount::refused(
                    "Email not verified.",
                    format!("Email is not verified. We have sent you an email with the verification link. Please do not forget to check spam. {then}"),
                ));
            }
            return Ok(MarketplaceAccount::Found(Box::new(existing)));
        }
        let settings = self.store.get_global_settings().await?;
        if settings.disable_signup {
            return Ok(MarketplaceAccount::refused(
                "Sign up is disabled.",
                "Sign up is disabled on this OneUptime server. Please contact your server admin.",
            ));
        }
        if let Some(refusal) = email_domain_blocklist::account_refusal(
            email,
            self.config.is_billing_enabled,
            settings.blocked_email_domains.as_deref(),
        ) {
            return Ok(MarketplaceAccount::refused(
                DISPOSABLE_EMAIL_SIGN_IN_TITLE,
                refusal,
            ));
        }
        Ok(MarketplaceAccount::Found(Box::new(
            create_sso_or_provider_user(self, email, name, None).await?,
        )))
    }

    /// Whether `user` signs in with its password - and its second factor where it has one -
    /// rather than from a marketplace (`user.enableTwoFactorAuth || user.isMasterAdmin`): an
    /// account with two-factor authentication, or the server's master-admin requirement, and a
    /// master admin's.
    pub async fn signs_in_with_password(&self, user: &UserRecord) -> Result<bool, AuthError> {
        Ok(user.is_master_admin || requires_two_factor(self, user).await?)
    }

    /// A session for `user`, signed in by `method`, from the request whose `headers`, `uri`
    /// and `peer` are given (`UserSessionService.createSession`, `CookieUtil.setUserCookie`):
    /// the redirect to `to` that sets its cookies.
    pub async fn sign_in_and_redirect(
        &self,
        user: &UserRecord,
        method: SignInMethod,
        headers: &HeaderMap,
        uri: &Uri,
        peer: Option<SocketAddr>,
        to: &str,
    ) -> Result<Response, AuthError> {
        let peer = peer.map(|address| address.ip());
        let hops = self.attempt_limits.trusted_proxy_hops();
        let client_ip = self.attempt_limits.resolve_client_ip(headers, peer);
        let meta = RequestMeta {
            cookie_protocol: request_cookie_protocol(&self.config, headers, Some(uri), hops),
            origin: RequestOrigin::from_headers(
                headers,
                client_ip.clone(),
                &self.trusted_geo_headers,
            ),
            client_ip,
        };
        let device = extract_device_info(headers, None);
        let sign_in = SessionSignIn::simple(method);
        let (_, _, cookies) =
            issue_user_session(self, user, true, headers, &meta, device, Some(sign_in)).await?;
        redirect_with_cookies(to, &cookies)
    }
}

/// Finishes a mobile sign-in by redirecting to the app's custom-scheme deep link
/// (`respondToMobileSsoSuccess` in `MobileSso.ts`):
/// - With a `flow_id`: consumes the flow and issues a one-time PKCE code redirect
///   (or an error deep link if the flow expired or the challenge store failed).
/// - Without a `flow_id` (legacy `?mobile=true`): redirects with session tokens.
async fn respond_to_mobile_sso_success(
    state: &IdentityAppState,
    flow_id: Option<&str>,
    sign_in: MobileSsoSignIn,
) -> Result<Response, AuthError> {
    let Some(fid) = flow_id.filter(|id| !id.is_empty()) else {
        return found(&MobileSsoHandOff::build_legacy_success_url(&sign_in));
    };
    let callback_url = match MobileSsoHandOff::take_flow(state.challenges.as_ref(), fid).await {
        Ok(Some(req)) => {
            match MobileSsoHandOff::create_authorization_code(
                state.challenges.as_ref(),
                &req,
                &sign_in,
            )
            .await
            {
                Ok((_code, url)) => url,
                Err(error) => {
                    let desc = error.to_string();
                    let desc = if desc.is_empty() {
                        MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE
                    } else {
                        desc.as_str()
                    };
                    MobileSsoHandOff::build_error_url(MOBILE_SSO_HAND_OFF_FAILED_ERROR, Some(desc))
                }
            }
        }
        Ok(None) => MobileSsoHandOff::build_error_url(
            MOBILE_SSO_HAND_OFF_EXPIRED_ERROR,
            Some(MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE),
        ),
        Err(error) => {
            let desc = error.to_string();
            let desc = if desc.is_empty() {
                MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE
            } else {
                desc.as_str()
            };
            MobileSsoHandOff::build_error_url(MOBILE_SSO_HAND_OFF_FAILED_ERROR, Some(desc))
        }
    };
    found(&callback_url)
}

// ============================================================================
// 4. SAML Signing Cert, Project SSO Confirmation & All 5 SAML Scopes
// ============================================================================

async fn handle_saml_signing_certificate(
    State(state): State<Arc<IdentityAppState>>,
) -> Result<Response, AuthError> {
    let key = state.saml_signing_key().await?.ok_or_else(|| {
        AuthError::NotFound("SAML signing certificate is not configured.".to_string())
    })?;
    Ok((
        StatusCode::OK,
        [(http::header::CONTENT_TYPE, "application/x-pem-file")],
        key.certificate_pem.clone(),
    )
        .into_response())
}

/// A text parameter as Node's `readString` reads it: `""` unless it is text.
fn text_of<'a>(source: &'a Value, key: &str) -> &'a str {
    source.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// `GET /sso-sign-in-confirmation/{kind}/{projectId}/{providerId}`: the page
/// a confirmation link opens, asking to confirm, or saying why it cannot
/// (Node's `API/ProjectSsoSignInConfirmation.ts`). It spends nothing.
async fn handle_project_sso_confirmation_get(
    State(state): State<Arc<IdentityAppState>>,
    Path((kind, project_id, provider_id)): Path<(String, String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let read = |key: &str| query.get(key).map(String::as_str).unwrap_or_default();
    let key = &state.config.token_signing_key;
    let account = read(PROJECT_SSO_NEW_ACCOUNT_PARAMETER);
    let route = (kind.as_str(), project_id.as_str(), provider_id.as_str());
    let page = if !account.is_empty() {
        match read_new_account_token(key, account, &kind, &project_id, &provider_id) {
            None => invalid_link_page(),
            Some(claims) if claims.is_expired => expired_link_page(),
            Some(_) => {
                let name = project_name(&state, &project_id).await?;
                confirm_new_account_page(route, &name, account)
            }
        }
    } else {
        let (token, signature) = (read("token"), read("signature"));
        let is_signed_link = is_project_sso_kind(&kind)
            && is_hyphenated_uuid(&project_id)
            && is_hyphenated_uuid(&provider_id)
            && is_hyphenated_uuid(token)
            && is_confirmation_signature_valid(
                key,
                token,
                signature,
                &kind,
                &project_id,
                &provider_id,
            );
        match is_signed_link {
            true => {
                let name = project_name(&state, &project_id).await?;
                confirm_account_page(route, &name, token, signature)
            }
            false => invalid_link_page(),
        }
    };
    Ok(confirmation_page::response(&page))
}

/// `POST /sso-sign-in-confirmation/{kind}/{projectId}/{providerId}`: confirms
/// the link the page carries - an account's signed token, spent here, or a
/// new account's claim - and answers the page it ends on.
async fn handle_project_sso_confirmation_post(
    State(state): State<Arc<IdentityAppState>>,
    Path((kind, project_id, provider_id)): Path<(String, String, String)>,
    headers: HeaderMap,
    body: bytes::Bytes,
) -> Result<Response, AuthError> {
    let body = posted_fields(&headers, &body)?;
    let account = text_of(&body, PROJECT_SSO_NEW_ACCOUNT_PARAMETER);
    let outcome = if !account.is_empty() {
        let confirm = crate::project_sso_confirmation::confirm_new_account;
        confirm(&state, account, &kind, &project_id, &provider_id).await?
    } else {
        let (token, signature) = (text_of(&body, "token"), text_of(&body, "signature"));
        let confirm = crate::project_sso_confirmation::confirm;
        confirm(&state, token, signature, &kind, &project_id, &provider_id).await?
    };
    let page = outcome_page(outcome, &kind, &project_id, &provider_id);
    Ok(confirmation_page::response(&page))
}

#[derive(Debug, Deserialize)]
struct SamlAcsForm {
    #[serde(rename = "SAMLResponse")]
    saml_response: String,
}

#[derive(Debug, Deserialize)]
struct SamlSloForm {
    #[serde(rename = "SAMLRequest", default)]
    saml_request: Option<String>,
    #[serde(rename = "SAMLResponse", default)]
    saml_response: Option<String>,
    #[serde(rename = "RelayState", default)]
    relay_state: Option<String>,
}

/// What a sign-in start answers for a provider that is not there, or is
/// off: `not_found`; or, for a Sign In Again through a provider since gone,
/// the sign-in page (`SignInAgain.sendToSignInPage`).
fn gone_provider(
    state: &IdentityAppState,
    query: &HashMap<String, String>,
    not_found: &str,
) -> Result<Response, AuthError> {
    if is_sign_in_again_requested(query) {
        return found(&format!("{}/accounts/login", state.config.server_address()));
    }
    Err(AuthError::BadData(not_found.to_string()))
}

/// What a SAML provider needs before anyone is sent to it: its Sign On URL
/// and, but for a status page's, its Issuer (`SSO.ts`, `GlobalSSO.ts`,
/// `StatusPageSSO.ts`).
fn assert_saml_provider_startable(
    provider: &SamlProviderConfig,
    needs_issuer: bool,
) -> Result<(), AuthError> {
    if provider.sign_on_url.is_empty() {
        return Err(AuthError::BadData("Sign On URL not found".to_string()));
    }
    if needs_issuer && provider.issuer_url.is_empty() {
        return Err(AuthError::BadData("Issuer not found".to_string()));
    }
    Ok(())
}

/// What an OIDC provider needs before anyone is sent to it: where its
/// discovery document is, and its client's ID and secret (`OIDC.ts`,
/// `GlobalOIDC.ts`, `StatusPageOIDC.ts`).
fn assert_oidc_provider_startable(provider: &OidcProviderConfig) -> Result<(), AuthError> {
    if provider.discovery_url.is_empty() {
        return Err(AuthError::BadData(
            "Discovery URL not configured".to_string(),
        ));
    }
    if provider.client_id.is_empty() || provider.client_secret.is_empty() {
        return Err(AuthError::BadData(
            "OIDC client credentials not configured".to_string(),
        ));
    }
    Ok(())
}

async fn start_saml_redirect(
    state: &IdentityAppState,
    provider: &SamlProviderConfig,
    sp: &SamlServiceProvider,
    query: &HashMap<String, String>,
    cookie_protocol: HttpProtocol,
) -> Result<Response, AuthError> {
    let is_mobile = query.get("mobile").map(String::as_str) == Some("true");
    let force_authn = is_sign_in_again_requested(query) && !is_mobile;
    let mut cookies = Vec::new();
    let mut relay_state = query.get("RelayState").cloned();

    if is_mobile {
        let flow_id = match start_provider_mobile_flow(state, query, true).await {
            Ok(id) => id,
            Err(resp) => return Ok(resp),
        };
        cookies.push(MobileSsoHandOff::build_intent_cookie(
            &provider.id,
            flow_id.as_deref(),
            cookie_protocol,
        ));
        relay_state = Some(match flow_id {
            Some(id) => format!("mobile:{id}"),
            None => "mobile".to_string(),
        });
    }

    let request_id = force_authn.then(|| {
        create_saml_sign_in_again_request_id(
            &state.config.token_signing_key,
            &provider.id,
            Utc::now(),
        )
    });
    let url = create_saml_request_url(
        &provider.sign_on_url,
        &sp.reply_url,
        &sp.entity_id,
        force_authn,
        request_id.as_deref(),
        relay_state.as_deref(),
        None,
    )?;
    redirect_with_cookies(&url, &cookies)
}

/// Node's discovery by email (`GET /service-provider-login?email=`): the
/// enabled SAML providers of each project that proved it owns the address's
/// domain and named it for them (`ProjectSsoDiscovery.findSamlProviders`).
async fn handle_project_saml_sp_login(
    State(state): State<Arc<IdentityAppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    discover_project_providers(&state, &query, DiscoveredProtocol::Saml).await
}

/// What a discovery by email answers. No address is refused in `message`,
/// as Node sends it; one that is not an address is thrown by Node's
/// `Email`, so it is in `error`. Each provider is listed with the columns
/// Node selects, as its entity list writes them.
async fn discover_project_providers(
    state: &IdentityAppState,
    query: &HashMap<String, String>,
    protocol: DiscoveredProtocol,
) -> Result<Response, AuthError> {
    let Some(email) = query.get("email").filter(|email| !email.is_empty()) else {
        return Err(AuthError::BadData("Email is required".to_string()));
    };
    let address = js::trim(email).to_lowercase();
    if !is_valid_email(&address) {
        let refusal = format!("Email {} is not in valid format.", refused_value(&address));
        return Ok(AuthError::BadData(refusal).into_thrown_response());
    }
    let found = match email_domain(&address) {
        Some(domain) => {
            state
                .store
                .discover_project_providers(protocol, domain)
                .await?
        }
        None => Vec::new(),
    };
    let data = found
        .into_iter()
        .map(|provider| {
            json!({
                "_id": provider.id,
                "project": { "name": provider.project_name },
                "projectId": { "_type": "ObjectID", "value": provider.project_id },
                "name": provider.name,
                "description": provider.description,
            })
        })
        .collect();
    Ok(entity_list_answer(query, data))
}

/// The domain a discovery looks an address up by (`getEmailDomain`): what
/// follows its last `@`, when that reads as a domain name.
fn email_domain(address: &str) -> Option<&str> {
    let (_, domain) = address.rsplit_once('@')?;
    is_valid_domain(domain).then_some(domain)
}

/// Whether `domain` reads as a domain name (`Domain.isValidDomain`): at
/// most 253 characters, labels of letters, digits and inner hyphens, and a
/// last label of 2 to 63 letters.
fn is_valid_domain(domain: &str) -> bool {
    let Some((labels, top)) = domain.rsplit_once('.') else {
        return false;
    };
    domain.len() <= 253
        && (2..=63).contains(&top.len())
        && top.bytes().all(|b| b.is_ascii_alphabetic())
        && labels.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

/// As much of a refused value as a refusal repeats
/// (`MAX_REFUSED_VALUE_LENGTH`).
const MAX_REFUSED_VALUE_LENGTH: usize = 80;

/// A refused value as Node's refusals repeat it (`refusedValue`): its first
/// [`MAX_REFUSED_VALUE_LENGTH`] UTF-16 units and `…`, one fewer rather than
/// half a character.
fn refused_value(text: &str) -> String {
    if js::utf16_len(text) <= MAX_REFUSED_VALUE_LENGTH {
        return text.to_string();
    }
    let mut units = 0;
    let kept: String = text
        .chars()
        .take_while(|ch| {
            units += ch.len_utf16();
            units <= MAX_REFUSED_VALUE_LENGTH
        })
        .collect();
    format!("{kept}…")
}

/// Node's list envelope (`sendJsonArrayResponse`): `count` is how many were
/// found, and `skip` and `limit` say back the query's, read as `parseInt`
/// reads them; `limit` is 10 when none is asked.
fn entity_list_answer(query: &HashMap<String, String>, data: Vec<Value>) -> Response {
    let count = data.len();
    let window = |name: &str, unasked: u32| match query.get(name).filter(|t| !t.is_empty()) {
        Some(text) => parse_int(text).map_or(Value::Null, js_number),
        None => json!(unasked),
    };
    let (skip, limit) = (window("skip", 0), window("limit", DEFAULT_LIMIT));
    let negative = |n: &Value| n.as_f64().is_some_and(|n| n < 0.0);
    if negative(&skip) || negative(&limit) {
        // `new PositiveNumber(...)` throws, and the route hands it on.
        let refusal = "positiveNumber cannot be less than 0".to_string();
        return AuthError::BadData(refusal).into_thrown_response();
    }
    Json(json!({ "data": data, "count": count, "skip": skip, "limit": limit })).into_response()
}

/// JavaScript's `parseInt(text)`: white space, a sign, `0x` for
/// hexadecimal, then as many digits as there are, the number they name
/// rounded once to the nearest double; none is `NaN` (`None`).
fn parse_int(text: &str) -> Option<f64> {
    let text = text.trim_start_matches(js::is_whitespace);
    let (sign, text) = match text.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, text.strip_prefix('+').unwrap_or(text)),
    };
    let (radix, text) = match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(rest) => (16, rest),
        None => (10, text),
    };
    let digits = text
        .split(|ch: char| !ch.is_digit(radix))
        .next()
        .unwrap_or_default();
    let value = match radix {
        16 => hexadecimal(digits)?,
        _ => digits.parse::<f64>().ok()?,
    };
    Some(sign * value)
}

/// The number hexadecimal `digits` name, rounded once to the nearest
/// double; none for no digits. Past its first 125 bits or so, a number is
/// kept as how many bits follow, and whether any is set: a bit that far
/// below where the double is rounded stands for them all.
fn hexadecimal(digits: &str) -> Option<f64> {
    let (mut kept, mut dropped_bits, mut is_inexact) = (None::<u128>, 0, false);
    for digit in digits.chars().filter_map(|ch| ch.to_digit(16)) {
        match kept.unwrap_or(0) {
            leading if leading >> 124 == 0 => kept = Some(leading << 4 | u128::from(digit)),
            _ => (dropped_bits, is_inexact) = (dropped_bits + 4, is_inexact || digit != 0),
        }
    }
    kept.map(|kept| (kept | u128::from(is_inexact)) as f64 * 2f64.powi(dropped_bits))
}

/// A number as `JSON.stringify` writes it: in the fewest digits that read
/// back as it, a whole one without a point, `-0` as `0`, and one that is
/// no finite number as `null`. Rust writes a double's digits as JavaScript
/// does, and a JSON number is read from them as from Node's.
fn js_number(value: f64) -> Value {
    let digits = format!("{}", value + 0.0);
    digits
        .parse::<serde_json::Number>()
        .map_or(Value::Null, Value::Number)
}

async fn handle_project_saml_start(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path((project_id, provider_id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let provider = state
        .store
        .find_saml_provider(&provider_id)
        .await?
        .filter(|p| p.owner_id.as_deref() == Some(project_id.as_str()) && p.is_enabled);
    let Some(provider) = provider else {
        return gone_provider(&state, &query, "SSO Config not found");
    };
    assert_saml_provider_startable(&provider, true)?;
    let sp = SamlServiceProvider::for_project_sso(
        state.config.protocol,
        &state.config.host,
        &project_id,
        &provider_id,
    );
    start_saml_redirect(&state, &provider, &sp, &query, meta.cookie_protocol).await
}

/// `GET` or `POST /idp-login/{projectId}/{projectSsoId}`: where a project's
/// SAML provider sends the person back (`SSO.ts` `loginUserWithSso`), its
/// response read from the body as Express's parsers leave it.
async fn handle_project_saml_acs(
    State(state): State<Arc<IdentityAppState>>,
    Path((project_id, provider_id)): Path<(String, String)>,
    headers: HeaderMap,
    meta: RequestMeta,
    body: bytes::Bytes,
) -> Result<Response, AuthError> {
    let fields = posted_fields(&headers, &body)?;
    let saml_response = posted_saml_response(&fields)?;
    let provider = state
        .store
        .find_saml_provider(&provider_id)
        .await?
        .filter(|p| p.owner_id.as_deref() == Some(project_id.as_str()) && p.is_enabled)
        .ok_or_else(|| AuthError::BadData("SSO Config not found".to_string()))?;
    assert_saml_provider_verifiable(&provider)?;
    let sp = SamlServiceProvider::for_project_sso(
        state.config.protocol,
        &state.config.host,
        &project_id,
        &provider_id,
    );
    let xml = decode_saml_response_b64(saml_response)?;
    let now = Utc::now();
    let verified = verify_saml_response(&xml, &provider.public_certificate_pem, &sp, now)?;
    assert_saml_issuer(&provider.issuer_url, &verified, SAML_ISSUER_MISMATCH, true)?;
    SamlAssertionOneTimeUse::claim(
        state.challenges.as_ref(),
        SamlProviderKind::ProjectSso,
        &provider_id,
        &verified,
        now,
    )
    .await?;

    let saml_sign_in = SamlSessionSignIn {
        provider_type: "ProjectSSO".to_string(),
        provider_id: provider_id.clone(),
        name_id: verified.name_id.value.clone(),
        session_index: verified.session_index.clone(),
    };
    let sign_in_again = verified
        .in_response_to
        .as_deref()
        .and_then(|id| {
            read_saml_sign_in_again_request_id(&state.config.token_signing_key, &provider_id, id)
        })
        .map(|requested_at| judge_sign_in_again(requested_at, verified.authn_instant, now));
    complete_project_sso_login(
        &state,
        &project_id,
        &provider_id,
        &provider.name,
        "saml",
        "ProjectSSO",
        &provider.default_team_ids,
        &verified.email,
        verified.name.as_deref(),
        verified.object_id.as_deref(),
        &headers,
        &meta,
        fields.get("RelayState").and_then(Value::as_str),
        None,
        Some(ProviderSignIn::Saml(saml_sign_in)),
        sign_in_again,
    )
    .await
}

/// The enabled global SAML providers a sign-in page offers
/// (`GET /global-sso/service-provider-login`).
async fn handle_global_saml_sp_login(
    State(state): State<Arc<IdentityAppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let providers = state.store.list_global_saml_providers().await?;
    let listed = providers
        .iter()
        .map(|p| (p.id.as_str(), p.name.as_str(), p.description.as_str()));
    Ok(global_provider_list(&query, listed))
}

/// Global providers as Node lists them: `_id`, name and description, by
/// ID (its default order), at most `LIMIT_PER_PROJECT` of them.
fn global_provider_list<'a>(
    query: &HashMap<String, String>,
    providers: impl Iterator<Item = (&'a str, &'a str, &'a str)>,
) -> Response {
    let mut providers: Vec<_> = providers.collect();
    providers.sort_by_key(|(id, _, _)| id.to_ascii_lowercase());
    providers.truncate(LIMIT_PER_PROJECT as usize);
    let data = providers
        .into_iter()
        .map(|(id, name, description)| json!({ "_id": id, "name": name, "description": description }))
        .collect();
    entity_list_answer(query, data)
}

async fn handle_global_saml_start(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path(provider_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let provider = state
        .store
        .find_saml_provider(&provider_id)
        .await?
        .filter(|p| p.owner_id.is_none() && p.is_enabled);
    let Some(provider) = provider else {
        return gone_provider(&state, &query, "Global SSO Config not found");
    };
    assert_saml_provider_startable(&provider, true)?;
    let sp = SamlServiceProvider::for_global_sso(
        state.config.protocol,
        &state.config.host,
        &provider_id,
    );
    start_saml_redirect(&state, &provider, &sp, &query, meta.cookie_protocol).await
}

/// `GET` or `POST /global-idp-login/{globalSsoId}`: where a server-wide
/// SAML provider sends the person back (`GlobalSSO.ts`
/// `loginUserWithGlobalSso`). A sign-in the mobile app started is sent
/// back to the app, whatever stops it before anyone is signed in.
async fn handle_global_saml_acs(
    State(state): State<Arc<IdentityAppState>>,
    Path(provider_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    meta: RequestMeta,
    body: bytes::Bytes,
) -> Result<Response, AuthError> {
    let fields = posted_fields(&headers, &body)?;
    let Ok(saml_response) = posted_saml_response(&fields) else {
        let is_mobile = is_mobile_sso_request(&query, &fields, None);
        let for_the_app = ("sso_failed", NO_SAML_RESPONSE_FOR_THE_APP);
        return refuse_sign_in(is_mobile, for_the_app, "SAMLResponse not found");
    };
    let cookies = request_cookies(&headers);
    let intent = cookies.get(&MobileSsoHandOff::intent_cookie_name(&provider_id));
    let is_mobile = is_mobile_sso_request(&query, &fields, intent.map(String::as_str));
    let provider = state
        .store
        .find_saml_provider(&provider_id)
        .await?
        .filter(|p| p.owner_id.is_none() && p.is_enabled);
    let Some(provider) = provider else {
        let for_the_app = ("provider_unavailable", PROVIDER_UNAVAILABLE_FOR_THE_APP);
        return refuse_sign_in(is_mobile, for_the_app, "Global SSO Config not found");
    };
    if provider.issuer_url.is_empty() {
        let for_the_app = ("provider_misconfigured", NO_ISSUER_URL_FOR_THE_APP);
        return refuse_sign_in(is_mobile, for_the_app, "Issuer URL not found");
    }
    if provider.public_certificate_pem.is_empty() {
        let for_the_app = ("provider_misconfigured", NO_CERTIFICATE_FOR_THE_APP);
        return refuse_sign_in(is_mobile, for_the_app, "Public Certificate not found");
    }
    let sp = SamlServiceProvider::for_global_sso(
        state.config.protocol,
        &state.config.host,
        &provider_id,
    );
    let now = Utc::now();
    let verified = decode_saml_response_b64(saml_response)
        .and_then(|xml| verify_saml_response(&xml, &provider.public_certificate_pem, &sp, now));
    let verified = match verified {
        Ok(verified) => verified,
        Err(refusal) => {
            tracing::error!(%refusal, "A global SSO response was not verified.");
            let for_the_app = ("invalid_assertion", UNVERIFIED_RESPONSE_FOR_THE_APP);
            return send_back_to_app_or(is_mobile, for_the_app, refusal);
        }
    };
    if let Err(refusal) =
        assert_saml_issuer(&provider.issuer_url, &verified, SAML_ISSUER_MISMATCH, true)
    {
        let for_the_app = ("issuer_mismatch", UNEXPECTED_ISSUER_FOR_THE_APP);
        return send_back_to_app_or(is_mobile, for_the_app, refusal);
    }
    let claimed = SamlAssertionOneTimeUse::claim(
        state.challenges.as_ref(),
        SamlProviderKind::GlobalSso,
        &provider_id,
        &verified,
        now,
    )
    .await;
    if let Err(refusal) = claimed {
        let said = refusal.to_string();
        return send_back_to_app_or(is_mobile, ("invalid_assertion", &said), refusal);
    }

    let saml_sign_in = SamlSessionSignIn {
        provider_type: "GlobalSSO".to_string(),
        provider_id: provider_id.clone(),
        name_id: verified.name_id.value.clone(),
        session_index: verified.session_index.clone(),
    };
    let sign_in_again = verified
        .in_response_to
        .as_deref()
        .and_then(|id| {
            read_saml_sign_in_again_request_id(&state.config.token_signing_key, &provider_id, id)
        })
        .map(|requested_at| judge_sign_in_again(requested_at, verified.authn_instant, now));
    complete_global_sso_login(
        &state,
        &provider_id,
        &provider.name,
        "GlobalSSO",
        provider.disable_sign_up_with_sso,
        &provider.global_attachments,
        &verified.email,
        verified.name.as_deref(),
        &headers,
        &meta,
        fields.get("RelayState").and_then(Value::as_str),
        None,
        Some(ProviderSignIn::Saml(saml_sign_in)),
        sign_in_again,
    )
    .await
}

/// What the mobile app is told when a global SAML sign-in it started stops
/// (`GlobalSSO.ts`): the identity provider sent no response...
const NO_SAML_RESPONSE_FOR_THE_APP: &str =
    "Your identity provider did not return a sign-in response. Please try again.";
/// ...the provider is gone or off...
const PROVIDER_UNAVAILABLE_FOR_THE_APP: &str =
    "This SSO provider is no longer available. Please contact your administrator.";
/// ...it has no Issuer URL...
const NO_ISSUER_URL_FOR_THE_APP: &str =
    "This SSO provider is missing its issuer URL. Please contact your administrator.";
/// ...or no certificate...
const NO_CERTIFICATE_FOR_THE_APP: &str =
    "This SSO provider is missing its certificate. Please contact your administrator.";
/// ...its response was not verified...
const UNVERIFIED_RESPONSE_FOR_THE_APP: &str =
    "We could not verify the response from your identity provider. Please try again.";
/// ...or another provider made it.
const UNEXPECTED_ISSUER_FOR_THE_APP: &str =
    "The response came from an unexpected identity provider. Please contact your administrator.";

/// The SAML response an identity provider posted (`req.body.SAMLResponse`),
/// or Node's refusal when there is none.
fn posted_saml_response(fields: &Value) -> Result<&str, AuthError> {
    Some(text_of(fields, "SAMLResponse"))
        .filter(|response| !response.is_empty())
        .ok_or_else(|| AuthError::BadData("SAMLResponse not found".to_string()))
}

/// What a project's or status page's SAML provider needs before its
/// response is read, in Node's order and words: its Issuer URL, Sign On URL
/// and certificate.
fn assert_saml_provider_verifiable(provider: &SamlProviderConfig) -> Result<(), AuthError> {
    let missing = if provider.issuer_url.is_empty() {
        "Issuer URL not found"
    } else if provider.sign_on_url.is_empty() {
        "Sign on URL not found"
    } else if provider.public_certificate_pem.is_empty() {
        "Public Certificate not found"
    } else {
        return Ok(());
    };
    Err(AuthError::BadData(missing.to_string()))
}

/// Whether a sign-in is one the mobile app started (`isMobileSsoRequest`):
/// `mobile=true` in the address, a RelayState of `mobile` or `mobile:<flow>`
/// in the body or the address, or the intent cookie its start left - `true`,
/// or a flow's ID.
fn is_mobile_sso_request(
    query: &HashMap<String, String>,
    fields: &Value,
    intent: Option<&str>,
) -> bool {
    let is_mobile_relay_state = |relay_state: Option<&str>| {
        relay_state.is_some_and(|state| state == "mobile" || state.starts_with("mobile:"))
    };
    query.get("mobile").is_some_and(|mobile| mobile == "true")
        || is_mobile_relay_state(fields.get("RelayState").and_then(Value::as_str))
        || is_mobile_relay_state(query.get("RelayState").map(String::as_str))
        || intent.is_some_and(|intent| intent == "true" || is_valid_b64url_32(intent))
}

/// A sign-in refused with `refusal`: for one the mobile app started, on the
/// app's deep link with `for_the_app`'s error and words
/// (`respondToMobileSsoFailure`).
fn send_back_to_app_or(
    is_mobile: bool,
    for_the_app: (&str, &str),
    refusal: AuthError,
) -> Result<Response, AuthError> {
    if is_mobile {
        let (error, description) = for_the_app;
        return found(&MobileSsoHandOff::build_error_url(error, Some(description)));
    }
    Err(refusal)
}

/// `send_back_to_app_or`, refusing with `refusal`'s words.
fn refuse_sign_in(
    is_mobile: bool,
    for_the_app: (&str, &str),
    refusal: &str,
) -> Result<Response, AuthError> {
    send_back_to_app_or(
        is_mobile,
        for_the_app,
        AuthError::BadData(refusal.to_string()),
    )
}

async fn handle_project_saml_slo_get(
    State(state): State<Arc<IdentityAppState>>,
    Path((project_id, provider_id)): Path<(String, String)>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let sp = SamlServiceProvider::for_project_sso(
        state.config.protocol,
        &state.config.host,
        &project_id,
        &provider_id,
    );
    handle_saml_slo_common(
        &state,
        "ProjectSSO",
        &provider_id,
        Some(&project_id),
        &sp,
        raw_query.as_deref(),
        None,
    )
    .await
}

async fn handle_project_saml_slo_post(
    State(state): State<Arc<IdentityAppState>>,
    Path((project_id, provider_id)): Path<(String, String)>,
    RawQuery(raw_query): RawQuery,
    form: Result<Form<SamlSloForm>, FormRejection>,
) -> Response {
    let sp = SamlServiceProvider::for_project_sso(
        state.config.protocol,
        &state.config.host,
        &project_id,
        &provider_id,
    );
    handle_saml_slo_common(
        &state,
        "ProjectSSO",
        &provider_id,
        Some(&project_id),
        &sp,
        raw_query.as_deref(),
        posted_sign_out_message(form),
    )
    .await
}

async fn handle_global_saml_slo_get(
    State(state): State<Arc<IdentityAppState>>,
    Path(provider_id): Path<String>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let sp = SamlServiceProvider::for_global_sso(
        state.config.protocol,
        &state.config.host,
        &provider_id,
    );
    handle_saml_slo_common(
        &state,
        "GlobalSSO",
        &provider_id,
        None,
        &sp,
        raw_query.as_deref(),
        None,
    )
    .await
}

async fn handle_global_saml_slo_post(
    State(state): State<Arc<IdentityAppState>>,
    Path(provider_id): Path<String>,
    RawQuery(raw_query): RawQuery,
    form: Result<Form<SamlSloForm>, FormRejection>,
) -> Response {
    let sp = SamlServiceProvider::for_global_sso(
        state.config.protocol,
        &state.config.host,
        &provider_id,
    );
    handle_saml_slo_common(
        &state,
        "GlobalSSO",
        &provider_id,
        None,
        &sp,
        raw_query.as_deref(),
        posted_sign_out_message(form),
    )
    .await
}

/// The posted form, when it carries a sign-out message (Node's
/// `SamlSingleLogout.readMessage`): a POST without one is read from its
/// query, as an HTTP-Redirect message is. Only a form is read: the HTTP-POST
/// binding posts one (SAML 2.0 Bindings 3.5.4). Node's JSON parser would
/// also hand `readMessage` the fields of a JSON body, which no identity
/// provider sends.
fn posted_sign_out_message(form: Result<Form<SamlSloForm>, FormRejection>) -> Option<SamlSloForm> {
    form.ok()
        .map(|Form(form)| form)
        .filter(|form| form.saml_request.is_some() || form.saml_response.is_some())
}

/// Ends the sessions of the person a provider's verified sign-out request
/// names that a browser sign-in through that provider gave, and that the
/// request names (Node's `SamlSingleLogoutEndpoint.endSessionsNamedBy`):
/// never the person's other sessions, so a provider can end no session
/// another sign-in gave.
async fn end_sessions_named_by(
    state: &IdentityAppState,
    provider_type: &str,
    provider_id: &str,
    request: &crate::saml::VerifiedLogoutRequest,
) -> Result<(), AuthError> {
    let Some(user) = state.store.find_user_by_email(&request.name_id).await? else {
        return Ok(());
    };
    let named = state
        .store
        .list_user_sessions(&user.id)
        .await?
        .into_iter()
        .filter(|session| {
            session.saml_sign_in.as_ref().is_some_and(|sign_in| {
                sign_in.is_named_by(
                    provider_type,
                    provider_id,
                    &request.name_id,
                    &request.session_indexes,
                )
            })
        });
    for session in named {
        state
            .store
            .revoke_session(&session.id, Some(&user.id))
            .await?;
    }
    Ok(())
}

/// Whether `id` is an ID in the hyphenated UUID form, any case (Node's
/// `ObjectID.isValidUUID`).
pub(crate) fn is_object_id(id: &str) -> bool {
    id.len() == 36 && Uuid::try_parse(id).is_ok()
}

/// The SAML provider a sign-out message at its Single Logout URL is for, and
/// its Sign Out URL, trimmed, as Node's
/// `IdentityProviderSignOut.findSamlProviderThatSignsOut` finds it: the path
/// names it by UUIDs, and it is on, the path's project's own (or global),
/// with "Sign Out of the Identity Provider Too" on, a Sign Out URL a browser
/// may be sent to, an Issuer and a certificate. A provider set up without
/// the switch takes no sign-out.
async fn find_saml_provider_that_signs_out(
    state: &IdentityAppState,
    provider_id: &str,
    owner_id: Option<&str>,
) -> Result<Option<(SamlProviderConfig, String)>, AuthError> {
    if !is_object_id(provider_id) || owner_id.is_some_and(|id| !is_object_id(id)) {
        return Ok(None);
    }
    Ok(state
        .store
        .find_saml_provider(provider_id)
        .await?
        .and_then(|provider| {
            let sign_out_url = provider
                .sign_out_url
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_string();
            (provider.is_enabled
                && provider.owner_id.as_deref() == owner_id
                && provider.sign_out_of_identity_provider
                && is_usable_single_logout_url(&sign_out_url)
                && !provider.issuer_url.is_empty()
                && !provider.public_certificate_pem.is_empty())
            .then_some((provider, sign_out_url))
        }))
}

/// Answers a SAML sign-out message for the provider `provider_id` of the
/// project `owner_id` (`None` for a global provider) as Node's
/// `SamlSingleLogoutEndpoint.handle` does, with its no-cache headers on
/// every answer.
async fn handle_saml_slo_common(
    state: &IdentityAppState,
    provider_type: &str,
    provider_id: &str,
    owner_id: Option<&str>,
    sp: &SamlServiceProvider,
    raw_query: Option<&str>,
    post_form: Option<SamlSloForm>,
) -> Response {
    let mut answer = take_saml_sign_out(
        state,
        provider_type,
        provider_id,
        owner_id,
        sp,
        raw_query,
        post_form,
    )
    .await
    .unwrap_or_else(IntoResponse::into_response);
    message_page::set_no_cache_headers(&mut answer);
    answer
}

/// Node's `SamlSingleLogoutEndpoint`: for a provider that does not sign
/// people out, the page that says so. A `LogoutResponse` that confirms the
/// sign-out OneUptime sent sends the browser to the sign-in page, and one
/// that does not, or a message that cannot be read, to the page that says
/// the identity provider did not confirm it. A `LogoutRequest` that is
/// verified ends the sessions it names that this provider gave, and is
/// answered at the provider's Sign Out URL with a signed `LogoutResponse`:
/// `Success`, or `Responder` when they could not be ended. One that is not
/// verified ends nothing, and is answered `Requester` when it has an ID to
/// answer to, or with the page that says it was refused. Nothing here
/// touches the browser's cookies: a sign-out names sessions, not a browser.
async fn take_saml_sign_out(
    state: &IdentityAppState,
    provider_type: &str,
    provider_id: &str,
    owner_id: Option<&str>,
    sp: &SamlServiceProvider,
    raw_query: Option<&str>,
    post_form: Option<SamlSloForm>,
) -> Result<Response, AuthError> {
    let Some((provider, idp_sign_out_url)) =
        find_saml_provider_that_signs_out(state, provider_id, owner_id).await?
    else {
        // The path's provider ID is logged only when it is one: anything
        // else in it is the sender's.
        let logged_id = if is_object_id(provider_id) {
            provider_id
        } else {
            "(not a provider ID)"
        };
        tracing::warn!(provider_type, provider_id = %logged_id, "A SAML sign-out message arrived for a provider that does not exist, is off, or does not sign people out.");
        return Ok(message_page::response(
            SAML_SIGN_OUT_NOT_SET_UP_TITLE,
            SAML_SIGN_OUT_NOT_SET_UP_MESSAGE,
        ));
    };
    let sp_key = state.saml_signing_key().await?.ok_or_else(|| {
        AuthError::ServiceUnavailable("SAML signing key not configured.".to_string())
    })?;
    let sp_key = &sp_key;
    // Project and global providers, the only ones signed out here, always
    // have a Single Logout URL.
    let slo_url = sp.single_logout_url.as_deref().unwrap_or_default();
    let now = Utc::now();
    let not_taken = |err: &AuthError| {
        tracing::warn!(provider_type, provider_id, reason = %err, "A SAML sign-out message was not taken.");
    };

    let read = match post_form {
        Some(form) => SamlSingleLogout::read_post_message(
            form.saml_request.as_deref(),
            form.saml_response.as_deref(),
            form.relay_state.as_deref(),
        ),
        None => SamlSingleLogout::read_redirect_message(raw_query.unwrap_or_default()),
    };
    let message = match read {
        Ok(message) => message,
        Err(err) => {
            not_taken(&err);
            return Ok(message_page::response(
                SAML_SIGN_OUT_NOT_CONFIRMED_TITLE,
                SAML_SIGN_OUT_NOT_CONFIRMED_MESSAGE,
            ));
        }
    };
    // Sent as built: the signature covers the query exactly as it is written.
    let answer_request = |in_response_to: &str, status_code: &str| {
        SamlSingleLogout::build_logout_response_url(
            &idp_sign_out_url,
            &sp.entity_id,
            in_response_to,
            status_code,
            SamlSingleLogout::relay_state_to_echo(message.relay_state.as_deref()),
            sp_key,
            now,
        )
        .and_then(|url| found(&url))
    };

    match SamlSingleLogout::verify_received_message(
        &message,
        provider_type,
        provider_id,
        &provider.issuer_url,
        slo_url,
        &provider.public_certificate_pem,
        sp_key,
        now,
    ) {
        Ok(Err(_confirmed)) => found(&format!(
            "{}{}/accounts",
            state.config.protocol.as_prefix(),
            state.config.host
        )),
        Ok(Ok(request)) => {
            let ended = end_sessions_named_by(state, provider_type, provider_id, &request).await;
            let status_code = match ended {
                Ok(()) => SAML_STATUS_SUCCESS,
                Err(err) => {
                    tracing::error!(provider_type, provider_id, reason = %err, "Could not end the sessions a SAML sign-out request named.");
                    SAML_STATUS_RESPONDER
                }
            };
            answer_request(&request.id, status_code)
        }
        Err(err) => {
            not_taken(&err);
            match (message.kind, SamlSingleLogout::peek_request_id(&message)) {
                (SamlLogoutMessageKind::Request, Some(id)) => {
                    answer_request(&id, SAML_STATUS_REQUESTER)
                }
                (SamlLogoutMessageKind::Request, None) => Ok(message_page::response(
                    SAML_SIGN_OUT_REQUEST_REFUSED_TITLE,
                    SAML_SIGN_OUT_REQUEST_REFUSED_MESSAGE,
                )),
                (SamlLogoutMessageKind::Response, _) => Ok(message_page::response(
                    SAML_SIGN_OUT_NOT_CONFIRMED_TITLE,
                    SAML_SIGN_OUT_NOT_CONFIRMED_MESSAGE,
                )),
            }
        }
    }
}

/// The query parameter the Dashboard's Sign In Again opens a provider's
/// sign-in with (`REAUTHENTICATE_QUERY_PARAM`).
const REAUTHENTICATE_QUERY_PARAM: &str = "reauthenticate";

/// Whether this sign-in is a Sign In Again (`SignInAgain.isRequested`): the
/// provider is asked to have the person sign in afresh.
fn is_sign_in_again_requested(query: &HashMap<String, String>) -> bool {
    query.get(REAUTHENTICATE_QUERY_PARAM).map(String::as_str) == Some("true")
}

/// Express's `res.redirect(url)`: `302 Found`, to `location` as it is.
fn found(location: &str) -> Result<Response, AuthError> {
    let location = HeaderValue::from_str(location)
        .ok()
        .ok_or(AuthError::Internal(
            "A redirect address is not a header value.".to_string(),
        ))?;
    Ok((StatusCode::FOUND, [(http::header::LOCATION, location)]).into_response())
}

async fn handle_status_page_saml_start(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path((status_page_id, provider_id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let provider = state
        .store
        .find_saml_provider(&provider_id)
        .await?
        .filter(|p| p.owner_id.as_deref() == Some(status_page_id.as_str()) && p.is_enabled)
        .ok_or_else(|| AuthError::BadData("SSO Config not found".to_string()))?;
    assert_saml_provider_startable(&provider, false)?;
    let sp = SamlServiceProvider::for_status_page_sso(
        state.config.protocol,
        &state.config.host,
        &status_page_id,
        &provider_id,
    );
    start_saml_redirect(&state, &provider, &sp, &query, meta.cookie_protocol).await
}

/// `POST /status-page-idp-login/{statusPageId}/{statusPageSsoId}`: where a
/// status page's SAML provider sends the person back (`StatusPageSSO.ts`).
/// No response is refused as the project's ACS refuses it, where Node's
/// fails on it with a 500.
async fn handle_status_page_saml_acs(
    State(state): State<Arc<IdentityAppState>>,
    Path((status_page_id, provider_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: bytes::Bytes,
) -> Result<Response, AuthError> {
    let fields = posted_fields(&headers, &body)?;
    let saml_response = posted_saml_response(&fields)?;
    let provider = state
        .store
        .find_saml_provider(&provider_id)
        .await?
        .filter(|p| p.owner_id.as_deref() == Some(status_page_id.as_str()) && p.is_enabled)
        .ok_or_else(|| AuthError::BadData("SSO Config not found".to_string()))?;
    assert_saml_provider_verifiable(&provider)?;
    let sp = SamlServiceProvider::for_status_page_sso(
        state.config.protocol,
        &state.config.host,
        &status_page_id,
        &provider_id,
    );
    finish_private_saml_acs(
        &state,
        PrivateResourceKind::StatusPage,
        SamlProviderKind::StatusPageSso,
        &status_page_id,
        &provider,
        &sp,
        saml_response,
    )
    .await
}

async fn handle_dashboard_saml_start(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path((dashboard_id, provider_id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let provider = state
        .store
        .find_saml_provider(&provider_id)
        .await?
        .filter(|p| p.owner_id.as_deref() == Some(dashboard_id.as_str()) && p.is_enabled)
        .ok_or_else(|| AuthError::NotFound("Dashboard SSO provider not found.".to_string()))?;
    let sp = SamlServiceProvider::for_dashboard_sso(
        state.config.protocol,
        &state.config.host,
        &dashboard_id,
        &provider_id,
    );
    start_saml_redirect(&state, &provider, &sp, &query, meta.cookie_protocol).await
}

async fn handle_dashboard_saml_acs(
    State(state): State<Arc<IdentityAppState>>,
    Path((dashboard_id, provider_id)): Path<(String, String)>,
    Form(form): Form<SamlAcsForm>,
) -> Result<Response, AuthError> {
    let sp = SamlServiceProvider::for_dashboard_sso(
        state.config.protocol,
        &state.config.host,
        &dashboard_id,
        &provider_id,
    );
    complete_private_saml_acs(
        &state,
        PrivateResourceKind::Dashboard,
        SamlProviderKind::DashboardSso,
        &dashboard_id,
        &provider_id,
        &sp,
        &form.saml_response,
    )
    .await
}

async fn handle_form_saml_start(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path((form_id, provider_id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let provider = state
        .store
        .find_saml_provider(&provider_id)
        .await?
        .filter(|p| p.owner_id.as_deref() == Some(form_id.as_str()) && p.is_enabled)
        .ok_or_else(|| AuthError::NotFound("Form SSO provider not found.".to_string()))?;
    let sp = SamlServiceProvider::for_form_sso(
        state.config.protocol,
        &state.config.host,
        &form_id,
        &provider_id,
    );
    start_saml_redirect(&state, &provider, &sp, &query, meta.cookie_protocol).await
}

async fn handle_form_saml_acs(
    State(state): State<Arc<IdentityAppState>>,
    Path((form_id, provider_id)): Path<(String, String)>,
    Form(form): Form<SamlAcsForm>,
) -> Result<Response, AuthError> {
    let sp = SamlServiceProvider::for_form_sso(
        state.config.protocol,
        &state.config.host,
        &form_id,
        &provider_id,
    );
    complete_private_saml_acs(
        &state,
        PrivateResourceKind::Form,
        SamlProviderKind::FormSso,
        &form_id,
        &provider_id,
        &sp,
        &form.saml_response,
    )
    .await
}

async fn complete_private_saml_acs(
    state: &IdentityAppState,
    res_kind: PrivateResourceKind,
    saml_kind: SamlProviderKind,
    resource_id: &str,
    provider_id: &str,
    sp: &SamlServiceProvider,
    saml_response_b64: &str,
) -> Result<Response, AuthError> {
    let provider = state
        .store
        .find_saml_provider(provider_id)
        .await?
        .filter(|p| p.owner_id.as_deref() == Some(resource_id) && p.is_enabled)
        .ok_or_else(|| AuthError::NotFound("SSO provider not found.".to_string()))?;
    let finish = finish_private_saml_acs;
    finish(
        state,
        res_kind,
        saml_kind,
        resource_id,
        &provider,
        sp,
        saml_response_b64,
    )
    .await
}

/// The rest of a private resource's SAML sign-in, its provider found:
/// the response verified, from the provider's own Issuer and never used
/// before, then the person signed in to `resource_id`.
async fn finish_private_saml_acs(
    state: &IdentityAppState,
    res_kind: PrivateResourceKind,
    saml_kind: SamlProviderKind,
    resource_id: &str,
    provider: &SamlProviderConfig,
    sp: &SamlServiceProvider,
    saml_response_b64: &str,
) -> Result<Response, AuthError> {
    let xml = decode_saml_response_b64(saml_response_b64)?;
    let now = Utc::now();
    let verified = verify_saml_response(&xml, &provider.public_certificate_pem, sp, now)?;
    let mismatch = match res_kind {
        PrivateResourceKind::StatusPage => SAML_ISSUER_MISMATCH,
        PrivateResourceKind::Dashboard => DASHBOARD_SAML_ISSUER_MISMATCH,
        PrivateResourceKind::Form => FORM_SAML_ISSUER_MISMATCH,
    };
    assert_saml_issuer(&provider.issuer_url, &verified, mismatch, false)?;
    SamlAssertionOneTimeUse::claim(
        state.challenges.as_ref(),
        saml_kind,
        &provider.id,
        &verified,
        now,
    )
    .await?;
    issue_private_sso_login_code_redirect(
        state,
        res_kind,
        resource_id,
        &verified.email,
        PrivateSsoBinding {
            method: PrivateSsoMethod::Saml,
            provider_id: provider.id.clone(),
        },
    )
    .await
}

/// What a project, global or status page SAML sign-in answers when the
/// assertion's Issuer is not the provider's (Node's `SSO.ts`, `GlobalSSO.ts`
/// and `StatusPageSSO.ts`).
const SAML_ISSUER_MISMATCH: &str = "Issuer URL does not match";
/// `DashboardSSO.ts`'s words for the same.
const DASHBOARD_SAML_ISSUER_MISMATCH: &str = "The identity provider that signed this response is not the one this dashboard trusts. Ask the dashboard's team to check the provider's Issuer URL.";
/// `FormSSO.ts`'s words for the same.
const FORM_SAML_ISSUER_MISMATCH: &str = "The identity provider that signed this response is not the one this form trusts. Ask the form's team to check the provider's Issuer URL.";

/// Refuses a verified assertion whose Issuer is not, character for
/// character, the provider's configured Issuer URL (Node's
/// `issuerURL.toString() !== issuerUrl`), before it is claimed or anyone is
/// looked up; the project and global routes log both, as Node does.
fn assert_saml_issuer(
    configured: &str,
    verified: &crate::saml::VerifiedSamlResponse,
    mismatch: &str,
    is_logged: bool,
) -> Result<(), AuthError> {
    let asserted = verified.issuer_url.as_str();
    if configured == asserted {
        return Ok(());
    }
    if is_logged {
        let said = format!("It should be {configured} but it is {asserted}");
        tracing::error!("Issuer URL does not match. {said}");
    }
    Err(AuthError::BadData(mismatch.to_string()))
}

fn decode_saml_response_b64(b64: &str) -> Result<String, AuthError> {
    let raw = STANDARD
        .decode(b64.trim())
        .map_err(|_| AuthError::BadData("Invalid base64 SAMLResponse.".to_string()))?;
    String::from_utf8(raw)
        .map_err(|_| AuthError::BadData("SAMLResponse is not valid UTF-8.".to_string()))
}

// ============================================================================
// 5. All 5 OIDC Scopes (Start & Callback)
// ============================================================================

async fn start_oidc_redirect(
    state: &IdentityAppState,
    scope: OidcScope,
    provider: &OidcProviderConfig,
    redirect_uri: &str,
    query: &HashMap<String, String>,
    cookie_protocol: HttpProtocol,
) -> Result<Response, AuthError> {
    // Node keeps no authorization endpoint: it reads the provider's
    // discovery document for it each time (`Issuer.discover`).
    let endpoint = if provider.authorization_endpoint.is_empty() {
        let fetcher = state.oidc_fetcher.as_ref();
        discover_oidc_provider(fetcher, &provider.discovery_url)
            .await?
            .authorization_endpoint
    } else {
        provider.authorization_endpoint.clone()
    };
    let params = OidcAuthParameters::generate();
    let is_mobile = query.get("mobile").map(String::as_str) == Some("true");
    let is_again = is_sign_in_again_requested(query) && !is_mobile;
    let mobile_flow_id = match start_provider_mobile_flow(state, query, is_mobile).await {
        Ok(id) => id,
        Err(resp) => return Ok(resp),
    };

    let payload = OidcStateCookiePayload {
        state: params.state.clone(),
        nonce: params.nonce.clone(),
        code_verifier: params.code_verifier.clone(),
        is_mobile,
        mobile_flow_id,
        sign_in_again_requested_at: is_again.then(|| Utc::now().timestamp_millis()),
    };
    let key = &state.config.token_signing_key;
    let state_cookie =
        build_oidc_state_cookie(key, scope, &provider.id, &payload, cookie_protocol, None)?;

    let auth_url = build_oidc_authorization_url(
        &endpoint,
        &provider.client_id,
        redirect_uri,
        &provider.scopes,
        &params,
        is_again,
    )?;
    redirect_with_cookies(&auth_url, &[state_cookie])
}

/// The login session an OIDC callback's browser brings - its signed state
/// cookie, read before anything else is (`OIDC.ts`) - or why there is none.
fn read_oidc_login_session(
    state: &IdentityAppState,
    scope: OidcScope,
    provider_id: &str,
    headers: &HeaderMap,
) -> Result<OidcStateCookiePayload, AuthError> {
    let cookies = request_cookies(headers);
    let cookie = cookies
        .get(&scope.state_cookie_name(provider_id))
        .ok_or_else(|| AuthError::BadData(scope.session_expired_message().to_string()))?;
    verify_oidc_state_cookie(&state.config.token_signing_key, cookie, None)
        .map_err(|_| AuthError::BadData(scope.session_invalid_message().to_string()))
}

/// `answer`, taking `cookies` away: a callback's login session is gone once
/// it is read, whatever the callback answers (`CookieUtil.removeCookie`).
fn forgetting(answer: Result<Response, AuthError>, cookies: &[BuiltCookie]) -> Response {
    attach_cookies(answer.unwrap_or_else(IntoResponse::into_response), cookies)
}

/// The cookie that takes the login session of `scope`'s `provider_id` away.
fn login_session_removal(
    scope: OidcScope,
    provider_id: &str,
    cookie_protocol: HttpProtocol,
) -> BuiltCookie {
    let name = scope.state_cookie_name(provider_id);
    BuiltCookie::removal(name, "/", cookie_protocol, false)
}

/// Whether an OIDC provider has what an exchange needs: its Discovery URL,
/// Issuer URL, client ID and client secret.
fn is_oidc_provider_complete(provider: &OidcProviderConfig) -> bool {
    [
        &provider.discovery_url,
        &provider.issuer_url,
        &provider.client_id,
        &provider.client_secret,
    ]
    .iter()
    .all(|part| !part.is_empty())
}

/// The person an OIDC callback signs in, its login session read: the
/// provider complete, the state and code the provider sent back those of
/// this sign-in, the token exchanged and from the configured issuer
/// (`OIDCUtil.exchangeCodeAndValidate`).
async fn exchange_oidc_code(
    state: &IdentityAppState,
    scope: OidcScope,
    provider: &OidcProviderConfig,
    redirect_uri: &str,
    query: &HashMap<String, String>,
    stored: &OidcStateCookiePayload,
) -> Result<crate::oidc::OidcCallbackOutcome, AuthError> {
    if !is_oidc_provider_complete(provider) {
        return Err(AuthError::BadData(
            scope.provider_incomplete_message().to_string(),
        ));
    }
    // openid-client's own checks of the provider's answer, which Node
    // answers as any exchange that failed.
    let returned_state = query.get("state").map(String::as_str).unwrap_or_default();
    let code = query.get("code").map(String::as_str).unwrap_or_default();
    if !bool::from(stored.state.as_bytes().ct_eq(returned_state.as_bytes())) || code.is_empty() {
        let why = "The provider's answer has not this sign-in's state, or no code.";
        return Err(oidc_exchange_refusal(AuthError::BadData(why.to_string())));
    }

    let name_claim = state.store.find_oidc_name_claim(&provider.id).await?;
    let outcome = complete_oidc_code_exchange_with_name_claim(
        state.oidc_fetcher.as_ref(),
        &provider.discovery_url,
        &provider.client_id,
        &provider.client_secret,
        redirect_uri,
        code,
        &stored.code_verifier,
        &stored.nonce,
        &provider.email_claim,
        name_claim.as_deref(),
        None,
    )
    .await
    .map_err(oidc_exchange_refusal)?;
    // The token names its discovery document's issuer; OIDC.ts holds it to
    // the one the provider's administrator configured too, as written.
    if outcome.issuer != provider.issuer_url {
        let expected = &provider.issuer_url;
        let got = &outcome.issuer;
        return Err(AuthError::BadData(format!(
            "OIDC issuer mismatch. Expected {expected} but got {got}"
        )));
    }

    Ok(outcome)
}

/// An address the provider has not said it verified signs nobody in
/// (`OidcEmailVerificationGate.refuseUnverifiedAddress`): the mobile app is
/// sent back the reason, a browser shown the page that says it. A project's
/// and a server-wide provider's sign-ins ask it. The account at the address,
/// when there is one, has the attempt (`sign_in`) in its audit logs, after
/// the answer.
async fn refuse_unverified_address(
    state: &IdentityAppState,
    outcome: &crate::oidc::OidcCallbackOutcome,
    is_mobile: bool,
    sign_in: AttemptedSignIn,
    origin: &RequestOrigin,
) -> Option<Result<Response, AuthError>> {
    let refusal = OidcEmailVerificationGate::check(outcome.email_verification)?;
    // Read for every address, whether an account has it or not: the answer, and how long it
    // takes, say nothing of the account.
    match state.store.find_user_by_email(&outcome.email).await {
        Ok(Some(account)) => {
            let reason = SignInFailureReason::EmailNotVerified;
            state.record_failed_sign_in(&account.id, reason, sign_in, origin);
        }
        Ok(None) => {}
        Err(error) => return Some(Err(error)),
    }
    if is_mobile {
        let back = MobileSsoHandOff::build_error_url(refusal.error, Some(refusal.message));
        return Some(found(&back));
    }
    Some(Ok(message_page::response(refusal.title, refusal.message)))
}

/// What a visitor is told of an OIDC exchange that failed: OIDCUtil's own
/// refusals about the answer, in its words, and anything openid-client
/// refuses - discovery, the token endpoint, the ID token - as Node tells
/// it, with the detail logged rather than shown.
fn oidc_exchange_refusal(error: AuthError) -> AuthError {
    match error {
        AuthError::BadData(message) if message.starts_with(OIDC_RESPONSE_REFUSAL) => {
            AuthError::BadData(message)
        }
        error => {
            tracing::error!(%error, "OIDC token exchange or validation failed.");
            AuthError::BadData(
                "OIDC token exchange or validation failed. Please contact your administrator."
                    .to_string(),
            )
        }
    }
}

/// `GET /service-provider-login-oidc?email=`: the discovery by email, of
/// OIDC providers (`ProjectSsoDiscovery.findOidcProviders`).
async fn handle_project_oidc_sp_login(
    State(state): State<Arc<IdentityAppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    discover_project_providers(&state, &query, DiscoveredProtocol::Oidc).await
}

async fn handle_project_oidc_start(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path((project_id, provider_id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let provider = state
        .store
        .find_oidc_provider(&provider_id)
        .await?
        .filter(|p| p.owner_id.as_deref() == Some(project_id.as_str()) && p.is_enabled);
    let Some(provider) = provider else {
        return gone_provider(&state, &query, "OIDC Config not found");
    };
    assert_oidc_provider_startable(&provider)?;
    let cb = format!(
        "{}/oidc-callback/{project_id}/{provider_id}",
        state.config.identity_address()
    );
    start_oidc_redirect(
        &state,
        OidcScope::Project,
        &provider,
        &cb,
        &query,
        meta.cookie_protocol,
    )
    .await
}

/// `GET /oidc-callback/{projectId}/{projectOidcId}` (`OIDC.ts`).
async fn handle_project_oidc_callback(
    State(state): State<Arc<IdentityAppState>>,
    Path((project_id, provider_id)): Path<(String, String)>,
    headers: HeaderMap,
    meta: RequestMeta,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let scope = OidcScope::Project;
    let stored = read_oidc_login_session(&state, scope, &provider_id, &headers)?;
    let signed_in = sign_in_with_project_oidc(
        &state,
        &project_id,
        &provider_id,
        &headers,
        &meta,
        &query,
        &stored,
    )
    .await;
    Ok(forgetting(
        signed_in,
        &[login_session_removal(
            scope,
            &provider_id,
            meta.cookie_protocol,
        )],
    ))
}

/// The rest of a project's OIDC callback, its login session read.
async fn sign_in_with_project_oidc(
    state: &IdentityAppState,
    project_id: &str,
    provider_id: &str,
    headers: &HeaderMap,
    meta: &RequestMeta,
    query: &HashMap<String, String>,
    stored: &OidcStateCookiePayload,
) -> Result<Response, AuthError> {
    let scope = OidcScope::Project;
    let provider = state
        .store
        .find_oidc_provider(provider_id)
        .await?
        .filter(|p| p.owner_id.as_deref() == Some(project_id) && p.is_enabled)
        .ok_or_else(|| AuthError::BadData(scope.provider_not_found_message().to_string()))?;
    let cb = format!(
        "{}/oidc-callback/{project_id}/{provider_id}",
        state.config.identity_address()
    );
    let outcome = exchange_oidc_code(state, scope, &provider, &cb, query, stored).await?;
    let project = Uuid::parse_str(project_id).ok();
    let sign_in = AttemptedSignIn::through(
        SignInMethod::OpenIdConnect,
        Some(provider.name.as_str()),
        project,
    );
    let refused =
        refuse_unverified_address(state, &outcome, stored.is_mobile, sign_in, &meta.origin);
    if let Some(refused) = refused.await {
        return refused;
    }
    let sign_in_again = stored
        .sign_in_again_requested_at
        .and_then(DateTime::<Utc>::from_timestamp_millis)
        .map(|requested_at| judge_sign_in_again(requested_at, outcome.auth_time, Utc::now()));
    let provider_sign_in = oidc_sign_in_for_sign_out(
        &provider,
        PROJECT_OIDC,
        provider_id,
        &outcome,
        stored.is_mobile,
    );
    complete_project_sso_login(
        state,
        project_id,
        provider_id,
        &provider.name,
        "oidc",
        PROJECT_OIDC,
        &provider.default_team_ids,
        &outcome.email,
        outcome.name.as_deref(),
        None,
        headers,
        meta,
        None,
        stored.is_mobile.then_some(stored.mobile_flow_id.as_deref()),
        provider_sign_in,
        sign_in_again,
    )
    .await
}

/// The enabled global OIDC providers a sign-in page offers
/// (`GET /global-oidc/service-provider-login`).
async fn handle_global_oidc_sp_login(
    State(state): State<Arc<IdentityAppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let providers = state.store.list_global_oidc_providers().await?;
    let listed = providers
        .iter()
        .map(|p| (p.id.as_str(), p.name.as_str(), p.description.as_str()));
    Ok(global_provider_list(&query, listed))
}

async fn handle_global_oidc_start(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path(provider_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let provider = state
        .store
        .find_oidc_provider(&provider_id)
        .await?
        .filter(|p| p.owner_id.is_none() && p.is_enabled);
    let Some(provider) = provider else {
        return gone_provider(&state, &query, "Global OIDC Config not found");
    };
    assert_oidc_provider_startable(&provider)?;
    let cb = format!(
        "{}/global-oidc-callback/{provider_id}",
        state.config.identity_address()
    );
    start_oidc_redirect(
        &state,
        OidcScope::Global,
        &provider,
        &cb,
        &query,
        meta.cookie_protocol,
    )
    .await
}

/// `GET /global-oidc-callback/{globalOidcId}` (`GlobalOIDC.ts`). A sign-in
/// the mobile app started is sent back to the app, whatever stops it before
/// anyone is signed in.
async fn handle_global_oidc_callback(
    State(state): State<Arc<IdentityAppState>>,
    Path(provider_id): Path<String>,
    headers: HeaderMap,
    meta: RequestMeta,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let scope = OidcScope::Global;
    let cookies = request_cookies(&headers);
    let intent = cookies.get(&MobileSsoHandOff::intent_cookie_name(&provider_id));
    let is_mobile = is_mobile_sso_request(&query, &Value::Null, intent.map(String::as_str));
    let stored = match read_oidc_login_session(&state, scope, &provider_id, &headers) {
        Ok(stored) => stored,
        Err(refusal) => {
            let for_the_app = if cookies.contains_key(&scope.state_cookie_name(&provider_id)) {
                ("login_session_invalid", LOGIN_SESSION_INVALID_FOR_THE_APP)
            } else {
                ("login_session_expired", LOGIN_SESSION_EXPIRED_FOR_THE_APP)
            };
            return send_back_to_app_or(is_mobile, for_the_app, refusal);
        }
    };
    let is_mobile = is_mobile || stored.is_mobile;
    let signed_in = sign_in_with_global_oidc(
        &state,
        &provider_id,
        &headers,
        &meta,
        &query,
        &stored,
        is_mobile,
    )
    .await;
    // The intent has been read: a later sign-in through the provider in
    // this browser on the web is not sent to the app.
    let intent_removal = BuiltCookie::removal(
        MobileSsoHandOff::intent_cookie_name(&provider_id),
        "/",
        meta.cookie_protocol,
        false,
    );
    let session_removal = login_session_removal(scope, &provider_id, meta.cookie_protocol);
    Ok(forgetting(signed_in, &[session_removal, intent_removal]))
}

/// What the mobile app is told when a global OIDC sign-in it started has
/// no login session...
const LOGIN_SESSION_EXPIRED_FOR_THE_APP: &str =
    "Your sign-in session expired. Please try signing in again.";
/// ...or one this server cannot read...
const LOGIN_SESSION_INVALID_FOR_THE_APP: &str =
    "Your sign-in session is no longer valid. Please try signing in again.";
/// ...the provider declined it, saying nothing of why...
const DECLINED_FOR_THE_APP: &str = "Your identity provider declined the sign-in request.";
/// ...the provider lacks what it needs...
const PROVIDER_INCOMPLETE_FOR_THE_APP: &str =
    "This SSO provider is not fully configured. Please contact your administrator.";
/// ...or the exchange with it failed.
const EXCHANGE_FAILED_FOR_THE_APP: &str =
    "We could not complete the exchange with your identity provider. Please try again.";

/// The rest of a global OIDC callback, its login session read.
async fn sign_in_with_global_oidc(
    state: &IdentityAppState,
    provider_id: &str,
    headers: &HeaderMap,
    meta: &RequestMeta,
    query: &HashMap<String, String>,
    stored: &OidcStateCookiePayload,
    is_mobile: bool,
) -> Result<Response, AuthError> {
    let scope = OidcScope::Global;
    // The provider declined the sign-in: the person is told, in its words
    // where it gave some.
    if let Some(error) = query.get("error").filter(|error| !error.is_empty()) {
        let description = query
            .get("error_description")
            .filter(|said| !said.is_empty());
        if is_mobile {
            let said = description.map_or(DECLINED_FOR_THE_APP, String::as_str);
            return found(&MobileSsoHandOff::build_error_url(error, Some(said)));
        }
        let declined = "Your identity provider declined the sign-in request. Please try again or contact your administrator.";
        let said = description.map_or(declined, String::as_str);
        return Ok(message_page::response("Sign in was declined.", said));
    }
    let provider = state
        .store
        .find_oidc_provider(provider_id)
        .await?
        .filter(|p| p.owner_id.is_none() && p.is_enabled);
    let Some(provider) = provider else {
        let for_the_app = ("provider_unavailable", PROVIDER_UNAVAILABLE_FOR_THE_APP);
        return refuse_sign_in(is_mobile, for_the_app, scope.provider_not_found_message());
    };
    if !is_oidc_provider_complete(&provider) {
        let for_the_app = ("provider_misconfigured", PROVIDER_INCOMPLETE_FOR_THE_APP);
        return refuse_sign_in(is_mobile, for_the_app, scope.provider_incomplete_message());
    }
    let cb = format!(
        "{}/global-oidc-callback/{provider_id}",
        state.config.identity_address()
    );
    let outcome = match exchange_oidc_code(state, scope, &provider, &cb, query, stored).await {
        Ok(outcome) => outcome,
        Err(refusal) => {
            let for_the_app = ("token_exchange_failed", EXCHANGE_FAILED_FOR_THE_APP);
            return send_back_to_app_or(is_mobile, for_the_app, refusal);
        }
    };
    let sign_in = AttemptedSignIn::through(
        SignInMethod::OpenIdConnect,
        Some(provider.name.as_str()),
        None,
    );
    let refused = refuse_unverified_address(state, &outcome, is_mobile, sign_in, &meta.origin);
    if let Some(refused) = refused.await {
        return refused;
    }
    let sign_in_again = stored
        .sign_in_again_requested_at
        .and_then(DateTime::<Utc>::from_timestamp_millis)
        .map(|requested_at| judge_sign_in_again(requested_at, outcome.auth_time, Utc::now()));
    let provider_sign_in =
        oidc_sign_in_for_sign_out(&provider, GLOBAL_OIDC, provider_id, &outcome, is_mobile);
    complete_global_sso_login(
        state,
        provider_id,
        &provider.name,
        GLOBAL_OIDC,
        provider.disable_sign_up_with_sso,
        &provider.global_attachments,
        &outcome.email,
        outcome.name.as_deref(),
        headers,
        meta,
        None,
        is_mobile.then_some(stored.mobile_flow_id.as_deref()),
        provider_sign_in,
        sign_in_again,
    )
    .await
}

async fn handle_status_page_oidc_start(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path((status_page_id, provider_id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let provider = state
        .store
        .find_oidc_provider(&provider_id)
        .await?
        .filter(|p| p.owner_id.as_deref() == Some(status_page_id.as_str()) && p.is_enabled)
        .ok_or_else(|| AuthError::BadData("OIDC Config not found".to_string()))?;
    assert_oidc_provider_startable(&provider)?;
    let cb = format!(
        "{}/status-page-oidc-callback/{status_page_id}/{provider_id}",
        state.config.identity_address()
    );
    start_oidc_redirect(
        &state,
        OidcScope::StatusPage,
        &provider,
        &cb,
        &query,
        meta.cookie_protocol,
    )
    .await
}

/// `GET /status-page-oidc-callback/{statusPageId}/{statusPageOidcId}`
/// (`StatusPageOIDC.ts`).
async fn handle_status_page_oidc_callback(
    State(state): State<Arc<IdentityAppState>>,
    Path((status_page_id, provider_id)): Path<(String, String)>,
    headers: HeaderMap,
    meta: RequestMeta,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let (scope, kind) = (OidcScope::StatusPage, PrivateResourceKind::StatusPage);
    let stored = read_oidc_login_session(&state, scope, &provider_id, &headers)?;
    let cb = format!(
        "{}/status-page-oidc-callback/{status_page_id}/{provider_id}",
        state.config.identity_address()
    );
    let ids = (status_page_id.as_str(), provider_id.as_str());
    let signed_in = sign_in_with_private_oidc(&state, scope, kind, ids, &cb, &query, &stored).await;
    Ok(forgetting(
        signed_in,
        &[login_session_removal(
            scope,
            &provider_id,
            meta.cookie_protocol,
        )],
    ))
}

/// The rest of a status page's, dashboard's or form's OIDC callback, its
/// login session read: the provider of `resource_id` found, the code
/// exchanged, and the person signed in to the resource.
async fn sign_in_with_private_oidc(
    state: &IdentityAppState,
    scope: OidcScope,
    kind: PrivateResourceKind,
    (resource_id, provider_id): (&str, &str),
    redirect_uri: &str,
    query: &HashMap<String, String>,
    stored: &OidcStateCookiePayload,
) -> Result<Response, AuthError> {
    let provider = state
        .store
        .find_oidc_provider(provider_id)
        .await?
        .filter(|p| p.owner_id.as_deref() == Some(resource_id) && p.is_enabled)
        .ok_or_else(|| AuthError::BadData(scope.provider_not_found_message().to_string()))?;
    let outcome = exchange_oidc_code(state, scope, &provider, redirect_uri, query, stored).await?;
    issue_private_sso_login_code_redirect(
        state,
        kind,
        resource_id,
        &outcome.email,
        PrivateSsoBinding {
            method: PrivateSsoMethod::Oidc,
            provider_id: provider.id.clone(),
        },
    )
    .await
}

async fn handle_dashboard_oidc_start(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path((dashboard_id, provider_id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let provider = state
        .store
        .find_oidc_provider(&provider_id)
        .await?
        .filter(|p| p.owner_id.as_deref() == Some(dashboard_id.as_str()) && p.is_enabled)
        .ok_or_else(|| AuthError::NotFound("Dashboard OIDC provider not found.".to_string()))?;
    let cb = format!(
        "{}/dashboard-oidc-callback/{dashboard_id}/{provider_id}",
        state.config.identity_address()
    );
    start_oidc_redirect(
        &state,
        OidcScope::Dashboard,
        &provider,
        &cb,
        &query,
        meta.cookie_protocol,
    )
    .await
}

/// `GET /dashboard-oidc-callback/{dashboardId}/{dashboardOidcId}`
/// (`DashboardOIDC.ts`).
async fn handle_dashboard_oidc_callback(
    State(state): State<Arc<IdentityAppState>>,
    Path((dashboard_id, provider_id)): Path<(String, String)>,
    headers: HeaderMap,
    meta: RequestMeta,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let (scope, kind) = (OidcScope::Dashboard, PrivateResourceKind::Dashboard);
    let stored = read_oidc_login_session(&state, scope, &provider_id, &headers)?;
    let cb = format!(
        "{}/dashboard-oidc-callback/{dashboard_id}/{provider_id}",
        state.config.identity_address()
    );
    let ids = (dashboard_id.as_str(), provider_id.as_str());
    let signed_in = sign_in_with_private_oidc(&state, scope, kind, ids, &cb, &query, &stored).await;
    Ok(forgetting(
        signed_in,
        &[login_session_removal(
            scope,
            &provider_id,
            meta.cookie_protocol,
        )],
    ))
}

async fn handle_form_oidc_start(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path((form_id, provider_id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let provider = state
        .store
        .find_oidc_provider(&provider_id)
        .await?
        .filter(|p| p.owner_id.as_deref() == Some(form_id.as_str()) && p.is_enabled)
        .ok_or_else(|| AuthError::NotFound("Form OIDC provider not found.".to_string()))?;
    let cb = format!(
        "{}/form-oidc-callback/{form_id}/{provider_id}",
        state.config.identity_address()
    );
    start_oidc_redirect(
        &state,
        OidcScope::Form,
        &provider,
        &cb,
        &query,
        meta.cookie_protocol,
    )
    .await
}

/// `GET /form-oidc-callback/{formId}/{formOidcId}` (`FormOIDC.ts`).
async fn handle_form_oidc_callback(
    State(state): State<Arc<IdentityAppState>>,
    Path((form_id, provider_id)): Path<(String, String)>,
    headers: HeaderMap,
    meta: RequestMeta,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let (scope, kind) = (OidcScope::Form, PrivateResourceKind::Form);
    let stored = read_oidc_login_session(&state, scope, &provider_id, &headers)?;
    let cb = format!(
        "{}/form-oidc-callback/{form_id}/{provider_id}",
        state.config.identity_address()
    );
    let ids = (form_id.as_str(), provider_id.as_str());
    let signed_in = sign_in_with_private_oidc(&state, scope, kind, ids, &cb, &query, &stored).await;
    Ok(forgetting(
        signed_in,
        &[login_session_removal(
            scope,
            &provider_id,
            meta.cookie_protocol,
        )],
    ))
}

// ============================================================================
// Shared Project / Global SSO Completion Helpers
// ============================================================================

const PROJECT_SSO_IDENTITY_MISMATCH_TITLE: &str = "This account is linked to someone else.";
const PROJECT_SSO_IDENTITY_MISMATCH_MESSAGE: &str = "Your identity provider signed you in as a different user from the one this OneUptime account is linked to through this project's single sign-on, so you were not signed in. If your account in the identity provider was created again, ask an admin of this project to remove you from the project and add you back.";
const PROJECT_SSO_SIGN_IN_REFUSED_MESSAGE: &str =
    "Sign in to OneUptime another way, or ask your OneUptime administrator for help.";
const SSO_NO_TEAMS_TITLE: &str = "No teams added.";
const SSO_NO_TEAMS_MESSAGE: &str = "No teams have been added to this SSO config. Please contact your admin and have default teams added.";
const SSO_NO_TEAMS_ERROR: &str = "sso_no_default_teams";
const SSO_NO_ROOM_TITLE: &str = "No room in this project.";
const SSO_NO_ROOM_MESSAGE: &str = "This project's plan has no room for another person, so you were not added to it. Ask an admin of the project to free a seat or change its plan, then sign in again.";
const SSO_NO_ROOM_ERROR: &str = "sso_project_full";
const DEFAULT_INVITE_MESSAGE: &str = "You must be invited to a project on this OneUptime instance before you can sign in with SSO. Please contact your administrator.";
const DEFAULT_NO_PROJECT_MESSAGE: &str = "You are not a member of any project on this OneUptime instance. Please contact your administrator to be invited.";
const GLOBAL_SSO_NO_PROJECT_ACCESS_MESSAGE: &str = "This SSO provider does not grant access to any project you are a member of. Please contact your administrator.";
const ACCOUNT_BLOCKED_MESSAGE: &str =
    "Your account has been blocked. Please contact your administrator.";

fn is_mobile_sso_callback(
    provider_id: &str,
    headers: &HeaderMap,
    relay_state: Option<&str>,
    oidc_mobile_flow: Option<Option<&str>>,
) -> bool {
    let cookies = request_cookies(headers);
    let intent_val = cookies
        .get(&MobileSsoHandOff::intent_cookie_name(provider_id))
        .map(String::as_str);
    oidc_mobile_flow.is_some()
        || relay_state.is_some_and(|rs| rs == "mobile" || rs.starts_with("mobile:"))
        || intent_val.is_some()
}

/// What a browser is shown when the server's provider vouches for an account whose address was
/// never proved (Node's `GlobalSSO`/`GlobalOIDC`).
const GLOBAL_SSO_EMAIL_NOT_VERIFIED_MESSAGE: &str = "Email is not verified. We have sent you an email with the verification link. Please do not forget to check spam.";

/// The same for the phone app's sign-in.
const GLOBAL_SSO_EMAIL_NOT_VERIFIED_MOBILE_MESSAGE: &str = "Your email is not verified. We have sent you a verification link - please check your inbox, and your spam folder.";

fn sso_message_response(
    title: &str,
    message: &str,
    mobile_error: &str,
    is_mobile: bool,
) -> Response {
    if is_mobile {
        let url = MobileSsoHandOff::build_error_url(mobile_error, Some(message));
        return found(&url).unwrap_or_else(IntoResponse::into_response);
    }
    message_page::response(title, message)
}

async fn create_sso_or_provider_user(
    state: &IdentityAppState,
    email: &str,
    name: Option<&str>,
    attribution: Option<&SignUpAttribution>,
) -> Result<UserRecord, AuthError> {
    state
        .seat_limit_checker
        .assert_seat_available_for_new_user()
        .await?;
    let salt = PasswordHash::generate_salt();
    let hash = PasswordHash::hash(
        &generate_opaque_token(),
        &salt,
        &state.config.encryption_secret,
    )?;
    let record = UserRecord {
        id: Uuid::new_v4().to_string(),
        email: email.to_ascii_lowercase(),
        name: name.unwrap_or_default().to_string(),
        timezone: None,
        clock_format: None,
        profile_pic_id: None,
        password_hash: hash,
        password_salt: Some(salt),
        is_password_generated: true,
        is_email_verified: true,
        is_blocked: false,
        is_master_admin: false,
        enable_two_factor_auth: false,
        reset_password_token: None,
        reset_password_expires_at: None,
        magic_link_token: None,
        magic_link_expires_at: None,
    };
    let saved = if attribution.is_some() {
        state
            .store
            .create_user_with_attribution(record, attribution)
            .await?
    } else {
        state.store.upsert_user(record).await?
    };
    state.notify_user_created(CreatedUserEvent {
        user_id: saved.id.clone(),
        email: saved.email.clone(),
        name: saved.name.clone(),
        company_phone_number: None,
        company_name: None,
        attribution: attribution.cloned(),
    });
    Ok(saved)
}

/// What a browser's sign-in through a project's or the server's provider keeps with the session
/// it gives (Node's `identityProviderSignOut`): a SAML sign-in, which the provider's own
/// sign-out ends, or what an OpenID Connect provider gave to sign the person out of it too.
#[derive(Debug)]
enum ProviderSignIn {
    Saml(SamlSessionSignIn),
    Oidc(OidcSessionSignIn),
}

/// Keeps `sign_in` with session `session_id`, when there is one.
async fn record_provider_sign_in(
    state: &IdentityAppState,
    session_id: &str,
    sign_in: Option<ProviderSignIn>,
) -> Result<(), AuthError> {
    match sign_in {
        Some(ProviderSignIn::Saml(sign_in)) => {
            state
                .store
                .record_session_saml_sign_in(session_id, sign_in)
                .await
        }
        Some(ProviderSignIn::Oidc(sign_in)) => {
            state
                .store
                .record_session_oidc_sign_in(session_id, sign_in)
                .await
        }
        None => Ok(()),
    }
}

/// What a browser's sign-in through `provider` keeps to sign the person out of it too, while
/// the provider asks for it (`IdentityProviderSignOut.forSignIn`): its discovery's
/// `end_session_endpoint` and the sign-in's ID token. The mobile app's sign-ins keep nothing:
/// the app signs out of OneUptime alone.
fn oidc_sign_in_for_sign_out(
    provider: &OidcProviderConfig,
    provider_type: &str,
    provider_id: &str,
    outcome: &crate::oidc::OidcCallbackOutcome,
    is_mobile: bool,
) -> Option<ProviderSignIn> {
    if is_mobile {
        return None;
    }
    OidcSessionSignIn::for_sign_in(
        provider.sign_out_of_identity_provider,
        provider_type,
        provider_id,
        outcome.end_session_endpoint.as_deref(),
        &outcome.id_token,
    )
    .map(ProviderSignIn::Oidc)
}

#[allow(clippy::too_many_arguments)]
async fn complete_project_sso_login(
    state: &IdentityAppState,
    project_id: &str,
    provider_id: &str,
    provider_name: &str,
    kind: &str,
    provider_type: &str,
    default_team_ids: &[String],
    email: &str,
    name: Option<&str>,
    object_id: Option<&str>,
    headers: &HeaderMap,
    meta: &RequestMeta,
    relay_state: Option<&str>,
    oidc_mobile_flow: Option<Option<&str>>,
    provider_sign_in: Option<ProviderSignIn>,
    sign_in_again: Option<SessionSignInAgain>,
) -> Result<Response, AuthError> {
    let is_mobile = is_mobile_sso_callback(provider_id, headers, relay_state, oidc_mobile_flow);
    // A sign-in the provider vouched for that OneUptime refuses, for the audit log of every
    // project the account's person is a member of (issue #6788), after the answer. The provider
    // is this project's: only this project's entry names it.
    let refused = |user_id: &str, reason: SignInFailureReason| {
        let method = if kind == "saml" {
            SignInMethod::Saml
        } else {
            SignInMethod::OpenIdConnect
        };
        let project = Uuid::parse_str(project_id).ok();
        let sign_in = AttemptedSignIn::through(method, Some(provider_name), project);
        state.record_failed_sign_in(user_id, reason, sign_in, &meta.origin);
    };
    let existing = state.store.find_user_by_email(email).await?;
    if let Some(ref u) = existing {
        let bound = state
            .store
            .get_project_sso_binding(provider_id, &u.id)
            .await?;
        if ProjectSsoIdentityBinding::is_bound_to_another_person(bound.as_deref(), object_id) {
            refused(&u.id, SignInFailureReason::SingleSignOnRefused);
            return Ok(sso_message_response(
                PROJECT_SSO_IDENTITY_MISMATCH_TITLE,
                PROJECT_SSO_IDENTITY_MISMATCH_MESSAGE,
                PROJECT_SSO_IDENTITY_MISMATCH_ERROR,
                is_mobile,
            ));
        }
    }

    let valid_teams = state.store.valid_project_teams(project_id).await?;
    let joinable_teams = filter_project_teams(default_team_ids, &valid_teams);
    // Asked of every address: its account's consent, or a stand-in's when it
    // has none, so no sign-in answers sooner for the account behind it
    // (`ProjectSsoSignInGate.decideOnHostedService`).
    let consent_of = existing
        .as_ref()
        .map_or(NO_ACCOUNT_CONSENT_STAND_IN, |u| u.id.as_str());
    let consent = state.store.has_project_sso_consent(project_id, consent_of);
    let has_consent = consent.await? && existing.is_some();

    let decision = ProjectSsoSignInGate::evaluate(
        state.config.is_billing_enabled,
        existing.as_ref().map(|u| ProjectSsoGateUser {
            is_blocked: u.is_blocked,
            is_master_admin: u.is_master_admin,
            is_email_verified: u.is_email_verified,
            has_project_consent: has_consent,
        }),
        !joinable_teams.is_empty(),
    );

    // What a refused account's own audit logs record (`ProjectSsoSignInGate.getFailureReason`).
    if decision.outcome != ProjectSsoGateOutcome::SignIn {
        let reason = match decision.reason {
            Some(ProjectSsoGateReason::Blocked) => Some(SignInFailureReason::AccountBlocked),
            Some(ProjectSsoGateReason::Administrator) => {
                Some(SignInFailureReason::SingleSignOnRefused)
            }
            _ => None,
        };
        if let (Some(reason), Some(user)) = (reason, existing.as_ref()) {
            refused(&user.id, reason);
        }
    }

    match decision.outcome {
        ProjectSsoGateOutcome::CheckEmail => {
            // The link goes to the mailbox, once the answer has gone
            // (`ProjectSsoSignInGate.decideOnHostedService`): the answer is the
            // same for every address, and never carries the link.
            if decision.should_send_confirmation_email {
                let state = state.clone();
                let (email, name) = (email.to_string(), name.map(str::to_string));
                let (kind, project, provider) = (
                    kind.to_string(),
                    project_id.to_string(),
                    provider_id.to_string(),
                );
                let after_answer = state.after_answer.clone();
                after_answer.run(async move {
                    let (kind, project, provider) = (&kind, &project, &provider);
                    match existing {
                        Some(user) => {
                            request_confirmation(&state, &user, kind, project, provider).await
                        }
                        None => {
                            let name = name.as_deref();
                            let ask = request_confirmation_for_new_account;
                            ask(&state, &email, name, kind, project, provider).await
                        }
                    }
                });
            }
            return Ok(sso_message_response(
                PROJECT_SSO_CONFIRMATION_REQUIRED_TITLE,
                PROJECT_SSO_CONFIRMATION_REQUIRED_MESSAGE,
                PROJECT_SSO_CONFIRMATION_REQUIRED_ERROR,
                is_mobile,
            ));
        }
        ProjectSsoGateOutcome::Refused => {
            return Ok(sso_message_response(
                PROJECT_SSO_SIGN_IN_REFUSED_TITLE,
                PROJECT_SSO_SIGN_IN_REFUSED_MESSAGE,
                PROJECT_SSO_SIGN_IN_REFUSED_ERROR,
                is_mobile,
            ));
        }
        ProjectSsoGateOutcome::NoTeams => {
            return Ok(sso_message_response(
                SSO_NO_TEAMS_TITLE,
                SSO_NO_TEAMS_MESSAGE,
                SSO_NO_TEAMS_ERROR,
                is_mobile,
            ));
        }
        ProjectSsoGateOutcome::SignIn => {}
    }

    // Past the gate, an account that exists signs in as itself and an
    // address with none gets one (should_provision_new_user).
    let mut newly_verified = false;
    let mut user = if let Some(mut u) = existing {
        if !u.is_email_verified {
            let read = u.clone();
            u.is_email_verified = true;
            state.store.update_user(&read, &u).await?;
            newly_verified = true;
        }
        u
    } else {
        create_sso_or_provider_user(state, email, name, None).await?
    };

    if let Some(oid) = object_id {
        // Bound by now to this object id, unless another sign-in bound it
        // to another one in the meantime.
        let store = &state.store;
        let binding = store.bind_project_sso_identity(provider_id, &user.id, oid);
        let bound = binding.await?;
        if !bound {
            refused(&user.id, SignInFailureReason::SingleSignOnRefused);
            return Ok(sso_message_response(
                PROJECT_SSO_IDENTITY_MISMATCH_TITLE,
                PROJECT_SSO_IDENTITY_MISMATCH_MESSAGE,
                PROJECT_SSO_IDENTITY_MISMATCH_ERROR,
                is_mobile,
            ));
        }
    }

    let has_membership = state
        .store
        .has_any_project_membership(project_id, &user.id)
        .await?;
    if has_membership {
        let _ = state
            .store
            .accept_pending_project_invitations(project_id, &user.id)
            .await?;
    } else {
        let store = &state.store;
        let added = store
            .add_user_to_project_teams(project_id, &user.id, &joinable_teams)
            .await?;
        match added {
            SsoTeamMembershipOutcome::Added => {}
            SsoTeamMembershipOutcome::NoRoom => {
                return Ok(sso_message_response(
                    SSO_NO_ROOM_TITLE,
                    SSO_NO_ROOM_MESSAGE,
                    SSO_NO_ROOM_ERROR,
                    is_mobile,
                ));
            }
            SsoTeamMembershipOutcome::NoTeams => {
                return Ok(sso_message_response(
                    SSO_NO_TEAMS_TITLE,
                    SSO_NO_TEAMS_MESSAGE,
                    SSO_NO_TEAMS_ERROR,
                    is_mobile,
                ));
            }
        }
    }
    if newly_verified {
        state.store.on_email_verified(&user.id).await?;
    }

    user = state.store.find_user_by_id(&user.id).await?.unwrap_or(user);
    refresh_all_permissions(state, &user).await?;
    let sign_in = SessionSignIn {
        method: if kind == "saml" {
            SignInMethod::Saml
        } else {
            SignInMethod::OpenIdConnect
        },
        second_factor: None,
        sso_provider_name: (!provider_name.is_empty()).then(|| provider_name.to_string()),
        sso_provider_id: Some(provider_id.to_string()),
        sso_project_id: Some(project_id.to_string()),
        sign_in_again,
    };
    let device = extract_device_info(headers, None);
    let (session, access_token, mut cookies) =
        issue_user_session(state, &user, false, headers, meta, device, Some(sign_in)).await?;
    // As long as the server's lengths let an SSO sign-in last.
    let sso_lifetime = sso_sign_in_lifetime_in_seconds(state.session_lengths().await?.as_ref());
    let sso_token = JsonWebToken::sign_sso_token(
        &state.config.token_signing_key,
        &SsoSignInClaims {
            user_id: user.id.clone(),
            project_id: Some(project_id.to_string()),
            name: user.name.clone(),
            email: user.email.clone(),
            is_master_admin: false,
            is_general_login: false,
            sso_provider_id: Some(provider_id.to_string()),
            sso_provider_type: Some(provider_type.to_string()),
        },
        Some(sso_lifetime),
        None,
    )?;

    if let Some(resp) = maybe_complete_mobile_sso(
        state,
        provider_id,
        headers,
        meta.cookie_protocol,
        relay_state,
        oidc_mobile_flow,
        MobileSsoSignIn {
            access_token: access_token.clone(),
            refresh_token: session.refresh_token.clone(),
            refresh_token_expires_at: session
                .refresh_token_expires_at
                .to_rfc3339_opts(SecondsFormat::Millis, true),
            user_id: user.id.clone(),
            email: user.email.clone(),
            name: user.name.clone(),
            is_master_admin: user.is_master_admin,
            global_sso_token: None,
            sso_token: Some(sso_token.clone()),
            project_id: Some(project_id.to_string()),
        },
    )
    .await?
    {
        return Ok(resp);
    }

    // A browser's sign-in, which the provider's own sign-out may end, or which signing out of
    // OneUptime signs out of the provider too.
    record_provider_sign_in(state, &session.id, provider_sign_in).await?;
    cookies.push(build_project_sso_cookie(
        project_id,
        &sso_token,
        sso_lifetime,
        meta.cookie_protocol,
    ));
    // The project's dashboard, at the server's address.
    let dashboard = format!("{}/dashboard/{project_id}", state.config.server_address());
    redirect_with_cookies(&dashboard, &cookies)
}

#[allow(clippy::too_many_arguments)]
async fn complete_global_sso_login(
    state: &IdentityAppState,
    provider_id: &str,
    provider_name: &str,
    provider_type: &str,
    disable_sign_up_with_sso: bool,
    attachments: &[crate::saml::GlobalSsoAttachment],
    email: &str,
    name: Option<&str>,
    headers: &HeaderMap,
    meta: &RequestMeta,
    relay_state: Option<&str>,
    oidc_mobile_flow: Option<Option<&str>>,
    provider_sign_in: Option<ProviderSignIn>,
    sign_in_again: Option<SessionSignInAgain>,
) -> Result<Response, AuthError> {
    let is_mobile = is_mobile_sso_callback(provider_id, headers, relay_state, oidc_mobile_flow);
    // A sign-in the provider vouched for that OneUptime refuses, for the audit log of every
    // project the account's person is a member of (issue #6788), after the answer. The server's
    // own provider: every project's entry names it.
    let refused = |user_id: &str, reason: SignInFailureReason| {
        let method = if provider_type == "GlobalSSO" {
            SignInMethod::Saml
        } else {
            SignInMethod::OpenIdConnect
        };
        let sign_in = AttemptedSignIn::through(method, Some(provider_name), None);
        state.record_failed_sign_in(user_id, reason, sign_in, &meta.origin);
    };
    let user = match state.store.find_user_by_email(email).await? {
        Some(u) => {
            if u.is_blocked {
                refused(&u.id, SignInFailureReason::AccountBlocked);
                return Ok(sso_message_response(
                    "Account blocked.",
                    ACCOUNT_BLOCKED_MESSAGE,
                    "account_blocked",
                    is_mobile,
                ));
            }
            // An account whose address was never proved signs in once it is (Node's
            // `GlobalSSO`/`GlobalOIDC`): it is sent its link again, and nothing is signed in.
            if !u.is_email_verified {
                refused(&u.id, SignInFailureReason::EmailNotVerified);
                send_verification_email(state, &u).await?;
                let message = if is_mobile {
                    GLOBAL_SSO_EMAIL_NOT_VERIFIED_MOBILE_MESSAGE
                } else {
                    GLOBAL_SSO_EMAIL_NOT_VERIFIED_MESSAGE
                };
                return Ok(sso_message_response(
                    "Email not verified.",
                    message,
                    "email_not_verified",
                    is_mobile,
                ));
            }
            u
        }
        None => {
            if GlobalSsoProvisioning::newcomer_refusal(disable_sign_up_with_sso, attachments)
                .is_some()
            {
                return Ok(sso_message_response(
                    "You need to be invited.",
                    DEFAULT_INVITE_MESSAGE,
                    "invitation_required",
                    is_mobile,
                ));
            }
            create_sso_or_provider_user(state, email, name, None).await?
        }
    };

    for att in attachments
        .iter()
        .filter(|a| a.is_enabled && !a.valid_team_ids.is_empty())
    {
        // Somebody already in the project, or invited to it, keeps the teams they have there
        // (`GlobalSsoProvisioning.addToAttachedProjects`): a sign-in never gives back a team
        // somebody was taken out of, nor accepts an invitation for them.
        if state
            .store
            .has_any_project_membership(&att.project_id, &user.id)
            .await?
        {
            continue;
        }
        let _ = state
            .store
            .add_user_to_project_teams(&att.project_id, &user.id, &att.valid_team_ids)
            .await?;
    }
    refresh_all_permissions(state, &user).await?;

    let projects = state.store.user_projects(&user.id).await?;
    let restricted_providers = state
        .store
        .list_global_providers_kept_to_attached_projects()
        .await?;
    let is_restricted_provider = restricted_providers.iter().any(|id| id == provider_id);
    if is_restricted_provider
        && GlobalSsoProvisioning::is_restricted_from_every_project(attachments, &projects)
    {
        return Ok(sso_message_response(
            "No project access.",
            GLOBAL_SSO_NO_PROJECT_ACCESS_MESSAGE,
            "no_project_access",
            is_mobile,
        ));
    }
    // A member of no project, an invitation not accepted yet counting as one (Node counted every
    // membership of the person), needs an invitation first.
    if projects.is_empty() && !state.store.has_any_membership(&user.id).await? {
        return Ok(sso_message_response(
            "No project access.",
            DEFAULT_NO_PROJECT_MESSAGE,
            "no_project_access",
            is_mobile,
        ));
    }

    let sign_in = SessionSignIn {
        method: if provider_type == "GlobalSSO" {
            SignInMethod::Saml
        } else {
            SignInMethod::OpenIdConnect
        },
        second_factor: None,
        sso_provider_name: (!provider_name.is_empty()).then(|| provider_name.to_string()),
        sso_provider_id: Some(provider_id.to_string()),
        sso_project_id: None,
        sign_in_again,
    };
    let device = extract_device_info(headers, None);
    // A sign-in through the server's provider is an SSO sign-in (Node's `isGlobalLogin: false`):
    // the SSO session lengths apply to it, and ending the sessions without SSO leaves it.
    let (session, access_token, mut cookies) =
        issue_user_session(state, &user, false, headers, meta, device, Some(sign_in)).await?;
    // As long as the server's lengths let an SSO sign-in last.
    let sso_lifetime = sso_sign_in_lifetime_in_seconds(state.session_lengths().await?.as_ref());
    let global_sso_token = JsonWebToken::sign_sso_token(
        &state.config.token_signing_key,
        &SsoSignInClaims {
            user_id: user.id.clone(),
            project_id: None,
            name: user.name.clone(),
            email: user.email.clone(),
            is_master_admin: false,
            is_general_login: false,
            sso_provider_id: Some(provider_id.to_string()),
            sso_provider_type: Some(provider_type.to_string()),
        },
        Some(sso_lifetime),
        None,
    )?;

    if let Some(resp) = maybe_complete_mobile_sso(
        state,
        provider_id,
        headers,
        meta.cookie_protocol,
        relay_state,
        oidc_mobile_flow,
        MobileSsoSignIn {
            access_token: access_token.clone(),
            refresh_token: session.refresh_token.clone(),
            refresh_token_expires_at: session
                .refresh_token_expires_at
                .to_rfc3339_opts(SecondsFormat::Millis, true),
            user_id: user.id.clone(),
            email: user.email.clone(),
            name: user.name.clone(),
            is_master_admin: user.is_master_admin,
            global_sso_token: Some(global_sso_token.clone()),
            sso_token: None,
            project_id: None,
        },
    )
    .await?
    {
        return Ok(resp);
    }

    // A browser's sign-in, which the provider's own sign-out may end, or which signing out of
    // OneUptime signs out of the provider too.
    record_provider_sign_in(state, &session.id, provider_sign_in).await?;
    cookies.push(build_global_sso_cookie(
        &global_sso_token,
        sso_lifetime,
        meta.cookie_protocol,
    ));
    // A global sign-in spans projects: the dashboard, at the server's address.
    let dashboard = format!("{}/dashboard", state.config.server_address());
    redirect_with_cookies(&dashboard, &cookies)
}

async fn maybe_complete_mobile_sso(
    state: &IdentityAppState,
    provider_id: &str,
    headers: &HeaderMap,
    cookie_protocol: HttpProtocol,
    relay_state: Option<&str>,
    oidc_mobile_flow: Option<Option<&str>>,
    sign_in: MobileSsoSignIn,
) -> Result<Option<Response>, AuthError> {
    let cookies = request_cookies(headers);
    let intent_val = cookies
        .get(&MobileSsoHandOff::intent_cookie_name(provider_id))
        .map(String::as_str);
    let is_mobile = oidc_mobile_flow.is_some()
        || relay_state.is_some_and(|rs| rs == "mobile" || rs.starts_with("mobile:"))
        || intent_val.is_some();
    if !is_mobile {
        return Ok(None);
    }

    let flow_id = MobileSsoHandOff::resolve_flow_id(
        oidc_mobile_flow.flatten(),
        relay_state,
        intent_val,
        cookie_protocol,
    );
    respond_to_mobile_sso_success(state, flow_id.as_deref(), sign_in)
        .await
        .map(Some)
}

// ============================================================================
// 6. StatusPage, Dashboard & Form Private User Auth Routers
// ============================================================================

async fn issue_private_sso_login_code_redirect(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    email: &str,
    sso_binding: PrivateSsoBinding,
) -> Result<Response, AuthError> {
    let res = state
        .store
        .find_private_resource(kind, resource_id)
        .await?
        .ok_or_else(|| AuthError::NotFound("Private resource not found.".to_string()))?;
    let user = match state
        .store
        .find_private_user_by_email(kind, resource_id, email)
        .await?
    {
        Some(u) => u,
        None => {
            state
                .store
                .upsert_private_user(PrivateUserRecord {
                    id: Uuid::new_v4().to_string(),
                    kind,
                    resource_id: resource_id.to_string(),
                    project_id: res.project_id.clone(),
                    email: email.to_ascii_lowercase(),
                    password_hash: String::new(),
                    password_salt: None,
                    reset_password_token: None,
                    reset_password_expires_at: None,
                    magic_link_token: None,
                    magic_link_expires_at: None,
                })
                .await?
        }
    };
    let code = generate_opaque_token();
    let payload = json!({
        "userId": user.id,
        "ssoBinding": sso_binding,
    })
    .to_string();
    state
        .challenges
        .set(
            &format!("private-login-code-{kind:?}-{resource_id}-{code}"),
            payload,
            Duration::from_secs(300),
        )
        .await?;
    let sep = if res.public_url.contains('?') {
        "&"
    } else {
        "?"
    };
    let mut redirect = found(&format!("{}{sep}loginCode={code}", res.public_url))?;
    // The address carries a sign-in: nothing on the way keeps it.
    message_page::set_no_cache_headers(&mut redirect);
    Ok(redirect)
}

/// The text `data[key]` holds, as `kind`'s Node routes read it: a status
/// page's through its model (`BaseModel.fromJSON`), so as text or in
/// `text_type`'s envelope; a dashboard's or a form's as text alone
/// (`readText`: anything else is no credential).
fn private_field<'a>(
    kind: PrivateResourceKind,
    data: &'a Value,
    key: &str,
    text_type: TextType,
) -> Option<&'a str> {
    match kind {
        PrivateResourceKind::StatusPage => typed_text(data, key, text_type),
        PrivateResourceKind::Dashboard | PrivateResourceKind::Form => field_str(data, key),
    }
}

/// The status page a sign-in names: its id, as text or the `ObjectID` its
/// pages send.
fn status_page_id(data: &Value) -> Result<&str, AuthError> {
    CredentialGuard::assert_present(
        typed_text(data, "statusPageId", TextType::ObjectId),
        "Status Page ID",
        None,
    )
}

/// Status-page email branding and custom SMTP delivery context (#13939).
fn status_page_delivery(details: &PrivateResourceDetails) -> Option<StatusPageEmailDelivery> {
    (details.config.kind == PrivateResourceKind::StatusPage).then(|| StatusPageEmailDelivery {
        status_page_id: details.config.resource_id.clone(),
        logo_url: details.logo_url.clone(),
        smtp_config_id: details.smtp_config_id.clone(),
    })
}

/// Per-resource refusal when a private resource is missing, archived, or turned off (#13939).
fn private_resource_not_found(kind: PrivateResourceKind) -> AuthError {
    match kind {
        PrivateResourceKind::StatusPage => AuthError::BadData("Status Page not found".to_string()),
        PrivateResourceKind::Dashboard => AuthError::NotFound("Dashboard not found".to_string()),
        PrivateResourceKind::Form => AuthError::NotFound(
            "This form is not available. It may have been turned off, or the link may be out of date."
                .to_string(),
        ),
    }
}

/// `kind`'s `resource_id`, when it exists, is active, and asks its visitors to
/// sign in as private users (not public and not master-password protected) (#13939).
async fn sign_in_resource(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    meta: &RequestMeta,
) -> Result<PrivateResourceDetails, AuthError> {
    let details = state
        .store
        .find_private_resource_details(kind, resource_id)
        .await?
        .filter(|d| !d.is_archived)
        .ok_or_else(|| private_resource_not_found(kind))?;
    // Before an address is looked at: a visitor the page itself is closed to signs in nowhere.
    let client_ip = meta.client_ip.as_deref();
    if !ip_allowlist_allows(&details.ip_allowlist, client_ip) {
        return Err(AuthError::Forbidden(match (kind, client_ip) {
            (PrivateResourceKind::Dashboard, Some(ip)) => {
                format!("Your IP address {ip} is blocked from accessing this dashboard.")
            }
            (PrivateResourceKind::Dashboard, None) => {
                "Unable to verify IP address for dashboard access.".to_string()
            }
            _ => "This form can only be opened from an allowed network.".to_string(),
        }));
    }
    if !details.config.require_sign_in || details.has_master_password {
        let message = match kind {
            PrivateResourceKind::StatusPage => {
                "Status Page does not allow private user password authentication."
            }
            PrivateResourceKind::Dashboard => {
                "This dashboard does not ask its visitors to sign in. Open its link to view it."
            }
            PrivateResourceKind::Form => {
                "This form does not ask its visitors to sign in. Open its link to fill it in."
            }
        };
        return Err(AuthError::BadData(message.to_string()));
    }
    Ok(details)
}

/// `kind`'s `resource_id`, when its visitors sign in with a password (#13939).
async fn password_resource(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    meta: &RequestMeta,
) -> Result<PrivateResourceDetails, AuthError> {
    let details = sign_in_resource(state, kind, resource_id, meta).await?;
    if !details.config.allow_password_sign_in {
        let message = match kind {
            PrivateResourceKind::StatusPage => {
                "Status Page supports authentication by SSO. You cannot use email and password for authentication."
            }
            PrivateResourceKind::Dashboard => {
                "This dashboard signs its visitors in with single sign-on only. Use Sign in with SSO."
            }
            PrivateResourceKind::Form => {
                "This form signs its visitors in with single sign-on only. Use Sign in with SSO."
            }
        };
        return Err(AuthError::BadData(message.to_string()));
    }
    Ok(details)
}

async fn private_login_common(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    data: &Value,
    meta: &RequestMeta,
) -> Result<Response, AuthError> {
    password_resource(state, kind, resource_id, meta).await?;
    let email = CredentialGuard::assert_present(
        private_field(kind, data, "email", TextType::Email),
        "Email",
        None,
    )?;
    let password = present_password(private_field(
        kind,
        data,
        "password",
        TextType::HashedString,
    ))?;
    let user_opt = state
        .store
        .find_private_user_by_email(kind, resource_id, email)
        .await?;
    let Some(user) = user_opt.filter(|u| !u.password_hash.is_empty()) else {
        PasswordHash::spend_verification_time(
            password,
            &state.config.encryption_secret,
            state.config.previous_encryption_secret.as_deref(),
        )?;
        return Err(AuthError::BadData(
            "That email and password do not match.".to_string(),
        ));
    };
    let outcome = PasswordHash::verify_with_rotation(
        password,
        &user.password_hash,
        user.password_salt.as_deref(),
        &state.config.encryption_secret,
        state.config.previous_encryption_secret.as_deref(),
    )?;
    if !outcome.matched {
        return Err(AuthError::BadData(
            "That email and password do not match.".to_string(),
        ));
    }
    if outcome.needs_upgrade {
        let user_id = user.id.as_str();
        let stored_hash = user.password_hash.as_str();
        let stored_salt = user.password_salt.as_deref();
        store_password_again(state, password, |hash, salt| async move {
            let store = state.store.as_ref();
            store
                .upgrade_private_user_password_hash(
                    kind,
                    user_id,
                    stored_hash,
                    stored_salt,
                    &hash,
                    &salt,
                )
                .await
        })
        .await;
    }
    issue_private_session_response(
        state,
        kind,
        resource_id,
        &user,
        None,
        true,
        meta.cookie_protocol,
    )
    .await
}

/// Signs `user` in to `kind`'s `resource_id`: a new session, its cookies,
/// and the answer Node's route gives ([`private_user_answer`]), carrying
/// the access token when `answers_token` (a status page's password sign-in).
async fn issue_private_session_response(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    user: &PrivateUserRecord,
    sso_binding: Option<PrivateSsoBinding>,
    answers_token: bool,
    cookie_protocol: HttpProtocol,
) -> Result<Response, AuthError> {
    let session = state
        .store
        .create_private_session_with_sso(kind, resource_id, &user.id, sso_binding)
        .await?;
    let refresh_ttl = (session.expires_at - Utc::now()).num_seconds().max(60);
    let (access_token, cookies) = build_private_tokens_and_cookies(
        state,
        kind,
        resource_id,
        user,
        &session,
        refresh_ttl,
        cookie_protocol,
    )?;
    if kind == PrivateResourceKind::StatusPage {
        InvitationEmailWindow::end_for_status_page(&*state.challenges, resource_id, &user.email)
            .await;
    }
    let token = answers_token.then_some(access_token.as_str());
    let answer = private_user_answer(kind, user, token);
    Ok(json_with_cookies(StatusCode::OK, answer, &cookies))
}

/// What a private sign-in answers, as Node's routes answer it: a status
/// page's private user (`StatusPagePrivateUser`'s `_id`, `email`,
/// `statusPageId` and `projectId`, as `BaseModel.toJSON` writes them), with
/// `token` in `_miscData` when there is one; a dashboard's or a form's
/// address alone. The tokens themselves travel in the cookies.
fn private_user_answer(
    kind: PrivateResourceKind,
    user: &PrivateUserRecord,
    token: Option<&str>,
) -> Value {
    match kind {
        PrivateResourceKind::StatusPage => {
            let mut answer = json!({
                "_id": user.id,
                "email": typed("Email", &user.email),
                "statusPageId": typed("ObjectID", &user.resource_id),
                "projectId": typed("ObjectID", &user.project_id),
            });
            if let Some(token) = token {
                answer["_miscData"] = json!({ "token": token });
            }
            answer
        }
        PrivateResourceKind::Dashboard | PrivateResourceKind::Form => {
            json!({ "email": user.email })
        }
    }
}

fn build_private_tokens_and_cookies(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    user: &PrivateUserRecord,
    session: &PrivateSessionRecord,
    refresh_ttl: i64,
    cookie_protocol: HttpProtocol,
) -> Result<(String, Vec<BuiltCookie>), AuthError> {
    let key = &state.config.token_signing_key;
    let p = cookie_protocol;
    match kind {
        PrivateResourceKind::StatusPage => {
            let acc = JsonWebToken::sign_status_page_session_token(
                key,
                &StatusPageSessionClaims {
                    user_id: user.id.clone(),
                    email: user.email.clone(),
                    status_page_id: resource_id.to_string(),
                    session_id: session.id.clone(),
                },
                DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS,
                None,
            )?;
            let so = JsonWebToken::sign_status_page_sign_out_token(
                key,
                &StatusPageSignOutClaims {
                    status_page_id: resource_id.to_string(),
                    user_id: user.id.clone(),
                    session_id: session.id.clone(),
                },
                refresh_ttl,
                None,
            )?;
            let cookies = build_status_page_session_cookies(
                resource_id,
                &acc,
                &session.refresh_token,
                &so,
                DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS,
                refresh_ttl,
                p,
            );
            Ok((acc, cookies))
        }
        PrivateResourceKind::Dashboard => {
            let claims = DashboardPrivateUserSessionClaims {
                dashboard_id: resource_id.to_string(),
                user_id: user.id.clone(),
                session_id: session.id.clone(),
            };
            let acc = JsonWebToken::sign_dashboard_private_user_token(
                key,
                &claims,
                JsonWebTokenPurpose::DashboardPrivateUserSession,
                DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS,
                None,
            )?;
            let so = JsonWebToken::sign_dashboard_private_user_token(
                key,
                &claims,
                JsonWebTokenPurpose::DashboardPrivateUserSessionSignOut,
                refresh_ttl,
                None,
            )?;
            let cookies = build_dashboard_private_user_cookies(
                resource_id,
                &acc,
                &session.refresh_token,
                &so,
                DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS,
                refresh_ttl,
                p,
            );
            Ok((acc, cookies))
        }
        PrivateResourceKind::Form => {
            let claims = FormPrivateUserSessionClaims {
                form_id: resource_id.to_string(),
                user_id: user.id.clone(),
                session_id: session.id.clone(),
            };
            let acc = JsonWebToken::sign_form_private_user_token(
                key,
                &claims,
                JsonWebTokenPurpose::FormPrivateUserSession,
                DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS,
                None,
            )?;
            let so = JsonWebToken::sign_form_private_user_token(
                key,
                &claims,
                JsonWebTokenPurpose::FormPrivateUserSessionSignOut,
                refresh_ttl,
                None,
            )?;
            let cookies = build_form_private_user_cookies(
                resource_id,
                &acc,
                &session.refresh_token,
                &so,
                DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS,
                refresh_ttl,
                p,
            );
            Ok((acc, cookies))
        }
    }
}

/// Node's private refresh routes (`/refresh-token/:statuspageid` and the
/// dashboard's and form's `/private-user/refresh-token/:id`): the refresh
/// token from the page's own cookie only. Each refusal ends the session it
/// names where Node's does, for Node's reason, takes the page's session
/// cookies away, and answers 401 in Node's words for that page; a status
/// page's visitor who has entered its master password is answered `{}`.
/// The name of the cookie a visitor's refresh token is kept in.
fn private_refresh_token_cookie(kind: PrivateResourceKind, resource_id: &str) -> String {
    match kind {
        PrivateResourceKind::StatusPage => {
            cookie_names::status_page_refresh_token_cookie(resource_id)
        }
        PrivateResourceKind::Dashboard => {
            cookie_names::dashboard_private_user_refresh_token_cookie(resource_id)
        }
        PrivateResourceKind::Form => {
            cookie_names::form_private_user_refresh_token_cookie(resource_id)
        }
    }
}

async fn private_refresh_common(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    headers: &HeaderMap,
    cookie_protocol: HttpProtocol,
) -> Result<Response, AuthError> {
    let cookies = request_cookies(headers);
    let words = PrivateRefreshWords::of(kind);
    let refuse = |message: &str| {
        let refusal =
            private_refresh_refusal(state, kind, resource_id, &cookies, message, cookie_protocol);
        Ok(refusal)
    };
    let cookie_name = private_refresh_token_cookie(kind, resource_id);
    let Some(token) = cookies.get(&cookie_name).filter(|t| !t.is_empty()) else {
        return refuse(words.signed_out);
    };
    let store = &state.store;
    let now = Utc::now();
    // A status page finds a session that has expired, to end it; a
    // dashboard or form looks only for one that has not.
    let found = store.find_live_private_session(kind, token).await?;
    let is_status_page = kind == PrivateResourceKind::StatusPage;
    let Some(session) = found.filter(|s| is_status_page || s.expires_at > now) else {
        return refuse(words.expired);
    };
    let end = |reason: &'static str| store.end_private_session(kind, &session.id, reason);
    if session.resource_id != resource_id {
        end(words.mismatch_reason).await?;
        return refuse(words.expired);
    }
    if session.expires_at <= now {
        end("Refresh token expired").await?;
        return refuse(words.expired);
    }
    let user = store
        .find_private_user_by_id(kind, &session.user_id)
        .await?;
    // A dashboard's or form's visitor must still be its own.
    let user = user.filter(|u| is_status_page || u.resource_id == resource_id);
    let Some(user) = user else {
        end(words.user_gone_reason).await?;
        return refuse(words.user_gone);
    };
    let Some(session) = store.renew_private_session(kind, &session.id).await? else {
        return refuse(words.expired);
    };
    let refresh_ttl = (session.expires_at - Utc::now()).num_seconds().max(60);
    let (acc, out_cookies) = build_private_tokens_and_cookies(
        state,
        kind,
        resource_id,
        &user,
        &session,
        refresh_ttl,
        cookie_protocol,
    )?;
    let answer = private_user_answer(kind, &user, Some(&acc));
    Ok(json_with_cookies(StatusCode::OK, answer, &out_cookies))
}

/// What Node's private refresh routes say, and the reasons they end a
/// session for, for each kind of page.
#[derive(Debug, Clone, Copy)]
struct PrivateRefreshWords {
    /// No refresh token was sent.
    signed_out: &'static str,
    /// The session has ended, or another page's was sent.
    expired: &'static str,
    /// Why a session sent to another page's route is ended.
    mismatch_reason: &'static str,
    /// Why a session whose visitor is gone is ended.
    user_gone_reason: &'static str,
    /// What a session whose visitor is gone is told.
    user_gone: &'static str,
}

impl PrivateRefreshWords {
    fn of(kind: PrivateResourceKind) -> Self {
        // `DASHBOARD_SESSION_EXPIRED_MESSAGE`, `FORM_SESSION_EXPIRED_MESSAGE`.
        let ended = "Your session has ended. Sign in again.";
        match kind {
            PrivateResourceKind::StatusPage => Self {
                signed_out: "You are signed out. Please sign in again.",
                expired: SESSION_EXPIRED_MESSAGE,
                mismatch_reason: "Status page mismatch",
                user_gone_reason: "User not found",
                user_gone: "Account no longer exists.",
            },
            PrivateResourceKind::Dashboard => Self {
                signed_out: "You are signed out. Sign in to view this dashboard.",
                expired: ended,
                mismatch_reason: "Dashboard mismatch",
                user_gone_reason: "Private user removed",
                user_gone: ended,
            },
            PrivateResourceKind::Form => Self {
                signed_out: "You are signed out. Sign in to open this form.",
                expired: ended,
                mismatch_reason: "Form mismatch",
                user_gone_reason: "Private user removed",
                user_gone: ended,
            },
        }
    }
}

/// A private refresh refused with `message` (`endRefresh`): the page's
/// session cookies taken away, and 401 - or, for a status page whose master
/// password the visitor has entered, `{}` (`respondWithMasterPasswordAccess`).
fn private_refresh_refusal(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    cookies: &BTreeMap<String, String>,
    message: &str,
    cookie_protocol: HttpProtocol,
) -> Response {
    let removed = private_session_removal_cookies(kind, resource_id, cookie_protocol);
    let is_status_page = kind == PrivateResourceKind::StatusPage;
    if is_status_page && has_master_password_access(state, resource_id, cookies) {
        return json_with_cookies(StatusCode::OK, json!({}), &removed);
    }
    let refusal = AuthError::NotAuthenticated(message.to_string());
    attach_cookies(refusal.into_response(), &removed)
}

fn private_session_removal_cookies(
    kind: PrivateResourceKind,
    resource_id: &str,
    protocol: HttpProtocol,
) -> Vec<BuiltCookie> {
    match kind {
        PrivateResourceKind::StatusPage => build_status_page_session_removal(resource_id, protocol),
        PrivateResourceKind::Dashboard => {
            build_dashboard_private_user_removal(resource_id, protocol)
        }
        PrivateResourceKind::Form => build_form_private_user_removal(resource_id, protocol),
    }
}

/// Whether a visitor has entered status page `status_page_id`'s master
/// password (`hasValidMasterPasswordSession`): its cookie holds a signed
/// payload for that page, of the master password's type.
fn has_master_password_access(
    state: &IdentityAppState,
    status_page_id: &str,
    cookies: &BTreeMap<String, String>,
) -> bool {
    let cookie = cookies.get(&cookie_names::status_page_master_password_cookie(
        status_page_id,
    ));
    let key = &state.config.token_signing_key;
    let payload = cookie.and_then(|token| {
        JsonWebToken::decode_json_payload(key, token, DecodeOptions::default()).ok()
    });
    payload.is_some_and(|payload| {
        payload.get("statusPageId").and_then(Value::as_str) == Some(status_page_id)
            && payload.get("type").and_then(Value::as_str) == Some(MASTER_PASSWORD_COOKIE_TYPE)
    })
}

/// What a status page's master password cookie says it is
/// (`MASTER_PASSWORD_COOKIE_IDENTIFIER`).
const MASTER_PASSWORD_COOKIE_TYPE: &str = "status-page-master-password";

/// Ends the session of a status page's, dashboard's or form's visitor, and
/// leaves the browser none of its cookies - a status page's master password
/// among them. A session that could not be ended is answered as a failure,
/// its cookies gone all the same.
async fn private_logout_common(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    headers: &HeaderMap,
    cookie_protocol: HttpProtocol,
) -> Result<Response, AuthError> {
    let mut removed = private_session_removal_cookies(kind, resource_id, cookie_protocol);
    if kind == PrivateResourceKind::StatusPage {
        removed.extend(build_status_page_sign_out_removal(
            resource_id,
            cookie_protocol,
        ));
    }
    let ended = end_private_session_signed_out_of(state, kind, resource_id, headers).await;
    let answer = match ended {
        Ok(()) => (StatusCode::OK, Json(json!({ "loggedOut": true }))).into_response(),
        Err(error) => error.into_response(),
    };
    Ok(attach_cookies(answer, &removed))
}

/// Ends the live session a visitor's sign-out holds: the one its refresh
/// token names, or, when a renewal whose answer never came back gave the
/// session another, the one the sign-out cookie names (#8671).
async fn end_private_session_signed_out_of(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    headers: &HeaderMap,
) -> Result<(), AuthError> {
    let store = &state.store;
    let cookies = request_cookies(headers);
    let refresh_token = cookies
        .get(&private_refresh_token_cookie(kind, resource_id))
        .filter(|token| !token.is_empty());
    if let Some(refresh_token) = refresh_token {
        let session = store.find_live_private_session(kind, refresh_token).await?;
        let session = session.filter(|s| s.resource_id.eq_ignore_ascii_case(resource_id));
        if let Some(session) = session {
            if store.revoke_private_session(&session.id).await? {
                return Ok(());
            }
        }
    }
    if let Some(session_id) = private_session_to_sign_out(state, kind, resource_id, &cookies) {
        store.revoke_private_session(&session_id).await?;
    }
    Ok(())
}

/// The session the sign-out cookie of `kind`'s `resource_id` names, when it
/// is one this server signed for that page.
fn private_session_to_sign_out(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    cookies: &BTreeMap<String, String>,
) -> Option<String> {
    let key = &state.config.token_signing_key;
    let options = DecodeOptions::default();
    let (session_id, signed_for) = match kind {
        PrivateResourceKind::StatusPage => {
            let token = cookies.get(&cookie_names::status_page_sign_out_cookie(resource_id))?;
            let purpose = JsonWebTokenPurpose::StatusPageSessionSignOut;
            let claims: StatusPageSignOutClaims =
                JsonWebToken::decode_typed(key, token, purpose, options).ok()?;
            (claims.session_id, claims.status_page_id)
        }
        PrivateResourceKind::Dashboard => {
            let name = cookie_names::dashboard_private_user_sign_out_cookie(resource_id);
            let purpose = JsonWebTokenPurpose::DashboardPrivateUserSessionSignOut;
            let claims: DashboardPrivateUserSessionClaims =
                JsonWebToken::decode_typed(key, cookies.get(&name)?, purpose, options).ok()?;
            (claims.session_id, claims.dashboard_id)
        }
        PrivateResourceKind::Form => {
            let name = cookie_names::form_private_user_sign_out_cookie(resource_id);
            let purpose = JsonWebTokenPurpose::FormPrivateUserSessionSignOut;
            let claims: FormPrivateUserSessionClaims =
                JsonWebToken::decode_typed(key, cookies.get(&name)?, purpose, options).ok()?;
            (claims.session_id, claims.form_id)
        }
    };
    signed_for
        .eq_ignore_ascii_case(resource_id)
        .then_some(session_id)
}

/// A reset link for the private user of `kind`'s `resource_id` at the
/// address `data` names, if there is one (the forgot-password routes): its
/// token goes into the email alone, and is kept only as Node keeps it - its
/// hash, working for a day. Every address is answered alike, and as fast:
/// the link is made and sent after the answer.
async fn private_forgot_password_common(
    state: &Arc<IdentityAppState>,
    kind: PrivateResourceKind,
    resource_id: &str,
    data: &Value,
    client: &str,
    meta: &RequestMeta,
) -> Result<Response, AuthError> {
    let email = CredentialGuard::assert_present(
        private_field(kind, data, "email", TextType::Email),
        "Email",
        None,
    )?;
    let details = password_resource(state, kind, resource_id, meta).await?;
    // Counted before the token is replaced, so the link in the latest email
    // still works, and before the address is looked up, so a refusal says
    // nothing about who is a private user.
    let message = match kind {
        PrivateResourceKind::StatusPage => MessageKind::StatusPagePasswordReset,
        PrivateResourceKind::Dashboard | PrivateResourceKind::Form => {
            MessageKind::PrivateUserPasswordReset
        }
    };
    state
        .message_limits
        .assert_may_send(client, message, email)
        .await?;
    let user = state
        .store
        .find_private_user_by_email(kind, resource_id, email)
        .await?;
    if let Some(user) = user {
        let (state, origin) = (Arc::clone(state), meta.origin.clone());
        let after_answer = state.after_answer.clone();
        after_answer.run(async move {
            let sent = email_private_password_link(&state, kind, &details, user, &origin).await;
            sent.unwrap_or_else(|error| {
                tracing::error!(%error, "A private user's password link was not sent.");
            });
        });
    }
    Ok(empty_success())
}

/// Emails the private user of `details`' page the link to choose a password,
/// asked for from `origin`.
async fn email_private_password_link(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    details: &PrivateResourceDetails,
    user: PrivateUserRecord,
    origin: &RequestOrigin,
) -> Result<(), AuthError> {
    // Read again: the whole record is written back, and another link may have been made for it
    // since the answer.
    let Some(mut user) = state.store.find_private_user_by_id(kind, &user.id).await? else {
        return Ok(());
    };
    let resource = &details.config;
    let token = Uuid::new_v4().to_string();
    let lifetime = ChronoDuration::days(RESET_PASSWORD_LINK_EXPIRY_DAYS);
    user.reset_password_token = Some(hash_link_token(&token, &state.config.encryption_secret));
    user.reset_password_expires_at = Some(Utc::now() + lifetime);
    let user = state.store.upsert_private_user(user).await?;
    let base = resource.public_url.trim_end_matches('/');
    let (ext_kind, link) = match kind {
        PrivateResourceKind::StatusPage => (
            ExtendedAccountMailKind::StatusPageForgotPassword,
            format!("{base}/reset-password/{token}"),
        ),
        PrivateResourceKind::Dashboard => (
            ExtendedAccountMailKind::PrivateUserForgotPassword,
            format!("{base}/reset-password/{token}"),
        ),
        PrivateResourceKind::Form => {
            let separator = if resource.public_url.contains('?') {
                '&'
            } else {
                '?'
            };
            let url = &resource.public_url;
            let token = encode_uri_component(&token);
            let link = format!("{url}{separator}resetPasswordToken={token}");
            (ExtendedAccountMailKind::PrivateUserForgotPassword, link)
        }
    };
    let subject = format!("Password Reset Request for {}", resource.name);
    state
        .mailer
        .send_extended(ExtendedAccountMail {
            kind: ext_kind,
            to: user.email,
            subject,
            link: Some(link),
            home_url: Some(resource.public_url.clone()),
            resource_name: Some(resource.name.clone()),
            project_id: Some(resource.project_id.clone()),
            origin: Some(origin.to_email_vars(Utc::now())),
            status_page_delivery: status_page_delivery(details),
            sso_projects: Vec::new(),
            has_more_sso_projects: false,
        })
        .await;
    Ok(())
}

/// A new password from a reset link of `kind`'s `resource_id`, while the
/// link works: enforces `NewPasswordRule`, clears both reset and magic-link
/// tokens, revokes all active private sessions, ends any status-page
/// invitation email window, and emails `"Password Changed."` (#13939).
async fn private_reset_password_common(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    data: &Value,
    meta: &RequestMeta,
) -> Result<Response, AuthError> {
    let token = CredentialGuard::assert_present(
        field_str(data, "resetPasswordToken"),
        "Reset password token",
        Some(INCOMPLETE_RESET_LINK_MESSAGE),
    )?;
    let password = present_password(private_field(
        kind,
        data,
        "password",
        TextType::HashedString,
    ))?;
    let details = password_resource(state, kind, resource_id, meta).await?;
    let resource = &details.config;
    let token_hash = hash_link_token(token, &state.config.encryption_secret);
    let mut user = state
        .store
        .find_private_user_by_reset_token(kind, resource_id, &token_hash)
        .await?
        .ok_or_else(|| AuthError::BadData(RESET_LINK_INVALID_MESSAGE.to_string()))?;
    let expires_at = user.reset_password_expires_at;
    if expires_at.is_none_or(|at| has_expired(at, Utc::now())) {
        return Err(AuthError::BadData(RESET_LINK_EXPIRED_MESSAGE.to_string()));
    }
    if let Some(error) = password_validation_error(password) {
        return Err(AuthError::BadData(error.to_string()));
    }
    let salt = PasswordHash::generate_salt();
    user.password_hash = PasswordHash::hash(password, &salt, &state.config.encryption_secret)?;
    user.password_salt = Some(salt);
    user.reset_password_token = None;
    user.reset_password_expires_at = None;
    user.magic_link_token = None;
    user.magic_link_expires_at = None;
    let user = state.store.upsert_private_user(user).await?;
    let _ = state
        .store
        .revoke_all_private_sessions(kind, &user.id, "Password changed")
        .await?;
    if kind == PrivateResourceKind::StatusPage {
        InvitationEmailWindow::end_for_status_page(&*state.challenges, resource_id, &user.email)
            .await;
    }
    let ext_kind = match kind {
        PrivateResourceKind::StatusPage => ExtendedAccountMailKind::StatusPagePasswordChanged,
        PrivateResourceKind::Dashboard | PrivateResourceKind::Form => {
            ExtendedAccountMailKind::PrivateUserPasswordChanged
        }
    };
    state
        .mailer
        .send_extended(ExtendedAccountMail {
            kind: ext_kind,
            to: user.email,
            subject: "Password Changed.".to_string(),
            link: None,
            home_url: Some(resource.public_url.clone()),
            resource_name: Some(resource.name.clone()),
            project_id: Some(resource.project_id.clone()),
            origin: Some(meta.origin.to_email_vars(Utc::now())),
            status_page_delivery: status_page_delivery(&details),
            sso_projects: Vec::new(),
            has_more_sso_projects: false,
        })
        .await;
    Ok(empty_success())
}

async fn private_exchange_code_common(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    data: &Value,
    cookie_protocol: HttpProtocol,
) -> Result<Response, AuthError> {
    let code = CredentialGuard::assert_present(
        field_str(data, "loginCode").or_else(|| field_str(data, "code")),
        "Login Code",
        None,
    )?;
    let stored_payload = state
        .challenges
        .take(&format!("private-login-code-{kind:?}-{resource_id}-{code}"))
        .await?
        .ok_or_else(|| {
            AuthError::BadData("This sign-in link is not valid or has expired.".to_string())
        })?;
    let (user_id, sso_binding) = if let Ok(parsed) = serde_json::from_str::<Value>(&stored_payload)
    {
        if let Some(uid) = parsed.get("userId").and_then(Value::as_str) {
            let binding = parsed
                .get("ssoBinding")
                .and_then(|value| serde_json::from_value::<PrivateSsoBinding>(value.clone()).ok());
            (uid.to_string(), binding)
        } else {
            (stored_payload, None)
        }
    } else {
        (stored_payload, None)
    };
    let user = state
        .store
        .find_private_user_by_id(kind, &user_id)
        .await?
        .ok_or_else(|| AuthError::NotFound("Private user not found.".to_string()))?;
    issue_private_session_response(
        state,
        kind,
        resource_id,
        &user,
        sso_binding,
        false,
        cookie_protocol,
    )
    .await
}

async fn private_sign_in_methods_common(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    meta: &RequestMeta,
) -> Result<Response, AuthError> {
    let details = sign_in_resource(state, kind, resource_id, meta).await?;
    let res = details.config;
    let saml = state.store.list_scoped_saml_providers(resource_id).await?;
    let oidc = state.store.list_scoped_oidc_providers(resource_id).await?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "isPasswordSignInAllowed": res.allow_password_sign_in,
            "samlProviders": saml.iter().map(|p| json!({"_id": p.id, "name": p.name, "description": p.description})).collect::<Vec<_>>(),
            "oidcProviders": oidc.iter().map(|p| json!({"_id": p.id, "name": p.name, "description": p.description})).collect::<Vec<_>>(),
        })),
    )
        .into_response())
}

// StatusPage routes
async fn handle_sp_login(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let sp_id = status_page_id(data)?;
    private_login_common(&state, PrivateResourceKind::StatusPage, sp_id, data, &meta).await
}

async fn handle_sp_logout(
    State(state): State<Arc<IdentityAppState>>,
    Path(sp_id): Path<String>,
    headers: HeaderMap,
    meta: RequestMeta,
) -> Result<Response, AuthError> {
    private_logout_common(
        &state,
        PrivateResourceKind::StatusPage,
        &sp_id,
        &headers,
        meta.cookie_protocol,
    )
    .await
}

async fn handle_sp_refresh(
    State(state): State<Arc<IdentityAppState>>,
    Path(sp_id): Path<String>,
    headers: HeaderMap,
    meta: RequestMeta,
) -> Result<Response, AuthError> {
    private_refresh_common(
        &state,
        PrivateResourceKind::StatusPage,
        &sp_id,
        &headers,
        meta.cookie_protocol,
    )
    .await
}

async fn handle_sp_forgot_password(
    State(state): State<Arc<IdentityAppState>>,
    MessageClient(client): MessageClient,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let sp_id = status_page_id(data)?;
    let kind = PrivateResourceKind::StatusPage;
    private_forgot_password_common(&state, kind, sp_id, data, &client, &meta).await
}

async fn handle_sp_reset_password(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let sp_id = status_page_id(data)?;
    private_reset_password_common(&state, PrivateResourceKind::StatusPage, sp_id, data, &meta).await
}

/// The status page `sp_id`, when it offers sign-in links
/// (`getMagicLinkRefusalFor`, #13939).
async fn magic_link_status_page(
    state: &IdentityAppState,
    sp_id: &str,
) -> Result<PrivateResourceDetails, AuthError> {
    let refused = |message: &str| AuthError::BadData(message.to_string());
    let details = state
        .store
        .find_private_resource_details(PrivateResourceKind::StatusPage, sp_id)
        .await?
        .filter(|d| !d.is_archived)
        .ok_or_else(|| refused("Status Page not found"))?;
    if !details.config.require_sign_in || details.has_master_password {
        return Err(refused(STATUS_PAGE_MAGIC_LINK_NOT_AVAILABLE_MESSAGE));
    }
    if !details.config.allow_password_sign_in {
        return Err(refused(STATUS_PAGE_MAGIC_LINK_SSO_REQUIRED_MESSAGE));
    }
    if !details.config.allow_magic_link_sign_in {
        return Err(refused(STATUS_PAGE_MAGIC_LINK_TURNED_OFF_MESSAGE));
    }
    Ok(details)
}

/// A sign-in link for the status page's private user at the address `data`
/// names, if there is one: its token goes into the email alone, and is kept
/// only as its hash, working for fifteen minutes. Only the newest works.
async fn handle_sp_send_magic_link(
    State(state): State<Arc<IdentityAppState>>,
    MessageClient(client): MessageClient,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let sp_id = status_page_id(data)?;
    let email = request_fields::email(data, "email")?;
    let details = magic_link_status_page(&state, sp_id).await?;
    let limits = &state.message_limits;
    let kind = MessageKind::StatusPageMagicLink;
    limits.assert_may_send(&client, kind, email).await?;
    let user = state
        .store
        .find_private_user_by_email(PrivateResourceKind::StatusPage, sp_id, email)
        .await?;
    if let Some(user) = user {
        let after_answer = state.after_answer.clone();
        after_answer.run(async move {
            let sent = email_status_page_sign_in_link(&state, &details, user, &meta.origin).await;
            sent.unwrap_or_else(|error| {
                tracing::error!(%error, "A private user's sign-in link was not sent.");
            });
        });
    }
    Ok(empty_success())
}

/// Emails the private user of `details`' status page a link that signs them
/// in, asked for from `origin`.
async fn email_status_page_sign_in_link(
    state: &IdentityAppState,
    details: &PrivateResourceDetails,
    user: PrivateUserRecord,
    origin: &RequestOrigin,
) -> Result<(), AuthError> {
    // Read again: the whole record is written back, and another link may have been made for it
    // since the answer.
    let kind = PrivateResourceKind::StatusPage;
    let Some(mut user) = state.store.find_private_user_by_id(kind, &user.id).await? else {
        return Ok(());
    };
    let page = &details.config;
    let token = Uuid::new_v4().to_string();
    let lifetime = ChronoDuration::minutes(MAGIC_LINK_EXPIRY_MINUTES);
    user.magic_link_token = Some(hash_link_token(&token, &state.config.encryption_secret));
    user.magic_link_expires_at = Some(Utc::now() + lifetime);
    let user = state.store.upsert_private_user(user).await?;
    let base = page.public_url.trim_end_matches('/');
    let link = format!("{base}/magic-link-login/{token}");
    let subject = format!("Sign in to {}", page.name);
    state
        .mailer
        .send_extended(ExtendedAccountMail {
            kind: ExtendedAccountMailKind::StatusPageMagicLink,
            to: user.email,
            subject,
            link: Some(link),
            home_url: Some(page.public_url.clone()),
            resource_name: Some(page.name.clone()),
            project_id: Some(page.project_id.clone()),
            origin: Some(origin.to_email_vars(Utc::now())),
            status_page_delivery: status_page_delivery(details),
            sso_projects: Vec::new(),
            has_more_sso_projects: false,
        })
        .await;
    Ok(())
}

/// Signs in the status page's private user whose live sign-in link `token`
/// is, spending it (`consumeMagicLinkToken`).
async fn handle_sp_login_magic_link(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path(sp_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    if !is_hyphenated_uuid(&sp_id) {
        return Err(AuthError::BadData(
            "A valid Status Page ID is required.".to_string(),
        ));
    }
    let invalid = || AuthError::BadData(MAGIC_LINK_INVALID_MESSAGE.to_string());
    let token = field_str(payload_data(&body), "token")
        .filter(|token| is_hyphenated_uuid(token))
        .ok_or_else(invalid)?;
    magic_link_status_page(&state, &sp_id).await?;
    let token_hash = hash_link_token(token, &state.config.encryption_secret);
    let kind = PrivateResourceKind::StatusPage;
    let user = state
        .store
        .consume_private_user_magic_link(kind, &sp_id, &token_hash, Utc::now())
        .await?
        .ok_or_else(invalid)?;
    issue_private_session_response(
        &state,
        kind,
        &sp_id,
        &user,
        None,
        false,
        meta.cookie_protocol,
    )
    .await
}

async fn handle_sp_exchange_code(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path(sp_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    private_exchange_code_common(
        &state,
        PrivateResourceKind::StatusPage,
        &sp_id,
        payload_data(&body),
        meta.cookie_protocol,
    )
    .await
}

// Dashboard Private User routes
async fn handle_dash_login(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path(dash_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    private_login_common(
        &state,
        PrivateResourceKind::Dashboard,
        &dash_id,
        payload_data(&body),
        &meta,
    )
    .await
}

async fn handle_dash_logout(
    State(state): State<Arc<IdentityAppState>>,
    Path(dash_id): Path<String>,
    headers: HeaderMap,
    meta: RequestMeta,
) -> Result<Response, AuthError> {
    private_logout_common(
        &state,
        PrivateResourceKind::Dashboard,
        &dash_id,
        &headers,
        meta.cookie_protocol,
    )
    .await
}

async fn handle_dash_refresh(
    State(state): State<Arc<IdentityAppState>>,
    Path(dash_id): Path<String>,
    headers: HeaderMap,
    meta: RequestMeta,
) -> Result<Response, AuthError> {
    private_refresh_common(
        &state,
        PrivateResourceKind::Dashboard,
        &dash_id,
        &headers,
        meta.cookie_protocol,
    )
    .await
}

async fn handle_dash_forgot_password(
    State(state): State<Arc<IdentityAppState>>,
    Path(dash_id): Path<String>,
    MessageClient(client): MessageClient,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let kind = PrivateResourceKind::Dashboard;
    let data = payload_data(&body);
    private_forgot_password_common(&state, kind, &dash_id, data, &client, &meta).await
}

async fn handle_dash_reset_password(
    State(state): State<Arc<IdentityAppState>>,
    Path(dash_id): Path<String>,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    private_reset_password_common(
        &state,
        PrivateResourceKind::Dashboard,
        &dash_id,
        data,
        &meta,
    )
    .await
}

async fn handle_dash_exchange_code(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path(dash_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    private_exchange_code_common(
        &state,
        PrivateResourceKind::Dashboard,
        &dash_id,
        payload_data(&body),
        meta.cookie_protocol,
    )
    .await
}

async fn handle_dash_sign_in_methods(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path(dash_id): Path<String>,
) -> Result<Response, AuthError> {
    private_sign_in_methods_common(&state, PrivateResourceKind::Dashboard, &dash_id, &meta).await
}

// Form Private User routes
async fn handle_form_login(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path(form_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    private_login_common(
        &state,
        PrivateResourceKind::Form,
        &form_id,
        payload_data(&body),
        &meta,
    )
    .await
}

async fn handle_form_logout(
    State(state): State<Arc<IdentityAppState>>,
    Path(form_id): Path<String>,
    headers: HeaderMap,
    meta: RequestMeta,
) -> Result<Response, AuthError> {
    private_logout_common(
        &state,
        PrivateResourceKind::Form,
        &form_id,
        &headers,
        meta.cookie_protocol,
    )
    .await
}

async fn handle_form_refresh(
    State(state): State<Arc<IdentityAppState>>,
    Path(form_id): Path<String>,
    headers: HeaderMap,
    meta: RequestMeta,
) -> Result<Response, AuthError> {
    private_refresh_common(
        &state,
        PrivateResourceKind::Form,
        &form_id,
        &headers,
        meta.cookie_protocol,
    )
    .await
}

async fn handle_form_forgot_password(
    State(state): State<Arc<IdentityAppState>>,
    Path(form_id): Path<String>,
    MessageClient(client): MessageClient,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let kind = PrivateResourceKind::Form;
    let data = payload_data(&body);
    private_forgot_password_common(&state, kind, &form_id, data, &client, &meta).await
}

async fn handle_form_reset_password(
    State(state): State<Arc<IdentityAppState>>,
    Path(form_id): Path<String>,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    private_reset_password_common(&state, PrivateResourceKind::Form, &form_id, data, &meta).await
}

async fn handle_form_exchange_code(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path(form_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    private_exchange_code_common(
        &state,
        PrivateResourceKind::Form,
        &form_id,
        payload_data(&body),
        meta.cookie_protocol,
    )
    .await
}

async fn handle_form_sign_in_methods(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path(form_id): Path<String>,
) -> Result<Response, AuthError> {
    private_sign_in_methods_common(&state, PrivateResourceKind::Form, &form_id, &meta).await
}

// ============================================================================
// 7. Authenticated User WebAuthn Registration (`/api/user-webauthn/*`)
// ============================================================================

/// Verifies that `session` has confirmed identity within
/// `REAUTHENTICATION_WINDOW_IN_MINUTES` either via a recent `SignInAgain`
/// recorded on the session (`session.reauthenticated_at`) OR via the shared
/// Valkey/cache confirmation key (`reauthentication:confirmed:<sessionId>`, #13891).
/// Fails closed with `503 ServiceUnavailable` when the confirmation store cannot
/// be reached.
async fn assert_session_reauthenticated(
    state: &IdentityAppState,
    user: &UserRecord,
    session: &UserSessionRecord,
) -> Result<(), AuthError> {
    second_step::assert_may_change_local_sign_in(state.store.as_ref(), user).await?;
    let now = Utc::now();
    if let Some(reauth_at) = session.reauthenticated_at {
        if now - reauth_at <= ChronoDuration::minutes(REAUTHENTICATION_WINDOW_IN_MINUTES) {
            return Ok(());
        }
    }
    match is_reauthentication_confirmed(
        state.challenges.as_ref(),
        &session.id,
        &user.id,
        now.timestamp_millis(),
    )
    .await
    {
        Ok(true) => Ok(()),
        Ok(false) => {
            let mut details = serde_json::Map::new();
            details.insert(
                "refusalCode".to_string(),
                Value::String("reauthentication_required".to_string()),
            );
            details.insert(
                "reauthenticationPurpose".to_string(),
                Value::String("OwnSignIn".to_string()),
            );
            Err(AuthError::Refused {
                message: "Confirm it's you before you change how you sign in, then try again."
                    .to_string(),
                details,
            })
        }
        Err(_) => Err(AuthError::ServiceUnavailable(
            "We could not confirm it's you right now. Try again in a minute.".to_string(),
        )),
    }
}

async fn handle_webauthn_gen_reg_options(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, AuthError> {
    let (user, session) = authenticate_session(&state, &headers).await?;
    assert_session_reauthenticated(&state, &user, &session).await?;
    let is_passkey = body
        .as_ref()
        .and_then(|Json(v)| v.get("isPasskey").and_then(Value::as_bool))
        .unwrap_or(false);
    let existing = state.store.list_webauthn_credentials(&user.id).await?;
    let (options, challenge) = generate_registration_options(
        state.challenges.as_ref(),
        &state.rp,
        &user.id,
        &user.email,
        &user.name,
        is_passkey,
        &existing,
    )
    .await?;
    Ok((
        StatusCode::OK,
        Json(json!({ "options": options, "challenge": challenge })),
    )
        .into_response())
}

async fn handle_webauthn_verify_reg(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let (user, session) = authenticate_session(&state, &headers).await?;
    assert_session_reauthenticated(&state, &user, &session).await?;
    let data = payload_data(&body);
    let payload = RegistrationResponsePayload::from_browser_json(&data["credential"])
        .ok_or_else(|| AuthError::BadData("Invalid registration payload.".to_string()))?;
    let (cred_id, cose_bytes, counter, is_passkey) =
        verify_registration_response(state.challenges.as_ref(), &state.rp, &user.id, &payload)
            .await?;

    state
        .store
        .save_webauthn_credential(StoredWebAuthnCredential {
            id: Uuid::new_v4().to_string(),
            user_id: user.id.clone(),
            credential_id: URL_SAFE_NO_PAD.encode(cred_id),
            public_key_cose_b64: URL_SAFE_NO_PAD.encode(cose_bytes),
            counter,
            is_passkey,
            name: field_str(data, "name")
                .unwrap_or("Security Key")
                .to_string(),
            transports: payload.transports,
        })
        .await?;

    let backup_codes = backup_codes_if_none(&state, &user, &meta.origin).await?;

    Ok((StatusCode::OK, Json(json!({ "backupCodes": backup_codes }))).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two sign-ins that both found one live link: only the first to spend
    /// it signs in (`consumeMagicLinkToken`'s conditional update).
    #[tokio::test]
    async fn a_link_two_sign_ins_found_is_spent_by_one() -> Result<(), AuthError> {
        let store = InMemoryIdentityStore::new();
        let token = "0f8e2c3a-4b5d-4e6f-8a7b-9c0d1e2f3a4b";
        let user = UserRecord {
            id: "6f1e2d3c-4b5a-4968-8776-655443322110".to_string(),
            email: "ada@example.com".to_string(),
            name: "Ada".to_string(),
            timezone: None,
            clock_format: None,
            profile_pic_id: None,
            password_hash: String::new(),
            password_salt: None,
            is_password_generated: false,
            is_email_verified: false,
            is_blocked: false,
            is_master_admin: false,
            enable_two_factor_auth: false,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: Some(hash_link_token(token, "secret")),
            magic_link_expires_at: Some(Utc::now() + ChronoDuration::minutes(15)),
        };
        let (mut first, mut second) = (user.clone(), user.clone());
        store.upsert_user(user).await?;
        spend_link_in(&store, "secret", &mut first, token).await?;
        // The link proved the address, and the account says so.
        let kept = store.find_user_by_id(&first.id).await?;
        assert!(kept.is_some_and(|kept| kept.is_email_verified && kept.magic_link_token.is_none()));
        let refused = spend_link_in(&store, "secret", &mut second, token).await;
        let invalid = MAGIC_LINK_INVALID_MESSAGE.to_string();
        assert!(matches!(refused, Err(AuthError::BadData(message)) if message == invalid));

        // A verified account's next link is spent as well.
        let next = "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d";
        first.magic_link_token = Some(hash_link_token(next, "secret"));
        first.magic_link_expires_at = Some(Utc::now() + ChronoDuration::minutes(15));
        store.upsert_user(first.clone()).await?;
        spend_link_in(&store, "secret", &mut first, next).await?;
        assert!(spend_link_in(&store, "secret", &mut first, next)
            .await
            .is_err());
        Ok(())
    }

    #[test]
    fn sso_message_renders_html_for_browser_and_deep_link_for_mobile() {
        let html = sso_message_response(
            SSO_NO_ROOM_TITLE,
            SSO_NO_ROOM_MESSAGE,
            SSO_NO_ROOM_ERROR,
            false,
        );
        assert_eq!(html.status(), StatusCode::OK);
        assert!(html
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.contains("text/html")));

        let mobile = sso_message_response(
            SSO_NO_ROOM_TITLE,
            SSO_NO_ROOM_MESSAGE,
            SSO_NO_ROOM_ERROR,
            true,
        );
        assert_eq!(mobile.status(), StatusCode::FOUND);
        let loc = mobile
            .headers()
            .get(axum::http::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        assert!(loc.starts_with("oneuptime://sso-callback?"));
        assert!(loc.contains("error=sso_project_full"));
    }
}
