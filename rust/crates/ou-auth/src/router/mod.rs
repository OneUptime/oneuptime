//! Complete Axum Identity Routers covering:
//! - `/api/identity` (and `/` alias): Auth, Sessions, 2FA, Passkeys, Mobile PKCE, Google/Microsoft
//!   Sign-In, Reseller, First Account, Sign-In Methods, Project SSO Confirmation, SAML Signing Cert,
//!   all 5 SAML scopes (including Project/Global SLO), and all 5 OIDC scopes.
//! - `/status-page/*` and `/api/identity/status-page/*`: StatusPage Private User Auth.
//! - `/api/dashboard/private-user/*`: Public Dashboard Private User Auth.
//! - `/api/form/private-user/*`: Public Form Private User Auth.
//! - `/api/user-webauthn/*`: Authenticated WebAuthn/Passkey Registration.

mod account;
mod global_sso_log;
mod helpers;
mod oidc;
mod private_users;
mod proved_address;
mod refused_addresses;
mod saml;
mod sessions;
mod social;
mod two_factor;

pub use crate::store::*;
pub(crate) use helpers::{posted_fields, refresh_all_permissions};
pub(crate) use proved_address::confirm_proved_address;
pub(crate) use refused_addresses::opening_refusal;
pub(crate) use saml::is_object_id;
pub use sessions::{managing_sso_provider_names, names_on_a_profile, SsoManagedBy};
pub use social::MarketplaceAccount;

use account::*;
use helpers::*;
use oidc::*;
use private_users::*;
use proved_address::{
    arrive, confirm_address_for_project, confirm_address_in, confirm_address_with_app,
    ends_other_ways_in, may_have_a_strangers_password, tell_of_other_ways_in, Gone,
};
use saml::*;
use sessions::*;
use social::*;
use two_factor::*;

use crate::account_links::{
    has_expired, hash_link_token, is_hyphenated_uuid, read_magic_link_token,
    EMAIL_CHANGE_ADDRESS_TAKEN_MESSAGE, INCOMPLETE_RESET_LINK_MESSAGE,
    INCOMPLETE_VERIFICATION_LINK_MESSAGE, MAGIC_LINK_EXPIRY_MINUTES, MAGIC_LINK_INVALID_MESSAGE,
    MAGIC_LINK_TURNED_OFF_MESSAGE, REGISTRATION_LINK_EXPIRY_DAYS, RESET_LINK_EXPIRED_MESSAGE,
    RESET_LINK_INVALID_MESSAGE, RESET_PASSWORD_LINK_EXPIRY_DAYS, SET_PASSWORD_LINK_EXPIRY_DAYS,
    SIGN_UP_PASSWORD_WRONG_MESSAGE, STATUS_PAGE_MAGIC_LINK_NOT_AVAILABLE_MESSAGE,
    STATUS_PAGE_MAGIC_LINK_SSO_REQUIRED_MESSAGE, STATUS_PAGE_MAGIC_LINK_TURNED_OFF_MESSAGE,
    UNVERIFIED_SIGN_IN_MESSAGE, VERIFICATION_EMAIL_RESEND_INVALID_MESSAGE,
    VERIFICATION_LINK_EXPIRED_MESSAGE, VERIFICATION_LINK_INVALID_MESSAGE,
    VERIFY_EMAIL_LINK_EXPIRY_DAYS,
};
use crate::account_mail::{
    mask_email_address, AccountMail, AccountMailKind, AccountMailer, AccountSecurityEvent,
    AccountSecurityMail, BackupCodeUse, EmailAddressChanger, ExtendedAccountMail,
    ExtendedAccountMailKind, NewPassword, SsoSignInProjectLink, StatusPageEmailDelivery,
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
    parse_cookie_header, totp_otp_url, BuiltCookie, CredentialGuard,
    DashboardPrivateUserSessionClaims, DecodeOptions, FormPrivateUserSessionClaims, JsonWebToken,
    JsonWebTokenPurpose, MasterAdminTwoFactorRequirement, PasswordHash, ResellerClaims, SameSite,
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
    complete_oidc_code_exchange_with_name_claim, evaluate_provider_sign_in_gate,
    fetch_oidc_discovery, is_valid_email, read_oidc_discovery, usable_id_token_algorithms,
    verify_oidc_state_cookie, ExistingProviderUser, GoogleSignIn, MicrosoftSignIn,
    MobileSsoExchangeRequest, MobileSsoHandOff, MobileSsoHandOffRequest, MobileSsoSignIn,
    OidcAuthParameters, OidcEmailVerificationGate, OidcHttpFetcher, OidcScope,
    OidcStateCookiePayload, ProviderSignInAccountCheck, ProviderSignInDecision,
    MOBILE_SSO_CODE_TTL, MOBILE_SSO_FLOW_TTL, MOBILE_SSO_HAND_OFF_EXPIRED_ERROR,
    MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE, MOBILE_SSO_HAND_OFF_FAILED_ERROR, OIDC_RESPONSE_REFUSAL,
    OIDC_STATE_COOKIE_TTL_SECONDS, SSO_REQUIRED_SIGN_IN_MESSAGE, SSO_REQUIRED_SIGN_UP_MESSAGE,
};
use crate::passkeys::{
    assert_passkey_origin, build_passkey_login_cookie, challenge_keys,
    generate_passkey_authentication_options, generate_registration_options,
    generate_security_key_authentication_options, is_valid_b64url_32, read_passkey_login_cookie,
    verify_authentication_assertion, verify_registration_response, AuthenticationAssertionPayload,
    ChallengeStore, MobilePasskeyEnrolment, MobilePasskeyExchangeRequest, MobilePasskeyLogin,
    MobilePasskeyRequest, RegistrationResponsePayload, RelyingPartyConfig,
    StoredWebAuthnCredential, UserVerificationPolicy,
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
    create_saml_sign_in_again_request_id, extract_device_info, read_auth_time,
    read_saml_sign_in_again_request_id, read_state_requested_at, request_origin,
    sign_in_again_outcome, EmailReader, RequestDeviceInfo, RequestOrigin, RequestOriginEmailVars,
    SecondFactor, SessionSignIn, SessionSignInAgain, SignInMethod, SignedInFrom,
    TrustedGeoHeaderNames, UserAgentDevice, REAUTHENTICATION_WINDOW_IN_MINUTES,
};
use crate::request_transport::request_cookie_protocol;
use crate::saml::{
    create_saml_request_url, cut_to_account_name, decode_message_base64, encode_uri_component,
    filter_project_teams, is_usable_single_logout_url, verify_saml_response_with_policy,
    GlobalSsoAttachment, GlobalSsoProvisioning, ProjectSsoGateOutcome, ProjectSsoGateReason,
    ProjectSsoGateUser, ProjectSsoIdentityBinding, ProjectSsoSignInGate, SamlAssertionOneTimeUse,
    SamlLogoutMessageKind, SamlProviderKind, SamlServiceProvider, SamlSingleLogout,
    SsoTeamMembershipOutcome, PROJECT_SSO_CONFIRMATION_REQUIRED_ERROR,
    PROJECT_SSO_CONFIRMATION_REQUIRED_MESSAGE, PROJECT_SSO_CONFIRMATION_REQUIRED_TITLE,
    PROJECT_SSO_IDENTITY_MISMATCH_ERROR, PROJECT_SSO_SIGN_IN_REFUSED_ERROR,
    PROJECT_SSO_SIGN_IN_REFUSED_TITLE, SAML_SIGN_OUT_NOT_CONFIRMED_MESSAGE,
    SAML_SIGN_OUT_NOT_CONFIRMED_TITLE, SAML_SIGN_OUT_NOT_SET_UP_MESSAGE,
    SAML_SIGN_OUT_NOT_SET_UP_TITLE, SAML_SIGN_OUT_REQUEST_REFUSED_MESSAGE,
    SAML_SIGN_OUT_REQUEST_REFUSED_TITLE, SAML_STATUS_REQUESTER, SAML_STATUS_RESPONDER,
    SAML_STATUS_SUCCESS,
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
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_config::js;
use ou_db_pg::session_audit::SignInFailureReason;
use ou_db_pg::{PermissionRefreshRelay, PermissionRefresher};
use ou_runtime::app_metrics::access::{count_auth_attempt, AuthMethod};
use ou_security::disposable_email::{domain_of, DISPOSABLE_EMAIL_SIGN_IN_TITLE};
use ou_security::email_domain_blocklist;
use ou_security::{
    build_rate_limit_response, ip_allowlist_allows, CaptchaVerifier, ClientIp,
    IdentityRateLimitBucket, SameOriginRequest,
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

/// Somebody who ticked "Notify me about security patches and new releases" as they signed up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseNewsSubscriber {
    /// Their address.
    pub email: String,
    /// Their name.
    pub name: String,
    /// Their company, where they gave one.
    pub company_name: Option<String>,
    /// Its phone number, where they gave one.
    pub company_phone_number: Option<String>,
}

/// Told in the background of the accounts that people make: no answer waits for it, or fails
/// with it.
#[async_trait]
pub trait UserCreatedObserver: Send + Sync + std::fmt::Debug {
    /// An account was made (for `NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER`, #14691).
    async fn on_user_created(&self, event: CreatedUserEvent);

    /// Whoever asked for release news as they signed up has their account: a new one, or the one
    /// that an invitation had made for them.
    async fn on_release_news_asked(&self, person: ReleaseNewsSubscriber);
}

/// Optional source of the server's custom single sign-on invitation refusal
/// message (`HelpAndSupportSettings.inviteMessage`, #10865).
#[async_trait]
pub trait SsoInviteMessageSource: Send + Sync + std::fmt::Debug {
    /// Returns the server's custom invite message when configured, or `None`
    /// to show the default refusal sentence.
    async fn custom_invite_message(&self) -> Option<String>;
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
    /// Optional source of the server's custom SSO invite refusal message
    /// (`HelpAndSupportSettings.inviteMessage`, #10865).
    pub sso_invite_message_source: Option<Arc<dyn SsoInviteMessageSource>>,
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
        let trusted_geo_headers = TrustedGeoHeaderNames::from_env(&config.environment);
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
            trusted_geo_headers,
            seat_limit_checker: Arc::new(NoSeatLimit),
            wrong_codes: Arc::new(TwoFactorWrongCodes::default()),
            captcha: CaptchaVerifier::new(false, None),
            instance_saml_signing_key: Arc::default(),
            failed_sign_ins: None,
            user_created_observer: None,
            sso_invite_message_source: None,
        })
    }

    /// The same state, reading the server's custom SSO invite refusal message
    /// from `source` (`HelpAndSupportSettings.inviteMessage`, #10865).
    pub fn with_sso_invite_message_source(
        mut self,
        source: Arc<dyn SsoInviteMessageSource>,
    ) -> Self {
        self.sso_invite_message_source = Some(source);
        self
    }

    /// Returns the normalized custom SSO invite message when configured, or
    /// `None` when unset or blank.
    pub(crate) async fn custom_sso_invite_message(&self) -> Option<String> {
        let source = self.sso_invite_message_source.as_ref()?;
        let raw = source.custom_invite_message().await?;
        let normalized = message_page::normalize_invite_message(&raw);
        (!normalized.is_empty()).then_some(normalized)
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

    /// The same for somebody who asked for release news.
    pub(crate) fn notify_release_news_asked(&self, person: ReleaseNewsSubscriber) {
        let Some(observer) = self.user_created_observer.clone() else {
            return;
        };
        self.after_answer.run(async move {
            observer.on_release_news_asked(person).await;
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
        let origin = request_origin(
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
        .route(
            "/reset-password",
            limited(post(handle_reset_password), Bucket::MagicLink),
        )
        .route("/send-magic-link", post(handle_send_magic_link))
        .route(
            "/verify-email",
            limited(post(handle_verify_email), Bucket::MagicLink),
        )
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
            language: None,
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
        // The link proved the address, and the account says so. It had no password to lose.
        assert!(!confirm_address_in(&store, "secret", &mut first).await?);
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
