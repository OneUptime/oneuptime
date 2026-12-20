//! Core domain types, error envelopes, authentication/RBAC guards, clocks,
//! storage/provider traits, and in-memory reference implementations for
//! Phase 5 Wave 3 (Incidents, Alerts, Episodes, Postmortems) and Wave 4
//! (On-Call Duty Policies, Schedules, Escalations, Mobile Contract).

use crate::call_transcripts::CallTranscripts;
use crate::draft_prompts::template_of;
pub use crate::draft_prompts::NoteAudience;
use crate::readiness::ReadinessFacts;
use crate::schedule_math::{
    HolidayDates, LayerConfig, RestrictionTimes, ScheduleLayersState, UserOverrideRecord,
};
use async_trait::async_trait;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use ou_base_api::{authenticate_request, AuthRequestInput, AuthResolver};
use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::service::{AuditEmitter, AuditEvent};
use ou_db_pg::{validate_uuid, DbError, InteractionProps, PgService, UserType};
use ou_wire::error::{build_error_response, ErrorField, ExceptionCode};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use thiserror::Error;
use uuid::Uuid;

/// Unified error type for Incidents & On-Call domain operations and HTTP routes.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum DomainError {
    /// HTTP 400 Bad Data / Bad Request.
    #[error("{0}")]
    BadData(String),
    /// HTTP 400 Bad Data specifically when single-episode membership blocks adding a record.
    #[error("{0}")]
    RecordInAnotherEpisode(String),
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
    /// HTTP 500 Internal Server Error.
    #[error("{0}")]
    Internal(String),
}

impl DomainError {
    /// Maps this error to OneUptime's exact `ExceptionCode`.
    pub const fn exception_code(&self) -> ExceptionCode {
        match self {
            Self::BadData(_) | Self::RecordInAnotherEpisode(_) => ExceptionCode::BadDataException,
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
            Self::Internal(_) => ExceptionCode::ServerException,
        }
    }

    /// HTTP status code matching `ExceptionCode`.
    pub fn status_code(&self) -> StatusCode {
        StatusCode::from_u16(self.exception_code().http_status())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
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
            DbError::TooManyRequests(m) => Self::TooManyRequests(m),
            DbError::ServiceUnavailable(m) => Self::ServiceUnavailable(m),
            DbError::QueryTimeout(m) => Self::QueryTimeout(m),
            DbError::Database(m) => Self::Internal(m),
        }
    }
}

impl IntoResponse for DomainError {
    fn into_response(self) -> Response {
        let mut details = Map::new();
        if matches!(self, Self::RecordInAnotherEpisode(_)) {
            details.insert(
                "errorCode".to_string(),
                Value::String("RecordInAnotherEpisode".to_string()),
            );
        }
        let details_opt = if details.is_empty() {
            None
        } else {
            Some(&details)
        };
        // No domain error carries a retry time, so the wire response never has a Retry-After.
        let wire = build_error_response(
            self.exception_code(),
            &self.to_string(),
            ErrorField::Message,
            details_opt,
            None,
            None,
        );
        let status = StatusCode::from_u16(wire.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        (status, Json(Value::Object(wire.body))).into_response()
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

/// What refusing a read-only credential's write says (`DatabaseCommonInteractionPropsUtil`):
/// in Node only an MCP client connected with read-only access holds one.
pub const READ_ONLY_CREDENTIAL_MESSAGE: &str = "This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access.";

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
    for raw_id in props.user_tenant_access_permission.keys() {
        let lower = raw_id.to_lowercase();
        if validate_uuid(&lower).is_err() || !seen.insert(lower.clone()) {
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
// Wave 3 Data Models
// ============================================================================

/// Numbering sequence kinds managed atomically on a `Project`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NumberKind {
    /// `incidentCounter` / `incidentNumberPrefix` (`INC-`).
    Incident,
    /// `alertCounter` / `alertNumberPrefix` (`ALT-`).
    Alert,
    /// `scheduledMaintenanceCounter` / `scheduledMaintenanceNumberPrefix` (`SM-`).
    ScheduledMaintenance,
    /// `incidentEpisodeCounter` / `incidentEpisodeNumberPrefix` (`IE-`).
    IncidentEpisode,
    /// `alertEpisodeCounter` / `alertEpisodeNumberPrefix` (`AE-`).
    AlertEpisode,
    /// `securityCaseCounter` / `securityCaseNumberPrefix` (`CASE-`).
    SecurityCase,
}

/// Per-sequence counter state stored on a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NumberSequenceConfig {
    /// Last assigned counter value.
    pub counter: i64,
    /// Optional minimum starting number (`COALESCE(startsAt, 0)`).
    pub starts_at: Option<i64>,
    /// Optional prefix (e.g. `"INC-"`). `None` or empty falls back to `"#"`.
    pub prefix: Option<String>,
}

/// Project settings needed by Incidents, Alerts, Episodes, Postmortems, and On-Call.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRecord {
    /// Project UUID.
    pub id: String,
    /// Project display name.
    pub name: String,
    /// AI kill switch (`Project.enableAi`).
    pub enable_ai: bool,
    /// Optional project-level AI context prompt.
    pub ai_context: Option<String>,
    /// Optional single-episode membership enforcement for incidents.
    pub limit_incidents_to_one_episode: bool,
    /// Optional single-episode membership enforcement for alerts.
    pub limit_alerts_to_one_episode: bool,
    /// Atomic numbering counters per kind.
    pub sequences: HashMap<NumberKind, NumberSequenceConfig>,
    /// Whether on-call fallback to verified methods is enabled when no rule matches.
    pub is_on_call_fallback_enabled: bool,
    /// Whether project requires a phone method for on-call responders.
    pub require_phone_method_for_on_call: bool,
}

impl ProjectRecord {
    /// Creates a new project record with OneUptime defaults.
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        let mut sequences = HashMap::new();
        sequences.insert(
            NumberKind::Incident,
            NumberSequenceConfig {
                counter: 0,
                starts_at: None,
                prefix: Some("INC-".to_string()),
            },
        );
        sequences.insert(
            NumberKind::Alert,
            NumberSequenceConfig {
                counter: 0,
                starts_at: None,
                prefix: Some("ALT-".to_string()),
            },
        );
        sequences.insert(
            NumberKind::ScheduledMaintenance,
            NumberSequenceConfig {
                counter: 0,
                starts_at: None,
                prefix: Some("SM-".to_string()),
            },
        );
        sequences.insert(
            NumberKind::IncidentEpisode,
            NumberSequenceConfig {
                counter: 0,
                starts_at: None,
                prefix: Some("IE-".to_string()),
            },
        );
        sequences.insert(
            NumberKind::AlertEpisode,
            NumberSequenceConfig {
                counter: 0,
                starts_at: None,
                prefix: Some("AE-".to_string()),
            },
        );
        sequences.insert(
            NumberKind::SecurityCase,
            NumberSequenceConfig {
                counter: 0,
                starts_at: None,
                prefix: Some("CASE-".to_string()),
            },
        );
        Self {
            id: id.into().to_lowercase(),
            name: name.into(),
            enable_ai: true,
            ai_context: None,
            limit_incidents_to_one_episode: false,
            limit_alerts_to_one_episode: false,
            sequences,
            is_on_call_fallback_enabled: true,
            require_phone_method_for_on_call: false,
        }
    }
}

/// Ordered state definition (IncidentState, AlertState, ScheduledMaintenanceState).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateDefinition {
    /// State UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Human-readable name (e.g. `"Created"`, `"Acknowledged"`, `"Resolved"`).
    pub name: String,
    /// Strict ordering position (ascending). `None` for unplaced states.
    pub order: Option<i32>,
    /// True for the initial created state.
    pub is_created_state: bool,
    /// True for the acknowledged state.
    pub is_acknowledged_state: bool,
    /// True for the resolved / ended state.
    pub is_resolved_state: bool,
}

/// Whether a record in state `state_id` is resolved, by the one rule
/// (`ResolvedStateUtil.isResolved`, Common/Utils/ResolvedState.ts): among the
/// project's `states`, the state flagged resolved, or one placed at or after the
/// first state flagged resolved, flagged or not (`getStateListReachedBuiltIn`).
/// A state the list does not have is not resolved.
pub fn is_resolved_among(states: &[StateDefinition], state_id: &str) -> bool {
    let id = state_id.trim().to_lowercase();
    let Some(state) = states.iter().find(|s| s.id.to_lowercase() == id) else {
        return false;
    };
    let resolved_order = states
        .iter()
        .filter(|s| s.is_resolved_state)
        .filter_map(|s| s.order)
        .min();
    state.is_resolved_state
        || matches!((state.order, resolved_order), (Some(order), Some(first)) if order >= first)
}

/// Whether a record in state `state_id` is acknowledged - or further along: resolved counts
/// too - by the one rule (`AcknowledgedStateUtil.isAcknowledged`,
/// Common/Utils/AcknowledgedState.ts): among the project's `states`, a state flagged
/// acknowledged or resolved, or one placed at or after the first state flagged acknowledged
/// or the first flagged resolved (`getStateListReachedBuiltIn`). A state the list does not
/// have is not acknowledged.
pub fn is_acknowledged_among(states: &[StateDefinition], state_id: &str) -> bool {
    let id = state_id.trim().to_lowercase();
    let Some(state) = states.iter().find(|s| s.id.to_lowercase() == id) else {
        return false;
    };
    let first_flagged = |flagged: fn(&StateDefinition) -> bool| {
        states
            .iter()
            .filter(|s| flagged(s))
            .filter_map(|s| s.order)
            .min()
    };
    let reached = |first: Option<i32>| matches!((state.order, first), (Some(order), Some(first)) if order >= first);
    state.is_acknowledged_state
        || state.is_resolved_state
        || reached(first_flagged(|s| s.is_acknowledged_state))
        || reached(first_flagged(|s| s.is_resolved_state))
}

/// Record kind participating in `StateTimelineEngine`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StateTimelineRecordKind {
    /// Incident state timeline.
    Incident,
    /// Alert state timeline.
    Alert,
    /// Incident episode state timeline.
    IncidentEpisode,
    /// Alert episode state timeline.
    AlertEpisode,
    /// Scheduled maintenance state timeline.
    ScheduledMaintenance,
}

/// One row of a state timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateTimelineRow {
    /// Timeline row UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Parent record kind.
    pub record_kind: StateTimelineRecordKind,
    /// Parent record UUID.
    pub record_id: String,
    /// State UUID.
    pub state_id: String,
    /// State name snapshot.
    pub state_name: String,
    /// Whether this row's state is the created state.
    pub is_created_state: bool,
    /// Whether this row's state is a resolved state.
    pub is_resolved_state: bool,
    /// When this state took effect.
    pub starts_at: DateTime<Utc>,
    /// When this state ended (chained to successor's `starts_at`, `None` for current row).
    pub ends_at: Option<DateTime<Utc>>,
    /// Soft-delete timestamp (never kept by retention cleanup).
    pub deleted_at: Option<DateTime<Utc>>,
}

/// Ownership metadata for privacy-filtered records (private incidents / alerts).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivacyScope {
    /// Whether this record is marked private.
    pub is_private: bool,
    /// Direct owner user UUIDs.
    pub owner_user_ids: Vec<String>,
    /// Owner team UUIDs.
    pub owner_team_ids: Vec<String>,
}

/// Stored incident entity.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncidentRecord {
    /// Incident UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Incident title.
    pub title: String,
    /// Description markdown.
    pub description: String,
    /// Current incident state UUID.
    pub current_incident_state_id: String,
    /// Incident severity UUID.
    pub incident_severity_id: Option<String>,
    /// Numeric counter value.
    pub incident_number: i64,
    /// Formatted number with prefix (e.g. `"INC-42"`).
    pub incident_number_with_prefix: String,
    /// Declaration timestamp (`declaredAt`).
    pub declared_at: Option<DateTime<Utc>>,
    /// Creation timestamp (`createdAt`).
    pub created_at: DateTime<Utc>,
    /// Root cause text.
    pub root_cause: Option<String>,
    /// Postmortem note markdown.
    pub postmortem_note: String,
    /// Attached postmortem file IDs.
    pub postmortem_attachment_ids: Vec<String>,
    /// Linked monitor UUIDs.
    pub monitor_ids: Vec<String>,
    /// Linked label UUIDs.
    pub label_ids: Vec<String>,
    /// Linked service UUIDs.
    pub service_ids: Vec<String>,
    /// Linked status page UUIDs.
    pub status_page_ids: Vec<String>,
    /// Status page IDs already notified on incident creation.
    pub status_pages_notified_on_creation: Vec<String>,
    /// Privacy metadata.
    pub privacy: PrivacyScope,
    /// Whether public notes are visible on status pages.
    pub is_visible_on_status_page: bool,
}

/// Stored alert entity.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertRecord {
    /// Alert UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Alert title.
    pub title: String,
    /// Alert description.
    pub description: String,
    /// Current alert state UUID.
    pub current_alert_state_id: String,
    /// Alert severity UUID.
    pub alert_severity_id: Option<String>,
    /// Numeric counter value.
    pub alert_number: i64,
    /// Formatted number with prefix (e.g. `"ALT-7"`).
    pub alert_number_with_prefix: String,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Linked monitor UUID.
    pub monitor_id: Option<String>,
    /// Linked label UUIDs.
    pub label_ids: Vec<String>,
    /// Linked service UUIDs.
    pub service_ids: Vec<String>,
    /// Affected resource identifier.
    pub affected_resource_id: Option<String>,
    /// Telemetry series fingerprint.
    pub series_fingerprint: Option<String>,
    /// Privacy metadata.
    pub privacy: PrivacyScope,
}

/// Episode kind (incident or alert).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EpisodeKind {
    /// Incident episode.
    Incident,
    /// Alert episode.
    Alert,
}

/// Stored episode entity (shared structure for IncidentEpisode & AlertEpisode).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpisodeRecord {
    /// Episode UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Kind (`Incident` or `Alert`).
    pub kind: EpisodeKind,
    /// Episode title.
    pub title: String,
    /// Optional rendered episode description.
    #[serde(default)]
    pub description: Option<String>,
    /// Pre-processed title template keeping `{{incidentCount}}`/`{{alertCount}}` for live updates.
    #[serde(default)]
    pub title_template: Option<String>,
    /// Pre-processed description template keeping `{{incidentCount}}`/`{{alertCount}}` for live updates.
    #[serde(default)]
    pub description_template: Option<String>,
    /// Current state UUID.
    pub current_state_id: String,
    /// Grouping rule UUID that opened this episode (if automatic).
    pub grouping_rule_id: Option<String>,
    /// Stored grouping key (`titleHmac:` for private records; `sha256:` if > 500 chars).
    pub grouping_key: Option<String>,
    /// Episode number.
    pub episode_number: i64,
    /// Formatted number with prefix.
    pub episode_number_with_prefix: String,
    /// Postmortem markdown (for IncidentEpisode).
    pub postmortem_note: String,
    /// Linked status page IDs.
    pub status_page_ids: Vec<String>,
    /// Whether visible on status page.
    pub is_visible_on_status_page: bool,
    /// When the episode was created.
    pub created_at: DateTime<Utc>,
    /// Last member added timestamp (for inactivity timeout).
    pub last_activity_at: DateTime<Utc>,
    /// When resolved (if currently resolved).
    pub resolved_at: Option<DateTime<Utc>>,
    /// Reopen timestamps (for flapping detection).
    pub reopen_timestamps: Vec<DateTime<Utc>>,
    /// Whether flapping has been flagged.
    pub is_flapping: bool,
    /// Who may see an incident episode that is private (`IncidentEpisode.isPrivate`, its
    /// owner users and teams: `IncidentEpisodePrivacyFilter`). An alert episode keeps none.
    #[serde(default)]
    pub privacy: PrivacyScope,
}

/// Episode membership row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpisodeMemberRecord {
    /// Member row UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Episode kind.
    pub kind: EpisodeKind,
    /// Episode UUID.
    pub episode_id: String,
    /// Member record UUID (incident or alert).
    pub record_id: String,
    /// Added timestamp.
    pub added_at: DateTime<Utc>,
}

/// Stored file blob for attachment endpoints (`FileOwnership` checks `project_id`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileRecord {
    /// File UUID.
    pub id: String,
    /// Owning project UUID (strictly checked by `FileOwnership`).
    pub project_id: String,
    /// File name.
    pub name: String,
    /// MIME type.
    pub file_type: String,
    /// Raw file bytes.
    pub bytes: Vec<u8>,
}

/// Kind of note supporting attachments and/or public note approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NoteKind {
    /// Incident public note.
    IncidentPublicNote,
    /// Incident internal note.
    IncidentInternalNote,
    /// Incident episode public note.
    IncidentEpisodePublicNote,
    /// Alert internal note.
    AlertInternalNote,
    /// Scheduled maintenance public note.
    ScheduledMaintenancePublicNote,
}

/// Stored note record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteRecord {
    /// Note UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Note kind.
    pub kind: NoteKind,
    /// Parent record UUID (incident, incident episode, alert, scheduled maintenance).
    pub parent_id: String,
    /// Published / current markdown body.
    pub note: String,
    /// Pending edited markdown awaiting re-approval (`discard-edit` clears this).
    pub pending_edit_note: Option<String>,
    /// Attached file UUIDs.
    pub attachment_ids: Vec<String>,
    /// Whether the note is published to status pages.
    pub is_published: bool,
    /// Creator user UUID.
    pub created_by_user_id: Option<String>,
}

/// Public note approval status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PublicNoteApprovalStatus {
    /// Waiting on a step's approver.
    PendingApproval,
    /// All steps approved and note published.
    Approved,
    /// Rejected by an approver; may be resubmitted.
    Rejected,
}

/// One step in a project's public note approval policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicNoteApprovalPolicyStep {
    /// Step order (1-based).
    pub order: u32,
    /// Step display name.
    pub name: String,
    /// Named approver user UUIDs.
    pub approver_user_ids: Vec<String>,
    /// Named approver team UUIDs.
    pub approver_team_ids: Vec<String>,
}

/// Public note approval policy for a project and note kind.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicNoteApprovalPolicy {
    /// Project UUID.
    pub project_id: String,
    /// Whether approval is enabled.
    pub is_enabled: bool,
    /// Ordered approval steps.
    pub steps: Vec<PublicNoteApprovalPolicyStep>,
}

/// Individual step decision history entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicNoteApprovalStepRecord {
    /// Step order (1-based).
    pub order: u32,
    /// Decision (`"Approved"`, `"Rejected"`, or `"Pending"`).
    pub status: String,
    /// Acting user UUID.
    pub decided_by_user_id: Option<String>,
    /// Comment or rejection reason.
    pub text: Option<String>,
    /// Decision timestamp.
    pub decided_at: Option<DateTime<Utc>>,
}

/// Stored approval request for a public note.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicNoteApprovalRequestRecord {
    /// Request UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Note kind.
    pub note_kind: NoteKind,
    /// Target note UUID.
    pub note_id: String,
    /// Current approval status.
    pub status: PublicNoteApprovalStatus,
    /// Current pending step order (1-based).
    pub current_step_order: u32,
    /// Per-step decision log.
    pub step_records: Vec<PublicNoteApprovalStepRecord>,
    /// Who sent the note for approval in this round (`round.submittedByUserId`): its author,
    /// or the person who sent it again. They may not decide it themselves. `None` when no
    /// person sent it (an API key).
    #[serde(default)]
    pub submitted_by_user_id: Option<String>,
}

/// Write source tag (mirrors `WriteSource.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WriteSource {
    /// Normal user/API write.
    Api,
    /// Postmortem collaborative editor write-back (suppresses per-write feed spam).
    PostmortemEditor,
}

/// Feed item written for an incident/alert/episode.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedItemRecord {
    /// Feed row UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Parent record kind (`"Incident"`, `"Alert"`, etc.).
    pub record_kind: String,
    /// Parent record UUID.
    pub record_id: String,
    /// Human-readable feed summary markdown.
    pub feed_info_in_markdown: String,
    /// Optional credited user UUID (kept even for former project members).
    pub user_id: Option<String>,
    /// Event category.
    pub event_type: String,
    /// Created timestamp.
    pub created_at: DateTime<Utc>,
}

/// Postmortem action item entity.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostmortemActionItemRecord {
    /// Action item UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Incident UUID.
    pub incident_id: String,
    /// Action item title.
    pub title: String,
    /// Optional due date string.
    pub due_date: Option<String>,
    /// Whether completed.
    pub is_completed: bool,
}

/// Video call transcript summary status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CallSummaryStatus {
    /// No summary yet.
    NotStarted,
    /// Summary running.
    Running,
    /// Summary ready.
    Ready,
    /// Summary failed.
    Failed,
}

/// Root cause suggestion review status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RootCauseSuggestionStatus {
    /// Suggested by AI, awaiting human review.
    Suggested,
    /// Accepted and written to `Incident.rootCause`.
    Accepted,
    /// Dismissed by responder.
    Dismissed,
}

/// Stored incident video call record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncidentVideoCallRecord {
    /// Call UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Incident UUID.
    pub incident_id: String,
    /// Provider name (e.g. `"Zoom"`, `"GoogleMeet"`).
    pub provider: String,
    /// Call title.
    pub title: String,
    /// Stored transcript text.
    pub transcript: Option<String>,
    /// Transcript source (`"Upload"` or `"Provider"`).
    pub transcript_source: Option<String>,
    /// AI summary status.
    pub call_summary_status: CallSummaryStatus,
    /// Structured `CallSummary` v1 JSON with transcript-line citations
    /// (`packages/Common/Types/VideoCall/CallSummary.ts`).
    #[serde(default)]
    pub call_summary: Option<serde_json::Value>,
    /// AI summary text.
    pub call_summary_text: Option<String>,
    /// Suggested root cause text from AI summary.
    pub suggested_root_cause: Option<String>,
    /// Review status of suggested root cause.
    pub root_cause_suggestion_status: Option<RootCauseSuggestionStatus>,
    /// Review timestamp.
    pub root_cause_suggestion_reviewed_at: Option<DateTime<Utc>>,
    /// Reviewer user UUID.
    pub root_cause_suggestion_reviewed_by_user_id: Option<String>,
    /// Workspace channel messages posted for this call's summary.
    pub posted_channel_names: Vec<String>,
    /// Channels where deletion failed (simulated/returned on remove).
    pub undeletable_channel_names: Vec<String>,
}

/// Affected resource catalog entry for `POST /affected-resources/search`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AffectedResourceEntry {
    /// Resource UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Kind (camelCase or PascalCase `AffectedResourceKind`, e.g. `"Monitor"`, `"Host"`,
    /// `"NetworkDevice"`, `"KubernetesCluster"`, `"DockerHost"`, etc.).
    pub kind: String,
    /// Display name.
    pub name: String,
    /// Optional subtitle/description.
    pub subtitle: Option<String>,
    /// Optional disambiguating detail shown on the picker match (e.g. `NetworkDevice.hostname`).
    #[serde(default)]
    pub detail: Option<String>,
    /// Optional concatenated extra searchable fields (`hostIdentifier`, `hostIpAddresses`,
    /// `hostname`, `dnsName`, `description`).
    #[serde(default)]
    pub search_text: Option<String>,
    /// Label UUIDs attached to this resource (for label-scoped read access).
    #[serde(default)]
    pub label_ids: Vec<String>,
    /// User owner UUIDs (for owned-scoped read access).
    #[serde(default)]
    pub owner_user_ids: Vec<String>,
    /// Team owner UUIDs (for owned-scoped read access).
    #[serde(default)]
    pub owner_team_ids: Vec<String>,
}

/// Monitor definition (subset needed by `WhoIsTold`, `SubscriberAudience`, and `FireDrill`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorSummary {
    /// Monitor UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Monitor name.
    pub name: String,
    /// Monitor type (e.g. `"Website"`, `"API"`, `"Ping"`).
    pub monitor_type: String,
    /// Linked status page IDs.
    pub status_page_ids: Vec<String>,
    /// On-call duty policy IDs triggered on failure.
    pub on_call_policy_ids: Vec<String>,
    /// Severity ID triggered on failure.
    pub default_severity_id: Option<String>,
    /// Monitor group IDs containing this monitor.
    pub monitor_group_ids: Vec<String>,
    /// Raw Node `MonitorSteps` JSONB (criteria, incidents, alerts, severities, and on-call policies,
    /// used by monitor-driven Fire Drill in `#13876`).
    #[serde(default)]
    pub monitor_steps: Option<Value>,
}

/// Status page subscriber summary (for `subscriber-audience` and `public-note-reach`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageSummary {
    /// Status page UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Status page name.
    pub name: String,
    /// Verified email subscribers count.
    pub email_subscriber_count: usize,
    /// Verified SMS subscribers count.
    pub sms_subscriber_count: usize,
    /// Webhook/Slack/Teams subscribers count.
    pub webhook_subscriber_count: usize,
    /// Whether status page sends incident/note notifications.
    pub enable_notifications: bool,
}

/// Notification delivery audit row for `GET /who-was-told/{incident,alert}/:id`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhoWasToldEntry {
    /// Entry UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Record kind (`"incident"` or `"alert"`).
    pub record_kind: String,
    /// Record UUID.
    pub record_id: String,
    /// Channel (`"Email"`, `"SMS"`, `"Call"`, `"Push"`, `"WhatsApp"`, `"Telegram"`, `"Webhook"`,
    /// `"Slack"`, `"MicrosoftTeams"`, `"Mattermost"`, `"Matrix"`).
    pub channel: String,
    /// Recipient display name or destination address/channel.
    pub recipient_label: String,
    /// Status (`"Sent"`, `"Success"`, `"Delivered"`, `"Error"`, `"Failed"`, etc.).
    pub status: String,
    /// Sent timestamp.
    pub sent_at: DateTime<Utc>,
    /// Whether caller needs restricted read permission to see this entry.
    pub restricted: bool,
    /// Target user UUID when the notification went to a project user.
    #[serde(default)]
    pub user_id: Option<String>,
    /// Target user display name when known.
    #[serde(default)]
    pub user_name: Option<String>,
    /// Provider or server status message (shown only when failed / not answered).
    #[serde(default)]
    pub status_message: Option<String>,
    /// Optional error code (e.g. Twilio SMS/Call error code).
    #[serde(default)]
    pub error_code: Option<String>,
    /// Workspace type when posted to a workspace (`"Slack"`, `"MicrosoftTeams"`, etc.).
    #[serde(default)]
    pub workspace_type: Option<String>,
    /// Workspace channel ID when posted to a workspace.
    #[serde(default)]
    pub channel_id: Option<String>,
    /// Workspace channel name when posted to a workspace.
    #[serde(default)]
    pub channel_name: Option<String>,
    /// Destination address / webhook host when not sent to a user.
    #[serde(default)]
    pub address: Option<String>,
    /// Whether the notification was sent as part of an on-call duty policy page.
    #[serde(default)]
    pub is_on_call_page: bool,
}

/// AI activity log entry for `IncidentAlertAiActivityAPI`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiActivityLogEntry {
    /// Log UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Subject kind (`"incident"` or `"alert"`).
    pub subject_kind: String,
    /// Subject record UUID.
    pub subject_id: String,
    /// Activity kind (`"Investigation"`, `"Fix"`, `"FixTask"`, `"Command"`).
    pub kind: String,
    /// Outcome (`"Confirmed"`, `"Rejected"`, `"Verified"`, `"Failed"`, etc.).
    pub outcome: String,
    /// Model identifier.
    pub model: String,
    /// Short summary text.
    pub summary: String,
    /// Created timestamp.
    pub created_at: DateTime<Utc>,
    /// Row-native status (`AIRunStatus`, `AutoRemediationSuggestionStatus`, `RunnerJobStatus`).
    #[serde(default)]
    pub status: Option<String>,
    /// When an investigation, fix task, or command completed.
    #[serde(default)]
    pub completed_at: Option<DateTime<Utc>>,
    /// Report summary fallback when `analysisTldr` is empty.
    #[serde(default)]
    pub report_summary: Option<String>,
    /// Human verdict on an investigation (`Confirmed`, `Rejected`).
    #[serde(default)]
    pub human_verdict: Option<String>,
    /// Automatic grade on an investigation (`Match`, `Partial`, `Mismatch`).
    #[serde(default)]
    pub auto_grade: Option<String>,
    /// Auto-remediation suggestion type (`Runbook`, `CommandPlan`, etc.).
    #[serde(default)]
    pub suggestion_type: Option<String>,
    /// Auto-remediation execution mode (`Suggest`, `FullAuto`).
    #[serde(default)]
    pub execution_mode: Option<String>,
    /// Auto-remediation verification status (`Pending`, `Verified`, `Failed`, `Skipped`).
    #[serde(default)]
    pub verification_status: Option<String>,
    /// Where an approved fix was approved (`Dashboard`, `Slack`, `MicrosoftTeams`).
    #[serde(default)]
    pub approved_from: Option<String>,
    /// User who gave the first approval (two-person approval).
    #[serde(default)]
    pub first_approved_by_user_id: Option<String>,
    /// Runbook name snapshot for a remediation fix.
    #[serde(default)]
    pub runbook_name: Option<String>,
    /// Rule name snapshot for a remediation fix.
    #[serde(default)]
    pub rule_name: Option<String>,
    /// Code task number (`AIRun.taskNumber`).
    #[serde(default)]
    pub task_number: Option<i64>,
    /// Code fix recipe (`AIRun.codeFixTaskType`).
    #[serde(default)]
    pub code_fix_task_type: Option<String>,
    /// Linked pull request number (for `FixTask`).
    #[serde(default)]
    pub pull_request_number: Option<i64>,
    /// Linked pull request title (for `FixTask`).
    #[serde(default)]
    pub pull_request_title: Option<String>,
    /// Linked pull request URL (for `FixTask`).
    #[serde(default)]
    pub pull_request_url: Option<String>,
    /// Production check kind (`Exception`, `Performance`, `Recurrence`, `Telemetry`).
    #[serde(default)]
    pub production_check: Option<String>,
    /// Production verification status (`AwaitingDeploy`, `Watching`, `Verified`, `Regressed`, `Unverifiable`).
    #[serde(default)]
    pub production_status: Option<String>,
    /// Production verification summary sentence.
    #[serde(default)]
    pub production_summary: Option<String>,
    /// Production verification status timestamp.
    #[serde(default)]
    pub production_status_at: Option<DateTime<Utc>>,
    /// Runner job origin (`AiInvestigation`, `AiRemediation`).
    #[serde(default)]
    pub command_origin: Option<String>,
    /// Runner job exit code.
    #[serde(default)]
    pub exit_code: Option<i32>,
    /// Runner job error message.
    #[serde(default)]
    pub error_message: Option<String>,
}

/// A held on-call execution row counted by `AiOutcomes.pages`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiHeldPageRow {
    /// Execution log UUID.
    pub id: String,
    /// Subject kind (`"incident"` or `"alert"`), if linked.
    pub subject_kind: Option<String>,
    /// Subject UUID, if linked.
    pub subject_id: Option<String>,
    /// `OnCallDutyPolicyExecutionLog.aiHoldOutcome`.
    pub outcome: String,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
}

/// A merged fix pull request row counted by `AiOutcomes.pullRequestFixes`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiPullRequestFixRow {
    /// `AIAgentTaskPullRequest._id`.
    pub id: String,
    /// Subject kind (`"incident"` or `"alert"`), if linked via `AIRun`.
    pub subject_kind: Option<String>,
    /// Subject UUID, if linked via `AIRun`.
    pub subject_id: Option<String>,
    /// `productionStatus` (`AwaitingDeploy`, `Watching`, `Verified`, `Regressed`, `Unverifiable`).
    pub production_status: String,
    /// `productionCheck` (`Exception`, `Performance`, `Recurrence`, `Telemetry`, etc.).
    pub production_check: Option<String>,
    /// Pull request number.
    pub pull_request_number: Option<i64>,
    /// Pull request title.
    pub pull_request_title: Option<String>,
    /// Pull request URL.
    pub pull_request_url: Option<String>,
    /// Creation timestamp of the pull request.
    pub created_at: DateTime<Utc>,
    /// When the fix task (`AIRun`) started, if known.
    pub fix_started_at: Option<DateTime<Utc>>,
}

/// An open preventive `AIInsight` row shown on `IncidentAlertAiInsights`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiPreventiveInsightRow {
    /// `AIInsight._id`.
    pub id: String,
    /// Finding title.
    pub title: String,
    /// `AIInsightType`.
    pub insight_type: String,
    /// `AIInsightSeverity`.
    pub severity: String,
    /// `AIInsightStatus`.
    pub status: String,
    /// Last seen timestamp.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// Occurrence count.
    pub occurrence_count: Option<i64>,
}

/// Supplementary AI activity rows read from PostgreSQL for insights and outcomes (#14083).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiActivityStoreExtras {
    /// Recorded `aiInvestigationDecision.code` per `(subject_kind, subject_id_lower)`.
    pub not_started_codes: HashMap<(String, String), String>,
    /// On-call execution runs with non-null `aiHoldOutcome`.
    pub held_pages: Vec<AiHeldPageRow>,
    /// Fix pull requests with non-null `productionStatus`.
    pub pull_request_fixes: Vec<AiPullRequestFixRow>,
    /// Open preventive `AIInsight` rows.
    pub preventive_insights: Vec<AiPreventiveInsightRow>,
}

// ============================================================================
// Wave 4 Data Models
// ============================================================================

/// On-call duty policy record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnCallPolicyRecord {
    /// Policy UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Policy display name.
    pub name: String,
    /// Whether to repeat policy if no one acknowledges.
    pub repeat_policy_if_no_one_acknowledges: bool,
    /// Number of additional passes when repeating.
    pub repeat_policy_if_no_one_acknowledges_no_of_times: u32,
    /// Owner team IDs.
    pub owner_team_ids: Vec<String>,
}

/// Which on-call rule table holds the rule (`IncidentOnCallRule`, `AlertOnCallRule`,
/// `IncidentEpisodeOnCallRule`, `AlertEpisodeOnCallRule`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OnCallRuleKind {
    /// `IncidentOnCallRule`
    Incident,
    /// `AlertOnCallRule`
    Alert,
    /// `IncidentEpisodeOnCallRule`
    IncidentEpisode,
    /// `AlertEpisodeOnCallRule`
    AlertEpisode,
}

impl OnCallRuleKind {
    /// Maps a triggered record kind to its on-call rule kind (`None` for test pages).
    pub const fn from_record_kind(kind: crate::escalation::TriggeredRecordKind) -> Option<Self> {
        match kind {
            crate::escalation::TriggeredRecordKind::Incident => Some(Self::Incident),
            crate::escalation::TriggeredRecordKind::Alert => Some(Self::Alert),
            crate::escalation::TriggeredRecordKind::IncidentEpisode => Some(Self::IncidentEpisode),
            crate::escalation::TriggeredRecordKind::AlertEpisode => Some(Self::AlertEpisode),
            crate::escalation::TriggeredRecordKind::TestPage => None,
        }
    }
}

/// When an on-call rule pages (`OnCallRuleWhenToPage` on `OnCallRuleBaseModel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OnCallRuleWhenToPage {
    /// Page as soon as a record matches the rule.
    #[serde(rename = "Right Away")]
    RightAway,
    /// Hold until the rule's working hours (skipping holidays in its holiday calendar).
    #[serde(rename = "Working Hours")]
    WorkingHours,
    /// Hold while OneUptime AI investigates.
    #[serde(rename = "After OneUptime AI")]
    AfterOneUptimeAi,
}

/// One on-call rule (`IncidentOnCallRule`, `AlertOnCallRule`, `IncidentEpisodeOnCallRule`,
/// `AlertEpisodeOnCallRule`), where Node keeps working hours, working-hours timezone, and
/// working-hours holiday calendar (#14086).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnCallRuleRecord {
    /// Rule UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Which rule table this row belongs to.
    pub kind: OnCallRuleKind,
    /// Rule display name.
    pub name: String,
    /// Whether the rule is enabled.
    pub is_enabled: bool,
    /// When the rule pages (`Right Away`, `Working Hours`, `After OneUptime AI`).
    pub when_to_page: OnCallRuleWhenToPage,
    /// Working hours restriction (when `when_to_page == WorkingHours`).
    pub working_hours: Option<RestrictionTimes>,
    /// Working hours IANA timezone (when `when_to_page == WorkingHours`).
    pub working_hours_timezone: Option<String>,
    /// Optional holiday calendar ID whose holidays are excluded from working hours.
    pub working_hours_holiday_calendar_id: Option<String>,
    /// Optional AI hold duration in minutes (when `when_to_page == AfterOneUptimeAi`).
    pub ai_hold_time_in_minutes: Option<u32>,
    /// On-call duty policy IDs executed by this rule.
    pub on_call_duty_policy_ids: Vec<String>,
}

/// One escalation rule (level) belonging to an on-call duty policy.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EscalationRuleRecord {
    /// Rule UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Parent policy UUID.
    pub on_call_duty_policy_id: String,
    /// Display name.
    pub name: String,
    /// Ordering (ascending, 1-based; gaps & duplicates tolerated via `(order, id)` sort).
    pub order: i32,
    /// Minutes to wait before escalating to next level.
    pub escalate_after_in_minutes: i64,
    /// Direct user UUIDs paged on this level.
    pub user_ids: Vec<String>,
    /// Team UUIDs paged on this level.
    pub team_ids: Vec<String>,
    /// Schedule UUIDs paged on this level (on-call person).
    pub schedule_ids: Vec<String>,
    /// Schedule UUIDs whose "next in rotation" backup is paged on this level.
    pub next_in_rotation_schedule_ids: Vec<String>,
}

/// On-call schedule record with layers, owners, labels, and cached roster fields.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnCallScheduleRecord {
    /// Schedule UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Schedule name.
    pub name: String,
    /// Optional IANA timezone.
    pub timezone: Option<String>,
    /// Layers (in priority order; `order` ascending, lower wins).
    pub layers: Vec<StoredScheduleLayer>,
    /// Owner team UUIDs (`OnCallDutyPolicyScheduleOwnerTeam`).
    pub owner_team_ids: Vec<String>,
    /// Owner user UUIDs (`OnCallDutyPolicyScheduleOwnerUser`).
    #[serde(default)]
    pub owner_user_ids: Vec<String>,
    /// Attached label UUIDs (`OnCallDutyPolicyScheduleLabel`).
    #[serde(default)]
    pub label_ids: Vec<String>,
    /// Whether schedule covers only its layers' active hours (off-hours wait).
    pub covers_only_active_hours: bool,
    /// Cached off-hours end timestamp if currently in off hours.
    pub roster_off_hours_until: Option<DateTime<Utc>>,
    /// Cached user currently on call (`OnCallDutyPolicySchedule.currentUserIdOnRoster`).
    #[serde(default)]
    pub current_user_id_on_roster: Option<String>,
    /// Cached next user on call (`OnCallDutyPolicySchedule.nextUserIdOnRoster`).
    #[serde(default)]
    pub next_user_id_on_roster: Option<String>,
    /// Monotonically incremented on shift config changes (`shiftConfigVersion`).
    #[serde(default)]
    pub shift_config_version: i64,
}

/// One stored schedule layer plus its `layerUser` rows.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredScheduleLayer {
    /// Layer UUID.
    pub id: String,
    /// Layer display name.
    pub name: String,
    /// Layer priority order (1 = highest).
    pub order: i32,
    /// Rotation & restriction configuration.
    pub config: LayerConfig,
    /// Assigned users as `(layer_user_id, user_id, order)`.
    pub layer_users: Vec<StoredScheduleLayerUser>,
    /// Optional linked holiday calendar UUID.
    pub holiday_calendar_id: Option<String>,
}

/// One `OnCallDutyPolicyScheduleLayerUser` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredScheduleLayerUser {
    /// Row UUID (`layerUserId`).
    pub id: String,
    /// User UUID.
    pub user_id: String,
    /// Turn order (1-based).
    pub order: i32,
}

/// Stored user override entity.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredUserOverride {
    /// Override UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Underlying override scheduling record.
    pub record: UserOverrideRecord,
}

/// Stored on-call time log stint (`OnCallDutyPolicyTimeLog`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnCallTimeLogRecord {
    /// Row UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// User UUID.
    pub user_id: String,
    /// Optional policy UUID.
    pub on_call_duty_policy_id: Option<String>,
    /// Stint start.
    pub starts_at: DateTime<Utc>,
    /// Stint end (`None` if currently ongoing).
    pub ends_at: Option<DateTime<Utc>>,
}

/// Masked notification method shown in On-Call Readiness.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadinessMethodRecord {
    /// Method row UUID.
    pub method_id: String,
    /// Method type (`"Email"`, `"SMS"`, `"Call"`, `"Push"`, `"WhatsApp"`, `"Slack"`, `"Webhook"`).
    pub method_type: String,
    /// Pre-masked identifier (never raw phone/email/webhook).
    pub masked_identifier: String,
    /// Whether verified.
    pub is_verified: bool,
    /// Whether added by admin.
    pub is_added_by_admin: bool,
    /// Whether usable unverified.
    pub is_usable_unverified: bool,
    /// Whether recent pages failed delivery.
    pub is_undelivered: bool,
}

/// Coverage cell in On-Call Readiness.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadinessCoverageCellRecord {
    /// Rule type (e.g. `"WhenUserIsAssignedToIncident"`).
    pub rule_type: String,
    /// Optional severity UUID.
    pub severity_id: Option<String>,
    /// Optional severity display name.
    pub severity_name: Option<String>,
    /// Whether user has a rule for this cell.
    pub has_rule: bool,
    /// Whether user explicitly opted out.
    pub is_opt_out: bool,
}

/// Stored user profile & readiness metadata.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserReadinessProfile {
    /// User UUID.
    pub user_id: String,
    /// Project UUID.
    pub project_id: String,
    /// User full name.
    pub user_name: String,
    /// User login email.
    pub user_email: String,
    /// User profile picture file UUID (`User.profilePictureId`).
    #[serde(default)]
    pub user_profile_picture_id: Option<String>,
    /// User preferred IANA timezone.
    pub timezone: Option<String>,
    /// Notification methods (already masked).
    pub methods: Vec<ReadinessMethodRecord>,
    /// Coverage grid cells.
    pub coverage: Vec<ReadinessCoverageCellRecord>,
    /// Teams the user belongs to in this project.
    pub team_ids: Vec<String>,
    /// Last time a setup reminder was sent to this user (for throttling).
    pub last_setup_reminder_sent_at: Option<DateTime<Utc>>,
}

/// What of a project, and of the server, On-Call Readiness answers turn on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectReadinessSettings {
    /// Whether pages with no matching rule fall back to verified methods
    /// (`NOT Project.disableOnCallNotificationFallback`).
    pub is_fallback_enabled: bool,
    /// Whether the project asks on-call responders for a verified phone method
    /// (`Project.requirePhoneMethodForOnCall`).
    pub require_phone_method_for_on_call: bool,
    /// Whether the project sends SMS (`Project.enableSmsNotifications`), calls, WhatsApp and
    /// Telegram messages: a method on a channel that is off reaches nobody.
    pub enable_sms_notifications: bool,
    pub enable_call_notifications: bool,
    pub enable_whatsapp_notifications: bool,
    pub enable_telegram_notifications: bool,
    /// Whether push notifications are off for the whole server
    /// (`GlobalConfig.disablePushNotifications`).
    pub is_push_turned_off_on_server: bool,
}

impl Default for ProjectReadinessSettings {
    fn default() -> Self {
        Self {
            is_fallback_enabled: true,
            require_phone_method_for_on_call: false,
            enable_sms_notifications: true,
            enable_call_notifications: true,
            enable_whatsapp_notifications: true,
            enable_telegram_notifications: true,
            is_push_turned_off_on_server: false,
        }
    }
}

/// Stored team metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamRecord {
    /// Team UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Team name.
    pub name: String,
    /// Accepted member user UUIDs.
    pub member_user_ids: Vec<String>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
}

/// Paging ladder step definition (`POST /paging-ladder/apply`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagingLadderStep {
    /// Delay in minutes from page start.
    pub start_after_minutes: u32,
    /// Notification method type (`"Push"`, `"SMS"`, `"Call"`, `"Email"`, etc.).
    pub method_type: String,
    /// Optional specific method row UUID.
    pub method_id: Option<String>,
}

/// Rich paging ladder step saved via `POST /paging-ladder/apply` or `apply-default`,
/// preserving push alert level and repeat cadence (`PagingLadder.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagingLadderSaveStep {
    /// Delay in minutes from page start (`notifyAfterMinutes`).
    pub start_after_minutes: u32,
    /// Notification channel (`"Push"`, `"SMS"`, `"Call"`, `"Email"`, etc.).
    pub method_type: String,
    /// Optional specific method row UUID (`None` means every usable method of `method_type`).
    pub method_id: Option<String>,
    /// Push notification level (`"Critical"` | `"Standard"`) for Push steps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_notification_level: Option<String>,
    /// Repeat cadence in minutes for Push steps (`0` / `None` = no repeat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat_every_minutes: Option<u32>,
}

impl PagingLadderSaveStep {
    /// Converts to the plain [`PagingLadderStep`] representation.
    pub fn to_plain(&self) -> PagingLadderStep {
        PagingLadderStep {
            start_after_minutes: self.start_after_minutes,
            method_type: self.method_type.clone(),
            method_id: self.method_id.clone(),
        }
    }
}

/// One customized grid card preserved by `POST /paging-ladder/apply` (`keepCards`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagingLadderKeepCard {
    /// Notification rule type (`"When incident on-call policy is executed"`, etc.).
    pub rule_type: String,
    /// Incident or alert severity UUID.
    pub severity_id: String,
}

/// Row counts answered by `POST /paging-ladder/apply` (`PagingLadderSaveResult`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagingLadderSaveResult {
    /// Number of new rule rows inserted.
    pub created_count: usize,
    /// Number of existing rule rows modified.
    pub updated_count: usize,
    /// Number of old rule rows removed.
    pub deleted_count: usize,
    /// Number of existing rule rows kept unchanged.
    pub unchanged_count: usize,
}

impl PagingLadderSaveResult {
    /// Total rules changed (created + updated + deleted).
    pub fn changed_rule_count(self) -> usize {
        self.created_count + self.updated_count + self.deleted_count
    }
}

/// Holiday calendar record (`HolidayCalendarAPI`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HolidayCalendarRecord {
    /// Calendar UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Display name.
    pub name: String,
    /// Optional external iCalendar URL.
    pub calendar_url: Option<String>,
    /// Host portion of URL (safe to expose).
    pub calendar_host: Option<String>,
    /// Stored holiday date ranges.
    pub holidays: Vec<HolidayDates>,
    /// Last successful read timestamp.
    pub last_read_at: Option<DateTime<Utc>>,
    /// Last read attempt timestamp (used for 30s cooldown).
    pub last_read_attempt_at: Option<DateTime<Utc>>,
    /// Last read error message.
    pub last_read_error: Option<String>,
    /// Last HTTP status from remote calendar link.
    pub last_read_http_status: Option<u16>,
    /// Scheduled next read timestamp.
    pub next_read_at: Option<DateTime<Utc>>,
}

/// Fire drill history record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FireDrillRecord {
    /// Drill UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Monitor UUID.
    pub monitor_id: String,
    /// Failure event key rehearsed.
    pub event_key: String,
    /// User who started the drill.
    pub started_by_user_id: String,
    /// Start timestamp.
    pub started_at: DateTime<Utc>,
    /// Execution log IDs per policy.
    pub execution_log_ids: Vec<String>,
}

// ============================================================================
// Provider Traits (AI, Transcripts, Notifications)
// ============================================================================

/// Structured output of summarizing a video call transcript (`IncidentCallSummary`, #14087).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallSummaryOutput {
    /// Structured `CallSummary` v1 JSON with verbatim transcript-line citations.
    pub summary: serde_json::Value,
    /// Short summary text (first finding or root cause).
    pub summary_text: String,
    /// Suggested root cause text ONLY when `rootCause.outcome == "Suggested"` with citations.
    pub suggested_root_cause: Option<String>,
}

/// What "Generate with AI" drafts, and of which kind of record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftKind {
    /// An incident's postmortem (`IncidentAPI.generatePostmortemFromAI`).
    IncidentPostmortem,
    /// An incident's public or internal note (`IncidentAPI.generateNoteFromAI`).
    IncidentNote(NoteAudience),
    /// An incident episode's postmortem (`IncidentEpisodeAPI.generatePostmortemFromAI`).
    EpisodePostmortem,
    /// An alert's internal note (`AlertAPI.generateNoteFromAI`): alerts have no public notes.
    AlertNote,
    /// A scheduled maintenance event's public or internal note
    /// (`ScheduledMaintenanceAPI.generateNoteFromAI`).
    ScheduledMaintenanceNote(NoteAudience),
}

impl DraftKind {
    /// Whether the draft is a postmortem, not a note.
    pub fn is_postmortem(self) -> bool {
        matches!(self, Self::IncidentPostmortem | Self::EpisodePostmortem)
    }

    /// The note's audience as the Dashboard names it ("public", "internal"); `None` for a
    /// postmortem.
    pub fn note_type(self) -> Option<&'static str> {
        match self {
            Self::IncidentNote(audience) | Self::ScheduledMaintenanceNote(audience) => {
                Some(audience.as_str())
            }
            Self::AlertNote => Some(NoteAudience::Internal.as_str()),
            Self::IncidentPostmortem | Self::EpisodePostmortem => None,
        }
    }
}

/// A draft "Generate with AI" asks for: of which record, in which project, for whom. The
/// route has found the record and checked that the caller may have it drafted; the provider
/// reads what the draft is written from, the record's notes as `reader` may read them.
#[derive(Debug, Clone)]
pub struct DraftRequest {
    /// The record's project.
    pub project_id: String,
    /// What is drafted.
    pub kind: DraftKind,
    /// The record's ID.
    pub record_id: String,
    /// The record's title.
    pub record_title: String,
    /// The template to fill in, as the Dashboard sent it.
    pub template: Option<String>,
    /// Who the draft is for: the caller, or OneUptime for a draft nobody asked for.
    pub reader: InteractionProps,
    /// The LLM provider a postmortem rule picks; the project's own without one.
    pub llm_provider_id: Option<Uuid>,
}

/// Pluggable AI generation provider (postmortem drafts, notes, call summaries, code tasks).
#[async_trait]
pub trait AiDraftProvider: Send + Sync + fmt::Debug {
    /// Drafts a postmortem or a note (Markdown) of a record from what is recorded on it: the
    /// record, its state timeline, its notes and the rest Node's context builders read.
    async fn generate_draft(&self, request: &DraftRequest) -> Result<String, DomainError>;

    /// Summarizes a video call transcript into structured cited `CallSummary` v1 JSON,
    /// optionally suggesting a root cause only when supported by transcript citations; for
    /// `user_id`, when a person asked.
    async fn summarize_call_transcript(
        &self,
        project_id: &str,
        call_id: &str,
        transcript: &str,
        user_id: Option<&str>,
    ) -> Result<CallSummaryOutput, DomainError>;

    /// Starts an AI code task (`PullRequest` or `Test`) for a postmortem action item.
    async fn start_code_task(
        &self,
        project_id: &str,
        action_item_id: &str,
        kind: &str,
        repository_id: &str,
        instructions: Option<&str>,
    ) -> Result<String, DomainError>;
}

/// Deterministic reference AI draft provider, for tests: its drafts are fixed text, and a
/// code task it starts is no task. A server with no LLM provider runs
/// [`UnconfiguredAiDraftProvider`].
#[derive(Debug, Default)]
pub struct ReferenceAiDraftProvider;

#[async_trait]
impl AiDraftProvider for ReferenceAiDraftProvider {
    async fn generate_draft(&self, request: &DraftRequest) -> Result<String, DomainError> {
        let title = &request.record_title;
        let template = template_of(request.template.as_deref());
        match request.kind.note_type() {
            None => {
                let tmpl = template.unwrap_or("Standard Postmortem");
                Ok(format!(
                    "# Postmortem: {title}\n\nTemplate: {tmpl}\n\n## Summary\nAutomated draft generated for {title}."
                ))
            }
            Some(note_type) => {
                let tmpl = template.unwrap_or("Default");
                Ok(format!("AI {note_type} note ({tmpl}) for {title}."))
            }
        }
    }

    async fn summarize_call_transcript(
        &self,
        _project_id: &str,
        call_id: &str,
        transcript: &str,
        _user_id: Option<&str>,
    ) -> Result<CallSummaryOutput, DomainError> {
        crate::live_ai::reference_call_summary(call_id, transcript)
    }

    async fn start_code_task(
        &self,
        _project_id: &str,
        _action_item_id: &str,
        _kind: &str,
        _repository_id: &str,
        _instructions: Option<&str>,
    ) -> Result<String, DomainError> {
        Ok(Uuid::new_v4().to_string())
    }
}

/// What OneUptime AI answers for a project with no LLM provider to ask (Node's
/// `AIService.executeWithLogging`): a 400.
pub const NO_LLM_PROVIDER_MESSAGE: &str = "No LLM provider configured for this project. Please configure an LLM provider in Project Settings > AI > LLM Providers.";

/// What an AI code task answers for a project with no LLM provider to ask (Node's
/// `CodeFixReadiness.getLlmProviderCheck`, refused through `CodeTaskGate`): a 400.
pub const CODE_TASK_NO_LLM_PROVIDER_MESSAGE: &str = "AI fix tasks need an LLM provider. Add one in Project Settings > AI > LLM Providers. Self-hosted instances can alternatively set the GLOBAL_LLM_PROVIDER_* environment variables to register a global provider for every project.";

/// The AI provider of a server that has no LLM provider to ask yet (#14087): every draft,
/// call summary and code task is refused, in Node's words and status, as Node refuses them
/// for a project with no LLM provider. Nothing is made up.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnconfiguredAiDraftProvider;

#[async_trait]
impl AiDraftProvider for UnconfiguredAiDraftProvider {
    async fn generate_draft(&self, _request: &DraftRequest) -> Result<String, DomainError> {
        Err(DomainError::BadData(NO_LLM_PROVIDER_MESSAGE.to_string()))
    }

    async fn summarize_call_transcript(
        &self,
        _project_id: &str,
        _call_id: &str,
        _transcript: &str,
        _user_id: Option<&str>,
    ) -> Result<CallSummaryOutput, DomainError> {
        Err(DomainError::BadData(NO_LLM_PROVIDER_MESSAGE.to_string()))
    }

    async fn start_code_task(
        &self,
        _project_id: &str,
        _action_item_id: &str,
        _kind: &str,
        _repository_id: &str,
        _instructions: Option<&str>,
    ) -> Result<String, DomainError> {
        Err(DomainError::BadData(
            CODE_TASK_NO_LLM_PROVIDER_MESSAGE.to_string(),
        ))
    }
}

/// Outcome of reading a call transcript from an external provider (Zoom / Google Meet / Teams).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderTranscriptResult {
    /// Transcript retrieved from provider.
    Found {
        /// Transcript lines/text.
        text: String,
        /// Format (`"vtt"`, `"srt"`, `"txt"`).
        format: String,
    },
    /// Transcript unavailable from provider.
    Unavailable {
        /// Machine-readable reason.
        reason: String,
        /// User-facing explanation.
        message: String,
    },
}

/// Pluggable external video call transcript fetcher.
#[async_trait]
pub trait TranscriptProvider: Send + Sync + fmt::Debug {
    /// Attempts to fetch a transcript from the call's external provider.
    async fn fetch_from_provider(
        &self,
        project_id: &str,
        call: &IncidentVideoCallRecord,
    ) -> Result<ProviderTranscriptResult, DomainError>;
}

/// Reference in-memory transcript provider, for tests. A server that cannot ask meeting
/// providers runs [`UnconfiguredTranscriptProvider`].
#[derive(Debug, Default)]
pub struct ReferenceTranscriptProvider {
    transcripts: RwLock<HashMap<String, ProviderTranscriptResult>>,
}

impl ReferenceTranscriptProvider {
    /// Registers a provider response for `call_id`.
    pub fn set_response(&self, call_id: impl Into<String>, response: ProviderTranscriptResult) {
        self.transcripts
            .write()
            .insert(call_id.into().to_lowercase(), response);
    }
}

#[async_trait]
impl TranscriptProvider for ReferenceTranscriptProvider {
    async fn fetch_from_provider(
        &self,
        _project_id: &str,
        call: &IncidentVideoCallRecord,
    ) -> Result<ProviderTranscriptResult, DomainError> {
        if let Some(res) = self.transcripts.read().get(&call.id.to_lowercase()) {
            return Ok(res.clone());
        }
        Ok(ProviderTranscriptResult::Unavailable {
            reason: "NotReady".to_string(),
            message: format!("No transcript is available from {} yet.", call.provider),
        })
    }
}

/// Why the transcript of a call is not read from its provider on a server that cannot ask
/// meeting providers yet (Node's `VideoCallTranscriptUnavailableReason.NotSupported`).
pub const TRANSCRIPT_NOT_ASKED_REASON: &str = "NotSupported";

/// What the person is told when a call's transcript is not read from its provider: that it
/// is not, and to add it themselves, as Node ends each of its `NotSupported` answers.
pub const TRANSCRIPT_NOT_ASKED_MESSAGE: &str =
    "OneUptime cannot ask the provider for this call's transcript. Add the transcript yourself.";

/// The transcript provider of a server that cannot ask a meeting provider for a call's
/// transcript yet: no transcript is read, and the person is told to add it themselves.
/// Nothing is promised for later.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnconfiguredTranscriptProvider;

#[async_trait]
impl TranscriptProvider for UnconfiguredTranscriptProvider {
    async fn fetch_from_provider(
        &self,
        _project_id: &str,
        _call: &IncidentVideoCallRecord,
    ) -> Result<ProviderTranscriptResult, DomainError> {
        Ok(ProviderTranscriptResult::Unavailable {
            reason: TRANSCRIPT_NOT_ASKED_REASON.to_string(),
            message: TRANSCRIPT_NOT_ASKED_MESSAGE.to_string(),
        })
    }
}

/// Recorded outbound dispatch event for assertions and auditing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchedNotification {
    /// Kind (`"page"`, `"setupReminder"`, `"holidayRefresh"`).
    pub kind: String,
    /// Project UUID.
    pub project_id: String,
    /// Target user or resource UUID.
    pub target_id: String,
    /// Summary message.
    pub message: String,
}

/// Outcome of dispatching an on-call page to one responder (`#14414` Finding 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchPageOutcome {
    /// At least one notification went out immediately.
    Sent,
    /// No notification went out immediately because the person's first rule is delayed
    /// (`notifyAfterMinutes > 0`): the page is `Executing` and counts as reached so the level
    /// waits its escalation time instead of skipping to level 2.
    WaitingForDelayedRules,
    /// No notification could go out (no eligible methods, opted out, or all immediate sends failed).
    Failed,
}

impl DispatchPageOutcome {
    /// Whether the responder counts as reached at this escalation level
    /// (`OnCallEmptyLevel.isOnCallPageLineReached`).
    pub fn is_reached(self) -> bool {
        matches!(self, Self::Sent | Self::WaitingForDelayedRules)
    }
}

/// Pluggable notification & external calendar refresh dispatcher.
#[async_trait]
pub trait NotificationDispatcher: Send + Sync + fmt::Debug {
    /// Dispatches an on-call page to `user_id` for an execution log.
    /// Returns `Ok(true)` if delivered, `Ok(false)` if delivery failed across channels.
    async fn dispatch_page(
        &self,
        project_id: &str,
        execution_log_id: &str,
        user_id: &str,
        message: &str,
    ) -> Result<bool, DomainError>;

    /// Dispatches an on-call page and distinguishes immediate delivery (`Sent`), pending delayed
    /// notification rules (`WaitingForDelayedRules`), and failed/unreached (`Failed`).
    async fn dispatch_page_outcome(
        &self,
        project_id: &str,
        execution_log_id: &str,
        user_id: &str,
        message: &str,
    ) -> Result<DispatchPageOutcome, DomainError> {
        let delivered = self
            .dispatch_page(project_id, execution_log_id, user_id, message)
            .await?;
        Ok(if delivered {
            DispatchPageOutcome::Sent
        } else {
            DispatchPageOutcome::Failed
        })
    }

    /// Dispatches an on-call setup reminder email to `user_id`.
    async fn dispatch_setup_reminder(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<(), DomainError>;

    /// Refreshes an external holiday calendar link and returns parsed holidays + HTTP status.
    async fn refresh_holiday_calendar(
        &self,
        calendar: &HolidayCalendarRecord,
    ) -> Result<(Vec<HolidayDates>, u16), DomainError>;
}

type HolidayResponseMap = HashMap<String, Result<(Vec<HolidayDates>, u16), String>>;

/// Reference dispatcher recording all dispatches and supporting simulated failures, for
/// tests: it sends nothing. A server that cannot page yet runs
/// [`UndeliveredNotificationDispatcher`].
#[derive(Debug, Default)]
pub struct RecordingNotificationDispatcher {
    sent: RwLock<Vec<DispatchedNotification>>,
    undeliverable_users: RwLock<HashSet<String>>,
    delayed_users: RwLock<HashSet<String>>,
    error_users: RwLock<HashMap<String, String>>,
    failed_reminder_users: RwLock<HashSet<String>>,
    holiday_responses: RwLock<HolidayResponseMap>,
    pages: Option<Arc<dyn OnCallStore>>,
}

/// What the recording dispatcher says when it is handed a page that is not written yet: a
/// page goes to the dispatcher only once its row is there, for its rules to claim their runs
/// on (Node's order, `UserNotificationRuleService.startUserNotificationRulesExecution`).
pub const PAGE_NOT_WRITTEN_MESSAGE: &str =
    "The page was handed to the dispatcher before it was written.";

impl RecordingNotificationDispatcher {
    /// A recording dispatcher that also does with each page what a pager does: it finds the
    /// person's page in the run in `store` - written already, or the dispatch is an error -
    /// and writes the page's one notification on it, a push, sent or not as the page went.
    pub fn paging_through(store: Arc<dyn OnCallStore>) -> Self {
        Self {
            pages: Some(store),
            ..Self::default()
        }
    }

    /// Returns all recorded outbound dispatches.
    pub fn sent(&self) -> Vec<DispatchedNotification> {
        self.sent.read().clone()
    }

    /// Marks `user_id` as undeliverable on page dispatch.
    pub fn set_user_undeliverable(&self, user_id: impl Into<String>, undeliverable: bool) {
        let key = user_id.into().to_lowercase();
        let mut guard = self.undeliverable_users.write();
        if undeliverable {
            guard.insert(key);
        } else {
            guard.remove(&key);
        }
    }

    /// Marks `user_id` as having only delayed notification rules (`WaitingForDelayedRules`).
    pub fn set_user_delayed_only(&self, user_id: impl Into<String>, delayed: bool) {
        let key = user_id.into().to_lowercase();
        let mut guard = self.delayed_users.write();
        if delayed {
            guard.insert(key);
        } else {
            guard.remove(&key);
        }
    }

    /// Marks `user_id` as returning a hard dispatch error (simulating DB/transport error).
    pub fn set_user_dispatch_error(&self, user_id: impl Into<String>, error: Option<String>) {
        let key = user_id.into().to_lowercase();
        let mut guard = self.error_users.write();
        match error {
            Some(msg) => {
                guard.insert(key, msg);
            }
            None => {
                guard.remove(&key);
            }
        }
    }

    /// Marks `user_id` as failing setup reminder mail delivery.
    pub fn set_reminder_failure(&self, user_id: impl Into<String>, fails: bool) {
        let key = user_id.into().to_lowercase();
        let mut guard = self.failed_reminder_users.write();
        if fails {
            guard.insert(key);
        } else {
            guard.remove(&key);
        }
    }

    /// Configures a canned holiday refresh result for `calendar_id`.
    pub fn set_holiday_refresh(
        &self,
        calendar_id: impl Into<String>,
        res: Result<(Vec<HolidayDates>, u16), String>,
    ) {
        self.holiday_responses
            .write()
            .insert(calendar_id.into().to_lowercase(), res);
    }
}

#[async_trait]
impl NotificationDispatcher for RecordingNotificationDispatcher {
    async fn dispatch_page(
        &self,
        project_id: &str,
        execution_log_id: &str,
        user_id: &str,
        message: &str,
    ) -> Result<bool, DomainError> {
        let outcome = self
            .dispatch_page_outcome(project_id, execution_log_id, user_id, message)
            .await?;
        Ok(outcome == DispatchPageOutcome::Sent)
    }

    async fn dispatch_page_outcome(
        &self,
        project_id: &str,
        execution_log_id: &str,
        user_id: &str,
        message: &str,
    ) -> Result<DispatchPageOutcome, DomainError> {
        let lower = user_id.to_lowercase();
        if let Some(err_msg) = self.error_users.read().get(&lower).cloned() {
            return Err(DomainError::ServiceUnavailable(err_msg));
        }
        if self.delayed_users.read().contains(&lower) {
            if let Some(store) = &self.pages {
                if let Some(mut page) = store
                    .list_user_on_call_logs(project_id)
                    .await?
                    .into_iter()
                    .find(|p| {
                        p.execution_log_id.eq_ignore_ascii_case(execution_log_id)
                            && p.user_id.eq_ignore_ascii_case(user_id)
                            && p.status
                                == crate::escalation::UserNotificationExecutionStatus::Scheduled
                    })
                {
                    page.status = crate::escalation::UserNotificationExecutionStatus::Executing;
                    page.status_message =
                        Some("Waiting for scheduled notification rules.".to_string());
                    store.upsert_user_on_call_log(page).await?;
                }
            }
            return Ok(DispatchPageOutcome::WaitingForDelayedRules);
        }
        let delivered = !self.undeliverable_users.read().contains(&lower);
        if let Some(store) = &self.pages {
            // The page this dispatch is for: the person's page in the run that has no
            // notification yet, a scheduled one first.
            let messages = store.list_user_on_call_log_timelines(project_id).await?;
            let page = store
                .list_user_on_call_logs(project_id)
                .await?
                .into_iter()
                .filter(|page| {
                    page.execution_log_id.eq_ignore_ascii_case(execution_log_id)
                        && page.user_id.eq_ignore_ascii_case(user_id)
                        && !messages
                            .iter()
                            .any(|m| m.user_on_call_log_id.eq_ignore_ascii_case(&page.id))
                })
                .min_by_key(|page| {
                    page.status != crate::escalation::UserNotificationExecutionStatus::Scheduled
                })
                .ok_or_else(|| DomainError::Internal(PAGE_NOT_WRITTEN_MESSAGE.to_string()))?;
            store
                .upsert_user_on_call_log_timeline(crate::escalation::UserOnCallLogTimelineRecord {
                    id: Uuid::new_v4().to_string(),
                    project_id: page.project_id,
                    user_id: page.user_id,
                    execution_log_id: page.execution_log_id,
                    user_on_call_log_id: page.id,
                    channel: "Push".to_string(),
                    status: if delivered { "Sent" } else { "Error" }.to_string(),
                    status_message: message.to_string(),
                    is_observer: false,
                    acknowledged_at: None,
                    created_at: page.created_at,
                })
                .await?;
        }
        if !delivered {
            return Ok(DispatchPageOutcome::Failed);
        }
        self.sent.write().push(DispatchedNotification {
            kind: "page".to_string(),
            project_id: project_id.to_lowercase(),
            target_id: lower,
            message: format!("[{execution_log_id}] {message}"),
        });
        Ok(DispatchPageOutcome::Sent)
    }

    async fn dispatch_setup_reminder(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<(), DomainError> {
        let lower = user_id.to_lowercase();
        if self.failed_reminder_users.read().contains(&lower) {
            return Err(DomainError::ServiceUnavailable(
                "SMTP delivery failed".to_string(),
            ));
        }
        self.sent.write().push(DispatchedNotification {
            kind: "setupReminder".to_string(),
            project_id: project_id.to_lowercase(),
            target_id: lower,
            message: "Please complete your on-call notification setup.".to_string(),
        });
        Ok(())
    }

    async fn refresh_holiday_calendar(
        &self,
        calendar: &HolidayCalendarRecord,
    ) -> Result<(Vec<HolidayDates>, u16), DomainError> {
        let key = calendar.id.to_lowercase();
        self.sent.write().push(DispatchedNotification {
            kind: "holidayRefresh".to_string(),
            project_id: calendar.project_id.to_lowercase(),
            target_id: key.clone(),
            message: format!("Refreshing calendar {}", calendar.name),
        });
        if let Some(canned) = self.holiday_responses.read().get(&key) {
            return match canned {
                Ok(v) => Ok(v.clone()),
                Err(msg) => Err(DomainError::ServiceUnavailable(msg.clone())),
            };
        }
        Ok((calendar.holidays.clone(), 200))
    }
}

/// What a setup reminder that could not be sent answers (Node's
/// `OnCallSetupReminderService`, `SetupReminderOutcome.Failed`).
pub const SETUP_REMINDER_NOT_SENT_MESSAGE: &str = "We could not send this reminder. Nothing was delivered - try again, and check the notification settings for this install if it keeps failing.";

/// What a holiday calendar's read says when its link could not be read (Node's
/// `ExternalCalendarReadError.Unreachable`, written in `lastReadError`).
pub const HOLIDAY_CALENDAR_UNREACHABLE: &str = "Unreachable";

/// The dispatcher of a server that cannot page anybody yet (#14048): it sends nothing and
/// keeps nothing. Each page is not delivered, so the page and the run's line for it end as
/// errors and its level moves on at once; a setup reminder is not sent, in Node's words; and
/// a holiday calendar's link is not read, as Node writes a link it could not reach.
#[derive(Debug, Default, Clone, Copy)]
pub struct UndeliveredNotificationDispatcher;

#[async_trait]
impl NotificationDispatcher for UndeliveredNotificationDispatcher {
    async fn dispatch_page(
        &self,
        _project_id: &str,
        _execution_log_id: &str,
        _user_id: &str,
        _message: &str,
    ) -> Result<bool, DomainError> {
        Ok(false)
    }

    async fn dispatch_setup_reminder(
        &self,
        _project_id: &str,
        _user_id: &str,
    ) -> Result<(), DomainError> {
        Err(DomainError::ServiceUnavailable(
            SETUP_REMINDER_NOT_SENT_MESSAGE.to_string(),
        ))
    }

    async fn refresh_holiday_calendar(
        &self,
        _calendar: &HolidayCalendarRecord,
    ) -> Result<(Vec<HolidayDates>, u16), DomainError> {
        Err(DomainError::ServiceUnavailable(
            HOLIDAY_CALENDAR_UNREACHABLE.to_string(),
        ))
    }
}

// ============================================================================
// Wave 3 Storage Trait & In-Memory Reference Implementation
// ============================================================================

/// Storage trait backing all Wave 3 domain engines and HTTP routes.
#[async_trait]
pub trait IncidentsStore: Send + Sync + fmt::Debug {
    /// Returns the underlying PostgreSQL pool when this store is backed by Postgres,
    /// or `None` for the in-memory reference store.
    fn pg_pool(&self) -> Option<&sqlx::PgPool> {
        None
    }

    /// Loads a project by UUID.
    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectRecord>, DomainError>;
    /// Upserts a project record.
    async fn upsert_project(&self, project: ProjectRecord) -> Result<(), DomainError>;
    /// Atomically allocates the next counter value for `(project_id, kind)`:
    /// `GREATEST(counter + 1, COALESCE(startsAt, 0))` and returns `(counter, prefix)`.
    async fn take_next_number(
        &self,
        project_id: &str,
        kind: NumberKind,
    ) -> Result<(i64, Option<String>), DomainError>;

    /// Lists ordered state definitions for `(project_id, record_kind)`.
    async fn list_states(
        &self,
        project_id: &str,
        record_kind: StateTimelineRecordKind,
    ) -> Result<Vec<StateDefinition>, DomainError>;
    /// Upserts a state definition.
    async fn upsert_state(
        &self,
        record_kind: StateTimelineRecordKind,
        state: StateDefinition,
    ) -> Result<(), DomainError>;

    /// Lists live (non-deleted) timeline rows for `(record_kind, record_id)`.
    async fn list_timeline_rows(
        &self,
        record_kind: StateTimelineRecordKind,
        record_id: &str,
    ) -> Result<Vec<StateTimelineRow>, DomainError>;
    /// Inserts or updates a timeline row.
    async fn save_timeline_row(&self, row: StateTimelineRow) -> Result<(), DomainError>;
    /// Removes a timeline row by ID.
    async fn delete_timeline_row(
        &self,
        record_kind: StateTimelineRecordKind,
        record_id: &str,
        row_id: &str,
    ) -> Result<bool, DomainError>;
    /// Updates the current state ID on the parent record.
    async fn set_record_current_state(
        &self,
        record_kind: StateTimelineRecordKind,
        record_id: &str,
        state_id: &str,
        resolved_at: Option<DateTime<Utc>>,
    ) -> Result<(), DomainError>;

    /// Loads an incident by UUID.
    async fn get_incident(&self, incident_id: &str) -> Result<Option<IncidentRecord>, DomainError>;
    /// Lists all incidents in a project.
    async fn list_incidents(&self, project_id: &str) -> Result<Vec<IncidentRecord>, DomainError>;
    /// Upserts an incident.
    async fn upsert_incident(&self, incident: IncidentRecord) -> Result<(), DomainError>;

    /// Loads an alert by UUID.
    async fn get_alert(&self, alert_id: &str) -> Result<Option<AlertRecord>, DomainError>;
    /// Lists all alerts in a project.
    async fn list_alerts(&self, project_id: &str) -> Result<Vec<AlertRecord>, DomainError>;
    /// Upserts an alert.
    async fn upsert_alert(&self, alert: AlertRecord) -> Result<(), DomainError>;

    /// Loads an episode by kind and UUID.
    async fn get_episode(
        &self,
        kind: EpisodeKind,
        episode_id: &str,
    ) -> Result<Option<EpisodeRecord>, DomainError>;
    /// Lists episodes of `kind` in `project_id`.
    async fn list_episodes(
        &self,
        project_id: &str,
        kind: EpisodeKind,
    ) -> Result<Vec<EpisodeRecord>, DomainError>;
    /// Upserts an episode.
    async fn upsert_episode(&self, episode: EpisodeRecord) -> Result<(), DomainError>;

    /// Lists all episode memberships for a record (across episodes of the same kind).
    async fn list_memberships_for_record(
        &self,
        project_id: &str,
        kind: EpisodeKind,
        record_id: &str,
    ) -> Result<Vec<EpisodeMemberRecord>, DomainError>;
    /// Lists all members of a given episode.
    async fn list_members_of_episode(
        &self,
        kind: EpisodeKind,
        episode_id: &str,
    ) -> Result<Vec<EpisodeMemberRecord>, DomainError>;
    /// Inserts an episode membership row.
    async fn add_episode_member(&self, member: EpisodeMemberRecord) -> Result<(), DomainError>;

    /// Loads a stored file blob by UUID.
    async fn get_file(&self, file_id: &str) -> Result<Option<FileRecord>, DomainError>;
    /// Stores a file blob.
    async fn upsert_file(&self, file: FileRecord) -> Result<(), DomainError>;

    /// Loads a note by kind and UUID.
    async fn get_note(
        &self,
        kind: NoteKind,
        note_id: &str,
    ) -> Result<Option<NoteRecord>, DomainError>;
    /// Upserts a note.
    async fn upsert_note(&self, note: NoteRecord) -> Result<(), DomainError>;

    /// Loads public note approval policy for `(project_id, note_kind)`.
    async fn get_approval_policy(
        &self,
        project_id: &str,
        note_kind: NoteKind,
    ) -> Result<Option<PublicNoteApprovalPolicy>, DomainError>;
    /// Upserts public note approval policy.
    async fn upsert_approval_policy(
        &self,
        note_kind: NoteKind,
        policy: PublicNoteApprovalPolicy,
    ) -> Result<(), DomainError>;

    /// Loads public note approval request for `(note_kind, note_id)`.
    async fn get_approval_request(
        &self,
        note_kind: NoteKind,
        note_id: &str,
    ) -> Result<Option<PublicNoteApprovalRequestRecord>, DomainError>;
    /// Upserts a public note approval request.
    async fn upsert_approval_request(
        &self,
        req: PublicNoteApprovalRequestRecord,
    ) -> Result<(), DomainError>;

    /// Appends one or more feed items (server writes skip membership validation).
    async fn append_feed_items(&self, items: Vec<FeedItemRecord>) -> Result<(), DomainError>;
    /// Lists feed items for `(record_kind, record_id)`.
    async fn list_feed_items(
        &self,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Vec<FeedItemRecord>, DomainError>;

    /// Lists action items for an incident.
    async fn list_action_items(
        &self,
        incident_id: &str,
    ) -> Result<Vec<PostmortemActionItemRecord>, DomainError>;
    /// Gets an action item by UUID.
    async fn get_action_item(
        &self,
        action_item_id: &str,
    ) -> Result<Option<PostmortemActionItemRecord>, DomainError>;
    /// Upserts an action item.
    async fn upsert_action_item(&self, item: PostmortemActionItemRecord)
        -> Result<(), DomainError>;

    /// Gets a video call by UUID.
    async fn get_video_call(
        &self,
        call_id: &str,
    ) -> Result<Option<IncidentVideoCallRecord>, DomainError>;
    /// Upserts a video call.
    async fn upsert_video_call(&self, call: IncidentVideoCallRecord) -> Result<(), DomainError>;

    /// Lists affected resources in a project.
    async fn list_affected_resources(
        &self,
        project_id: &str,
    ) -> Result<Vec<AffectedResourceEntry>, DomainError>;
    /// Upserts an affected resource catalog entry.
    async fn upsert_affected_resource(
        &self,
        entry: AffectedResourceEntry,
    ) -> Result<(), DomainError>;

    /// Gets a monitor by UUID.
    async fn get_monitor(&self, monitor_id: &str) -> Result<Option<MonitorSummary>, DomainError>;
    /// Lists all monitors in a project.
    async fn list_monitors(&self, project_id: &str) -> Result<Vec<MonitorSummary>, DomainError>;
    /// Upserts a monitor summary.
    async fn upsert_monitor(&self, monitor: MonitorSummary) -> Result<(), DomainError>;
    /// Lists `(id, name)` pairs for the project's incident severities and alert severities
    /// (ordered by `order`, used by monitor-driven Fire Drill `#13876`).
    async fn list_project_severities(
        &self,
        _project_id: &str,
    ) -> Result<(Vec<(String, String)>, Vec<(String, String)>), DomainError> {
        Ok((Vec::new(), Vec::new()))
    }

    /// Lists status pages in a project.
    async fn list_status_pages(
        &self,
        project_id: &str,
    ) -> Result<Vec<StatusPageSummary>, DomainError>;
    /// Upserts a status page summary.
    async fn upsert_status_page(&self, page: StatusPageSummary) -> Result<(), DomainError>;

    /// Lists notification audit entries for `(record_kind, record_id)`.
    async fn list_who_was_told(
        &self,
        project_id: &str,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Vec<WhoWasToldEntry>, DomainError>;
    /// Appends a notification audit entry.
    async fn add_who_was_told(&self, entry: WhoWasToldEntry) -> Result<(), DomainError>;

    /// Lists AI activity logs for a project.
    async fn list_ai_activity_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<AiActivityLogEntry>, DomainError>;
    /// Appends an AI activity log entry.
    async fn add_ai_activity_log(&self, entry: AiActivityLogEntry) -> Result<(), DomainError>;
    /// Supplementary AI insights/outcomes rows (not-started reasons, held pages, PR fixes,
    /// preventive insights) for a project (#14083).
    async fn list_ai_activity_extras(
        &self,
        _project_id: &str,
    ) -> Result<AiActivityStoreExtras, DomainError> {
        Ok(AiActivityStoreExtras::default())
    }
}

/// Complete thread-safe in-memory reference implementation of `IncidentsStore`.
#[derive(Debug, Default)]
pub struct InMemoryIncidentsStore {
    projects: RwLock<HashMap<String, ProjectRecord>>,
    states: RwLock<HashMap<(String, StateTimelineRecordKind), Vec<StateDefinition>>>,
    timelines: RwLock<HashMap<(StateTimelineRecordKind, String), Vec<StateTimelineRow>>>,
    incidents: RwLock<HashMap<String, IncidentRecord>>,
    alerts: RwLock<HashMap<String, AlertRecord>>,
    episodes: RwLock<HashMap<(EpisodeKind, String), EpisodeRecord>>,
    episode_members: RwLock<Vec<EpisodeMemberRecord>>,
    files: RwLock<HashMap<String, FileRecord>>,
    notes: RwLock<HashMap<(NoteKind, String), NoteRecord>>,
    approval_policies: RwLock<HashMap<(String, NoteKind), PublicNoteApprovalPolicy>>,
    approval_requests: RwLock<HashMap<(NoteKind, String), PublicNoteApprovalRequestRecord>>,
    feeds: RwLock<Vec<FeedItemRecord>>,
    action_items: RwLock<HashMap<String, PostmortemActionItemRecord>>,
    video_calls: RwLock<HashMap<String, IncidentVideoCallRecord>>,
    affected_resources: RwLock<Vec<AffectedResourceEntry>>,
    monitors: RwLock<HashMap<String, MonitorSummary>>,
    status_pages: RwLock<HashMap<String, StatusPageSummary>>,
    who_was_told: RwLock<Vec<WhoWasToldEntry>>,
    ai_logs: RwLock<Vec<AiActivityLogEntry>>,
    ai_extras: RwLock<HashMap<String, AiActivityStoreExtras>>,
}

impl InMemoryIncidentsStore {
    /// Stores supplementary AI activity rows for a project (used in tests).
    pub fn set_ai_activity_extras(&self, project_id: &str, extras: AiActivityStoreExtras) {
        self.ai_extras
            .write()
            .insert(project_id.to_lowercase(), extras);
    }
}

impl InMemoryIncidentsStore {
    /// Creates an empty in-memory incidents store.
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl IncidentsStore for InMemoryIncidentsStore {
    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectRecord>, DomainError> {
        Ok(self
            .projects
            .read()
            .get(&project_id.to_lowercase())
            .cloned())
    }

    async fn upsert_project(&self, mut project: ProjectRecord) -> Result<(), DomainError> {
        project.id = project.id.to_lowercase();
        self.projects.write().insert(project.id.clone(), project);
        Ok(())
    }

    async fn take_next_number(
        &self,
        project_id: &str,
        kind: NumberKind,
    ) -> Result<(i64, Option<String>), DomainError> {
        let mut projects = self.projects.write();
        let proj = projects
            .get_mut(&project_id.to_lowercase())
            .ok_or_else(|| DomainError::NotFound("Project not found.".to_string()))?;
        let seq = proj
            .sequences
            .entry(kind)
            .or_insert_with(|| NumberSequenceConfig {
                counter: 0,
                starts_at: None,
                prefix: None,
            });
        // Exact Postgres SQL semantics: GREATEST(counter + 1, COALESCE(startsAt, 0))
        let next = (seq.counter + 1).max(seq.starts_at.unwrap_or(0));
        seq.counter = next;
        Ok((next, seq.prefix.clone()))
    }

    async fn list_states(
        &self,
        project_id: &str,
        record_kind: StateTimelineRecordKind,
    ) -> Result<Vec<StateDefinition>, DomainError> {
        let mut list = self
            .states
            .read()
            .get(&(project_id.to_lowercase(), record_kind))
            .cloned()
            .unwrap_or_default();
        list.sort_by_key(|s| (s.order.unwrap_or(i32::MAX), s.id.clone()));
        Ok(list)
    }

    async fn upsert_state(
        &self,
        record_kind: StateTimelineRecordKind,
        mut state: StateDefinition,
    ) -> Result<(), DomainError> {
        state.id = state.id.to_lowercase();
        state.project_id = state.project_id.to_lowercase();
        let mut guard = self.states.write();
        let list = guard
            .entry((state.project_id.clone(), record_kind))
            .or_default();
        if let Some(existing) = list.iter_mut().find(|s| s.id == state.id) {
            *existing = state;
        } else {
            list.push(state);
        }
        Ok(())
    }

    async fn list_timeline_rows(
        &self,
        record_kind: StateTimelineRecordKind,
        record_id: &str,
    ) -> Result<Vec<StateTimelineRow>, DomainError> {
        let mut rows: Vec<StateTimelineRow> = self
            .timelines
            .read()
            .get(&(record_kind, record_id.to_lowercase()))
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.deleted_at.is_none())
            .collect();
        rows.sort_by(|a, b| {
            a.starts_at
                .cmp(&b.starts_at)
                .then_with(|| match (a.ends_at, b.ends_at) {
                    (None, None) => std::cmp::Ordering::Equal,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (Some(x), Some(y)) => x.cmp(&y),
                })
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(rows)
    }

    async fn save_timeline_row(&self, mut row: StateTimelineRow) -> Result<(), DomainError> {
        row.id = row.id.to_lowercase();
        row.record_id = row.record_id.to_lowercase();
        row.project_id = row.project_id.to_lowercase();
        row.state_id = row.state_id.to_lowercase();
        let mut guard = self.timelines.write();
        let rows = guard
            .entry((row.record_kind, row.record_id.clone()))
            .or_default();
        if let Some(existing) = rows.iter_mut().find(|r| r.id == row.id) {
            *existing = row;
        } else {
            rows.push(row);
        }
        Ok(())
    }

    async fn delete_timeline_row(
        &self,
        record_kind: StateTimelineRecordKind,
        record_id: &str,
        row_id: &str,
    ) -> Result<bool, DomainError> {
        let mut guard = self.timelines.write();
        let Some(rows) = guard.get_mut(&(record_kind, record_id.to_lowercase())) else {
            return Ok(false);
        };
        let target = row_id.to_lowercase();
        let before = rows.len();
        rows.retain(|r| r.id != target);
        Ok(rows.len() < before)
    }

    async fn set_record_current_state(
        &self,
        record_kind: StateTimelineRecordKind,
        record_id: &str,
        state_id: &str,
        resolved_at: Option<DateTime<Utc>>,
    ) -> Result<(), DomainError> {
        let rid = record_id.to_lowercase();
        let sid = state_id.to_lowercase();
        match record_kind {
            StateTimelineRecordKind::Incident => {
                if let Some(inc) = self.incidents.write().get_mut(&rid) {
                    inc.current_incident_state_id = sid;
                }
            }
            StateTimelineRecordKind::Alert => {
                if let Some(alert) = self.alerts.write().get_mut(&rid) {
                    alert.current_alert_state_id = sid;
                }
            }
            StateTimelineRecordKind::IncidentEpisode => {
                if let Some(ep) = self.episodes.write().get_mut(&(EpisodeKind::Incident, rid)) {
                    ep.current_state_id = sid;
                    ep.resolved_at = resolved_at;
                }
            }
            StateTimelineRecordKind::AlertEpisode => {
                if let Some(ep) = self.episodes.write().get_mut(&(EpisodeKind::Alert, rid)) {
                    ep.current_state_id = sid;
                    ep.resolved_at = resolved_at;
                }
            }
            StateTimelineRecordKind::ScheduledMaintenance => {}
        }
        Ok(())
    }

    async fn get_incident(&self, incident_id: &str) -> Result<Option<IncidentRecord>, DomainError> {
        Ok(self
            .incidents
            .read()
            .get(&incident_id.to_lowercase())
            .cloned())
    }

    async fn list_incidents(&self, project_id: &str) -> Result<Vec<IncidentRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut out: Vec<IncidentRecord> = self
            .incidents
            .read()
            .values()
            .filter(|i| i.project_id == pid)
            .cloned()
            .collect();
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn upsert_incident(&self, mut incident: IncidentRecord) -> Result<(), DomainError> {
        incident.id = incident.id.to_lowercase();
        incident.project_id = incident.project_id.to_lowercase();
        incident.current_incident_state_id = incident.current_incident_state_id.to_lowercase();
        self.incidents.write().insert(incident.id.clone(), incident);
        Ok(())
    }

    async fn get_alert(&self, alert_id: &str) -> Result<Option<AlertRecord>, DomainError> {
        Ok(self.alerts.read().get(&alert_id.to_lowercase()).cloned())
    }

    async fn list_alerts(&self, project_id: &str) -> Result<Vec<AlertRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut out: Vec<AlertRecord> = self
            .alerts
            .read()
            .values()
            .filter(|a| a.project_id == pid)
            .cloned()
            .collect();
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn upsert_alert(&self, mut alert: AlertRecord) -> Result<(), DomainError> {
        alert.id = alert.id.to_lowercase();
        alert.project_id = alert.project_id.to_lowercase();
        alert.current_alert_state_id = alert.current_alert_state_id.to_lowercase();
        self.alerts.write().insert(alert.id.clone(), alert);
        Ok(())
    }

    async fn get_episode(
        &self,
        kind: EpisodeKind,
        episode_id: &str,
    ) -> Result<Option<EpisodeRecord>, DomainError> {
        Ok(self
            .episodes
            .read()
            .get(&(kind, episode_id.to_lowercase()))
            .cloned())
    }

    async fn list_episodes(
        &self,
        project_id: &str,
        kind: EpisodeKind,
    ) -> Result<Vec<EpisodeRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut out: Vec<EpisodeRecord> = self
            .episodes
            .read()
            .iter()
            .filter(|((k, _), ep)| *k == kind && ep.project_id == pid)
            .map(|(_, ep)| ep.clone())
            .collect();
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn upsert_episode(&self, mut episode: EpisodeRecord) -> Result<(), DomainError> {
        episode.id = episode.id.to_lowercase();
        episode.project_id = episode.project_id.to_lowercase();
        episode.current_state_id = episode.current_state_id.to_lowercase();
        self.episodes
            .write()
            .insert((episode.kind, episode.id.clone()), episode);
        Ok(())
    }

    async fn list_memberships_for_record(
        &self,
        project_id: &str,
        kind: EpisodeKind,
        record_id: &str,
    ) -> Result<Vec<EpisodeMemberRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let rid = record_id.to_lowercase();
        Ok(self
            .episode_members
            .read()
            .iter()
            .filter(|m| m.project_id == pid && m.kind == kind && m.record_id == rid)
            .cloned()
            .collect())
    }

    async fn list_members_of_episode(
        &self,
        kind: EpisodeKind,
        episode_id: &str,
    ) -> Result<Vec<EpisodeMemberRecord>, DomainError> {
        let eid = episode_id.to_lowercase();
        Ok(self
            .episode_members
            .read()
            .iter()
            .filter(|m| m.kind == kind && m.episode_id == eid)
            .cloned()
            .collect())
    }

    async fn add_episode_member(&self, mut member: EpisodeMemberRecord) -> Result<(), DomainError> {
        member.id = member.id.to_lowercase();
        member.project_id = member.project_id.to_lowercase();
        member.episode_id = member.episode_id.to_lowercase();
        member.record_id = member.record_id.to_lowercase();
        let mut guard = self.episode_members.write();
        if !guard.iter().any(|m| {
            m.kind == member.kind
                && m.episode_id == member.episode_id
                && m.record_id == member.record_id
        }) {
            guard.push(member);
        }
        Ok(())
    }

    async fn get_file(&self, file_id: &str) -> Result<Option<FileRecord>, DomainError> {
        Ok(self.files.read().get(&file_id.to_lowercase()).cloned())
    }

    async fn upsert_file(&self, mut file: FileRecord) -> Result<(), DomainError> {
        file.id = file.id.to_lowercase();
        file.project_id = file.project_id.to_lowercase();
        self.files.write().insert(file.id.clone(), file);
        Ok(())
    }

    async fn get_note(
        &self,
        kind: NoteKind,
        note_id: &str,
    ) -> Result<Option<NoteRecord>, DomainError> {
        Ok(self
            .notes
            .read()
            .get(&(kind, note_id.to_lowercase()))
            .cloned())
    }

    async fn upsert_note(&self, mut note: NoteRecord) -> Result<(), DomainError> {
        note.id = note.id.to_lowercase();
        note.project_id = note.project_id.to_lowercase();
        note.parent_id = note.parent_id.to_lowercase();
        self.notes
            .write()
            .insert((note.kind, note.id.clone()), note);
        Ok(())
    }

    async fn get_approval_policy(
        &self,
        project_id: &str,
        note_kind: NoteKind,
    ) -> Result<Option<PublicNoteApprovalPolicy>, DomainError> {
        Ok(self
            .approval_policies
            .read()
            .get(&(project_id.to_lowercase(), note_kind))
            .cloned())
    }

    async fn upsert_approval_policy(
        &self,
        note_kind: NoteKind,
        mut policy: PublicNoteApprovalPolicy,
    ) -> Result<(), DomainError> {
        policy.project_id = policy.project_id.to_lowercase();
        self.approval_policies
            .write()
            .insert((policy.project_id.clone(), note_kind), policy);
        Ok(())
    }

    async fn get_approval_request(
        &self,
        note_kind: NoteKind,
        note_id: &str,
    ) -> Result<Option<PublicNoteApprovalRequestRecord>, DomainError> {
        Ok(self
            .approval_requests
            .read()
            .get(&(note_kind, note_id.to_lowercase()))
            .cloned())
    }

    async fn upsert_approval_request(
        &self,
        mut req: PublicNoteApprovalRequestRecord,
    ) -> Result<(), DomainError> {
        req.id = req.id.to_lowercase();
        req.project_id = req.project_id.to_lowercase();
        req.note_id = req.note_id.to_lowercase();
        self.approval_requests
            .write()
            .insert((req.note_kind, req.note_id.clone()), req);
        Ok(())
    }

    async fn append_feed_items(&self, items: Vec<FeedItemRecord>) -> Result<(), DomainError> {
        let mut guard = self.feeds.write();
        for mut item in items {
            item.project_id = item.project_id.to_lowercase();
            item.record_id = item.record_id.to_lowercase();
            guard.push(item);
        }
        Ok(())
    }

    async fn list_feed_items(
        &self,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Vec<FeedItemRecord>, DomainError> {
        let rid = record_id.to_lowercase();
        Ok(self
            .feeds
            .read()
            .iter()
            .filter(|f| f.record_kind == record_kind && f.record_id == rid)
            .cloned()
            .collect())
    }

    async fn list_action_items(
        &self,
        incident_id: &str,
    ) -> Result<Vec<PostmortemActionItemRecord>, DomainError> {
        let iid = incident_id.to_lowercase();
        let mut items: Vec<PostmortemActionItemRecord> = self
            .action_items
            .read()
            .values()
            .filter(|i| i.incident_id == iid)
            .cloned()
            .collect();
        items.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(items)
    }

    async fn get_action_item(
        &self,
        action_item_id: &str,
    ) -> Result<Option<PostmortemActionItemRecord>, DomainError> {
        Ok(self
            .action_items
            .read()
            .get(&action_item_id.to_lowercase())
            .cloned())
    }

    async fn upsert_action_item(
        &self,
        mut item: PostmortemActionItemRecord,
    ) -> Result<(), DomainError> {
        item.id = item.id.to_lowercase();
        item.project_id = item.project_id.to_lowercase();
        item.incident_id = item.incident_id.to_lowercase();
        self.action_items.write().insert(item.id.clone(), item);
        Ok(())
    }

    async fn get_video_call(
        &self,
        call_id: &str,
    ) -> Result<Option<IncidentVideoCallRecord>, DomainError> {
        Ok(self
            .video_calls
            .read()
            .get(&call_id.to_lowercase())
            .cloned())
    }

    async fn upsert_video_call(
        &self,
        mut call: IncidentVideoCallRecord,
    ) -> Result<(), DomainError> {
        call.id = call.id.to_lowercase();
        call.project_id = call.project_id.to_lowercase();
        call.incident_id = call.incident_id.to_lowercase();
        self.video_calls.write().insert(call.id.clone(), call);
        Ok(())
    }

    async fn list_affected_resources(
        &self,
        project_id: &str,
    ) -> Result<Vec<AffectedResourceEntry>, DomainError> {
        let pid = project_id.to_lowercase();
        Ok(self
            .affected_resources
            .read()
            .iter()
            .filter(|r| r.project_id == pid)
            .cloned()
            .collect())
    }

    async fn upsert_affected_resource(
        &self,
        mut entry: AffectedResourceEntry,
    ) -> Result<(), DomainError> {
        entry.id = entry.id.to_lowercase();
        entry.project_id = entry.project_id.to_lowercase();
        let mut guard = self.affected_resources.write();
        if let Some(existing) = guard
            .iter_mut()
            .find(|r| r.id == entry.id && r.kind == entry.kind)
        {
            *existing = entry;
        } else {
            guard.push(entry);
        }
        Ok(())
    }

    async fn get_monitor(&self, monitor_id: &str) -> Result<Option<MonitorSummary>, DomainError> {
        Ok(self
            .monitors
            .read()
            .get(&monitor_id.to_lowercase())
            .cloned())
    }

    async fn list_monitors(&self, project_id: &str) -> Result<Vec<MonitorSummary>, DomainError> {
        let pid = project_id.to_lowercase();
        Ok(self
            .monitors
            .read()
            .values()
            .filter(|m| m.project_id == pid)
            .cloned()
            .collect())
    }

    async fn upsert_monitor(&self, mut monitor: MonitorSummary) -> Result<(), DomainError> {
        monitor.id = monitor.id.to_lowercase();
        monitor.project_id = monitor.project_id.to_lowercase();
        self.monitors.write().insert(monitor.id.clone(), monitor);
        Ok(())
    }

    async fn list_status_pages(
        &self,
        project_id: &str,
    ) -> Result<Vec<StatusPageSummary>, DomainError> {
        let pid = project_id.to_lowercase();
        Ok(self
            .status_pages
            .read()
            .values()
            .filter(|s| s.project_id == pid)
            .cloned()
            .collect())
    }

    async fn upsert_status_page(&self, mut page: StatusPageSummary) -> Result<(), DomainError> {
        page.id = page.id.to_lowercase();
        page.project_id = page.project_id.to_lowercase();
        self.status_pages.write().insert(page.id.clone(), page);
        Ok(())
    }

    async fn list_who_was_told(
        &self,
        project_id: &str,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Vec<WhoWasToldEntry>, DomainError> {
        let pid = project_id.to_lowercase();
        let rid = record_id.to_lowercase();
        Ok(self
            .who_was_told
            .read()
            .iter()
            .filter(|e| e.project_id == pid && e.record_kind == record_kind && e.record_id == rid)
            .cloned()
            .collect())
    }

    async fn add_who_was_told(&self, mut entry: WhoWasToldEntry) -> Result<(), DomainError> {
        entry.id = entry.id.to_lowercase();
        entry.project_id = entry.project_id.to_lowercase();
        entry.record_id = entry.record_id.to_lowercase();
        self.who_was_told.write().push(entry);
        Ok(())
    }

    async fn list_ai_activity_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<AiActivityLogEntry>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut logs: Vec<AiActivityLogEntry> = self
            .ai_logs
            .read()
            .iter()
            .filter(|l| l.project_id == pid)
            .cloned()
            .collect();
        logs.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
        Ok(logs)
    }

    async fn add_ai_activity_log(&self, mut entry: AiActivityLogEntry) -> Result<(), DomainError> {
        entry.id = entry.id.to_lowercase();
        entry.project_id = entry.project_id.to_lowercase();
        entry.subject_id = entry.subject_id.to_lowercase();
        self.ai_logs.write().push(entry);
        Ok(())
    }

    async fn list_ai_activity_extras(
        &self,
        project_id: &str,
    ) -> Result<AiActivityStoreExtras, DomainError> {
        Ok(self
            .ai_extras
            .read()
            .get(&project_id.to_lowercase())
            .cloned()
            .unwrap_or_default())
    }
}

// ============================================================================
// Wave 4 Storage Trait & In-Memory Reference Implementation
// ============================================================================

/// Storage trait backing all Wave 4 on-call engines and HTTP routes.
#[async_trait]
pub trait OnCallStore: Send + Sync + fmt::Debug {
    /// Loads a policy by UUID.
    async fn get_policy(&self, policy_id: &str) -> Result<Option<OnCallPolicyRecord>, DomainError>;
    /// Lists policies in `project_id`.
    async fn list_policies(&self, project_id: &str)
        -> Result<Vec<OnCallPolicyRecord>, DomainError>;
    /// Upserts a policy.
    async fn upsert_policy(&self, policy: OnCallPolicyRecord) -> Result<(), DomainError>;

    /// Lists escalation rules for `policy_id` (ordered dynamically by `(order, id)`).
    async fn list_escalation_rules(
        &self,
        policy_id: &str,
    ) -> Result<Vec<EscalationRuleRecord>, DomainError>;
    /// Upserts an escalation rule.
    async fn upsert_escalation_rule(&self, rule: EscalationRuleRecord) -> Result<(), DomainError>;
    /// Deletes an escalation rule (for testing mid-run edits/deletes).
    async fn delete_escalation_rule(
        &self,
        policy_id: &str,
        rule_id: &str,
    ) -> Result<bool, DomainError>;

    /// Loads a schedule by UUID.
    async fn get_schedule(
        &self,
        schedule_id: &str,
    ) -> Result<Option<OnCallScheduleRecord>, DomainError>;
    /// Lists schedules in `project_id` ordered by name.
    async fn list_schedules(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallScheduleRecord>, DomainError>;
    /// Upserts a schedule.
    async fn upsert_schedule(&self, schedule: OnCallScheduleRecord) -> Result<(), DomainError>;
    /// Atomically verifies `expected_version` and persists updated layers/users for `schedule_id`.
    /// Returns `DomainError::Conflict` (409) when the stored version differs.
    async fn compare_and_save_schedule_layers(
        &self,
        schedule_id: &str,
        expected_version: &str,
        new_layers: Vec<StoredScheduleLayer>,
    ) -> Result<ScheduleLayersState, DomainError>;
    /// Updates cached roster fields (`currentUserIdOnRoster`, `nextUserIdOnRoster`, handoff times)
    /// and bumps `shiftConfigVersion` after a schedule layer save (`#13928`).
    async fn refresh_schedule_roster_and_bump_version(
        &self,
        schedule_id: &str,
        current_user_id: Option<String>,
        next_user_id: Option<String>,
        roster_start_at: Option<DateTime<Utc>>,
        roster_handoff_at: Option<DateTime<Utc>>,
        roster_off_hours_until: Option<DateTime<Utc>>,
    ) -> Result<(), DomainError> {
        let _ = (
            schedule_id,
            current_user_id,
            next_user_id,
            roster_start_at,
            roster_handoff_at,
            roster_off_hours_until,
        );
        Ok(())
    }
    /// Resolves human-readable label names for `label_ids` in `project_id` (used for create-scope
    /// label refusal wording, `#13928`).
    async fn resolve_label_names(
        &self,
        _project_id: &str,
        _label_ids: &[String],
    ) -> Result<HashMap<String, String>, DomainError> {
        Ok(HashMap::new())
    }

    /// The users among `user_ids` who are members of `project_id`, lower-cased
    /// (`ProjectScopedReferenceValidator.findProjectMemberIds`): a membership in any of its
    /// teams makes one, an invitation still pending included - the people the dashboard's
    /// pickers offer.
    async fn find_project_member_ids(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashSet<String>, DomainError>;

    /// Lists overrides in `project_id`.
    async fn list_overrides(
        &self,
        project_id: &str,
    ) -> Result<Vec<StoredUserOverride>, DomainError>;
    /// Gets an override by UUID.
    async fn get_override(
        &self,
        override_id: &str,
    ) -> Result<Option<StoredUserOverride>, DomainError>;
    /// Upserts an override.
    async fn upsert_override(&self, ov: StoredUserOverride) -> Result<(), DomainError>;

    /// Lists time logs in `project_id`.
    async fn list_time_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallTimeLogRecord>, DomainError>;
    /// Upserts a time log.
    async fn upsert_time_log(&self, log: OnCallTimeLogRecord) -> Result<(), DomainError>;

    /// Gets a team by UUID.
    async fn get_team(&self, team_id: &str) -> Result<Option<TeamRecord>, DomainError>;
    /// Lists teams in `project_id`.
    async fn list_teams(&self, project_id: &str) -> Result<Vec<TeamRecord>, DomainError>;
    /// Upserts a team.
    async fn upsert_team(&self, team: TeamRecord) -> Result<(), DomainError>;

    /// Gets a user readiness profile in `project_id`.
    async fn get_user_readiness(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Option<UserReadinessProfile>, DomainError>;
    /// Lists all user readiness profiles in `project_id`.
    async fn list_user_readiness(
        &self,
        project_id: &str,
    ) -> Result<Vec<UserReadinessProfile>, DomainError>;
    /// Upserts a user readiness profile.
    async fn upsert_user_readiness(&self, profile: UserReadinessProfile)
        -> Result<(), DomainError>;
    /// What the readiness of `user_ids` is worked out from, in the project or not: one that is
    /// no account is left out.
    async fn readiness_facts(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<Vec<ReadinessFacts>, DomainError> {
        let mut facts = Vec::with_capacity(user_ids.len());
        for user_id in user_ids {
            if let Some(profile) = self.get_user_readiness(project_id, user_id).await? {
                let undelivered = profile
                    .methods
                    .iter()
                    .filter(|method| method.is_undelivered)
                    .map(|method| (method.method_id.clone(), Vec::new()))
                    .collect();
                facts.push(ReadinessFacts {
                    profile,
                    undelivered,
                    ..ReadinessFacts::default()
                });
            }
        }
        Ok(facts)
    }
    /// What of the project and the server readiness turns on.
    async fn get_project_readiness_settings(
        &self,
        _project_id: &str,
    ) -> Result<ProjectReadinessSettings, DomainError> {
        Ok(ProjectReadinessSettings::default())
    }

    /// Gets a project's default paging ladder.
    async fn get_default_paging_ladder(
        &self,
        project_id: &str,
    ) -> Result<Vec<PagingLadderStep>, DomainError>;
    /// Sets a project's default paging ladder.
    async fn set_default_paging_ladder(
        &self,
        project_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError>;
    /// Gets a user's saved paging ladder in `project_id`.
    async fn get_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<PagingLadderStep>, DomainError>;
    /// Saves a user's paging ladder in `project_id`.
    async fn set_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError>;
    /// Saves a user's paging ladder honoring `keep_cards`, push level/repeat settings, and
    /// archived severities, returning Dashboard's [`PagingLadderSaveResult`] counts.
    async fn apply_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
        steps: &[PagingLadderSaveStep],
        _keep_cards: &[PagingLadderKeepCard],
    ) -> Result<PagingLadderSaveResult, DomainError> {
        let existing = self.get_user_paging_ladder(project_id, user_id).await?;
        let plain: Vec<PagingLadderStep> =
            steps.iter().map(PagingLadderSaveStep::to_plain).collect();
        if existing == plain {
            return Ok(PagingLadderSaveResult {
                created_count: 0,
                updated_count: 0,
                deleted_count: 0,
                unchanged_count: plain.len(),
            });
        }
        self.set_user_paging_ladder(project_id, user_id, plain.clone())
            .await?;
        Ok(PagingLadderSaveResult {
            created_count: plain.len(),
            updated_count: 0,
            deleted_count: existing.len(),
            unchanged_count: 0,
        })
    }

    /// Upserts an on-call rule (`IncidentOnCallRule`, `AlertOnCallRule`,
    /// `IncidentEpisodeOnCallRule`, or `AlertEpisodeOnCallRule`).
    async fn upsert_on_call_rule(&self, rule: OnCallRuleRecord) -> Result<(), DomainError>;
    /// Lists all on-call rules of `kind` for `project_id`.
    async fn list_on_call_rules(
        &self,
        project_id: &str,
        kind: OnCallRuleKind,
    ) -> Result<Vec<OnCallRuleRecord>, DomainError>;
    /// Lists enabled on-call rules of `kind` in `project_id` that target `policy_id`.
    async fn list_on_call_rules_for_policy(
        &self,
        project_id: &str,
        kind: OnCallRuleKind,
        policy_id: &str,
    ) -> Result<Vec<OnCallRuleRecord>, DomainError>;

    /// Gets a holiday calendar by UUID.
    async fn get_holiday_calendar(
        &self,
        calendar_id: &str,
    ) -> Result<Option<HolidayCalendarRecord>, DomainError>;
    /// Upserts a holiday calendar.
    async fn upsert_holiday_calendar(
        &self,
        calendar: HolidayCalendarRecord,
    ) -> Result<(), DomainError>;

    /// Gets the latest fire drill for `(project_id, monitor_id)`.
    async fn get_last_fire_drill(
        &self,
        project_id: &str,
        monitor_id: &str,
    ) -> Result<Option<FireDrillRecord>, DomainError>;
    /// Saves a fire drill record.
    async fn add_fire_drill(&self, drill: FireDrillRecord) -> Result<(), DomainError>;

    // ---- Escalation execution logs & user pages ----

    /// Gets an execution log by UUID.
    async fn get_execution_log(
        &self,
        execution_log_id: &str,
    ) -> Result<Option<crate::escalation::ExecutionLogRecord>, DomainError>;
    /// Lists execution logs for a project.
    async fn list_execution_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<crate::escalation::ExecutionLogRecord>, DomainError>;
    /// Upserts an execution log. A store that keeps the record's feed tells it of a run that
    /// waited starting to page, and of how a run ended ([`crate::paging_feed::runs`]).
    async fn upsert_execution_log(
        &self,
        log: crate::escalation::ExecutionLogRecord,
    ) -> Result<(), DomainError>;
    /// Tells the feed of the record the run `run_id` pages about what became of it, as Node's
    /// `OnCallDutyPolicyExecutionLogService` did ([`crate::paging_feed::runs`]): for whoever
    /// wrote the run without this store. A store that keeps no feed tells nothing.
    async fn tell_run_feed(&self, _run_id: &str, _news: crate::paging_feed::RunFeedNews) {}
    /// Retries a pending initial `"started"` or `"waiting"` feed entry from
    /// `OnCallRunStartedFeedPending` (`recoverPendingInitialFeedEntry`, `#13627`).
    async fn recover_pending_initial_feed_entry(
        &self,
        _run_id: &str,
        _pending: &crate::policy_runs::in_flight::StartedFeedPending,
    ) {
    }
    /// Ensures a run handed over to its escalation has its `"started"` entry in its record's
    /// feed before Level 1 pages (`recoverStartedFeedEntryForEscalation`, `#13627`).
    async fn recover_started_feed_entry_for_escalation(&self, _run_id: &str) {}
    /// Atomic CAS claim for advancing an execution log (`claimEscalationAdvance`).
    async fn claim_escalation_advance(
        &self,
        execution_log_id: &str,
        expected_last_executed_at: Option<DateTime<Utc>>,
        new_last_executed_at: DateTime<Utc>,
    ) -> Result<bool, DomainError>;
    /// Restores a previously claimed advance if pre-page execution failed.
    async fn give_back_escalation_advance(
        &self,
        execution_log_id: &str,
        claimed_at: DateTime<Utc>,
        previous_last_executed_at: Option<DateTime<Utc>>,
    ) -> Result<bool, DomainError>;

    /// Appends an execution log timeline row.
    async fn add_execution_log_timeline(
        &self,
        row: crate::escalation::ExecutionLogTimelineRecord,
    ) -> Result<(), DomainError>;
    /// Lists timeline rows for an execution log.
    async fn list_execution_log_timelines(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<crate::escalation::ExecutionLogTimelineRecord>, DomainError>;
    /// Says on the execution log timeline row `id` what became of it: `status`, in Node's
    /// words, and `status_message`.
    async fn set_execution_log_timeline_status(
        &self,
        id: &str,
        status: &str,
        status_message: &str,
    ) -> Result<(), DomainError>;

    /// Gets a `UserOnCallLog` by UUID.
    async fn get_user_on_call_log(
        &self,
        id: &str,
    ) -> Result<Option<crate::escalation::UserOnCallLogRecord>, DomainError>;
    /// Lists `UserOnCallLog` rows matching a project.
    async fn list_user_on_call_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<crate::escalation::UserOnCallLogRecord>, DomainError>;
    /// Upserts a `UserOnCallLog`.
    async fn upsert_user_on_call_log(
        &self,
        log: crate::escalation::UserOnCallLogRecord,
    ) -> Result<(), DomainError>;

    /// Gets a `UserOnCallLogTimeline` row by UUID.
    async fn get_user_on_call_log_timeline(
        &self,
        id: &str,
    ) -> Result<Option<crate::escalation::UserOnCallLogTimelineRecord>, DomainError>;
    /// Lists `UserOnCallLogTimeline` rows for a project.
    async fn list_user_on_call_log_timelines(
        &self,
        project_id: &str,
    ) -> Result<Vec<crate::escalation::UserOnCallLogTimelineRecord>, DomainError>;
    /// Upserts a `UserOnCallLogTimeline` row.
    async fn upsert_user_on_call_log_timeline(
        &self,
        row: crate::escalation::UserOnCallLogTimelineRecord,
    ) -> Result<(), DomainError>;
    /// Atomically transitions a `UserOnCallLogTimeline` row from one of `from_statuses` to
    /// `"Acknowledged"` (`#13929`). Returns `Ok(true)` iff THIS call won the compare-and-set.
    async fn claim_user_on_call_log_timeline_acknowledge(
        &self,
        id: &str,
        from_statuses: &[&str],
        acknowledged_at: DateTime<Utc>,
        status_message: &str,
    ) -> Result<bool, DomainError>;
    /// Atomically transitions all `UserOnCallLogTimeline` rows of `user_on_call_log_id` currently
    /// in `from_statuses` to `to_status` (e.g. `"Passed On"` on escalation, `#13929`).
    async fn transition_user_on_call_log_timelines_status(
        &self,
        user_on_call_log_id: &str,
        from_statuses: &[&str],
        to_status: &str,
        status_message: &str,
    ) -> Result<u64, DomainError> {
        let _ = (
            user_on_call_log_id,
            from_statuses,
            to_status,
            status_message,
        );
        Ok(0)
    }
    /// Resolves human-readable display names (`name`, else `email`) for `user_ids` in `project_id`
    /// (used for spoken pass-on answers & link pages, `#13929` / `#13876`).
    async fn resolve_user_display_names(
        &self,
        _project_id: &str,
        _user_ids: &[String],
    ) -> Result<HashMap<String, String>, DomainError> {
        Ok(HashMap::new())
    }

    /// Resolves user profiles (`_id`, `name`, `email`, `profilePictureId`) for `user_ids`
    /// (`#14397` Finding 4, `#14416` Finding 2).
    async fn resolve_user_profiles(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashMap<String, UserProfileSummary>, DomainError> {
        let names = self
            .resolve_user_display_names(project_id, user_ids)
            .await?;
        Ok(names
            .into_iter()
            .map(|(id, name)| {
                (
                    id.clone(),
                    UserProfileSummary {
                        id,
                        name: Some(name),
                        email: None,
                        profile_picture_id: None,
                    },
                )
            })
            .collect())
    }

    /// Returns the subset of `user_ids` who have ACCEPTED membership (`hasAcceptedInvitation = TRUE`)
    /// in `project_id`. Returns `Ok(None)` when the store does not enforce accepted-member filtering
    /// (e.g. unconfigured in-memory test stores); PostgreSQL always returns `Ok(Some(...))` (`#14414` Finding 4).
    async fn find_accepted_project_member_ids(
        &self,
        _project_id: &str,
        _user_ids: &[String],
    ) -> Result<Option<HashSet<String>>, DomainError> {
        Ok(None)
    }

    /// Persists a complete [`crate::schedule_math::ScheduleRosterSnapshot`] onto
    /// `OnCallDutyPolicySchedule`, clearing `rosterRefreshDueAt` and optionally bumping
    /// `shiftConfigVersion` (`#14417` Finding 1).
    async fn refresh_schedule_roster_snapshot(
        &self,
        schedule_id: &str,
        snapshot: &crate::schedule_math::ScheduleRosterSnapshot,
        bump_version: bool,
    ) -> Result<(), DomainError> {
        if bump_version {
            self.refresh_schedule_roster_and_bump_version(
                schedule_id,
                snapshot.current_user_id.clone(),
                snapshot.next_user_id.clone(),
                snapshot.roster_start_at,
                snapshot.roster_handoff_at,
                snapshot.roster_off_hours_until,
            )
            .await
        } else {
            Ok(())
        }
    }

    /// Marks every `OnCallDutyPolicySchedule` whose layers reference `calendar_id` so its
    /// roster is recomputed (`HolidayService.tellCalendarsChanged`, `#14417` Finding 2/4).
    async fn mark_schedules_for_holiday_calendar_refresh(
        &self,
        _calendar_id: &str,
    ) -> Result<u64, DomainError> {
        Ok(0)
    }

    /// Acknowledges the underlying Incident/Alert/IncidentEpisode/AlertEpisode when a real
    /// responder acknowledges an on-call page (`#14415` Finding 6), creating the acknowledged
    /// state timeline row and starting the policy's acknowledgement timeout clock (`#14414` Finding 6).
    async fn acknowledge_triggered_record(
        &self,
        _project_id: &str,
        _record_kind: crate::escalation::TriggeredRecordKind,
        _record_id: &str,
        _user_id: &str,
        _at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        Ok(false)
    }

    /// Starts or restarts `OnCallDutyPolicyExecutionLog.acknowledgementTimeoutStartedAt`
    /// when a page is acknowledged and the policy has `acknowledgementTimeoutInMinutes > 0`
    /// (`OnCallAcknowledgementTimeout.onPageAcknowledged`, `#14414` Finding 6).
    async fn start_ack_timeout_on_page_acknowledged(
        &self,
        _execution_log_id: &str,
        _acknowledged_at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    /// Records `firstPagedAt` on the triggered Incident/Alert/IncidentEpisode/AlertEpisode if
    /// it is still NULL (`FirstPagedAt.ts`, `#14414` Finding 4).
    async fn record_first_paged_at(
        &self,
        _record_kind: crate::escalation::TriggeredRecordKind,
        _record_id: &str,
        _at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    /// Lists project IDs where `user_id` is an accepted project member (`#14416` Finding 2,
    /// multi-tenant `current-on-duty-escalation-policies`).
    async fn list_user_projects_with_on_call_policies(
        &self,
        _user_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        Ok(Vec::new())
    }
}

/// Summary of a `User` row returned by [`OnCallStore::resolve_user_profiles`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserProfileSummary {
    /// User UUID.
    #[serde(rename = "_id")]
    pub id: String,
    /// Display name (if set).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Email address (if set).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// Profile picture `File` UUID (if set).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_picture_id: Option<String>,
}

type AcknowledgedRecordMap =
    HashMap<(crate::escalation::TriggeredRecordKind, String), (String, DateTime<Utc>)>;

/// Complete thread-safe in-memory reference implementation of `OnCallStore`.
#[derive(Debug, Default)]
pub struct InMemoryOnCallStore {
    policies: RwLock<HashMap<String, OnCallPolicyRecord>>,
    rules: RwLock<HashMap<String, Vec<EscalationRuleRecord>>>,
    schedules: RwLock<HashMap<String, OnCallScheduleRecord>>,
    /// Overrides by id, each with its place in the order they were added - the
    /// `createdAt` Node lists them by - which a change to one keeps.
    overrides: RwLock<HashMap<String, (usize, StoredUserOverride)>>,
    time_logs: RwLock<HashMap<String, OnCallTimeLogRecord>>,
    teams: RwLock<HashMap<String, TeamRecord>>,
    readiness: RwLock<HashMap<(String, String), UserReadinessProfile>>,
    default_ladders: RwLock<HashMap<String, Vec<PagingLadderStep>>>,
    user_ladders: RwLock<HashMap<(String, String), Vec<PagingLadderStep>>>,
    holiday_calendars: RwLock<HashMap<String, HolidayCalendarRecord>>,
    on_call_rules: RwLock<HashMap<(OnCallRuleKind, String), OnCallRuleRecord>>,
    fire_drills: RwLock<Vec<FireDrillRecord>>,
    label_names: RwLock<HashMap<(String, String), String>>,
    execution_logs: RwLock<HashMap<String, crate::escalation::ExecutionLogRecord>>,
    execution_timelines: RwLock<Vec<crate::escalation::ExecutionLogTimelineRecord>>,
    user_on_call_logs: RwLock<HashMap<String, crate::escalation::UserOnCallLogRecord>>,
    user_on_call_timelines: RwLock<HashMap<String, crate::escalation::UserOnCallLogTimelineRecord>>,
    /// The members of each project, by project id.
    project_members: RwLock<HashMap<String, HashSet<String>>>,
    /// Accepted project members (when explicitly configured in tests to enforce `#14414` Finding 4).
    accepted_project_members: RwLock<HashMap<String, HashSet<String>>>,
    /// User profiles keyed by lowercased user UUID (for `#14397` / `#14416`).
    user_profiles: RwLock<HashMap<String, UserProfileSummary>>,
    /// Records whose `firstPagedAt` was recorded (for `#14414` Finding 4 tests).
    first_paged_at:
        RwLock<HashMap<(crate::escalation::TriggeredRecordKind, String), DateTime<Utc>>>,
    /// Execution logs whose ack timeout clock was started (for `#14414` Finding 6 tests).
    ack_timeout_started_at: RwLock<HashMap<String, DateTime<Utc>>>,
    /// Triggered records acknowledged via page acknowledgement (for `#14415` Finding 6 tests).
    acknowledged_records: RwLock<AcknowledgedRecordMap>,
}

impl InMemoryOnCallStore {
    /// Creates an empty in-memory on-call store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a label's display name for `resolve_label_names` in tests.
    pub fn set_label_name(&self, project_id: &str, label_id: &str, name: impl Into<String>) {
        self.label_names.write().insert(
            (project_id.to_lowercase(), label_id.to_lowercase()),
            name.into(),
        );
    }

    /// Makes `user_id` a member of `project_id`, as a membership of one of its teams does.
    pub fn add_project_member(&self, project_id: &str, user_id: &str) {
        self.project_members
            .write()
            .entry(project_id.to_lowercase())
            .or_default()
            .insert(user_id.to_lowercase());
    }

    /// Configures the exact accepted project members for `project_id` in tests.
    pub fn set_accepted_project_members(&self, project_id: &str, user_ids: &[&str]) {
        let set: HashSet<String> = user_ids.iter().map(|u| u.to_lowercase()).collect();
        self.accepted_project_members
            .write()
            .insert(project_id.to_lowercase(), set);
    }

    /// Registers a user's profile (`name`, `email`, `profilePictureId`) in tests.
    pub fn set_user_profile(&self, profile: UserProfileSummary) {
        self.user_profiles
            .write()
            .insert(profile.id.to_lowercase(), profile);
    }

    /// Returns recorded `firstPagedAt` for `(kind, record_id)` in tests.
    pub fn get_first_paged_at(
        &self,
        kind: crate::escalation::TriggeredRecordKind,
        record_id: &str,
    ) -> Option<DateTime<Utc>> {
        self.first_paged_at
            .read()
            .get(&(kind, record_id.to_lowercase()))
            .copied()
    }

    /// Returns recorded `acknowledgementTimeoutStartedAt` for `execution_log_id` in tests.
    pub fn get_ack_timeout_started_at(&self, execution_log_id: &str) -> Option<DateTime<Utc>> {
        self.ack_timeout_started_at
            .read()
            .get(&execution_log_id.to_lowercase())
            .copied()
    }

    /// Returns `(user_id, acknowledged_at)` if `(kind, record_id)` was acknowledged via a page.
    pub fn get_acknowledged_record(
        &self,
        kind: crate::escalation::TriggeredRecordKind,
        record_id: &str,
    ) -> Option<(String, DateTime<Utc>)> {
        self.acknowledged_records
            .read()
            .get(&(kind, record_id.to_lowercase()))
            .cloned()
    }
}

/// Converts stored schedule layers into the canonical `ScheduleLayersState` used by versioning.
pub fn schedule_layers_state_of(schedule: &OnCallScheduleRecord) -> ScheduleLayersState {
    let mut layers = Vec::with_capacity(schedule.layers.len());
    let mut layer_users = Vec::new();
    for layer in &schedule.layers {
        layers.push(crate::schedule_math::ScheduleLayersStateLayer {
            id: layer.id.to_lowercase(),
            order: layer.order,
        });
        for lu in &layer.layer_users {
            layer_users.push(crate::schedule_math::ScheduleLayersStateLayerUser {
                id: lu.id.to_lowercase(),
                layer_id: layer.id.to_lowercase(),
                user_id: lu.user_id.to_lowercase(),
                order: lu.order,
            });
        }
    }
    ScheduleLayersState {
        layers,
        layer_users,
    }
}

#[async_trait]
impl OnCallStore for InMemoryOnCallStore {
    async fn get_policy(&self, policy_id: &str) -> Result<Option<OnCallPolicyRecord>, DomainError> {
        Ok(self.policies.read().get(&policy_id.to_lowercase()).cloned())
    }

    async fn list_policies(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallPolicyRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut out: Vec<OnCallPolicyRecord> = self
            .policies
            .read()
            .values()
            .filter(|p| p.project_id == pid)
            .cloned()
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn upsert_policy(&self, mut policy: OnCallPolicyRecord) -> Result<(), DomainError> {
        policy.id = policy.id.to_lowercase();
        policy.project_id = policy.project_id.to_lowercase();
        self.policies.write().insert(policy.id.clone(), policy);
        Ok(())
    }

    async fn list_escalation_rules(
        &self,
        policy_id: &str,
    ) -> Result<Vec<EscalationRuleRecord>, DomainError> {
        let mut rules = self
            .rules
            .read()
            .get(&policy_id.to_lowercase())
            .cloned()
            .unwrap_or_default();
        rules.sort_by(|a, b| a.order.cmp(&b.order).then(a.id.cmp(&b.id)));
        Ok(rules)
    }

    async fn upsert_escalation_rule(
        &self,
        mut rule: EscalationRuleRecord,
    ) -> Result<(), DomainError> {
        rule.id = rule.id.to_lowercase();
        rule.project_id = rule.project_id.to_lowercase();
        rule.on_call_duty_policy_id = rule.on_call_duty_policy_id.to_lowercase();
        let mut guard = self.rules.write();
        let list = guard
            .entry(rule.on_call_duty_policy_id.clone())
            .or_default();
        if let Some(existing) = list.iter_mut().find(|r| r.id == rule.id) {
            *existing = rule;
        } else {
            list.push(rule);
        }
        Ok(())
    }

    async fn delete_escalation_rule(
        &self,
        policy_id: &str,
        rule_id: &str,
    ) -> Result<bool, DomainError> {
        let mut guard = self.rules.write();
        let Some(list) = guard.get_mut(&policy_id.to_lowercase()) else {
            return Ok(false);
        };
        let target = rule_id.to_lowercase();
        let before = list.len();
        list.retain(|r| r.id != target);
        Ok(list.len() < before)
    }

    async fn get_schedule(
        &self,
        schedule_id: &str,
    ) -> Result<Option<OnCallScheduleRecord>, DomainError> {
        Ok(self
            .schedules
            .read()
            .get(&schedule_id.to_lowercase())
            .cloned())
    }

    async fn list_schedules(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallScheduleRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut out: Vec<OnCallScheduleRecord> = self
            .schedules
            .read()
            .values()
            .filter(|s| s.project_id == pid)
            .cloned()
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn upsert_schedule(&self, mut schedule: OnCallScheduleRecord) -> Result<(), DomainError> {
        schedule.id = schedule.id.to_lowercase();
        schedule.project_id = schedule.project_id.to_lowercase();
        self.schedules.write().insert(schedule.id.clone(), schedule);
        Ok(())
    }

    async fn compare_and_save_schedule_layers(
        &self,
        schedule_id: &str,
        expected_version: &str,
        new_layers: Vec<StoredScheduleLayer>,
    ) -> Result<ScheduleLayersState, DomainError> {
        let mut schedules = self.schedules.write();
        let sched = schedules
            .get_mut(&schedule_id.to_lowercase())
            .ok_or_else(|| DomainError::NotFound("On-call schedule not found.".to_string()))?;
        let current_state = schedule_layers_state_of(sched);
        let current_version =
            crate::schedule_math::ScheduleLayersSaveUtil::get_version(&current_state);
        if current_version != expected_version {
            return Err(DomainError::Conflict(
                SCHEDULE_LAYERS_CONFLICT_MESSAGE.to_string(),
            ));
        }
        sched.layers = new_layers;
        Ok(schedule_layers_state_of(sched))
    }

    async fn refresh_schedule_roster_and_bump_version(
        &self,
        schedule_id: &str,
        current_user_id: Option<String>,
        next_user_id: Option<String>,
        _roster_start_at: Option<DateTime<Utc>>,
        _roster_handoff_at: Option<DateTime<Utc>>,
        roster_off_hours_until: Option<DateTime<Utc>>,
    ) -> Result<(), DomainError> {
        if let Some(sched) = self.schedules.write().get_mut(&schedule_id.to_lowercase()) {
            sched.current_user_id_on_roster = current_user_id.map(|s| s.to_lowercase());
            sched.next_user_id_on_roster = next_user_id.map(|s| s.to_lowercase());
            sched.roster_off_hours_until = roster_off_hours_until;
            sched.shift_config_version += 1;
        }
        Ok(())
    }

    async fn resolve_label_names(
        &self,
        project_id: &str,
        label_ids: &[String],
    ) -> Result<HashMap<String, String>, DomainError> {
        let pid = project_id.to_lowercase();
        let names = self.label_names.read();
        let mut out = HashMap::new();
        for lid in label_ids {
            let key = lid.to_lowercase();
            if let Some(name) = names.get(&(pid.clone(), key.clone())) {
                out.insert(key, name.clone());
            }
        }
        Ok(out)
    }

    async fn find_project_member_ids(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashSet<String>, DomainError> {
        let members = self.project_members.read();
        let project = members.get(&project_id.to_lowercase());
        Ok(user_ids
            .iter()
            .map(|user_id| user_id.to_lowercase())
            .filter(|user_id| project.is_some_and(|members| members.contains(user_id)))
            .collect())
    }

    async fn list_overrides(
        &self,
        project_id: &str,
    ) -> Result<Vec<StoredUserOverride>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut out: Vec<(usize, StoredUserOverride)> = self
            .overrides
            .read()
            .values()
            .filter(|(_, o)| o.project_id == pid)
            .cloned()
            .collect();
        // As loadOverridesForProjects sorts them: by start, then the one added first.
        out.sort_by(|(a_added, a), (b_added, b)| {
            a.record
                .starts_at
                .cmp(&b.record.starts_at)
                .then(a_added.cmp(b_added))
        });
        Ok(out.into_iter().map(|(_, o)| o).collect())
    }

    async fn get_override(
        &self,
        override_id: &str,
    ) -> Result<Option<StoredUserOverride>, DomainError> {
        Ok(self
            .overrides
            .read()
            .get(&override_id.to_lowercase())
            .map(|(_, o)| o.clone()))
    }

    async fn upsert_override(&self, mut ov: StoredUserOverride) -> Result<(), DomainError> {
        ov.id = ov.id.to_lowercase();
        ov.project_id = ov.project_id.to_lowercase();
        ov.record.override_user_id = ov.record.override_user_id.to_lowercase();
        ov.record.route_alerts_to_user_id = ov
            .record
            .route_alerts_to_user_id
            .map(|s| s.to_lowercase())
            .filter(|s| !s.is_empty());
        ov.record.on_call_duty_policy_id = ov
            .record
            .on_call_duty_policy_id
            .map(|s| s.to_lowercase())
            .filter(|s| !s.is_empty());
        let mut guard = self.overrides.write();
        let added = guard.get(&ov.id).map_or(guard.len(), |(added, _)| *added);
        guard.insert(ov.id.clone(), (added, ov));
        Ok(())
    }

    async fn list_time_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallTimeLogRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        Ok(self
            .time_logs
            .read()
            .values()
            .filter(|l| l.project_id == pid)
            .cloned()
            .collect())
    }

    async fn upsert_time_log(&self, mut log: OnCallTimeLogRecord) -> Result<(), DomainError> {
        log.id = log.id.to_lowercase();
        log.project_id = log.project_id.to_lowercase();
        log.user_id = log.user_id.to_lowercase();
        self.time_logs.write().insert(log.id.clone(), log);
        Ok(())
    }

    async fn get_team(&self, team_id: &str) -> Result<Option<TeamRecord>, DomainError> {
        Ok(self.teams.read().get(&team_id.to_lowercase()).cloned())
    }

    async fn list_teams(&self, project_id: &str) -> Result<Vec<TeamRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        Ok(self
            .teams
            .read()
            .values()
            .filter(|t| t.project_id == pid)
            .cloned()
            .collect())
    }

    async fn upsert_team(&self, mut team: TeamRecord) -> Result<(), DomainError> {
        team.id = team.id.to_lowercase();
        team.project_id = team.project_id.to_lowercase();
        team.member_user_ids = team
            .member_user_ids
            .into_iter()
            .map(|u| u.to_lowercase())
            .collect();
        self.teams.write().insert(team.id.clone(), team);
        Ok(())
    }

    async fn get_user_readiness(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Option<UserReadinessProfile>, DomainError> {
        Ok(self
            .readiness
            .read()
            .get(&(project_id.to_lowercase(), user_id.to_lowercase()))
            .cloned())
    }

    async fn list_user_readiness(
        &self,
        project_id: &str,
    ) -> Result<Vec<UserReadinessProfile>, DomainError> {
        let pid = project_id.to_lowercase();
        Ok(self
            .readiness
            .read()
            .iter()
            .filter(|((p, _), _)| *p == pid)
            .map(|(_, v)| v.clone())
            .collect())
    }

    async fn upsert_user_readiness(
        &self,
        mut profile: UserReadinessProfile,
    ) -> Result<(), DomainError> {
        profile.project_id = profile.project_id.to_lowercase();
        profile.user_id = profile.user_id.to_lowercase();
        self.readiness.write().insert(
            (profile.project_id.clone(), profile.user_id.clone()),
            profile,
        );
        Ok(())
    }

    async fn get_default_paging_ladder(
        &self,
        project_id: &str,
    ) -> Result<Vec<PagingLadderStep>, DomainError> {
        Ok(self
            .default_ladders
            .read()
            .get(&project_id.to_lowercase())
            .cloned()
            .unwrap_or_default())
    }

    async fn set_default_paging_ladder(
        &self,
        project_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError> {
        self.default_ladders
            .write()
            .insert(project_id.to_lowercase(), steps);
        Ok(())
    }

    async fn get_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<PagingLadderStep>, DomainError> {
        Ok(self
            .user_ladders
            .read()
            .get(&(project_id.to_lowercase(), user_id.to_lowercase()))
            .cloned()
            .unwrap_or_default())
    }

    async fn set_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError> {
        self.user_ladders
            .write()
            .insert((project_id.to_lowercase(), user_id.to_lowercase()), steps);
        Ok(())
    }

    async fn upsert_on_call_rule(&self, mut rule: OnCallRuleRecord) -> Result<(), DomainError> {
        rule.id = rule.id.to_lowercase();
        rule.project_id = rule.project_id.to_lowercase();
        rule.working_hours_holiday_calendar_id = rule
            .working_hours_holiday_calendar_id
            .map(|id| id.to_lowercase());
        rule.on_call_duty_policy_ids = rule
            .on_call_duty_policy_ids
            .into_iter()
            .map(|id| id.to_lowercase())
            .collect();
        self.on_call_rules
            .write()
            .insert((rule.kind, rule.id.clone()), rule);
        Ok(())
    }

    async fn list_on_call_rules(
        &self,
        project_id: &str,
        kind: OnCallRuleKind,
    ) -> Result<Vec<OnCallRuleRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut out: Vec<OnCallRuleRecord> = self
            .on_call_rules
            .read()
            .values()
            .filter(|r| r.kind == kind && r.project_id == pid)
            .cloned()
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn list_on_call_rules_for_policy(
        &self,
        project_id: &str,
        kind: OnCallRuleKind,
        policy_id: &str,
    ) -> Result<Vec<OnCallRuleRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let pol = policy_id.to_lowercase();
        let mut out: Vec<OnCallRuleRecord> = self
            .on_call_rules
            .read()
            .values()
            .filter(|r| {
                r.kind == kind
                    && r.project_id == pid
                    && r.is_enabled
                    && r.on_call_duty_policy_ids
                        .iter()
                        .any(|id| id.eq_ignore_ascii_case(&pol))
            })
            .cloned()
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn get_holiday_calendar(
        &self,
        calendar_id: &str,
    ) -> Result<Option<HolidayCalendarRecord>, DomainError> {
        Ok(self
            .holiday_calendars
            .read()
            .get(&calendar_id.to_lowercase())
            .cloned())
    }

    async fn upsert_holiday_calendar(
        &self,
        mut calendar: HolidayCalendarRecord,
    ) -> Result<(), DomainError> {
        calendar.id = calendar.id.to_lowercase();
        calendar.project_id = calendar.project_id.to_lowercase();
        self.holiday_calendars
            .write()
            .insert(calendar.id.clone(), calendar);
        Ok(())
    }

    async fn get_last_fire_drill(
        &self,
        project_id: &str,
        monitor_id: &str,
    ) -> Result<Option<FireDrillRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let mid = monitor_id.to_lowercase();
        Ok(self
            .fire_drills
            .read()
            .iter()
            .filter(|d| d.project_id == pid && d.monitor_id == mid)
            .max_by_key(|d| d.started_at)
            .cloned())
    }

    async fn add_fire_drill(&self, mut drill: FireDrillRecord) -> Result<(), DomainError> {
        drill.id = drill.id.to_lowercase();
        drill.project_id = drill.project_id.to_lowercase();
        drill.monitor_id = drill.monitor_id.to_lowercase();
        self.fire_drills.write().push(drill);
        Ok(())
    }

    async fn get_execution_log(
        &self,
        execution_log_id: &str,
    ) -> Result<Option<crate::escalation::ExecutionLogRecord>, DomainError> {
        Ok(self
            .execution_logs
            .read()
            .get(&execution_log_id.to_lowercase())
            .cloned())
    }

    async fn list_execution_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<crate::escalation::ExecutionLogRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut out: Vec<_> = self
            .execution_logs
            .read()
            .values()
            .filter(|e| e.project_id == pid)
            .cloned()
            .collect();
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn upsert_execution_log(
        &self,
        mut log: crate::escalation::ExecutionLogRecord,
    ) -> Result<(), DomainError> {
        log.id = log.id.to_lowercase();
        log.project_id = log.project_id.to_lowercase();
        let mut guard = self.execution_logs.write();
        if let Some(existing) = guard.get(&log.id) {
            if existing.acknowledged_at.is_some() {
                log.status = existing.status;
                log.status_message = existing.status_message.clone();
                log.acknowledged_at = existing.acknowledged_at;
                log.acknowledged_by_user_id = existing.acknowledged_by_user_id.clone();
            }
        }
        guard.insert(log.id.clone(), log);
        Ok(())
    }

    async fn claim_escalation_advance(
        &self,
        execution_log_id: &str,
        expected_last_executed_at: Option<DateTime<Utc>>,
        new_last_executed_at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        let mut logs = self.execution_logs.write();
        let Some(log) = logs.get_mut(&execution_log_id.to_lowercase()) else {
            return Ok(false);
        };
        if log.status != crate::escalation::OnCallDutyPolicyStatus::Executing {
            return Ok(false);
        }
        if log.last_escalation_rule_executed_at != expected_last_executed_at {
            return Ok(false);
        }
        log.last_escalation_rule_executed_at = Some(new_last_executed_at);
        Ok(true)
    }

    async fn give_back_escalation_advance(
        &self,
        execution_log_id: &str,
        claimed_at: DateTime<Utc>,
        previous_last_executed_at: Option<DateTime<Utc>>,
    ) -> Result<bool, DomainError> {
        let mut logs = self.execution_logs.write();
        let Some(log) = logs.get_mut(&execution_log_id.to_lowercase()) else {
            return Ok(false);
        };
        if log.last_escalation_rule_executed_at != Some(claimed_at) {
            return Ok(false);
        }
        log.last_escalation_rule_executed_at = previous_last_executed_at;
        Ok(true)
    }

    async fn add_execution_log_timeline(
        &self,
        mut row: crate::escalation::ExecutionLogTimelineRecord,
    ) -> Result<(), DomainError> {
        row.id = row.id.to_lowercase();
        row.execution_log_id = row.execution_log_id.to_lowercase();
        self.execution_timelines.write().push(row);
        Ok(())
    }

    async fn set_execution_log_timeline_status(
        &self,
        id: &str,
        status: &str,
        status_message: &str,
    ) -> Result<(), DomainError> {
        let id = id.to_lowercase();
        for row in self
            .execution_timelines
            .write()
            .iter_mut()
            .filter(|row| row.id == id)
        {
            row.status = status.to_string();
            row.status_message = status_message.to_string();
        }
        Ok(())
    }

    async fn list_execution_log_timelines(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<crate::escalation::ExecutionLogTimelineRecord>, DomainError> {
        let eid = execution_log_id.to_lowercase();
        Ok(self
            .execution_timelines
            .read()
            .iter()
            .filter(|t| t.execution_log_id == eid)
            .cloned()
            .collect())
    }

    async fn get_user_on_call_log(
        &self,
        id: &str,
    ) -> Result<Option<crate::escalation::UserOnCallLogRecord>, DomainError> {
        Ok(self
            .user_on_call_logs
            .read()
            .get(&id.to_lowercase())
            .cloned())
    }

    async fn list_user_on_call_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<crate::escalation::UserOnCallLogRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut out: Vec<_> = self
            .user_on_call_logs
            .read()
            .values()
            .filter(|l| l.project_id == pid)
            .cloned()
            .collect();
        out.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn upsert_user_on_call_log(
        &self,
        mut log: crate::escalation::UserOnCallLogRecord,
    ) -> Result<(), DomainError> {
        log.id = log.id.to_lowercase();
        log.project_id = log.project_id.to_lowercase();
        log.user_id = log.user_id.to_lowercase();
        log.execution_log_id = log.execution_log_id.to_lowercase();
        // Stored as PostgreSQL keeps it: a page with no words of its own says its status.
        log.status_message = Some(
            log.status_message
                .unwrap_or_else(|| crate::escalation::page_status_text(log.status)),
        );
        self.user_on_call_logs.write().insert(log.id.clone(), log);
        Ok(())
    }

    async fn get_user_on_call_log_timeline(
        &self,
        id: &str,
    ) -> Result<Option<crate::escalation::UserOnCallLogTimelineRecord>, DomainError> {
        Ok(self
            .user_on_call_timelines
            .read()
            .get(&id.to_lowercase())
            .cloned())
    }

    async fn list_user_on_call_log_timelines(
        &self,
        project_id: &str,
    ) -> Result<Vec<crate::escalation::UserOnCallLogTimelineRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        Ok(self
            .user_on_call_timelines
            .read()
            .values()
            .filter(|t| t.project_id == pid)
            .cloned()
            .collect())
    }

    async fn upsert_user_on_call_log_timeline(
        &self,
        mut row: crate::escalation::UserOnCallLogTimelineRecord,
    ) -> Result<(), DomainError> {
        row.id = row.id.to_lowercase();
        row.project_id = row.project_id.to_lowercase();
        row.user_id = row.user_id.to_lowercase();
        row.execution_log_id = row.execution_log_id.to_lowercase();
        self.user_on_call_timelines
            .write()
            .insert(row.id.clone(), row);
        Ok(())
    }

    async fn claim_user_on_call_log_timeline_acknowledge(
        &self,
        id: &str,
        from_statuses: &[&str],
        acknowledged_at: DateTime<Utc>,
        status_message: &str,
    ) -> Result<bool, DomainError> {
        let mut timelines = self.user_on_call_timelines.write();
        let Some(row) = timelines.get_mut(&id.to_lowercase()) else {
            return Ok(false);
        };
        if !from_statuses.contains(&row.status.as_str()) {
            return Ok(false);
        }
        row.status = "Acknowledged".to_string();
        row.status_message = status_message.to_string();
        row.acknowledged_at = Some(acknowledged_at);
        Ok(true)
    }

    async fn transition_user_on_call_log_timelines_status(
        &self,
        user_on_call_log_id: &str,
        from_statuses: &[&str],
        to_status: &str,
        status_message: &str,
    ) -> Result<u64, DomainError> {
        let mut timelines = self.user_on_call_timelines.write();
        let mut updated = 0u64;
        for row in timelines.values_mut() {
            if row
                .user_on_call_log_id
                .eq_ignore_ascii_case(user_on_call_log_id)
                && from_statuses.contains(&row.status.as_str())
            {
                row.status = to_status.to_string();
                row.status_message = status_message.to_string();
                updated += 1;
            }
        }
        Ok(updated)
    }

    async fn resolve_user_display_names(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashMap<String, String>, DomainError> {
        let pid = project_id.to_lowercase();
        let readiness = self.readiness.read();
        let profiles = self.user_profiles.read();
        let mut out = HashMap::new();
        for uid in user_ids {
            let key = uid.to_lowercase();
            if let Some(prof) = profiles.get(&key) {
                let display = prof
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        prof.email
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    });
                if let Some(d) = display {
                    out.insert(key, d.to_string());
                    continue;
                }
            }
            if let Some(prof) = readiness.get(&(pid.clone(), key.clone())) {
                let name = prof.user_name.trim();
                let display = if !name.is_empty() {
                    name
                } else {
                    prof.user_email.trim()
                };
                if !display.is_empty() {
                    out.insert(key, display.to_string());
                }
            }
        }
        Ok(out)
    }

    async fn resolve_user_profiles(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashMap<String, UserProfileSummary>, DomainError> {
        let pid = project_id.to_lowercase();
        let profiles = self.user_profiles.read();
        let readiness = self.readiness.read();
        let mut out = HashMap::new();
        for uid in user_ids {
            let key = uid.to_lowercase();
            if let Some(prof) = profiles.get(&key) {
                out.insert(key, prof.clone());
                continue;
            }
            if let Some(r) = readiness.get(&(pid.clone(), key.clone())) {
                out.insert(
                    key.clone(),
                    UserProfileSummary {
                        id: key,
                        name: (!r.user_name.trim().is_empty()).then(|| r.user_name.clone()),
                        email: (!r.user_email.trim().is_empty()).then(|| r.user_email.clone()),
                        profile_picture_id: r.user_profile_picture_id.clone(),
                    },
                );
            }
        }
        Ok(out)
    }

    async fn find_accepted_project_member_ids(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<Option<HashSet<String>>, DomainError> {
        let accepted = self.accepted_project_members.read();
        let Some(members) = accepted.get(&project_id.to_lowercase()) else {
            return Ok(None);
        };
        let filtered: HashSet<String> = user_ids
            .iter()
            .map(|u| u.to_lowercase())
            .filter(|u| members.contains(u))
            .collect();
        Ok(Some(filtered))
    }

    async fn acknowledge_triggered_record(
        &self,
        _project_id: &str,
        record_kind: crate::escalation::TriggeredRecordKind,
        record_id: &str,
        user_id: &str,
        at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        let mut acked = self.acknowledged_records.write();
        let key = (record_kind, record_id.to_lowercase());
        if acked.contains_key(&key) {
            return Ok(false);
        }
        acked.insert(key, (user_id.to_lowercase(), at));
        Ok(true)
    }

    async fn start_ack_timeout_on_page_acknowledged(
        &self,
        execution_log_id: &str,
        acknowledged_at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        self.ack_timeout_started_at
            .write()
            .insert(execution_log_id.to_lowercase(), acknowledged_at);
        Ok(())
    }

    async fn record_first_paged_at(
        &self,
        record_kind: crate::escalation::TriggeredRecordKind,
        record_id: &str,
        at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        self.first_paged_at
            .write()
            .entry((record_kind, record_id.to_lowercase()))
            .or_insert(at);
        Ok(())
    }

    async fn list_user_projects_with_on_call_policies(
        &self,
        user_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        let uid = user_id.to_lowercase();
        let mut projects: HashSet<String> = HashSet::new();
        for (pid, members) in self.project_members.read().iter() {
            if members.contains(&uid) {
                projects.insert(pid.clone());
            }
        }
        for (pid, members) in self.accepted_project_members.read().iter() {
            if members.contains(&uid) {
                projects.insert(pid.clone());
            }
        }
        // Fallback: include any project that has policies referencing this user directly or via team/schedule.
        if projects.is_empty() {
            for pol in self.policies.read().values() {
                projects.insert(pol.project_id.clone());
            }
        }
        let mut out: Vec<String> = projects.into_iter().collect();
        out.sort();
        Ok(out)
    }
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
    /// Video call external transcript provider.
    pub transcript_provider: Arc<dyn TranscriptProvider>,
    /// Outbound notification & holiday refresh dispatcher.
    pub notification_dispatcher: Arc<dyn NotificationDispatcher>,
    /// `ENCRYPTION_SECRET`, which keys private title HMAC grouping keys - and signs page links
    /// and call keypad tokens when it is the operator's own and no token signing key is set.
    pub encryption_secret: String,
    /// The key this server signs its own tokens with, as the composing binary passes it
    /// (`set_token_signing_key`).
    token_signing_key: OnceLock<String>,
    /// The Twilio accounts a key press on a page's call may be signed with: the projects'
    /// Twilio configs and the server's own account (`set_twilio_accounts`).
    twilio_accounts: RwLock<Arc<dyn crate::twilio::TwilioAccountSource>>,
    /// Where this server is reached, `HTTP_PROTOCOL` and `HOST` (`set_public_base_url`).
    public_base_url: RwLock<Option<String>>,
    /// The Twilio callbacks this server refused, logged at most once a minute for each kind.
    pub twilio_callback_refusals: crate::twilio::TwilioCallbackRefusalLog,
    /// Shared Twilio callback health tracker (`TwilioCallbackHealth`, `#13929`).
    pub twilio_callback_health: crate::twilio::TwilioCallbackHealth,
    /// UTC clock.
    pub clock: Arc<dyn DomainClock>,
    /// State timeline engine (per-record mutex + monotonicity + privacy + numbering).
    pub timeline_engine: Arc<crate::state_timeline::StateTimelineEngine>,
    /// Episode grouping engine (priority rules + HMAC + lock + waiting buffer + flapping).
    pub grouping_engine: Arc<crate::grouping::EpisodeGroupingEngine>,
    /// Collaborative postmortem document engine.
    pub postmortem_engine: Arc<crate::postmortem::PostmortemDocumentEngine>,
    /// Public note approval engine.
    pub approval_engine: Arc<crate::postmortem::PublicNoteApprovalEngine>,
    /// Escalation execution & merged-page engine.
    pub escalation_engine: Arc<crate::escalation::EscalationEngine>,
    /// The products switched off on this server, by key (`ServerProducts`, read by
    /// `ServerProductRoutes.refuseWhileOff`).
    pub server_disabled_products: RwLock<HashSet<String>>,
    /// Live server-wide product switches backed by `GlobalConfig.serverProducts`
    /// (`set_server_products`).
    server_products: RwLock<Option<ServerProducts>>,
    /// The cache every replica shares ([`IncidentsSharedParts::cache`]), used for the
    /// on-call calendar feeds' cached bodies, setup-reminder throttling and Twilio
    /// callback health.
    cache_backend: RwLock<Option<Arc<dyn CacheBackend>>>,
    /// Atomic cache operations (`SET NX PX`, `delete_if_value`, `INCRBY`).
    atomic_cache_backend: RwLock<Option<Arc<dyn AtomicCacheBackend>>>,
    /// Whether [`Self::cache_backend`] is Valkey, which every replica shares.
    cache_in_valkey: AtomicBool,
    /// Short-TTL on-call readiness cache keyed by `"{project_id}:{scope}"`.
    pub readiness_cache: RwLock<HashMap<String, (DateTime<Utc>, Value)>>,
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
            .field("twilio_accounts", &self.twilio_accounts.read())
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
/// sees, and the audit log. [`IncidentsDomainState::new`] takes them, so a server's state
/// cannot be built without them.
#[derive(Clone)]
pub struct IncidentsSharedParts {
    /// The cache every replica shares - Valkey, or the process's own in single-node mode
    /// (Node's `GlobalCache`): the on-call calendar feeds' cached bodies, purged when a
    /// schedule's layers change, the setup reminders' 24-hour claims, the Twilio callbacks'
    /// health.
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
pub type InMemoryIncidentsBundle = (
    Arc<IncidentsDomainState>,
    Arc<InMemoryIncidentsStore>,
    Arc<InMemoryOnCallStore>,
    Arc<RecordingNotificationDispatcher>,
    Arc<ReferenceTranscriptProvider>,
    Arc<ManualClock>,
);

impl IncidentsDomainState {
    /// Builds a complete domain state from explicit trait implementations, with what the
    /// server shares with it (`shared`: its cache and its audit log).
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
        let secret = encryption_secret.into();
        let timeline_engine = Arc::new(crate::state_timeline::StateTimelineEngine::new(
            Arc::clone(&incidents_store),
            Arc::clone(&clock),
        ));
        let grouping_engine = Arc::new(crate::grouping::EpisodeGroupingEngine::new(
            Arc::clone(&incidents_store),
            Arc::clone(&timeline_engine),
            secret.clone(),
            Arc::clone(&clock),
        ));
        let postmortem_engine = Arc::new(crate::postmortem::PostmortemDocumentEngine::new(
            Arc::clone(&incidents_store),
            Arc::clone(&clock),
        ));
        let approval_engine = Arc::new(crate::postmortem::PublicNoteApprovalEngine::new(
            Arc::clone(&incidents_store),
            Arc::clone(&clock),
        ));
        let escalation_engine = Arc::new(crate::escalation::EscalationEngine::new(
            Arc::clone(&oncall_store),
            Arc::clone(&notification_dispatcher),
            Arc::clone(&clock),
        ));
        Arc::new(Self {
            auth_resolver,
            incidents_store,
            oncall_store,
            ai_provider,
            transcript_provider,
            notification_dispatcher,
            encryption_secret: secret,
            token_signing_key: OnceLock::new(),
            twilio_accounts: RwLock::new(Arc::new(crate::twilio::InMemoryTwilioAccounts::new())),
            public_base_url: RwLock::new(None),
            twilio_callback_refusals: crate::twilio::TwilioCallbackRefusalLog::default(),
            twilio_callback_health: crate::twilio::TwilioCallbackHealth::new(),
            clock,
            timeline_engine,
            grouping_engine,
            postmortem_engine,
            approval_engine,
            escalation_engine,
            server_disabled_products: RwLock::new(HashSet::new()),
            server_products: RwLock::new(None),
            cache_in_valkey: AtomicBool::new(shared.cache.as_valkey().is_some()),
            cache_backend: RwLock::new(Some(shared.cache)),
            atomic_cache_backend: RwLock::new(Some(shared.atomic_cache)),
            readiness_cache: RwLock::new(HashMap::new()),
            setup_reminder_throttle: RwLock::new(HashMap::new()),
            audit_emitter: RwLock::new(shared.audit_log),
            is_billing_enabled: RwLock::new(false),
            extra_metadata: RwLock::new(BTreeMap::new()),
            setup_health: crate::setup_health::SetupHealthHub::default(),
            record_service: RwLock::new(None),
            call_transcripts: RwLock::new(None),
            schedule_change_teller: RwLock::new(None),
            test_page_events: RwLock::new(None),
        })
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
        })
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

    /// Writes an audit event to the audit log, where the server keeps one (the Enterprise
    /// Edition's); the Community Edition keeps none, and the event goes nowhere, as in Node.
    pub async fn record_audit_event(&self, event: AuditEvent) {
        let emitter = self.audit_emitter.read().clone();
        if let Some(emitter) = emitter {
            emitter.emit_audit(event).await;
        }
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

    /// Where the Twilio accounts a request Twilio posted may be signed with are read from:
    /// the projects' Twilio configs and the server's own account. None until it is set.
    pub fn set_twilio_accounts(&self, accounts: Arc<dyn crate::twilio::TwilioAccountSource>) {
        *self.twilio_accounts.write() = accounts;
    }

    /// The Twilio accounts a request Twilio posted may be signed with.
    pub fn twilio_accounts(&self) -> Arc<dyn crate::twilio::TwilioAccountSource> {
        Arc::clone(&self.twilio_accounts.read())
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
