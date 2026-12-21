//! The closed loop's overview on AI Insights (#14411): `POST /closed-loop-overview/summary` and
//! `POST /closed-loop-overview/autonomy` (Node's `ClosedLoopOverviewAPI` over
//! `ClosedLoopOverviewReader`).
//!
//! The summary reads, as the caller may: the approvals waiting on them (the approval inbox's
//! own listing), the AI Insights detected in the window, how AI's pull requests fared, the
//! repositories they may read and the lessons kept for them, each code-fix lane's earned and
//! active autonomy, the project's AI switch, its SLOs' deployment freezes, its AI rules and its
//! Runners' sandboxes. A source that cannot be read is named in `degradedSources`, and the rest
//! still answer.
//!
//! The autonomy route keeps a person's choice for one lane, never above what the lane earned:
//! Level 3 opts the lane in to auto-merge, a lower level caps it. Both are kept where Node kept
//! them (its GlobalCache keys `ai-autonomy-project-opt-in`, `ai-autonomy-repo-opt-in` and
//! `ai-autonomy-lane-cap`, in its shapes), so a choice made on either server reads the same.

mod autonomy_cache;
mod summary;
#[cfg(test)]
mod tests;

mod trust;

use std::fmt;
use std::sync::Arc;
use std::time::Duration as StdDuration;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::post;
use axum::{Json, Router};
use chrono::Utc;
use ou_cache::CacheBackend;
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::{DbError, InteractionProps, PgService, UserType};
use serde_json::{Map, Value};
use uuid::Uuid;

pub use trust::{
    is_allowlisted_task_type, lane_label, lane_summary, parse_task_type, score, AutonomyDemotion,
    AutonomyTaskOutcome, AutonomyTrustEvaluation, AutonomyTrustLevel, AutonomyTrustThresholds,
    AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE, DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES,
};

use crate::api::AUTHENTICATION_REQUIRED_MESSAGE;
use crate::code_task::access::Access;
use crate::code_task::CodeTaskApiState;
use crate::pipelines::{authenticate_user, AiState};
use crate::unified_approval::{ApprovalError, UnifiedApprovalState, NOT_A_PROJECT_MEMBER_MESSAGE};
use crate::AiError;

/// `POST`, under `/api` (`CLOSED_LOOP_OVERVIEW_SUMMARY_PATH`).
pub const CLOSED_LOOP_OVERVIEW_SUMMARY_PATH: &str = "/closed-loop-overview/summary";
/// `POST`, under `/api` (`CLOSED_LOOP_OVERVIEW_AUTONOMY_PATH`).
pub const CLOSED_LOOP_OVERVIEW_AUTONOMY_PATH: &str = "/closed-loop-overview/autonomy";
/// The window read when none is asked (`CLOSED_LOOP_OVERVIEW_DEFAULT_WINDOW_DAYS`).
pub const CLOSED_LOOP_OVERVIEW_DEFAULT_WINDOW_DAYS: i64 = 90;
/// The shortest window (`CLOSED_LOOP_OVERVIEW_MIN_WINDOW_DAYS`).
pub const CLOSED_LOOP_OVERVIEW_MIN_WINDOW_DAYS: i64 = 7;
/// The longest window (`CLOSED_LOOP_OVERVIEW_MAX_WINDOW_DAYS`).
pub const CLOSED_LOOP_OVERVIEW_MAX_WINDOW_DAYS: i64 = 365;
/// The approvals the overview lists (`CLOSED_LOOP_OVERVIEW_MAX_PENDING_APPROVALS`).
pub const CLOSED_LOOP_OVERVIEW_MAX_PENDING_APPROVALS: usize = 20;

/// Where a lane's cap is kept (`AUTONOMY_LANE_CAP_NAMESPACE`).
pub const AUTONOMY_LANE_CAP_NAMESPACE: &str = "ai-autonomy-lane-cap";
/// Where a project's auto-merge opt-in is kept (`AUTONOMY_PROJECT_OPT_IN_NAMESPACE`).
pub const AUTONOMY_PROJECT_OPT_IN_NAMESPACE: &str = "ai-autonomy-project-opt-in";
/// Where a repository's auto-merge opt-in is kept (`AUTONOMY_REPO_OPT_IN_NAMESPACE`).
pub const AUTONOMY_REPO_OPT_IN_NAMESPACE: &str = "ai-autonomy-repo-opt-in";
/// Where a lane's regression demotion is kept (`AUTONOMY_DEMOTION_NAMESPACE`).
pub const AUTONOMY_DEMOTION_NAMESPACE: &str = "ai-autonomy-regression-demotion";
/// Where a repository's lessons are kept (`CODE_REPOSITORY_LESSON_CACHE_NAMESPACE`).
pub const CODE_REPOSITORY_LESSON_CACHE_NAMESPACE: &str = "code-repository-lessons";
/// How long an opt-in or a cap is kept (`AUTONOMY_OPT_IN_TTL_SECONDS`).
pub(super) const AUTONOMY_OPT_IN_TTL: StdDuration = StdDuration::from_secs(365 * 24 * 60 * 60);

/// Who may change a lane's autonomy for the project (`CLOSED_LOOP_AUTONOMY_MANAGE_PERMISSIONS`).
pub const CLOSED_LOOP_AUTONOMY_MANAGE_PERMISSIONS: [&str; 3] =
    ["ProjectOwner", "ProjectAdmin", "EditProject"];
/// What anyone else is told (`CLOSED_LOOP_AUTONOMY_PERMISSION_DENIED_MESSAGE`).
pub const CLOSED_LOOP_AUTONOMY_PERMISSION_DENIED_MESSAGE: &str = "Changing AI autonomy preferences requires Project Owner, Project Admin, or Edit Project permission.";
/// A request that names no project (`CommonAPI.assertTenantScoped`).
pub const TENANT_REQUIRED_MESSAGE: &str =
    "Project ID is required. Please pass the project ID in the 'tenantid' header.";
/// A body that names a project other than the request's (`assertBodyProjectMatchesTenant`).
pub const ANOTHER_PROJECT_MESSAGE: &str =
    "You are not authorized to access closed-loop data for another project.";
/// A repository the caller may not read.
pub const REPOSITORY_NOT_FOUND_MESSAGE: &str =
    "Repository not found, or you do not have access to it.";
/// An autonomy change refused while the outcomes it rests on cannot be read.
pub const OUTCOMES_UNREADABLE_MESSAGE: &str = "Historical verification outcomes could not be loaded. Refusing to change autonomy bounds until verification data is available.";
/// A change made with a read-only credential (`READ_ONLY_CREDENTIAL_MESSAGE`).
pub const READ_ONLY_CREDENTIAL_MESSAGE: &str = "This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access.";

pub(super) const MAX_REPOSITORIES_FOR_LESSONS_AND_DEMOTIONS: usize = 100;
pub(super) const MAX_SLOS_SUMMARY_SCAN: u32 = 100;
pub(super) const MAX_RUNNERS_SUMMARY_SCAN: u32 = 25;
pub(super) const MAX_HISTORICAL_OUTCOMES_SCAN: u32 = 500;
pub(super) const MAX_LESSONS_PER_REPOSITORY: usize = 100;
/// The repository a project-wide lane is scored in (`PROJECT_SCOPE_REPOSITORY_SENTINEL`).
pub(super) const PROJECT_SCOPE_REPOSITORY_SENTINEL: &str = "project-scope";
/// Where a Runner reports the sandbox its code agent runs in.
pub(super) const CODE_AGENT_SANDBOX_HOST_INFO_KEY: &str = "codeAgentSandbox";
/// Where a Runner reports how its JavaScript steps are isolated.
pub(super) const GLOBAL_RUNNER_SANDBOX_HOST_INFO_KEY: &str = "javaScriptSandbox";

/// What the overview reads with.
#[derive(Clone)]
pub struct ClosedLoopState {
    pub(super) ai: Arc<AiState>,
    pub(super) approvals: Arc<UnifiedApprovalState>,
    pub(super) code: Arc<CodeTaskApiState>,
    pub(super) service: Arc<PgService>,
    pub(super) cache: Arc<dyn CacheBackend>,
    pub(super) products: Option<ServerProducts>,
}

impl fmt::Debug for ClosedLoopState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClosedLoopState")
            .field("approvals", &self.approvals)
            .field("code", &self.code)
            .finish_non_exhaustive()
    }
}

impl ClosedLoopState {
    /// Callers resolved as the AI routes resolve them; the approvals the inbox lists, the
    /// repositories and pull requests the Code routes read, the records `service` reads with
    /// the caller's permissions, and the choices kept in `cache`.
    pub fn new(
        ai: Arc<AiState>,
        approvals: Arc<UnifiedApprovalState>,
        code: Arc<CodeTaskApiState>,
        service: Arc<PgService>,
        cache: Arc<dyn CacheBackend>,
    ) -> Self {
        Self {
            ai,
            approvals,
            code,
            service,
            cache,
            products: None,
        }
    }

    /// The products switched off on this server, which refuse an autonomy change while AI
    /// Insights or Code is off.
    #[must_use]
    pub fn with_server_products(mut self, products: ServerProducts) -> Self {
        self.products = Some(products);
        self
    }
}

/// The caller, pinned to the project they act in.
#[derive(Debug, Clone)]
pub(super) struct Caller {
    pub(super) props: InteractionProps,
    pub(super) project_id: String,
    pub(super) project_uuid: Uuid,
}

impl Caller {
    pub(super) fn access<'a>(&'a self, service: &'a PgService) -> Access<'a> {
        Access {
            db: service,
            props: &self.props,
            project_id: self.project_uuid,
        }
    }

    pub(super) fn user_id(&self) -> Option<&str> {
        self.props
            .user_id
            .as_deref()
            .map(str::trim)
            .filter(|user_id| !user_id.is_empty())
    }

    /// `canManageProjectAutonomy`.
    pub(super) fn can_manage_autonomy(&self) -> bool {
        if self.props.is_read_only_credential {
            return false;
        }
        if self.props.is_master_admin || self.props.is_root {
            return true;
        }
        crate::pipelines::holds_any_permission(
            &self.props,
            &self.project_id,
            &CLOSED_LOOP_AUTONOMY_MANAGE_PERMISSIONS,
        )
    }
}

/// The caller of a route (`authenticateProjectCaller`): signed in or a project API key, of the
/// project the request names.
pub(super) async fn project_caller(
    state: &ClosedLoopState,
    headers: &HeaderMap,
    body: &Map<String, Value>,
) -> Result<Caller, ApprovalError> {
    let caller = authenticate_user(&state.ai, headers, Some(body))
        .await?
        .ok_or_else(|| AiError::Unauthorized(AUTHENTICATION_REQUIRED_MESSAGE.to_string()))?;
    let project_id = caller
        .normalized_tenant_id()
        .filter(|tenant| !tenant.is_empty())
        .ok_or_else(|| ApprovalError::bad_data(TENANT_REQUIRED_MESSAGE))?;
    let has_user = caller
        .user_id
        .as_deref()
        .is_some_and(|user_id| !user_id.trim().is_empty());
    let is_api_key = caller.user_type == UserType::Api;
    if (!has_user && !is_api_key) || caller.tenant_access(&project_id).is_none() {
        return Err(ApprovalError::not_authorized(NOT_A_PROJECT_MEMBER_MESSAGE));
    }
    let project_uuid = Uuid::parse_str(&project_id)
        .map_err(|_| ApprovalError::not_authorized(NOT_A_PROJECT_MEMBER_MESSAGE))?;
    Ok(Caller {
        props: caller.pinned_to_tenant(&project_id),
        project_id,
        project_uuid,
    })
}

/// A body naming a project names the request's (`assertBodyProjectMatchesTenant`).
pub(super) fn assert_body_project_matches(
    body: &Map<String, Value>,
    project_id: &str,
) -> Result<(), ApprovalError> {
    match body.get("projectId") {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(named)) if named.is_empty() => Ok(()),
        Some(Value::String(named)) if named.trim().eq_ignore_ascii_case(project_id) => Ok(()),
        Some(_) => Err(ApprovalError::not_authorized(ANOTHER_PROJECT_MESSAGE)),
    }
}

/// A number as JavaScript's `Number` reads a body value.
pub(super) fn js_number(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                0.0
            } else {
                trimmed.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        _ => f64::NAN,
    }
}

/// `readOptionalWindowDays`: a whole number of days from 7 to 365, or none.
pub(super) fn read_window_days(value: Option<&Value>) -> Result<Option<i64>, ApprovalError> {
    let value = match value {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(text)) if text.is_empty() => return Ok(None),
        Some(value) => value,
    };
    let parsed = match value {
        Value::Number(_) | Value::String(_) => js_number(value),
        _ => f64::NAN,
    };
    if !parsed.is_finite() || parsed.fract() != 0.0 {
        return Err(ApprovalError::bad_data(
            "Window days must be a whole number.",
        ));
    }
    let (min, max) = (
        CLOSED_LOOP_OVERVIEW_MIN_WINDOW_DAYS,
        CLOSED_LOOP_OVERVIEW_MAX_WINDOW_DAYS,
    );
    if parsed < min as f64 || parsed > max as f64 {
        return Err(ApprovalError::bad_data(format!(
            "Window days must be between {min} and {max}."
        )));
    }
    Ok(Some(parsed as i64))
}

/// A UUID as `ObjectID.isValidUUID` accepts it: hyphenated hex, either case.
pub(super) fn strict_uuid(text: &str) -> Option<Uuid> {
    if !ou_base_api::session_token::is_uuid_text(text) {
        return None;
    }
    Uuid::parse_str(text).ok()
}

/// `readOptionalRepositoryId`: a repository's UUID, or none.
pub(super) fn read_repository_id(value: Option<&Value>) -> Result<Option<Uuid>, ApprovalError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        Some(Value::String(text)) => strict_uuid(text.trim())
            .map(Some)
            .ok_or_else(|| ApprovalError::bad_data("Repository ID must be a valid UUID.")),
        Some(_) => Err(ApprovalError::bad_data(
            "Repository ID must be a valid UUID.",
        )),
    }
}

/// What a summary asks for (`parseClosedLoopSummaryBody`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SummaryRequest {
    /// Days back, when asked.
    pub window_days: Option<i64>,
    /// One repository only, when asked.
    pub code_repository_id: Option<Uuid>,
}

/// `parseClosedLoopSummaryBody`.
pub fn parse_summary_body(body: &Map<String, Value>) -> Result<SummaryRequest, ApprovalError> {
    Ok(SummaryRequest {
        window_days: read_window_days(body.get("windowDays"))?,
        code_repository_id: read_repository_id(body.get("codeRepositoryId"))?,
    })
}

/// What an autonomy change asks for (`parseClosedLoopAutonomyBody`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutonomyRequest {
    /// The lane.
    pub task_type: CodeFixTaskType,
    /// The level it should run at.
    pub target_level: AutonomyTrustLevel,
    /// In one repository only, when asked.
    pub code_repository_id: Option<Uuid>,
    /// Days of outcomes the lane is scored on, when asked.
    pub window_days: Option<i64>,
}

/// `parseClosedLoopAutonomyBody`.
pub fn parse_autonomy_body(body: &Map<String, Value>) -> Result<AutonomyRequest, ApprovalError> {
    let task_type = body
        .get("taskType")
        .and_then(Value::as_str)
        .and_then(parse_task_type)
        .ok_or_else(|| {
            ApprovalError::bad_data("A valid code-fix task type is required to adjust autonomy.")
        })?;
    let target_level = body
        .get("targetLevel")
        .and_then(AutonomyTrustLevel::from_json)
        .ok_or_else(|| {
            ApprovalError::bad_data("Target autonomy level must be an integer between 0 and 3.")
        })?;
    let code_repository_id = read_repository_id(body.get("codeRepositoryId"))?;
    let window_days = read_window_days(body.get("windowDays"))?;
    Ok(AutonomyRequest {
        task_type,
        target_level,
        code_repository_id,
        window_days,
    })
}

/// A body as Node reads it (`readObjectBody`): an object, or nothing.
pub(super) fn object_body(body: Option<Json<Value>>) -> Map<String, Value> {
    match body {
        Some(Json(Value::Object(map))) => map,
        _ => Map::new(),
    }
}

/// Whether `error` is the caller lacking a permission or a plan, which the overview answers
/// as nothing to show rather than as a source that failed (`isPermissionOrPlanError`).
pub(super) fn is_permission_or_plan_error(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_) | DbError::PaymentRequired(_)
    )
}

pub(super) fn query_of<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
}

/// The sources that could not be read, each named once in the order they failed.
#[derive(Debug, Default)]
pub(super) struct Degraded(Vec<&'static str>);

impl Degraded {
    pub(super) fn push(&mut self, source: &'static str) {
        if !self.0.contains(&source) {
            self.0.push(source);
        }
    }
}

/// `POST /closed-loop-overview/summary`. Body: `{ projectId?, windowDays?, codeRepositoryId? }`.
pub(super) async fn summary(
    State(state): State<Arc<ClosedLoopState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, ApprovalError> {
    let body = object_body(body);
    let caller = project_caller(&state, &headers, &body).await?;
    assert_body_project_matches(&body, &caller.project_id)?;
    let request = parse_summary_body(&body)?;
    let summary = state.read_summary(&caller, request, Utc::now()).await?;
    Ok(Json(summary))
}

/// `POST /closed-loop-overview/autonomy`. Body: `{ projectId?, taskType, targetLevel,
/// codeRepositoryId?, windowDays? }`. Refused while AI Insights or Code is off.
pub(super) async fn autonomy(
    State(state): State<Arc<ClosedLoopState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, ApprovalError> {
    if let Some(products) = &state.products {
        products
            .assert_product_is_on(ProductKey::AIInsights)
            .await?;
        products.assert_product_is_on(ProductKey::Code).await?;
    }
    let body = object_body(body);
    let caller = project_caller(&state, &headers, &body).await?;
    assert_body_project_matches(&body, &caller.project_id)?;
    let request = parse_autonomy_body(&body)?;
    let result = state.update_autonomy(&caller, request, Utc::now()).await?;
    Ok(Json(result))
}

/// The overview's routes, under `/api`.
pub fn build_closed_loop_router(state: Arc<ClosedLoopState>) -> Router {
    Router::new().nest(
        "/api",
        Router::new()
            .route(CLOSED_LOOP_OVERVIEW_SUMMARY_PATH, post(summary))
            .route(CLOSED_LOOP_OVERVIEW_AUTONOMY_PATH, post(autonomy))
            .with_state(state),
    )
}
