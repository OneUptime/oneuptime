//! Complete static built-in workflow component catalog (all 44 static components across
//! Triggers, Control Flow, HTTP/API, JavaScript, Messaging/On-Call, and Data/AI/Integrations)
//! PLUS dynamic BaseModel triggers and CRUD actions generated straight from `ou-schema-ir`.

use crate::principal::RunPrincipal;
use crate::record_attachments::RecordAttachments;
use crate::run_memory::RunMemory;
use crate::step_log::StepLog;
use crate::types::{IncidentSeveritySummary, WorkflowError};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_base_api::MarkdownFiles;
use ou_config::js_json::{JsObject, JsValue};
use ou_config::TextRoom;
use ou_http_kit::SsrfPolicy;
use ou_sandbox::{DnsLookup, HttpBridge, SandboxRunner, TokioDnsLookup};
use ou_schema_ir::{pg_tables, PgTableDescriptor};
#[cfg(any(test, feature = "testkit"))]
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Debug};
use std::sync::Arc;
use uuid::Uuid;

pub use crate::approval::{
    ApprovalDecision, ApprovalMessage, ApprovalRecord, ApprovalStatus, ApprovalStore,
};
pub use crate::base_model::base_model_descriptors_for_table;

mod descriptors;
#[cfg(any(test, feature = "testkit"))]
mod in_memory_store;
#[cfg(test)]
mod run_as_tests;

pub use descriptors::static_builtin_descriptors;
#[cfg(any(test, feature = "testkit"))]
pub use in_memory_store::InMemoryBaseModelStore;

/// Maximum response size for HTTP/API workflow components (`10 MiB`).
pub const API_COMPONENT_MAX_RESPONSE_BYTES: usize = 10 * 1024 * 1024;
/// How much text a step may make of its settings, in MB.
const MAX_MADE_MB: usize = 256;
/// Default `ForEach` item cap (`100`).
pub const FOREACH_DEFAULT_MAX_ITEMS: usize = 100;
/// Hard `ForEach` item cap (`1,000`).
pub const FOREACH_HARD_MAX_ITEMS: usize = 1_000;
/// Maximum regex pattern length for `TransformData`.
pub const TRANSFORM_MAX_REGEX_PATTERN_LEN: usize = 256;
/// Maximum regex input length for `TransformData`.
pub const TRANSFORM_MAX_REGEX_INPUT_LEN: usize = 100_000;
/// Tables whose private records (and child records linked to them) are NEVER visible
/// to workflow triggers or BaseModel CRUD steps (`WorkflowPrivateRecords.ts`).
pub const PRIVATE_RECORD_TABLES: &[&str] = &[
    "Incident",
    "Alert",
    "IncidentEpisode",
    "AlertEpisode",
    "IncidentInternalNote",
    "IncidentPublicNote",
    "IncidentStateTimeline",
    "IncidentOwnerUser",
    "IncidentOwnerTeam",
    "AlertInternalNote",
    "AlertStateTimeline",
    "AlertOwnerUser",
    "AlertOwnerTeam",
    "IncidentEpisodeInternalNote",
    "IncidentEpisodePublicNote",
    "IncidentEpisodeStateTimeline",
    "AlertEpisodeInternalNote",
    "AlertEpisodeStateTimeline",
];

/// The column an incident keeps its template in, which OneUptime alone writes.
pub(crate) const TEMPLATE_COLUMN: &str = "createdIncidentTemplateId";

/// Exact refusal sentence emitted when a workflow touches a private incident, alert, or episode.
pub const WORKFLOW_PRIVATE_RECORDS_SENTENCE: &str =
    "Workflows don't act on private incidents, alerts or episodes, or on anything that belongs to one.";

/// Formats the canonical refusal message for a private record (`WorkflowPrivateRecords.ts`).
pub fn workflow_private_record_refusal(singular_name: &str) -> String {
    format!(
        "This {} was not found, or it is private or part of a private record. {WORKFLOW_PRIVATE_RECORDS_SENTENCE}",
        singular_name.to_lowercase()
    )
}

/// Converts a PascalCase table name to kebab-case identically to TS `Text.pascalCaseToDashes`.
pub fn pascal_case_to_dashes(word: &str) -> String {
    let mut temp = String::with_capacity(word.len() + 8);
    for ch in word.chars() {
        if ch.is_ascii_uppercase() {
            temp.push('-');
            temp.push(ch.to_ascii_lowercase());
        } else if ch == ' ' {
            temp.push('-');
        } else {
            temp.push(ch);
        }
    }
    let trimmed = temp.strip_prefix('-').unwrap_or(&temp);
    let trimmed = trimmed.strip_suffix('-').unwrap_or(trimmed);
    trimmed.to_ascii_lowercase().trim().to_string()
}

/// Component category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ComponentCategory {
    /// Entry-point workflow trigger.
    Trigger,
    /// Control flow and orchestration step.
    ControlFlow,
    /// Outbound HTTP / REST API step.
    Api,
    /// Custom JavaScript execution step.
    CustomCode,
    /// Messaging and On-Call paging step.
    MessagingAndOnCall,
    /// Data transformation, AI, and external integration step.
    DataAiAndIntegrations,
    /// Dynamic BaseModel trigger generated from `ou-schema-ir`.
    BaseModelTrigger,
    /// Dynamic BaseModel CRUD action generated from `ou-schema-ir`.
    BaseModelAction,
}

/// Metadata descriptor for a registered workflow component.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComponentDescriptor {
    /// Component ID (e.g. `"webhook"`, `"if-else"`, `"incident-on-create"`, `"incident-create-one"`).
    pub id: String,
    /// Human-readable title.
    pub title: String,
    /// Category.
    pub category: ComponentCategory,
    /// Whether this component is a trigger.
    pub is_trigger: bool,
    /// Whether this component is pure/read-only and executes for real during dry runs.
    pub is_dry_run_executable: bool,
    /// Output port IDs declared by this component.
    pub out_ports: Vec<String>,
    /// Argument IDs treated as JSON / Query / Select documents (`JSONValueSlots`).
    pub json_argument_ids: Vec<String>,
    /// Argument IDs whose values are sensitive and must be redacted in logs.
    pub sensitive_argument_ids: Vec<String>,
    /// Return-value field IDs whose values are sensitive and carried via `SensitiveValues`.
    pub sensitive_return_value_ids: Vec<String>,
    /// Argument IDs that accept empty substitution when a referenced path has no value
    /// (`takesEmptyValues` in `EmptyValues.ts`: non-table components whose argument input type
    /// is in `SETTINGS_THAT_TAKE_EMPTY_VALUES`).
    #[serde(default)]
    pub empty_value_argument_ids: Vec<String>,
    /// Backing PostgreSQL table name for dynamic BaseModel components.
    pub table_name: Option<String>,
}

impl ComponentDescriptor {
    /// Whether `arg_id` on this component resolves empty/null references to blank text
    /// (`takesEmptyValues` in `EmptyValues.ts`). BaseModel steps (`table_name.is_some()`) and
    /// non-text/URL/JavaScript/number/ID settings keep unresolved references as literal text so
    /// database steps stop via `assert_ids_are_resolved` rather than matching `null`.
    pub fn takes_empty_values(&self, arg_id: &str) -> bool {
        self.table_name.is_none() && self.empty_value_argument_ids.iter().any(|id| id == arg_id)
    }

    /// Whether the step reads the text of `arg_id` as JSON itself, where a list or an object is
    /// written in it. The arguments in `json_argument_ids` are read before the step gets them.
    /// `arguments` are the step's own.
    pub(crate) fn reads_json_text(&self, arg_id: &str, arguments: &Map<String, Value>) -> bool {
        match (self.id.as_str(), arg_id) {
            // The headers of an API step, and the records of a Create Many step.
            (_, "request-headers" | "json-array")
            | ("for-each", "items")
            | ("switch", "cases")
            | ("text-to-json", "text") => true,
            ("transform-data", "input") => {
                let operation = arguments.get("operation").and_then(Value::as_str);
                operation.is_some_and(|operation| operation.trim().eq_ignore_ascii_case("join"))
            }
            _ => false,
        }
    }
}

/// Result returned by executing one workflow component.
#[derive(Clone)]
pub struct ComponentRunOutcome {
    /// Output values stored under `local.components.<nodeId>.returnValues`.
    pub return_values: JsValue,
    /// Active output port ID to follow in the DAG.
    pub execute_port: String,
    /// Optional human-readable explanation for why this port was taken.
    pub execute_port_reason: Option<String>,
    /// Non-zero suspension delay in milliseconds (`Sleep` / `RequestApproval`).
    pub suspend_for_ms: Option<u64>,
    /// When `true`, resuming re-enters the current node (`RequestApproval`).
    pub reenter_current_component_on_resume: bool,
}

impl fmt::Debug for ComponentRunOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let return_keys = self.return_values.as_object().map(JsObject::keys);
        f.debug_struct("ComponentRunOutcome")
            .field("execute_port", &self.execute_port)
            .field("execute_port_reason", &self.execute_port_reason)
            .field("suspend_for_ms", &self.suspend_for_ms)
            .field(
                "reenter_current_component_on_resume",
                &self.reenter_current_component_on_resume,
            )
            .field("return_value_keys", &return_keys)
            .field("return_values", &"[REDACTED]")
            .finish()
    }
}

impl ComponentRunOutcome {
    /// Helper for a normal immediate transition to `port`.
    pub fn ok(port: impl Into<String>, return_values: impl Into<JsValue>) -> Self {
        Self {
            return_values: return_values.into(),
            execute_port: port.into(),
            execute_port_reason: None,
            suspend_for_ms: None,
            reenter_current_component_on_resume: false,
        }
    }
}

/// Callback interface for invoking a child workflow from the `workflow-run` component.
#[async_trait]
pub trait ChildWorkflowInvoker: Send + Sync + Debug {
    /// Queues `target_workflow_id` to run with `payload`, or says why not.
    async fn invoke_child(
        &self,
        target_workflow_id: &str,
        payload: JsValue,
    ) -> Result<(), WorkflowError>;
}

/// Backend interface for messaging, on-call, AI, runbooks, attachments, and integrations.
#[async_trait]
pub trait IntegrationBackend: Send + Sync + Debug {
    /// Executes an external/domain side-effect component (email, Slack, Teams, Discord,
    /// Telegram, IRC, Mattermost, Page*, RunbookRun, AIGenerateText, VerifyProductionHealth,
    /// GetFilesFromMarkdown, GetAttachmentsFromRecord, *FromAnotherTool, OpenStack, Zabbix).
    async fn execute_integration(
        &self,
        component_id: &str,
        project_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, WorkflowError>;

    /// Full step-level execution hook with access to [`ComponentRunContext`] (model store,
    /// principal, workflow metadata, logs, and remaining execution budget) so multi-port
    /// integrations (`opened`/`updated`/`unchanged`, `healthy`/`regressed`, `out`/`success`/`error`)
    /// can return their exact [`ComponentRunOutcome`].
    ///
    /// Defaults to delegating to [`Self::execute_integration`] so recording/stub backends only
    /// need to implement one method.
    async fn execute_step(
        &self,
        component_id: &str,
        args: &Map<String, Value>,
        ctx: &mut ComponentRunContext<'_>,
    ) -> Result<ComponentRunOutcome, WorkflowError> {
        let done_port = if component_id == "runbook-run" {
            "out"
        } else {
            "success"
        };
        match self
            .execute_integration(component_id, ctx.project_id, args)
            .await
        {
            Ok(answer) => Ok(ComponentRunOutcome::ok(done_port, answer)),
            Err(err) => {
                let error = err.to_string();
                ctx.logs.push(format!("{component_id} failed: {error}"));
                Ok(ComponentRunOutcome::ok("error", json!({ "error": error })))
            }
        }
    }
}

/// In-memory recording `IntegrationBackend` used in tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Default)]
pub struct RecordingIntegrationBackend {
    /// Recorded calls `(component_id, project_id, args)`.
    pub calls: Mutex<Vec<(String, String, Value)>>,
    /// Optional canned responses keyed by `component_id`.
    pub canned_responses: Mutex<BTreeMap<String, Value>>,
}

#[cfg(any(test, feature = "testkit"))]
impl fmt::Debug for RecordingIntegrationBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let calls_guard = self.calls.lock();
        let summaries: Vec<(&str, &str)> = calls_guard
            .iter()
            .map(|(cid, pid, _)| (cid.as_str(), pid.as_str()))
            .collect();
        let canned_guard = self.canned_responses.lock();
        let canned_keys: Vec<&String> = canned_guard.keys().collect();
        f.debug_struct("RecordingIntegrationBackend")
            .field("calls", &summaries)
            .field("call_args", &"[REDACTED]")
            .field("canned_response_keys", &canned_keys)
            .field("canned_responses", &"[REDACTED]")
            .finish()
    }
}

#[cfg(any(test, feature = "testkit"))]
impl RecordingIntegrationBackend {
    /// Configures a canned return value for `component_id`.
    pub fn set_response(&self, component_id: impl Into<String>, value: Value) {
        self.canned_responses
            .lock()
            .insert(component_id.into(), value);
    }

    /// Returns a snapshot of recorded integration invocations.
    pub fn recorded_calls(&self) -> Vec<(String, String, Value)> {
        self.calls.lock().clone()
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl IntegrationBackend for RecordingIntegrationBackend {
    async fn execute_integration(
        &self,
        component_id: &str,
        project_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        self.calls.lock().push((
            component_id.to_string(),
            project_id.to_string(),
            Value::Object(args.clone()),
        ));
        if let Some(resp) = self.canned_responses.lock().get(component_id) {
            return Ok(resp.clone());
        }
        Ok(json!({
            "componentId": component_id,
            "delivered": true
        }))
    }
}

/// Arguments for [`BaseModelStore::update_many_merging_custom_fields`].
#[derive(Debug, Clone, Copy)]
pub struct CustomFieldMergeUpdate<'a> {
    /// Target PostgreSQL table name.
    pub table_name: &'a str,
    /// Executing workflow principal.
    pub principal: &'a RunPrincipal,
    /// Query filter matching records to update.
    pub query: &'a Map<String, Value>,
    /// Patch columns to write on each matched record.
    pub data: &'a Map<String, Value>,
    /// Custom-field entries merged into each record's existing `customFields` JSON object.
    pub written_custom_fields: &'a Map<String, Value>,
    /// Number of matched rows to skip.
    pub skip: usize,
    /// Maximum number of matched rows to update.
    pub limit: usize,
}

/// What records are looked for by ([`BaseModelStore::find_called`]), every ID and name of it in
/// lower case.
#[derive(Debug, Clone, Copy)]
pub struct CalledAnyOf<'a> {
    /// The records with one of these IDs.
    pub ids: &'a [String],
    /// And those with one of these names, addresses or identifiers.
    pub names: &'a [String],
    /// The columns whose whole text, in any case, is one of `names`.
    pub texts: &'a [&'a str],
    /// The columns holding values separated by commas, one of which is one of `names`.
    pub lists: &'a [&'a str],
}

/// The members of a project among the people named by ID or email address.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NamedMembers {
    /// Their user IDs, each once, in the order they were named.
    pub user_ids: Vec<String>,
    /// The IDs and addresses that are no member's, as they were named.
    pub unknown: Vec<String>,
}

impl NamedMembers {
    /// Those of `named` whose user ID `member` answers, given the ID or the address.
    pub(crate) fn among<'a>(
        named: impl Iterator<Item = &'a String>,
        member: impl Fn(&str) -> Option<String>,
    ) -> Self {
        let mut members = Self::default();
        let mut seen = BTreeSet::new();
        for name in named {
            match member(name) {
                Some(id) if seen.insert(id.clone()) => members.user_ids.push(id),
                Some(_) => {}
                None => members.unknown.push(name.clone()),
            }
        }
        members
    }
}

/// What a store that keeps no files says when it is asked for some: never that there are none.
fn no_files_stored() -> WorkflowError {
    WorkflowError::Internal("The files of records are not stored here.".to_string())
}

/// Abstract data store backing dynamic BaseModel triggers and CRUD workflow steps.
#[async_trait]
pub trait BaseModelStore: Send + Sync + Debug {
    /// Returns `true` if `record_id` in `table_name` is a private incident/alert/episode
    /// or belongs to one.
    async fn is_private_record(&self, table_name: &str, record_id: &str) -> bool;

    /// Creates one record in `table_name` in the run's project, as the run's caller.
    async fn create_one(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        data: Map<String, Value>,
    ) -> Result<Value, WorkflowError>;

    /// Finds records in `table_name` matching `query` in the run's project, as the run's
    /// caller (excluding private records). When `select` is `Some`, loads the requested
    /// scalar columns and relation sub-selects (`m2o`/`m2m`) subject to per-column RBAC;
    /// when `None`, loads all readable scalar columns.
    async fn find_many(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        select: Option<&Map<String, Value>>,
        limit: usize,
    ) -> Result<Vec<Value>, WorkflowError>;

    /// The records of `table_name` in the run's project that `called` names, as the run's
    /// caller reads them. A caller who may not read the table, or whose plan does not include
    /// it, is refused with [`WorkflowError::NotAuthorized`]. A store may answer more records
    /// than those named, archived ones too: whoever asks holds each to what it asked for.
    async fn find_called(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        _called: &CalledAnyOf<'_>,
    ) -> Result<Vec<Value>, WorkflowError> {
        self.find_many(table_name, principal, &Map::new(), None, usize::MAX)
            .await
    }

    /// Updates up to `limit` of the records in `table_name` that match `query`, after the first
    /// `skip`, in the run's project, as the run's caller: records it may not change are not among
    /// them. Returns how many it changed.
    async fn update_many(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        data: &Map<String, Value>,
        skip: usize,
        limit: usize,
    ) -> Result<usize, WorkflowError>;

    /// Deletes up to `limit` of the records in `table_name` that match `query`, after the first
    /// `skip`, in the run's project, as the run's caller, all in one delete. Returns how many went.
    async fn delete_many(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        skip: usize,
        limit: usize,
    ) -> Result<usize, WorkflowError>;

    /// How many of the records that match `query` a delete by it leaves, whatever its limit: a
    /// timeline always keeps some (`ou_db_pg::rows_kept`).
    async fn count_kept_on_delete(
        &self,
        _table_name: &str,
        _principal: &RunPrincipal,
        _query: &Map<String, Value>,
    ) -> Result<u64, WorkflowError> {
        Ok(0)
    }

    /// Lists `IncidentSeverity` records in `project_id` ordered by `order` ascending
    /// (as root, matching `HuntressWorkflowTrigger.getIncidentSeverityId`).
    async fn list_project_incident_severities(
        &self,
        _project_id: &str,
    ) -> Result<Vec<IncidentSeveritySummary>, WorkflowError> {
        Ok(Vec::new())
    }

    /// Creates one record in `table_name` with what its hooks are handed beside it: the owners to
    /// add (`ownerUsers`, `ownerTeams`), and the template an incident is declared from
    /// (`createdIncidentTemplateId`), which those hooks apply. Defaults to [`Self::create_one`].
    async fn create_one_with_misc(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        data: Map<String, Value>,
        _misc_data_props: Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        self.create_one(table_name, principal, data).await
    }

    /// Updates matching records while merging `written_custom_fields` into each record's existing
    /// `customFields` JSON object (`#4469`), preserving every other custom field key. Returns how
    /// many it changed, and says in `logs` what the run's log is to say of it.
    async fn update_many_merging_custom_fields(
        &self,
        req: CustomFieldMergeUpdate<'_>,
        _logs: &mut StepLog,
    ) -> Result<usize, WorkflowError> {
        let CustomFieldMergeUpdate {
            table_name,
            principal,
            query,
            data,
            written_custom_fields,
            skip,
            limit,
        } = req;
        let fetch_limit = skip.saturating_add(limit);
        let found = self
            .find_many(table_name, principal, query, None, fetch_limit)
            .await?;
        let mut updated = 0;
        for rec in found.into_iter().skip(skip).take(limit) {
            let Some(id) = rec.get("_id").cloned() else {
                continue;
            };
            let mut merged_cf = rec
                .get("customFields")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            merged_cf.extend(written_custom_fields.clone());
            let mut row_patch = data.clone();
            row_patch.insert("customFields".to_string(), Value::Object(merged_cf));
            let by_id = Map::from_iter([("_id".to_string(), id)]);
            updated += self
                .update_many(table_name, principal, &by_id, &row_patch, 0, 1)
                .await?;
        }
        Ok(updated)
    }

    /// The project's members among the people with these user IDs and email addresses: the
    /// owners a Create One step names, and whom a Page Users step pages.
    async fn resolve_project_member_user_ids(
        &self,
        _project_id: &str,
        user_ids: &[String],
        emails: &[String],
    ) -> Result<NamedMembers, WorkflowError> {
        Ok(NamedMembers {
            user_ids: user_ids.to_vec(),
            unknown: emails.to_vec(),
        })
    }

    /// The pictures the Markdown of `table`'s record `record_id` shows, as the run's caller may
    /// have them. A record they do not reach is not found. A store without files fails.
    async fn markdown_files(
        &self,
        _table: &'static PgTableDescriptor,
        _principal: &RunPrincipal,
        _record_id: Uuid,
    ) -> Result<MarkdownFiles, WorkflowError> {
        Err(no_files_stored())
    }

    /// The files `table`'s record `record_id` holds, as the run's caller may have them. A record
    /// they do not reach is not found. A store without files fails.
    async fn attachments(
        &self,
        _table: &'static PgTableDescriptor,
        _principal: &RunPrincipal,
        _record_id: Uuid,
    ) -> Result<RecordAttachments, WorkflowError> {
        Err(no_files_stored())
    }

    /// Finds an existing `Label` in `project_id` matching `label_name` (case-insensitively,
    /// trimmed) or creates one with a deterministic distinct color (as root, matching
    /// `LabelService.findOrCreateLabelsByNames`).
    async fn find_or_create_project_label(
        &self,
        _project_id: &str,
        _label_name: &str,
    ) -> Result<Option<String>, WorkflowError> {
        Ok(None)
    }
}

/// Execution context handed to each component by `WorkflowEngine`.
#[derive(Debug)]
pub struct ComponentRunContext<'a> {
    /// Owning project ID.
    pub project_id: &'a str,
    /// Running workflow ID.
    pub workflow_id: &'a str,
    /// The running workflow's name, when it has one.
    pub workflow_name: Option<&'a str>,
    /// Running `WorkflowLog` ID.
    pub workflow_log_id: &'a str,
    /// Current node instance ID.
    pub node_id: &'a str,
    /// Whether the run waited at this step and comes back to it. A step that comes after a wait
    /// has not run yet.
    pub is_resume: bool,
    /// Optional user ID who started the workflow.
    pub started_by_user_id: Option<&'a str>,
    /// Remaining wall-clock milliseconds on the workflow budget.
    pub remaining_workflow_ms: u64,
    /// Configured per-script JS timeout in milliseconds.
    pub script_timeout_ms: u64,
    /// The step's settings as they are saved, before any `{{...}}` in them is filled in, when
    /// they are known (Node's `configuredArguments`).
    pub configured_arguments: Option<&'a Map<String, Value>>,
    /// Current UTC timestamp.
    pub now: DateTime<Utc>,
    /// SSRF policy applied by HTTP/API and JS sandbox components.
    pub ssrf_policy: &'a SsrfPolicy,
    /// DNS resolver used by HTTP/API components.
    pub dns_lookup: Arc<dyn DnsLookup>,
    /// Optional custom `HttpBridge` for JS sandbox `axios`.
    pub sandbox_http_bridge: Option<Arc<dyn HttpBridge>>,
    /// Sandbox runner for `javascript` & `javascript-check`.
    pub sandbox_runner: &'a SandboxRunner,
    /// Who the run's steps act as.
    pub principal: &'a RunPrincipal,
    /// BaseModel store for dynamic triggers and CRUD steps.
    pub model_store: Arc<dyn BaseModelStore>,
    /// Approval store for `request-approval`.
    pub approval_store: Arc<ApprovalStore>,
    /// Integration backend for messaging, on-call, AI, runbooks, and external integrations.
    pub integration_backend: Arc<dyn IntegrationBackend>,
    /// Child workflow invoker for `workflow-run`.
    pub child_invoker: Arc<dyn ChildWorkflowInvoker>,
    /// Log sink collecting step log lines.
    pub logs: &'a mut StepLog,
    /// What the run holds in memory.
    pub memory: &'a RunMemory,
}

/// Runs a step that only makes values of its settings, in as much room as it needs.
async fn run_in_room(
    args: &JsObject,
    ctx: &mut ComponentRunContext<'_>,
    step: fn(&JsObject, &mut StepLog, &TextRoom) -> ComponentRunOutcome,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let run = |room: &TextRoom| {
        let mut logs = StepLog::default();
        (step(args, &mut logs, room), logs)
    };
    let (outcome, logs) = ctx.memory.make(MAX_MADE_MB, run).await?;
    ctx.logs.append(logs);
    Ok(outcome)
}

/// Complete registry of static built-in components + dynamic `ou-schema-ir` BaseModel components.
#[derive(Debug, Clone)]
pub struct ComponentRegistry {
    descriptors: BTreeMap<String, ComponentDescriptor>,
}

impl Default for ComponentRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ComponentRegistry {
    /// Builds the full registry: all 44 static built-in components plus all BaseModel
    /// triggers and CRUD actions derived from `ou_schema_ir::pg_tables()`.
    pub fn new() -> Self {
        let mut descriptors = BTreeMap::new();
        for desc in static_builtin_descriptors() {
            descriptors.insert(desc.id.clone(), desc);
        }
        for table in pg_tables() {
            for desc in base_model_descriptors_for_table(table) {
                descriptors.insert(desc.id.clone(), desc);
            }
        }
        Self { descriptors }
    }

    /// Looks up a component descriptor by ID.
    pub fn get(&self, id: &str) -> Option<&ComponentDescriptor> {
        self.descriptors.get(id)
    }

    /// Returns all registered component descriptors.
    pub fn all(&self) -> impl Iterator<Item = &ComponentDescriptor> {
        self.descriptors.values()
    }

    /// Returns total registered component count (static + dynamic BaseModel).
    pub fn len(&self) -> usize {
        self.descriptors.len()
    }

    /// Returns `true` if empty (never true for `ComponentRegistry::new()`).
    pub fn is_empty(&self) -> bool {
        self.descriptors.is_empty()
    }

    /// Executes component `component_id` with interpolated `args` under `ctx`.
    pub fn execute<'a>(
        &'a self,
        component_id: &'a str,
        args: &'a JsObject,
        ctx: &'a mut ComponentRunContext<'_>,
    ) -> crate::engine::BoxFuture<'a, Result<ComponentRunOutcome, WorkflowError>> {
        Box::pin(self.dispatch(component_id, args, ctx))
    }

    async fn dispatch(
        &self,
        component_id: &str,
        args: &JsObject,
        ctx: &mut ComponentRunContext<'_>,
    ) -> Result<ComponentRunOutcome, WorkflowError> {
        // For the steps that hand on none of the objects in their settings.
        let fields = || Map::from(args.clone());
        // Dynamic BaseModel triggers & CRUD actions generated from ou-schema-ir
        let table_name = self
            .get(component_id)
            .and_then(|desc| desc.table_name.as_ref());
        if let Some(table_name) = table_name {
            return crate::base_model::run_base_model_component(
                component_id,
                table_name,
                &fields(),
                ctx.model_store.as_ref(),
                ctx.principal,
                ctx.logs,
            )
            .await;
        }

        match component_id {
            // --- 5 Static Triggers ---
            "webhook" => Ok(ComponentRunOutcome::ok("out", args.clone())),
            "manual" => Ok(ComponentRunOutcome::ok("success", args.clone())),
            "schedule" => Ok(ComponentRunOutcome::ok("execute", args.clone())),
            "incoming-email" => Ok(ComponentRunOutcome::ok(
                "out",
                crate::incoming_email::trigger_return_values(&fields(), ctx.now),
            )),
            "huntress-incident-report" => {
                crate::huntress::run_huntress_trigger(&fields(), ctx).await
            }

            // --- 8 Control Flow & Orchestration ---
            "if-else" => crate::condition::run_if_else(&fields(), ctx.logs),
            "switch" => crate::condition::run_switch(&fields(), ctx.configured_arguments, ctx.logs),
            "for-each" => run_in_room(args, ctx, crate::for_each::run_for_each).await,
            "sleep" => Ok(crate::sleep::run_sleep(&fields(), ctx.logs)),
            "request-approval" => Ok(crate::approval::run_request_approval(&fields(), ctx).await),
            "workflow-run" => Ok(crate::child_workflow::run_workflow_run(args, ctx).await),
            "runbook-run" => {
                crate::integration_step::run_integration_step(component_id, &fields(), ctx).await
            }
            "log" => Ok(crate::json_steps::run_log(args, ctx.logs)),

            // --- 6 HTTP / API Components ---
            "api-get" | "api-get-by-id" | "api-post" | "api-put" | "api-patch" | "api-delete" => {
                crate::api_step::run_api_step(component_id, args, ctx).await
            }

            // --- 2 JavaScript Components ---
            "javascript" => crate::javascript::run_javascript(args, ctx).await,
            "javascript-check" => crate::javascript::run_javascript_check(args, ctx).await,

            // --- 4 Pure JSON & Data Transformation Components ---
            "json-to-text" => crate::json_steps::run_json_to_text(args),
            "text-to-json" => crate::json_steps::run_text_to_json(args, ctx.logs),
            "merge-json" => crate::json_steps::run_merge_json(args),
            "transform-data" => run_in_room(args, ctx, crate::transform::run_transform_data).await,

            // --- 11 Messaging / On-Call + 8 AI / Integration Components ---
            "send-email"
            | "slack-send-message-to-channel"
            | "discord-send-message-to-channel"
            | "microsoft-teams-send-message-to-channel"
            | "telegram-send-message-to-chat"
            | "irc-send-message-to-channel"
            | "mattermost-send-message-to-channel"
            | "page-users"
            | "page-team"
            | "page-on-call"
            | "page-on-call-policy"
            | "ai-generate-text"
            | "verify-production-health"
            | "get-files-from-markdown"
            | "get-attachments-from-record"
            | "incident-from-another-tool"
            | "alert-from-another-tool"
            | "openstack-propose-fix"
            | "zabbix-update-problem" => {
                crate::integration_step::run_integration_step(component_id, &fields(), ctx).await
            }

            _ => Err(WorkflowError::BadData(
                crate::engine::unknown_component_message(component_id),
            )),
        }
    }
}

/// Default DNS lookup factory for `ComponentRunContext`.
pub fn default_dns_lookup() -> Arc<dyn DnsLookup> {
    Arc::new(TokioDnsLookup)
}
