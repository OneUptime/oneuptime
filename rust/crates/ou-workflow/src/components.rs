//! Complete static built-in workflow component catalog (all 44 static components across
//! Triggers, Control Flow, HTTP/API, JavaScript, Messaging/On-Call, and Data/AI/Integrations)
//! PLUS dynamic BaseModel triggers and CRUD actions generated straight from `ou-schema-ir`.

use crate::types::{WorkflowError, MAX_SLEEP_IN_MS};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_http_kit::{send_pinned_request, RetryConfig, SsrfPolicy};
use ou_sandbox::{DnsLookup, HttpBridge, SandboxOptions, SandboxRunner, TokioDnsLookup};
use ou_schema_ir::{pg_tables, PgTableDescriptor};
use parking_lot::Mutex;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};

/// RFC 3986 unreserved path-segment set: preserves `-`, `_`, `.`, `~` while percent-encoding
/// `/`, `?`, `#`, `%`, spaces, etc. to prevent path traversal in `api-get-by-id`.
const PATH_SEGMENT_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');
use regex_automata::meta::Regex as LinearRegex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::sync::Arc;
use std::time::Duration;
use url::Url;
use uuid::Uuid;

/// Maximum response size for HTTP/API workflow components (`10 MiB`).
pub const API_COMPONENT_MAX_RESPONSE_BYTES: usize = 10 * 1024 * 1024;
/// Default `ForEach` item cap (`100`).
pub const FOREACH_DEFAULT_MAX_ITEMS: usize = 100;
/// Hard `ForEach` item cap (`1,000`).
pub const FOREACH_HARD_MAX_ITEMS: usize = 1_000;
/// Maximum regex pattern length for `TransformData`.
pub const TRANSFORM_MAX_REGEX_PATTERN_LEN: usize = 256;
/// Maximum regex input length for `TransformData`.
pub const TRANSFORM_MAX_REGEX_INPUT_LEN: usize = 100_000;
/// Default required approvers for `RequestApproval`.
pub const DEFAULT_APPROVAL_REQUIRED_COUNT: u32 = 1;
/// Maximum required approvers for `RequestApproval`.
pub const MAX_APPROVAL_REQUIRED_COUNT: u32 = 10;
/// Default timeout for `RequestApproval` (`60` minutes).
pub const DEFAULT_APPROVAL_TIMEOUT_MINUTES: u64 = 60;
/// Maximum timeout for `RequestApproval` (`30` days in minutes).
pub const MAX_APPROVAL_TIMEOUT_MINUTES: u64 = 30 * 24 * 60;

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
    /// Backing PostgreSQL table name for dynamic BaseModel components.
    pub table_name: Option<String>,
}

/// Result returned by executing one workflow component.
#[derive(Debug, Clone)]
pub struct ComponentRunOutcome {
    /// Output values stored under `local.components.<nodeId>.returnValues`.
    pub return_values: Value,
    /// Active output port ID to follow in the DAG.
    pub execute_port: String,
    /// Optional human-readable explanation for why this port was taken.
    pub execute_port_reason: Option<String>,
    /// Non-zero suspension delay in milliseconds (`Sleep` / `RequestApproval`).
    pub suspend_for_ms: Option<u64>,
    /// When `true`, resuming re-enters the current node (`RequestApproval`).
    pub reenter_current_component_on_resume: bool,
}

impl ComponentRunOutcome {
    /// Helper for a normal immediate transition to `port`.
    pub fn ok(port: impl Into<String>, return_values: Value) -> Self {
        Self {
            return_values,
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
    /// Enqueues or invokes `target_workflow_id` with `payload`.
    async fn invoke_child(
        &self,
        target_workflow_id: &str,
        payload: Value,
    ) -> Result<Value, WorkflowError>;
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
}

/// Default in-memory recording `IntegrationBackend` used in tests and dry/stub deployments.
#[derive(Debug, Default)]
pub struct RecordingIntegrationBackend {
    /// Recorded calls `(component_id, project_id, args)`.
    pub calls: Mutex<Vec<(String, String, Value)>>,
    /// Optional canned responses keyed by `component_id`.
    pub canned_responses: Mutex<BTreeMap<String, Value>>,
}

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

/// Approval decision status (`UnifiedApprovalStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApprovalStatus {
    /// Awaiting required approvals.
    Pending,
    /// Approved by required number of distinct approvers.
    Approved,
    /// Rejected / dismissed by an approver.
    Rejected,
    /// Expired before enough approvals arrived.
    TimedOut,
}

/// Stored approval record for `RequestApproval` with Separation of Duties & plan fingerprint.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRecord {
    /// Unique approval ID.
    pub approval_id: String,
    /// Owning project ID.
    pub project_id: String,
    /// Workflow ID.
    pub workflow_id: String,
    /// WorkflowLog ID suspended on this approval.
    pub workflow_log_id: String,
    /// Node instance ID inside the workflow.
    pub node_id: String,
    /// Title shown in approval inbox and Slack/Teams cards.
    pub title: String,
    /// Detailed summary.
    pub summary: String,
    /// Risk level (`Low`, `Medium`, `High`, `Critical`).
    pub risk_level: String,
    /// Deterministic SHA-256 fingerprint of the approval plan.
    pub plan_fingerprint: String,
    /// Number of distinct approvals required (`1..=10`).
    pub required_approvals: u32,
    /// Whether Separation of Duties forbids the requester from approving their own request.
    pub require_different_approver: bool,
    /// User who started the workflow (forbidden from approving when SoD is enabled).
    pub requested_by_user_id: Option<String>,
    /// Distinct user IDs who have approved so far.
    pub approver_user_ids: Vec<String>,
    /// Final deciding user ID.
    pub decided_by_user_id: Option<String>,
    /// Optional decision note.
    pub decision_reason: Option<String>,
    /// Channels notified (e.g. `["slack", "microsoft-teams"]`).
    pub notified_channels: Vec<String>,
    /// Current approval state.
    pub status: ApprovalStatus,
    /// Expiration timestamp.
    pub expires_at: DateTime<Utc>,
    /// Timestamp when final decision occurred.
    pub decided_at: Option<DateTime<Utc>>,
}

/// Store for `RequestApproval` records, Separation of Duties enforcement, and resume notifications.
#[derive(Debug, Default)]
pub struct ApprovalStore {
    records: Mutex<BTreeMap<String, ApprovalRecord>>,
    by_log_node: Mutex<BTreeMap<(String, String), String>>,
}

impl ApprovalStore {
    /// Finds an existing approval record for `(workflow_log_id, node_id)`.
    pub fn find_for_node(&self, workflow_log_id: &str, node_id: &str) -> Option<ApprovalRecord> {
        let key = (workflow_log_id.to_string(), node_id.to_string());
        let id = self.by_log_node.lock().get(&key).cloned()?;
        self.records.lock().get(&id).cloned()
    }

    /// Inserts a newly created approval record.
    pub fn insert(&self, record: ApprovalRecord) {
        let key = (record.workflow_log_id.clone(), record.node_id.clone());
        self.by_log_node
            .lock()
            .insert(key, record.approval_id.clone());
        self.records
            .lock()
            .insert(record.approval_id.clone(), record);
    }

    /// Marks an expired approval as `TimedOut`.
    pub fn mark_timed_out(&self, approval_id: &str, now: DateTime<Utc>) -> Option<ApprovalRecord> {
        let mut records = self.records.lock();
        let rec = records.get_mut(approval_id)?;
        if rec.status == ApprovalStatus::Pending {
            rec.status = ApprovalStatus::TimedOut;
            rec.decided_at = Some(now);
            rec.decision_reason = Some(
                "Approval request timed out before enough approvals were received.".to_string(),
            );
        }
        Some(rec.clone())
    }

    /// Records an approve or reject decision, enforcing Separation of Duties and distinct
    /// multi-approver requirements.
    pub fn record_decision(
        &self,
        approval_id: &str,
        user_id: &str,
        approved: bool,
        reason: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<ApprovalRecord, WorkflowError> {
        let mut records = self.records.lock();
        let rec = records
            .get_mut(approval_id)
            .ok_or_else(|| WorkflowError::NotFound(format!("Approval {approval_id} not found")))?;

        if rec.status != ApprovalStatus::Pending {
            return Err(WorkflowError::BadData(format!(
                "Approval {approval_id} is already finalized ({:?})",
                rec.status
            )));
        }

        if now >= rec.expires_at {
            rec.status = ApprovalStatus::TimedOut;
            rec.decided_at = Some(now);
            return Ok(rec.clone());
        }

        if approved
            && rec.require_different_approver
            && rec.requested_by_user_id.as_deref() == Some(user_id)
        {
            return Err(WorkflowError::NotAuthorized(
                "Separation of Duties: requester cannot approve their own workflow approval request."
                    .to_string(),
            ));
        }

        if !approved {
            rec.status = ApprovalStatus::Rejected;
            rec.decided_by_user_id = Some(user_id.to_string());
            rec.decision_reason = reason;
            rec.decided_at = Some(now);
            return Ok(rec.clone());
        }

        if !rec.approver_user_ids.iter().any(|u| u == user_id) {
            rec.approver_user_ids.push(user_id.to_string());
        }
        if (rec.approver_user_ids.len() as u32) >= rec.required_approvals {
            rec.status = ApprovalStatus::Approved;
            rec.decided_by_user_id = Some(user_id.to_string());
            rec.decision_reason = reason;
            rec.decided_at = Some(now);
        }
        Ok(rec.clone())
    }

    /// Builds an interactive Slack/Teams approval card payload for `record`.
    pub fn build_interactive_card(record: &ApprovalRecord, channel: &str) -> Value {
        json!({
            "channel": channel,
            "approvalId": record.approval_id,
            "title": record.title,
            "summary": record.summary,
            "riskLevel": record.risk_level,
            "planFingerprint": record.plan_fingerprint,
            "requiredApprovals": record.required_approvals,
            "actions": ["approve", "reject"]
        })
    }
}

/// Abstract data store backing dynamic BaseModel triggers and CRUD workflow steps.
#[async_trait]
pub trait BaseModelStore: Send + Sync + Debug {
    /// Returns `true` if `record_id` in `table_name` is a private incident/alert/episode
    /// or belongs to one.
    async fn is_private_record(&self, table_name: &str, record_id: &str) -> bool;

    /// Creates one record in `table_name` scoped to `project_id`.
    async fn create_one(
        &self,
        table_name: &str,
        project_id: &str,
        data: Map<String, Value>,
    ) -> Result<Value, WorkflowError>;

    /// Finds records in `table_name` matching `query` within `project_id` (excluding private records).
    async fn find_many(
        &self,
        table_name: &str,
        project_id: &str,
        query: &Map<String, Value>,
        limit: usize,
    ) -> Result<Vec<Value>, WorkflowError>;

    /// Updates matching records in `table_name` within `project_id`.
    async fn update_many(
        &self,
        table_name: &str,
        project_id: &str,
        query: &Map<String, Value>,
        data: &Map<String, Value>,
        limit: usize,
    ) -> Result<Vec<Value>, WorkflowError>;

    /// Deletes matching records in `table_name` within `project_id`.
    async fn delete_many(
        &self,
        table_name: &str,
        project_id: &str,
        query: &Map<String, Value>,
        limit: usize,
    ) -> Result<usize, WorkflowError>;
}

/// Thread-safe in-memory `BaseModelStore` enforcing project isolation and private-record refusal.
#[derive(Debug, Default)]
pub struct InMemoryBaseModelStore {
    /// Map `(table_name, id)` -> record JSON object.
    records: Mutex<BTreeMap<(String, String), Map<String, Value>>>,
    /// Set of `(table_name, id)` explicitly flagged as private (or linked to private records).
    private_ids: Mutex<BTreeSet<(String, String)>>,
}

impl InMemoryBaseModelStore {
    /// Inserts a record directly (for test setup). If `is_private` is `true`, marks it private.
    pub fn seed_record(
        &self,
        table_name: &str,
        project_id: &str,
        id: &str,
        mut fields: Map<String, Value>,
        is_private: bool,
    ) {
        fields.insert("_id".to_string(), Value::String(id.to_string()));
        fields.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        if is_private {
            fields.insert("isPrivate".to_string(), Value::Bool(true));
            self.private_ids
                .lock()
                .insert((table_name.to_string(), id.to_string()));
        }
        self.records
            .lock()
            .insert((table_name.to_string(), id.to_string()), fields);
    }

    fn matches_query(record: &Map<String, Value>, query: &Map<String, Value>) -> bool {
        for (k, expected) in query {
            let key = if k == "id" { "_id" } else { k.as_str() };
            match record.get(key) {
                Some(actual) if actual == expected => {}
                _ => return false,
            }
        }
        true
    }
}

#[async_trait]
impl BaseModelStore for InMemoryBaseModelStore {
    async fn is_private_record(&self, table_name: &str, record_id: &str) -> bool {
        if self
            .private_ids
            .lock()
            .contains(&(table_name.to_string(), record_id.to_string()))
        {
            return true;
        }
        self.records
            .lock()
            .get(&(table_name.to_string(), record_id.to_string()))
            .and_then(|r| r.get("isPrivate"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    async fn create_one(
        &self,
        table_name: &str,
        project_id: &str,
        mut data: Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        if data.get("isPrivate").and_then(Value::as_bool) == Some(true)
            && PRIVATE_RECORD_TABLES.contains(&table_name)
        {
            return Err(WorkflowError::PrivateRecordRefused(
                workflow_private_record_refusal(table_name),
            ));
        }
        let id = data
            .get("_id")
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        data.insert("_id".to_string(), Value::String(id.clone()));
        data.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        self.records
            .lock()
            .insert((table_name.to_string(), id), data.clone());
        Ok(Value::Object(data))
    }

    async fn find_many(
        &self,
        table_name: &str,
        project_id: &str,
        query: &Map<String, Value>,
        limit: usize,
    ) -> Result<Vec<Value>, WorkflowError> {
        let priv_set = self.private_ids.lock().clone();
        let records = self.records.lock();
        let mut results = Vec::new();
        for ((tbl, id), rec) in records.iter() {
            if tbl != table_name {
                continue;
            }
            if rec.get("projectId").and_then(Value::as_str) != Some(project_id) {
                continue;
            }
            if priv_set.contains(&(tbl.clone(), id.clone()))
                || rec.get("isPrivate").and_then(Value::as_bool) == Some(true)
            {
                continue;
            }
            if Self::matches_query(rec, query) {
                results.push(Value::Object(rec.clone()));
                if results.len() >= limit {
                    break;
                }
            }
        }
        Ok(results)
    }

    async fn update_many(
        &self,
        table_name: &str,
        project_id: &str,
        query: &Map<String, Value>,
        data: &Map<String, Value>,
        limit: usize,
    ) -> Result<Vec<Value>, WorkflowError> {
        let priv_set = self.private_ids.lock().clone();
        let mut records = self.records.lock();
        let mut updated = Vec::new();
        for ((tbl, id), rec) in records.iter_mut() {
            if tbl != table_name {
                continue;
            }
            if rec.get("projectId").and_then(Value::as_str) != Some(project_id) {
                continue;
            }
            if priv_set.contains(&(tbl.clone(), id.clone()))
                || rec.get("isPrivate").and_then(Value::as_bool) == Some(true)
            {
                continue;
            }
            if Self::matches_query(rec, query) {
                for (k, v) in data {
                    if k != "_id" && k != "projectId" {
                        rec.insert(k.clone(), v.clone());
                    }
                }
                updated.push(Value::Object(rec.clone()));
                if updated.len() >= limit {
                    break;
                }
            }
        }
        Ok(updated)
    }

    async fn delete_many(
        &self,
        table_name: &str,
        project_id: &str,
        query: &Map<String, Value>,
        limit: usize,
    ) -> Result<usize, WorkflowError> {
        let priv_set = self.private_ids.lock().clone();
        let mut records = self.records.lock();
        let keys_to_remove: Vec<(String, String)> = records
            .iter()
            .filter(|((tbl, id), rec)| {
                tbl == table_name
                    && rec.get("projectId").and_then(Value::as_str) == Some(project_id)
                    && !priv_set.contains(&(tbl.clone(), id.clone()))
                    && rec.get("isPrivate").and_then(Value::as_bool) != Some(true)
                    && Self::matches_query(rec, query)
            })
            .take(limit)
            .map(|(k, _)| k.clone())
            .collect();
        let count = keys_to_remove.len();
        for k in keys_to_remove {
            records.remove(&k);
        }
        Ok(count)
    }
}

/// Execution context handed to each component by `WorkflowEngine`.
#[derive(Debug)]
pub struct ComponentRunContext<'a> {
    /// Owning project ID.
    pub project_id: &'a str,
    /// Running workflow ID.
    pub workflow_id: &'a str,
    /// Running `WorkflowLog` ID.
    pub workflow_log_id: &'a str,
    /// Current node instance ID.
    pub node_id: &'a str,
    /// Optional user ID who started the workflow.
    pub started_by_user_id: Option<&'a str>,
    /// Remaining wall-clock milliseconds on the workflow budget.
    pub remaining_workflow_ms: u64,
    /// Configured per-script JS timeout in milliseconds.
    pub script_timeout_ms: u64,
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
    /// BaseModel store for dynamic triggers and CRUD steps.
    pub model_store: Arc<dyn BaseModelStore>,
    /// Approval store for `request-approval`.
    pub approval_store: Arc<ApprovalStore>,
    /// Integration backend for messaging, on-call, AI, runbooks, and external integrations.
    pub integration_backend: Arc<dyn IntegrationBackend>,
    /// Child workflow invoker for `workflow-run`.
    pub child_invoker: Arc<dyn ChildWorkflowInvoker>,
    /// Log sink collecting step log lines.
    pub logs: &'a mut Vec<String>,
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
    pub async fn execute(
        &self,
        component_id: &str,
        args: &Map<String, Value>,
        ctx: &mut ComponentRunContext<'_>,
    ) -> Result<ComponentRunOutcome, WorkflowError> {
        let desc = self.get(component_id).ok_or_else(|| {
            WorkflowError::BadData(format!("Workflow component '{component_id}' not found."))
        })?;

        // Dynamic BaseModel triggers & CRUD actions generated from ou-schema-ir
        if let Some(ref table_name) = desc.table_name {
            return execute_base_model_component(component_id, table_name, args, ctx).await;
        }

        match component_id {
            // --- 5 Static Triggers ---
            "webhook" | "manual" | "schedule" | "incoming-email" | "huntress-incident-report" => {
                Ok(ComponentRunOutcome::ok("out", Value::Object(args.clone())))
            }

            // --- 8 Control Flow & Orchestration ---
            "if-else" => execute_if_else(args),
            "switch" => execute_switch(args, ctx),
            "for-each" => execute_for_each(args, ctx),
            "sleep" => execute_sleep(args, ctx),
            "request-approval" => execute_request_approval(args, ctx).await,
            "workflow-run" => execute_workflow_run(args, ctx).await,
            "runbook-run" => execute_integration_step(component_id, args, ctx, "success").await,
            "log" => {
                let msg = args
                    .get("value")
                    .or_else(|| args.get("message"))
                    .map(value_to_log_string)
                    .unwrap_or_default();
                ctx.logs.push(msg.clone());
                Ok(ComponentRunOutcome::ok("out", json!({ "value": msg })))
            }

            // --- 6 HTTP / API Components ---
            "api-get" => execute_api_component("GET", false, args, ctx).await,
            "api-get-by-id" => execute_api_component("GET", true, args, ctx).await,
            "api-post" => execute_api_component("POST", false, args, ctx).await,
            "api-put" => execute_api_component("PUT", false, args, ctx).await,
            "api-patch" => execute_api_component("PATCH", false, args, ctx).await,
            "api-delete" => execute_api_component("DELETE", false, args, ctx).await,

            // --- 2 JavaScript Components ---
            "javascript" => execute_javascript(args, ctx).await,
            "javascript-check" => execute_javascript_check(args, ctx).await,

            // --- 4 Pure JSON & Data Transformation Components ---
            "json-to-text" => execute_json_to_text(args),
            "text-to-json" => execute_text_to_json(args),
            "merge-json" => execute_merge_json(args),
            "transform-data" => execute_transform_data(args),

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
                execute_integration_step(component_id, args, ctx, "success").await
            }

            _ => Err(WorkflowError::BadData(format!(
                "Workflow component '{component_id}' is not implemented."
            ))),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn desc(
    id: &str,
    title: &str,
    category: ComponentCategory,
    is_trigger: bool,
    is_dry_run_executable: bool,
    out_ports: &[&str],
    json_args: &[&str],
    sensitive_args: &[&str],
    sensitive_returns: &[&str],
) -> ComponentDescriptor {
    ComponentDescriptor {
        id: id.to_string(),
        title: title.to_string(),
        category,
        is_trigger,
        is_dry_run_executable,
        out_ports: out_ports.iter().map(|s| (*s).to_string()).collect(),
        json_argument_ids: json_args.iter().map(|s| (*s).to_string()).collect(),
        sensitive_argument_ids: sensitive_args.iter().map(|s| (*s).to_string()).collect(),
        sensitive_return_value_ids: sensitive_returns.iter().map(|s| (*s).to_string()).collect(),
        table_name: None,
    }
}

/// Returns all 44 static built-in component descriptors matching `ComponentID.ts`.
pub fn static_builtin_descriptors() -> Vec<ComponentDescriptor> {
    use ComponentCategory::*;
    vec![
        // 5 Triggers
        desc(
            "webhook",
            "Webhook",
            Trigger,
            true,
            true,
            &["out"],
            &[],
            &[],
            &[],
        ),
        desc(
            "incoming-email",
            "Incoming Email",
            Trigger,
            true,
            true,
            &["out"],
            &[],
            &[],
            &[],
        ),
        desc(
            "huntress-incident-report",
            "Huntress Incident Report",
            Trigger,
            true,
            true,
            &["out"],
            &[],
            &[],
            &[],
        ),
        desc(
            "schedule",
            "Schedule",
            Trigger,
            true,
            true,
            &["out"],
            &[],
            &[],
            &[],
        ),
        desc(
            "manual",
            "Manual",
            Trigger,
            true,
            true,
            &["out"],
            &[],
            &[],
            &[],
        ),
        // 8 Control Flow & Orchestration
        desc(
            "if-else",
            "If / Else",
            ControlFlow,
            false,
            true,
            &["yes", "no"],
            &[],
            &[],
            &[],
        ),
        desc(
            "switch",
            "Switch / Case",
            ControlFlow,
            false,
            true,
            &["default"],
            &["cases"],
            &[],
            &[],
        ),
        desc(
            "for-each",
            "For Each",
            ControlFlow,
            false,
            true,
            &["success", "empty", "error"],
            &["items"],
            &[],
            &[],
        ),
        desc(
            "sleep",
            "Sleep",
            ControlFlow,
            false,
            false,
            &["out"],
            &[],
            &[],
            &[],
        ),
        desc(
            "request-approval",
            "Request Approval",
            ControlFlow,
            false,
            false,
            &["approved", "rejected", "timed-out"],
            &[],
            &[],
            &[],
        ),
        desc(
            "workflow-run",
            "Execute Workflow",
            ControlFlow,
            false,
            false,
            &["out", "error"],
            &["arguments"],
            &[],
            &[],
        ),
        desc(
            "runbook-run",
            "Execute Runbook",
            ControlFlow,
            false,
            false,
            &["success", "error"],
            &["inputs"],
            &[],
            &[],
        ),
        desc(
            "log",
            "Log",
            ControlFlow,
            false,
            true,
            &["out"],
            &[],
            &[],
            &[],
        ),
        // 6 HTTP / API
        desc(
            "api-get",
            "API Get",
            Api,
            false,
            false,
            &["success", "error"],
            &["headers"],
            &["headers"],
            &[],
        ),
        desc(
            "api-get-by-id",
            "API Get By ID",
            Api,
            false,
            false,
            &["success", "error"],
            &["headers"],
            &["headers"],
            &[],
        ),
        desc(
            "api-post",
            "API Post",
            Api,
            false,
            false,
            &["success", "error"],
            &["headers", "body"],
            &["headers"],
            &[],
        ),
        desc(
            "api-put",
            "API Put",
            Api,
            false,
            false,
            &["success", "error"],
            &["headers", "body"],
            &["headers"],
            &[],
        ),
        desc(
            "api-patch",
            "API Patch",
            Api,
            false,
            false,
            &["success", "error"],
            &["headers", "body"],
            &["headers"],
            &[],
        ),
        desc(
            "api-delete",
            "API Delete",
            Api,
            false,
            false,
            &["success", "error"],
            &["headers", "body"],
            &["headers"],
            &[],
        ),
        // 2 Custom JS
        desc(
            "javascript",
            "Custom JavaScript Code",
            CustomCode,
            false,
            false,
            &["success", "error"],
            &["arguments"],
            &[],
            &[],
        ),
        desc(
            "javascript-check",
            "Check With JavaScript",
            CustomCode,
            false,
            false,
            &["yes", "no", "error"],
            &["arguments"],
            &[],
            &[],
        ),
        // 11 Messaging & On-Call
        desc(
            "send-email",
            "Send Email",
            MessagingAndOnCall,
            false,
            false,
            &["success", "error"],
            &["attachments"],
            &[],
            &[],
        ),
        desc(
            "slack-send-message-to-channel",
            "Slack: Send Message to Channel",
            MessagingAndOnCall,
            false,
            false,
            &["success", "error"],
            &[],
            &["webhook-url"],
            &[],
        ),
        desc(
            "discord-send-message-to-channel",
            "Discord: Send Message to Channel",
            MessagingAndOnCall,
            false,
            false,
            &["success", "error"],
            &[],
            &["webhook-url"],
            &[],
        ),
        desc(
            "microsoft-teams-send-message-to-channel",
            "Microsoft Teams: Send Message",
            MessagingAndOnCall,
            false,
            false,
            &["success", "error"],
            &[],
            &["webhook-url"],
            &[],
        ),
        desc(
            "telegram-send-message-to-chat",
            "Telegram: Send Message to Chat",
            MessagingAndOnCall,
            false,
            false,
            &["success", "error"],
            &[],
            &["bot-token"],
            &[],
        ),
        desc(
            "irc-send-message-to-channel",
            "IRC: Send Message to Channel",
            MessagingAndOnCall,
            false,
            false,
            &["success", "error"],
            &[],
            &["password"],
            &[],
        ),
        desc(
            "mattermost-send-message-to-channel",
            "Mattermost: Send Message",
            MessagingAndOnCall,
            false,
            false,
            &["success", "error"],
            &[],
            &["webhook-url"],
            &[],
        ),
        desc(
            "page-users",
            "Page Users",
            MessagingAndOnCall,
            false,
            false,
            &["success", "error"],
            &[],
            &[],
            &[],
        ),
        desc(
            "page-team",
            "Page Team",
            MessagingAndOnCall,
            false,
            false,
            &["success", "error"],
            &[],
            &[],
            &[],
        ),
        desc(
            "page-on-call",
            "Page On-Call",
            MessagingAndOnCall,
            false,
            false,
            &["success", "error"],
            &[],
            &[],
            &[],
        ),
        desc(
            "page-on-call-policy",
            "Page On-Call Policy",
            MessagingAndOnCall,
            false,
            false,
            &["success", "error"],
            &[],
            &[],
            &[],
        ),
        // 12 Data, AI & Integrations
        desc(
            "json-to-text",
            "JSON to Text",
            DataAiAndIntegrations,
            false,
            true,
            &["success", "error"],
            &["json"],
            &[],
            &[],
        ),
        desc(
            "text-to-json",
            "Text to JSON",
            DataAiAndIntegrations,
            false,
            true,
            &["success", "error"],
            &[],
            &[],
            &[],
        ),
        desc(
            "merge-json",
            "Merge JSON",
            DataAiAndIntegrations,
            false,
            true,
            &["success", "error"],
            &["json1", "json2"],
            &[],
            &[],
        ),
        desc(
            "transform-data",
            "Transform Data",
            DataAiAndIntegrations,
            false,
            true,
            &["success", "error"],
            &[],
            &[],
            &[],
        ),
        desc(
            "ai-generate-text",
            "AI: Generate Text",
            DataAiAndIntegrations,
            false,
            false,
            &["success", "error"],
            &[],
            &[],
            &[],
        ),
        desc(
            "verify-production-health",
            "Verify Production Health",
            DataAiAndIntegrations,
            false,
            false,
            &["success", "error"],
            &[],
            &[],
            &[],
        ),
        desc(
            "get-files-from-markdown",
            "Get Files From Markdown",
            DataAiAndIntegrations,
            false,
            true,
            &["success", "error"],
            &[],
            &[],
            &["files"],
        ),
        desc(
            "get-attachments-from-record",
            "Get Attachments From Record",
            DataAiAndIntegrations,
            false,
            true,
            &["success", "error"],
            &[],
            &[],
            &["attachments"],
        ),
        desc(
            "incident-from-another-tool",
            "Incident From Another Tool",
            DataAiAndIntegrations,
            false,
            false,
            &["success", "error"],
            &[],
            &[],
            &[],
        ),
        desc(
            "alert-from-another-tool",
            "Alert From Another Tool",
            DataAiAndIntegrations,
            false,
            false,
            &["success", "error"],
            &[],
            &[],
            &[],
        ),
        desc(
            "openstack-propose-fix",
            "OpenStack: Propose Fix",
            DataAiAndIntegrations,
            false,
            false,
            &["success", "error"],
            &[],
            &[],
            &[],
        ),
        desc(
            "zabbix-update-problem",
            "Zabbix: Update Problem",
            DataAiAndIntegrations,
            false,
            false,
            &["success", "error"],
            &[],
            &[],
            &[],
        ),
    ]
}

/// Generates dynamic BaseModel triggers and CRUD actions for a single `ou-schema-ir` table.
pub fn base_model_descriptors_for_table(table: &PgTableDescriptor) -> Vec<ComponentDescriptor> {
    if !(table.workflow_create
        || table.workflow_read
        || table.workflow_update
        || table.workflow_delete)
    {
        return Vec::new();
    }

    let model_id = pascal_case_to_dashes(table.table_name);
    let mut out = Vec::new();

    let mut mk = |suffix: &str,
                  title_prefix: &str,
                  category: ComponentCategory,
                  is_trigger: bool,
                  dry_run: bool,
                  json_args: &[&str]| {
        out.push(ComponentDescriptor {
            id: format!("{model_id}-{suffix}"),
            title: format!("{title_prefix} {}", table.singular_name),
            category,
            is_trigger,
            is_dry_run_executable: dry_run,
            out_ports: if is_trigger {
                vec!["success".to_string()]
            } else {
                vec!["success".to_string(), "error".to_string()]
            },
            json_argument_ids: json_args.iter().map(|s| (*s).to_string()).collect(),
            sensitive_argument_ids: Vec::new(),
            sensitive_return_value_ids: Vec::new(),
            table_name: Some(table.table_name.to_string()),
        });
    };

    if table.workflow_create {
        mk(
            "on-create",
            "On Create",
            ComponentCategory::BaseModelTrigger,
            true,
            true,
            &["select"],
        );
        mk(
            "create-one",
            "Create One",
            ComponentCategory::BaseModelAction,
            false,
            false,
            &["data"],
        );
        mk(
            "create-many",
            "Create Many",
            ComponentCategory::BaseModelAction,
            false,
            false,
            &["data"],
        );
    }
    if table.workflow_read {
        mk(
            "find-one",
            "Find One",
            ComponentCategory::BaseModelAction,
            false,
            true,
            &["query", "select"],
        );
        mk(
            "find-many",
            "Find Many",
            ComponentCategory::BaseModelAction,
            false,
            true,
            &["query", "select"],
        );
    }
    if table.workflow_update {
        mk(
            "on-update",
            "On Update",
            ComponentCategory::BaseModelTrigger,
            true,
            true,
            &["select", "listen-on"],
        );
        mk(
            "update-one",
            "Update One",
            ComponentCategory::BaseModelAction,
            false,
            false,
            &["query", "data"],
        );
        mk(
            "update-many",
            "Update Many",
            ComponentCategory::BaseModelAction,
            false,
            false,
            &["query", "data"],
        );
    }
    if table.workflow_create && table.workflow_update {
        mk(
            "on-create-or-update",
            "On Create or Update",
            ComponentCategory::BaseModelTrigger,
            true,
            true,
            &["select", "listen-on"],
        );
    }
    if table.workflow_delete {
        mk(
            "on-delete",
            "On Delete",
            ComponentCategory::BaseModelTrigger,
            true,
            true,
            &["select"],
        );
        mk(
            "delete-one",
            "Delete One",
            ComponentCategory::BaseModelAction,
            false,
            false,
            &["query"],
        );
        mk(
            "delete-many",
            "Delete Many",
            ComponentCategory::BaseModelAction,
            false,
            false,
            &["query"],
        );
    }
    out
}

// ============================================================================
// Pure Condition Evaluation (`IfElse` & `Switch` — zero eval!)
// ============================================================================

/// Evaluates an `IfElse` / `Switch` comparison purely in Rust (exact parity with
/// `ConditionEvaluation.ts`, zero `eval`).
pub fn evaluate_condition(
    left_raw: Option<&Value>,
    operator_raw: Option<&Value>,
    right_raw: Option<&Value>,
    left_type_raw: Option<&Value>,
    right_type_raw: Option<&Value>,
) -> Result<bool, WorkflowError> {
    let op_normalized = operator_raw
        .and_then(Value::as_str)
        .map(|s| {
            s.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_ascii_lowercase()
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "equal to".to_string());

    if op_normalized == "is empty" {
        return Ok(is_empty_condition_value(left_raw));
    }
    if op_normalized == "is not empty" {
        return Ok(!is_empty_condition_value(left_raw));
    }

    let left_type = left_type_raw
        .and_then(Value::as_str)
        .unwrap_or("text")
        .to_ascii_lowercase();
    let right_type = right_type_raw
        .and_then(Value::as_str)
        .unwrap_or("text")
        .to_ascii_lowercase();

    let common_type = if left_type == "boolean" || right_type == "boolean" {
        "boolean"
    } else if left_type == "number" || right_type == "number" {
        "number"
    } else {
        "text"
    };

    let l_str = condition_text(left_raw);
    let r_str = condition_text(right_raw);

    let result = match op_normalized.as_str() {
        "equal to" | "==" | "===" => match common_type {
            "boolean" => (l_str == "true") == (r_str == "true"),
            "number" => parse_cond_num(&l_str) == parse_cond_num(&r_str),
            _ => l_str == r_str,
        },
        "not equal to" | "!=" | "!==" => match common_type {
            "boolean" => (l_str == "true") != (r_str == "true"),
            "number" => parse_cond_num(&l_str) != parse_cond_num(&r_str),
            _ => l_str != r_str,
        },
        "greater than" | ">" => parse_cond_num(&l_str) > parse_cond_num(&r_str),
        "less than" | "<" => parse_cond_num(&l_str) < parse_cond_num(&r_str),
        "greater than or equal to" | ">=" => parse_cond_num(&l_str) >= parse_cond_num(&r_str),
        "less than or equal to" | "<=" => parse_cond_num(&l_str) <= parse_cond_num(&r_str),
        "contains" => l_str.contains(&r_str),
        "does not contain" => !l_str.contains(&r_str),
        "starts with" => l_str.starts_with(&r_str),
        "ends with" => l_str.ends_with(&r_str),
        other => {
            return Err(WorkflowError::BadData(format!(
                "If / Else cannot compare with \"{other}\"."
            )));
        }
    };
    Ok(result)
}

fn condition_text(val: Option<&Value>) -> String {
    match val {
        None => String::new(),
        Some(Value::Null) => "null".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn parse_cond_num(s: &str) -> f64 {
    s.trim().parse::<f64>().unwrap_or(0.0)
}

fn is_empty_condition_value(val: Option<&Value>) -> bool {
    match val {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => {
            let t = s.trim();
            t.is_empty() || (t.starts_with("{{") && t.ends_with("}}")) || t == "[]" || t == "{}"
        }
        Some(Value::Array(a)) => a.is_empty(),
        Some(Value::Object(m)) => m.is_empty(),
        _ => false,
    }
}

fn execute_if_else(args: &Map<String, Value>) -> Result<ComponentRunOutcome, WorkflowError> {
    let met = evaluate_condition(
        args.get("input-1"),
        args.get("operator"),
        args.get("input-2"),
        args.get("input-1-type"),
        args.get("input-2-type"),
    )?;
    Ok(ComponentRunOutcome::ok(
        if met { "yes" } else { "no" },
        json!({}),
    ))
}

fn execute_switch(
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let raw_cases = args.get("cases");
    let cases_arr: Vec<Value> = match raw_cases {
        Some(Value::Array(arr)) => arr.clone(),
        Some(Value::String(s)) => serde_json::from_str::<Vec<Value>>(s).map_err(|_| {
            WorkflowError::BadData("Switch cases must be a valid JSON array.".to_string())
        })?,
        _ => {
            return Err(WorkflowError::BadData(
                "Switch cases must be a list.".to_string(),
            ));
        }
    };

    let value_to_check = args.get("value-to-check").or_else(|| args.get("input-1"));
    for (idx, case) in cases_arr.iter().enumerate() {
        let Some(case_obj) = case.as_object() else {
            continue;
        };
        let matched = evaluate_condition(
            value_to_check,
            case_obj
                .get("comparison")
                .or_else(|| case_obj.get("operator")),
            case_obj.get("value"),
            case_obj.get("compareAs"),
            case_obj.get("compareAs"),
        )?;
        if matched {
            let port_id = case_obj
                .get("id")
                .and_then(Value::as_str)
                .map(String::from)
                .unwrap_or_else(|| format!("case-{idx}"));
            let reason = format!("Matched switch case {port_id}");
            ctx.logs.push(reason.clone());
            return Ok(ComponentRunOutcome {
                return_values: json!({}),
                execute_port: port_id,
                execute_port_reason: Some(reason),
                suspend_for_ms: None,
                reenter_current_component_on_resume: false,
            });
        }
    }

    Ok(ComponentRunOutcome {
        return_values: json!({}),
        execute_port: "default".to_string(),
        execute_port_reason: Some("No switch case matched; taking default port.".to_string()),
        suspend_for_ms: None,
        reenter_current_component_on_resume: false,
    })
}

// ============================================================================
// ForEach (`map-template`, `pluck`, `filter`, default 100 / hard cap 1000)
// ============================================================================

fn execute_for_each(
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let parsed_items: Option<Vec<Value>> = match args.get("items") {
        None | Some(Value::Null) => Some(Vec::new()),
        Some(Value::Array(arr)) => Some(arr.clone()),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                Some(Vec::new())
            } else if t.starts_with('[') {
                serde_json::from_str::<Vec<Value>>(t).ok()
            } else if t.contains('\n') {
                Some(
                    t.lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .map(|l| Value::String(l.to_string()))
                        .collect(),
                )
            } else if t.contains(',') {
                Some(
                    t.split(',')
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .map(|l| Value::String(l.to_string()))
                        .collect(),
                )
            } else {
                Some(vec![Value::String(t.to_string())])
            }
        }
        _ => None,
    };

    let Some(all_items) = parsed_items else {
        return Ok(ComponentRunOutcome::ok(
            "error",
            json!({
                "results": [],
                "joined": "",
                "count": 0,
                "first": null,
                "error": "Items List must be an array, JSON array, or delimited list."
            }),
        ));
    };

    let max_items = args
        .get("max-items")
        .and_then(|v| match v {
            Value::Number(n) => n.as_u64().map(|x| x as usize),
            Value::String(s) => s.trim().parse::<usize>().ok(),
            _ => None,
        })
        .unwrap_or(FOREACH_DEFAULT_MAX_ITEMS)
        .clamp(1, FOREACH_HARD_MAX_ITEMS);

    if all_items.len() > max_items {
        ctx.logs.push(format!(
            "For Each truncated input list from {} to {max_items} items.",
            all_items.len()
        ));
    }
    let items = &all_items[..all_items.len().min(max_items)];

    let operation = args
        .get("operation")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "map-template".to_string());

    let results: Vec<Value> = match operation.as_str() {
        "map-template" => {
            let tpl = args
                .get("template")
                .and_then(Value::as_str)
                .unwrap_or("{{this}}");
            items
                .iter()
                .enumerate()
                .map(|(i, item)| Value::String(render_foreach_item_template(tpl, item, i)))
                .collect()
        }
        "pluck" => {
            let field = args
                .get("field-path")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if field.is_empty() {
                return Ok(ComponentRunOutcome::ok(
                    "error",
                    json!({
                        "results": [],
                        "joined": "",
                        "count": 0,
                        "first": null,
                        "error": "Field Path is required for Extract Field."
                    }),
                ));
            }
            items
                .iter()
                .filter_map(|item| read_item_path(item, field).cloned())
                .collect()
        }
        "filter" => {
            let filter_field = args
                .get("filter-field")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let expected = args
                .get("filter-value")
                .map(value_to_plain_text)
                .unwrap_or_default();
            items
                .iter()
                .filter(|item| {
                    let candidate = if filter_field.is_empty() {
                        Some(*item)
                    } else {
                        read_item_path(item, filter_field)
                    };
                    candidate.map(value_to_plain_text).unwrap_or_default() == expected
                })
                .cloned()
                .collect()
        }
        other => {
            return Ok(ComponentRunOutcome::ok(
                "error",
                json!({
                    "results": [],
                    "joined": "",
                    "count": 0,
                    "first": null,
                    "error": format!("Unsupported For Each operation: {other}")
                }),
            ));
        }
    };

    let delimiter = args
        .get("delimiter")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(unescape_delimiter)
        .unwrap_or_else(|| "\n".to_string());
    let joined = results
        .iter()
        .map(value_to_plain_text)
        .collect::<Vec<_>>()
        .join(&delimiter);
    let count = results.len();
    let first = results.first().cloned().unwrap_or(Value::Null);
    let port = if count > 0 { "success" } else { "empty" };

    Ok(ComponentRunOutcome::ok(
        port,
        json!({
            "results": results,
            "joined": joined,
            "count": count,
            "first": first
        }),
    ))
}

fn read_item_path<'a>(item: &'a Value, path: &str) -> Option<&'a Value> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed == "this" {
        return Some(item);
    }
    let mut cur = item;
    for seg in trimmed.split('.') {
        if matches!(seg, "__proto__" | "prototype" | "constructor") {
            return None;
        }
        cur = cur.as_object()?.get(seg)?;
    }
    Some(cur)
}

fn render_foreach_item_template(template: &str, item: &Value, index: usize) -> String {
    let mut out = String::with_capacity(template.len());
    let mut pos = 0usize;
    while let Some(rel_open) = template[pos..].find("{{") {
        let open = pos + rel_open;
        out.push_str(&template[pos..open]);
        let after = open + 2;
        let Some(rel_close) = template[after..].find("}}") else {
            out.push_str(&template[open..]);
            return out;
        };
        let key = template[after..after + rel_close].trim();
        let val = if key == "@index" {
            index.to_string()
        } else if key == "this" {
            value_to_plain_text(item)
        } else {
            read_item_path(item, key)
                .map(value_to_plain_text)
                .unwrap_or_default()
        };
        out.push_str(&val);
        pos = after + rel_close + 2;
    }
    out.push_str(&template[pos..]);
    out
}

// ============================================================================
// Sleep (<= 30 days) & RequestApproval (SoD, fingerprint, re-enter on resume)
// ============================================================================

fn parse_non_neg_f64(val: Option<&Value>) -> f64 {
    let parsed = match val {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    };
    if parsed.is_finite() && parsed > 0.0 {
        parsed
    } else {
        0.0
    }
}

fn execute_sleep(
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let days = parse_non_neg_f64(args.get("days"));
    let hours = parse_non_neg_f64(args.get("hours"));
    let minutes = parse_non_neg_f64(args.get("minutes"));
    let seconds = parse_non_neg_f64(args.get("seconds"));
    let total_ms = (days * 86_400_000.0
        + hours * 3_600_000.0
        + minutes * 60_000.0
        + seconds * 1_000.0)
        .round() as u64;

    let clamped = if total_ms > MAX_SLEEP_IN_MS {
        ctx.logs.push(format!(
            "Requested sleep of {total_ms}ms exceeds maximum of {MAX_SLEEP_IN_MS}ms; clamping."
        ));
        MAX_SLEEP_IN_MS
    } else {
        total_ms
    };

    if clamped == 0 {
        ctx.logs
            .push("Sleep duration is zero; continuing immediately.".to_string());
        return Ok(ComponentRunOutcome::ok("out", json!({})));
    }

    ctx.logs
        .push(format!("Workflow suspending for {clamped}ms."));
    Ok(ComponentRunOutcome {
        return_values: json!({}),
        execute_port: "out".to_string(),
        execute_port_reason: None,
        suspend_for_ms: Some(clamped),
        reenter_current_component_on_resume: false,
    })
}

async fn execute_request_approval(
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    // Re-entering on resume? Check the existing approval record first!
    if let Some(existing) = ctx
        .approval_store
        .find_for_node(ctx.workflow_log_id, ctx.node_id)
    {
        let rec = if existing.status == ApprovalStatus::Pending && ctx.now >= existing.expires_at {
            ctx.approval_store
                .mark_timed_out(&existing.approval_id, ctx.now)
                .unwrap_or(existing)
        } else {
            existing
        };
        return Ok(route_approval_record(&rec, ctx));
    }

    let title = args
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Workflow Approval Required")
        .to_string();
    let summary = args
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let risk_level = args
        .get("risk-level")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Medium")
        .to_string();
    let required_approvals = args
        .get("required-approvals")
        .and_then(|v| match v {
            Value::Number(n) => n.as_u64().map(|x| x as u32),
            Value::String(s) => s.trim().parse::<u32>().ok(),
            _ => None,
        })
        .unwrap_or(DEFAULT_APPROVAL_REQUIRED_COUNT)
        .clamp(1, MAX_APPROVAL_REQUIRED_COUNT);
    let timeout_minutes = args
        .get("timeout-minutes")
        .and_then(|v| match v {
            Value::Number(n) => n.as_u64(),
            Value::String(s) => s.trim().parse::<u64>().ok(),
            _ => None,
        })
        .unwrap_or(DEFAULT_APPROVAL_TIMEOUT_MINUTES)
        .clamp(1, MAX_APPROVAL_TIMEOUT_MINUTES);
    let require_different_approver = args
        .get("require-different-approver")
        .map(|v| v == &Value::Bool(true) || v.as_str() == Some("true"))
        .unwrap_or(true);

    let fp_input = format!(
        "{}:{}:{}:{}:{}",
        ctx.project_id, ctx.workflow_id, ctx.node_id, title, summary
    );
    let plan_fingerprint = hex::encode(Sha256::digest(fp_input.as_bytes()));

    let mut notified_channels = Vec::new();
    for channel in ["slack", "microsoft-teams"] {
        let key = format!("notify-{channel}");
        if args.get(&key).and_then(Value::as_bool) == Some(true) {
            notified_channels.push(channel.to_string());
        }
    }

    let record = ApprovalRecord {
        approval_id: Uuid::new_v4().to_string(),
        project_id: ctx.project_id.to_string(),
        workflow_id: ctx.workflow_id.to_string(),
        workflow_log_id: ctx.workflow_log_id.to_string(),
        node_id: ctx.node_id.to_string(),
        title,
        summary,
        risk_level,
        plan_fingerprint,
        required_approvals,
        require_different_approver,
        requested_by_user_id: ctx.started_by_user_id.map(String::from),
        approver_user_ids: Vec::new(),
        decided_by_user_id: None,
        decision_reason: None,
        notified_channels: notified_channels.clone(),
        status: ApprovalStatus::Pending,
        expires_at: ctx.now + chrono::Duration::minutes(timeout_minutes as i64),
        decided_at: None,
    };

    for ch in &notified_channels {
        let card = ApprovalStore::build_interactive_card(&record, ch);
        if let Value::Object(card_map) = card {
            let _ = ctx
                .integration_backend
                .execute_integration("request-approval-notify", ctx.project_id, &card_map)
                .await;
        }
    }

    ctx.approval_store.insert(record.clone());
    Ok(route_approval_record(&record, ctx))
}

fn route_approval_record(
    record: &ApprovalRecord,
    ctx: &mut ComponentRunContext<'_>,
) -> ComponentRunOutcome {
    let rv = json!({
        "approval-id": record.approval_id,
        "status": format!("{:?}", record.status),
        "approved-by-user-id": record.decided_by_user_id.clone().unwrap_or_default(),
        "approver-user-ids": record.approver_user_ids,
        "decision-reason": record.decision_reason.clone().unwrap_or_default(),
        "decided-at": record.decided_at.map(|d| d.to_rfc3339()).unwrap_or_default(),
        "plan-fingerprint": record.plan_fingerprint,
        "notified-channels": record.notified_channels,
    });

    match record.status {
        ApprovalStatus::Approved => {
            ctx.logs
                .push(format!("Approval {} approved.", record.approval_id));
            ComponentRunOutcome::ok("approved", rv)
        }
        ApprovalStatus::Rejected => {
            ctx.logs
                .push(format!("Approval {} rejected.", record.approval_id));
            ComponentRunOutcome::ok("rejected", rv)
        }
        ApprovalStatus::TimedOut => {
            ctx.logs
                .push(format!("Approval {} timed out.", record.approval_id));
            ComponentRunOutcome::ok("timed-out", rv)
        }
        ApprovalStatus::Pending => {
            let rem_ms = record
                .expires_at
                .signed_duration_since(ctx.now)
                .num_milliseconds()
                .max(1_000) as u64;
            ctx.logs.push(format!(
                "Approval {} pending; suspending workflow for up to {rem_ms}ms.",
                record.approval_id
            ));
            ComponentRunOutcome {
                return_values: rv,
                execute_port: "approved".to_string(),
                execute_port_reason: None,
                suspend_for_ms: Some(rem_ms.min(MAX_SLEEP_IN_MS)),
                reenter_current_component_on_resume: true,
            }
        }
    }
}

// ============================================================================
// WorkflowRun (sub-workflow invocation)
// ============================================================================

async fn execute_workflow_run(
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let target_id = args
        .get("workflowId")
        .or_else(|| args.get("workflow-id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if target_id.is_empty() {
        return Ok(ComponentRunOutcome::ok(
            "error",
            json!({ "error": "Workflow ID is required." }),
        ));
    }
    if target_id == ctx.workflow_id {
        return Ok(ComponentRunOutcome::ok(
            "error",
            json!({ "error": "A workflow cannot execute itself." }),
        ));
    }

    let payload = match args.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
            Ok(v) => v,
            Err(e) => {
                return Ok(ComponentRunOutcome::ok(
                    "error",
                    json!({ "error": format!("Arguments must be valid JSON: {e}") }),
                ));
            }
        },
        Some(other) => other.clone(),
    };

    match ctx.child_invoker.invoke_child(target_id, payload).await {
        Ok(res) => Ok(ComponentRunOutcome::ok("out", res)),
        Err(err) => {
            let msg = err.to_string();
            ctx.logs
                .push(format!("Failed to execute child workflow: {msg}"));
            Ok(ComponentRunOutcome::ok("error", json!({ "error": msg })))
        }
    }
}

// ============================================================================
// HTTP / API Components (SSRF-guarded, DNS-pinned, no redirects, 10 MiB cap)
// ============================================================================

async fn execute_api_component(
    method_str: &str,
    append_id: bool,
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let mut raw_url = args
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if raw_url.is_empty() {
        return Ok(ComponentRunOutcome::ok(
            "error",
            json!({ "error": "URL is required." }),
        ));
    }
    if append_id {
        let id = args
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if id.is_empty() {
            return Ok(ComponentRunOutcome::ok(
                "error",
                json!({ "error": "ID is required for API Get By ID." }),
            ));
        }
        let encoded_id = utf8_percent_encode(id, PATH_SEGMENT_SET).to_string();
        raw_url = format!("{}/{}", raw_url.trim_end_matches('/'), encoded_id);
    }

    let parsed = match Url::parse(&raw_url) {
        Ok(u) => u,
        Err(e) => {
            return Ok(ComponentRunOutcome::ok(
                "error",
                json!({ "error": format!("Invalid URL: {e}") }),
            ));
        }
    };
    let host = parsed
        .host_str()
        .unwrap_or("")
        .trim_start_matches('[')
        .trim_end_matches(']');
    let port = parsed.port_or_known_default().unwrap_or(80);

    let resolved_ips = match ctx.dns_lookup.lookup(host, port).await {
        Ok(ips) => ips,
        Err(e) => {
            return Ok(ComponentRunOutcome::ok(
                "error",
                json!({ "error": e.to_string() }),
            ));
        }
    };

    let mut headers = http::HeaderMap::new();
    let header_obj = match args.get("headers") {
        Some(Value::Object(m)) => Some(m.clone()),
        Some(Value::String(s)) => serde_json::from_str::<Map<String, Value>>(s).ok(),
        _ => None,
    };
    if let Some(hmap) = header_obj {
        for (k, v) in hmap {
            let val_str = value_to_plain_text(&v);
            if let (Ok(hn), Ok(hv)) = (
                http::HeaderName::from_bytes(k.as_bytes()),
                http::HeaderValue::from_str(&val_str),
            ) {
                headers.insert(hn, hv);
            }
        }
    }

    let body = args.get("body").and_then(|v| match v {
        Value::Null => None,
        Value::String(s) => Some(bytes::Bytes::from(s.clone().into_bytes())),
        other => serde_json::to_vec(other).ok().map(bytes::Bytes::from),
    });

    let max_attempts = args
        .get("retries")
        .and_then(Value::as_u64)
        .map(|r| (r as u32).saturating_add(1).clamp(1, 5))
        .unwrap_or(1);

    let retry = RetryConfig {
        max_attempts,
        base_delay: Duration::from_millis(50),
        max_delay: Duration::from_secs(2),
        request_timeout: Duration::from_millis(ctx.remaining_workflow_ms.max(1)),
        max_response_bytes: API_COMPONENT_MAX_RESPONSE_BYTES,
    };

    let method = http::Method::from_bytes(method_str.as_bytes()).unwrap_or(http::Method::GET);

    match send_pinned_request(
        ctx.ssrf_policy,
        &retry,
        method,
        &raw_url,
        resolved_ips,
        headers,
        body,
    )
    .await
    {
        Ok(resp) => {
            let mut resp_headers = Map::new();
            for (k, v) in &resp.headers {
                if let Ok(s) = v.to_str() {
                    resp_headers.insert(k.as_str().to_string(), Value::String(s.to_string()));
                }
            }
            let body_json = serde_json::from_slice::<Value>(&resp.body).unwrap_or_else(|_| {
                Value::String(String::from_utf8_lossy(&resp.body).into_owned())
            });
            let port_id = if resp.status.is_success() {
                "success"
            } else {
                "error"
            };
            Ok(ComponentRunOutcome::ok(
                port_id,
                json!({
                    "response-status": resp.status.as_u16(),
                    "response-headers": Value::Object(resp_headers),
                    "response-body": body_json,
                }),
            ))
        }
        Err(err) => Ok(ComponentRunOutcome::ok(
            "error",
            json!({ "error": err.to_string() }),
        )),
    }
}

// ============================================================================
// JavaScript & JavaScriptCheck wired to `ou-sandbox`
// ============================================================================

async fn run_js_in_sandbox(
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ou_sandbox::SandboxResult, WorkflowError> {
    if ctx.remaining_workflow_ms == 0 {
        return Err(WorkflowError::Timeout(
            "Not enough workflow execution time remains to run the JavaScript step.".to_string(),
        ));
    }
    let script_args = match args.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).unwrap_or_else(|_| json!({})),
        Some(other) => other.clone(),
    };
    let code = args.get("code").and_then(Value::as_str).unwrap_or("");
    let opts = SandboxOptions {
        args: script_args,
        script_timeout_ms: ctx.script_timeout_ms,
        remaining_workflow_ms: Some(ctx.remaining_workflow_ms),
        http_policy: ctx.ssrf_policy.clone(),
        http_bridge: ctx.sandbox_http_bridge.clone(),
        ..SandboxOptions::default()
    };
    let res = ctx.sandbox_runner.run_code(code, opts).await;
    for line in &res.log_messages {
        ctx.logs.push(line.clone());
    }
    Ok(res)
}

async fn execute_javascript(
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let res = run_js_in_sandbox(args, ctx).await?;
    if let Some(err) = res.script_error {
        ctx.logs.push(format!("Error running script: {err}"));
        return Ok(ComponentRunOutcome::ok("error", json!({ "error": err })));
    }
    Ok(ComponentRunOutcome::ok(
        "success",
        json!({ "returnValue": res.return_value }),
    ))
}

async fn execute_javascript_check(
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let res = run_js_in_sandbox(args, ctx).await?;
    if let Some(err) = res.script_error {
        ctx.logs.push(format!("Error running script: {err}"));
        return Ok(ComponentRunOutcome::ok("error", json!({ "error": err })));
    }
    let is_yes = match &res.return_value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|v| v != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    };
    let reason = if is_yes {
        "JavaScript check returned a truthy value."
    } else {
        "JavaScript check returned a falsy value."
    };
    Ok(ComponentRunOutcome {
        return_values: json!({
            "returnValue": res.return_value,
            "reason": reason
        }),
        execute_port: if is_yes { "yes" } else { "no" }.to_string(),
        execute_port_reason: Some(reason.to_string()),
        suspend_for_ms: None,
        reenter_current_component_on_resume: false,
    })
}

// ============================================================================
// Pure Data Transformation Components
// ============================================================================

fn execute_json_to_text(args: &Map<String, Value>) -> Result<ComponentRunOutcome, WorkflowError> {
    let val = args.get("json").unwrap_or(&Value::Null);
    let text = serde_json::to_string(val)
        .map_err(|e| WorkflowError::BadData(format!("Failed to serialize JSON: {e}")))?;
    Ok(ComponentRunOutcome::ok("success", json!({ "text": text })))
}

fn execute_text_to_json(args: &Map<String, Value>) -> Result<ComponentRunOutcome, WorkflowError> {
    let raw = args.get("text").and_then(Value::as_str).unwrap_or("");
    match serde_json::from_str::<Value>(raw) {
        Ok(parsed) => Ok(ComponentRunOutcome::ok(
            "success",
            json!({ "json": parsed }),
        )),
        Err(e) => Ok(ComponentRunOutcome::ok(
            "error",
            json!({ "error": format!("Invalid JSON text: {e}") }),
        )),
    }
}

fn execute_merge_json(args: &Map<String, Value>) -> Result<ComponentRunOutcome, WorkflowError> {
    let parse_obj = |key: &str| -> Result<Map<String, Value>, WorkflowError> {
        match args.get(key) {
            Some(Value::Object(m)) => Ok(m.clone()),
            Some(Value::String(s)) => serde_json::from_str::<Map<String, Value>>(s).map_err(|e| {
                WorkflowError::BadData(format!("{key} must be valid JSON object: {e}"))
            }),
            _ => Err(WorkflowError::BadData(format!(
                "{key} must be a JSON object."
            ))),
        }
    };
    let mut merged = parse_obj("json1")?;
    let second = parse_obj("json2")?;
    for (k, v) in second {
        merged.insert(k, v);
    }
    Ok(ComponentRunOutcome::ok(
        "success",
        json!({ "json": Value::Object(merged) }),
    ))
}

fn execute_transform_data(args: &Map<String, Value>) -> Result<ComponentRunOutcome, WorkflowError> {
    let op = args
        .get("operation")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "default".to_string());
    let input = args.get("input");

    match op.as_str() {
        "default" => {
            let empty = is_empty_condition_value(input);
            let fallback = args
                .get("fallback")
                .cloned()
                .unwrap_or(Value::String(String::new()));
            let res = if empty {
                fallback
            } else {
                input.cloned().unwrap_or(Value::Null)
            };
            Ok(ComponentRunOutcome::ok(
                "success",
                json!({ "result": res, "matched": !empty }),
            ))
        }
        "format-date" => {
            let dt = input.and_then(parse_date_input);
            let Some(dt) = dt else {
                return Ok(ComponentRunOutcome::ok(
                    "error",
                    json!({ "result": "", "matched": false, "error": "Invalid date input." }),
                ));
            };
            let fmt = args
                .get("date-format")
                .and_then(Value::as_str)
                .unwrap_or("iso")
                .to_ascii_lowercase();
            let formatted: Value = match fmt.as_str() {
                "date-only" => Value::String(dt.format("%Y-%m-%d").to_string()),
                "time-only" => Value::String(dt.format("%H:%M:%S").to_string()),
                "unix-seconds" => json!(dt.timestamp()),
                "unix-ms" => json!(dt.timestamp_millis()),
                _ => Value::String(dt.to_rfc3339()),
            };
            Ok(ComponentRunOutcome::ok(
                "success",
                json!({ "result": formatted, "matched": true }),
            ))
        }
        "regex-extract" => {
            let pattern = args.get("pattern").and_then(Value::as_str).unwrap_or("");
            let text = input.map(value_to_plain_text).unwrap_or_default();
            if pattern.is_empty()
                || pattern.len() > TRANSFORM_MAX_REGEX_PATTERN_LEN
                || text.len() > TRANSFORM_MAX_REGEX_INPUT_LEN
            {
                return Ok(ComponentRunOutcome::ok(
                    "error",
                    json!({ "result": "", "matched": false, "error": "Invalid regex pattern or input length." }),
                ));
            }
            let Ok(re) = LinearRegex::new(pattern) else {
                return Ok(ComponentRunOutcome::ok(
                    "error",
                    json!({ "result": "", "matched": false, "error": "Invalid regular expression." }),
                ));
            };
            let mut caps = re.create_captures();
            re.captures(&text, &mut caps);
            if !caps.is_match() {
                return Ok(ComponentRunOutcome::ok(
                    "success",
                    json!({ "result": "", "matched": false }),
                ));
            }
            let group_idx = args
                .get("group")
                .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
                .map(|g| g as usize)
                .unwrap_or_else(|| if caps.group_len() > 1 { 1 } else { 0 });
            let extracted = caps
                .get_group(group_idx)
                .and_then(|sp| text.get(sp.start..sp.end))
                .unwrap_or("");
            Ok(ComponentRunOutcome::ok(
                "success",
                json!({ "result": extracted, "matched": true }),
            ))
        }
        "replace" => {
            let search = args.get("search").and_then(Value::as_str).unwrap_or("");
            let replacement = args
                .get("replacement")
                .and_then(Value::as_str)
                .unwrap_or("");
            let text = input.map(value_to_plain_text).unwrap_or_default();
            if search.is_empty() {
                return Ok(ComponentRunOutcome::ok(
                    "error",
                    json!({ "result": text, "matched": false, "error": "Search text is required." }),
                ));
            }
            let matched = text.contains(search);
            Ok(ComponentRunOutcome::ok(
                "success",
                json!({ "result": text.replace(search, replacement), "matched": matched }),
            ))
        }
        "split" => {
            let text = input.map(value_to_plain_text).unwrap_or_default();
            let delim = args
                .get("delimiter")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(unescape_delimiter)
                .unwrap_or_else(|| ",".to_string());
            let parts: Vec<String> = if text.is_empty() {
                Vec::new()
            } else {
                text.split(&delim).map(|p| p.trim().to_string()).collect()
            };
            let matched = !parts.is_empty();
            Ok(ComponentRunOutcome::ok(
                "success",
                json!({ "result": parts, "matched": matched }),
            ))
        }
        "join" => {
            let delim = args
                .get("join-delimiter")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(unescape_delimiter)
                .unwrap_or_else(|| ", ".to_string());
            let items: Vec<String> = match input {
                Some(Value::Array(arr)) => arr.iter().map(value_to_plain_text).collect(),
                Some(other) => vec![value_to_plain_text(other)],
                None => Vec::new(),
            };
            let matched = !items.is_empty();
            Ok(ComponentRunOutcome::ok(
                "success",
                json!({ "result": items.join(&delim), "matched": matched }),
            ))
        }
        "lowercase" => {
            let t = input.map(value_to_plain_text).unwrap_or_default();
            Ok(ComponentRunOutcome::ok(
                "success",
                json!({ "result": t.to_lowercase(), "matched": !t.is_empty() }),
            ))
        }
        "uppercase" => {
            let t = input.map(value_to_plain_text).unwrap_or_default();
            Ok(ComponentRunOutcome::ok(
                "success",
                json!({ "result": t.to_uppercase(), "matched": !t.is_empty() }),
            ))
        }
        "trim" => {
            let t = input.map(value_to_plain_text).unwrap_or_default();
            Ok(ComponentRunOutcome::ok(
                "success",
                json!({ "result": t.trim(), "matched": !t.is_empty() }),
            ))
        }
        other => Ok(ComponentRunOutcome::ok(
            "error",
            json!({ "result": "", "matched": false, "error": format!("Unsupported transform operation: {other}") }),
        )),
    }
}

fn parse_date_input(val: &Value) -> Option<DateTime<Utc>> {
    match val {
        Value::Number(n) => {
            let v = n.as_i64()?;
            if v.abs() < 100_000_000_000 {
                DateTime::from_timestamp(v, 0)
            } else {
                DateTime::from_timestamp_millis(v)
            }
        }
        Value::String(s) => {
            let t = s.trim();
            if let Ok(num) = t.parse::<i64>() {
                return parse_date_input(&json!(num));
            }
            DateTime::parse_from_rfc3339(t)
                .ok()
                .map(|d| d.with_timezone(&Utc))
        }
        _ => None,
    }
}

// ============================================================================
// Integration & Dynamic BaseModel Components
// ============================================================================

async fn execute_integration_step(
    component_id: &str,
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
    success_port: &str,
) -> Result<ComponentRunOutcome, WorkflowError> {
    match ctx
        .integration_backend
        .execute_integration(component_id, ctx.project_id, args)
        .await
    {
        Ok(val) => Ok(ComponentRunOutcome::ok(success_port, val)),
        Err(err) => {
            let msg = err.to_string();
            ctx.logs.push(format!("{component_id} failed: {msg}"));
            Ok(ComponentRunOutcome::ok("error", json!({ "error": msg })))
        }
    }
}

async fn execute_base_model_component(
    component_id: &str,
    table_name: &str,
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    if component_id.ends_with("-on-create")
        || component_id.ends_with("-on-update")
        || component_id.ends_with("-on-create-or-update")
        || component_id.ends_with("-on-delete")
    {
        let mut data = args
            .get("data")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(id_val) = args.get("_id") {
            data.insert("_id".to_string(), id_val.clone());
        }
        if let Some(record_id) = data.get("_id").and_then(Value::as_str) {
            if ctx
                .model_store
                .is_private_record(table_name, record_id)
                .await
            {
                let msg = workflow_private_record_refusal(table_name);
                ctx.logs.push(msg.clone());
                return Err(WorkflowError::PrivateRecordRefused(msg));
            }
        }
        let mut rv = Map::new();
        rv.insert("model".to_string(), Value::Object(data));
        if let Some(wh) = args.get("what-happened") {
            rv.insert("what-happened".to_string(), wh.clone());
        }
        return Ok(ComponentRunOutcome::ok("success", Value::Object(rv)));
    }

    let query = extract_json_map(args.get("query"));
    let data = extract_json_map(args.get("data"));

    if component_id.ends_with("-create-one") {
        return match ctx
            .model_store
            .create_one(table_name, ctx.project_id, data)
            .await
        {
            Ok(rec) => Ok(ComponentRunOutcome::ok("success", json!({ "model": rec }))),
            Err(e) => Ok(ComponentRunOutcome::ok(
                "error",
                json!({ "error": e.to_string() }),
            )),
        };
    }
    if component_id.ends_with("-create-many") {
        let items = args
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut created = Vec::new();
        for item in items {
            if let Value::Object(m) = item {
                match ctx
                    .model_store
                    .create_one(table_name, ctx.project_id, m)
                    .await
                {
                    Ok(rec) => created.push(rec),
                    Err(e) => {
                        return Ok(ComponentRunOutcome::ok(
                            "error",
                            json!({ "error": e.to_string() }),
                        ));
                    }
                }
            }
        }
        return Ok(ComponentRunOutcome::ok(
            "success",
            json!({ "models": created }),
        ));
    }
    if component_id.ends_with("-find-one") {
        let found = ctx
            .model_store
            .find_many(table_name, ctx.project_id, &query, 1)
            .await?;
        let model = found.into_iter().next().unwrap_or(Value::Null);
        return Ok(ComponentRunOutcome::ok(
            "success",
            json!({ "model": model }),
        ));
    }
    if component_id.ends_with("-find-many") {
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map(|l| l as usize)
            .unwrap_or(100)
            .min(1_000);
        let found = ctx
            .model_store
            .find_many(table_name, ctx.project_id, &query, limit)
            .await?;
        return Ok(ComponentRunOutcome::ok(
            "success",
            json!({ "models": found }),
        ));
    }
    if component_id.ends_with("-update-one") {
        let updated = ctx
            .model_store
            .update_many(table_name, ctx.project_id, &query, &data, 1)
            .await?;
        let model = updated.into_iter().next().unwrap_or(Value::Null);
        return Ok(ComponentRunOutcome::ok(
            "success",
            json!({ "model": model }),
        ));
    }
    if component_id.ends_with("-update-many") {
        let updated = ctx
            .model_store
            .update_many(table_name, ctx.project_id, &query, &data, 1_000)
            .await?;
        return Ok(ComponentRunOutcome::ok(
            "success",
            json!({ "models": updated }),
        ));
    }
    if component_id.ends_with("-delete-one") {
        let count = ctx
            .model_store
            .delete_many(table_name, ctx.project_id, &query, 1)
            .await?;
        return Ok(ComponentRunOutcome::ok(
            "success",
            json!({ "deletedCount": count }),
        ));
    }
    if component_id.ends_with("-delete-many") {
        let count = ctx
            .model_store
            .delete_many(table_name, ctx.project_id, &query, 1_000)
            .await?;
        return Ok(ComponentRunOutcome::ok(
            "success",
            json!({ "deletedCount": count }),
        ));
    }

    Err(WorkflowError::BadData(format!(
        "Unsupported BaseModel component action: {component_id}"
    )))
}

fn extract_json_map(val: Option<&Value>) -> Map<String, Value> {
    match val {
        Some(Value::Object(m)) => m.clone(),
        Some(Value::String(s)) => serde_json::from_str::<Map<String, Value>>(s).unwrap_or_default(),
        _ => Map::new(),
    }
}

fn value_to_plain_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn value_to_log_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn unescape_delimiter(raw: &str) -> String {
    raw.replace("\\n", "\n")
        .replace("\\r", "\r")
        .replace("\\t", "\t")
}

/// Default DNS lookup factory for `ComponentRunContext`.
pub fn default_dns_lookup() -> Arc<dyn DnsLookup> {
    Arc::new(TokioDnsLookup)
}
