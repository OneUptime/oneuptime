//! Core domain logic and Axum HTTP routers (`ou-domain-core`): Projects, Teams, Users,
//! Files, Settings, Monitors, Probes, PacketCapture, Network Devices/Sites/Traffic,
//! and Infrastructure & Cloud Inventory.

pub mod account_emails;
pub mod app_platforms;
pub mod billing_projects;
pub mod claim_set_aside;
pub mod cloud_budgets;
pub mod cloud_connections;
pub mod cloud_cost_groups;
pub mod cloud_cost_reports;
pub mod cloud_costs;
mod cloud_endpoint_names;
pub mod cloud_host_links;
pub mod cloud_live_reads;
pub mod cloud_reads;
pub mod cloud_savings;
pub mod cloud_shared;
pub mod cloud_streams;
pub mod cloud_tags;
pub mod custom_channels;
pub mod custom_domain_certificates;
pub mod custom_domain_routes;
pub mod custom_domains;
pub mod device_address_scope;
pub mod device_management;
pub mod device_monitors;
pub mod file_uploads;
pub mod files_settings;
pub mod github;
pub mod guided_setup_run;
pub mod hooks;
pub mod infra_hooks;
pub mod infra_inventory;
pub mod infra_jobs;
mod invitation_email;
mod js_pattern;
pub mod kubernetes_views;
pub mod live_clients;
pub mod metric_readers;
pub mod monitor_lifecycle;
pub mod monitor_status_hooks;
pub mod monitor_uptime;
pub mod monitors_probes;
pub mod network_alert_policy_engine;
pub mod network_controller;
pub mod network_controller_device_add;
mod network_device_facts;
mod network_device_role;
pub mod network_endpoints;
pub mod network_import;
pub mod network_inventory;
pub mod network_mac_learning;
pub mod network_manufacturer;
pub mod network_naming;
pub mod network_rule_matching;
pub mod network_rules;
pub mod network_site_assignment;
pub mod network_site_rollup;
pub mod network_sites;
#[cfg(any(test, feature = "testkit"))]
pub mod not_served;
pub mod notification_settings;
pub mod openstack_across_products;
mod openstack_ceph;
mod openstack_inventory;
pub mod openstack_investigation;
mod openstack_links;
pub mod openstack_notice_writer;
pub mod openstack_notices;
pub mod openstack_reach;
pub mod pg_store;
pub mod probe_capacity_health;
pub use ou_auth::message_limits;
pub use ou_auth::AuthError as MessageLimitError;
pub use ou_model_hooks::probe_pending_work;
pub mod probe_valkey;
pub mod probe_work_hooks;
pub mod product_feedback;
pub mod project_defaults;
pub mod projects;
pub mod projects_served_again;
pub mod reauthentication;
pub mod retired_cloud_metrics;
pub mod saas_analytics;
pub mod server_config;
mod set_by_environment;
mod set_up_with_record;
pub mod setup_checklist;
pub mod shown_image_access;
pub(crate) mod sign_in_clearing;
pub mod state;
mod system_description;
pub mod telemetry_ingestion_budget;
pub mod telemetry_ingestion_budget_metrics;
pub mod telemetry_search;
pub mod telemetry_usage;
pub mod users;
pub mod welcome_checklist;

pub use custom_domains::{
    CustomDomainCertificateRow, CustomDomainCertificateStatus, CustomDomainDnsCheckResult,
    CustomDomainVerificationResult, DnsRecordCheck, DnsRecordCheckOutcome, DnsRecordType,
    LiveDnsResolver, LiveDomainVerifier,
};
pub use github::{
    CodeHostWebhookProvider, CodeWebhookHandler, ConnectCallbackError, GitHubWebhookHandlingResult,
    LiveGitHubClient, VerifiedCodeHostDelivery, WorkspaceOAuthFlow, BROWSER_BINDING_COOKIE_NAME,
};
pub use live_clients::{LiveCloudConnectionClient, LiveControllerProber};
#[cfg(any(test, feature = "testkit"))]
pub use not_served::NotServed;
pub use pg_store::PgCoreStore;
#[cfg(any(test, feature = "testkit"))]
pub use reauthentication::InMemoryReauthenticationStore;
pub use reauthentication::{
    assert_admin_session_confirmed, CacheReauthenticationStore, ReauthenticationPurpose,
    ReauthenticationStore,
};
pub use server_config::ServerSettings;

pub use state::CloudEndpointName;
pub use state::{AccountChange, BackupCodeSet, ProfilePicture};
pub use state::{
    AcmeChallengeRecord, AiQueryConverter, ApiKeyRecord, AuditLogEntry, AutoImportRuleRecord,
    ChannelStore, CloudConnectionClient, CloudConnectionRecord, CloudEndpointSuggestion,
    CommunityEditionFeatures, ConnectionTestContext, ControllerProber, CoreDomainConfig,
    CoreDomainState, CoreStore, CustomDomainKind, CustomFieldCopier, CustomFieldDefinitionEntry,
    CustomFieldOptionCount, CustomFieldRecordEntry, CustomNotificationChannelRecord, DomainRecord,
    DomainVerifier, EnterpriseFeatures, FailedAttemptIncrement, GitHubAppConfig, GitHubClient,
    GitHubCodeRepositoryRecord, GitHubInstallationRepository, GitHubUserInstallation,
    GlobalConfigState, GlobalConfigStore, GlobalProbeMove, GlobalRunnerRecord,
    HostLogSessionRecord, HostRecord, LegacyChecklistCounts, MemberOnboardingState,
    MonitorGroupRecord, MonitorProbeTelemetry, MonitorRecord, MonitorStatusRecord,
    MonitorStatusTimelineRow, MonitorStore, MonitorTemplateChangeRecord,
    MonitorTemplateChangeSettings, MonitorTemplateRecord, NetworkDeviceRecord,
    NetworkDiscoveryImportRecord, NetworkInventoryStore, NetworkSiteRecord,
    NotificationChannelRecord, NotificationDeletionImpact, OpenStackNoticeRecord,
    PacketCaptureRecord, PasswordRehash, ProbeNotifier, ProbeRecord, ProjectInvoice,
    ProjectNumbering, ProjectPlanLimits, ProjectRecord, ProjectRetentionConfig, ProjectStore,
    ProjectTelemetryLimits, ProjectWelcomeChecklistRow, PushDeviceChange, PushDeviceRecord,
    ResourceAiAgentRecord, SeriesOpenRecord, ServerAlertDestination, ServerEmailLogEntry,
    SettingsChange, SettingsStore, StoredFileRecord, TeamMemberRecord, TeamRecord,
    TelegramChannelRecord, TestableChannelRecord, UserRecord, UserStore, UserTotpAuthenticator,
    UserWebAuthnCredential, VerificationChannelKind, WelcomeChecklistMutation,
    HELP_AND_SUPPORT_FEATURE,
};
#[cfg(any(test, feature = "testkit"))]
pub use state::{
    InMemoryAiQueryConverter, InMemoryCloudConnectionClient, InMemoryControllerProber,
    InMemoryCoreStore, InMemoryDomainVerifier, InMemoryGitHubClient, InMemoryProbeNotifier,
};

use axum::body::Bytes;
use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use ou_base_api::session_token::is_uuid_text;
use ou_base_api::{authenticate_request, AuthRequestInput, MASTER_API_KEY_AUDIT_NAME};
use ou_config::js;
use ou_crypto::{legacy_hash_bare, timing_safe_equal};
use ou_db_pg::{DbError, InteractionProps, UserType, READ_ONLY_CREDENTIAL_MESSAGE};
use ou_runtime::requests::{answer_error, answer_unexplained};
use ou_security::SameOriginRequest;
use ou_wire::{ErrorField, ExceptionCode, HEADER_API_KEY};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use thiserror::Error;
use uuid::Uuid;

/// Unified domain & HTTP error type mapped to OneUptime's exact `ExceptionCode`.
#[derive(Debug, Error)]
pub enum DomainError {
    /// HTTP 400 Bad Data.
    #[error("{0}")]
    BadData(String),
    /// HTTP 400 Bad Data with fields beside the message (Node's
    /// `BadDataExceptionWithDetails`): a refusal's code a client reads in
    /// place of the sentence, and what goes with it.
    #[error("{message}")]
    Refused {
        /// What the person is told.
        message: String,
        /// The fields sent beside it (`refusalCode`, ...).
        details: Map<String, Value>,
    },
    /// HTTP 401 Not Authenticated.
    #[error("{0}")]
    NotAuthenticated(String),
    /// HTTP 402 Payment Required.
    #[error("{0}")]
    PaymentRequired(String),
    /// HTTP 403 Forbidden.
    #[error("{0}")]
    Forbidden(String),
    /// HTTP 404 Not Found.
    #[error("{0}")]
    NotFound(String),
    /// HTTP 405 Tenant Not Found.
    #[error("{0}")]
    TenantNotFound(String),
    /// HTTP 406 SSO Authorization Required.
    #[error("{0}")]
    SsoRequired(String),
    /// HTTP 409 Conflict.
    #[error("{0}")]
    Conflict(String),
    /// HTTP 422 Not Authorized (OneUptime convention).
    #[error("{0}")]
    NotAuthorized(String),
    /// HTTP 429 Too Many Requests.
    #[error("{0}")]
    TooManyRequests(String),
    /// HTTP 429 Too Many Requests carrying a `Retry-After` delay in whole seconds.
    #[error("{message}")]
    TooManyRequestsWithRetryAfter {
        /// Human-readable refusal message.
        message: String,
        /// Whole seconds until the rate-limit window rolls.
        retry_after_secs: u64,
    },
    /// HTTP 500 Internal Server Error, in a developer's words: the answer says that nothing
    /// explains it, and the log says why.
    #[error("{0}")]
    Internal(String),
    /// HTTP 500 Internal Server Error, in words meant for the person.
    #[error("{0}")]
    Failed(String),
    /// HTTP 503 Service Unavailable.
    #[error("{0}")]
    ServiceUnavailable(String),
    /// HTTP 504: the database stopped a read at its time limit
    /// (`QueryTimeoutException`, never 503 or 408).
    #[error("{0}")]
    QueryTimeout(String),
}

/// Whether an account created by email address (team invitation, direct member add, or bulk
/// profile import) starts with a verified email address (`UserService.createByEmail`): verified
/// on self-hosted installations where billing is off, unverified on billing-enabled cloud.
pub const fn is_email_verified_for_new_account_by_email(is_billing_enabled: bool) -> bool {
    !is_billing_enabled
}

impl DomainError {
    /// Returns the exact OneUptime `ExceptionCode`.
    pub const fn exception_code(&self) -> ExceptionCode {
        match self {
            Self::BadData(_) | Self::Refused { .. } => ExceptionCode::BadDataException,
            Self::NotAuthenticated(_) => ExceptionCode::NotAuthenticatedException,
            Self::PaymentRequired(_) => ExceptionCode::PaymentRequiredException,
            Self::Forbidden(_) => ExceptionCode::ForbiddenException,
            Self::NotFound(_) => ExceptionCode::NotFoundException,
            Self::TenantNotFound(_) => ExceptionCode::TenantNotFoundException,
            Self::SsoRequired(_) => ExceptionCode::SsoAuthorizationException,
            Self::Conflict(_) => ExceptionCode::ConflictException,
            Self::NotAuthorized(_) => ExceptionCode::NotAuthorizedException,
            Self::TooManyRequests(_) | Self::TooManyRequestsWithRetryAfter { .. } => {
                ExceptionCode::TooManyRequestsException
            }
            Self::Internal(_) | Self::Failed(_) => ExceptionCode::ServerException,
            Self::ServiceUnavailable(_) => ExceptionCode::ServiceUnavailableException,
            Self::QueryTimeout(_) => ExceptionCode::QueryTimeoutException,
        }
    }

    /// Returns the HTTP status code.
    pub fn status_code(&self) -> StatusCode {
        StatusCode::from_u16(self.exception_code().http_status())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

impl DomainError {
    /// The answer with the error's status and its message in `field`, a refusal's details beside
    /// the message, and `Retry-After` when a rate limit carries one.
    fn into_response_in(self, field: ErrorField) -> Response {
        let retry_after = match &self {
            Self::Internal(why) => return answer_unexplained(why, field),
            Self::TooManyRequestsWithRetryAfter {
                retry_after_secs, ..
            } => Some((*retry_after_secs).max(1)),
            _ => None,
        };
        let details = match &self {
            Self::Refused { details, .. } => Some(details),
            _ => None,
        };
        let message = self.to_string();
        let code = self.exception_code();
        answer_error(code, &message, field, details, retry_after)
    }
}

impl IntoResponse for DomainError {
    /// The message is in `message`.
    fn into_response(self) -> Response {
        self.into_response_in(ErrorField::Message)
    }
}

/// What a route answers whose own refusals have their message in `error`, as an error does that
/// Node's handler passes on; the check of who asks, before it, answers in `message`.
pub(crate) fn refused_in_error(answer: Result<Response, DomainError>) -> Response {
    answer.unwrap_or_else(|refusal| refusal.into_response_in(ErrorField::Error))
}

/// Converts an `ou_auth::AuthError` (such as a `MessageLimits` refusal) into a
/// [`DomainError`], preserving HTTP status and `Retry-After`.
pub(crate) fn domain_error_from_auth(err: ou_auth::AuthError) -> DomainError {
    match err {
        ou_auth::AuthError::Thrown {
            error,
            retry_after_seconds,
        } => match (*error, retry_after_seconds) {
            (ou_auth::AuthError::TooManyRequests(message), Some(retry_after_secs)) => {
                DomainError::TooManyRequestsWithRetryAfter {
                    message,
                    retry_after_secs,
                }
            }
            (other, _) => domain_error_from_auth(other),
        },
        ou_auth::AuthError::TooManyRequests(message) => DomainError::TooManyRequests(message),
        ou_auth::AuthError::ServiceUnavailable(message) => DomainError::ServiceUnavailable(message),
        ou_auth::AuthError::Internal(message) => DomainError::Internal(message),
        other => DomainError::BadData(other.to_string()),
    }
}

/// The field of a refusal's answer that carries its code (Node's
/// `REFUSAL_CODE_FIELD`).
pub const REFUSAL_CODE_FIELD: &str = "refusalCode";

impl From<DbError> for DomainError {
    /// A taken name or value keeps the code a program tells it by, as Node's
    /// `PostgresErrorTranslator` answers a unique violation:
    /// `NameTakenException` (`refusalCode: "name_taken"`) when the index
    /// holds a name, else `ValueTakenException` (`"value_taken"`, with the
    /// `field` when the index holds one beside the project).
    fn from(err: DbError) -> Self {
        match err {
            DbError::ReauthenticationRequired { message, purpose } => Self::Refused {
                message,
                details: Map::from_iter([
                    (
                        REFUSAL_CODE_FIELD.to_string(),
                        Value::from("reauthentication_required"),
                    ),
                    ("reauthenticationPurpose".to_string(), Value::from(purpose)),
                ]),
            },
            DbError::NameTaken { message, .. } => Self::Refused {
                message,
                details: Map::from_iter([(
                    REFUSAL_CODE_FIELD.to_string(),
                    Value::from("name_taken"),
                )]),
            },
            DbError::ValueTaken { message, field, .. } => {
                let mut details =
                    Map::from_iter([(REFUSAL_CODE_FIELD.to_string(), Value::from("value_taken"))]);
                // ou-db-pg names the field when the index holds one beside the project.
                if let Some(field) = field {
                    details.insert("field".to_string(), Value::from(field));
                }
                Self::Refused { message, details }
            }
            DbError::BadData(m) => Self::BadData(m),
            DbError::NotAuthenticated(m) => Self::NotAuthenticated(m),
            DbError::PaymentRequired(m) => Self::PaymentRequired(m),
            DbError::Forbidden(m) => Self::Forbidden(m),
            DbError::NotFound(m) => Self::NotFound(m),
            DbError::TenantNotFound(m) => Self::TenantNotFound(m),
            DbError::SsoRequired(m) => Self::SsoRequired(m),
            DbError::Conflict(m) => Self::Conflict(m),
            DbError::NotAuthorized(m) => Self::NotAuthorized(m),
            DbError::TooManyRequestsWithRetryAfter {
                message,
                retry_after_secs,
            } => Self::TooManyRequestsWithRetryAfter {
                message,
                retry_after_secs,
            },
            DbError::TooManyRequests(m) => Self::TooManyRequests(m),
            DbError::Database(m) | DbError::DatabaseRefusal(m) => Self::Internal(m),
            DbError::Failed(m) => Self::Failed(m),
            DbError::ServiceUnavailable(m) => Self::ServiceUnavailable(m),
            DbError::QueryTimeout(m) => Self::QueryTimeout(m),
        }
    }
}

/// A cryptographic primitive that failed on input the crate built itself (a
/// password hash, say) is the server's fault, never the caller's.
impl From<ou_crypto::CryptoError> for DomainError {
    fn from(err: ou_crypto::CryptoError) -> Self {
        Self::Internal(err.to_string())
    }
}

/// Builds the `/api`-relative router containing all Wave 1 & Wave 2 custom HTTP routes.
#[cfg(any(test, feature = "testkit"))]
pub fn build_api_router(state: Arc<CoreDomainState>) -> Router {
    build_api_subrouter().with_state(state)
}

/// Builds the complete Axum `Router`:
/// - All Wave 1 & Wave 2 routes mounted under `/api`
/// - `IPWhitelistAPI`'s `/ip-whitelist` at the root as well, as Node mounts it.
pub fn build_router(state: Arc<CoreDomainState>) -> Router {
    Router::new()
        .nest("/api", build_api_subrouter())
        .merge(files_settings::root_routes())
        .with_state(state)
}

/// Builds the Axum `Router` for the composed app (`ou-app`).
///
/// Identical to [`build_router`] now that `/api/user-webauthn/*` is owned
/// exclusively by `ou-auth` with full CBOR attestation verification.
pub fn build_router_without_webauthn(state: Arc<CoreDomainState>) -> Router {
    build_router(state)
}

fn build_api_subrouter() -> Router<Arc<CoreDomainState>> {
    Router::new()
        .merge(projects::routes())
        .merge(users::routes())
        .merge(files_settings::routes())
        .merge(custom_domain_routes::routes())
        .merge(monitors_probes::routes())
        .merge(network_inventory::routes())
        .merge(cloud_savings::api::routes())
        .merge(welcome_checklist::routes())
        .merge(guided_setup_run::routes())
        .merge(product_feedback::routes())
        .merge(telemetry_usage::routes())
        .merge(telemetry_ingestion_budget::routes())
        .merge(set_by_environment::routes())
}

// ============================================================================
// Common Auth / RBAC / Wire Helpers (matching CommonAPI.ts)
// ============================================================================

/// Authenticates an incoming HTTP request through `ou-base-api`'s exact precedence pipeline.
pub(crate) async fn authenticate(
    state: &CoreDomainState,
    headers: &HeaderMap,
    path_params: HashMap<String, String>,
    query_params: HashMap<String, String>,
    body: Option<Map<String, Value>>,
) -> Result<InteractionProps, DomainError> {
    let input = AuthRequestInput {
        path_params,
        query_params,
        headers: headers.clone(),
        body,
    };
    let props = authenticate_request(state.auth.as_ref(), &input).await?;
    if is_master_api_key(&props) {
        assert_master_api_key_is_current(state, headers).await?;
    }
    Ok(props)
}

/// What a request with a key that is no key is told (Node's
/// `ProjectMiddleware`).
pub const INVALID_API_KEY_MESSAGE: &str = "Invalid API Key";

/// The master API key a request came with is the server's only while it is
/// the key the server keeps now, and on (Node's
/// `ProjectMiddleware.isMasterApiKey`, which reads the stored hash): a key
/// made over or turned off lets nobody in, whatever read it before.
async fn assert_master_api_key_is_current(
    state: &CoreDomainState,
    headers: &HeaderMap,
) -> Result<(), DomainError> {
    let presented = headers.get(HEADER_API_KEY).and_then(|v| v.to_str().ok());
    let config = state.store.get_global_config().await?;
    let is_the_key = config.is_master_api_key_enabled
        && master_api_key_matches(
            presented.unwrap_or_default(),
            config.master_api_key_hash.as_deref().unwrap_or_default(),
            &state.config.encryption_secret,
            state.config.previous_encryption_secret.as_deref(),
        );
    if is_the_key {
        return Ok(());
    }
    Err(DomainError::BadData(INVALID_API_KEY_MESSAGE.to_string()))
}

/// Whether `presented` is the master API key the server keeps as `stored`
/// (Node's `HashedApiKey.matches`, then
/// `RehashOnUse.matchesUnderPreviousSecret`): a uuid, in either case and
/// with any spaces around it, that is the key itself where the key is still
/// stored as it was written, or whose hash under `secret` is what is stored,
/// or, while `ENCRYPTION_SECRET` is rotated, whose hash under the `previous`
/// secret is. Whoever found it under the previous secret first - the
/// resolver - has stored it again under the current one.
fn master_api_key_matches(
    presented: &str,
    stored: &str,
    secret: &str,
    previous: Option<&str>,
) -> bool {
    let presented = js::trim(presented).to_ascii_lowercase();
    let kept = js::trim(stored);
    if !is_uuid_text(&presented) || kept.is_empty() {
        return false;
    }
    if is_uuid_text(kept) {
        return timing_safe_equal(&presented, &kept.to_ascii_lowercase());
    }
    let under = |secret: &str| legacy_hash_bare(&presented, secret);
    timing_safe_equal(&under(secret), kept)
        || previous.is_some_and(|previous| timing_safe_equal(&under(previous), kept))
}

/// How the server keeps an API key, a project's or the master one (Node's
/// `HashedApiKey.hash`): the SHA-256 of the encryption secret and the key,
/// written in lower case. Node finds a key by this digest, so a key made
/// here works there too.
pub fn api_key_hash(key: &str, encryption_secret: &str) -> String {
    legacy_hash_bare(&key.trim().to_ascii_lowercase(), encryption_secret)
}

/// How the server keeps the master API key: as every API key
/// (`api_key_hash`).
pub fn master_api_key_hash(key: &str, encryption_secret: &str) -> String {
    api_key_hash(key, encryption_secret)
}

/// What an anonymous caller is told (Node's
/// `DatabaseCommonInteractionPropsUtil.AUTHENTICATION_REQUIRED_MESSAGE`).
pub const AUTHENTICATION_REQUIRED_MESSAGE: &str =
    "Authentication required. Please sign in to access this resource.";

/// What a caller with no project is told (Node's `CommonAPI.assertTenantScoped`).
pub const PROJECT_ID_REQUIRED_MESSAGE: &str =
    "Project ID is required. Please pass the project ID in the 'tenantid' header.";

/// What a caller that is not a person is told by a route that acts as one
/// (Node's `CommonAPI.assertAuthenticatedUser`).
pub const USER_SESSION_REQUIRED_MESSAGE: &str = "A logged-in user session is required.";

/// What a caller outside the project is told (Node's
/// `CommonAPI.assertAuthenticatedProjectMember` and
/// `assertAuthenticatedProjectPrincipal`).
pub const NOT_AUTHORIZED_FOR_PROJECT_MESSAGE: &str =
    "You are not authorized to access this project's data.";

/// What a read-only project API key is told when it writes. Node has no
/// read-only API keys (only an MCP grant can be read-only), so this one is
/// the Rust server's own.
pub const READ_ONLY_API_KEY_MESSAGE: &str =
    "This credential is read-only and cannot perform write operations.";

/// What a request with no session is told by a master admin's route
/// (Node's `MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware`).
pub const ACCESS_TOKEN_REQUIRED_MESSAGE: &str = "Unauthorized: Access token is required.";

/// What a signed-in person who is not a master admin is told by one.
pub const MASTER_ADMIN_ONLY_MESSAGE: &str =
    "Unauthorized: Only master admins can perform this action.";

/// Rejects anonymous callers with HTTP 401.
pub(crate) fn assert_credentials_present(props: &InteractionProps) -> Result<(), DomainError> {
    if props.is_anonymous() {
        return Err(DomainError::NotAuthenticated(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// Requires a non-anonymous caller scoped to a project (`tenant_id`), returning normalized project ID.
pub(crate) fn assert_tenant_scoped(props: &InteractionProps) -> Result<String, DomainError> {
    assert_credentials_present(props)?;
    props
        .normalized_tenant_id()
        .ok_or_else(|| DomainError::BadData(PROJECT_ID_REQUIRED_MESSAGE.to_string()))
}

/// Rejects cross-site or top-level browser `GET` navigations on legacy cookie-authenticated
/// state-changing `GET` endpoints (which bypass `cookie_csrf_guard` and receive `SameSite=Lax`
/// session cookies on cross-site link/window navigations).
pub(crate) fn assert_safe_cookie_get_mutation(
    headers: &HeaderMap,
    query: &HashMap<String, String>,
) -> Result<(), DomainError> {
    if !SameOriginRequest::has_browser_session_cookie(headers)
        || SameOriginRequest::has_explicit_non_cookie_auth(headers)
    {
        return Ok(());
    }
    let fetch_mode = headers
        .get("sec-fetch-mode")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.trim().to_ascii_lowercase());
    if fetch_mode.as_deref() == Some("navigate") {
        return Err(DomainError::NotAuthorized(
            "Browser navigation requests are not allowed for this action.".to_string(),
        ));
    }
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|authority| format!("http://{authority}").parse::<http::Uri>().ok())
        .and_then(|uri| uri.host().map(str::to_string));
    if SameOriginRequest::is_foreign_page_request_to_host(headers, host.as_deref()) {
        return Err(DomainError::NotAuthorized(
            "Cross-origin requests are not allowed for this action.".to_string(),
        ));
    }
    if let Some(referer) = headers
        .get(header::REFERER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let referer_host = referer
            .parse::<http::Uri>()
            .ok()
            .and_then(|uri| uri.host().map(str::to_string));
        if match (referer_host.as_deref(), host.as_deref()) {
            (Some(r), Some(h)) => !r.eq_ignore_ascii_case(h),
            _ => true,
        } {
            return Err(DomainError::NotAuthorized(
                "Cross-origin requests are not allowed for this action.".to_string(),
            ));
        }
    }
    if query.get("tenantid").is_some_and(|v| !v.trim().is_empty())
        && headers
            .get("tenantid")
            .and_then(|v| v.to_str().ok())
            .is_none_or(|v| v.trim().is_empty())
    {
        return Err(DomainError::NotAuthorized(
            "The tenantid header is required for cookie-authenticated actions.".to_string(),
        ));
    }
    Ok(())
}

/// Requires an interactive authenticated human user (rejects anonymous with 401 and API keys with 422).
pub(crate) fn assert_authenticated_user(props: &InteractionProps) -> Result<String, DomainError> {
    assert_authenticated_user_as(props, USER_SESSION_REQUIRED_MESSAGE)
}

/// [`assert_authenticated_user`], telling a caller that is no person - an API
/// key - the route's own `not_a_user_message` (Node's
/// `CommonAPI.assertAuthenticatedUser(props, notAUserMessage)`). No
/// credentials at all is still the 401 its client refreshes a session on.
pub(crate) fn assert_authenticated_user_as(
    props: &InteractionProps,
    not_a_user_message: &str,
) -> Result<String, DomainError> {
    assert_credentials_present(props)?;
    props
        .user_id
        .clone()
        .filter(|u| props.user_type != UserType::Api && !u.trim().is_empty())
        .ok_or_else(|| DomainError::NotAuthorized(not_a_user_message.to_string()))
}

/// Requires a signed-in human member of `project_id` (Node's
/// `CommonAPI.assertAuthenticatedProjectMember`): someone, and a member of
/// the project. Being a master admin makes nobody a member - neither a
/// signed-in master admin of a project they are not in, nor the master API
/// key, which holds no project's permissions. A caller that is no person -
/// a project API key - is told what somebody outside the project is.
pub(crate) fn assert_authenticated_project_member(
    props: &InteractionProps,
    project_id: &str,
) -> Result<String, DomainError> {
    assert_credentials_present(props)?;
    props
        .user_id
        .clone()
        .filter(|u| props.user_type != UserType::Api && !u.trim().is_empty())
        .filter(|_| props.tenant_access(project_id).is_some())
        .ok_or_else(|| DomainError::NotAuthorized(NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string()))
}

/// Whether the caller is a member of `project_id` (Node's
/// `CallerPermission.isProjectMember`): it holds the project's permissions,
/// and is not still to sign in with the project's SSO.
pub(crate) fn is_project_member(props: &InteractionProps, project_id: &str) -> bool {
    props
        .tenant_access(project_id)
        .is_some_and(|access| !access.is_sso_sign_in_awaited)
}

/// Requires a principal of `project_id` (Node's
/// `CommonAPI.assertAuthenticatedProjectPrincipal`): a member of the
/// project or one of its API keys. Being a master admin makes nobody a
/// principal of a project they are not in.
pub(crate) fn assert_authenticated_project_principal(
    props: &InteractionProps,
    project_id: &str,
) -> Result<(), DomainError> {
    assert_credentials_present(props)?;
    if props.tenant_access(project_id).is_none() {
        return Err(DomainError::NotAuthorized(
            NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// Requires a caller who reads `project_id`'s records with their own props,
/// as a Node route that reads them through its ORM does: a principal of the
/// project, or a master admin, whose reads the ORM keeps to the project and
/// asks nothing more of (Node's `BasePermission`).
pub(crate) fn assert_reads_project_records(
    props: &InteractionProps,
    project_id: &str,
) -> Result<(), DomainError> {
    if props.is_master_admin {
        return Ok(());
    }
    assert_authenticated_project_principal(props, project_id)
}

/// Whether the request came with the instance's master API key: a master
/// admin's props under the key's audit name, which no project key's are.
pub(crate) fn is_master_api_key(props: &InteractionProps) -> bool {
    props.is_master_admin && props.api_key_name.as_deref() == Some(MASTER_API_KEY_AUDIT_NAME)
}

/// Requires a master admin's own session (or internal root), as Node's
/// `isAuthorizedMasterAdminMiddleware` does. It reads the access token
/// alone: a request without one (anonymous, a project API key, the master
/// API key) gets 401 "Unauthorized: Access token is required.", and a
/// signed-in person who is not a master admin gets 422. The master API key is
/// refused like any request without an access token: a static key that could
/// set somebody's password or take them off a project would be a headless
/// account takeover, so Node opens only a few reads to it (see
/// [`assert_master_admin_or_master_api_key`]).
pub(crate) fn assert_master_admin(props: &InteractionProps) -> Result<(), DomainError> {
    if is_master_api_key(props) {
        return Err(DomainError::NotAuthenticated(
            ACCESS_TOKEN_REQUIRED_MESSAGE.to_string(),
        ));
    }
    assert_master_admin_or_master_api_key(props)
}

/// Requires a master admin or the instance's master API key (Node's
/// `isAuthorizedMasterAdminOrMasterApiKeyMiddleware`), for the reads Node
/// opens to the key. Anything else falls to the session check, with its
/// words.
pub(crate) fn assert_master_admin_or_master_api_key(
    props: &InteractionProps,
) -> Result<(), DomainError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    if props.user_id.is_none() || props.user_type == UserType::Api {
        return Err(DomainError::NotAuthenticated(
            ACCESS_TOKEN_REQUIRED_MESSAGE.to_string(),
        ));
    }
    Err(DomainError::NotAuthorized(
        MASTER_ADMIN_ONLY_MESSAGE.to_string(),
    ))
}

/// Refuses write operations when the caller holds a read-only credential (e.g. read-only API key or MCP grant).
/// Root writes are the server's own and are let through, as in Node's
/// `DatabaseCommonInteractionPropsUtil.assertCredentialCanWrite`.
pub(crate) fn assert_credential_can_write(props: &InteractionProps) -> Result<(), DomainError> {
    if props.is_read_only_credential && !props.is_root {
        let message = if props.mcp_oauth_grant_id.is_some() {
            READ_ONLY_CREDENTIAL_MESSAGE
        } else {
            READ_ONLY_API_KEY_MESSAGE
        };
        return Err(DomainError::NotAuthorized(message.to_string()));
    }
    Ok(())
}

/// Checks whether the caller holds any of `allowed_permissions` in `project_id`,
/// strictly honoring team `BLOCK` rows (`is_block_permission = true`); a
/// master admin holds them all (Node's `assertPermittedInProject`).
pub(crate) fn holds_any_project_permission(
    props: &InteractionProps,
    project_id: &str,
    allowed_permissions: &[&str],
) -> bool {
    props.is_root || props.is_master_admin || holds_any_of(props, project_id, allowed_permissions)
}

/// Whether the caller themself holds any of `allowed_permissions` in
/// `project_id` (Node's `CallerPermission.holdsAnyOf`, "the rule"): an allow
/// row for one of them, and no block row without labels on any of them - a
/// block on one refuses the question, whatever else is allowed. What the
/// project gave them is all that counts, a master admin's included.
pub(crate) fn holds_any_of(
    props: &InteractionProps,
    project_id: &str,
    allowed_permissions: &[&str],
) -> bool {
    let Some(access) = props.tenant_access(project_id) else {
        return false;
    };
    let is_blocked = access.permissions.iter().any(|row| {
        row.is_block_row()
            && !row.has_labels()
            && allowed_permissions.contains(&row.permission.as_str())
    });
    let is_allowed = access
        .permissions
        .iter()
        .any(|row| row.is_allow_row() && allowed_permissions.contains(&row.permission.as_str()));
    !is_blocked && is_allowed
}

/// Enforces `holds_any_project_permission`, returning `422 NotAuthorized` with `message` on refusal.
pub(crate) fn assert_permitted_in_project(
    props: &InteractionProps,
    project_id: &str,
    allowed_permissions: &[&str],
    message: &str,
) -> Result<(), DomainError> {
    assert_credentials_present(props)?;
    if holds_any_project_permission(props, project_id, allowed_permissions) {
        return Ok(());
    }
    Err(DomainError::NotAuthorized(message.to_string()))
}

/// A check of the person's rights that a route refuses in its own words:
/// a refusal for want of a permission or of a plan becomes `message`, as
/// Node's runners refuse (`isRefusalOfThePerson`); anything else stays.
pub(crate) fn refused_as(result: Result<(), DbError>, message: &str) -> Result<(), DomainError> {
    match result {
        Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => {
            Err(DomainError::NotAuthorized(message.to_string()))
        }
        other => Ok(other?),
    }
}

/// Parses and canonicalizes a UUID parameter.
pub(crate) fn parse_uuid(raw: &str, err_msg: &str) -> Result<String, DomainError> {
    Uuid::parse_str(raw.trim())
        .map(|u| u.to_string())
        .map_err(|_| DomainError::BadData(err_msg.to_string()))
}

/// The transport peer's address, when the server is served with connect
/// info: the client a request's address falls back to when
/// `X-Forwarded-For` holds fewer entries than the trusted proxies write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClientPeer(pub(crate) Option<IpAddr>);

impl<S: Send + Sync> FromRequestParts<S> for ClientPeer {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Infallible> {
        let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>();
        Ok(Self(peer.map(|ConnectInfo(address)| address.ip())))
    }
}

/// The client a request came from, as the rate limits count it (Node's
/// `IdentityRateLimit.resolveClientIp`): "unknown" when it cannot be told.
pub(crate) fn client_ip(
    state: &CoreDomainState,
    headers: &HeaderMap,
    peer: Option<IpAddr>,
) -> String {
    ou_security::ClientIp(state.client_ip.resolve(headers, peer))
        .as_rate_limit_key()
        .to_string()
}

/// Parses an optional JSON object body (`{}` if body is empty).
pub(crate) fn parse_json_object(body: &Bytes) -> Result<Map<String, Value>, DomainError> {
    if body.is_empty() {
        return Ok(Map::new());
    }
    let val: Value = serde_json::from_slice(body)
        .map_err(|_| DomainError::BadData("Invalid JSON request body.".to_string()))?;
    match val {
        Value::Object(map) => Ok(map),
        _ => Err(DomainError::BadData(
            "Request body must be a JSON object.".to_string(),
        )),
    }
}

/// Builds a JSON response with `Cache-Control: no-store`.
pub(crate) fn no_store_json(status: StatusCode, value: Value) -> Response {
    let mut resp = (status, Json(value)).into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// Builds a JSON response with full no-cache headers, the three Node's
/// `Response.setNoCacheHeaders` sends.
pub(crate) fn no_cache_json(value: Value) -> Response {
    let mut resp = (StatusCode::OK, Json(value)).into_response();
    let headers = resp.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(header::EXPIRES, HeaderValue::from_static("0"));
    resp
}

/// Extracts the last 4 characters of a generated secret as its non-sensitive display hint
/// (the whole value when it is 4 characters or fewer).
pub(crate) fn secret_hint(secret_value: &str) -> String {
    let chars: Vec<char> = secret_value.chars().collect();
    chars[chars.len().saturating_sub(4)..].iter().collect()
}

/// Generates a fresh random UUID string suitable for API keys or tokens.
pub(crate) fn generate_random_secret_uuid() -> String {
    Uuid::new_v4().to_string()
}

/// Puts this crate's jobs on the worker's executors: the inventories' (`infra_jobs`), the
/// cloud budgets' and commitments' (`cloud_budgets`), the cloud savings' (`cloud_savings`),
/// the cost reports' (`cloud_cost_reports`), the cost groups' (`cloud_cost_groups`), the
/// required tags' (`cloud_tags`), the moves off the metrics clouds deprecate
/// (`retired_cloud_metrics`), the telemetry ingestion budgets' metrics
/// (`telemetry_ingestion_budget_metrics`), what a change of a monitor left open
/// (`monitor_lifecycle`), what a device management connection that is off or deleted did
/// (`device_management`), what could not be done of a delivery of the GitHub App (`github`) and
/// what somebody who left a project left behind there (`project_defaults`).
pub fn register_executors(
    registry: &mut ou_workers::catalog::DomainExecutorRegistry,
    deps: &ou_workers::ExecutorDeps,
) {
    infra_jobs::register_executors(registry, deps);
    cloud_budgets::register_executors(registry, deps);
    cloud_savings::register_executors(registry, deps);
    cloud_cost_reports::register_executors(registry, deps);
    cloud_cost_groups::job::register_executors(registry, deps);
    cloud_tags::register_executors(registry, deps);
    retired_cloud_metrics::register_executors(registry, deps);
    telemetry_ingestion_budget_metrics::register_executors(registry, deps);
    monitor_lifecycle::register_executors(registry, deps);
    device_management::gone::register_executors(registry, deps);
    github::installation_repositories::register_executors(registry, deps);
    project_defaults::register_executors(registry, deps);
}

#[cfg(test)]
mod master_api_key_tests {
    use super::*;

    #[test]
    fn master_api_key_matches_trims_stored_hash_under_previous_secret() {
        let key = "12345678-1234-4123-8123-123456789abc";
        let old_secret = "old-encryption-secret";
        let new_secret = "new-encryption-secret";
        let old_hash = api_key_hash(key, old_secret);
        let padded_old_hash = format!("  {old_hash}\n");

        assert!(master_api_key_matches(
            &format!("  {}  ", key.to_ascii_uppercase()),
            &padded_old_hash,
            new_secret,
            Some(old_secret),
        ));
        assert!(!master_api_key_matches(
            key,
            &padded_old_hash,
            new_secret,
            Some("wrong-previous-secret"),
        ));
        assert!(!master_api_key_matches(
            key,
            &padded_old_hash,
            new_secret,
            None,
        ));
    }

    #[test]
    fn domain_error_from_db_error_preserves_refusal_codes_and_statuses() {
        let reauth = DomainError::from(DbError::ReauthenticationRequired {
            message: "Confirm password".to_string(),
            purpose: "DeleteProject".to_string(),
        });
        assert!(matches!(
            reauth,
            DomainError::Refused { ref message, ref details }
            if message == "Confirm password"
                && details.get(REFUSAL_CODE_FIELD) == Some(&Value::from("reauthentication_required"))
                && details.get("reauthenticationPurpose") == Some(&Value::from("DeleteProject"))
        ));

        let name_taken = DomainError::from(DbError::NameTaken {
            message: "Duplicate name".to_string(),
            key_columns: vec!["name".to_string()],
            constraint: Some("uniq_name".to_string()),
            taken_by: None,
        });
        assert!(matches!(
            name_taken,
            DomainError::Refused { ref details, .. }
            if details.get(REFUSAL_CODE_FIELD) == Some(&Value::from("name_taken"))
        ));

        let val_taken = DomainError::from(DbError::ValueTaken {
            message: "Duplicate slug".to_string(),
            key_columns: vec!["slug".to_string()],
            field: Some("slug".to_string()),
            constraint: None,
            taken_by: None,
        });
        assert!(matches!(
            val_taken,
            DomainError::Refused { ref details, .. }
            if details.get(REFUSAL_CODE_FIELD) == Some(&Value::from("value_taken"))
                && details.get("field") == Some(&Value::from("slug"))
        ));

        let val_no_field = DomainError::from(DbError::ValueTaken {
            message: "Dup".to_string(),
            key_columns: Vec::new(),
            field: None,
            constraint: None,
            taken_by: None,
        });
        assert!(matches!(
            val_no_field,
            DomainError::Refused { ref details, .. } if !details.contains_key("field")
        ));

        assert!(matches!(
            DomainError::from(DbError::PaymentRequired("pay".to_string())),
            DomainError::PaymentRequired(_)
        ));
        assert!(matches!(
            DomainError::from(DbError::TenantNotFound("missing".to_string())),
            DomainError::TenantNotFound(_)
        ));
        assert!(matches!(
            DomainError::from(DbError::SsoRequired("sso".to_string())),
            DomainError::SsoRequired(_)
        ));
        assert!(matches!(
            DomainError::from(DbError::TooManyRequestsWithRetryAfter {
                message: "slow".to_string(),
                retry_after_secs: 30,
            }),
            DomainError::TooManyRequestsWithRetryAfter {
                retry_after_secs: 30,
                ..
            }
        ));
        assert!(matches!(
            DomainError::from(DbError::QueryTimeout("timeout".to_string())),
            DomainError::QueryTimeout(_)
        ));
        assert!(matches!(
            DomainError::from(DbError::ServiceUnavailable("down".to_string())),
            DomainError::ServiceUnavailable(_)
        ));
    }

    #[test]
    fn cookie_get_mutation_guard_blocks_cross_site_navigations_and_query_only_tenantid() {
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, HeaderValue::from_static("user-token=jwt"));
        headers.insert(header::HOST, HeaderValue::from_static("app.example.com"));
        headers.insert("tenantid", HeaderValue::from_static("proj-1"));

        // Same-origin XHR/fetch with tenantid header succeeds.
        let mut same_origin = headers.clone();
        same_origin.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
        same_origin.insert("sec-fetch-mode", HeaderValue::from_static("cors"));
        assert!(assert_safe_cookie_get_mutation(&same_origin, &HashMap::new()).is_ok());

        // Top-level browser navigation is blocked even if same-site.
        let mut nav = headers.clone();
        nav.insert("sec-fetch-mode", HeaderValue::from_static("navigate"));
        assert!(assert_safe_cookie_get_mutation(&nav, &HashMap::new()).is_err());

        // Cross-site Sec-Fetch-Site is blocked.
        let mut cross = headers.clone();
        cross.insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
        assert!(assert_safe_cookie_get_mutation(&cross, &HashMap::new()).is_err());

        // Foreign Referer is blocked.
        let mut foreign_ref = headers.clone();
        foreign_ref.insert(
            header::REFERER,
            HeaderValue::from_static("https://evil.example/link"),
        );
        assert!(assert_safe_cookie_get_mutation(&foreign_ref, &HashMap::new()).is_err());

        // Cookie-auth with ?tenantid= query param only (no tenantid header) is blocked.
        let mut query_only_headers = HeaderMap::new();
        query_only_headers.insert(header::COOKIE, HeaderValue::from_static("user-token=jwt"));
        query_only_headers.insert(header::HOST, HeaderValue::from_static("app.example.com"));
        let mut qp = HashMap::new();
        qp.insert("tenantid".to_string(), "proj-1".to_string());
        assert!(assert_safe_cookie_get_mutation(&query_only_headers, &qp).is_err());

        // Explicit API key auth with ?tenantid= remains permitted.
        let mut api_headers = query_only_headers;
        api_headers.insert("apikey", HeaderValue::from_static("secret-api-key"));
        assert!(assert_safe_cookie_get_mutation(&api_headers, &qp).is_ok());
    }
}
