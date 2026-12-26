//! The approval inbox (Node's `UnifiedApprovalAPI` over `UnifiedApprovalService`, #14411):
//! `GET /unified-approval/pending`, `POST /unified-approval/list` and
//! `POST /unified-approval/decide`, for a signed-in member of the project.
//!
//! Each kind of approval is an [`ApprovalSource`]: it lists what waits on a person, finds one by
//! its record, and carries a decision out through the approval's own engine, with that engine's
//! permission checks, compare-and-set writes and fingerprints. A kind this server cannot list
//! or decide yet says so in words: its listing reports it in `degradedEngines`, and a decision on
//! it is refused, never answered as done.

mod ask_ai;
pub(crate) mod auto_remediation;
mod pages;

use std::cmp::Ordering;
use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::InteractionProps;
use ou_wire::error::{build_error_response, ErrorField, ExceptionCode};
use ou_wire::LIMIT_PER_PROJECT;
use serde::{Serialize, Serializer};
use serde_json::{json, Map, Value};

pub use ask_ai::{AskAiApprovals, ASK_AI_DECIDE_NOT_AVAILABLE_MESSAGE};
pub use auto_remediation::AutoRemediationApprovals;
pub use pages::ApprovalPage;

use crate::api::AUTHENTICATION_REQUIRED_MESSAGE;
use crate::daily_limits::to_iso_string;
use crate::pipelines::{authenticate_user, AiState};
use crate::provider_test::READ_ONLY_CREDENTIAL_MESSAGE;
use crate::AiError;

/// `GET`, under `/api`: the approvals waiting in the caller's project, options in the query.
pub const UNIFIED_APPROVAL_PENDING_PATH: &str = "/unified-approval/pending";
/// `POST`, under `/api`: the approvals waiting in the caller's project, options in the body.
pub const UNIFIED_APPROVAL_LIST_PATH: &str = "/unified-approval/list";
/// `POST`, under `/api`: approve or dismiss one approval.
pub const UNIFIED_APPROVAL_DECIDE_PATH: &str = "/unified-approval/decide";

/// How many approvals a listing answers when it names no limit (`UNIFIED_APPROVAL_DEFAULT_LIMIT`).
pub const UNIFIED_APPROVAL_DEFAULT_LIMIT: usize = 100;
/// The most approvals a listing answers (`UNIFIED_APPROVAL_MAX_LIMIT`).
pub const UNIFIED_APPROVAL_MAX_LIMIT: usize = 200;
/// The longest reason a decision keeps (`UNIFIED_APPROVAL_MAX_REASON_LENGTH`).
pub const UNIFIED_APPROVAL_MAX_REASON_LENGTH: usize = 2000;
/// Hex digits of an approval's fingerprint (`UNIFIED_APPROVAL_FINGERPRINT_LENGTH`).
pub const UNIFIED_APPROVAL_FINGERPRINT_LENGTH: usize = 16;
/// The longest summary or preview an approval shows (`PREVIEW_MAX_LENGTH`).
pub const PREVIEW_MAX_LENGTH: usize = 400;

/// Items expiring within this window are listed first (`EXPIRING_SOON_WINDOW_MS`).
const EXPIRING_SOON_WINDOW: Duration = Duration::hours(1);

/// Who may use the inbox (`getAuthenticatedMember`'s `assertAuthenticatedUser`).
pub const NOT_A_PERSON_MESSAGE: &str =
    "Only a signed-in person can access or act on the unified approval inbox.";
/// A caller whose project is not theirs (`assertAuthenticatedProjectMember`).
pub const NOT_A_PROJECT_MEMBER_MESSAGE: &str =
    "You are not authorized to access this project's data.";
/// A caller who named no project (`assertAuthenticatedProjectMember`).
pub const PROJECT_ID_REQUIRED_MESSAGE: &str = "Project ID is required";
/// An approval the caller may not see, or that is not waiting any more.
pub const APPROVAL_NOT_FOUND_MESSAGE: &str =
    "Approval item not found (or you do not have access to it).";
/// What an expired approval says instead of its buttons.
pub const APPROVAL_EXPIRED_MESSAGE: &str =
    "This approval request has expired and can no longer be decided.";

/// Why the inbox did not do what was asked, answered with Node's status codes.
#[derive(Debug)]
pub enum ApprovalError {
    /// As the AI routes answer it.
    Ai(AiError),
    /// Node's `NotAuthorizedException`, answered `422`.
    NotAuthorized(String),
}

impl ApprovalError {
    /// A refusal of a request that is not valid (`BadDataException`, `400`).
    pub fn bad_data(message: impl Into<String>) -> Self {
        Self::Ai(AiError::BadData(message.into()))
    }

    /// What was asked for is not there (`NotFoundException`, `404`).
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::Ai(AiError::NotFound(message.into()))
    }

    /// A refusal of who is asking (`NotAuthorizedException`, `422`).
    pub fn not_authorized(message: impl Into<String>) -> Self {
        Self::NotAuthorized(message.into())
    }
}

impl fmt::Display for ApprovalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ai(error) => error.fmt(f),
            Self::NotAuthorized(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ApprovalError {}

impl From<AiError> for ApprovalError {
    fn from(error: AiError) -> Self {
        Self::Ai(error)
    }
}

impl From<ou_db_pg::DbError> for ApprovalError {
    fn from(error: ou_db_pg::DbError) -> Self {
        match error {
            ou_db_pg::DbError::NotAuthorized(message) => Self::NotAuthorized(message),
            other => Self::Ai(AiError::from(other)),
        }
    }
}

impl IntoResponse for ApprovalError {
    fn into_response(self) -> Response {
        match self {
            Self::Ai(error) => error.into_response(),
            Self::NotAuthorized(message) => {
                let envelope = build_error_response(
                    ExceptionCode::NotAuthorizedException,
                    &message,
                    ErrorField::Message,
                    None,
                    None,
                    None,
                );
                let status = StatusCode::from_u16(envelope.status)
                    .unwrap_or(StatusCode::UNPROCESSABLE_ENTITY);
                (status, Json(Value::Object(envelope.body))).into_response()
            }
        }
    }
}

/// The kinds of approval the inbox brings together (`UnifiedApprovalEngine`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub enum UnifiedApprovalEngine {
    /// A fix OneUptime AI proposed for an incident or alert.
    AutoRemediation,
    /// A runbook run waiting on a person at one of its steps.
    RunbookStep,
    /// A security playbook step waiting for approval.
    SecurityPlaybook,
    /// A status page public note waiting for approval.
    PublicNote,
    /// An Ask AI answer waiting for its person to approve the actions it proposed.
    AskAi,
    /// A workflow's Request Approval step.
    Workflow,
}

impl UnifiedApprovalEngine {
    /// Every engine, in Node's order (`UNIFIED_APPROVAL_ENGINES`).
    pub const ALL: [Self; 6] = [
        Self::AutoRemediation,
        Self::RunbookStep,
        Self::SecurityPlaybook,
        Self::PublicNote,
        Self::AskAi,
        Self::Workflow,
    ];

    /// The engine as the wire names it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AutoRemediation => "AutoRemediation",
            Self::RunbookStep => "RunbookStep",
            Self::SecurityPlaybook => "SecurityPlaybook",
            Self::PublicNote => "PublicNote",
            Self::AskAi => "AskAi",
            Self::Workflow => "Workflow",
        }
    }

    /// How the overview names the engine (`UNIFIED_APPROVAL_ENGINE_LABELS`).
    pub const fn label(self) -> &'static str {
        match self {
            Self::AutoRemediation => "Auto-Remediation",
            Self::RunbookStep => "Runbook Step",
            Self::SecurityPlaybook => "Security Playbook",
            Self::PublicNote => "Public Note",
            Self::AskAi => "Ask AI",
            Self::Workflow => "Workflow",
        }
    }

    /// The engine a wire value names (`isUnifiedApprovalEngine`).
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|engine| engine.as_str() == value)
    }
}

impl fmt::Display for UnifiedApprovalEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where an approval stands (`UnifiedApprovalStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum UnifiedApprovalStatus {
    /// Nobody has decided yet.
    Pending,
    /// Approved by some, waiting for another distinct approver.
    AwaitingSecondApproval,
    /// Approved by as many people as it needs.
    Approved,
    /// Dismissed or rejected.
    Dismissed,
    /// Not decided before it expired.
    Expired,
}

impl UnifiedApprovalStatus {
    /// The status as the wire names it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::AwaitingSecondApproval => "AwaitingSecondApproval",
            Self::Approved => "Approved",
            Self::Dismissed => "Dismissed",
            Self::Expired => "Expired",
        }
    }

    /// Whether a person can still decide (`isUnifiedApprovalActionableStatus`).
    pub const fn is_actionable(self) -> bool {
        matches!(self, Self::Pending | Self::AwaitingSecondApproval)
    }
}

/// How much an approval risks (`UnifiedApprovalRiskLevel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub enum UnifiedApprovalRiskLevel {
    /// Low risk.
    Low,
    /// Medium risk.
    Medium,
    /// High risk.
    High,
    /// Critical risk.
    Critical,
}

impl UnifiedApprovalRiskLevel {
    /// Every risk level, lowest first.
    pub const ALL: [Self; 4] = [Self::Low, Self::Medium, Self::High, Self::Critical];

    /// The risk level as the wire names it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::Critical => "Critical",
        }
    }

    /// The risk level a wire value names (`isUnifiedApprovalRiskLevel`).
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|risk| risk.as_str() == value)
    }

    /// How the inbox orders it, highest first (`getRiskLevelWeight`).
    pub const fn weight(self) -> u8 {
        match self {
            Self::Critical => 4,
            Self::High => 3,
            Self::Medium => 2,
            Self::Low => 1,
        }
    }
}

/// What a person decides (`UnifiedApprovalDecisionAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum UnifiedApprovalDecisionAction {
    /// Approve it.
    Approve,
    /// Dismiss or reject it.
    Dismiss,
}

impl UnifiedApprovalDecisionAction {
    /// The action a wire value names (`isUnifiedApprovalDecisionAction`).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "Approve" => Some(Self::Approve),
            "Dismiss" => Some(Self::Dismiss),
            _ => None,
        }
    }
}

/// What a subject of an approval is (`UnifiedApprovalSubjectType`).
pub mod subject_type {
    /// An incident.
    pub const INCIDENT: &str = "Incident";
    /// An alert.
    pub const ALERT: &str = "Alert";
    /// An incident episode.
    pub const INCIDENT_EPISODE: &str = "IncidentEpisode";
    /// A scheduled maintenance event.
    pub const SCHEDULED_MAINTENANCE: &str = "ScheduledMaintenance";
    /// A security case.
    pub const SECURITY_CASE: &str = "SecurityCase";
    /// A runbook.
    pub const RUNBOOK: &str = "Runbook";
    /// An Ask AI conversation.
    pub const AI_CONVERSATION: &str = "AIConversation";
    /// A workflow.
    pub const WORKFLOW: &str = "Workflow";
    /// Anything else.
    pub const OTHER: &str = "Other";
}

/// Why a person may not decide (`UnifiedApprovalIneligibilityCode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnifiedApprovalIneligibilityCode {
    /// No signed-in person.
    MissingActor,
    /// The person lacks the permission the engine asks.
    MissingPermission,
    /// It is no longer waiting.
    NotActionableStatus,
    /// It expired.
    Expired,
    /// The person asked for it, and someone else must decide.
    SelfApprovalForbidden,
    /// The person approved it already.
    AlreadyApprovedByUser,
    /// The decision carried no fingerprint, and the engine asks one.
    FingerprintRequired,
    /// What the person saw changed since.
    FingerprintMismatch,
    /// A dismissal carried no reason, and the engine asks one.
    DismissReasonRequired,
}

/// A date as Node's `Date.prototype.toISOString` writes it.
fn iso<S: Serializer>(at: &DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&to_iso_string(*at))
}

/// A date that may not be set, as Node writes it.
fn iso_if_set<S: Serializer>(at: &Option<DateTime<Utc>>, serializer: S) -> Result<S::Ok, S::Error> {
    match at {
        Some(at) => serializer.serialize_str(&to_iso_string(*at)),
        None => serializer.serialize_none(),
    }
}

/// One approval waiting on a person, as the inbox shows it (`UnifiedApprovalItem`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedApprovalItem {
    /// `<engine>:<sourceRecordId>`.
    pub id: String,
    /// The approval's kind.
    pub engine: UnifiedApprovalEngine,
    /// The record its engine keeps it in.
    pub source_record_id: String,
    /// Its project.
    pub project_id: String,
    /// What it asks.
    pub title: String,
    /// A line about it.
    pub summary: String,
    /// How much it risks.
    pub risk_level: UnifiedApprovalRiskLevel,
    /// Where it stands.
    pub status: UnifiedApprovalStatus,
    /// Distinct approvals it needs.
    pub required_approvals: u32,
    /// Approvals it has.
    pub received_approvals: u32,
    /// Who approved it so far.
    pub approver_user_ids: Vec<String>,
    /// Who asked for it, when someone did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_by_user_id: Option<String>,
    /// A digest of what it would do, which a decision may send back.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_fingerprint: Option<String>,
    /// When it was asked.
    #[serde(serialize_with = "iso")]
    pub created_at: DateTime<Utc>,
    /// When it can no longer be decided, if ever.
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "iso_if_set")]
    pub expires_at: Option<DateTime<Utc>>,
    /// What it is about ([`subject_type`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject_type: Option<String>,
    /// The record it is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject_id: Option<String>,
    /// The name of what it is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject_name: Option<String>,
    /// What would run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_preview: Option<String>,
    /// Where it is decided in the Dashboard.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deep_link_path: Option<String>,
    /// Whether the caller may approve it.
    pub can_current_user_approve: bool,
    /// Why not, when they may not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cannot_approve_reason: Option<String>,
    /// Whether the person who asked may not approve it.
    pub enforce_separation_of_duties: bool,
    /// Whether the person who asked may not dismiss it either.
    pub separation_of_duties_applies_to_dismiss: bool,
    /// Whether a decision must send the fingerprint back.
    pub requires_plan_fingerprint: bool,
    /// Whether a dismissal must give a reason.
    pub requires_dismiss_reason: bool,
    /// What else its engine says of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Map<String, Value>>,
}

impl UnifiedApprovalItem {
    /// An item of `engine` for `source_record_id` in `project_id`, waiting on one approval, with
    /// nothing else said yet: the adapters fill in the rest.
    pub fn new(
        engine: UnifiedApprovalEngine,
        source_record_id: &str,
        project_id: &str,
        title: String,
        created_at: DateTime<Utc>,
    ) -> Self {
        Self {
            id: build_unified_approval_id(engine, source_record_id),
            engine,
            source_record_id: source_record_id.to_string(),
            project_id: project_id.to_string(),
            summary: title.clone(),
            title,
            risk_level: UnifiedApprovalRiskLevel::Low,
            status: UnifiedApprovalStatus::Pending,
            required_approvals: 1,
            received_approvals: 0,
            approver_user_ids: Vec::new(),
            requested_by_user_id: None,
            plan_fingerprint: None,
            created_at,
            expires_at: None,
            subject_type: None,
            subject_id: None,
            subject_name: None,
            action_preview: None,
            deep_link_path: None,
            can_current_user_approve: false,
            cannot_approve_reason: None,
            enforce_separation_of_duties: false,
            separation_of_duties_applies_to_dismiss: false,
            requires_plan_fingerprint: false,
            requires_dismiss_reason: false,
            metadata: None,
        }
    }

    /// Whether it expired by `now` (`isUnifiedApprovalExpired`).
    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        self.status == UnifiedApprovalStatus::Expired
            || self.expires_at.is_some_and(|expires_at| expires_at <= now)
    }

    /// Sets whether the caller of `context` may approve it, as `evaluateApprovalEligibility`
    /// answers for an approval by them, with `has_permission` and its refusal.
    pub fn set_eligibility(
        &mut self,
        context: &ApprovalContext,
        has_permission: Option<bool>,
        missing_permission_reason: Option<&str>,
    ) {
        let eligibility = evaluate_approval_eligibility(&EligibilityInput {
            item: self,
            actor_user_id: Some(&context.user_id),
            action: UnifiedApprovalDecisionAction::Approve,
            provided_plan_fingerprint: None,
            provided_reason: None,
            enforce_dismiss_reason: false,
            has_permission,
            missing_permission_reason,
            now: context.now,
        });
        self.can_current_user_approve = eligibility.is_eligible();
        self.cannot_approve_reason = eligibility.reason().map(ToString::to_string);
    }
}

/// A decision on one approval (`UnifiedApprovalDecisionRequest`).
#[derive(Debug, Clone, PartialEq)]
pub struct UnifiedApprovalDecisionRequest {
    /// Approve, or dismiss.
    pub action: UnifiedApprovalDecisionAction,
    /// The fingerprint the person was shown, trimmed.
    pub plan_fingerprint: Option<String>,
    /// Why, as the person wrote it.
    pub reason: Option<String>,
    /// The approval step the person was shown (auto-remediation's two approvals).
    pub expected_approval_step: Option<String>,
    /// The targets a security playbook step keeps.
    pub targets: Option<Vec<String>>,
    /// Ask AI's per-tool decisions.
    pub tool_decisions: Option<Vec<UnifiedApprovalToolDecision>>,
    /// The chat a decision came from (`WorkspaceType`).
    pub from: Option<String>,
}

/// One tool call's decision in an Ask AI approval (`UnifiedApprovalToolDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnifiedApprovalToolDecision {
    /// The tool call.
    pub tool_call_id: String,
    /// Whether it is approved.
    pub approved: bool,
}

/// What a decision did (`UnifiedApprovalDecisionResult`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedApprovalDecisionResult {
    /// `<engine>:<sourceRecordId>`.
    pub id: String,
    /// The approval's kind.
    pub engine: UnifiedApprovalEngine,
    /// The record its engine keeps it in.
    pub source_record_id: String,
    /// What was decided.
    pub action: UnifiedApprovalDecisionAction,
    /// Where it stands now.
    pub status: UnifiedApprovalStatus,
    /// Approvals it has now.
    pub received_approvals: u32,
    /// Distinct approvals it needs.
    pub required_approvals: u32,
    /// Whether it waits for another approver.
    pub is_awaiting_more_approvals: bool,
    /// Who decided.
    pub decided_by_user_id: String,
    /// When, as an ISO date.
    pub decided_at: String,
    /// What happened, in words.
    pub message: String,
    /// What the engine answered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_result: Option<Value>,
}

impl UnifiedApprovalDecisionResult {
    /// A result for `request` on `source_record_id` of `engine`, decided by the caller of
    /// `context` now.
    pub fn new(
        engine: UnifiedApprovalEngine,
        source_record_id: &str,
        request: &UnifiedApprovalDecisionRequest,
        context: &ApprovalContext,
        status: UnifiedApprovalStatus,
        message: impl Into<String>,
    ) -> Self {
        Self {
            id: build_unified_approval_id(engine, source_record_id),
            engine,
            source_record_id: source_record_id.to_string(),
            action: request.action,
            status,
            received_approvals: 0,
            required_approvals: 1,
            is_awaiting_more_approvals: false,
            decided_by_user_id: context.user_id.clone(),
            decided_at: to_iso_string(Utc::now()),
            message: message.into(),
            engine_result: None,
        }
    }
}

/// A listing's options (`UnifiedApprovalListOptions`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnifiedApprovalListOptions {
    /// Only these engines, when set.
    pub engines: Option<Vec<UnifiedApprovalEngine>>,
    /// Only these risk levels, when set.
    pub risk_levels: Option<Vec<UnifiedApprovalRiskLevel>>,
    /// Only what waits on this record (an approval's `subjectId`), when set.
    pub subject_id: Option<String>,
    /// Only what the caller may approve.
    pub only_actionable_by_current_user: Option<bool>,
    /// At most this many (`clampUnifiedApprovalLimit`).
    pub limit: Option<usize>,
}

/// An engine whose approvals could not be listed, and why (`UnifiedApprovalDegradedEngine`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnifiedApprovalDegradedEngine {
    /// The engine.
    pub engine: UnifiedApprovalEngine,
    /// Why, in words.
    pub error: String,
}

/// A listing (`UnifiedApprovalListResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct UnifiedApprovalListResult {
    /// The approvals, in the inbox's order, at most the limit.
    pub items: Vec<UnifiedApprovalItem>,
    /// How many there are in all.
    pub total_count: usize,
    /// How many there are of each engine.
    pub counts_by_engine: Vec<(UnifiedApprovalEngine, usize)>,
    /// The engines whose approvals could not be listed.
    pub degraded_engines: Vec<UnifiedApprovalDegradedEngine>,
}

impl UnifiedApprovalListResult {
    /// The listing as the API answers it.
    pub fn to_json(&self) -> Value {
        let counts: Map<String, Value> = self
            .counts_by_engine
            .iter()
            .map(|(engine, count)| (engine.as_str().to_string(), json!(count)))
            .collect();
        json!({
            "items": self.items,
            "totalCount": self.total_count,
            "countsByEngine": counts,
            "degradedEngines": self.degraded_engines,
        })
    }
}

/// The person deciding, pinned to the project they act in (`UnifiedApprovalContext`): every
/// read an adapter makes is made with these props, so it sees only what they may see there.
#[derive(Debug, Clone)]
pub struct ApprovalContext {
    /// The project, lower-cased.
    pub project_id: String,
    /// The signed-in person.
    pub user_id: String,
    /// Their props, pinned to the project and the person (`pinViewerProps`).
    pub props: InteractionProps,
    /// Now, for expiry.
    pub now: DateTime<Utc>,
}

impl ApprovalContext {
    /// The context of `user_id` acting in `project_id` with `props`.
    pub fn new(
        project_id: &str,
        user_id: &str,
        props: &InteractionProps,
        now: DateTime<Utc>,
    ) -> Self {
        let mut pinned = props.pinned_to_tenant(project_id);
        pinned.user_id = Some(user_id.to_string());
        Self {
            project_id: project_id.trim().to_ascii_lowercase(),
            user_id: user_id.to_string(),
            props: pinned,
            now,
        }
    }

    /// Whether the caller is the server or a master admin, whom no permission list holds back.
    pub const fn is_root_or_master_admin(&self) -> bool {
        self.props.is_root || self.props.is_master_admin
    }

    /// Whether the caller holds one of `permissions` in the project, as `CallerPermission`
    /// reads it, or is the server or a master admin.
    pub fn holds_any(&self, permissions: &[&str]) -> bool {
        self.is_root_or_master_admin()
            || crate::pipelines::holds_any_permission(&self.props, &self.project_id, permissions)
    }

    /// Whether the caller holds one of the permissions a model lists for `op`.
    pub fn holds_table_permission(
        &self,
        table_name: &str,
        op: ou_db_pg::DatabaseRequestType,
    ) -> bool {
        if self.is_root_or_master_admin() {
            return true;
        }
        let Some(table) = ou_db_pg::find_table(table_name) else {
            return false;
        };
        let permissions = ou_db_pg::table_permission::ModelPermissions::for_table(table).names(op);
        self.holds_any(&permissions)
    }
}

/// One kind of approval (`UnifiedApprovalEngineAdapter`).
#[async_trait]
pub trait ApprovalSource: Send + Sync {
    /// Its kind.
    fn engine(&self) -> UnifiedApprovalEngine;

    /// What waits on a person in the caller's project, as they may see it, at most `limit`.
    /// An error says, in words, why the engine's approvals could not be listed.
    async fn list_pending(
        &self,
        context: &ApprovalContext,
        limit: usize,
    ) -> Result<Vec<UnifiedApprovalItem>, ApprovalError>;

    /// The approval `source_record_id` names, while it waits and the caller may see it.
    async fn find(
        &self,
        context: &ApprovalContext,
        source_record_id: &str,
    ) -> Result<Option<UnifiedApprovalItem>, ApprovalError>;

    /// Carries out `request` on `current`, through the engine's own checks and writes.
    async fn decide(
        &self,
        context: &ApprovalContext,
        source_record_id: &str,
        request: &UnifiedApprovalDecisionRequest,
        current: &UnifiedApprovalItem,
    ) -> Result<UnifiedApprovalDecisionResult, ApprovalError>;
}

/// An engine whose approvals this server cannot list or decide yet: its listing says so in
/// `degradedEngines`, and a decision on it is refused in words before anything is read.
#[derive(Debug, Clone)]
pub struct UnservedApprovals {
    engine: UnifiedApprovalEngine,
    not_listed: String,
    not_decided: String,
}

impl UnservedApprovals {
    /// `engine`, whose listing says `not_listed` and whose decisions say `not_decided`.
    pub fn new(
        engine: UnifiedApprovalEngine,
        not_listed: impl Into<String>,
        not_decided: impl Into<String>,
    ) -> Self {
        Self {
            engine,
            not_listed: not_listed.into(),
            not_decided: not_decided.into(),
        }
    }
}

#[async_trait]
impl ApprovalSource for UnservedApprovals {
    fn engine(&self) -> UnifiedApprovalEngine {
        self.engine
    }

    async fn list_pending(
        &self,
        _context: &ApprovalContext,
        _limit: usize,
    ) -> Result<Vec<UnifiedApprovalItem>, ApprovalError> {
        Err(ApprovalError::bad_data(self.not_listed.clone()))
    }

    async fn find(
        &self,
        _context: &ApprovalContext,
        _source_record_id: &str,
    ) -> Result<Option<UnifiedApprovalItem>, ApprovalError> {
        Err(ApprovalError::bad_data(self.not_decided.clone()))
    }

    async fn decide(
        &self,
        _context: &ApprovalContext,
        _source_record_id: &str,
        _request: &UnifiedApprovalDecisionRequest,
        _current: &UnifiedApprovalItem,
    ) -> Result<UnifiedApprovalDecisionResult, ApprovalError> {
        Err(ApprovalError::bad_data(self.not_decided.clone()))
    }
}

// ============================================================================
// The rules every engine is decided by (`Types/Approval/UnifiedApproval.ts`)
// ============================================================================

/// `<engine>:<sourceRecordId>` (`buildUnifiedApprovalId`).
pub fn build_unified_approval_id(engine: UnifiedApprovalEngine, source_record_id: &str) -> String {
    format!("{}:{}", engine.as_str(), source_record_id.trim())
}

/// A user ID as approvals compare them (`normalizeApprovalUserId`).
pub fn normalize_approval_user_id(user_id: &str) -> String {
    user_id.trim().to_ascii_lowercase()
}

/// Whether two IDs name the same person (`isSameApprovalUser`).
pub fn is_same_approval_user(first: &str, second: &str) -> bool {
    let first = normalize_approval_user_id(first);
    !first.is_empty() && first == normalize_approval_user_id(second)
}

/// `text`, trimmed, at most `max_length` characters, ending in `…` when cut (`truncateText`).
pub fn truncate_text(text: &str, max_length: usize) -> String {
    let normalized = text.trim();
    if normalized.chars().count() <= max_length {
        return normalized.to_string();
    }
    let kept: String = normalized
        .chars()
        .take(max_length.saturating_sub(1))
        .collect();
    format!("{}…", kept.trim_end())
}

/// A reason as a decision keeps it: trimmed, at most [`UNIFIED_APPROVAL_MAX_REASON_LENGTH`]
/// characters, none when empty (`cleanReason`).
pub fn clean_reason(reason: Option<&str>) -> Option<String> {
    let trimmed: String = reason?
        .trim()
        .chars()
        .take(UNIFIED_APPROVAL_MAX_REASON_LENGTH)
        .collect();
    (!trimmed.is_empty()).then_some(trimmed)
}

/// JSON with every object's keys in order, as `canonicalizeForFingerprint` hands it to
/// `JSON.stringify`.
fn canonical_json(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                if let Some(entry) = map.get(key) {
                    canonical_json(entry, out);
                }
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                canonical_json(item, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

/// The first [`UNIFIED_APPROVAL_FINGERPRINT_LENGTH`] hex digits of the SHA-256 of `parts` as
/// canonical JSON (`computeApprovalFingerprint`).
pub fn compute_approval_fingerprint(parts: &Value) -> String {
    let mut canonical = String::new();
    canonical_json(parts, &mut canonical);
    ou_telemetry::exception::sha256_hex(&canonical)
        .chars()
        .take(UNIFIED_APPROVAL_FINGERPRINT_LENGTH)
        .collect()
}

/// What `evaluateApprovalEligibility` is asked.
#[derive(Debug, Clone, Copy)]
pub struct EligibilityInput<'a> {
    /// The approval as it is now.
    pub item: &'a UnifiedApprovalItem,
    /// Who decides.
    pub actor_user_id: Option<&'a str>,
    /// What they decide.
    pub action: UnifiedApprovalDecisionAction,
    /// The fingerprint they were shown, when they sent it.
    pub provided_plan_fingerprint: Option<&'a str>,
    /// The reason they gave.
    pub provided_reason: Option<&'a str>,
    /// Whether a dismissal's missing reason refuses it.
    pub enforce_dismiss_reason: bool,
    /// Whether they hold the engine's permission, when it was asked.
    pub has_permission: Option<bool>,
    /// What a missing permission says.
    pub missing_permission_reason: Option<&'a str>,
    /// Now, for expiry.
    pub now: DateTime<Utc>,
}

/// Whether a person may decide, and why not (`UnifiedApprovalEligibilityResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Eligibility {
    /// They may.
    Eligible,
    /// They may not, for this reason.
    Ineligible {
        /// Why, as a code.
        code: UnifiedApprovalIneligibilityCode,
        /// Why, in words.
        reason: String,
    },
}

impl Eligibility {
    /// Whether they may.
    pub const fn is_eligible(&self) -> bool {
        matches!(self, Self::Eligible)
    }

    /// Why not, in words.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Eligible => None,
            Self::Ineligible { reason, .. } => Some(reason),
        }
    }

    fn refuse(code: UnifiedApprovalIneligibilityCode, reason: impl Into<String>) -> Self {
        Self::Ineligible {
            code,
            reason: reason.into(),
        }
    }
}

/// `evaluateApprovalEligibility`: who may decide, in Node's order of checks.
pub fn evaluate_approval_eligibility(input: &EligibilityInput<'_>) -> Eligibility {
    use UnifiedApprovalIneligibilityCode as Code;
    let item = input.item;
    let actor = input
        .actor_user_id
        .map(normalize_approval_user_id)
        .unwrap_or_default();
    if actor.is_empty() {
        return Eligibility::refuse(
            Code::MissingActor,
            "Only a signed-in person can act on an approval.",
        );
    }
    if input.has_permission == Some(false) {
        return Eligibility::refuse(
            Code::MissingPermission,
            input
                .missing_permission_reason
                .unwrap_or("You do not have permission to act on this approval."),
        );
    }
    if item.is_expired(input.now) {
        return Eligibility::refuse(Code::Expired, APPROVAL_EXPIRED_MESSAGE);
    }
    if !item.status.is_actionable() {
        return Eligibility::refuse(
            Code::NotActionableStatus,
            format!(
                "This approval is no longer pending (current status: {}).",
                item.status.as_str()
            ),
        );
    }
    let is_requester = item
        .requested_by_user_id
        .as_deref()
        .is_some_and(|requester| is_same_approval_user(requester, &actor));
    if item.enforce_separation_of_duties
        && is_requester
        && (input.action == UnifiedApprovalDecisionAction::Approve
            || item.separation_of_duties_applies_to_dismiss)
    {
        return Eligibility::refuse(
            Code::SelfApprovalForbidden,
            if input.action == UnifiedApprovalDecisionAction::Dismiss {
                "You initiated this request, so someone else must approve or dismiss it."
            } else {
                "You initiated this request, so someone else must approve it."
            },
        );
    }
    if input.action == UnifiedApprovalDecisionAction::Approve
        && item
            .approver_user_ids
            .iter()
            .any(|approver| is_same_approval_user(approver, &actor))
    {
        return Eligibility::refuse(
            Code::AlreadyApprovedByUser,
            if item.required_approvals > 1 {
                "You already approved this item. A different approver must provide the remaining approval."
            } else {
                "You have already approved this item."
            },
        );
    }
    if let Some(fingerprint) = item.plan_fingerprint.as_deref().filter(|fp| !fp.is_empty()) {
        match input.provided_plan_fingerprint {
            Some(provided) if provided.trim() != fingerprint.trim() => {
                return Eligibility::refuse(
                    Code::FingerprintMismatch,
                    "The underlying action changed since this approval was shown. Refresh and review the latest version before deciding.",
                );
            }
            None if item.requires_plan_fingerprint => {
                return Eligibility::refuse(
                    Code::FingerprintRequired,
                    "A matching plan fingerprint is required to act on this approval.",
                );
            }
            _ => {}
        }
    }
    if input.action == UnifiedApprovalDecisionAction::Dismiss
        && item.requires_dismiss_reason
        && input.enforce_dismiss_reason
        && input.provided_reason.unwrap_or_default().trim().is_empty()
    {
        return Eligibility::refuse(
            Code::DismissReasonRequired,
            "A reason is required to reject or dismiss this item.",
        );
    }
    Eligibility::Eligible
}

/// How soon an item expires, when within the hour (`getExpiringSoonRank`).
fn expiring_soon_rank(item: &UnifiedApprovalItem, now: DateTime<Utc>) -> Option<Duration> {
    let remaining = item.expires_at? - now;
    (remaining > Duration::zero() && remaining <= EXPIRING_SOON_WINDOW).then_some(remaining)
}

/// The inbox's order (`sortUnifiedApprovalItems`): what the caller may approve first, then what
/// expires within the hour, soonest first, then the riskiest, then what waits for a second
/// approver, then the newest.
pub fn sort_unified_approval_items(items: &mut [UnifiedApprovalItem], now: DateTime<Utc>) {
    items.sort_by(|a, b| {
        b.can_current_user_approve
            .cmp(&a.can_current_user_approve)
            .then_with(
                || match (expiring_soon_rank(a, now), expiring_soon_rank(b, now)) {
                    (Some(a), Some(b)) => a.cmp(&b),
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => Ordering::Equal,
                },
            )
            .then_with(|| b.risk_level.weight().cmp(&a.risk_level.weight()))
            .then_with(|| {
                let second = |item: &UnifiedApprovalItem| {
                    item.status == UnifiedApprovalStatus::AwaitingSecondApproval
                };
                second(b).cmp(&second(a))
            })
            .then_with(|| b.created_at.cmp(&a.created_at))
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// A limit as a listing takes it (`clampUnifiedApprovalLimit`): a positive number, at most
/// [`UNIFIED_APPROVAL_MAX_LIMIT`]; anything else is [`UNIFIED_APPROVAL_DEFAULT_LIMIT`].
pub fn clamp_unified_approval_limit(value: &Value) -> usize {
    let numeric = js_number(value);
    if !numeric.is_finite() || numeric <= 0.0 {
        return UNIFIED_APPROVAL_DEFAULT_LIMIT;
    }
    let floored = numeric.floor();
    if floored >= UNIFIED_APPROVAL_MAX_LIMIT as f64 {
        UNIFIED_APPROVAL_MAX_LIMIT
    } else {
        // In range: 0 to 199.
        floored as usize
    }
}

/// JavaScript's `Number(value)`, for what a client may send as a limit.
fn js_number(value: &Value) -> f64 {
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
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::Null => 0.0,
        Value::Array(items) => match items.as_slice() {
            [] => 0.0,
            [only] => js_number(&Value::String(match only {
                Value::String(text) => text.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            })),
            _ => f64::NAN,
        },
        Value::Object(_) => f64::NAN,
    }
}

/// The strings a value names, comma-separated or listed (`readStringList`).
fn read_string_list(value: &Value) -> Vec<String> {
    let split = |text: &str| -> Vec<String> {
        text.split(',')
            .map(str::trim)
            .filter(|piece| !piece.is_empty())
            .map(ToString::to_string)
            .collect()
    };
    match value {
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .flat_map(split)
            .collect(),
        Value::String(text) => split(text),
        _ => Vec::new(),
    }
}

/// A flag sent as a boolean or as `"true"`, `"1"`, `"false"` or `"0"` (`readBooleanFlag`).
fn read_boolean_flag(value: Option<&Value>) -> Option<bool> {
    match value? {
        Value::Bool(flag) => Some(*flag),
        Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// The value of `key`, when it is there and not null.
fn present<'a>(source: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    source.get(key).filter(|value| !value.is_null())
}

/// A listing's options from a query or a body (`parseUnifiedApprovalListOptions`).
pub fn parse_unified_approval_list_options(
    source: &Map<String, Value>,
) -> Result<UnifiedApprovalListOptions, AiError> {
    let mut options = UnifiedApprovalListOptions::default();
    if let Some(value) = present(source, "engines") {
        let mut engines = Vec::new();
        for candidate in read_string_list(value) {
            let engine = UnifiedApprovalEngine::parse(&candidate).ok_or_else(|| {
                AiError::BadData(format!("Unknown approval engine \"{candidate}\"."))
            })?;
            if !engines.contains(&engine) {
                engines.push(engine);
            }
        }
        if !engines.is_empty() {
            options.engines = Some(engines);
        }
    }
    if let Some(value) = present(source, "riskLevels") {
        let mut risk_levels = Vec::new();
        for candidate in read_string_list(value) {
            let risk = UnifiedApprovalRiskLevel::parse(&candidate)
                .ok_or_else(|| AiError::BadData(format!("Unknown risk level \"{candidate}\".")))?;
            if !risk_levels.contains(&risk) {
                risk_levels.push(risk);
            }
        }
        if !risk_levels.is_empty() {
            options.risk_levels = Some(risk_levels);
        }
    }
    options.subject_id = present(source, "subjectId")
        .and_then(Value::as_str)
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty());
    options.only_actionable_by_current_user =
        read_boolean_flag(source.get("onlyActionableByCurrentUser"));
    if let Some(value) = present(source, "limit") {
        options.limit = Some(clamp_unified_approval_limit(value));
    }
    Ok(options)
}

/// The chats a decision may come from (`WorkspaceType`).
const WORKSPACE_TYPES: [&str; 4] = ["Slack", "MicrosoftTeams", "Mattermost", "Matrix"];

/// The engine, the record and the decision a body names (`parseUnifiedApprovalDecisionBody`).
pub fn parse_unified_approval_decision_body(
    body: &Map<String, Value>,
) -> Result<
    (
        UnifiedApprovalEngine,
        String,
        UnifiedApprovalDecisionRequest,
    ),
    AiError,
> {
    let engine = body
        .get("engine")
        .and_then(Value::as_str)
        .and_then(UnifiedApprovalEngine::parse)
        .ok_or_else(|| {
            AiError::BadData(
                "A valid approval engine is required (AutoRemediation, RunbookStep, SecurityPlaybook, PublicNote, AskAi, or Workflow).".to_string(),
            )
        })?;
    let source_record_id = body
        .get("sourceRecordId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    if source_record_id.is_empty() {
        return Err(AiError::BadData(
            "Send the ID of the record to approve or dismiss, as sourceRecordId.".to_string(),
        ));
    }
    let action = body
        .get("action")
        .and_then(Value::as_str)
        .and_then(UnifiedApprovalDecisionAction::parse)
        .ok_or_else(|| {
            AiError::BadData("Send action as \"Approve\" or \"Dismiss\".".to_string())
        })?;
    let text = |key: &str, refusal: &str| -> Result<Option<String>, AiError> {
        match present(body, key) {
            None => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.clone())),
            Some(_) => Err(AiError::BadData(refusal.to_string())),
        }
    };
    let plan_fingerprint = text("planFingerprint", "Send planFingerprint as a string.")?
        .map(|fingerprint| fingerprint.trim().to_string());
    let reason = text("reason", "Send reason as a string.")?;
    let expected_approval_step = text(
        "expectedApprovalStep",
        "Send expectedApprovalStep as a string.",
    )?;
    let targets = match present(body, "targets") {
        None => None,
        Some(Value::Array(items)) if items.iter().all(Value::is_string) => Some(
            items
                .iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect(),
        ),
        Some(_) => {
            return Err(AiError::BadData(
                "Send targets as an array of strings.".to_string(),
            ))
        }
    };
    let tool_decisions = match present(body, "toolDecisions") {
        None => None,
        Some(Value::Array(entries)) => {
            let mut decisions = Vec::new();
            for entry in entries {
                let tool_call_id = entry
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty());
                let approved = entry.get("approved").and_then(Value::as_bool);
                let (Some(tool_call_id), Some(approved), true) =
                    (tool_call_id, approved, entry.is_object())
                else {
                    return Err(AiError::BadData(
                        "Each entry in toolDecisions must have string toolCallId and boolean approved.".to_string(),
                    ));
                };
                decisions.push(UnifiedApprovalToolDecision {
                    tool_call_id: tool_call_id.trim().to_string(),
                    approved,
                });
            }
            Some(decisions)
        }
        Some(_) => {
            return Err(AiError::BadData(
                "Send toolDecisions as an array of { toolCallId, approved } objects.".to_string(),
            ))
        }
    };
    let from = match present(body, "from") {
        None => None,
        Some(Value::String(from)) if WORKSPACE_TYPES.contains(&from.as_str()) => Some(from.clone()),
        Some(other) => {
            let shown = other
                .as_str()
                .map_or_else(|| other.to_string(), ToString::to_string);
            return Err(AiError::BadData(format!(
                "Invalid workspace source \"{shown}\"."
            )));
        }
    };
    Ok((
        engine,
        source_record_id,
        UnifiedApprovalDecisionRequest {
            action,
            plan_fingerprint,
            reason,
            expected_approval_step,
            targets,
            tool_decisions,
            from,
        },
    ))
}

// ============================================================================
// The inbox (`UnifiedApprovalService`)
// ============================================================================

/// The inbox: the AI routes' state, for who is calling, and the engines it brings together.
#[derive(Clone)]
pub struct UnifiedApprovalState {
    ai: Arc<AiState>,
    sources: Vec<Arc<dyn ApprovalSource>>,
}

impl fmt::Debug for UnifiedApprovalState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UnifiedApprovalState")
            .field(
                "engines",
                &self
                    .sources
                    .iter()
                    .map(|source| source.engine())
                    .collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

impl UnifiedApprovalState {
    /// An inbox over no engine yet, its callers resolved as the AI routes resolve them.
    pub fn new(ai: Arc<AiState>) -> Self {
        Self {
            ai,
            sources: Vec::new(),
        }
    }

    /// Adds an engine: one already added for its kind is replaced (`registerAdapter`).
    #[must_use]
    pub fn with_source(mut self, source: Arc<dyn ApprovalSource>) -> Self {
        let engine = source.engine();
        self.sources.retain(|known| known.engine() != engine);
        self.sources.push(source);
        self
    }

    /// The engines it brings together, in the order they were added.
    pub fn engines(&self) -> Vec<UnifiedApprovalEngine> {
        self.sources.iter().map(|source| source.engine()).collect()
    }

    fn source(&self, engine: UnifiedApprovalEngine) -> Option<&Arc<dyn ApprovalSource>> {
        self.sources.iter().find(|source| source.engine() == engine)
    }

    /// The approvals waiting in the caller's project (`listPendingApprovals`): each engine read
    /// on its own, so one that fails is said in `degradedEngines` and the rest still answer.
    pub async fn list_pending_approvals(
        &self,
        context: &ApprovalContext,
        options: &UnifiedApprovalListOptions,
    ) -> UnifiedApprovalListResult {
        let limit = options.limit.unwrap_or(UNIFIED_APPROVAL_DEFAULT_LIMIT);
        // What waits on one record is looked for among all that waits, not among the newest.
        let looked_through = if options.subject_id.is_some() {
            LIMIT_PER_PROJECT as usize
        } else {
            limit
        };
        let engines = options
            .engines
            .clone()
            .filter(|engines| !engines.is_empty())
            .unwrap_or_else(|| self.engines());
        let mut degraded_engines = Vec::new();
        let mut seen = HashSet::new();
        let mut items = Vec::new();
        for engine in engines {
            let Some(source) = self.source(engine) else {
                continue;
            };
            match source.list_pending(context, looked_through).await {
                Err(error) => {
                    tracing::warn!(
                        project_id = %context.project_id,
                        "UnifiedApprovalService: failed to load pending approvals for engine {engine}: {error}"
                    );
                    degraded_engines.push(UnifiedApprovalDegradedEngine {
                        engine,
                        error: error.to_string(),
                    });
                }
                Ok(found) => {
                    for mut item in found {
                        // Never another project's row, whatever an engine answered.
                        if !item.project_id.eq_ignore_ascii_case(&context.project_id) {
                            continue;
                        }
                        if item.is_expired(context.now) {
                            item.status = UnifiedApprovalStatus::Expired;
                            item.can_current_user_approve = false;
                            item.cannot_approve_reason = Some(APPROVAL_EXPIRED_MESSAGE.to_string());
                        }
                        if seen.insert(item.id.clone()) {
                            items.push(item);
                        }
                    }
                }
            }
        }
        if let Some(risk_levels) = options.risk_levels.as_ref().filter(|r| !r.is_empty()) {
            items.retain(|item| risk_levels.contains(&item.risk_level));
        }
        if let Some(subject_id) = &options.subject_id {
            items.retain(|item| {
                let waits_on = item.subject_id.as_deref();
                waits_on.is_some_and(|id| id.eq_ignore_ascii_case(subject_id))
            });
        }
        if options.only_actionable_by_current_user == Some(true) {
            items.retain(|item| item.can_current_user_approve);
        }
        sort_unified_approval_items(&mut items, context.now);
        let counts_by_engine = UnifiedApprovalEngine::ALL
            .into_iter()
            .map(|engine| {
                let count = items.iter().filter(|item| item.engine == engine).count();
                (engine, count)
            })
            .collect();
        let total_count = items.len();
        items.truncate(limit);
        UnifiedApprovalListResult {
            items,
            total_count,
            counts_by_engine,
            degraded_engines,
        }
    }

    /// Decides one approval (`decideApproval`) as [`decide_approval_of`] does, of the engines this
    /// deployment has.
    pub async fn decide_approval(
        &self,
        context: &ApprovalContext,
        engine: UnifiedApprovalEngine,
        source_record_id: &str,
        request: &UnifiedApprovalDecisionRequest,
    ) -> Result<UnifiedApprovalDecisionResult, ApprovalError> {
        if context.props.is_read_only_credential {
            return Err(ApprovalError::Ai(AiError::Forbidden(
                READ_ONLY_CREDENTIAL_MESSAGE.to_string(),
            )));
        }
        let source = self.source(engine).ok_or_else(|| {
            ApprovalError::bad_data(format!(
                "Approval engine \"{engine}\" is not enabled in this deployment."
            ))
        })?;
        decide_approval_of(source.as_ref(), context, source_record_id, request).await
    }

    /// The signed-in member of the project the request is for, and their context
    /// (`getAuthenticatedMember`).
    pub async fn authenticated_member(
        &self,
        headers: &HeaderMap,
        body: Option<&Map<String, Value>>,
    ) -> Result<ApprovalContext, ApprovalError> {
        let caller = authenticate_user(&self.ai, headers, body)
            .await?
            .ok_or_else(|| AiError::Unauthorized(AUTHENTICATION_REQUIRED_MESSAGE.to_string()))?;
        authenticated_member_context(&caller, Utc::now())
    }
}

/// Decides one approval of `source`: found as the caller may see it, checked against who may
/// decide it, then carried out by its engine. What a page or a chat decides goes through here.
pub async fn decide_approval_of(
    source: &dyn ApprovalSource,
    context: &ApprovalContext,
    source_record_id: &str,
    request: &UnifiedApprovalDecisionRequest,
) -> Result<UnifiedApprovalDecisionResult, ApprovalError> {
    context.props.assert_credential_can_write()?;
    let current = source
        .find(context, source_record_id)
        .await?
        .filter(|item| item.project_id.eq_ignore_ascii_case(&context.project_id))
        .ok_or_else(|| ApprovalError::not_found(APPROVAL_NOT_FOUND_MESSAGE))?;
    let eligibility = evaluate_approval_eligibility(&EligibilityInput {
        item: &current,
        actor_user_id: Some(&context.user_id),
        action: request.action,
        provided_plan_fingerprint: request.plan_fingerprint.as_deref(),
        provided_reason: request.reason.as_deref(),
        enforce_dismiss_reason: true,
        has_permission: None,
        missing_permission_reason: None,
        now: context.now,
    });
    if let Eligibility::Ineligible { code, reason } = eligibility {
        return Err(match code {
            UnifiedApprovalIneligibilityCode::MissingActor
            | UnifiedApprovalIneligibilityCode::MissingPermission => {
                ApprovalError::not_authorized(reason)
            }
            _ => ApprovalError::bad_data(reason),
        });
    }
    source
        .decide(context, source_record_id, request, &current)
        .await
}

/// The context of `caller`, a signed-in member of the project they name
/// (`assertAuthenticatedUser`, then `assertAuthenticatedProjectMember`).
pub fn authenticated_member_context(
    caller: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<ApprovalContext, ApprovalError> {
    let user_id = caller
        .user_id
        .as_deref()
        .map(str::trim)
        .filter(|user_id| !user_id.is_empty())
        .ok_or_else(|| ApprovalError::not_authorized(NOT_A_PERSON_MESSAGE))?;
    let project_id = caller
        .normalized_tenant_id()
        .ok_or_else(|| ApprovalError::bad_data(PROJECT_ID_REQUIRED_MESSAGE))?;
    if caller
        .tenant_access(&project_id)
        .is_none_or(|access| access.is_sso_sign_in_awaited)
    {
        return Err(ApprovalError::not_authorized(NOT_A_PROJECT_MEMBER_MESSAGE));
    }
    Ok(ApprovalContext::new(&project_id, user_id, caller, now))
}

/// A query string as Express's `req.query` reads it: a key sent once is a string, a key sent
/// more than once a list of them.
fn query_map(raw: Option<&str>) -> Map<String, Value> {
    let mut map = Map::new();
    for (key, value) in url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        let value = Value::String(value.into_owned());
        match map.get_mut(key.as_ref()) {
            Some(Value::Array(values)) => values.push(value),
            Some(existing) => {
                let first = existing.take();
                *existing = Value::Array(vec![first, value]);
            }
            None => {
                map.insert(key.into_owned(), value);
            }
        }
    }
    map
}

/// `GET /unified-approval/pending`: the listing, its options in the query.
async fn pending(
    State(state): State<Arc<UnifiedApprovalState>>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Json<Value>, ApprovalError> {
    let context = state.authenticated_member(&headers, None).await?;
    let options = parse_unified_approval_list_options(&query_map(query.as_deref()))?;
    let result = state.list_pending_approvals(&context, &options).await;
    Ok(Json(result.to_json()))
}

/// A body as Node reads it (`readObjectBody`): an object, or nothing.
fn object_body(body: Option<Json<Value>>) -> Map<String, Value> {
    match body {
        Some(Json(Value::Object(map))) => map,
        _ => Map::new(),
    }
}

/// `POST /unified-approval/list`: the listing, its options in the body.
async fn list(
    State(state): State<Arc<UnifiedApprovalState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, ApprovalError> {
    let body = object_body(body);
    let context = state.authenticated_member(&headers, Some(&body)).await?;
    let options = parse_unified_approval_list_options(&body)?;
    let result = state.list_pending_approvals(&context, &options).await;
    Ok(Json(result.to_json()))
}

/// `POST /unified-approval/decide`: approve or dismiss one approval. Body:
/// `{ engine, sourceRecordId, action, planFingerprint?, reason?, expectedApprovalStep?,
/// targets?, toolDecisions?, from? }`.
async fn decide(
    State(state): State<Arc<UnifiedApprovalState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Json<UnifiedApprovalDecisionResult>, ApprovalError> {
    let body = object_body(body);
    let context = state.authenticated_member(&headers, Some(&body)).await?;
    if context.props.is_read_only_credential {
        return Err(ApprovalError::Ai(AiError::Forbidden(
            READ_ONLY_CREDENTIAL_MESSAGE.to_string(),
        )));
    }
    let (engine, source_record_id, request) = parse_unified_approval_decision_body(&body)?;
    let result = state
        .decide_approval(&context, engine, &source_record_id, &request)
        .await?;
    Ok(Json(result))
}

/// The inbox's routes, under `/api`.
pub fn build_unified_approval_router(state: Arc<UnifiedApprovalState>) -> Router {
    let api = Router::new()
        .route(UNIFIED_APPROVAL_PENDING_PATH, get(pending))
        .route(UNIFIED_APPROVAL_LIST_PATH, post(list))
        .route(UNIFIED_APPROVAL_DECIDE_PATH, post(decide))
        .with_state(state);
    Router::new().nest("/api", api)
}

/// Whether one of `ops` on a `RunbookExecution`, made by the caller of `context`, reaches the
/// incident or alert `record_id` of `record_table` (`"Incident"` or `"Alert"`): true for one that
/// is not private, or that the caller or a team of theirs granting it owns
/// (`PrivateRecordWriteCheck.reaches`).
pub async fn reaches_private_record(
    service: &ou_db_pg::PgService,
    context: &ApprovalContext,
    record_table: &str,
    record_id: uuid::Uuid,
    ops: &[ou_db_pg::DatabaseRequestType],
) -> Result<bool, ApprovalError> {
    if context.is_root_or_master_admin() {
        return Ok(true);
    }
    let (Some(kind), Some(runs)) = (
        ou_db_pg::record_privacy::kind_of(record_table),
        ou_db_pg::find_table("RunbookExecution"),
    ) else {
        return Ok(true);
    };
    for op in ops {
        if service
            .private_record_reached(runs, *op, record_id, kind, &context.props)
            .await?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// "You do not have permission to `<action>`. This incident is private, …"
/// (`PrivateRecordWriteCheck.getRefusal`).
pub fn private_record_refusal(action: &str, record_table: &str) -> String {
    let noun = ou_db_pg::record_privacy::kind_of(record_table).map_or("record", |kind| kind.noun);
    format!(
        "You do not have permission to {action}. This {noun} is private, so it is changed only with the permissions of the teams that own it and of the people named as its owners, and none of them lets you do this. Ask a Project Admin to give one of the teams that own it this permission, or to add you as an owner."
    )
}

/// A date a row read through `PgService` holds, as `toIsoString` takes it: now when it holds
/// none.
pub fn row_time(row: &Map<String, Value>, key: &str) -> Option<DateTime<Utc>> {
    row.get(key)
        .and_then(Value::as_str)
        .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
        .map(|at| at.with_timezone(&Utc))
}

/// A text column a row read through `PgService` holds, when not empty.
pub fn row_text(row: &Map<String, Value>, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToString::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(
        id: &str,
        risk: UnifiedApprovalRiskLevel,
        can: bool,
        created_minutes_ago: i64,
    ) -> UnifiedApprovalItem {
        let now = Utc::now();
        let mut item = UnifiedApprovalItem::new(
            UnifiedApprovalEngine::Workflow,
            id,
            "p",
            "t".to_string(),
            now - Duration::minutes(created_minutes_ago),
        );
        item.risk_level = risk;
        item.can_current_user_approve = can;
        item
    }

    #[test]
    fn the_inbox_puts_what_the_caller_may_approve_and_the_riskiest_first() {
        let now = Utc::now();
        let mut items = vec![
            item("a", UnifiedApprovalRiskLevel::Critical, false, 1),
            item("b", UnifiedApprovalRiskLevel::Low, true, 5),
            item("c", UnifiedApprovalRiskLevel::High, true, 10),
            item("d", UnifiedApprovalRiskLevel::Low, true, 1),
        ];
        let mut expiring = item("e", UnifiedApprovalRiskLevel::Low, true, 30);
        expiring.expires_at = Some(now + Duration::minutes(5));
        items.push(expiring);
        sort_unified_approval_items(&mut items, now);
        let order: Vec<&str> = items
            .iter()
            .map(|item| item.source_record_id.as_str())
            .collect();
        assert_eq!(order, vec!["e", "c", "d", "b", "a"]);
    }

    #[test]
    fn a_limit_is_a_positive_number_at_most_two_hundred() {
        assert_eq!(clamp_unified_approval_limit(&json!(5)), 5);
        assert_eq!(clamp_unified_approval_limit(&json!("12")), 12);
        assert_eq!(clamp_unified_approval_limit(&json!(1000)), 200);
        assert_eq!(clamp_unified_approval_limit(&json!(0)), 100);
        assert_eq!(clamp_unified_approval_limit(&json!(-3)), 100);
        assert_eq!(clamp_unified_approval_limit(&json!("many")), 100);
        assert_eq!(clamp_unified_approval_limit(&json!(7.9)), 7);
    }

    #[test]
    fn options_name_known_engines_and_risk_levels_only() {
        let mut source = Map::new();
        source.insert("engines".to_string(), json!("Workflow, AskAi,Workflow"));
        source.insert("riskLevels".to_string(), json!(["High", "Low,High"]));
        source.insert("subjectId".to_string(), json!(" 0199-workflow "));
        source.insert("onlyActionableByCurrentUser".to_string(), json!("1"));
        let options = parse_unified_approval_list_options(&source);
        assert_eq!(
            options.ok(),
            Some(UnifiedApprovalListOptions {
                engines: Some(vec![
                    UnifiedApprovalEngine::Workflow,
                    UnifiedApprovalEngine::AskAi
                ]),
                risk_levels: Some(vec![
                    UnifiedApprovalRiskLevel::High,
                    UnifiedApprovalRiskLevel::Low
                ]),
                subject_id: Some("0199-workflow".to_string()),
                only_actionable_by_current_user: Some(true),
                limit: None,
            })
        );
        source.insert("engines".to_string(), json!("Jira"));
        assert_eq!(
            parse_unified_approval_list_options(&source)
                .err()
                .map(|e| e.to_string()),
            Some("Unknown approval engine \"Jira\".".to_string())
        );
    }

    #[test]
    fn a_fingerprint_reads_keys_in_order() {
        let first = compute_approval_fingerprint(&json!({"b": 1, "a": [{"y": 2, "x": null}]}));
        let second = compute_approval_fingerprint(&json!({"a": [{"x": null, "y": 2}], "b": 1}));
        assert_eq!(first, second);
        assert_eq!(first.len(), UNIFIED_APPROVAL_FINGERPRINT_LENGTH);
    }

    #[test]
    fn text_is_cut_with_an_ellipsis() {
        assert_eq!(truncate_text("  short  ", 10), "short");
        assert_eq!(truncate_text("abcdefghij", 5), "abcd…");
    }
}

#[cfg(test)]
#[path = "approval_tests.rs"]
mod approval_tests;
