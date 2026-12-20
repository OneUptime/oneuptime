//! Complete static built-in workflow component catalog (all 44 static components across
//! Triggers, Control Flow, HTTP/API, JavaScript, Messaging/On-Call, and Data/AI/Integrations)
//! PLUS dynamic BaseModel triggers and CRUD actions generated straight from `ou-schema-ir`.

use crate::principal::RunPrincipal;
use crate::types::{IncidentSeveritySummary, WorkflowError};
use async_trait::async_trait;
#[cfg(any(test, feature = "testkit"))]
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_http_kit::SsrfPolicy;
use ou_sandbox::{DnsLookup, HttpBridge, SandboxRunner, TokioDnsLookup};
use ou_schema_ir::pg_tables;
#[cfg(any(test, feature = "testkit"))]
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
#[cfg(any(test, feature = "testkit"))]
use std::collections::BTreeSet;
use std::fmt::{self, Debug};
use std::sync::Arc;
#[cfg(any(test, feature = "testkit"))]
use uuid::Uuid;

pub use crate::base_model::base_model_descriptors_for_table;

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
#[derive(Clone)]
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

impl fmt::Debug for ComponentRunOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let return_keys: Option<Vec<&String>> =
            self.return_values.as_object().map(|m| m.keys().collect());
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

pub use crate::approval::{ApprovalDecision, ApprovalRecord, ApprovalStatus, ApprovalStore};

/// Callback interface for invoking a child workflow from the `workflow-run` component.
#[async_trait]
pub trait ChildWorkflowInvoker: Send + Sync + Debug {
    /// Queues `target_workflow_id` to run with `payload`, or says why not.
    async fn invoke_child(
        &self,
        target_workflow_id: &str,
        payload: Value,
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
    /// caller (excluding private records).
    async fn find_many(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        limit: usize,
    ) -> Result<Vec<Value>, WorkflowError>;

    /// Updates matching records in `table_name` in the run's project, as the run's caller.
    async fn update_many(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        data: &Map<String, Value>,
        limit: usize,
    ) -> Result<Vec<Value>, WorkflowError>;

    /// Deletes matching records in `table_name` in the run's project, as the run's caller.
    async fn delete_many(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        limit: usize,
    ) -> Result<usize, WorkflowError>;

    /// Lists `IncidentSeverity` records in `project_id` ordered by `order` ascending
    /// (as root, matching `HuntressWorkflowTrigger.getIncidentSeverityId`).
    async fn list_project_incident_severities(
        &self,
        _project_id: &str,
    ) -> Result<Vec<IncidentSeveritySummary>, WorkflowError> {
        Ok(Vec::new())
    }

    /// Creates one record in `table_name` with optional `misc_data_props` (such as
    /// `ownerUsers` / `ownerTeams` and `createdIncidentTemplateId`). Defaults to [`Self::create_one`].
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
    /// `customFields` JSON object (`#4469`), preserving every other custom field key.
    #[allow(clippy::too_many_arguments)]
    async fn update_many_merging_custom_fields(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        data: &Map<String, Value>,
        written_custom_fields: &Map<String, Value>,
        skip: usize,
        limit: usize,
    ) -> Result<Vec<Value>, WorkflowError> {
        let fetch_limit = skip.saturating_add(limit);
        let found = self
            .find_many(table_name, principal, query, fetch_limit)
            .await?;
        let mut updated = Vec::new();
        for rec in found.into_iter().skip(skip).take(limit) {
            let Some(id) = rec.get("_id").cloned() else {
                continue;
            };
            let mut merged_cf = rec
                .get("customFields")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            for (k, v) in written_custom_fields {
                merged_cf.insert(k.clone(), v.clone());
            }
            let mut row_patch = data.clone();
            row_patch.insert("customFields".to_string(), Value::Object(merged_cf));
            let by_id = Map::from_iter([("_id".to_string(), id)]);
            let rows = self
                .update_many(table_name, principal, &by_id, &row_patch, 1)
                .await?;
            updated.extend(rows);
        }
        Ok(updated)
    }

    /// Resolves project-member user IDs from candidate user UUIDs and email addresses
    /// (used by `Create One` `ownerUsers` and `Page Users`).
    async fn resolve_project_member_user_ids(
        &self,
        _project_id: &str,
        user_ids: &[String],
        _emails: &[String],
    ) -> Result<Vec<String>, WorkflowError> {
        Ok(user_ids.to_vec())
    }

    /// Loads a stored `"File"` row belonging to `project_id` by file ID for
    /// `get-files-from-markdown` and `get-attachments-from-record`.
    async fn load_file_by_id(
        &self,
        _project_id: &str,
        _file_id: &str,
    ) -> Result<Option<StoredWorkflowFile>, WorkflowError> {
        Ok(None)
    }

    /// Loads a stored `"File"` row belonging to `project_id` by its `accessToken`
    /// (`/file/image/access-token/<token>`) for `get-files-from-markdown`.
    async fn load_file_by_access_token(
        &self,
        _project_id: &str,
        _access_token: &str,
    ) -> Result<Option<StoredWorkflowFile>, WorkflowError> {
        Ok(None)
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

/// Binary file record loaded from the `"File"` table for workflow file/attachment steps.
#[derive(Debug, Clone)]
pub struct StoredWorkflowFile {
    /// File UUID.
    pub id: String,
    /// Original file name.
    pub name: String,
    /// MIME type (`fileType`).
    pub mime_type: String,
    /// Raw file bytes (`file` column).
    pub bytes: Vec<u8>,
}

/// Thread-safe in-memory `BaseModelStore` enforcing project isolation and private-record refusal
/// (for tests).
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryBaseModelStore {
    /// Map `(table_name, id)` -> record JSON object.
    records: Mutex<BTreeMap<(String, String), Map<String, Value>>>,
    /// Set of `(table_name, id)` explicitly flagged as private (or linked to private records).
    private_ids: Mutex<BTreeSet<(String, String)>>,
}

#[cfg(any(test, feature = "testkit"))]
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
            let Some(actual) = record.get(key) else {
                return false;
            };
            if let Some(op_obj) = expected.as_object() {
                if op_obj.get("_type").and_then(Value::as_str) == Some("Includes") {
                    let allowed = op_obj
                        .get("value")
                        .and_then(Value::as_array)
                        .map(|arr| arr.contains(actual))
                        .unwrap_or(false);
                    if !allowed {
                        return false;
                    }
                    continue;
                }
                if key == "customFields" {
                    let Some(actual_obj) = actual.as_object() else {
                        return false;
                    };
                    let all_match = op_obj
                        .iter()
                        .all(|(cf_k, cf_v)| actual_obj.get(cf_k) == Some(cf_v));
                    if !all_match {
                        return false;
                    }
                    continue;
                }
            }
            if actual != expected {
                return false;
            }
        }
        true
    }
}

#[cfg(any(test, feature = "testkit"))]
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
        principal: &RunPrincipal,
        mut data: Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        let project_id = principal.project_id.as_str();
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
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        limit: usize,
    ) -> Result<Vec<Value>, WorkflowError> {
        let project_id = principal.project_id.as_str();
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
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        data: &Map<String, Value>,
        limit: usize,
    ) -> Result<Vec<Value>, WorkflowError> {
        let project_id = principal.project_id.as_str();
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
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        limit: usize,
    ) -> Result<usize, WorkflowError> {
        let project_id = principal.project_id.as_str();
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

    async fn list_project_incident_severities(
        &self,
        project_id: &str,
    ) -> Result<Vec<IncidentSeveritySummary>, WorkflowError> {
        let records = self.records.lock();
        let mut severities: Vec<IncidentSeveritySummary> = records
            .iter()
            .filter(|((tbl, _), rec)| {
                tbl == "IncidentSeverity"
                    && rec.get("projectId").and_then(Value::as_str) == Some(project_id)
            })
            .map(|((_, id), rec)| {
                let name = rec
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let order = rec
                    .get("order")
                    .and_then(|v| v.as_i64().or_else(|| v.as_u64().map(|n| n as i64)))
                    .unwrap_or(i64::MAX);
                let is_archived = rec.get("isArchived").and_then(Value::as_bool) == Some(true);
                IncidentSeveritySummary {
                    id: id.clone(),
                    name,
                    order,
                    is_archived,
                }
            })
            .collect();
        severities.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
        Ok(severities)
    }

    async fn create_one_with_misc(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        mut data: Map<String, Value>,
        misc_data_props: Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        if let Some(tpl_id) = misc_data_props
            .get("createdIncidentTemplateId")
            .and_then(Value::as_str)
        {
            data.insert(
                "createdIncidentTemplateId".to_string(),
                Value::String(tpl_id.to_string()),
            );
        }
        let created = self.create_one(table_name, principal, data).await?;
        let created_id = created
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if !created_id.is_empty() {
            let (owner_user_tbl, owner_team_tbl, record_col) = match table_name {
                "Incident" => (
                    Some("IncidentOwnerUser"),
                    Some("IncidentOwnerTeam"),
                    "incidentId",
                ),
                "Alert" => (Some("AlertOwnerUser"), Some("AlertOwnerTeam"), "alertId"),
                "Monitor" => (
                    Some("MonitorOwnerUser"),
                    Some("MonitorOwnerTeam"),
                    "monitorId",
                ),
                _ => (None, None, ""),
            };
            if let (Some(tbl), Some(users)) = (
                owner_user_tbl,
                misc_data_props.get("ownerUsers").and_then(Value::as_array),
            ) {
                for user in users {
                    let uid = user
                        .as_str()
                        .or_else(|| user.get("_id").and_then(Value::as_str))
                        .unwrap_or_default();
                    if !uid.is_empty() {
                        let mut link = Map::new();
                        link.insert(record_col.to_string(), Value::String(created_id.clone()));
                        link.insert("userId".to_string(), Value::String(uid.to_string()));
                        let _ = self.create_one(tbl, principal, link).await;
                    }
                }
            }
            if let (Some(tbl), Some(teams)) = (
                owner_team_tbl,
                misc_data_props.get("ownerTeams").and_then(Value::as_array),
            ) {
                for team in teams {
                    let tid = team
                        .as_str()
                        .or_else(|| team.get("_id").and_then(Value::as_str))
                        .unwrap_or_default();
                    if !tid.is_empty() {
                        let mut link = Map::new();
                        link.insert(record_col.to_string(), Value::String(created_id.clone()));
                        link.insert("teamId".to_string(), Value::String(tid.to_string()));
                        let _ = self.create_one(tbl, principal, link).await;
                    }
                }
            }
        }
        Ok(created)
    }

    async fn resolve_project_member_user_ids(
        &self,
        project_id: &str,
        user_ids: &[String],
        emails: &[String],
    ) -> Result<Vec<String>, WorkflowError> {
        let records = self.records.lock();
        let mut found = Vec::new();
        let mut seen = BTreeSet::new();
        let any_seeded_users = records.keys().any(|(tbl, _)| tbl == "User");
        for uid in user_ids {
            let has_user = records.iter().any(|((tbl, id), rec)| {
                tbl == "User"
                    && id.eq_ignore_ascii_case(uid)
                    && rec
                        .get("projectId")
                        .and_then(Value::as_str)
                        .is_none_or(|p| p == project_id)
            });
            if (has_user || !any_seeded_users) && seen.insert(uid.to_lowercase()) {
                found.push(uid.clone());
            }
        }
        for email in emails {
            let wanted = email.trim().to_lowercase();
            for ((tbl, id), rec) in records.iter() {
                if tbl == "User"
                    && rec
                        .get("email")
                        .and_then(Value::as_str)
                        .is_some_and(|e| e.trim().to_lowercase() == wanted)
                    && seen.insert(id.to_lowercase())
                {
                    found.push(id.clone());
                }
            }
        }
        Ok(found)
    }

    async fn load_file_by_id(
        &self,
        project_id: &str,
        file_id: &str,
    ) -> Result<Option<StoredWorkflowFile>, WorkflowError> {
        let records = self.records.lock();
        for ((tbl, id), rec) in records.iter() {
            if tbl == "File" && id.eq_ignore_ascii_case(file_id) {
                if let Some(file_proj) = rec.get("projectId").and_then(Value::as_str) {
                    if !file_proj.eq_ignore_ascii_case(project_id) {
                        return Ok(None);
                    }
                }
                return Ok(Some(stored_file_from_record(id, rec)));
            }
        }
        Ok(None)
    }

    async fn load_file_by_access_token(
        &self,
        project_id: &str,
        access_token: &str,
    ) -> Result<Option<StoredWorkflowFile>, WorkflowError> {
        let records = self.records.lock();
        for ((tbl, id), rec) in records.iter() {
            if tbl == "File"
                && rec
                    .get("accessToken")
                    .and_then(Value::as_str)
                    .is_some_and(|tok| tok == access_token)
            {
                if let Some(file_proj) = rec.get("projectId").and_then(Value::as_str) {
                    if !file_proj.eq_ignore_ascii_case(project_id) {
                        return Ok(None);
                    }
                }
                return Ok(Some(stored_file_from_record(id, rec)));
            }
        }
        Ok(None)
    }

    async fn find_or_create_project_label(
        &self,
        project_id: &str,
        label_name: &str,
    ) -> Result<Option<String>, WorkflowError> {
        let trimmed = label_name.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let wanted_lower = trimmed.to_lowercase();
        let mut records = self.records.lock();
        for ((tbl, id), rec) in records.iter() {
            if tbl == "Label"
                && rec.get("projectId").and_then(Value::as_str) == Some(project_id)
                && rec
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| n.trim().to_lowercase() == wanted_lower)
            {
                return Ok(Some(id.clone()));
            }
        }
        let id = Uuid::new_v4().to_string();
        let mut rec = Map::new();
        rec.insert("_id".to_string(), Value::String(id.clone()));
        rec.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        rec.insert("name".to_string(), Value::String(trimmed.to_string()));
        rec.insert(
            "color".to_string(),
            Value::String(crate::huntress::pick_color_for_name(trimmed).to_string()),
        );
        records.insert(("Label".to_string(), id.clone()), rec);
        Ok(Some(id))
    }
}

#[cfg(any(test, feature = "testkit"))]
fn stored_file_from_record(id: &str, rec: &Map<String, Value>) -> StoredWorkflowFile {
    let name = rec
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("file")
        .to_string();
    let mime_type = rec
        .get("fileType")
        .and_then(Value::as_str)
        .unwrap_or("application/octet-stream")
        .to_string();
    let bytes = rec
        .get("file")
        .and_then(Value::as_str)
        .map(|s| {
            base64::engine::general_purpose::STANDARD
                .decode(s)
                .unwrap_or_else(|_| s.as_bytes().to_vec())
        })
        .unwrap_or_default();
    StoredWorkflowFile {
        id: id.to_string(),
        name,
        mime_type,
        bytes,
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
    /// Whether the run resumed after waiting (Node's `isResume`): told to every
    /// step of a resumed run, as Node tells it.
    pub is_resume: bool,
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
    pub fn execute<'a>(
        &'a self,
        component_id: &'a str,
        args: &'a Map<String, Value>,
        ctx: &'a mut ComponentRunContext<'_>,
    ) -> crate::engine::BoxFuture<'a, Result<ComponentRunOutcome, WorkflowError>> {
        Box::pin(self.dispatch(component_id, args, ctx))
    }

    async fn dispatch(
        &self,
        component_id: &str,
        args: &Map<String, Value>,
        ctx: &mut ComponentRunContext<'_>,
    ) -> Result<ComponentRunOutcome, WorkflowError> {
        // Dynamic BaseModel triggers & CRUD actions generated from ou-schema-ir
        let table_name = self
            .get(component_id)
            .and_then(|desc| desc.table_name.as_ref());
        if let Some(table_name) = table_name {
            return crate::base_model::run_base_model_component(
                component_id,
                table_name,
                args,
                ctx.model_store.as_ref(),
                ctx.principal,
                ctx.logs,
            )
            .await;
        }

        match component_id {
            // --- 5 Static Triggers ---
            "webhook" | "manual" | "schedule" | "incoming-email" => {
                Ok(ComponentRunOutcome::ok("out", Value::Object(args.clone())))
            }
            "huntress-incident-report" => crate::huntress::run_huntress_trigger(args, ctx).await,

            // --- 8 Control Flow & Orchestration ---
            "if-else" => crate::condition::run_if_else(args, ctx.logs),
            "switch" => crate::condition::run_switch(args, ctx.logs),
            "for-each" => Ok(crate::for_each::run_for_each(args, ctx.logs)),
            "sleep" => Ok(crate::sleep::run_sleep(args, ctx.logs)),
            "request-approval" => Ok(crate::approval::run_request_approval(args, ctx).await),
            "workflow-run" => Ok(crate::child_workflow::run_workflow_run(args, ctx).await),
            "runbook-run" => {
                crate::integration_step::run_integration_step(component_id, args, ctx).await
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
            "transform-data" => Ok(crate::transform::run_transform_data(args, ctx.logs)),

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
                crate::integration_step::run_integration_step(component_id, args, ctx).await
            }

            _ => Err(WorkflowError::BadData(
                crate::engine::unknown_component_message(component_id),
            )),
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
    let mut out = Vec::with_capacity(44);
    out.extend(trigger_and_control_flow_descriptors());
    out.extend(api_code_and_messaging_descriptors());
    out.extend(data_ai_and_integration_descriptors());
    out
}

fn trigger_and_control_flow_descriptors() -> Vec<ComponentDescriptor> {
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
            &[],
            &[],
            &[],
        ),
        desc(
            "for-each",
            "For Each (Loop)",
            ControlFlow,
            false,
            true,
            &["success", "empty", "error"],
            &[],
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
            "Run Runbook",
            ControlFlow,
            false,
            false,
            &["out", "error"],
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
    ]
}

fn api_code_and_messaging_descriptors() -> Vec<ComponentDescriptor> {
    use ComponentCategory::*;
    vec![
        // 6 HTTP / API
        desc(
            "api-get",
            "API Get (JSON)",
            Api,
            false,
            false,
            &["success", "error"],
            &["request-body"],
            &["request-headers"],
            &[],
        ),
        desc(
            "api-get-by-id",
            "API Get By ID (JSON)",
            Api,
            false,
            false,
            &["success", "error"],
            &[],
            &["request-headers"],
            &[],
        ),
        desc(
            "api-post",
            "API Post (JSON)",
            Api,
            false,
            false,
            &["success", "error"],
            &["request-body"],
            &["request-headers"],
            &[],
        ),
        desc(
            "api-put",
            "API Put (JSON)",
            Api,
            false,
            false,
            &["success", "error"],
            &["request-body"],
            &["request-headers"],
            &[],
        ),
        desc(
            "api-patch",
            "API Patch (JSON)",
            Api,
            false,
            false,
            &["success", "error"],
            &["request-body"],
            &["request-headers"],
            &[],
        ),
        desc(
            "api-delete",
            "API Delete (JSON)",
            Api,
            false,
            false,
            &["success", "error"],
            &["request-body"],
            &["request-headers"],
            &[],
        ),
        // 2 Custom JS
        desc(
            "javascript",
            "Run Custom JavaScript",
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
            &[],
            &["smtp-password"],
            &[],
        ),
        desc(
            "slack-send-message-to-channel",
            "Send Message to Slack",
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
            "Send Message to Discord",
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
            "Send Message to Teams",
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
            "Send Message to Telegram",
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
            "Send Message to IRC",
            MessagingAndOnCall,
            false,
            false,
            &["success", "error"],
            &[],
            &["channel-key", "server-password", "sasl-password"],
            &[],
        ),
        desc(
            "mattermost-send-message-to-channel",
            "Send Message to Mattermost",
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
            "Page a Team",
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
            "Page Whoever Is On Call",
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
            "Page an On-Call Policy",
            MessagingAndOnCall,
            false,
            false,
            &["success", "error"],
            &[],
            &[],
            &[],
        ),
    ]
}

fn data_ai_and_integration_descriptors() -> Vec<ComponentDescriptor> {
    use ComponentCategory::*;
    vec![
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
            "Generate Text with AI",
            DataAiAndIntegrations,
            false,
            false,
            &["success", "error"],
            &["context", "output-schema"],
            &["system-prompt", "prompt", "context"],
            &["response", "structured-output"],
        ),
        desc(
            "verify-production-health",
            "Verify Production Health",
            DataAiAndIntegrations,
            false,
            false,
            &["healthy", "regressed"],
            &[],
            &[],
            &[],
        ),
        desc(
            "get-files-from-markdown",
            "Get Files From Markdown",
            DataAiAndIntegrations,
            false,
            false,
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
            false,
            &["success", "error"],
            &[],
            &[],
            &["files"],
        ),
        desc(
            "incident-from-another-tool",
            "Incident From Another Tool",
            DataAiAndIntegrations,
            false,
            false,
            &["opened", "updated", "unchanged", "error"],
            &["custom-fields"],
            &[],
            &[],
        ),
        desc(
            "alert-from-another-tool",
            "Alert From Another Tool",
            DataAiAndIntegrations,
            false,
            false,
            &["opened", "updated", "unchanged", "error"],
            &["custom-fields"],
            &[],
            &[],
        ),
        desc(
            "openstack-propose-fix",
            "Propose an OpenStack fix",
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
            "Update Zabbix Problem",
            DataAiAndIntegrations,
            false,
            false,
            &["updated", "unchanged", "error"],
            &[],
            &["api-token"],
            &[],
        ),
    ]
}

// ============================================================================
// Pure Data Transformation Components
// ============================================================================

// ============================================================================
// Integration & Dynamic BaseModel Components
// ============================================================================

/// Default DNS lookup factory for `ComponentRunContext`.
pub fn default_dns_lookup() -> Arc<dyn DnsLookup> {
    Arc::new(TokioDnsLookup)
}
