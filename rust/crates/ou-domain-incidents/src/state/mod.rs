//! Core domain types, error envelopes, authentication/RBAC guards, clocks,
//! storage/provider traits, and in-memory reference implementations for
//! Phase 5 Wave 3 (Incidents, Alerts, Episodes, Postmortems) and Wave 4
//! (On-Call Duty Policies, Schedules, Escalations, Mobile Contract).

mod incident_models;
mod incidents_store;
mod oncall_models;
mod oncall_store;
mod page_messages;
mod providers;

pub use incident_models::*;
pub use incidents_store::*;
pub use oncall_models::*;
pub use oncall_store::*;
pub use page_messages::*;
pub use providers::*;

use crate::call_transcripts::CallTranscripts;
pub use crate::draft_prompts::NoteAudience;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use ou_base_api::{authenticate_request, AuthRequestInput, AuthResolver};
use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::service::AuditEmitter;
use ou_db_pg::{validate_uuid, DbError, InteractionProps, PgService, StepFailure, UserType};
use ou_notifications::twilio_requests::TwilioCallbackChecks;
use ou_runtime::requests::{answer_error, answer_unexplained};
use ou_wire::error::{ErrorField, ExceptionCode};
use parking_lot::RwLock;
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;
use thiserror::Error;

/// Unified error type for Incidents & On-Call domain operations and HTTP routes.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum DomainError {
    /// HTTP 400 Bad Data / Bad Request.
    #[error("{0}")]
    BadData(String),
    /// HTTP 401 Not Authenticated.
    #[error("{0}")]
    NotAuthenticated(String),
    /// HTTP 402 Payment Required (`PaymentRequiredException`).
    #[error("{0}")]
    PaymentRequired(String),
    /// HTTP 403 Forbidden.
    #[error("{0}")]
    Forbidden(String),
    /// HTTP 404 Not Found.
    #[error("{0}")]
    NotFound(String),
    /// HTTP 405 (`TenantNotFoundException`): the project the request names is not there.
    #[error("{0}")]
    TenantNotFound(String),
    /// HTTP 406 (`SsoAuthorizationException`): the project requires SSO sign-in first.
    #[error("{0}")]
    SsoRequired(String),
    /// HTTP 409 Conflict (e.g., stale optimistic concurrency version on `save-layers`).
    #[error("{0}")]
    Conflict(String),
    /// HTTP 422 Not Authorized.
    #[error("{0}")]
    NotAuthorized(String),
    /// HTTP 429 Too Many Requests.
    #[error("{0}")]
    TooManyRequests(String),
    /// HTTP 503 Service Unavailable.
    #[error("{0}")]
    ServiceUnavailable(String),
    /// HTTP 504 (`QueryTimeoutException`): a read stopped at its time limit.
    #[error("{0}")]
    QueryTimeout(String),
    /// HTTP 500 Internal Server Error, in a developer's words: the answer says that nothing
    /// explains it, and the log says why.
    #[error("{0}")]
    Internal(String),
    /// HTTP 500 Internal Server Error, in words meant for the person.
    #[error("{0}")]
    Failed(String),
}

impl DomainError {
    /// Maps this error to OneUptime's exact `ExceptionCode`.
    pub const fn exception_code(&self) -> ExceptionCode {
        match self {
            Self::BadData(_) => ExceptionCode::BadDataException,
            Self::NotAuthenticated(_) => ExceptionCode::NotAuthenticatedException,
            Self::PaymentRequired(_) => ExceptionCode::PaymentRequiredException,
            Self::Forbidden(_) => ExceptionCode::ForbiddenException,
            Self::NotFound(_) => ExceptionCode::NotFoundException,
            Self::TenantNotFound(_) => ExceptionCode::TenantNotFoundException,
            Self::SsoRequired(_) => ExceptionCode::SsoAuthorizationException,
            Self::Conflict(_) => ExceptionCode::ConflictException,
            Self::NotAuthorized(_) => ExceptionCode::NotAuthorizedException,
            Self::TooManyRequests(_) => ExceptionCode::TooManyRequestsException,
            Self::ServiceUnavailable(_) => ExceptionCode::ServiceUnavailableException,
            Self::QueryTimeout(_) => ExceptionCode::QueryTimeoutException,
            Self::Internal(_) | Self::Failed(_) => ExceptionCode::ServerException,
        }
    }

    /// HTTP status code matching `ExceptionCode`.
    pub fn status_code(&self) -> StatusCode {
        StatusCode::from_u16(self.exception_code().http_status())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

impl StepFailure for DomainError {
    fn is_refusal(&self) -> bool {
        !matches!(
            self,
            Self::Conflict(_)
                | Self::TooManyRequests(_)
                | Self::ServiceUnavailable(_)
                | Self::QueryTimeout(_)
                | Self::Internal(_)
                | Self::Failed(_)
        )
    }
}

impl From<DbError> for DomainError {
    fn from(err: DbError) -> Self {
        match err {
            DbError::BadData(m) => Self::BadData(m),
            DbError::ReauthenticationRequired { message, .. }
            | DbError::NameTaken { message, .. }
            | DbError::ValueTaken { message, .. } => Self::BadData(message),
            DbError::NotAuthenticated(m) => Self::NotAuthenticated(m),
            DbError::Forbidden(m) => Self::Forbidden(m),
            DbError::NotFound(m) => Self::NotFound(m),
            DbError::NotAuthorized(m) => Self::NotAuthorized(m),
            DbError::TenantNotFound(m) => Self::TenantNotFound(m),
            DbError::SsoRequired(m) => Self::SsoRequired(m),
            DbError::PaymentRequired(m) => Self::PaymentRequired(m),
            DbError::Conflict(m) => Self::Conflict(m),
            DbError::TooManyRequestsWithRetryAfter { message: m, .. } => Self::TooManyRequests(m),
            DbError::TooManyRequests(m) => Self::TooManyRequests(m),
            DbError::ServiceUnavailable(m) => Self::ServiceUnavailable(m),
            DbError::QueryTimeout(m) => Self::QueryTimeout(m),
            DbError::Database(m) | DbError::DatabaseRefusal(m) => Self::Internal(m),
            DbError::Failed(m) => Self::Failed(m),
        }
    }
}

/// The other way, for what another crate answers with: with the same status, in the same words.
impl From<DomainError> for DbError {
    fn from(error: DomainError) -> Self {
        match error {
            DomainError::BadData(m) => Self::BadData(m),
            DomainError::NotAuthenticated(m) => Self::NotAuthenticated(m),
            DomainError::PaymentRequired(m) => Self::PaymentRequired(m),
            DomainError::Forbidden(m) => Self::Forbidden(m),
            DomainError::NotFound(m) => Self::NotFound(m),
            DomainError::TenantNotFound(m) => Self::TenantNotFound(m),
            DomainError::SsoRequired(m) => Self::SsoRequired(m),
            DomainError::Conflict(m) => Self::Conflict(m),
            DomainError::NotAuthorized(m) => Self::NotAuthorized(m),
            DomainError::TooManyRequests(m) => Self::TooManyRequests(m),
            DomainError::ServiceUnavailable(m) => Self::ServiceUnavailable(m),
            DomainError::QueryTimeout(m) => Self::QueryTimeout(m),
            DomainError::Internal(m) => Self::Database(m),
            DomainError::Failed(m) => Self::Failed(m),
        }
    }
}

impl IntoResponse for DomainError {
    fn into_response(self) -> Response {
        if let Self::Internal(why) = &self {
            return answer_unexplained(why, ErrorField::Message);
        }
        // No domain error carries a retry time, so the answer never has a Retry-After.
        let message = self.to_string();
        let code = self.exception_code();
        answer_error(code, &message, ErrorField::Message, None, None)
    }
}

/// Applies OneUptime's standard no-cache headers to a response.
pub fn apply_no_cache_headers(response: &mut Response) {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate, private"),
    );
    response
        .headers_mut()
        .insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
}

/// JSON response with standard no-cache headers attached.
pub fn json_no_cache<T: Serialize>(value: &T) -> Response {
    let mut resp = (StatusCode::OK, Json(value)).into_response();
    apply_no_cache_headers(&mut resp);
    resp
}

// ============================================================================
// Clock Abstraction
// ============================================================================

/// Pluggable UTC clock for deterministic tests and production execution.
pub trait DomainClock: Send + Sync + fmt::Debug {
    /// Current UTC timestamp.
    fn now(&self) -> DateTime<Utc>;
}

/// Production wall-clock implementation backed by `Utc::now()`.
#[derive(Debug, Default)]
pub struct SystemClock;

impl DomainClock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// A clock set to a moment, that goes on from there: a job that pages many runs writes what it
/// does as done when it did it, not as done when the job began.
#[derive(Debug)]
pub(crate) struct RunningClock {
    set_to: DateTime<Utc>,
    set_at: Instant,
}

impl RunningClock {
    /// Sets a clock to `now`.
    pub(crate) fn set_to(now: DateTime<Utc>) -> Self {
        Self {
            set_to: now,
            set_at: Instant::now(),
        }
    }
}

impl DomainClock for RunningClock {
    fn now(&self) -> DateTime<Utc> {
        self.set_to + chrono::Duration::from_std(self.set_at.elapsed()).unwrap_or_default()
    }
}

/// Controllable clock for deterministic domain & integration tests.
#[derive(Debug)]
pub struct ManualClock {
    current: RwLock<DateTime<Utc>>,
}

impl ManualClock {
    /// Creates a manual clock pinned to `initial`.
    pub fn new(initial: DateTime<Utc>) -> Self {
        Self {
            current: RwLock::new(initial),
        }
    }

    /// Moves the clock to `ts`.
    pub fn set(&self, ts: DateTime<Utc>) {
        *self.current.write() = ts;
    }

    /// Advances the clock by `delta`.
    pub fn advance(&self, delta: chrono::Duration) {
        let mut guard = self.current.write();
        *guard += delta;
    }
}

impl DomainClock for ManualClock {
    fn now(&self) -> DateTime<Utc> {
        *self.current.read()
    }
}

// ============================================================================
// Auth & Permission Helpers (`CommonAPI.ts` + `CallerPermission.ts` Parity)
// ============================================================================

/// Authenticates an Axum HTTP request using `ou-base-api::authenticate_request`.
pub async fn authenticate_http(
    resolver: &dyn AuthResolver,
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
    authenticate_request(resolver, &input)
        .await
        .map_err(DomainError::from)
}

/// Validates and normalizes a UUID string to lowercase, returning `BadData(msg)` on error.
pub fn parse_uuid(raw: &str, msg: &str) -> Result<String, DomainError> {
    let trimmed = raw.trim();
    validate_uuid(trimmed).map_err(|_| DomainError::BadData(msg.to_string()))?;
    Ok(trimmed.to_lowercase())
}

/// What refusing an anonymous caller says (`DatabaseCommonInteractionPropsUtil`).
pub const AUTHENTICATION_REQUIRED_MESSAGE: &str =
    "Authentication required. Please sign in to access this resource.";

pub use ou_db_pg::READ_ONLY_CREDENTIAL_MESSAGE;

/// `ScheduleLayersSave.CONFLICT_MESSAGE`: a save of a schedule's layers made to layers that
/// changed after the caller read them.
pub const SCHEDULE_LAYERS_CONFLICT_MESSAGE: &str = "Someone else changed the layers of this schedule after you opened it, so your changes were not saved. Reload to see their changes, then make yours again.";

/// What refusing a caller with no rights in the request's project says (`CommonAPI`).
const NOT_AUTHORIZED_IN_PROJECT_MESSAGE: &str =
    "You are not authorized to access this project's data.";

/// `CommonAPI.assertCredentialsPresent`: 401 for an anonymous caller.
pub fn assert_credentials_present(props: &InteractionProps) -> Result<(), DomainError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    if props.user_type == UserType::Public && props.user_id.is_none() && props.api_key_id.is_none()
    {
        return Err(DomainError::NotAuthenticated(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// `CommonAPI.assertTenantScoped`: a caller with credentials, in a request that names
/// its project (`tenantid`); returns the project's id, lower-cased.
pub fn assert_tenant_scoped(props: &InteractionProps) -> Result<String, DomainError> {
    assert_credentials_present(props)?;
    props.normalized_tenant_id().ok_or_else(|| {
        DomainError::BadData(
            "Project ID is required. Please pass the project ID in the 'tenantid' header."
                .to_string(),
        )
    })
}

/// The project the request names, for the project member and principal checks, which
/// say less than `assert_tenant_scoped` when there is none (`CommonAPI`).
fn project_of_request(props: &InteractionProps) -> Result<String, DomainError> {
    props
        .normalized_tenant_id()
        .ok_or_else(|| DomainError::BadData("Project ID is required".to_string()))
}

/// `CommonAPI.assertAuthenticatedUser`: a signed-in person; anyone else (an API key, a
/// workflow) is refused with 422 and `message`. Returns the user's id, lower-cased.
pub fn assert_authenticated_user(
    props: &InteractionProps,
    message: &str,
) -> Result<String, DomainError> {
    assert_credentials_present(props)?;
    signed_in_user(props).ok_or_else(|| DomainError::NotAuthorized(message.to_string()))
}

/// The person making the request: its user id, lower-cased, unless an API key makes it.
fn signed_in_user(props: &InteractionProps) -> Option<String> {
    if props.user_type == UserType::Api || props.api_key_id.is_some() {
        return None;
    }
    props
        .user_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
}

/// `CommonAPI.assertAuthenticatedProjectMember`: a signed-in person with rights in the
/// project the request names. Returns `(project_id, user_id)`.
pub fn assert_authenticated_project_member(
    props: &InteractionProps,
) -> Result<(String, String), DomainError> {
    assert_credentials_present(props)?;
    let project_id = project_of_request(props)?;
    match signed_in_user(props) {
        Some(user_id) if has_project_access(props, &project_id) => Ok((project_id, user_id)),
        _ => Err(DomainError::NotAuthorized(
            NOT_AUTHORIZED_IN_PROJECT_MESSAGE.to_string(),
        )),
    }
}

/// `CommonAPI.assertAuthenticatedProjectPrincipal`: a signed-in person or an API key with
/// rights in the project the request names. Returns the project's id.
pub fn assert_authenticated_project_principal(
    props: &InteractionProps,
) -> Result<String, DomainError> {
    assert_credentials_present(props)?;
    let project_id = project_of_request(props)?;
    let is_person_or_key = props.user_id.is_some() || props.user_type == UserType::Api;
    let bypass = props.is_root || props.is_master_admin;
    if !bypass && !(is_person_or_key && has_project_access(props, &project_id)) {
        return Err(DomainError::NotAuthorized(
            NOT_AUTHORIZED_IN_PROJECT_MESSAGE.to_string(),
        ));
    }
    Ok(project_id)
}

/// `DatabaseCommonInteractionPropsUtil.assertCredentialCanWrite`: refuses a write made with
/// a read-only credential, unless the server makes it.
pub fn assert_credential_can_write(props: &InteractionProps) -> Result<(), DomainError> {
    if props.is_read_only_credential && !props.is_root {
        return Err(DomainError::NotAuthorized(
            READ_ONLY_CREDENTIAL_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// Whether the caller has rights in `project_id`: the project is in its permission set
/// (`userTenantAccessPermission[projectId]`, as `CommonAPI` reads it), whatever rows it
/// holds there.
///
/// Root and master admins have rights in every project here; Node reads only the set.
/// The routes of this crate rely on this to let the server's own work and master admins
/// act in any project, as `holds_any_permission` does.
pub fn has_project_access(props: &InteractionProps, project_id: &str) -> bool {
    props.is_root
        || props.is_master_admin
        || props
            .user_tenant_access_permission
            .keys()
            .any(|k| k.eq_ignore_ascii_case(project_id))
}

/// Whether the caller holds one of `accepted` in `project_id`, by Node's one rule
/// (`CallerPermission.holdsAnyOf`, `HeldPermissionsUtil.holdsAnyOf`): an allow row
/// for one of them, or a global permission unless the project awaits SSO sign-in,
/// and no block row without labels on ANY of them. An empty list is held by nobody.
///
/// Root and master admins hold every permission here. Node's `CallerPermission`
/// reads only the caller's rows; the routes of this crate rely on this to let the
/// server's own work and master admins act in any project, as Node's model
/// permission checks (`BasePermission`) let them.
pub fn holds_any_permission(props: &InteractionProps, project_id: &str, allowed: &[&str]) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    holds_any_of(props, project_id, allowed, false)
}

/// `CallerPermission.holdsAnyOf` as Node reads it, with no bypass: what the caller
/// holds in `project_id` is its rows there and its global permissions, which a
/// project awaiting SSO sign-in does not get (`CallerPermission.getHeld`). With
/// `project_wide_only`, only an allow row that reaches every record of the project
/// counts (`isProjectWideRow`); a global permission always does.
pub(crate) fn holds_any_of(
    props: &InteractionProps,
    project_id: &str,
    accepted: &[&str],
    project_wide_only: bool,
) -> bool {
    let tenant = props
        .user_tenant_access_permission
        .iter()
        .find_map(|(k, p)| k.eq_ignore_ascii_case(project_id).then_some(p));
    let rows = tenant.map_or(&[][..], |p| p.permissions.as_slice());
    let is_accepted = |permission: &String| accepted.contains(&permission.as_str());
    // `isBlockedFromAny`: a block with no labels on one accepted permission refuses all.
    if rows
        .iter()
        .any(|r| r.is_block_permission && r.label_ids.is_empty() && is_accepted(&r.permission))
    {
        return false;
    }
    let sso_awaited = tenant.is_some_and(|p| p.is_sso_sign_in_awaited);
    let global = match &props.user_global_access_permission {
        Some(g) if !sso_awaited => g.global_permissions.as_slice(),
        _ => &[],
    };
    global.iter().any(is_accepted)
        || rows.iter().any(|r| {
            !r.is_block_permission
                && is_accepted(&r.permission)
                && (!project_wide_only || r.is_project_wide())
        })
}

/// Every project a request across projects answers for, each once
/// (`OnCallDutyPolicyAPI.getProjectsTheCallerMayOpen`): each project of the caller's
/// in which it holds `ProjectUser`, which every member who may open the project
/// holds, checked as Node checks it, with no root or master-admin bypass.
///
/// Sorted by id: Node keeps the order the token lists the projects in, which the
/// map these permissions are read into does not keep.
pub fn get_openable_project_ids(props: &InteractionProps) -> Vec<String> {
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    for (raw_id, tenant) in &props.user_tenant_access_permission {
        let lower = raw_id.to_lowercase();
        if tenant.is_sso_sign_in_awaited
            || validate_uuid(&lower).is_err()
            || !seen.insert(lower.clone())
        {
            continue;
        }
        if holds_any_of(props, &lower, &["ProjectUser"], false) {
            ids.push(lower);
        }
    }
    ids.sort();
    ids
}

// ============================================================================
// Shared Domain State Container
// ============================================================================

/// Observer notified when an on-call test page is sent or acknowledged (`OnCallTestPageEvents`, `#15568`).
pub trait OnCallTestPageEventsObserver: Send + Sync {
    /// Emitted after a test page (self, member, policy, or fire drill) starts.
    fn on_test_page_sent(
        &self,
        project_id: &str,
        execution_log_id: &str,
        sent_by_user_id: &str,
        kind: &str,
        record_kind: &str,
    );

    /// Emitted after a test page is acknowledged.
    fn on_test_page_acknowledged(
        &self,
        project_id: &str,
        execution_log_id: &str,
        acknowledged_by_user_id: &str,
        channel: &str,
    );
}

/// Cached per-(project, user) result for `GET /on-call-duty-policy/current-on-duty-escalation-policies`
/// (#21650, matching Node's `OnDutyPoliciesCache` 60-second TTL + project generation token).
#[derive(Debug, Clone)]
pub struct CachedProjectOnDuty {
    /// Timestamp when this entry was evaluated.
    pub cached_at: DateTime<Utc>,
    /// Exclusive expiry timestamp (at most 60s from `cached_at`, capped by nearby override edges).
    pub expires_at: DateTime<Utc>,
    /// Project cache-generation token from `ON_DUTY_POLICIES_CACHE_NAMESPACE` when computed.
    pub generation: Option<String>,
    /// `OnCallStore::mutation_epoch()` when computed.
    pub store_epoch: u64,
    /// Cached `escalationRulesByUser` entries for this project.
    pub by_user: Vec<Value>,
    /// Cached `escalationRulesByTeam` entries for this project.
    pub by_team: Vec<Value>,
    /// Cached `escalationRulesBySchedule` entries for this project.
    pub by_schedule: Vec<Value>,
    /// Cached `onCallDutyPolicies` entries for this project.
    pub policies: Vec<Value>,
}

/// Shared runtime state backing all Wave 3 and Wave 4 engines and HTTP routers.
pub struct IncidentsDomainState {
    /// Auth & tenant resolver (`ou-base-api`).
    pub auth_resolver: Arc<dyn AuthResolver>,
    /// Wave 3 persistence store.
    pub incidents_store: Arc<dyn IncidentsStore>,
    /// Wave 4 persistence store.
    pub oncall_store: Arc<dyn OnCallStore>,
    /// AI generation provider.
    pub ai_provider: Arc<dyn AiDraftProvider>,
    /// Video call external transcript provider stub, for tests without a live [`CallTranscripts`].
    #[cfg(any(test, feature = "testing"))]
    pub transcript_provider: Option<Arc<dyn TranscriptProvider>>,
    /// Outbound notification & holiday refresh dispatcher.
    pub notification_dispatcher: Arc<dyn NotificationDispatcher>,
    /// `ENCRYPTION_SECRET`, which keys private title HMAC grouping keys - and signs page links
    /// and call keypad tokens when it is the operator's own and no token signing key is set.
    pub encryption_secret: String,
    /// The key this server signs its own tokens with, as the composing binary passes it
    /// (`set_token_signing_key`).
    token_signing_key: OnceLock<String>,
    /// What a key press on a page's call is checked with (`set_twilio_checks`).
    twilio_checks: RwLock<Option<Arc<TwilioCallbackChecks>>>,
    /// Where this server is reached, `HTTP_PROTOCOL` and `HOST` (`set_public_base_url`).
    public_base_url: RwLock<Option<String>>,
    /// UTC clock.
    pub clock: Arc<dyn DomainClock>,
    /// Escalation execution & merged-page engine.
    pub escalation_engine: Arc<crate::escalation::EscalationEngine>,
    /// The products switched off on this server, by key (`ServerProducts`, read by
    /// `ServerProductRoutes.refuseWhileOff`).
    pub server_disabled_products: RwLock<HashSet<String>>,
    /// Live server-wide product switches backed by `GlobalConfig.serverProducts`
    /// (`set_server_products`).
    server_products: RwLock<Option<ServerProducts>>,
    /// The cache every replica shares ([`IncidentsSharedParts::cache`]), used for the
    /// on-call calendar feeds' cached bodies and setup-reminder throttling.
    cache_backend: RwLock<Option<Arc<dyn CacheBackend>>>,
    /// Atomic cache operations (`SET NX PX`, `delete_if_value`, `INCRBY`).
    atomic_cache_backend: RwLock<Option<Arc<dyn AtomicCacheBackend>>>,
    /// Whether [`Self::cache_backend`] is Valkey, which every replica shares.
    cache_in_valkey: AtomicBool,
    /// Short-TTL on-call readiness cache keyed by `"{project_id}:{scope}"`.
    pub readiness_cache: RwLock<HashMap<String, (DateTime<Utc>, Value)>>,
    /// Short-TTL per-(project, user) on-duty policies cache keyed by `"{project_id}:{user_id}"`.
    pub on_duty_cache: RwLock<HashMap<String, CachedProjectOnDuty>>,
    /// In-process setup-reminder throttle fallback keyed by `"{project_id}:{user_id}"`.
    pub setup_reminder_throttle: RwLock<HashMap<String, (DateTime<Utc>, String)>>,
    /// The audit log ([`IncidentsSharedParts::audit_log`]): the Enterprise Edition's
    /// recorder; none in the Community Edition, which keeps no audit log.
    audit_emitter: RwLock<Option<Arc<dyn AuditEmitter>>>,
    /// Whether SaaS billing enforcement (`CallerPlan`) is enabled for plan-unknown checks.
    is_billing_enabled: RwLock<bool>,
    /// Per-user test page rate tracking for basic abuse protection.
    pub extra_metadata: RwLock<BTreeMap<String, String>>,
    /// Setup Health's settings, its findings kept a minute and its computations under way.
    pub setup_health: crate::setup_health::SetupHealthHub,
    /// The database service the app's own writes go through (`set_record_service`): what a
    /// record's page asks of the checks a write runs (`record_access`) is asked of it.
    record_service: RwLock<Option<Arc<PgService>>>,
    /// The work on incidents' calls' transcripts (`set_call_transcripts`).
    call_transcripts: RwLock<Option<CallTranscripts>>,
    /// What tells a save of a schedule's layers at once, as the workers' jobs tell a change:
    /// set by the server ([`Self::set_schedule_change_teller`]). Without it, a save is held
    /// for `OnCallDutySchedule:TellLayerChanges`.
    schedule_change_teller:
        RwLock<Option<Arc<crate::policy_runs::schedule_roster::ScheduleChangeTeller>>>,
    /// Product analytics & activation milestone observer for on-call test pages (`#15568`).
    test_page_events: RwLock<Option<Arc<dyn OnCallTestPageEventsObserver>>>,
}

impl fmt::Debug for IncidentsDomainState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IncidentsDomainState")
            .field("clock", &self.clock)
            .field("twilio_checks", &self.twilio_checks.read())
            .field("public_base_url", &self.public_base_url.read())
            .field("has_audit_emitter", &self.audit_emitter.read().is_some())
            .field(
                "cache_in_valkey",
                &self.cache_in_valkey.load(Ordering::Relaxed),
            )
            .finish_non_exhaustive()
    }
}

/// What a server shares with the incidents and on-call routes: the cache every replica
/// sees, and the audit log. [`IncidentsDomainState::for_server`] takes them, so a server's state
/// cannot be built without them.
#[derive(Clone)]
pub struct IncidentsSharedParts {
    /// The cache every replica shares - Valkey, or the process's own in single-node mode
    /// (Node's `GlobalCache`): the on-call calendar feeds' cached bodies, purged when a
    /// schedule's layers change, the setup reminders' 24-hour claims.
    pub cache: Arc<dyn CacheBackend>,
    /// The same cache's atomic operations (`SET NX PX`, `delete_if_value`).
    pub atomic_cache: Arc<dyn AtomicCacheBackend>,
    /// The audit log that a schedule's layers and a user's notification rules are written
    /// to: the Enterprise Edition's recorder; `None` in the Community Edition, which keeps
    /// no audit log.
    pub audit_log: Option<Arc<dyn AuditEmitter>>,
}

impl fmt::Debug for IncidentsSharedParts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IncidentsSharedParts")
            .field("cache_in_valkey", &self.cache.as_valkey().is_some())
            .field("has_audit_log", &self.audit_log.is_some())
            .finish_non_exhaustive()
    }
}

#[cfg(any(test, feature = "testing"))]
impl IncidentsSharedParts {
    /// A cache of the process's own, as a single-node server has, and no audit log: for
    /// a test.
    pub fn in_process() -> Self {
        let cache = Arc::new(ou_cache::LocalCacheBackend::new(4096));
        Self {
            cache: Arc::clone(&cache) as Arc<dyn CacheBackend>,
            atomic_cache: cache,
            audit_log: None,
        }
    }
}

/// Bundle of in-memory state + reference stores returned by `IncidentsDomainState::in_memory`.
#[cfg(any(test, feature = "testing"))]
pub type InMemoryIncidentsBundle = (
    Arc<IncidentsDomainState>,
    Arc<InMemoryIncidentsStore>,
    Arc<InMemoryOnCallStore>,
    Arc<RecordingNotificationDispatcher>,
    Arc<ReferenceTranscriptProvider>,
    Arc<ManualClock>,
);

impl IncidentsDomainState {
    #[allow(clippy::too_many_arguments)]
    fn build_state(
        auth_resolver: Arc<dyn AuthResolver>,
        incidents_store: Arc<dyn IncidentsStore>,
        oncall_store: Arc<dyn OnCallStore>,
        ai_provider: Arc<dyn AiDraftProvider>,
        call_transcripts: Option<CallTranscripts>,
        #[cfg(any(test, feature = "testing"))] transcript_provider: Option<
            Arc<dyn TranscriptProvider>,
        >,
        notification_dispatcher: Arc<dyn NotificationDispatcher>,
        encryption_secret: impl Into<String>,
        clock: Arc<dyn DomainClock>,
        shared: IncidentsSharedParts,
    ) -> Arc<Self> {
        let escalation_engine = Arc::new(
            crate::escalation::EscalationEngine::new(
                Arc::clone(&oncall_store),
                Arc::clone(&notification_dispatcher),
                Arc::clone(&clock),
            )
            .with_cache(Arc::clone(&shared.cache)),
        );
        Arc::new(Self {
            auth_resolver,
            incidents_store,
            oncall_store,
            ai_provider,
            #[cfg(any(test, feature = "testing"))]
            transcript_provider,
            notification_dispatcher,
            encryption_secret: encryption_secret.into(),
            token_signing_key: OnceLock::new(),
            twilio_checks: RwLock::new(None),
            public_base_url: RwLock::new(None),
            clock,
            escalation_engine,
            server_disabled_products: RwLock::new(HashSet::new()),
            server_products: RwLock::new(None),
            cache_in_valkey: AtomicBool::new(shared.cache.as_valkey().is_some()),
            cache_backend: RwLock::new(Some(shared.cache)),
            atomic_cache_backend: RwLock::new(Some(shared.atomic_cache)),
            readiness_cache: RwLock::new(HashMap::new()),
            on_duty_cache: RwLock::new(HashMap::new()),
            setup_reminder_throttle: RwLock::new(HashMap::new()),
            audit_emitter: RwLock::new(shared.audit_log),
            is_billing_enabled: RwLock::new(false),
            extra_metadata: RwLock::new(BTreeMap::new()),
            setup_health: crate::setup_health::SetupHealthHub::default(),
            record_service: RwLock::new(None),
            call_transcripts: RwLock::new(call_transcripts),
            schedule_change_teller: RwLock::new(None),
            test_page_events: RwLock::new(None),
        })
    }

    /// Builds a production domain state wired with live [`CallTranscripts`] and what the server
    /// shares with it (`shared`: its cache and its audit log).
    #[allow(clippy::too_many_arguments)]
    pub fn for_server(
        auth_resolver: Arc<dyn AuthResolver>,
        incidents_store: Arc<dyn IncidentsStore>,
        oncall_store: Arc<dyn OnCallStore>,
        ai_provider: Arc<dyn AiDraftProvider>,
        call_transcripts: CallTranscripts,
        notification_dispatcher: Arc<dyn NotificationDispatcher>,
        encryption_secret: impl Into<String>,
        clock: Arc<dyn DomainClock>,
        shared: IncidentsSharedParts,
    ) -> Arc<Self> {
        Self::build_state(
            auth_resolver,
            incidents_store,
            oncall_store,
            ai_provider,
            Some(call_transcripts),
            #[cfg(any(test, feature = "testing"))]
            None,
            notification_dispatcher,
            encryption_secret,
            clock,
            shared,
        )
    }

    /// Builds a complete domain state from explicit trait implementations, for tests.
    #[cfg(any(test, feature = "testing"))]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        auth_resolver: Arc<dyn AuthResolver>,
        incidents_store: Arc<dyn IncidentsStore>,
        oncall_store: Arc<dyn OnCallStore>,
        ai_provider: Arc<dyn AiDraftProvider>,
        transcript_provider: Arc<dyn TranscriptProvider>,
        notification_dispatcher: Arc<dyn NotificationDispatcher>,
        encryption_secret: impl Into<String>,
        clock: Arc<dyn DomainClock>,
        shared: IncidentsSharedParts,
    ) -> Arc<Self> {
        Self::build_state(
            auth_resolver,
            incidents_store,
            oncall_store,
            ai_provider,
            None,
            Some(transcript_provider),
            notification_dispatcher,
            encryption_secret,
            clock,
            shared,
        )
    }

    /// Convenience constructor wiring all in-memory reference stores & providers, for a
    /// test.
    #[cfg(any(test, feature = "testing"))]
    pub fn in_memory(
        auth_resolver: Arc<dyn AuthResolver>,
        encryption_secret: impl Into<String>,
    ) -> InMemoryIncidentsBundle {
        let incidents_store = Arc::new(InMemoryIncidentsStore::new());
        let oncall_store = Arc::new(InMemoryOnCallStore::new());
        let dispatcher = Arc::new(RecordingNotificationDispatcher::paging_through(
            oncall_store.clone(),
        ));
        let transcripts = Arc::new(ReferenceTranscriptProvider::default());
        let clock = Arc::new(ManualClock::new(Utc::now()));
        let state = Self::new(
            auth_resolver,
            incidents_store.clone(),
            oncall_store.clone(),
            Arc::new(ReferenceAiDraftProvider),
            transcripts.clone(),
            dispatcher.clone(),
            encryption_secret,
            clock.clone(),
            IncidentsSharedParts::in_process(),
        );
        (
            state,
            incidents_store,
            oncall_store,
            dispatcher,
            transcripts,
            clock,
        )
    }

    /// Signs and checks this server's own tokens - its page links, its calls' keypad tokens -
    /// with `key`: the installation's token signing key (Node `TokenSigningKey.get`, ou-auth's
    /// `TokenSigningKey::active_key`). That is `ENCRYPTION_SECRET` when the operator set one,
    /// and on an installation still on a shipped placeholder its own key, kept in Postgres
    /// (`InstanceTokenSigningKey`), so every process signs and checks with the same one. Set
    /// once, as the server starts and before it serves a route, as Node loads it.
    pub fn set_token_signing_key(&self, key: impl Into<String>) -> Result<(), DomainError> {
        self.token_signing_key.set(key.into()).map_err(|_| {
            DomainError::Conflict(
                "This server's token signing key is set once, as it starts.".to_string(),
            )
        })?;
        self.sign_public_note_asks();
        Ok(())
    }

    /// The messages that ask somebody to approve a public note carry buttons signed with this
    /// server's key, as a press of one is checked with it.
    fn sign_public_note_asks(&self) {
        if let (Some(teller), Some(key)) = (self.schedule_change_teller(), self.token_signing_key())
        {
            teller.public_note_asks().set_token_signing_key(key);
        }
    }

    /// Registers an [`OnCallTestPageEventsObserver`] for `test_page/sent`, `test_page/acknowledged`,
    /// and the `first_test_page_acknowledged` activation milestone (`#15568`).
    pub fn set_test_page_events(&self, observer: Arc<dyn OnCallTestPageEventsObserver>) {
        *self.test_page_events.write() = Some(observer);
    }

    /// Emits `test_page/sent` when an [`OnCallTestPageEventsObserver`] is registered.
    pub fn notify_test_page_sent(
        &self,
        project_id: &str,
        execution_log_id: &str,
        sent_by_user_id: &str,
        kind: &str,
        record_kind: &str,
    ) {
        if let Some(observer) = self.test_page_events.read().clone() {
            observer.on_test_page_sent(
                project_id,
                execution_log_id,
                sent_by_user_id,
                kind,
                record_kind,
            );
        }
    }

    /// Emits `test_page/acknowledged` when an [`OnCallTestPageEventsObserver`] is registered.
    pub fn notify_test_page_acknowledged(
        &self,
        project_id: &str,
        execution_log_id: &str,
        acknowledged_by_user_id: &str,
        channel: &str,
    ) {
        if let Some(observer) = self.test_page_events.read().clone() {
            observer.on_test_page_acknowledged(
                project_id,
                execution_log_id,
                acknowledged_by_user_id,
                channel,
            );
        }
    }

    /// Replaces the shared cache / Valkey backend for cross-replica throttling and health
    /// tracking.
    #[cfg(any(test, feature = "testing"))]
    pub fn set_cache(&self, cache: Arc<dyn CacheBackend>, atomic: Arc<dyn AtomicCacheBackend>) {
        self.cache_in_valkey
            .store(cache.as_valkey().is_some(), Ordering::Relaxed);
        *self.cache_backend.write() = Some(cache);
        *self.atomic_cache_backend.write() = Some(atomic);
    }

    /// What this state was built with, for the server's start-up report: whether its
    /// cache is Valkey, which every replica shares, and whether it writes the audit log.
    pub fn wiring(&self) -> Vec<(&'static str, bool)> {
        vec![
            (
                "cache_in_valkey",
                self.cache_in_valkey.load(Ordering::Relaxed),
            ),
            ("has_audit_emitter", self.audit_emitter.read().is_some()),
        ]
    }

    /// Returns the attached `CacheBackend`, if configured.
    pub fn cache_backend(&self) -> Option<Arc<dyn CacheBackend>> {
        self.cache_backend.read().clone()
    }

    /// Returns the attached `AtomicCacheBackend`, if configured.
    pub fn atomic_cache_backend(&self) -> Option<Arc<dyn AtomicCacheBackend>> {
        self.atomic_cache_backend.read().clone()
    }

    /// Clears cached readiness summaries (for one project or all projects).
    pub fn clear_readiness_cache(&self, project_id: Option<&str>) {
        let mut cache = self.readiness_cache.write();
        if let Some(pid) = project_id {
            let prefix = format!("{}:", pid.to_lowercase());
            cache.retain(|k, _| !k.starts_with(&prefix));
        } else {
            cache.clear();
        }
    }

    /// Replaces the audit log emitter (`AuditEmitter`).
    pub fn set_audit_emitter(&self, emitter: Arc<dyn AuditEmitter>) {
        *self.audit_emitter.write() = Some(emitter);
    }

    /// The audit log, where the server keeps one.
    pub(crate) fn audit_emitter(&self) -> Option<Arc<dyn AuditEmitter>> {
        self.audit_emitter.read().clone()
    }

    /// Configures whether SaaS billing enforcement (`CallerPlan` unknown-plan fail-closed) is on.
    pub fn set_billing_enabled(&self, enabled: bool) {
        *self.is_billing_enabled.write() = enabled;
    }

    /// Returns whether SaaS billing enforcement is enabled.
    pub fn is_billing_enabled(&self) -> bool {
        *self.is_billing_enabled.read()
    }

    /// The key this server signs and checks its own tokens with (Node `TokenSigningKey.get`):
    /// the one the composing binary set (`set_token_signing_key`), or until then
    /// `ENCRYPTION_SECRET` - never a value this repository ships, which anybody could sign a
    /// token with: with none, no token is taken.
    pub fn token_signing_key(&self) -> Option<&str> {
        let key = self
            .token_signing_key
            .get()
            .map_or(self.encryption_secret.as_str(), String::as_str);
        (!ou_crypto::is_encryption_secret_insecure(Some(key))).then_some(key)
    }

    /// Sets what a request that Twilio posted is checked with. Until then none is taken.
    pub fn set_twilio_checks(&self, checks: Arc<TwilioCallbackChecks>) {
        *self.twilio_checks.write() = Some(checks);
    }

    /// What a request that Twilio posted is checked with.
    pub fn twilio_checks(&self) -> Option<Arc<TwilioCallbackChecks>> {
        self.twilio_checks.read().clone()
    }

    /// Where this server is reached - `HTTP_PROTOCOL` and `HOST`, `https://oneuptime.example.com`
    /// - the address it gives Twilio, which Twilio signs its requests at. "" for none.
    pub fn set_public_base_url(&self, url: &str) {
        let url = url.trim().trim_end_matches('/');
        *self.public_base_url.write() = (!url.is_empty()).then(|| url.to_string());
    }

    /// Where this server is reached, when it is set.
    pub fn public_base_url(&self) -> Option<String> {
        self.public_base_url.read().clone()
    }

    /// Asks what a record's page offers (`record_access`) of `service`, the database service the
    /// app's own writes go through - with its plan and edition checks - so the answer is worked
    /// out by the checks those writes run. Until it is set, the question is answered as not
    /// available.
    pub fn set_record_service(&self, service: Arc<PgService>) {
        *self.record_service.write() = Some(service);
    }

    /// The database service set with [`Self::set_record_service`], if any.
    pub fn record_service(&self) -> Option<Arc<PgService>> {
        self.record_service.read().clone()
    }

    /// Sets what the routes of a call's transcript work on it with
    /// ([`crate::call_transcripts::CallTranscripts`]).
    pub fn set_call_transcripts(&self, transcripts: CallTranscripts) {
        *self.call_transcripts.write() = Some(transcripts);
    }

    /// The work on calls' transcripts set with [`Self::set_call_transcripts`], if any.
    pub fn call_transcripts(&self) -> Option<CallTranscripts> {
        self.call_transcripts.read().clone()
    }

    /// Tells a save of a schedule's layers at once through `teller`: who is on call, its
    /// people, its shift version and its reminders (`ScheduleLayersSave`, step 6).
    pub fn set_schedule_change_teller(
        &self,
        teller: impl Into<Arc<crate::policy_runs::schedule_roster::ScheduleChangeTeller>>,
    ) {
        *self.schedule_change_teller.write() = Some(teller.into());
        self.sign_public_note_asks();
    }

    /// What tells a save of a schedule's layers at once, when the server gave one.
    pub fn schedule_change_teller(
        &self,
    ) -> Option<Arc<crate::policy_runs::schedule_roster::ScheduleChangeTeller>> {
        self.schedule_change_teller.read().clone()
    }

    /// Wires the live server-wide [`ServerProducts`] reader (backed by
    /// `GlobalConfig.serverProducts`) so [`Self::assert_product_enabled`] enforces
    /// admin product switches in addition to [`Self::server_disabled_products`].
    pub fn set_server_products(&self, products: ServerProducts) {
        *self.server_products.write() = Some(products);
    }

    /// Refuses what cannot be done while `product` (`"Incidents"`, `"Alerts"`, `"OnCall"`,
    /// `"ScheduledMaintenance"`, or kebab-case equivalents) is switched off on this server,
    /// as Node's `ServerProductRoutes.refuseWhileOff` does (`ServerProducts.assertProductIsOn`):
    /// a 403 (`ProductSwitchedOffException`) in `getProductOffMessage`'s words.
    ///
    /// A project switches no product off - its product settings only hide one from its
    /// menus, and a hidden product still works - so the project is not asked.
    pub async fn assert_product_enabled(
        &self,
        _project_id: Option<&str>,
        product: &str,
    ) -> Result<(), DomainError> {
        if self.server_disabled_products.read().contains(product) {
            return Err(DomainError::Forbidden(format!(
                "{} is switched off on this server. A server admin can switch it on in Admin Dashboard > Settings > Products. Nothing was deleted.",
                product_title(product)
            )));
        }
        let server_products = self.server_products.read().clone();
        if let Some(sp) = server_products {
            if let Some(key) = product_key_of(product) {
                sp.assert_product_is_on(key)
                    .await
                    .map_err(DomainError::from)?;
            }
        }
        Ok(())
    }
}

/// Maps both PascalCase names used inside this crate and kebab-case keys to [`ProductKey`].
fn product_key_of(product: &str) -> Option<ProductKey> {
    match product {
        "Incidents" | "incidents" => Some(ProductKey::Incidents),
        "Alerts" | "alerts" => Some(ProductKey::Alerts),
        "OnCall" | "on-call" => Some(ProductKey::OnCall),
        "ScheduledMaintenance" | "scheduled-maintenance" => Some(ProductKey::ScheduledMaintenance),
        other => ProductKey::parse(other),
    }
}

/// A product's title, as Node's `getProductTitle` gives it, for the products this crate names
/// by key.
fn product_title(product: &str) -> &str {
    match product {
        "OnCall" | "on-call" => "On-Call",
        "ScheduledMaintenance" | "scheduled-maintenance" => "Scheduled Maintenance",
        "incidents" => "Incidents",
        "alerts" => "Alerts",
        other => match ProductKey::parse(other) {
            Some(key) => key.title(),
            None => other,
        },
    }
}
