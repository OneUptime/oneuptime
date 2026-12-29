//! FIFO BFS DAG workflow execution engine, durable suspension/resume, sub-workflow
//! authority checks, approval resumption, and `Workflow:TimeoutJobs` cursor-paginated sweeper.
//!
//! The steps run, the order they run in, why a run ends, and what it says in its log and its trace
//! are Node's `RunWorkflow`. A run's log has a line for all it does, with the time: each step it
//! starts, what the step was given, wrote and returned, the output it left by, and why the run
//! stopped. Its trace has the same step by step for the Steps view (`crate::step_trace`).
//!
//! A `{{...}}` reference in a step's setting that resolves to nothing is left as literal text and
//! said out loud: a "Warning:" line in the run's log, and a warning on the step naming the setting
//! and the reference, which marks the setting Did not resolve in the Steps view. A run started
//! with `failOnUnresolvedReferences` fails that step instead.

mod run;
mod run_job;
mod run_log;
mod store;
mod sweeper;

pub(crate) use run_job::{waits_for_its_job, RunJob};
pub(crate) use store::admit_workflow_run;
pub use store::{
    enqueue_workflow_run, EnqueuedWorkflowRun, PgWorkflowQueue, QueuedWorkflowJob, RunByHand,
    WorkflowQueue, WorkflowStore, HUNTRESS_ERROR_RECORD_INTERVAL_MS, WORKFLOW_QUEUE_NAME,
};
#[cfg(any(test, feature = "testkit"))]
pub use store::{InMemoryWorkflowQueue, InMemoryWorkflowStore, NoopOAuth2Refresher};
pub use sweeper::{
    running_workflow_stale_threshold_ms, TimeoutJobsSweeper, TimeoutSweepReport,
    MIN_RUNNING_STALE_TIMEOUT_MS, SCHEDULED_TIMEOUT_SECS, TIMEOUT_SWEEPER_BATCH_SIZE,
    WAITING_TIMEOUT_SECS,
};

use crate::approval::redraw_messages;
use crate::components::{
    default_dns_lookup, ApprovalDecision, ApprovalRecord, ApprovalStatus, ApprovalStore,
    BaseModelStore, ComponentRegistry, IntegrationBackend,
};
use crate::redaction::DEFAULT_MAX_WORKFLOW_LOG_CHARS;
use crate::run_memory::OF_ALL_RUNS;
use crate::template::{OAuth2TokenRefresher, MAX_SETTINGS_MB};
use crate::types::{
    ExecuteWorkflowRequest, ResumeState, WorkflowError, WorkflowLogRecord, WorkflowStatus,
    DEFAULT_SCRIPT_TIMEOUT_MS, DEFAULT_WORKFLOW_TIMEOUT_MS, LONGEST_WORKFLOW_TIMEOUT_MS,
    WORKFLOW_MAX_RESUME_DATA_BYTES,
};
use chrono::{DateTime, Utc};
use ou_config::js_json::{self, JsObject, JsValue};
use ou_db_pg::trial_features::{NothingHeldBack, TrialFeatureGate};
use ou_http_kit::SsrfPolicy;
use ou_runtime::app_metrics::automation;
use ou_runtime::shared_memory::SharedMemory;
use ou_sandbox::{DnsLookup, HttpBridge, SandboxRunner};
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

/// Written into the log of a run queued before its workflow was archived
/// (`WORKFLOW_ARCHIVED_BEFORE_RUN_MESSAGE`).
pub const WORKFLOW_ARCHIVED_BEFORE_RUN_MESSAGE: &str =
    "Workflow was archived before this run started, so it did not run.";
/// Written into the log of a run that was waiting when its workflow was
/// archived (`WORKFLOW_ARCHIVED_WHILE_WAITING_MESSAGE`).
pub const WORKFLOW_ARCHIVED_WHILE_WAITING_MESSAGE: &str =
    "Workflow was archived while it was waiting. Cancelling the run.";
/// The line a dry run's log opens with.
pub const DRY_RUN_STARTED_LINE: &str = "Dry run (simulated): evaluating triggers, conditions, branches, and templates without executing external side effects.";
/// Written into the log of a run of a workflow with no trigger to start from.
pub const NO_STEPS_TO_RUN_MESSAGE: &str = "This workflow has no components to execute. Please open the workflow and add a Trigger (e.g. a Manual trigger) along with at least one component connected to it.";
/// Written into the log of a waiting run whose resume state is gone (Node's
/// refusal to resume it).
pub const RESUME_STATE_NOT_FOUND_MESSAGE: &str = "Cannot resume workflow run: execution state not found. The run may have already completed or been cleaned up.";
/// Written into the log of a waiting run whose resume state cannot be read.
pub const RESUME_STATE_NOT_READ_MESSAGE: &str = "Cannot resume workflow run: what its steps found before the wait could not be read, so the steps after the wait did not run.";
/// Written into the log of a run that was waiting when its workflow was turned off.
pub const WORKFLOW_DISABLED_WHILE_WAITING_MESSAGE: &str =
    "Workflow was disabled while it was waiting. Cancelling the run.";
/// Written into the log of a run queued or sleeping when its project was blocked
/// (`WORKFLOW_PROJECT_BLOCKED_BEFORE_RUN_MESSAGE`).
pub const WORKFLOW_PROJECT_BLOCKED_BEFORE_RUN_MESSAGE: &str =
    "Workflow's project was blocked before this run finished, so it was cancelled.";
/// The refusal of a run of a workflow that is turned off (`WORKFLOW_TURNED_OFF_MESSAGE`).
pub const WORKFLOW_TURNED_OFF_MESSAGE: &str = "This workflow is turned off, so its trigger can't start it. Turn it on with the Enabled switch at the top of its Builder, then try again.";

/// The smallest `WORKFLOW_MAX_LOG_CHARS` and `WORKFLOW_MAX_RESUME_DATA_BYTES`
/// take; below it the default holds (Node's `getMaxWorkflowLogChars`).
pub const MIN_WORKFLOW_LIMIT: usize = 1024;

/// The most of what a run started with that its log keeps, in UTF-16 units of
/// its JSON (`MAX_TRIGGER_VALUES_LENGTH`).
pub const MAX_TRIGGER_VALUES_LENGTH: usize = 1024 * 1024;

/// A future boxed where it is made: the code it runs is compiled once, in
/// this crate, however many crates await it (an `async fn` is compiled again
/// in every crate that awaits it).
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Configuration for [`WorkflowEngine`].
#[derive(Debug, Clone)]
pub struct WorkflowEngineConfig {
    /// Global workflow timeout (`WorkflowTimeoutInMs`, default 120s).
    pub workflow_timeout_ms: u64,
    /// Per-script JS timeout (`WorkflowScriptTimeoutInMS`, default 5s).
    pub script_timeout_ms: u64,
    /// Maximum log characters retained via head+tail truncation (default 512 KiB).
    pub max_log_chars: usize,
    /// Maximum serialized `resumeData` bytes (default 1 MiB).
    pub max_resume_data_bytes: usize,
    /// How much memory what a run's steps returned and logged may take, in MB (512): the run
    /// keeps it until it ends.
    pub max_values_mb: usize,
    /// How much the settings of a step may come to once their placeholders are filled in, in MB
    /// (256).
    pub max_settings_mb: usize,
    /// What all runs of this process hold in memory together.
    pub shared_memory: &'static SharedMemory,
    /// SSRF egress policy for API components and JS sandbox.
    pub ssrf_policy: SsrfPolicy,
    /// Whether the metrics of the runs say which workflow ran ([`WORKFLOW_ATTRIBUTES_SETTING`]).
    pub names_workflows_in_metrics: bool,
}

/// The setting that has OneUptime's own metrics of a workflow's runs name the workflow (#14848).
/// Off unless an operator turns it on: each workflow of the server is then a series of its own.
pub const WORKFLOW_ATTRIBUTES_SETTING: &str = "OPENTELEMETRY_WORKFLOW_ATTRIBUTES";

/// The caps on a run's stored text (#14400): `WORKFLOW_MAX_LOG_CHARS` (the
/// characters of its log kept, its head and tail, default 512 KiB) and
/// `WORKFLOW_MAX_RESUME_DATA_BYTES` (what a sleeping run keeps to resume,
/// default 1 MiB). Each is a whole number of at least 1024, else its default
/// with a warning.
pub fn workflow_storage_limits(
    env: &ou_config::EnvSource,
    warnings: &mut Vec<ou_config::ConfigWarning>,
) -> (usize, usize) {
    let mut read = |key: &str, default: usize| {
        let value = env.parse_int(
            key,
            i64::try_from(default).unwrap_or(i64::MAX),
            Some(i64::try_from(MIN_WORKFLOW_LIMIT).unwrap_or(1024)),
            None,
            warnings,
        );
        usize::try_from(value).unwrap_or(default)
    };
    (
        read("WORKFLOW_MAX_LOG_CHARS", DEFAULT_MAX_WORKFLOW_LOG_CHARS),
        read(
            "WORKFLOW_MAX_RESUME_DATA_BYTES",
            WORKFLOW_MAX_RESUME_DATA_BYTES,
        ),
    )
}

impl WorkflowEngineConfig {
    /// Builds a [`WorkflowEngineConfig`] from `env` as [`Self::from_lookup`]
    /// does, with each setting it does not take in `warnings`.
    pub fn from_env(
        env: &ou_config::EnvSource,
        warnings: &mut Vec<ou_config::ConfigWarning>,
    ) -> Self {
        let (max_log_chars, max_resume_data_bytes) = workflow_storage_limits(env, warnings);
        Self {
            max_log_chars,
            max_resume_data_bytes,
            ..Self::from_lookup(|key| env.get(key).map(ToString::to_string))
        }
    }

    /// Builds a [`WorkflowEngineConfig`] reading `WORKFLOW_TIMEOUT_IN_MS`,
    /// `WORKFLOW_SCRIPT_TIMEOUT_IN_MS`, `WORKFLOW_MAX_LOG_CHARS`,
    /// `WORKFLOW_MAX_RESUME_DATA_BYTES`, [`WORKFLOW_ATTRIBUTES_SETTING`] and what webhooks may
    /// reach (`ou_notifications::custom_channel::webhook_ssrf_policy`) from `lookup`
    /// (`#14456` F3/F4, `#14459` F8, `#14400`).
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let parse_u64 = |key: &str, default: u64| {
            lookup(key)
                .and_then(|raw| raw.trim().parse::<u64>().ok())
                .filter(|&v| v > 0)
                .unwrap_or(default)
        };
        let workflow_timeout_ms = parse_u64("WORKFLOW_TIMEOUT_IN_MS", DEFAULT_WORKFLOW_TIMEOUT_MS)
            .min(LONGEST_WORKFLOW_TIMEOUT_MS);
        let script_timeout_ms =
            parse_u64("WORKFLOW_SCRIPT_TIMEOUT_IN_MS", DEFAULT_SCRIPT_TIMEOUT_MS);
        let ssrf_policy =
            ou_notifications::custom_channel::webhook_ssrf_policy_from_lookup(&lookup);
        let env = ou_config::EnvSource::from_pairs(
            [
                "WORKFLOW_MAX_LOG_CHARS",
                "WORKFLOW_MAX_RESUME_DATA_BYTES",
                WORKFLOW_ATTRIBUTES_SETTING,
            ]
            .into_iter()
            .filter_map(|key| lookup(key).map(|value| (key, value))),
        );
        let (max_log_chars, max_resume_data_bytes) = workflow_storage_limits(&env, &mut Vec::new());
        Self {
            workflow_timeout_ms,
            script_timeout_ms,
            max_log_chars,
            max_resume_data_bytes,
            max_values_mb: 512,
            max_settings_mb: MAX_SETTINGS_MB,
            shared_memory: &OF_ALL_RUNS,
            ssrf_policy,
            names_workflows_in_metrics: env.is_switch_on(WORKFLOW_ATTRIBUTES_SETTING),
        }
    }

    /// Builds a [`WorkflowEngineConfig`] from the current process environment.
    pub fn from_process_env() -> Self {
        Self::from_lookup(|k| std::env::var(k).ok())
    }
}

impl Default for WorkflowEngineConfig {
    fn default() -> Self {
        Self::from_process_env()
    }
}

/// Core DAG workflow execution engine.
#[derive(Debug)]
pub struct WorkflowEngine {
    /// Engine limits and SSRF config.
    pub config: WorkflowEngineConfig,
    /// Built-in + Schema-IR component registry.
    pub registry: Arc<ComponentRegistry>,
    /// Workflow & log persistence store.
    pub store: Arc<dyn WorkflowStore>,
    /// Durable workflow job queue.
    pub queue: Arc<dyn WorkflowQueue>,
    /// BaseModel record store.
    pub model_store: Arc<dyn BaseModelStore>,
    /// Human-in-the-loop approval store.
    pub approval_store: Arc<ApprovalStore>,
    /// External/domain integration backend.
    pub integration_backend: Arc<dyn IntegrationBackend>,
    /// JS sandbox runner (`ou-sandbox`).
    pub sandbox_runner: SandboxRunner,
    /// Optional custom HTTP bridge for JS sandbox `axios`.
    pub sandbox_http_bridge: Option<Arc<dyn HttpBridge>>,
    /// DNS resolver for HTTP/API components.
    pub dns_lookup: Arc<dyn DnsLookup>,
    /// JIT OAuth 2.0 token refresher.
    pub oauth_refresher: Arc<dyn OAuth2TokenRefresher>,
    /// What a trial without a card is held back from (`ou_db_pg::trial_features`): a run of a
    /// workflow with a step that runs code or calls out. Nothing unless the server sets it
    /// ([`WorkflowEngine::with_trial_gate`]).
    pub trial_gate: Arc<dyn TrialFeatureGate>,
}

/// What a production [`WorkflowEngine`] is built from ([`WorkflowEngine::new`]): every part
/// that talks to the world, none with a default.
#[derive(Debug)]
pub struct WorkflowEngineParts {
    /// Engine limits and SSRF config.
    pub config: WorkflowEngineConfig,
    /// Workflow & log persistence store.
    pub store: Arc<dyn WorkflowStore>,
    /// Durable workflow job queue.
    pub queue: Arc<dyn WorkflowQueue>,
    /// BaseModel record store.
    pub model_store: Arc<dyn BaseModelStore>,
    /// Human-in-the-loop approval store.
    pub approval_store: Arc<ApprovalStore>,
    /// External/domain integration backend.
    pub integration_backend: Arc<dyn IntegrationBackend>,
    /// The OAuth 2.0 variables' token refresher.
    pub oauth_refresher: Arc<dyn OAuth2TokenRefresher>,
}

impl WorkflowEngine {
    /// The engine a server runs, on `parts`, with the built-in components, the JS sandbox
    /// and the system's DNS.
    pub fn new(parts: WorkflowEngineParts) -> Self {
        Self {
            config: parts.config,
            registry: Arc::new(ComponentRegistry::new()),
            store: parts.store,
            queue: parts.queue,
            model_store: parts.model_store,
            approval_store: parts.approval_store,
            integration_backend: parts.integration_backend,
            sandbox_runner: SandboxRunner::new(),
            sandbox_http_bridge: None,
            dns_lookup: default_dns_lookup(),
            oauth_refresher: parts.oauth_refresher,
            trial_gate: Arc::new(NothingHeldBack),
        }
    }

    /// The same engine, holding a trial without a card back from running a workflow with a
    /// step that runs code or calls out, as `gate` says (`ou_db_pg::trial_features`).
    #[must_use]
    pub fn with_trial_gate(mut self, gate: Arc<dyn TrialFeatureGate>) -> Self {
        self.trial_gate = gate;
        self
    }

    /// Creates an engine wired with in-memory defaults, for tests: its OAuth 2.0 refresher
    /// fails every request, and its integrations are recorded rather than made.
    #[cfg(any(test, feature = "testkit"))]
    pub fn in_memory(store: Arc<dyn WorkflowStore>, queue: Arc<dyn WorkflowQueue>) -> Self {
        Self {
            config: WorkflowEngineConfig::default(),
            registry: Arc::new(ComponentRegistry::new()),
            store,
            queue,
            model_store: Arc::new(crate::components::InMemoryBaseModelStore::default()),
            approval_store: Arc::new(ApprovalStore::default()),
            integration_backend: Arc::new(crate::components::RecordingIntegrationBackend::default()),
            sandbox_runner: SandboxRunner::new(),
            sandbox_http_bridge: None,
            dns_lookup: default_dns_lookup(),
            oauth_refresher: Arc::new(NoopOAuth2Refresher),
            trial_gate: Arc::new(NothingHeldBack),
        }
    }

    /// Executes (or resumes) a workflow run according to `req` and persists the resulting
    /// `WorkflowLogRecord`.
    pub fn execute(
        &self,
        req: ExecuteWorkflowRequest,
    ) -> BoxFuture<'_, Result<WorkflowLogRecord, WorkflowError>> {
        self.execute_job(req, RunJob::default())
    }

    /// [`Self::execute`], as the queue's `job` for the run asks for it.
    pub(crate) fn execute_job(
        &self,
        req: ExecuteWorkflowRequest,
        job: RunJob,
    ) -> BoxFuture<'_, Result<WorkflowLogRecord, WorkflowError>> {
        Box::pin(async move {
            let mode = if req.is_dry_run {
                "dry_run"
            } else if req.is_test_run {
                "test_run"
            } else {
                "live"
            };
            let started = Instant::now();
            let mut seen = RunSeen {
                workflow_id: req.workflow_id.clone(),
                ..RunSeen::default()
            };
            let ran = self.run_request(req, job, &mut seen).await;
            let names_workflow = self.config.names_workflows_in_metrics;
            count_workflow_run(&ran, &seen, mode, names_workflow, started);
            if let Some(log) = ran.as_ref().ok().filter(|_| !seen.is_cancelled) {
                self.store.note_end_of_run(log).await;
            }
            ran
        })
    }

    /// Records a person's decision on an approval request
    /// (`WorkflowApprovalStore.recordDecision`) and, once the request is
    /// decided, queues its run to resume at once, as the resumer Node's
    /// workflow service registers does. As there, a resume that cannot be
    /// queued is logged, not returned: the decision stands, and the run
    /// resumes when its wait ends. The messages that asked for the decision
    /// say how the request stands from then on.
    pub fn decide_approval<'a>(
        &'a self,
        decision: ApprovalDecision<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<ApprovalRecord, WorkflowError>> + Send + 'a>> {
        Box::pin(self.record_approval_decision(decision))
    }

    async fn record_approval_decision(
        &self,
        decision: ApprovalDecision<'_>,
    ) -> Result<ApprovalRecord, WorkflowError> {
        let now = Utc::now();
        let record = self.approval_store.record_decision(&decision, now).await?;
        if matches!(
            record.status,
            ApprovalStatus::Approved | ApprovalStatus::Dismissed
        ) {
            if let Err(err) = self.queue_approval_resume(&record, now).await {
                let log_id = &record.workflow_log_id;
                tracing::error!("Could not queue the resume of workflow log {log_id}: {err}");
            }
        }
        redraw_messages(&self.approval_store, &self.integration_backend, &record);
        Ok(record)
    }

    /// The request `approval_id` of `project_id` for whoever comes to it from a message that asks
    /// for a decision: none when it is no longer kept. One whose time ran out is marked so, and
    /// where nothing is left to decide the messages that still ask say what happened.
    pub async fn approval_asked_about(
        &self,
        project_id: &str,
        approval_id: &str,
    ) -> Result<Option<ApprovalRecord>, WorkflowError> {
        let record = self
            .approval_store
            .mark_expired_if_pending(project_id, approval_id, Utc::now())
            .await?;
        if let Some(record) = &record {
            if !record.status.is_actionable() {
                redraw_messages(&self.approval_store, &self.integration_backend, record);
            }
        }
        Ok(record)
    }

    /// `QueueWorkflow.addResumeJobToQueue`, with the run's own test-run flag
    /// (Node's resumed run reads it from its log).
    async fn queue_approval_resume(
        &self,
        record: &ApprovalRecord,
        now: DateTime<Utc>,
    ) -> Result<(), WorkflowError> {
        let log = self.store.get_log(&record.workflow_log_id).await?;
        let is_test_run = log.as_ref().is_some_and(|log| log.is_test_run);
        let run_only_component_id = log
            .as_ref()
            .and_then(|log| log.step_trace.single_step_component_id.clone());
        let resume_state = log
            .as_ref()
            .and_then(|log| log.resume_data.as_ref())
            .and_then(|data| ResumeState::try_from(data.clone()).ok());
        let record_trigger_chain = resume_state
            .as_ref()
            .map(|state| state.record_trigger_chain.clone())
            .unwrap_or_default();
        let fail_on_unresolved_references = resume_state
            .as_ref()
            .is_some_and(|state| state.fail_on_unresolved_references);
        let status = match record.status {
            ApprovalStatus::Dismissed => "dismissed",
            _ => "approved",
        };
        self.queue
            .enqueue(QueuedWorkflowJob {
                request: ExecuteWorkflowRequest {
                    workflow_id: record.workflow_id.clone(),
                    workflow_log_id: Some(record.workflow_log_id.clone()),
                    data: JsObject::new().into(),
                    is_test_run,
                    is_dry_run: false,
                    call_chain: Vec::new(),
                    record_trigger_chain,
                    run_only_component_id,
                    pinned_step_outputs: BTreeMap::new(),
                    resume_state: None,
                    started_by_user_id: None,
                    caller_run_as: None,
                    timeout_ms: None,
                    fail_on_unresolved_references,
                },
                delay_ms: 0,
                idempotency_key: Some(format!(
                    "{}-resume-approval-{status}-{}",
                    record.workflow_log_id,
                    now.timestamp_millis()
                )),
                is_resume: true,
            })
            .await
    }
}

/// What a run's log keeps of what the run started with, to run it again
/// (Node's `getRunAgainColumns`): nothing for a test of one step, or for
/// values whose JSON is longer than `MAX_TRIGGER_VALUES_LENGTH`.
pub(super) fn kept_trigger_values(req: &ExecuteWorkflowRequest) -> JsValue {
    if req.run_only_component_id.is_some() {
        return JsValue::Null;
    }
    // `returnValues || {}`
    let values = if crate::js::is_truthy(&req.data) {
        req.data.clone()
    } else {
        JsObject::new().into()
    };
    if crate::js::utf16_len(&js_json::stringify(&values)) > MAX_TRIGGER_VALUES_LENGTH {
        JsValue::Null
    } else {
        values
    }
}

/// What a run shows of itself beside its log.
#[derive(Debug, Default)]
struct RunSeen {
    /// Its workflow, by id, and by name once it is read.
    workflow_id: String,
    workflow_name: String,
    /// Whether it did not go on: its workflow or project may not run, or another job had it.
    is_cancelled: bool,
}

/// A workflow run counted in OneUptime's own metrics, as Node's `RunWorkflow` counted each
/// (`recordWorkflowRunMetric`): by `outcome` (`success`, `error`, `timeout`, `suspended` while it
/// waits, `cancelled` for a run that did not go on) and `mode` (`live`, `dry_run`, `test_run`),
/// and by its workflow where an operator asks for it ([`WORKFLOW_ATTRIBUTES_SETTING`]).
fn count_workflow_run(
    ran: &Result<WorkflowLogRecord, WorkflowError>,
    seen: &RunSeen,
    mode: &str,
    names_workflow: bool,
    started: Instant,
) {
    let outcome = match ran {
        Ok(_) if seen.is_cancelled => "cancelled",
        Ok(log) => match log.workflow_status {
            WorkflowStatus::Success => "success",
            WorkflowStatus::Error => "error",
            WorkflowStatus::Timeout => "timeout",
            WorkflowStatus::Waiting => "suspended",
            WorkflowStatus::Scheduled
            | WorkflowStatus::Running
            | WorkflowStatus::WorkflowCountExceeded
            | WorkflowStatus::NotScheduled => "cancelled",
        },
        Err(_) => "error",
    };
    let mut attributes = vec![("outcome", outcome), ("mode", mode)];
    if names_workflow {
        attributes.push(("workflow.id", &seen.workflow_id));
        attributes.push(("workflow.name", &seen.workflow_name));
    }
    automation::record(
        &automation::WORKFLOW_RUN_COUNT,
        &automation::WORKFLOW_RUN_DURATION,
        started.elapsed().as_secs_f64() * 1000.0,
        &attributes,
    );
}

/// A component run counted in OneUptime's own metrics (`recordWorkflowComponentMetric`): by its
/// id, as Node cut it, and `outcome`: `error` when it failed or went out of its error port.
pub(super) fn count_workflow_component<E>(
    component_id: &str,
    ran: &Result<crate::components::ComponentRunOutcome, E>,
    started: Instant,
) {
    let outcome = match ran {
        Ok(outcome) if outcome.execute_port != "error" => "success",
        _ => "error",
    };
    let component = automation::bounded_name(component_id);
    automation::record(
        &automation::WORKFLOW_COMPONENT_COUNT,
        &automation::WORKFLOW_COMPONENT_DURATION,
        started.elapsed().as_secs_f64() * 1000.0,
        &[
            ("workflow.component.id", component.as_str()),
            ("outcome", outcome),
        ],
    );
}

/// Node's refusal of a step whose component it does not have.
pub(crate) fn unknown_component_message(component_id: &str) -> String {
    format!("Component {component_id} not found")
}
