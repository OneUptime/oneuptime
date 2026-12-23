//! The AI investigation card of an incident or an alert, and its buttons (Node's
//! `AIInvestigationAPI` card routes and `AIInvestigationConversationAPI`, #14462):
//!
//! - `POST /ai-investigation/incident` and `/alert`: the latest investigation, its activity,
//!   report, evidence and why one did not start or waits (`sendLatestInvestigation`), or
//!   only what the page's header shows (`summaryOnly`, `sendInvestigationSummary`);
//! - `POST /ai-investigation/verdict`: a responder's Confirmed or Rejected, stored on the run;
//! - `POST /ai-investigation/evidence`: the query behind a citation, run again read-only;
//! - `POST /ai-investigation/investigate-now` and `/try-again`: a run queued on the
//!   investigation queue, which its workers claim under their gates;
//! - `POST /ai-investigation/conversation`: the questions asked under the investigation and
//!   their answers; asking one is [`crate::investigation_thread`]'s.
//!
//! The runs and their events are read as the server once the viewer may read the incident or
//! alert as themselves, inside the project of their request; another project's record is not
//! found.

use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService, UpdateBy};
use ou_wire::{build_error_response, ErrorField, ExceptionCode};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::agentic::ObservabilityToolExecutor;
use crate::ai_rules::{picked_llm_provider_id, RuleEntity};
use crate::ask_ai::store::ThreadSubject;
use crate::ask_ai::tools::reads_all_of_tool;
use crate::auto_remediation::suggestion::Subject as RemediationSubject;
use crate::insights_api::summary_section;
use crate::investigation_cluster_access::cluster_access_for_panel;
use crate::investigation_references::resolve_references;
use crate::investigation_report::{
    build_investigation_evidence, collect_investigation_tool_calls, did_not_finish,
    invalid_id_message, investigation_wait_minutes, is_analysis_pending,
    is_rerunnable_evidence_tool, is_uuid, iso_date, json_date,
    pin_evidence_arguments_to_investigation_time, recorded_decision_for_card,
    unknown_not_started_reason, InvestigationEvent, AI_ROOT_CAUSE_HEADING,
    MAX_INVESTIGATION_EVENTS, TERMINAL_RUN_STATUSES,
};
use crate::investigation_start::{
    enqueue_investigation, first_monitor_id, has_investigation_run, set_wait, Admission,
    InvestigationStarter, InvestigationToQueue,
};
use crate::pipelines::{authenticate_user, AiState};
use crate::provider_test::READ_ONLY_CREDENTIAL_MESSAGE;
use crate::redaction::{RedactionOptions, ToolResultSerializer};
use crate::run_queue::{
    DAILY_BUDGET_EXHAUSTED, INSUFFICIENT_AI_BALANCE, PROJECT_DAILY_LIMIT_REACHED, PROVIDER_MISSING,
};
use crate::toolbox::ProjectScopedToolExecutor;
use crate::usage::AutonomousBudgetStatus;
use crate::AiError;

/// Plain-text rows the evidence route answers are clipped to this (`MAX_EVIDENCE_TEXT_LENGTH`).
const MAX_EVIDENCE_TEXT_LENGTH: usize = 20_000;

/// The most messages of a thread the box is sent (`MAX_THREAD_VIEW_MESSAGES`).
const MAX_THREAD_VIEW_MESSAGES: i64 = 100;

/// The most events of the thread's active answer it is sent (`MAX_THREAD_VIEW_EVENTS`).
const MAX_THREAD_VIEW_EVENTS: i64 = 300;

/// What a request without a signed-in user is told (`assertAuthenticatedUser`).
const USER_SESSION_REQUIRED_MESSAGE: &str = "A logged-in user session is required.";

/// What a request without a project is told (`assertTenantScoped`).
const TENANT_REQUIRED_MESSAGE: &str =
    "Project ID is required. Please pass the project ID in the 'tenantid' header.";

/// What a request without a project is told (`assertAuthenticatedProjectMember`).
const PROJECT_ID_REQUIRED_MESSAGE: &str = "Project ID is required";

/// What a caller outside the project is told (`NotAuthorizedException`).
const NOT_AUTHORIZED_FOR_PROJECT_MESSAGE: &str =
    "You are not authorized to access this project's data.";

/// What a verdict on a run that is not the subject's completed investigation is told.
const VERDICT_RUN_NOT_FOUND_MESSAGE: &str = "The selected completed AI investigation does not exist for this subject — refresh the page before recording a verdict.";

/// A refusal of an AI run, with its code beside its message (Node's `AiRunRefusalException`,
/// `Types/AI/AiRunRefusal`): the Dashboard words it by the code in the reader's language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AiRunRefusal {
    /// `AiRunRefusalCode`.
    pub code: &'static str,
    /// Its English sentence.
    pub message: &'static str,
}

const INCIDENT_NOT_FOUND: AiRunRefusal = AiRunRefusal {
    code: "incident_not_found",
    message: "Incident not found (or you do not have access to it).",
};
const ALERT_NOT_FOUND: AiRunRefusal = AiRunRefusal {
    code: "alert_not_found",
    message: "Alert not found (or you do not have access to it).",
};
const INCIDENT_HAS_NO_INVESTIGATION: AiRunRefusal = AiRunRefusal {
    code: "incident_has_no_investigation",
    message: "This incident has no investigation to try again.",
};
const ALERT_HAS_NO_INVESTIGATION: AiRunRefusal = AiRunRefusal {
    code: "alert_has_no_investigation",
    message: "This alert has no investigation to try again.",
};
const INCIDENT_INVESTIGATION_RUNNING: AiRunRefusal = AiRunRefusal {
    code: "incident_investigation_running",
    message: "This incident's investigation is queued or running already.",
};
const ALERT_INVESTIGATION_RUNNING: AiRunRefusal = AiRunRefusal {
    code: "alert_investigation_running",
    message: "This alert's investigation is queued or running already.",
};
const INVESTIGATION_FINISHED: AiRunRefusal = AiRunRefusal {
    code: "investigation_finished",
    message: "Only an investigation that did not finish can be tried again.",
};
const NOT_WAITING: AiRunRefusal = AiRunRefusal {
    code: "not_waiting",
    message:
        "OneUptime AI is no longer waiting to investigate this. Refresh to see where it stands.",
};
const ALREADY_INVESTIGATED: AiRunRefusal = AiRunRefusal {
    code: "already_investigated",
    message: "OneUptime AI has already started investigating this.",
};
const INVESTIGATION_NOT_STARTED: AiRunRefusal = AiRunRefusal {
    code: "investigation_not_started",
    message: "The investigation could not be started. Try again in a moment.",
};
const INVESTIGATION_NOT_QUEUED: AiRunRefusal = AiRunRefusal {
    code: "investigation_not_queued",
    message: "The investigation could not start: the project may have reached its daily AI limit, which resets at midnight UTC. Try again later.",
};
const AI_CREDITS_USED_UP: AiRunRefusal = AiRunRefusal {
    code: "ai_credits_used_up",
    message: "This project's AI credits are used up. A Project Owner or someone with Manage Billing can add AI credits in Project Settings → AI → AI Credits.",
};
const DAILY_LIMIT_REACHED: AiRunRefusal = AiRunRefusal {
    code: "project_daily_limit_reached",
    message: "The project reached its daily AI limit. OneUptime AI starts again at midnight UTC. A Project Owner or someone with Manage Billing can raise or remove the limit in Project Settings → AI → AI Features → More settings.",
};
const INCIDENT_TOKEN_LIMIT_PAUSED: AiRunRefusal = AiRunRefusal {
    code: "incident_token_limit_paused",
    message: "The Daily Incident AI Token Limit is set to 0, which pauses automatic AI work for incidents. Raise it above 0 under Incidents → AI → Settings → More settings, or clear it, then try again.",
};
const INCIDENT_TOKEN_LIMIT_USED_UP: AiRunRefusal = AiRunRefusal {
    code: "incident_token_limit_used_up",
    message: "Automatic AI work for incidents used up today's Daily Incident AI Token Limit. Raise or clear it under Incidents → AI → Settings → More settings, or wait until midnight UTC, when it resets. Then try again.",
};
const ALERT_TOKEN_LIMIT_PAUSED: AiRunRefusal = AiRunRefusal {
    code: "alert_token_limit_paused",
    message: "The Daily Alert AI Token Limit is set to 0, which pauses automatic AI work for alerts. Raise it above 0 under Alerts → AI → Settings → More settings, or clear it, then try again.",
};
const ALERT_TOKEN_LIMIT_USED_UP: AiRunRefusal = AiRunRefusal {
    code: "alert_token_limit_used_up",
    message: "Automatic AI work for alerts used up today's Daily Alert AI Token Limit. Raise or clear it under Alerts → AI → Settings → More settings, or wait until midnight UTC, when it resets. Then try again.",
};
pub(crate) const AI_OFF: AiRunRefusal = AiRunRefusal {
    code: "ai_off",
    message: "OneUptime AI is switched off for this project. A Project Owner or someone with Manage Billing can turn it on in Project Settings > AI > AI Features.",
};
const NO_PROVIDER_TO_INVESTIGATE: AiRunRefusal = AiRunRefusal {
    code: "no_provider_to_investigate",
    message: "This project has no LLM provider to investigate with. Add one in Project Settings > AI > LLM Providers, then try again.",
};

/// What the card's routes answer when they do not answer the card.
#[derive(Debug)]
pub enum CardError {
    /// An error as every AI route answers it.
    Ai(AiError),
    /// 400, with the refusal's code beside its message.
    Refusal(AiRunRefusal),
    /// 422 (Node's `NotAuthorizedException`).
    NotAuthorized(String),
}

impl From<AiError> for CardError {
    fn from(err: AiError) -> Self {
        Self::Ai(err)
    }
}

impl From<DbError> for CardError {
    fn from(err: DbError) -> Self {
        match err {
            DbError::NotAuthorized(message) => Self::NotAuthorized(message),
            other => Self::Ai(AiError::from(other)),
        }
    }
}

impl From<AiRunRefusal> for CardError {
    fn from(refusal: AiRunRefusal) -> Self {
        Self::Refusal(refusal)
    }
}

pub(crate) fn bad_data(message: impl Into<String>) -> CardError {
    CardError::Ai(AiError::BadData(message.into()))
}

fn internal(message: impl Into<String>) -> CardError {
    CardError::Ai(AiError::Internal(message.into()))
}

fn read_failed(what: &'static str) -> impl FnOnce(sqlx::Error) -> CardError {
    move |err| internal(format!("Failed reading {what}: {err}"))
}

impl IntoResponse for CardError {
    fn into_response(self) -> Response {
        let (code, message, details) = match self {
            Self::Ai(err) => return err.into_response(),
            Self::Refusal(refusal) => {
                let mut details = Map::new();
                details.insert(
                    "refusalCode".to_string(),
                    Value::String(refusal.code.to_string()),
                );
                (
                    ExceptionCode::BadDataException,
                    refusal.message.to_string(),
                    Some(details),
                )
            }
            Self::NotAuthorized(message) => (ExceptionCode::NotAuthorizedException, message, None),
        };
        let envelope = build_error_response(
            code,
            &message,
            ErrorField::Message,
            details.as_ref(),
            None,
            None,
        );
        let status = StatusCode::from_u16(envelope.status).unwrap_or(StatusCode::BAD_REQUEST);
        (status, Json(Value::Object(envelope.body))).into_response()
    }
}

/// An incident or an alert, the subject of an investigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubjectKind {
    /// An incident.
    Incident,
    /// An alert.
    Alert,
}

impl SubjectKind {
    /// The kind a body's `subjectType` names: exactly `"incident"` or `"alert"`.
    fn of_body(body: &Map<String, Value>) -> Result<Self, CardError> {
        match body.get("subjectType").and_then(Value::as_str) {
            Some("incident") => Ok(Self::Incident),
            Some("alert") => Ok(Self::Alert),
            _ => Err(bad_data(r#"subjectType must be "incident" or "alert"."#)),
        }
    }

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
        }
    }

    pub(crate) const fn table(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
        }
    }

    /// The record's feed.
    const fn feed_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentFeed",
            Self::Alert => "AlertFeed",
        }
    }

    /// The column that says what a feed item of it is.
    const fn feed_type_column(self) -> &'static str {
        match self {
            Self::Incident => "incidentFeedEventType",
            Self::Alert => "alertFeedEventType",
        }
    }

    const fn run_column(self) -> &'static str {
        match self {
            Self::Incident => r#""triggeredByIncidentId""#,
            Self::Alert => r#""triggeredByAlertId""#,
        }
    }

    const fn subject_column(self) -> &'static str {
        match self {
            Self::Incident => r#""incidentId""#,
            Self::Alert => r#""alertId""#,
        }
    }

    /// The record as its shared thread names it.
    pub(crate) const fn thread_subject(self, id: Uuid) -> ThreadSubject {
        match self {
            Self::Incident => ThreadSubject::Incident(id),
            Self::Alert => ThreadSubject::Alert(id),
        }
    }

    /// The record as an AI rule is about it.
    pub(crate) const fn rule_entity(self) -> RuleEntity {
        match self {
            Self::Incident => RuleEntity::Incident,
            Self::Alert => RuleEntity::Alert,
        }
    }

    const fn not_found(self) -> AiRunRefusal {
        match self {
            Self::Incident => INCIDENT_NOT_FOUND,
            Self::Alert => ALERT_NOT_FOUND,
        }
    }

    const fn has_no_investigation(self) -> AiRunRefusal {
        match self {
            Self::Incident => INCIDENT_HAS_NO_INVESTIGATION,
            Self::Alert => ALERT_HAS_NO_INVESTIGATION,
        }
    }

    const fn investigation_running(self) -> AiRunRefusal {
        match self {
            Self::Incident => INCIDENT_INVESTIGATION_RUNNING,
            Self::Alert => ALERT_INVESTIGATION_RUNNING,
        }
    }

    /// Why the viewer may not start its investigation (`getNotAllowedRefusal`), said in a 422.
    const fn not_allowed(self, action: StartAction) -> &'static str {
        match (self, action) {
            (Self::Incident, StartAction::TryAgain) => "You do not have permission to change this incident, so you cannot start its investigation again.",
            (Self::Alert, StartAction::TryAgain) => "You do not have permission to change this alert, so you cannot start its investigation again.",
            (Self::Incident, StartAction::InvestigateNow) => "You do not have permission to change this incident, so you cannot start its investigation.",
            (Self::Alert, StartAction::InvestigateNow) => "You do not have permission to change this alert, so you cannot start its investigation.",
        }
    }
}

/// The button that starts an investigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartAction {
    TryAgain,
    InvestigateNow,
}

/// The signed-in person a card route acts for, inside the project of their request, with
/// their permissions pinned to it (`pinPropsToTenant`).
#[derive(Debug, Clone)]
pub(crate) struct Viewer {
    pub(crate) props: InteractionProps,
    pub(crate) tenant: Uuid,
    pub(crate) user_id: Uuid,
}

/// The project the request names, as `assertTenantScoped` or
/// `assertAuthenticatedProjectMember` reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TenantCheck {
    /// `assertTenantScoped`.
    Scoped,
    /// `assertTenantScoped` and `assertAuthenticatedProjectMember`.
    ScopedMember,
    /// `assertAuthenticatedProjectMember` alone.
    Member,
}

/// The caller (`getLoggedInProps`), with the project checks `check` names.
pub(crate) async fn viewer(
    state: &AiState,
    headers: &HeaderMap,
    body: &Map<String, Value>,
    check: TenantCheck,
) -> Result<Viewer, CardError> {
    let mut props = authenticate_user(state, headers, Some(body))
        .await?
        .ok_or_else(|| {
            CardError::Ai(AiError::Unauthorized(
                USER_SESSION_REQUIRED_MESSAGE.to_string(),
            ))
        })?;
    let user_id = props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
        .ok_or_else(|| CardError::NotAuthorized(USER_SESSION_REQUIRED_MESSAGE.to_string()))?;
    let tenant = props.normalized_tenant_id();
    let tenant = match (tenant, check) {
        (Some(tenant), _) => tenant,
        (None, TenantCheck::Member) => return Err(bad_data(PROJECT_ID_REQUIRED_MESSAGE)),
        (None, _) => return Err(bad_data(TENANT_REQUIRED_MESSAGE)),
    };
    if check != TenantCheck::Scoped
        && props
            .tenant_access(&tenant)
            .is_none_or(|access| access.is_sso_sign_in_awaited)
    {
        return Err(CardError::NotAuthorized(
            NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
        ));
    }
    let tenant = Uuid::parse_str(&tenant)
        .map_err(|_| CardError::NotAuthorized(NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string()))?;
    props.is_multi_tenant_request = false;
    Ok(Viewer {
        props,
        tenant,
        user_id,
    })
}

/// The database the card is read from: investigations live in PostgreSQL only.
pub(crate) fn database(state: &AiState) -> Result<(PgPool, Arc<PgService>), CardError> {
    let pool = state.pipeline_store.pg_pool().cloned().ok_or_else(|| {
        internal(
            "AI investigations are read from PostgreSQL, which this server's AI store is not on.",
        )
    })?;
    let service = state
        .pipeline_store
        .pg_service()
        .ok_or_else(|| internal("AI investigations are read through the model service, which this server's AI store does not hold."))?;
    Ok((pool, service))
}

/// Refuses while the product of the subject is switched off on this server
/// (`ServerProductRoutes.refuseWhileOffFor(ProductsOfRequest.incidentOrAlert)`), and Ask AI
/// with it when `with_ai_chat`.
pub(crate) async fn refuse_while_product_off(
    state: &AiState,
    body: &Map<String, Value>,
    with_ai_chat: bool,
) -> Result<(), CardError> {
    let Some(server_products) = state.server_products() else {
        return Ok(());
    };
    let text = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .is_some_and(|value| !value.trim().is_empty())
    };
    let mut products = match body.get("subjectType").and_then(Value::as_str) {
        Some("incident") => vec![ProductKey::Incidents],
        Some("alert") => vec![ProductKey::Alerts],
        _ => {
            let mut products = Vec::new();
            if text("incidentId") {
                products.push(ProductKey::Incidents);
            }
            if text("alertId") {
                products.push(ProductKey::Alerts);
            }
            products
        }
    };
    if with_ai_chat {
        products.push(ProductKey::AIChat);
    }
    for product in products {
        server_products.assert_product_is_on(product).await?;
    }
    Ok(())
}

/// A uuid as a row read through the model service holds it.
pub(crate) fn row_uuid(value: Option<&Value>) -> Option<Uuid> {
    let text = match value? {
        Value::String(text) => text.as_str(),
        Value::Object(object) => object.get("value").and_then(Value::as_str)?,
        _ => return None,
    };
    Uuid::parse_str(text.trim()).ok()
}

/// Throws unless the viewer may read the incident or alert as themselves and it is in their
/// request's project (`assertSubjectReadableInTenant`).
pub(crate) async fn assert_subject_readable(
    service: &PgService,
    kind: SubjectKind,
    subject_id: Uuid,
    viewer: &Viewer,
) -> Result<(), CardError> {
    let table = find_table(kind.table())
        .ok_or_else(|| internal(format!("No table {} is known.", kind.table())))?;
    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(subject_id.to_string()));
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("projectId".to_string(), Value::Bool(true));
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            1,
            &viewer.props,
            false,
        )
        .await?;
    let Some(row) = found.rows.first() else {
        return Err(kind.not_found().into());
    };
    if row_uuid(row.get("projectId")) != Some(viewer.tenant) {
        return Err(CardError::NotAuthorized(
            NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// Whether the viewer may change the incident or alert, held to this record as an update of
/// it is held (`canViewerStartInvestigation`, `findOneUpdatableById`). False, never an error.
async fn may_change_subject(
    service: &PgService,
    kind: SubjectKind,
    subject_id: Uuid,
    viewer: &Viewer,
) -> bool {
    let Some(table) = find_table(kind.table()) else {
        return false;
    };
    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(subject_id.to_string()));
    let mut update_by = UpdateBy::new(query, PgRow::new(), viewer.props.clone());
    update_by.limit = 1;
    matches!(
        service
            .find_one_row_and_hold_update_to_it(table, &mut update_by, &Map::new())
            .await,
        Ok(reached) if reached.row.is_some()
    )
}

/// A body's id: its text, trimmed, or none.
fn body_text(body: &Map<String, Value>, key: &str) -> Option<String> {
    body.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToString::to_string)
}

/// The subject a body names (`subjectType`, `subjectId`), its id checked to be a UUID
/// (`ObjectID.validateUUID`).
pub(crate) fn subject_of_body(body: &Map<String, Value>) -> Result<(SubjectKind, Uuid), CardError> {
    let kind = SubjectKind::of_body(body)?;
    let id = body_text(body, "subjectId").ok_or_else(|| bad_data("subjectId is required."))?;
    let subject_id = Uuid::parse_str(&id)
        .ok()
        .filter(|_| is_uuid(&id))
        .ok_or_else(|| bad_data(invalid_id_message(&id)))?;
    Ok((kind, subject_id))
}

/// The run the card shows, as a body names it (`getDisplayedInvestigationRunId`):
/// `investigationRunId`, or its alias `aiRunId`.
pub(crate) fn displayed_run_id(body: &Map<String, Value>) -> Result<Uuid, CardError> {
    let ai_run_id = body_text(body, "aiRunId");
    let investigation_run_id = body_text(body, "investigationRunId");
    let selected = match (investigation_run_id, ai_run_id) {
        (None, None) => {
            return Err(bad_data("investigationRunId (or aiRunId) is required."));
        }
        (Some(investigation), Some(alias)) if investigation != alias => {
            return Err(bad_data(
                "aiRunId and investigationRunId must identify the same displayed investigation.",
            ));
        }
        (Some(id), _) | (None, Some(id)) => id,
    };
    if !is_uuid(&selected) {
        return Err(bad_data(invalid_id_message(&selected)));
    }
    Uuid::parse_str(&selected).map_err(|_| bad_data(invalid_id_message(&selected)))
}

/// One investigation run, as the card reads it.
#[derive(Debug, Clone)]
pub(crate) struct InvestigationRun {
    pub(crate) id: Uuid,
    pub(crate) status: String,
    pub(crate) started_at: Option<DateTime<Utc>>,
    pub(crate) completed_at: Option<DateTime<Utc>>,
    pub(crate) error_message: Option<String>,
    llm_call_count: Option<i32>,
    tool_call_count: Option<i32>,
    total_tokens: Option<i32>,
    created_at: DateTime<Utc>,
    retry_at: Option<DateTime<Utc>>,
    code_fix_recommendation: Option<String>,
    analysis_tldr: Option<String>,
    human_verdict: Option<String>,
    human_verdict_at: Option<DateTime<Utc>>,
    auto_grade: Option<String>,
    auto_grade_at: Option<DateTime<Utc>>,
}

impl InvestigationRun {
    /// The run as `BaseModel.toJSON` writes the columns the card reads, its TL;DR as given.
    fn to_json(&self, analysis_tldr: Option<&str>) -> Value {
        json!({
            "_id": self.id.to_string(),
            "status": self.status,
            "startedAt": self.started_at.map(json_date),
            "completedAt": self.completed_at.map(json_date),
            "errorMessage": self.error_message,
            "llmCallCount": self.llm_call_count,
            "toolCallCount": self.tool_call_count,
            "totalTokens": self.total_tokens,
            "createdAt": json_date(self.created_at),
            "retryAt": self.retry_at.map(json_date),
            "codeFixRecommendation": self.code_fix_recommendation,
            "analysisTldr": analysis_tldr,
            "humanVerdict": self.human_verdict,
            "humanVerdictAt": self.human_verdict_at.map(json_date),
            "autoGrade": self.auto_grade,
            "autoGradeAt": self.auto_grade_at.map(json_date),
        })
    }
}

/// The subject's latest investigation, by when it was created (`runQuery`, newest first).
pub(crate) async fn latest_run(
    pool: &PgPool,
    project_id: Uuid,
    kind: SubjectKind,
    subject_id: Uuid,
) -> Result<Option<InvestigationRun>, CardError> {
    let sql = format!(
        r#"SELECT "_id", "status", "startedAt", "completedAt", "errorMessage", "llmCallCount",
                  "toolCallCount", "totalTokens", "createdAt", "retryAt", "codeFixRecommendation",
                  "analysisTldr", "humanVerdict", "humanVerdictAt", "autoGrade", "autoGradeAt"
             FROM "AIRun"
            WHERE "projectId" = $1 AND {} = $2 AND "runType" = 'Investigation'
              AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC
            LIMIT 1"#,
        kind.run_column()
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(subject_id)
        .fetch_optional(pool)
        .await
        .map_err(read_failed("AIRun"))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let get = |name: &str| -> Result<Option<String>, CardError> {
        row.try_get::<Option<String>, _>(name)
            .map_err(|err| internal(format!("Failed reading AIRun.{name}: {err}")))
    };
    let get_date = |name: &str| -> Result<Option<DateTime<Utc>>, CardError> {
        row.try_get::<Option<DateTime<Utc>>, _>(name)
            .map_err(|err| internal(format!("Failed reading AIRun.{name}: {err}")))
    };
    let get_count = |name: &str| -> Result<Option<i32>, CardError> {
        row.try_get::<Option<i32>, _>(name)
            .map_err(|err| internal(format!("Failed reading AIRun.{name}: {err}")))
    };
    Ok(Some(InvestigationRun {
        id: row
            .try_get("_id")
            .map_err(|err| internal(format!("Failed reading AIRun._id: {err}")))?,
        status: get("status")?.unwrap_or_default(),
        started_at: get_date("startedAt")?,
        completed_at: get_date("completedAt")?,
        error_message: get("errorMessage")?,
        llm_call_count: get_count("llmCallCount")?,
        tool_call_count: get_count("toolCallCount")?,
        total_tokens: get_count("totalTokens")?,
        created_at: get_date("createdAt")?.unwrap_or_else(Utc::now),
        retry_at: get_date("retryAt")?,
        code_fix_recommendation: get("codeFixRecommendation")?,
        analysis_tldr: get("analysisTldr")?,
        human_verdict: get("humanVerdict")?,
        human_verdict_at: get_date("humanVerdictAt")?,
        auto_grade: get("autoGrade")?,
        auto_grade_at: get_date("autoGradeAt")?,
    }))
}

fn event_of_row(
    row: &sqlx::postgres::PgRow,
    with_evidence: bool,
) -> Result<InvestigationEvent, CardError> {
    let failed = |err: sqlx::Error| internal(format!("Failed reading AIRunEvent: {err}"));
    Ok(InvestigationEvent {
        id: row.try_get("_id").map_err(failed)?,
        sequence: row.try_get("sequence").map_err(failed)?,
        event_type: row.try_get("eventType").map_err(failed)?,
        tool_name: row.try_get("toolName").map_err(failed)?,
        result_summary: row.try_get("resultSummary").map_err(failed)?,
        created_at: row.try_get("createdAt").map_err(failed)?,
        citation_id: if with_evidence {
            row.try_get("citationId").map_err(failed)?
        } else {
            None
        },
        tool_arguments: if with_evidence {
            row.try_get("toolArguments").map_err(failed)?
        } else {
            None
        },
    })
}

/// The columns of an event the card reads; a citation's only for evidence.
fn event_columns(with_evidence: bool) -> &'static str {
    if with_evidence {
        r#""_id", "sequence", "eventType", "toolName", "resultSummary", "createdAt", "citationId", "toolArguments""#
    } else {
        r#""_id", "sequence", "eventType", "toolName", "resultSummary", "createdAt""#
    }
}

/// The run's latest `limit` events in order, and whether earlier ones were left out
/// (`findLatestEventsOfRun`).
async fn latest_events(
    pool: &PgPool,
    project_id: Uuid,
    run_id: Uuid,
    limit: usize,
    with_evidence: bool,
) -> Result<(Vec<InvestigationEvent>, bool), CardError> {
    let sql = format!(
        r#"SELECT {} FROM "AIRunEvent"
            WHERE "aiRunId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
            ORDER BY "sequence" DESC
            LIMIT $3"#,
        event_columns(with_evidence)
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(run_id)
        .bind(project_id)
        .bind(i64::try_from(limit + 1).unwrap_or(i64::MAX))
        .fetch_all(pool)
        .await
        .map_err(read_failed("AIRunEvent"))?;
    let has_earlier = rows.len() > limit;
    let mut events = rows
        .iter()
        .take(limit)
        .map(|row| event_of_row(row, with_evidence))
        .collect::<Result<Vec<_>, _>>()?;
    events.reverse();
    Ok((events, has_earlier))
}

/// The run's events after `after_sequence`, up to `limit`, and whether more came
/// (`findEventsOfRunAfterSequence`).
async fn events_after(
    pool: &PgPool,
    project_id: Uuid,
    run_id: Uuid,
    after_sequence: i64,
    with_evidence: bool,
) -> Result<(Vec<InvestigationEvent>, bool), CardError> {
    let sql = format!(
        r#"SELECT {} FROM "AIRunEvent"
            WHERE "aiRunId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
              AND "sequence" > $3
            ORDER BY "sequence" ASC
            LIMIT $4"#,
        event_columns(with_evidence)
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(run_id)
        .bind(project_id)
        .bind(after_sequence)
        .bind(i64::try_from(MAX_INVESTIGATION_EVENTS + 1).unwrap_or(i64::MAX))
        .fetch_all(pool)
        .await
        .map_err(read_failed("AIRunEvent"))?;
    let has_more = rows.len() > MAX_INVESTIGATION_EVENTS;
    let events = rows
        .iter()
        .take(MAX_INVESTIGATION_EVENTS)
        .map(|row| event_of_row(row, with_evidence))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((events, has_more))
}

/// The report the run posted to its incident or alert (`PostedRootCause.getForInvestigation`):
/// the `RootCause` feed item of the run, else one posted without a run since it completed that
/// carries the report's heading.
pub(crate) async fn posted_report(
    pool: &PgPool,
    kind: SubjectKind,
    subject_id: Uuid,
    run_id: Uuid,
    run_completed_at: Option<DateTime<Utc>>,
) -> Result<Option<String>, CardError> {
    posted_report_of(pool, kind, subject_id, run_id, run_completed_at)
        .await
        .map_err(read_failed(kind.feed_table()))
}

/// [`posted_report`], failing as a statement fails.
pub async fn posted_report_of(
    pool: &PgPool,
    kind: SubjectKind,
    subject_id: Uuid,
    run_id: Uuid,
    run_completed_at: Option<DateTime<Utc>>,
) -> Result<Option<String>, sqlx::Error> {
    let (table, type_column) = (kind.feed_table(), kind.feed_type_column());
    let sql = format!(
        r#"SELECT "feedInfoInMarkdown" FROM "{table}"
            WHERE {} = $1 AND "{type_column}" = 'RootCause' AND "aiRunId" = $2
              AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC
            LIMIT 1"#,
        kind.subject_column()
    );
    let exact: Option<Option<String>> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(subject_id)
        .bind(run_id)
        .fetch_optional(pool)
        .await?;
    if let Some(report) = exact
        .flatten()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
    {
        return Ok(Some(report));
    }
    let Some(completed_at) = run_completed_at else {
        return Ok(None);
    };
    let sql = format!(
        r#"SELECT "feedInfoInMarkdown" FROM "{table}"
            WHERE {} = $1 AND "{type_column}" = 'RootCause' AND "aiRunId" IS NULL
              AND "createdAt" >= $2 AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC
            LIMIT 1"#,
        kind.subject_column()
    );
    let legacy: Option<Option<String>> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(subject_id)
        .bind(completed_at)
        .fetch_optional(pool)
        .await?;
    Ok(legacy
        .flatten()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty() && text.contains(AI_ROOT_CAUSE_HEADING)))
}

/// The newest report posted to the incident or alert by any run (`PostedRootCause.getForIncident`
/// and `getForAlert`), what an instrumentation fix is made from.
pub(crate) async fn latest_posted_report(
    pool: &PgPool,
    kind: SubjectKind,
    subject_id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    let sql = format!(
        r#"SELECT "feedInfoInMarkdown" FROM "{}"
            WHERE {} = $1 AND "{}" = 'RootCause' AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC
            LIMIT 1"#,
        kind.feed_table(),
        kind.subject_column(),
        kind.feed_type_column()
    );
    let report: Option<Option<String>> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(subject_id)
        .fetch_optional(pool)
        .await?;
    Ok(report
        .flatten()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty()))
}

/// What the card already holds of a run, when it says (`parseHeldInvestigation`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct HeldInvestigation {
    run_id: String,
    run_status: String,
    last_event_sequence: Option<i64>,
    has_report: bool,
}

/// The longest run status a held run may name (`MAX_RUN_STATUS_LENGTH`).
const MAX_RUN_STATUS_LENGTH: usize = 100;

fn held_investigation(value: Option<&Value>) -> Option<HeldInvestigation> {
    let held = value?.as_object()?;
    let run_id = held.get("runId")?.as_str().filter(|id| is_uuid(id))?;
    let run_status = held.get("runStatus")?.as_str().filter(|status| {
        !status.is_empty() && status.encode_utf16().count() <= MAX_RUN_STATUS_LENGTH
    })?;
    let last_event_sequence = held.get("lastEventSequence").and_then(|value| {
        value.as_i64().filter(|n| *n >= 0).or_else(|| {
            value
                .as_f64()
                .filter(|n| n.fract() == 0.0 && *n >= 0.0 && *n <= 9_007_199_254_740_991.0)
                // A whole number below 2^53 is exact as an integer.
                .map(|n| n as i64)
        })
    });
    Some(HeldInvestigation {
        run_id: run_id.to_lowercase(),
        run_status: run_status.to_string(),
        last_event_sequence,
        has_report: held.get("hasReport") == Some(&Value::Bool(true)),
    })
}

/// `POST /ai-investigation/incident`.
pub async fn investigation_card_for_incident(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    investigation_card(&state, &headers, &body, SubjectKind::Incident).await
}

/// `POST /ai-investigation/alert`.
pub async fn investigation_card_for_alert(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    investigation_card(&state, &headers, &body, SubjectKind::Alert).await
}

async fn investigation_card(
    state: &AiState,
    headers: &HeaderMap,
    body: &Map<String, Value>,
    kind: SubjectKind,
) -> Result<Json<Value>, CardError> {
    let viewer = viewer(state, headers, body, TenantCheck::Scoped).await?;
    let key = format!("{}Id", kind.name());
    let id = body_text(body, &key).ok_or_else(|| bad_data(format!("{key} is required.")))?;
    let (pool, service) = database(state)?;
    let subject_id = Uuid::parse_str(&id)
        .ok()
        .filter(|_| is_uuid(&id))
        .ok_or(CardError::Refusal(kind.not_found()))?;
    assert_subject_readable(&service, kind, subject_id, &viewer).await?;

    if body.get("summaryOnly") == Some(&Value::Bool(true)) {
        return investigation_summary(&pool, body, kind, subject_id, viewer.tenant).await;
    }

    let subject = match kind {
        SubjectKind::Incident => RemediationSubject::Incident(subject_id),
        SubjectKind::Alert => RemediationSubject::Alert(subject_id),
    };
    let cluster_access =
        cluster_access_for_panel(&pool, &service, viewer.tenant, subject, &viewer.props).await;

    let Some(run) = latest_run(&pool, viewer.tenant, kind, subject_id).await? else {
        let waiting = waiting_investigation(&pool, &service, kind, subject_id, &viewer).await?;
        let reason = if waiting.is_some() {
            Value::Null
        } else {
            not_investigated_reason(state, &pool, kind, subject_id, viewer.tenant).await
        };
        return Ok(Json(json!({
            "run": null,
            "notInvestigatedReason": reason,
            "waitingInvestigation": waiting,
            "mayTryAgain": false,
            "events": [],
            "hasEarlierEvents": false,
            "analysisMarkdown": null,
            "analysisTldr": null,
            "isAnalysisPending": false,
            "evidence": [],
            "references": [],
            "clusterAccess": cluster_access,
        })));
    };

    let held = held_investigation(body.get("held"));
    let holds_this_run = held
        .as_ref()
        .is_some_and(|held| held.run_id == run.id.to_string() && held.run_status == run.status);
    let holds_report = holds_this_run
        && held.as_ref().is_some_and(|held| held.has_report)
        && run.status == "Completed";
    let with_evidence = run.status == "Completed" && !holds_report;

    let held_last_sequence = if holds_this_run {
        held.as_ref().and_then(|held| held.last_event_sequence)
    } else {
        None
    };
    let mut events_after_sequence: Option<i64> = None;
    let mut events: Vec<InvestigationEvent> = Vec::new();
    let mut has_earlier_events = false;
    if let Some(after) = held_last_sequence {
        if run.status != "Completed" || holds_report {
            let (since, has_more) =
                events_after(&pool, viewer.tenant, run.id, after, with_evidence).await?;
            if !has_more {
                events_after_sequence = Some(after);
                events = since;
            }
        }
    }
    if events_after_sequence.is_none() {
        let (latest, has_earlier) = latest_events(
            &pool,
            viewer.tenant,
            run.id,
            MAX_INVESTIGATION_EVENTS,
            with_evidence,
        )
        .await?;
        events = latest;
        has_earlier_events = has_earlier;
    }

    let may_try_again = did_not_finish(&run.status)
        && may_change_subject(&service, kind, subject_id, &viewer).await;

    let analysis_markdown =
        if run.status == "Completed" && run.completed_at.is_some() && !holds_report {
            posted_report(&pool, kind, subject_id, run.id, run.completed_at).await?
        } else {
            None
        };
    let is_pending = !holds_report
        && is_analysis_pending(
            &run.status,
            run.completed_at,
            &events,
            analysis_markdown.is_some(),
            Utc::now(),
        );
    let analysis_tldr = if analysis_markdown.is_some() || holds_report {
        run.analysis_tldr
            .as_deref()
            .map(str::trim)
            .filter(|tldr| !tldr.is_empty())
            .map(ToString::to_string)
    } else {
        None
    };
    let evidence = analysis_markdown
        .as_deref()
        .map(|markdown| build_investigation_evidence(&events, markdown))
        .unwrap_or_default();

    let references = match analysis_markdown.as_deref() {
        Some(markdown) => {
            resolve_references(&service, viewer.tenant, kind, markdown, &viewer.props).await
        }
        None => Vec::new(),
    };

    let mut answer = Map::new();
    answer.insert("run".to_string(), run.to_json(analysis_tldr.as_deref()));
    answer.insert("notInvestigatedReason".to_string(), Value::Null);
    answer.insert("waitingInvestigation".to_string(), Value::Null);
    answer.insert("mayTryAgain".to_string(), Value::Bool(may_try_again));
    answer.insert(
        "events".to_string(),
        Value::Array(
            events
                .iter()
                .map(InvestigationEvent::to_client_json)
                .collect(),
        ),
    );
    match events_after_sequence {
        Some(after) => {
            answer.insert("eventsAfterSequence".to_string(), Value::from(after));
        }
        None => {
            answer.insert(
                "hasEarlierEvents".to_string(),
                Value::Bool(has_earlier_events),
            );
        }
    }
    answer.insert(
        "analysisTldr".to_string(),
        analysis_tldr.map_or(Value::Null, Value::String),
    );
    answer.insert("isAnalysisPending".to_string(), Value::Bool(is_pending));
    if holds_report {
        answer.insert("isReportUnchanged".to_string(), Value::Bool(true));
    } else {
        answer.insert(
            "analysisMarkdown".to_string(),
            analysis_markdown.map_or(Value::Null, Value::String),
        );
        answer.insert("evidence".to_string(), Value::Array(evidence));
        answer.insert("references".to_string(), Value::Array(references));
    }
    answer.insert("clusterAccess".to_string(), Value::Array(cluster_access));
    Ok(Json(Value::Object(answer)))
}

/// What the page's header shows of the subject's investigation (`sendInvestigationSummary`).
async fn investigation_summary(
    pool: &PgPool,
    body: &Map<String, Value>,
    kind: SubjectKind,
    subject_id: Uuid,
    project_id: Uuid,
) -> Result<Json<Value>, CardError> {
    let Some(run) = latest_run(pool, project_id, kind, subject_id).await? else {
        return Ok(Json(json!({
            "isSummary": true,
            "run": null,
            "hasReport": false,
            "isAnalysisPending": false,
            "analysisTldr": null,
            "reportSummary": null,
        })));
    };
    let held = held_investigation(body.get("held"));
    let holds_report = held.as_ref().is_some_and(|held| {
        held.has_report
            && run.status == "Completed"
            && held.run_id == run.id.to_string()
            && held.run_status == run.status
    });
    let analysis_markdown =
        if run.status == "Completed" && run.completed_at.is_some() && !holds_report {
            posted_report(pool, kind, subject_id, run.id, run.completed_at)
                .await?
                .unwrap_or_default()
        } else {
            String::new()
        };
    let has_report = holds_report || !analysis_markdown.is_empty();
    let mut is_pending = false;
    if !has_report && is_analysis_pending(&run.status, run.completed_at, &[], false, Utc::now()) {
        let (events, _) =
            latest_events(pool, project_id, run.id, MAX_INVESTIGATION_EVENTS, false).await?;
        is_pending = is_analysis_pending(&run.status, run.completed_at, &events, false, Utc::now());
    }
    let analysis_tldr = if has_report {
        run.analysis_tldr
            .as_deref()
            .map(str::trim)
            .filter(|tldr| !tldr.is_empty())
            .map(ToString::to_string)
    } else {
        None
    };
    let mut answer = Map::new();
    answer.insert("isSummary".to_string(), Value::Bool(true));
    answer.insert(
        "run".to_string(),
        json!({
            "_id": run.id.to_string(),
            "status": if run.status.is_empty() { Value::Null } else { Value::String(run.status.clone()) },
            "humanVerdict": run.human_verdict.clone().filter(|verdict| !verdict.is_empty()),
        }),
    );
    answer.insert("hasReport".to_string(), Value::Bool(has_report));
    answer.insert("isAnalysisPending".to_string(), Value::Bool(is_pending));
    answer.insert(
        "analysisTldr".to_string(),
        analysis_tldr.map_or(Value::Null, Value::String),
    );
    if holds_report {
        answer.insert("isReportUnchanged".to_string(), Value::Bool(true));
    } else {
        // A report without a TL;DR shows its own Summary.
        let summary = match answer.get("analysisTldr") {
            Some(Value::Null) => summary_section(&analysis_markdown),
            _ => None,
        };
        answer.insert("reportSummary".to_string(), json!(summary));
    }
    Ok(Json(Value::Object(answer)))
}

/// Whether an investigation rule makes OneUptime AI wait before it investigates the subject,
/// until when, and whether the viewer may start it now (`getWaitingInvestigationForPanel`).
async fn waiting_investigation(
    pool: &PgPool,
    service: &PgService,
    kind: SubjectKind,
    subject_id: Uuid,
    viewer: &Viewer,
) -> Result<Option<Value>, CardError> {
    let Some(wait) = investigation_wait(pool, kind, viewer.tenant, subject_id)
        .await
        .map_err(read_failed(kind.table()))?
    else {
        return Ok(None);
    };
    Ok(Some(json!({
        "waitUntil": iso_date(wait.wait_until),
        "waitMinutes": wait.wait_minutes,
        "canStartNow": may_change_subject(service, kind, subject_id, viewer).await,
    })))
}

/// The wait an investigation rule makes OneUptime AI keep before it investigates an incident or
/// an alert (`WaitingInvestigation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvestigationWait {
    /// When it ends: OneUptime AI investigates the record then, if it is still open.
    pub wait_until: DateTime<Utc>,
    /// How long it is from when the record was created, in whole minutes: at least one, as a
    /// wait of less than half a minute is still one (`getInvestigationWaitMinutes(…) || 1`).
    pub wait_minutes: i64,
}

/// The wait of the incident or alert `subject_id` of `project_id`, while it waits
/// (`InvestigationRuleWait.getWaiting`); none for a record that does not wait, or is not the
/// project's.
pub async fn investigation_wait(
    pool: &PgPool,
    kind: SubjectKind,
    project_id: Uuid,
    subject_id: Uuid,
) -> Result<Option<InvestigationWait>, sqlx::Error> {
    let sql = format!(
        r#"SELECT "createdAt", "aiInvestigationWaitUntil" FROM "{}"
            WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        kind.table()
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(subject_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let created_at: Option<DateTime<Utc>> = row.try_get("createdAt").ok();
    let wait_until: Option<DateTime<Utc>> = row.try_get("aiInvestigationWaitUntil").ok().flatten();
    Ok(created_at
        .zip(wait_until)
        .map(|(created_at, wait_until)| InvestigationWait {
            wait_until,
            wait_minutes: match investigation_wait_minutes(created_at, wait_until) {
                0 => 1,
                minutes => minutes,
            },
        }))
}

/// Why the subject has no investigation (`InvestigationEligibility.getNotStartedReason`): the
/// decision recorded on it, else what the project's settings say now - AI off, its automatic
/// investigation off, no LLM provider. The checks of the rules, the severity floor, the
/// cooldown and the token limits are not made again here, so without a recorded decision the
/// card says they could not be (#14462).
async fn not_investigated_reason(
    state: &AiState,
    pool: &PgPool,
    kind: SubjectKind,
    subject_id: Uuid,
    project_id: Uuid,
) -> Value {
    let now = Utc::now();
    let sql = format!(
        r#"SELECT "aiInvestigationDecision" FROM "{}"
            WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        kind.table()
    );
    let decision: Result<Option<Option<Value>>, sqlx::Error> =
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(subject_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await;
    let decision = match decision {
        Ok(decision) => decision.flatten(),
        Err(err) => {
            tracing::error!("AI: could not explain missing investigation: {err}");
            return unknown_not_started_reason(kind.name(), now);
        }
    };
    if let Some(reason) = decision
        .as_ref()
        .filter(|decision| !decision.is_null())
        .and_then(|decision| recorded_decision_for_card(decision, kind.name()))
    {
        return reason;
    }
    match starter(state, pool)
        .current_reason(project_id, kind.rule_entity(), subject_id)
        .await
    {
        Ok(reason) => reason,
        Err(err) => {
            tracing::error!("AI: could not explain missing investigation: {err}");
            unknown_not_started_reason(kind.name(), now)
        }
    }
}

/// The checks an automatic investigation starts with, asked now.
fn starter<'s>(state: &'s AiState, pool: &'s PgPool) -> InvestigationStarter<'s> {
    InvestigationStarter {
        pool,
        project_llm: state.project_llm.as_deref(),
        server_products: None,
    }
}

/// `POST /ai-investigation/verdict`: a responder's Confirmed or Rejected on the completed
/// investigation the card shows, stored on the run (`applyHumanVerdictToInvestigation`).
pub async fn investigation_verdict(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    refuse_while_product_off(&state, &body, false).await?;
    let props = authenticate_user(&state, &headers, Some(&body))
        .await?
        .ok_or_else(|| {
            CardError::Ai(AiError::Unauthorized(
                USER_SESSION_REQUIRED_MESSAGE.to_string(),
            ))
        })?;
    if props.is_read_only_credential {
        return Err(CardError::Ai(AiError::Forbidden(
            READ_ONLY_CREDENTIAL_MESSAGE.to_string(),
        )));
    }
    let user_id = props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
        .ok_or_else(|| CardError::NotAuthorized(USER_SESSION_REQUIRED_MESSAGE.to_string()))?;
    let kind = SubjectKind::of_body(&body)?;
    let subject_text = body
        .get("subjectId")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| bad_data("subjectId is required."))?;
    let run_id = displayed_run_id(&body)?;
    let verdict = match body.get("verdict").and_then(Value::as_str) {
        Some(verdict @ ("Confirmed" | "Rejected")) => verdict,
        _ => return Err(bad_data(r#"verdict must be "Confirmed" or "Rejected"."#)),
    };
    let not_found = || bad_data(kind.not_found().message);
    let (pool, service) = database(&state)?;
    let subject_id = Uuid::parse_str(subject_text.trim()).map_err(|_| not_found())?;

    // Read as the person asking, in whichever of their projects it is.
    let table = find_table(kind.table())
        .ok_or_else(|| internal(format!("No table {} is known.", kind.table())))?;
    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(subject_id.to_string()));
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("projectId".to_string(), Value::Bool(true));
    let found = service
        .find_by(table, query, Some(&select), None, 0, 1, &props, false)
        .await?;
    let project_id = found
        .rows
        .first()
        .and_then(|row| row_uuid(row.get("projectId")))
        .ok_or_else(not_found)?;

    let now = Utc::now();
    let sql = format!(
        r#"UPDATE "AIRun"
              SET "humanVerdict" = $1, "humanVerdictAt" = $2, "humanVerdictByUserId" = $3,
                  "updatedAt" = $2, "version" = "version" + 1
            WHERE "_id" = $4 AND "projectId" = $5 AND {} = $6
              AND "runType" = 'Investigation' AND "status" = 'Completed'
              AND "deletedAt" IS NULL
        RETURNING "_id""#,
        kind.run_column()
    );
    let updated: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(verdict)
        .bind(now)
        .bind(user_id)
        .bind(run_id)
        .bind(project_id)
        .bind(subject_id)
        .fetch_optional(&pool)
        .await
        .map_err(read_failed("AIRun"))?;
    let run_id = updated.ok_or_else(|| bad_data(VERDICT_RUN_NOT_FOUND_MESSAGE))?;
    Ok(Json(
        json!({ "runId": run_id.to_string(), "verdict": verdict }),
    ))
}

/// Whether the viewer may read all of what the tool can return: OneUptime itself, a server
/// admin, and whoever reads every record of everything the tool reads project-wide without
/// record-privacy or label restrictions. Anyone else runs through [`crate::evidence_for_viewer`].
fn may_read_all_of(_state: &AiState, props: &InteractionProps, tool_name: &str) -> bool {
    if crate::incidents_tool_reads::is_incidents_tool_read(tool_name)
        || crate::code_reads::is_code_read_tool(tool_name)
    {
        // Setup Health, who_is_told, and connected code reads run as the viewer themselves (even a
        // ProjectOwner does not read as OneUptime root), so route them through `run_for_viewer`
        // with `viewer.props`.
        return false;
    }
    if tool_name == "query_resource_telemetry" && !(props.is_root || props.is_master_admin) {
        // Parent infrastructure resource access is checked as the viewer in `run_for_viewer`.
        return false;
    }
    props.is_root || props.is_master_admin || reads_all_of_tool(props, tool_name)
}

/// `POST /ai-investigation/evidence`: the query behind one of the report's citations, run
/// again with the project's read-only tools, pinned to when it was investigated, and held to
/// what the viewer may read (`rerunInvestigationEvidence`, which ran it under their props).
/// Someone who reads all it reads is shown all of it; anyone else what of it they may read
/// ([`crate::evidence_for_viewer`]).
pub async fn investigation_evidence(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    let viewer = viewer(&state, &headers, &body, TenantCheck::Member).await?;
    let kind = SubjectKind::of_body(&body)?;
    let subject_text =
        body_text(&body, "subjectId").ok_or_else(|| bad_data("subjectId is required."))?;
    if !is_uuid(&subject_text) {
        return Err(bad_data("subjectId must be a valid ID."));
    }
    let subject_id =
        Uuid::parse_str(&subject_text).map_err(|_| bad_data("subjectId must be a valid ID."))?;
    let run_id = displayed_run_id(&body)?;
    let citation_id = body
        .get("citationId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    if crate::investigation_report::citation_number(&citation_id).is_none() {
        return Err(bad_data(
            r#"citationId must be a citation marker such as "C1"."#,
        ));
    }
    let (pool, service) = database(&state)?;
    assert_subject_readable(&service, kind, subject_id, &viewer).await?;

    let sql = format!(
        r#"SELECT "_id" FROM "AIRun"
            WHERE "_id" = $1 AND "projectId" = $2 AND "runType" = 'Investigation'
              AND {} = $3 AND "deletedAt" IS NULL"#,
        kind.run_column()
    );
    let run: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(run_id)
        .bind(viewer.tenant)
        .bind(subject_id)
        .fetch_optional(&pool)
        .await
        .map_err(read_failed("AIRun"))?;
    if run.is_none() {
        return Err(bad_data(format!(
            "This investigation was not found for this {}.",
            kind.name()
        )));
    }

    // The events the evidence is read from: the run's first, in order (`MAX_EVIDENCE_EVENTS`).
    let rows = sqlx::query(
        r#"SELECT "_id", "sequence", "eventType", "toolName", "resultSummary", "createdAt",
                  "citationId", "toolArguments"
             FROM "AIRunEvent"
            WHERE "aiRunId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
            ORDER BY "sequence" ASC
            LIMIT $3"#,
    )
    .bind(run_id)
    .bind(viewer.tenant)
    .bind(i64::try_from(MAX_INVESTIGATION_EVENTS).unwrap_or(i64::MAX))
    .fetch_all(&pool)
    .await
    .map_err(read_failed("AIRunEvent"))?;
    let events = rows
        .iter()
        .map(|row| event_of_row(row, true))
        .collect::<Result<Vec<_>, _>>()?;

    let tool_call = collect_investigation_tool_calls(&events, None)
        .into_iter()
        .find(|record| record.citation_id == citation_id)
        .ok_or_else(|| bad_data("This evidence is no longer available."))?;
    if !is_rerunnable_evidence_tool(&tool_call.tool_name) {
        return Err(bad_data("This evidence can't be re-run."));
    }
    // Pinned to when it was investigated (`pinEvidenceArgumentsToInvestigationTime`).
    let (args, is_pinned) = pin_evidence_arguments_to_investigation_time(
        &tool_call.tool_name,
        &tool_call.raw_arguments,
        tool_call.started_at.or(tool_call.executed_at),
    );

    let outcome = if may_read_all_of(&state, &viewer.props, &tool_call.tool_name) {
        let executor =
            ProjectScopedToolExecutor::new(pool.clone(), state.clickhouse_client.clone())
                .with_code_commits(state.code_commits.clone());
        // The company AI tools' chats, for whoever may read them.
        let executor =
            if crate::telemetry_read_scope::reads_company_ai_chats(&viewer.props, viewer.tenant) {
                executor.reading_company_ai_chats()
            } else {
                executor
            };
        executor
            .execute_observability_tool(&viewer.tenant.to_string(), &tool_call.tool_name, &args)
            .await
    } else {
        crate::evidence_for_viewer::run_for_viewer(
            &state,
            &service,
            &pool,
            &viewer.props,
            viewer.tenant,
            &tool_call.tool_name,
            &args,
        )
        .await
    };
    let outcome = match outcome {
        Ok(outcome) if outcome.success => outcome,
        Ok(outcome) => {
            return Err(bad_data(
                outcome
                    .error_message
                    .filter(|message| !message.is_empty())
                    .unwrap_or_else(|| "This evidence could not be loaded.".to_string()),
            ));
        }
        Err(message) if !message.is_empty() => return Err(bad_data(message)),
        Err(_) => return Err(bad_data("This evidence could not be loaded.")),
    };

    // Credentials in what a tool read are held back, as they were from the model.
    let mut text = ToolResultSerializer::redact_and_omit_embedded_data(
        &outcome.text,
        RedactionOptions::default(),
    )
    .text;
    let mut is_truncated = false;
    if text.encode_utf16().count() > MAX_EVIDENCE_TEXT_LENGTH {
        let units: Vec<u16> = text.encode_utf16().take(MAX_EVIDENCE_TEXT_LENGTH).collect();
        text = String::from_utf16_lossy(&units);
        is_truncated = true;
    }
    let mut answer = Map::new();
    answer.insert("citationId".to_string(), Value::String(citation_id));
    answer.insert(
        "toolName".to_string(),
        Value::String(tool_call.tool_name.clone()),
    );
    answer.insert("label".to_string(), Value::String(tool_call.label.clone()));
    answer.insert(
        "rowCount".to_string(),
        Value::from(u64::try_from(outcome.row_count.unwrap_or(0)).unwrap_or(u64::MAX)),
    );
    answer.insert("isTruncated".to_string(), Value::Bool(is_truncated));
    answer.insert(
        "executedAt".to_string(),
        Value::String(iso_date(Utc::now())),
    );
    answer.insert(
        "isPinnedToInvestigationTime".to_string(),
        Value::Bool(is_pinned),
    );
    answer.insert("text".to_string(), Value::String(text));
    if let Some(executed_at) = tool_call.executed_at {
        answer.insert(
            "investigatedAt".to_string(),
            Value::String(iso_date(executed_at)),
        );
    }
    Ok(Json(Value::Object(answer)))
}

/// The subject of Investigate now and Try again, once the viewer may read it and change it
/// (`readSubjectViewerMayInvestigate`).
async fn subject_viewer_may_investigate(
    state: &AiState,
    headers: &HeaderMap,
    body: &Map<String, Value>,
    action: StartAction,
) -> Result<(Viewer, SubjectKind, Uuid, PgPool), CardError> {
    let viewer = viewer(state, headers, body, TenantCheck::ScopedMember).await?;
    let (kind, subject_id) = subject_of_body(body)?;
    let (pool, service) = database(state)?;
    assert_subject_readable(&service, kind, subject_id, &viewer).await?;
    if !may_change_subject(&service, kind, subject_id, &viewer).await {
        return Err(CardError::NotAuthorized(
            kind.not_allowed(action).to_string(),
        ));
    }
    Ok((viewer, kind, subject_id, pool))
}

/// The refusal of what stops OneUptime AI (`INVESTIGATION_NOT_STARTED_REFUSALS`). Automatic
/// investigation being off does not: this is someone asking.
fn disabled_refusal(code: &str) -> Option<AiRunRefusal> {
    match code {
        "ai_disabled" => Some(AI_OFF),
        PROVIDER_MISSING => Some(NO_PROVIDER_TO_INVESTIGATE),
        INSUFFICIENT_AI_BALANCE => Some(AI_CREDITS_USED_UP),
        PROJECT_DAILY_LIMIT_REACHED => Some(DAILY_LIMIT_REACHED),
        _ => None,
    }
}

/// The refusal of a record's own daily token limit (`getRecordAiTokenLimitRefusal`): a limit
/// of 0 pauses the work until it is raised, and waiting for midnight does not lift it.
fn token_limit_refusal(kind: SubjectKind, budget: Option<&AutonomousBudgetStatus>) -> AiRunRefusal {
    let is_paused = budget
        .and_then(|budget| budget.limit_in_tokens)
        .is_some_and(|limit| limit <= 0);
    match (kind, is_paused) {
        (SubjectKind::Incident, true) => INCIDENT_TOKEN_LIMIT_PAUSED,
        (SubjectKind::Incident, false) => INCIDENT_TOKEN_LIMIT_USED_UP,
        (SubjectKind::Alert, true) => ALERT_TOKEN_LIMIT_PAUSED,
        (SubjectKind::Alert, false) => ALERT_TOKEN_LIMIT_USED_UP,
    }
}

/// Refuses what would not run now: what stops OneUptime AI for the project, then the record's
/// own daily token limit. `otherwise` is said for a limit that could not be read.
async fn refuse_what_would_not_run(
    state: &AiState,
    pool: &PgPool,
    project_id: Uuid,
    kind: SubjectKind,
    subject_id: Uuid,
    otherwise: AiRunRefusal,
) -> Result<(), CardError> {
    let starter = starter(state, pool);
    match starter
        .disabled_code(project_id, kind.rule_entity(), subject_id)
        .await
    {
        Ok(Some(code)) => {
            if let Some(refusal) = disabled_refusal(code) {
                return Err(refusal.into());
            }
        }
        Ok(None) => {}
        Err(err) => tracing::error!("AI: could not read what stops OneUptime AI: {err}"),
    }
    match starter
        .cost_gate(project_id, kind.rule_entity(), subject_id)
        .await
    {
        None => Ok(()),
        Some(skip) if skip.code == DAILY_BUDGET_EXHAUSTED => {
            Err(token_limit_refusal(kind, skip.budget.as_ref()).into())
        }
        Some(skip) => Err(disabled_refusal(skip.code).unwrap_or(otherwise).into()),
    }
}

/// `POST /ai-investigation/try-again`: the subject's investigation queued again after its last
/// one did not finish (`InvestigationTryAgain.tryAgain`). Answers `{ runId }`.
pub async fn investigation_try_again(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    refuse_while_product_off(&state, &body, false).await?;
    let (viewer, kind, subject_id, pool) =
        subject_viewer_may_investigate(&state, &headers, &body, StartAction::TryAgain).await?;
    let latest = latest_run(&pool, viewer.tenant, kind, subject_id)
        .await?
        .ok_or(CardError::Refusal(kind.has_no_investigation()))?;
    if !TERMINAL_RUN_STATUSES.contains(&latest.status.as_str()) {
        return Err(kind.investigation_running().into());
    }
    if !did_not_finish(&latest.status) {
        return Err(INVESTIGATION_FINISHED.into());
    }
    let llm_provider_id =
        picked_llm_provider_id(&pool, viewer.tenant, kind.rule_entity(), subject_id).await;
    refuse_what_would_not_run(
        &state,
        &pool,
        viewer.tenant,
        kind,
        subject_id,
        INVESTIGATION_NOT_QUEUED,
    )
    .await?;
    let queued = enqueue_investigation(
        &pool,
        InvestigationToQueue {
            project_id: viewer.tenant,
            entity: kind.rule_entity(),
            subject_id,
            llm_provider_id,
            monitor_id: None,
            rule_wait_minutes: None,
            admission: Admission::NoLiveRun,
        },
    )
    .await;
    match queued {
        Ok(Some(run_id)) => {
            tracing::info!(
                "AI: the investigation of {} {subject_id} was tried again as run {run_id}.",
                kind.name()
            );
            Ok(Json(json!({ "runId": run_id.to_string() })))
        }
        Ok(None) => Err(kind.investigation_running().into()),
        Err(err) => {
            tracing::error!("AI: failed to enqueue investigation run: {err}");
            Err(INVESTIGATION_NOT_QUEUED.into())
        }
    }
}

/// `POST /ai-investigation/investigate-now`: the investigation an investigation rule makes
/// wait, queued at once (`InvestigationRuleWait.startNow`). Answers `{ runId }`.
pub async fn investigation_investigate_now(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    refuse_while_product_off(&state, &body, false).await?;
    let (viewer, kind, subject_id, pool) =
        subject_viewer_may_investigate(&state, &headers, &body, StartAction::InvestigateNow)
            .await?;
    let waiting = investigation_wait(&pool, kind, viewer.tenant, subject_id)
        .await
        .ok()
        .flatten();
    let Some(wait) = waiting else {
        return Err(
            if has_investigation_run(&pool, viewer.tenant, kind.rule_entity(), subject_id)
                .await
                .map_err(read_failed("AIRun"))?
            {
                ALREADY_INVESTIGATED
            } else {
                NOT_WAITING
            }
            .into(),
        );
    };
    let llm_provider_id =
        picked_llm_provider_id(&pool, viewer.tenant, kind.rule_entity(), subject_id).await;
    refuse_what_would_not_run(
        &state,
        &pool,
        viewer.tenant,
        kind,
        subject_id,
        INVESTIGATION_NOT_STARTED,
    )
    .await?;
    let queued = enqueue_investigation(
        &pool,
        InvestigationToQueue {
            project_id: viewer.tenant,
            entity: kind.rule_entity(),
            subject_id,
            llm_provider_id,
            monitor_id: first_monitor_id(&pool, viewer.tenant, kind.rule_entity(), subject_id)
                .await,
            rule_wait_minutes: Some(wait.wait_minutes),
            admission: Admission::NoRunAtAll,
        },
    )
    .await;
    let run_id = match queued {
        Ok(Some(run_id)) => run_id,
        Ok(None) => return Err(ALREADY_INVESTIGATED.into()),
        Err(err) => {
            tracing::error!(
                "AI: could not start the waiting investigation of {} {subject_id} now: {err}",
                kind.name()
            );
            return Err(INVESTIGATION_NOT_STARTED.into());
        }
    };
    // No longer waiting, while it still waits until the time read.
    set_wait(
        &pool,
        viewer.tenant,
        kind.rule_entity(),
        subject_id,
        Some(wait.wait_until),
        None,
    )
    .await;
    Ok(Json(json!({ "runId": run_id.to_string() })))
}

/// `POST /ai-investigation/conversation`: the questions asked under the subject's
/// investigation and their answers (`InvestigationThreadService.getView`), and who reads them.
pub async fn investigation_conversation(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    let viewer = viewer(&state, &headers, &body, TenantCheck::ScopedMember).await?;
    let (kind, subject_id) = subject_of_body(&body)?;
    let (pool, service) = database(&state)?;
    assert_subject_readable(&service, kind, subject_id, &viewer).await?;
    let mut view = thread_view(&pool, viewer.tenant, kind, subject_id, viewer.user_id).await?;
    if let Value::Object(map) = &mut view {
        map.insert(
            "viewerUserId".to_string(),
            Value::String(viewer.user_id.to_string()),
        );
    }
    Ok(Json(view))
}

/// The subject's thread as the box renders it (`getView`).
async fn thread_view(
    pool: &PgPool,
    project_id: Uuid,
    kind: SubjectKind,
    subject_id: Uuid,
    viewer_user_id: Uuid,
) -> Result<Value, CardError> {
    // The oldest thread, should two ever have been made.
    let sql = format!(
        r#"SELECT "_id" FROM "AIConversation"
            WHERE "projectId" = $1 AND {} = $2 AND "deletedAt" IS NULL
            ORDER BY "createdAt" ASC LIMIT 1"#,
        kind.subject_column()
    );
    let conversation: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(subject_id)
        .fetch_optional(pool)
        .await
        .map_err(read_failed("AIConversation"))?;
    let Some(conversation_id) = conversation else {
        return Ok(json!({
            "conversationId": null,
            "messages": [],
            "activeRun": null,
            "isBusy": false,
        }));
    };
    let mut rows = sqlx::query(
        r#"SELECT m."_id", m."role", m."contentInMarkdown", m."status", m."citations",
                  m."widgets", m."toolActions", m."errorMessage", m."aiRunId", m."createdAt",
                  m."userId", u."name" AS "userName", u."email" AS "userEmail"
             FROM "AIConversationMessage" m
             LEFT JOIN "User" u ON u."_id" = m."userId"
            WHERE m."conversationId" = $1 AND m."projectId" = $2 AND m."deletedAt" IS NULL
            ORDER BY m."createdAt" DESC
            LIMIT $3"#,
    )
    .bind(conversation_id)
    .bind(project_id)
    .bind(MAX_THREAD_VIEW_MESSAGES)
    .fetch_all(pool)
    .await
    .map_err(read_failed("AIConversationMessage"))?;
    rows.reverse();

    let failed =
        |err: sqlx::Error| internal(format!("Failed reading AIConversationMessage: {err}"));
    let mut messages: Vec<Value> = Vec::with_capacity(rows.len());
    let mut active: Option<(Uuid, Uuid)> = None;
    for row in &rows {
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        let role: Option<String> = row.try_get("role").map_err(failed)?;
        let status: Option<String> = row.try_get("status").map_err(failed)?;
        let ai_run_id: Option<Uuid> = row.try_get("aiRunId").map_err(failed)?;
        let user_id: Option<Uuid> = row.try_get("userId").map_err(failed)?;
        let created_at: Option<DateTime<Utc>> = row.try_get("createdAt").map_err(failed)?;
        let name: Option<String> = row.try_get("userName").ok().flatten();
        let email: Option<String> = row.try_get("userEmail").ok().flatten();
        let author_name = name
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .or_else(|| {
                email
                    .map(|email| email.trim().to_string())
                    .filter(|email| !email.is_empty())
            })
            .unwrap_or_else(|| "A responder".to_string());
        let is_viewers_own = user_id == Some(viewer_user_id);
        let list = |name: &str| -> Value {
            row.try_get::<Option<Value>, _>(name)
                .ok()
                .flatten()
                .filter(|value| !value.is_null())
                .unwrap_or_else(|| json!([]))
        };
        if role.as_deref() == Some("Assistant")
            && matches!(
                status.as_deref(),
                Some("InProgress" | "WaitingForApproval" | "Pending")
            )
        {
            active = Some((id, ai_run_id.unwrap_or_else(Uuid::nil)));
        }
        let content: Option<String> = row.try_get("contentInMarkdown").map_err(failed)?;
        let error_message: Option<String> = row.try_get("errorMessage").map_err(failed)?;
        messages.push(json!({
            "_id": id.to_string(),
            "role": role,
            "contentInMarkdown": content.unwrap_or_default(),
            "status": status,
            "citations": list("citations"),
            "widgets": if is_viewers_own { list("widgets") } else { json!([]) },
            "toolActions": list("toolActions"),
            "errorMessage": error_message.filter(|message| !message.is_empty()),
            "aiRunId": ai_run_id.map(|id| id.to_string()),
            "createdAt": created_at.map(iso_date),
            "author": {
                "userId": user_id.map(|id| id.to_string()),
                "name": author_name,
            },
        }));
    }

    let mut active_run = Value::Null;
    if let Some((message_id, run_id)) = active.filter(|(_, run_id)| !run_id.is_nil()) {
        let run = sqlx::query(
            r#"SELECT "status", "startedAt" FROM "AIRun"
                WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(read_failed("AIRun"))?;
        let status: Option<String> = run.as_ref().and_then(|row| row.try_get("status").ok());
        let started_at: Option<DateTime<Utc>> = run
            .as_ref()
            .and_then(|row| row.try_get::<Option<DateTime<Utc>>, _>("startedAt").ok())
            .flatten();
        let rows = sqlx::query(
            r#"SELECT "_id", "sequence", "eventType", "toolName", "resultSummary", "createdAt"
                 FROM "AIRunEvent"
                WHERE "aiRunId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                ORDER BY "sequence" ASC
                LIMIT $3"#,
        )
        .bind(run_id)
        .bind(project_id)
        .bind(MAX_THREAD_VIEW_EVENTS)
        .fetch_all(pool)
        .await
        .map_err(read_failed("AIRunEvent"))?;
        let events = rows
            .iter()
            .map(|row| event_of_row(row, false).map(|event| event.to_json()))
            .collect::<Result<Vec<_>, _>>()?;
        active_run = json!({
            "aiRunId": run_id.to_string(),
            "assistantMessageId": message_id.to_string(),
            "status": status,
            "startedAt": started_at.map(iso_date),
            "events": events,
        });
    }
    Ok(json!({
        "conversationId": conversation_id.to_string(),
        "messages": messages,
        "activeRun": active_run,
        "isBusy": active.is_some(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_run_is_read_as_node_reads_it() {
        let id = Uuid::new_v4().to_string().to_uppercase();
        let held = held_investigation(Some(&json!({
            "runId": id,
            "runStatus": "Running",
            "lastEventSequence": 12,
            "hasReport": true,
        })));
        assert_eq!(
            held,
            Some(HeldInvestigation {
                run_id: id.to_lowercase(),
                run_status: "Running".to_string(),
                last_event_sequence: Some(12),
                has_report: true,
            })
        );
        assert_eq!(
            held_investigation(Some(&json!({ "runId": "x", "runStatus": "Running" }))),
            None
        );
        assert_eq!(
            held_investigation(Some(
                &json!({ "runId": Uuid::new_v4().to_string(), "runStatus": "" })
            )),
            None
        );
        let negative = held_investigation(Some(&json!({
            "runId": Uuid::new_v4().to_string(),
            "runStatus": "Completed",
            "lastEventSequence": -1,
            "hasReport": "yes",
        })));
        assert_eq!(
            negative.as_ref().map(|held| held.last_event_sequence),
            Some(None)
        );
        assert_eq!(negative.map(|held| held.has_report), Some(false));
    }

    #[test]
    fn the_displayed_run_is_named_once() {
        let id = Uuid::new_v4();
        let mut body = Map::new();
        assert!(displayed_run_id(&body).is_err());
        body.insert("aiRunId".to_string(), json!(id.to_string()));
        assert_eq!(displayed_run_id(&body).ok(), Some(id));
        body.insert(
            "investigationRunId".to_string(),
            json!(Uuid::new_v4().to_string()),
        );
        assert!(displayed_run_id(&body).is_err());
        body.insert("investigationRunId".to_string(), json!(id.to_string()));
        assert_eq!(displayed_run_id(&body).ok(), Some(id));
    }
}
