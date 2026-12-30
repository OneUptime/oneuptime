//! The approval inbox (`/api/unified-approval/*`, #14411): ou-ai brings the approvals together,
//! and the two kinds whose engines live outside it are plugged in here, each decided through
//! its own engine as its own page decides it: a runbook run's step waiting on a person
//! (ou-runbook), and a workflow's Request Approval step (ou-workflow).

mod public_notes;
mod security_playbooks;
mod workflow_presses;

pub use public_notes::PublicNoteApprovals;
pub use security_playbooks::SecurityPlaybookApprovals;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_ai::unified_approval::{
    clean_reason, compute_approval_fingerprint, private_record_refusal, reaches_private_record,
    row_text, row_time, subject_type, truncate_text, ApprovalContext, ApprovalError, ApprovalPage,
    ApprovalSource, AskAiApprovals, AutoRemediationApprovals, UnifiedApprovalDecisionAction,
    UnifiedApprovalDecisionRequest, UnifiedApprovalDecisionResult, UnifiedApprovalEngine,
    UnifiedApprovalItem, UnifiedApprovalRiskLevel, UnifiedApprovalState, UnifiedApprovalStatus,
    APPROVAL_NOT_FOUND_MESSAGE, PREVIEW_MAX_LENGTH,
};
use ou_ai::AiError;
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::{DatabaseRequestType, FindBy, PgService};
use ou_domain_incidents::public_note_approvals::PublicNoteAsks;
use ou_model_hooks::runbook_access::{reaches_runbook, RUNBOOK_ADVANCE_GRANULAR_PERMISSIONS};
use ou_runbook::{
    get_runbook_step_wait, EngineError, ManualStepAction, PgRunbookStore, RunbookExecutionEngine,
    RunbookStepExecutionState, RunbookStepWait,
};
use ou_workflow::{
    refused_approvals, ApprovalDecision, ApprovalRecord, ApprovalStatus, WorkflowEngine,
    WorkflowError,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

// ============================================================================
// Runbook steps (`RunbookStepApprovalAdapter`)
// ============================================================================

/// Who may complete, skip or approve a step of a run (`RUNBOOK_ADVANCE_PERMISSIONS`).
const RUNBOOK_ADVANCE_PERMISSIONS: [&str; 7] = [
    "ProjectOwner",
    "ProjectAdmin",
    "CreateRunbookExecution",
    "ProjectMember",
    "RunbookAdmin",
    "RunbookMember",
    "EditRunbookExecution",
];
/// A refused decision on a step (`RUNBOOK_ADVANCE_REFUSED_MESSAGE`).
const RUNBOOK_ADVANCE_REFUSED_MESSAGE: &str =
    "You do not have permission to change runbook executions in this project.";
/// Why the inbox offers a step no Approve.
const RUNBOOK_ADVANCE_MISSING_PERMISSION_MESSAGE: &str =
    "You do not have permission to advance runbook executions in this project.";
/// What a refused change of a run for a private record says it was
/// (`RunbookPrivateRecordAccess.ADVANCE_ACTION`).
const RUNBOOK_ADVANCE_ACTION: &str = "change this runbook run";
const RUN_NOT_FOUND_MESSAGE: &str =
    "OneUptime could not find this runbook run. It may have been deleted.";
const STEP_NOT_FOUND_MESSAGE: &str = "OneUptime could not find this step in its runbook run. Refresh the run to see the steps waiting for approval.";
const STEP_CHANGED_MESSAGE: &str = "This runbook step changed since it was shown to you, so nothing was updated. Refresh and review the latest version.";
const SOURCE_RECORD_FORMAT_MESSAGE: &str =
    "Runbook step approval sourceRecordId must have the format \"<executionId>:<stepId>\".";

/// The columns a run is read with (`EXECUTION_SELECT`).
const EXECUTION_SELECT: [&str; 12] = [
    "_id",
    "projectId",
    "runbookId",
    "runbookNameSnapshot",
    "status",
    "stepExecutions",
    "triggeredByUserId",
    "incidentId",
    "alertId",
    "scheduledMaintenanceId",
    "version",
    "createdAt",
];

/// What the permission to move a run along is held to: its runbook, and the incident and the alert
/// it was started for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct RunHeldTo {
    runbook: Uuid,
    incident: Option<Uuid>,
    alert: Option<Uuid>,
}

impl RunHeldTo {
    /// What the run `run`, a row read with [`EXECUTION_SELECT`], is held to.
    fn of(run: &Map<String, Value>) -> Self {
        let id = |column: &str| Uuid::parse_str(&row_text(run, column)?).ok();
        Self {
            runbook: id("runbookId").unwrap_or_default(),
            incident: id("incidentId"),
            alert: id("alertId"),
        }
    }
}

/// Runbook runs waiting on a person at one of their steps, on PostgreSQL, decided through the
/// runbook engine: a step approved runs (or the run goes on), a step dismissed is skipped. The
/// list says of each step whether its reader may decide it by the rule the decision asks.
#[derive(Debug, Clone)]
pub struct RunbookStepApprovals {
    service: Arc<PgService>,
    store: Arc<PgRunbookStore>,
    engine: Arc<RunbookExecutionEngine>,
    products: Option<ServerProducts>,
}

impl RunbookStepApprovals {
    /// Reads runs through `service`, as the caller may read them, and decides their steps
    /// through `engine`, which writes them to `store`, tells the audit log through `service` who
    /// decided, and queues their resume.
    pub fn new(
        service: Arc<PgService>,
        store: Arc<PgRunbookStore>,
        engine: Arc<RunbookExecutionEngine>,
    ) -> Self {
        engine.set_records(Arc::clone(&service));
        Self {
            service,
            store,
            engine,
            products: None,
        }
    }

    /// Refuses a decision while Runbooks is switched off on this server.
    #[must_use]
    pub fn with_server_products(mut self, products: ServerProducts) -> Self {
        self.products = Some(products);
        self
    }

    fn can_read(context: &ApprovalContext) -> bool {
        context.holds_table_permission("RunbookExecution", DatabaseRequestType::Read)
    }

    fn can_advance(context: &ApprovalContext) -> bool {
        context.holds_any(&RUNBOOK_ADVANCE_PERMISSIONS)
    }

    async fn read_runs(
        &self,
        context: &ApprovalContext,
        query: Map<String, Value>,
        limit: u32,
    ) -> Result<Vec<Map<String, Value>>, ApprovalError> {
        let table = ou_db_pg::find_table("RunbookExecution").ok_or_else(|| {
            AiError::Internal("RunbookExecution is not a known table".to_string())
        })?;
        let select: Map<String, Value> = EXECUTION_SELECT
            .iter()
            .map(|column| ((*column).to_string(), Value::Bool(true)))
            .collect();
        let mut sort = Map::new();
        sort.insert("createdAt".to_string(), json!("DESC"));
        let found = self
            .service
            .find_by(
                table,
                query,
                Some(&select),
                Some(&sort),
                0,
                limit,
                &context.props,
                false,
            )
            .await?;
        Ok(found.rows)
    }

    /// Why the caller may not move a run held to `held_to` along, if they may not, as the run's
    /// own page asks it: a run of a private incident or alert is changed only through the teams
    /// that own it (`RunbookPrivateRecordAccess.assertMayAdvance`), and every run by whoever may
    /// run its runbook (`RunbookRunAccess.assertMayAdvance`).
    async fn refusal_to_advance(
        &self,
        context: &ApprovalContext,
        held_to: RunHeldTo,
    ) -> Result<Option<String>, ApprovalError> {
        let project = Uuid::parse_str(&context.project_id)
            .map_err(|_| ApprovalError::bad_data("Project ID is required"))?;
        let ops = [DatabaseRequestType::Update, DatabaseRequestType::Create];
        for (table, record) in [("Incident", held_to.incident), ("Alert", held_to.alert)] {
            let Some(record) = record else {
                continue;
            };
            if !reaches_private_record(&self.service, context, table, record, &ops).await? {
                return Ok(Some(private_record_refusal(RUNBOOK_ADVANCE_ACTION, table)));
            }
        }
        let may_advance = reaches_runbook(
            &self.service,
            project,
            held_to.runbook,
            &context.props,
            &RUNBOOK_ADVANCE_GRANULAR_PERMISSIONS,
        );
        let refusal = (!may_advance.await?).then(|| RUNBOOK_ADVANCE_REFUSED_MESSAGE.to_string());
        Ok(refusal)
    }

    /// The steps `runs` wait at, as the list shows them, each with why the caller may not decide
    /// it, if they may not. What several runs are held to alike is asked once.
    async fn waiting_steps(
        &self,
        context: &ApprovalContext,
        runs: &[Map<String, Value>],
    ) -> Result<Vec<UnifiedApprovalItem>, ApprovalError> {
        let can_advance = Self::can_advance(context);
        let mut refusals: HashMap<RunHeldTo, Option<String>> = HashMap::new();
        let mut items = Vec::new();
        for run in runs {
            let steps = step_executions(run);
            let waiting: Vec<(&Map<String, Value>, RunbookStepWait)> = steps
                .iter()
                .filter_map(|(raw, state)| Some((*raw, get_runbook_step_wait(state)?)))
                .collect();
            if waiting.is_empty() {
                continue;
            }
            let held_to = RunHeldTo::of(run);
            let refusal = match refusals.get(&held_to) {
                Some(known) => known.clone(),
                None if can_advance => self.refusal_to_advance(context, held_to).await?,
                None => Some(RUNBOOK_ADVANCE_MISSING_PERMISSION_MESSAGE.to_string()),
            };
            for (raw, wait) in waiting {
                items.extend(normalize_step(run, raw, wait, context, refusal.as_deref()));
            }
            refusals.insert(held_to, refusal);
        }
        Ok(items)
    }
}

/// `<executionId>:<stepId>` (`parseRunbookStepSourceRecordId`).
fn parse_step_source_record_id(source_record_id: &str) -> Option<(Uuid, String)> {
    let (execution, step) = source_record_id.split_once(':')?;
    let execution = execution.trim();
    let step = step.trim();
    if execution.is_empty() || step.is_empty() {
        return None;
    }
    Some((Uuid::parse_str(execution).ok()?, step.to_string()))
}

/// The wire name of a wait (`RunbookStepWait`).
const fn wait_name(wait: RunbookStepWait) -> &'static str {
    match wait {
        RunbookStepWait::Manual => "Manual",
        RunbookStepWait::ApprovalToRun => "ApprovalToRun",
        RunbookStepWait::ApprovalToContinue => "ApprovalToContinue",
    }
}

/// The steps of a run, each as stored and as the engine reads it.
fn step_executions(
    row: &Map<String, Value>,
) -> Vec<(&Map<String, Value>, RunbookStepExecutionState)> {
    row.get("stepExecutions")
        .and_then(Value::as_array)
        .map(|steps| {
            steps
                .iter()
                .filter_map(|raw| {
                    let state = serde_json::from_value(raw.clone()).ok()?;
                    Some((raw.as_object()?, state))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn step_field<'a>(step_execution: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    step_execution
        .get("step")
        .and_then(|step| step.get(key))
        .filter(|value| !value.is_null())
}

fn step_text(step_execution: &Map<String, Value>, key: &str) -> Option<String> {
    step_field(step_execution, key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(ToString::to_string)
}

/// The digest of a step as it was shown (`computeStepFingerprint`).
fn step_fingerprint(
    execution_id: &str,
    step_execution: &Map<String, Value>,
    version: Option<i64>,
) -> String {
    let mut parts = Map::new();
    parts.insert("engine".to_string(), json!("RunbookStep"));
    parts.insert(
        "executionId".to_string(),
        json!(execution_id.to_ascii_lowercase()),
    );
    if let Some(step_id) = step_field(step_execution, "id") {
        parts.insert("stepId".to_string(), step_id.clone());
    }
    if let Some(step_type) = step_field(step_execution, "type") {
        parts.insert("stepType".to_string(), step_type.clone());
    }
    parts.insert(
        "title".to_string(),
        json!(step_text(step_execution, "title").unwrap_or_default()),
    );
    let config = step_field(step_execution, "config")
        .filter(|config| is_truthy(config))
        .cloned()
        .unwrap_or_else(|| json!({}));
    parts.insert("config".to_string(), config);
    parts.insert("version".to_string(), json!(version.unwrap_or(0)));
    compute_approval_fingerprint(&Value::Object(parts))
}

/// JavaScript's truthiness, for `value || fallback`.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// How much a waiting step risks (`inferStepRiskLevel`).
fn step_risk(step_type: &str, wait: RunbookStepWait) -> UnifiedApprovalRiskLevel {
    match step_type {
        "Kubectl" | "Kubernetes" | "Bash" | "SSH" | "ResourceCommand" => {
            UnifiedApprovalRiskLevel::High
        }
        "HttpRequest" | "JavaScript" => UnifiedApprovalRiskLevel::Medium,
        _ if wait == RunbookStepWait::ApprovalToRun => UnifiedApprovalRiskLevel::Medium,
        _ => UnifiedApprovalRiskLevel::Low,
    }
}

/// A waiting step as the inbox shows it (`normalizeStep`), with `refusal`: why the caller may not
/// decide it, if they may not.
fn normalize_step(
    run: &Map<String, Value>,
    step_execution: &Map<String, Value>,
    wait: RunbookStepWait,
    context: &ApprovalContext,
    refusal: Option<&str>,
) -> Option<UnifiedApprovalItem> {
    let execution_id = row_text(run, "_id")?;
    let project_id = row_text(run, "projectId").unwrap_or_else(|| context.project_id.clone());
    let step_id = step_text(step_execution, "id")?;
    let step_type = step_text(step_execution, "type").unwrap_or_default();
    let source_record_id = format!("{execution_id}:{step_id}");
    let runbook_name =
        row_text(run, "runbookNameSnapshot").unwrap_or_else(|| "Runbook".to_string());
    let step_title =
        step_text(step_execution, "title").unwrap_or_else(|| format!("Step {step_id}"));
    let version = run.get("version").and_then(Value::as_i64);
    let wait_description = match wait {
        RunbookStepWait::ApprovalToRun => {
            format!("Waiting for approval before running {step_type} step \"{step_title}\".")
        }
        RunbookStepWait::ApprovalToContinue => {
            format!("Waiting for approval to continue after step \"{step_title}\".")
        }
        RunbookStepWait::Manual => {
            format!("Manual step \"{step_title}\" waiting to be completed.")
        }
    };
    let incident_id = row_text(run, "incidentId");
    let alert_id = row_text(run, "alertId");
    let maintenance_id = row_text(run, "scheduledMaintenanceId");
    let runbook_id = row_text(run, "runbookId");
    let created_at = step_execution
        .get("startedAt")
        .and_then(Value::as_str)
        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.with_timezone(&Utc))
        .or_else(|| row_time(run, "createdAt"))
        .unwrap_or(context.now);

    let mut item = UnifiedApprovalItem::new(
        UnifiedApprovalEngine::RunbookStep,
        &source_record_id,
        &project_id,
        format!("{runbook_name}: {step_title}"),
        created_at,
    );
    item.summary = step_text(step_execution, "description")
        .map(|description| truncate_text(&description, PREVIEW_MAX_LENGTH))
        .filter(|description| !description.is_empty())
        .unwrap_or_else(|| wait_description.clone());
    item.risk_level = step_risk(&step_type, wait);
    item.requested_by_user_id = row_text(run, "triggeredByUserId");
    item.plan_fingerprint = Some(step_fingerprint(&execution_id, step_execution, version));
    item.subject_type = Some(
        if incident_id.is_some() {
            subject_type::INCIDENT
        } else if alert_id.is_some() {
            subject_type::ALERT
        } else if maintenance_id.is_some() {
            subject_type::SCHEDULED_MAINTENANCE
        } else {
            subject_type::RUNBOOK
        }
        .to_string(),
    );
    item.subject_id = incident_id
        .or(alert_id)
        .or(maintenance_id)
        .or_else(|| runbook_id.clone());
    item.subject_name = Some(runbook_name);
    item.action_preview = Some(truncate_text(&wait_description, PREVIEW_MAX_LENGTH));
    item.deep_link_path = runbook_id.as_deref().map(|runbook| {
        ApprovalPage::RunbookRun {
            runbook,
            run: &execution_id,
        }
        .path(&project_id)
    });
    let mut metadata = Map::new();
    metadata.insert("executionId".to_string(), json!(execution_id));
    metadata.insert("stepId".to_string(), json!(step_id));
    metadata.insert(
        "stepType".to_string(),
        step_field(step_execution, "type")
            .cloned()
            .unwrap_or(Value::Null),
    );
    metadata.insert("waitKind".to_string(), json!(wait_name(wait)));
    if let Some(runbook_id) = runbook_id {
        metadata.insert("runbookId".to_string(), json!(runbook_id));
    }
    item.metadata = Some(metadata);
    item.set_eligibility(context, Some(refusal.is_none()), refusal);
    Some(item)
}

/// What a person is told whose step went on in no queue.
const NOT_QUEUED_MESSAGE: &str =
    "The runbook run could not be queued to go on, so the step was left waiting. Please try again.";

/// A refusal of the runbook engine, in Node's words where Node had its own.
fn engine_refusal(error: EngineError) -> ApprovalError {
    match error {
        EngineError::ExecutionNotFound => ApprovalError::not_found(RUN_NOT_FOUND_MESSAGE),
        EngineError::StepNotFound => ApprovalError::not_found(STEP_NOT_FOUND_MESSAGE),
        EngineError::ProjectMismatch => {
            ApprovalError::not_authorized("You are not authorized to access this project's data.")
        }
        EngineError::Conflict(why) => ApprovalError::bad_data(why),
        EngineError::QueueDispatchFailed(error) => {
            tracing::error!(%error, "a runbook run could not be queued to go on");
            ApprovalError::Ai(AiError::Failed(NOT_QUEUED_MESSAGE.to_string()))
        }
        EngineError::Storage(why) => ApprovalError::Ai(AiError::Internal(why)),
        said => ApprovalError::Ai(AiError::Failed(said.to_string())),
    }
}

#[async_trait]
impl ApprovalSource for RunbookStepApprovals {
    fn engine(&self) -> UnifiedApprovalEngine {
        UnifiedApprovalEngine::RunbookStep
    }

    async fn list_pending(
        &self,
        context: &ApprovalContext,
        limit: usize,
    ) -> Result<Vec<UnifiedApprovalItem>, ApprovalError> {
        if !Self::can_read(context) {
            return Ok(Vec::new());
        }
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(context.project_id));
        query.insert("status".to_string(), json!("WaitingForManualStep"));
        let runs = self
            .read_runs(context, query, u32::try_from(limit).unwrap_or(u32::MAX))
            .await?;
        self.waiting_steps(context, &runs).await
    }

    async fn find(
        &self,
        context: &ApprovalContext,
        source_record_id: &str,
    ) -> Result<Option<UnifiedApprovalItem>, ApprovalError> {
        if !Self::can_read(context) {
            return Ok(None);
        }
        let Some((execution_id, step_id)) = parse_step_source_record_id(source_record_id) else {
            return Ok(None);
        };
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(execution_id.to_string()));
        query.insert("projectId".to_string(), json!(context.project_id));
        let mut runs = self.read_runs(context, query, 1).await?;
        runs.retain(|run| row_text(run, "status").as_deref() == Some("WaitingForManualStep"));
        let steps = self.waiting_steps(context, &runs).await?;
        let named = format!("{execution_id}:{step_id}");
        Ok(steps
            .into_iter()
            .find(|step| step.source_record_id == named))
    }

    async fn decide(
        &self,
        context: &ApprovalContext,
        source_record_id: &str,
        request: &UnifiedApprovalDecisionRequest,
        _current: &UnifiedApprovalItem,
    ) -> Result<UnifiedApprovalDecisionResult, ApprovalError> {
        if let Some(products) = &self.products {
            products.assert_product_is_on(ProductKey::Runbooks).await?;
        }
        let (execution_id, step_id) = parse_step_source_record_id(source_record_id)
            .ok_or_else(|| ApprovalError::bad_data(SOURCE_RECORD_FORMAT_MESSAGE))?;
        if !Self::can_advance(context) {
            return Err(ApprovalError::not_authorized(
                RUNBOOK_ADVANCE_REFUSED_MESSAGE,
            ));
        }
        let execution = self
            .store
            .get_execution(execution_id)
            .await
            .map_err(|error| AiError::Internal(error.to_string()))?
            .ok_or_else(|| ApprovalError::not_found(RUN_NOT_FOUND_MESSAGE))?;
        let project_uuid = Uuid::parse_str(&context.project_id)
            .map_err(|_| ApprovalError::bad_data("Project ID is required"))?;
        if execution.project_id != project_uuid {
            return Err(ApprovalError::not_authorized(
                "You are not authorized to access this project's data.",
            ));
        }
        let held_to = RunHeldTo {
            runbook: execution.runbook_id,
            incident: execution.incident_id,
            alert: execution.alert_id,
        };
        if let Some(refusal) = self.refusal_to_advance(context, held_to).await? {
            return Err(ApprovalError::not_authorized(refusal));
        }
        if !execution
            .step_executions
            .iter()
            .any(|state| state.step.id == step_id)
        {
            return Err(ApprovalError::not_found(STEP_NOT_FOUND_MESSAGE));
        }
        // What was shown is what is decided: the step's digest as the run is now, and the
        // run changed only from the version that digest was read at.
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(execution_id.to_string()));
        query.insert("projectId".to_string(), json!(context.project_id));
        let run = self
            .read_runs(context, query, 1)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| ApprovalError::not_found(RUN_NOT_FOUND_MESSAGE))?;
        let read_version = run.get("version").and_then(Value::as_i64);
        if let Some(shown) = request.plan_fingerprint.as_deref() {
            let current = step_executions(&run)
                .into_iter()
                .find(|(raw, _)| step_text(raw, "id").as_deref() == Some(step_id.as_str()))
                .map(|(raw, _)| step_fingerprint(&execution_id.to_string(), raw, read_version));
            if current.as_deref() != Some(shown.trim()) {
                return Err(ApprovalError::bad_data(STEP_CHANGED_MESSAGE));
            }
        }
        let version = read_version
            .and_then(|version| u64::try_from(version).ok())
            .unwrap_or(execution.version);
        let action = match request.action {
            UnifiedApprovalDecisionAction::Approve => ManualStepAction::Complete,
            UnifiedApprovalDecisionAction::Dismiss => ManualStepAction::Skip,
        };
        let now = Utc::now();
        self.engine
            .complete_or_skip_manual_step(
                execution_id,
                project_uuid,
                &step_id,
                action,
                Some(version),
                &context.props,
                clean_reason(request.reason.as_deref()),
                now,
            )
            .await
            .map_err(engine_refusal)?;
        let approved = request.action == UnifiedApprovalDecisionAction::Approve;
        let mut result = UnifiedApprovalDecisionResult::new(
            UnifiedApprovalEngine::RunbookStep,
            source_record_id,
            request,
            context,
            if approved {
                UnifiedApprovalStatus::Approved
            } else {
                UnifiedApprovalStatus::Dismissed
            },
            if approved {
                "Runbook step approved and execution resumed."
            } else {
                "Runbook step skipped."
            },
        );
        result.received_approvals = u32::from(approved);
        result.required_approvals = 1;
        result.decided_at = ou_ai::daily_limits::to_iso_string(now);
        result.engine_result = Some(json!({
            "executionId": execution_id.to_string(),
            "stepId": step_id,
            "resumesExecution": true,
        }));
        Ok(result)
    }
}

// ============================================================================
// Workflow approval steps (`WorkflowApprovalAdapter`)
// ============================================================================

/// Workflow runs waiting at a Request Approval step, decided through the workflow engine: the
/// decision is recorded, and a decided request resumes its run on its Approved or Rejected port.
/// A person sees the requests of the workflows they may open, and decides those of the ones they
/// may run by hand.
#[derive(Debug, Clone)]
pub struct WorkflowApprovals {
    service: Arc<PgService>,
    engine: Arc<WorkflowEngine>,
    products: Option<ServerProducts>,
}

impl WorkflowApprovals {
    /// Over `engine`'s approval requests, whose workflows are read through `service`, as the
    /// caller may read them.
    pub fn new(service: Arc<PgService>, engine: Arc<WorkflowEngine>) -> Self {
        Self {
            service,
            engine,
            products: None,
        }
    }

    /// Holds decisions behind `products` (refusing workflow approval decisions when
    /// `ProductKey::Workflows` is switched off server-wide).
    pub fn with_server_products(mut self, products: ServerProducts) -> Self {
        self.products = Some(products);
        self
    }

    /// The workflows `records` are of that the caller may open, each with why they may not
    /// decide its requests, if they may not. One that was deleted is opened by nobody.
    async fn opened_workflows(
        &self,
        context: &ApprovalContext,
        records: &[ApprovalRecord],
    ) -> Result<BTreeMap<String, Option<String>>, ApprovalError> {
        let ids: BTreeSet<String> = records
            .iter()
            .map(|record| record.workflow_id.to_lowercase())
            .filter(|id| Uuid::parse_str(id).is_ok())
            .collect();
        let can_read = context.holds_table_permission("Workflow", DatabaseRequestType::Read);
        if ids.is_empty() || !can_read {
            return Ok(BTreeMap::new());
        }
        let table = ou_db_pg::find_table("Workflow")
            .ok_or_else(|| AiError::Internal("Workflow is not a known table".to_string()))?;
        let query = Map::from_iter([
            ("projectId".to_string(), json!(context.project_id)),
            (
                "_id".to_string(),
                json!({ "_type": "Includes", "value": ids }),
            ),
        ]);
        let mut read = FindBy::new(query, context.props.clone());
        read.select = Some(Map::from_iter([("_id".to_string(), Value::Bool(true))]));
        read.limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        let found = self.service.find_with(table, read).await?;
        let opened: BTreeSet<String> = found
            .rows
            .iter()
            .filter_map(|workflow| row_text(workflow, "_id"))
            .collect();
        let mut refused = refused_approvals(self.engine.store.as_ref(), &context.props, &opened)
            .await
            .map_err(workflow_refusal)?;
        Ok(opened
            .into_iter()
            .map(|id| {
                let refusal = refused.remove(&id);
                (id, refusal)
            })
            .collect())
    }

    /// `records` as the inbox shows them to the caller: those of the workflows they may open.
    async fn shown(
        &self,
        context: &ApprovalContext,
        records: &[ApprovalRecord],
    ) -> Result<Vec<UnifiedApprovalItem>, ApprovalError> {
        let opened = self.opened_workflows(context, records).await?;
        Ok(records
            .iter()
            .filter_map(|record| {
                let refusal = opened.get(&record.workflow_id.to_lowercase())?;
                Some(normalize_record(record, context, refusal.as_deref()))
            })
            .collect())
    }
}

/// A refusal of the workflow engine.
fn workflow_refusal(error: WorkflowError) -> ApprovalError {
    match error {
        WorkflowError::BadData(message) => ApprovalError::bad_data(message),
        WorkflowError::NotAuthorized(message) | WorkflowError::PrivateRecordRefused(message) => {
            ApprovalError::not_authorized(message)
        }
        WorkflowError::NotFound(message) => ApprovalError::not_found(message),
        WorkflowError::Internal(why) => ApprovalError::Ai(AiError::Internal(why)),
        said => ApprovalError::Ai(AiError::Failed(said.to_string())),
    }
}

const fn unified_status(status: ApprovalStatus) -> UnifiedApprovalStatus {
    match status {
        ApprovalStatus::Pending => UnifiedApprovalStatus::Pending,
        ApprovalStatus::AwaitingSecondApproval => UnifiedApprovalStatus::AwaitingSecondApproval,
        ApprovalStatus::Approved => UnifiedApprovalStatus::Approved,
        ApprovalStatus::Dismissed => UnifiedApprovalStatus::Dismissed,
        ApprovalStatus::Expired => UnifiedApprovalStatus::Expired,
    }
}

/// A request as the inbox shows it to somebody who may open its workflow, and may decide it but
/// for a `refusal` (`normalizeRecord`).
fn normalize_record(
    record: &ApprovalRecord,
    context: &ApprovalContext,
    refusal: Option<&str>,
) -> UnifiedApprovalItem {
    let mut item = UnifiedApprovalItem::new(
        UnifiedApprovalEngine::Workflow,
        &record.approval_id,
        &record.project_id,
        record.title.clone(),
        record.created_at,
    );
    item.summary = record.summary.clone();
    item.risk_level = UnifiedApprovalRiskLevel::parse(&record.risk_level)
        .unwrap_or(UnifiedApprovalRiskLevel::Medium);
    item.status = unified_status(record.status);
    item.required_approvals = record.required_approvals;
    item.received_approvals = record.received_approvals;
    item.approver_user_ids = record.approver_user_ids.clone();
    item.requested_by_user_id = record
        .requested_by_user_id
        .clone()
        .filter(|user| !user.is_empty());
    item.plan_fingerprint = Some(record.plan_fingerprint.clone());
    item.expires_at = Some(record.expires_at);
    if item.is_expired(context.now) {
        item.status = UnifiedApprovalStatus::Expired;
    }
    item.subject_type = Some(subject_type::WORKFLOW.to_string());
    item.subject_id = Some(record.workflow_id.clone());
    item.subject_name = record.workflow_name.clone().filter(|name| !name.is_empty());
    item.action_preview = record
        .action_preview
        .clone()
        .filter(|text| !text.is_empty());
    item.deep_link_path = record
        .deep_link_path
        .clone()
        .filter(|path| !path.is_empty());
    item.enforce_separation_of_duties = record.enforce_separation_of_duties;
    let mut metadata = Map::new();
    metadata.insert("workflowId".to_string(), json!(record.workflow_id));
    metadata.insert("workflowLogId".to_string(), json!(record.workflow_log_id));
    metadata.insert("nodeId".to_string(), json!(record.node_id));
    if let Some(name) = record
        .workflow_name
        .as_ref()
        .filter(|name| !name.is_empty())
    {
        metadata.insert("workflowName".to_string(), json!(name));
    }
    item.metadata = Some(metadata);
    item.set_eligibility(context, Some(refusal.is_none()), refusal);
    item
}

#[async_trait]
impl ApprovalSource for WorkflowApprovals {
    fn engine(&self) -> UnifiedApprovalEngine {
        UnifiedApprovalEngine::Workflow
    }

    async fn list_pending(
        &self,
        context: &ApprovalContext,
        limit: usize,
    ) -> Result<Vec<UnifiedApprovalItem>, ApprovalError> {
        // Every one that waits, for the newest may be of workflows the caller may not open.
        let records = self
            .engine
            .approval_store
            .list_pending(&context.project_id, context.now, usize::MAX)
            .await
            .map_err(workflow_refusal)?;
        let mut items = self.shown(context, &records).await?;
        items.truncate(limit);
        Ok(items)
    }

    async fn find(
        &self,
        context: &ApprovalContext,
        source_record_id: &str,
    ) -> Result<Option<UnifiedApprovalItem>, ApprovalError> {
        let record = self
            .engine
            .approval_store
            .get(&context.project_id, source_record_id)
            .await
            .map_err(workflow_refusal)?;
        Ok(self.shown(context, record.as_slice()).await?.pop())
    }

    async fn decide(
        &self,
        context: &ApprovalContext,
        source_record_id: &str,
        request: &UnifiedApprovalDecisionRequest,
        _current: &UnifiedApprovalItem,
    ) -> Result<UnifiedApprovalDecisionResult, ApprovalError> {
        if let Some(products) = &self.products {
            products.assert_product_is_on(ProductKey::Workflows).await?;
        }
        let asked = self
            .engine
            .approval_store
            .get(&context.project_id, source_record_id)
            .await
            .map_err(workflow_refusal)?;
        let workflow = self.opened_workflows(context, asked.as_slice()).await?;
        match workflow.into_values().next() {
            None => return Err(ApprovalError::not_found(APPROVAL_NOT_FOUND_MESSAGE)),
            Some(Some(refusal)) => return Err(ApprovalError::not_authorized(refusal)),
            Some(None) => {}
        }
        let dismiss = request.action == UnifiedApprovalDecisionAction::Dismiss;
        let record = self
            .engine
            .decide_approval(ApprovalDecision {
                project_id: &context.project_id,
                approval_id: source_record_id,
                actor_user_id: &context.user_id,
                approve: !dismiss,
                reason: request.reason.as_deref(),
                plan_fingerprint: request.plan_fingerprint.as_deref(),
            })
            .await
            .map_err(workflow_refusal)?;
        let awaiting = record.status == ApprovalStatus::AwaitingSecondApproval;
        let message = if dismiss {
            "Workflow approval rejected and run resumed on Rejected port.".to_string()
        } else if awaiting {
            format!(
                "Approval {} of {} recorded. Waiting for another distinct approver.",
                record.received_approvals, record.required_approvals
            )
        } else {
            "Workflow approval granted and run resumed on Approved port.".to_string()
        };
        let mut result = UnifiedApprovalDecisionResult::new(
            UnifiedApprovalEngine::Workflow,
            &record.approval_id,
            request,
            context,
            unified_status(record.status),
            message,
        );
        result.received_approvals = record.received_approvals;
        result.required_approvals = record.required_approvals;
        result.is_awaiting_more_approvals = awaiting;
        if let Some(decided_at) = record.decided_at {
            result.decided_at = ou_ai::daily_limits::to_iso_string(decided_at);
        }
        let mut engine_result = Map::new();
        engine_result.insert("workflowId".to_string(), json!(record.workflow_id));
        engine_result.insert("workflowLogId".to_string(), json!(record.workflow_log_id));
        engine_result.insert("nodeId".to_string(), json!(record.node_id));
        engine_result.insert("approvalId".to_string(), json!(record.approval_id));
        engine_result.insert(
            "approverUserIds".to_string(),
            json!(record.approver_user_ids),
        );
        if let Some(reason) = record.decision_reason.as_ref().filter(|r| !r.is_empty()) {
            engine_result.insert("decisionReason".to_string(), json!(reason));
        }
        result.engine_result = Some(Value::Object(engine_result));
        Ok(result)
    }
}

// ============================================================================
// The inbox
// ============================================================================

/// What the inbox is built from.
#[derive(Debug, Clone)]
pub struct ApprovalInboxParts {
    /// Reads, as each caller may read.
    pub service: Arc<PgService>,
    /// Writes of decisions.
    pub pool: sqlx::PgPool,
    /// Runbook runs, as the runbook engine reads and writes them.
    pub runbook_store: Arc<PgRunbookStore>,
    /// The runbook engine, queuing runs to go on.
    pub runbook_engine: Arc<RunbookExecutionEngine>,
    /// The workflow engine, recording decisions and resuming runs.
    pub workflow_engine: Arc<WorkflowEngine>,
    /// Decides public notes, as their pages do.
    pub public_note_asks: PublicNoteAsks,
    /// The products switched off on this server.
    pub products: ServerProducts,
    /// Workspace messaging engine used to edit kept remediation fix cards in place (`#15545`).
    pub workspace_messaging: Arc<dyn ou_db_pg::workspace_messaging::WorkspaceMessaging>,
    /// Public base URL for dashboard links in refreshed chat messages.
    pub dashboard_url: Option<String>,
    /// Optional Enterprise product branding name source for refreshed chat messages.
    pub product_name: Option<Arc<dyn ou_ai::code_webhooks::ProductNameSource>>,
}

/// The inbox's state: every approval engine (Auto-Remediation, RunbookStep, SecurityPlaybook,
/// PublicNote, AskAi, and Workflow) wired to its real domain engine.
pub fn approval_inbox_state(
    ai: Arc<ou_ai::AiState>,
    parts: ApprovalInboxParts,
) -> UnifiedApprovalState {
    // An Ask AI answer decided here resumes its turn through Ask AI's own engine (#14462).
    let ask_ai = AskAiApprovals::new(Arc::clone(&parts.service)).with_turns(Arc::clone(&ai));
    let mut auto_remediation =
        AutoRemediationApprovals::new(parts.pool.clone(), Arc::clone(&parts.service))
            .with_server_products(parts.products.clone())
            .with_workspace_messaging(Arc::clone(&parts.workspace_messaging), parts.dashboard_url);
    if let Some(product_name) = parts.product_name {
        auto_remediation = auto_remediation.with_product_name(product_name);
    }
    UnifiedApprovalState::new(ai)
        .with_source(Arc::new(auto_remediation))
        .with_source(Arc::new(
            RunbookStepApprovals::new(
                Arc::clone(&parts.service),
                parts.runbook_store,
                parts.runbook_engine,
            )
            .with_server_products(parts.products.clone()),
        ))
        .with_source(Arc::new(
            SecurityPlaybookApprovals::new(
                parts.pool.clone(),
                Arc::clone(&parts.service),
                parts.workspace_messaging,
            )
            .with_server_products(parts.products.clone()),
        ))
        .with_source(Arc::new(
            PublicNoteApprovals::new(Arc::clone(&parts.service), parts.public_note_asks)
                .with_server_products(parts.products.clone()),
        ))
        .with_source(Arc::new(ask_ai))
        .with_source(Arc::new(
            WorkflowApprovals::new(parts.service, parts.workflow_engine)
                .with_server_products(parts.products),
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;
    use ou_db_pg::InteractionProps;

    #[test]
    fn a_step_is_named_by_its_run_and_its_id() {
        let run = "6a2b4c1e-8d3f-4e5a-9b7c-0d1e2f3a4b5c";
        assert_eq!(
            parse_step_source_record_id(&format!("{run}:step:2")),
            Uuid::parse_str(run)
                .ok()
                .map(|id| (id, "step:2".to_string()))
        );
        assert_eq!(parse_step_source_record_id("not-a-run:step"), None);
        assert_eq!(parse_step_source_record_id(&format!("{run}:  ")), None);
    }

    #[test]
    fn commands_are_riskier_than_a_manual_step() {
        assert_eq!(
            step_risk("Kubectl", RunbookStepWait::ApprovalToRun),
            UnifiedApprovalRiskLevel::High
        );
        assert_eq!(
            step_risk("HttpRequest", RunbookStepWait::Manual),
            UnifiedApprovalRiskLevel::Medium
        );
        assert_eq!(
            step_risk("Manual", RunbookStepWait::Manual),
            UnifiedApprovalRiskLevel::Low
        );
        assert_eq!(
            step_risk("Wait", RunbookStepWait::ApprovalToRun),
            UnifiedApprovalRiskLevel::Medium
        );
    }

    /// What went wrong inside is for the log (`AiError::Internal`): who
    /// approves reads only what is meant for them (#17624).
    #[test]
    fn a_failure_of_the_servers_own_keeps_its_reason_for_the_log() {
        let why = "relation \"Runbook\" does not exist";
        for error in [
            engine_refusal(EngineError::Storage(why.into())),
            workflow_refusal(WorkflowError::Internal(why.into())),
        ] {
            assert!(
                matches!(&error, ApprovalError::Ai(AiError::Internal(kept)) if kept == why),
                "{error}"
            );
        }
        let not_queued = engine_refusal(EngineError::QueueDispatchFailed(why.into()));
        assert!(
            matches!(&not_queued, ApprovalError::Ai(AiError::Failed(said)) if said == NOT_QUEUED_MESSAGE),
            "{not_queued}"
        );
    }

    #[test]
    fn approval_inbox_helpers_cover_truthiness_refusals_statuses_and_normalization() {
        assert!(!is_truthy(&Value::Null));
        assert!(!is_truthy(&Value::Bool(false)));
        assert!(is_truthy(&Value::Bool(true)));
        assert!(!is_truthy(&json!(0)));
        assert!(is_truthy(&json!(1)));
        assert!(!is_truthy(&json!("")));
        assert!(is_truthy(&json!("x")));
        assert!(is_truthy(&json!([])));
        assert!(is_truthy(&json!({})));

        assert_eq!(wait_name(RunbookStepWait::Manual), "Manual");
        assert_eq!(wait_name(RunbookStepWait::ApprovalToRun), "ApprovalToRun");
        assert_eq!(
            wait_name(RunbookStepWait::ApprovalToContinue),
            "ApprovalToContinue"
        );

        let _ = engine_refusal(EngineError::ExecutionNotFound);
        let _ = engine_refusal(EngineError::StepNotFound);
        let _ = engine_refusal(EngineError::ProjectMismatch);
        let why = "Step \"Restart the queue\" is already Completed.";
        assert_eq!(
            engine_refusal(EngineError::Conflict(why.into())).to_string(),
            ApprovalError::bad_data(why).to_string()
        );
        let _ = engine_refusal(EngineError::QueueDispatchFailed("q".into()));
        let _ = engine_refusal(EngineError::NoSteps);

        let _ = workflow_refusal(WorkflowError::BadData("b".into()));
        let _ = workflow_refusal(WorkflowError::NotAuthorized("a".into()));
        let _ = workflow_refusal(WorkflowError::PrivateRecordRefused("p".into()));
        let _ = workflow_refusal(WorkflowError::NotFound("n".into()));
        let _ = workflow_refusal(WorkflowError::Timeout("t".into()));

        assert_eq!(
            unified_status(ApprovalStatus::Pending),
            UnifiedApprovalStatus::Pending
        );
        assert_eq!(
            unified_status(ApprovalStatus::AwaitingSecondApproval),
            UnifiedApprovalStatus::AwaitingSecondApproval
        );
        assert_eq!(
            unified_status(ApprovalStatus::Approved),
            UnifiedApprovalStatus::Approved
        );
        assert_eq!(
            unified_status(ApprovalStatus::Dismissed),
            UnifiedApprovalStatus::Dismissed
        );
        assert_eq!(
            unified_status(ApprovalStatus::Expired),
            UnifiedApprovalStatus::Expired
        );

        let project_id = Uuid::new_v4().to_string();
        let user_id = Uuid::new_v4().to_string();
        let now = Utc::now();
        let ctx = ApprovalContext::new(&project_id, &user_id, &InteractionProps::root(), now);
        for (extra_key, wait, expected_subject) in [
            (
                "alertId",
                RunbookStepWait::ApprovalToContinue,
                subject_type::ALERT,
            ),
            (
                "scheduledMaintenanceId",
                RunbookStepWait::Manual,
                subject_type::SCHEDULED_MAINTENANCE,
            ),
            (
                "runbookId",
                RunbookStepWait::ApprovalToRun,
                subject_type::RUNBOOK,
            ),
        ] {
            let mut run = Map::new();
            run.insert("_id".into(), json!(Uuid::new_v4().to_string()));
            run.insert("projectId".into(), json!(project_id));
            run.insert(extra_key.into(), json!(Uuid::new_v4().to_string()));
            let step_exec = json!({
                "step": { "id": "st-1", "type": "Bash", "title": "Restart", "config": { "cmd": "ls" } }
            });
            let item = normalize_step(
                &run,
                step_exec.as_object().unwrap_or(&Map::new()),
                wait,
                &ctx,
                None,
            );
            assert!(item.is_some());
            if let Some(it) = item {
                assert_eq!(it.subject_type.as_deref(), Some(expected_subject));
            }
        }

        // Expired workflow record maps to UnifiedApprovalStatus::Expired
        let expired_rec = ApprovalRecord {
            approval_id: "log:node".into(),
            project_id: project_id.clone(),
            workflow_id: Uuid::new_v4().to_string(),
            workflow_name: Some("Deploy".into()),
            workflow_log_id: Uuid::new_v4().to_string(),
            node_id: "node-1".into(),
            title: "Approve Deploy".into(),
            summary: "Deploy v2".into(),
            risk_level: "High".into(),
            status: ApprovalStatus::Pending,
            required_approvals: 1,
            received_approvals: 0,
            approver_user_ids: Vec::new(),
            requested_by_user_id: Some(user_id),
            enforce_separation_of_duties: true,
            plan_fingerprint: "abc".into(),
            action_preview: Some("deploy".into()),
            deep_link_path: Some("/workflows".into()),
            created_at: now - ChronoDuration::hours(2),
            expires_at: now - ChronoDuration::hours(1),
            decided_at: None,
            decided_by_user_id: None,
            decision_reason: None,
            notified_channels: None,
            messages: Vec::new(),
            revision: 1,
            other_fields: Map::new(),
        };
        let norm = normalize_record(&expired_rec, &ctx, None);
        assert_eq!(norm.status, UnifiedApprovalStatus::Expired);
    }
}
