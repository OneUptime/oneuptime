//! Restricted-column retry loop, argument extraction, and MCP tool execution backend.

//!   `AlwaysAskWrites` Data Security human-approval refusals, tenant/RBAC permission checks,
//!   and 10-attempt restricted-column stripping on read retries.

#[cfg(any(test, feature = "testkit"))]
use crate::always_ask::{asks_in_every_mode_refusal, find_always_ask_changes};
#[cfg(any(test, feature = "testkit"))]
use crate::toolsets::AVAILABLE_TOOLSETS;
use async_trait::async_trait;
use ou_db_pg::UserPermission;
#[cfg(any(test, feature = "testkit"))]
use serde_json::json;
use serde_json::{Map, Value};
#[cfg(any(test, feature = "testkit"))]
use std::collections::{BTreeMap, HashMap, HashSet};
#[cfg(any(test, feature = "testkit"))]
use std::sync::Arc;

/// Default pagination limit for MCP `list_*` tools.
use super::*;

// ============================================================================
// 4. Restricted-Column Retry Loop (Up to 10 Retries) & Tool Execution Backend
// ============================================================================

/// Error returned by backend CRUD reads when a selected column is restricted for the caller.
#[derive(Debug, Clone, PartialEq)]
pub enum BackendReadError {
    /// Backend refused `column` in `select`; caller should strip it and retry.
    RestrictedColumn(String),
    /// Non-retryable backend error.
    Other(String),
    /// The read was refused as its route would have refused it, with that route's status code
    /// and answer.
    Refused(McpToolFailure),
}

/// Executes a read query while stripping any restricted column rejected by the backend up to 10 times.
pub async fn execute_read_with_column_retry<F, Fut>(
    initial_select: Vec<String>,
    run_query: F,
) -> Result<(Value, Vec<String>), String>
where
    F: FnMut(Vec<String>) -> Fut,
    Fut: std::future::Future<Output = Result<Value, BackendReadError>>,
{
    execute_read_with_column_retry_reporting_status(initial_select, run_query)
        .await
        .map_err(|failure| failure.message)
}

/// [`execute_read_with_column_retry`], with a refused read's status code and answer kept
/// ([`BackendReadError::Refused`]), for the error result `tools/call` answers with.
pub async fn execute_read_with_column_retry_reporting_status<F, Fut>(
    initial_select: Vec<String>,
    mut run_query: F,
) -> Result<(Value, Vec<String>), McpToolFailure>
where
    F: FnMut(Vec<String>) -> Fut,
    Fut: std::future::Future<Output = Result<Value, BackendReadError>>,
{
    let mut select: Vec<String> = initial_select;
    let mut stripped: Vec<String> = Vec::new();
    for _ in 0..=MAX_SELECT_COLUMN_RETRIES {
        match run_query(select.clone()).await {
            Ok(val) => return Ok((val, stripped)),
            Err(BackendReadError::RestrictedColumn(col)) => {
                let before = select.len();
                select.retain(|c| c != &col);
                if select.len() == before {
                    return Err(McpToolFailure::from(format!(
                        "Backend rejected column '{col}' which was not in select list"
                    )));
                }
                stripped.push(col);
            }
            Err(BackendReadError::Other(msg)) => return Err(McpToolFailure::from(msg)),
            Err(BackendReadError::Refused(failure)) => return Err(failure),
        }
    }
    Err(McpToolFailure::from(format!(
        "Read query failed after stripping {MAX_SELECT_COLUMN_RETRIES} restricted columns"
    )))
}

/// Authenticated execution context passed to `McpToolBackend::execute_tool`.
#[derive(Clone, Default)]
pub struct ToolExecutionContext {
    /// Acting project UUID (empty for public tools).
    pub project_id: Option<String>,
    /// Acting user UUID (set for OAuth principals).
    pub user_id: Option<String>,
    /// Acting user email (set for OAuth principals).
    pub user_email: Option<String>,
    /// Acting user display name (set for OAuth principals).
    pub user_name: Option<String>,
    /// True when authenticated via MCP OAuth (`oumcp_at_`), false for API keys/anonymous.
    pub is_oauth: bool,
    /// 60-second signed delegation token (for OAuth calls; NEVER raw `oumcp_at_`).
    pub delegation_token: Option<String>,
    /// The API key the call came with, as it came: what a tool that reads one of OneUptime's
    /// routes sends as the caller, as Node's tools sent it (`McpCredential.getApiHeaders`).
    pub api_key: Option<String>,
    /// The UUID of the project's API key the call came with.
    pub api_key_id: Option<String>,
    /// Structured `(http_status, message)` refusal when the presented API key failed verification
    /// (invalid/revoked `401`, plan cutoff `402`, blocked project `403`, or backend error `500`).
    pub api_key_refusal: Option<(u16, String)>,
    /// The UUID of the connection an OAuth client signed in with: which one made a change.
    pub mcp_oauth_grant_id: Option<String>,
    /// OAuth client ID for audit logging.
    pub mcp_client_id: Option<String>,
    /// OAuth client name for audit logging; an API key's name, for a call with one.
    pub mcp_client_name: Option<String>,
    /// What the caller was given in `project_id`, each row with its labels, its scope and
    /// whether it is a block.
    pub permissions: Vec<UserPermission>,
    /// True if caller holds write capability.
    pub can_write: bool,
    /// True if caller is an API key master admin.
    pub is_master_admin: bool,
}

impl std::fmt::Debug for ToolExecutionContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redacted = |secret: &Option<String>| secret.as_ref().map(|_| "[REDACTED]");
        f.debug_struct("ToolExecutionContext")
            .field("project_id", &self.project_id)
            .field("user_id", &self.user_id)
            .field("user_email", &self.user_email)
            .field("user_name", &self.user_name)
            .field("is_oauth", &self.is_oauth)
            .field("delegation_token", &redacted(&self.delegation_token))
            .field("api_key", &redacted(&self.api_key))
            .field("api_key_id", &self.api_key_id)
            .field("api_key_refusal", &self.api_key_refusal)
            .field("mcp_oauth_grant_id", &self.mcp_oauth_grant_id)
            .field("mcp_client_id", &self.mcp_client_id)
            .field("mcp_client_name", &self.mcp_client_name)
            .field("permissions", &self.permissions)
            .field("can_write", &self.can_write)
            .field("is_master_admin", &self.is_master_admin)
            .finish()
    }
}

/// The arguments of a generated tool that are never a record's field (Node's `reservedFields`).
const RESERVED_TOOL_ARGUMENTS: &[&str] = &["id", "query", "select", "skip", "limit", "sort"];

/// The owners a create starts with, beside its fields (`OWNER_USERS_ON_CREATE_KEY`, #8198).
pub const OWNER_USERS_ON_CREATE_KEY: &str = "ownerUsers";
/// The teams a create starts with as owners (`OWNER_TEAMS_ON_CREATE_KEY`, #8198).
pub const OWNER_TEAMS_ON_CREATE_KEY: &str = "ownerTeams";
/// The tables whose create takes the owners it starts with (`TABLES_TAKING_OWNERS_ON_CREATE`).
pub const TABLES_TAKING_OWNERS_ON_CREATE: &[&str] = &["Alert", "Incident"];

/// Whether a create of `table_name` takes the owners it starts with (`takesOwnersOnCreate`).
pub fn takes_owners_on_create(table_name: &str) -> bool {
    TABLES_TAKING_OWNERS_ON_CREATE.contains(&table_name)
}

/// The fields a tool writes: `{ "data": { ... } }`, or - as Node's create and update tools took
/// them (`OneUptimeApiService.buildCreateData` / `buildUpdateData`) - every argument but `id`
/// and the read arguments. A create of an incident or an alert leaves out its owners, which go
/// beside its fields ([`extract_owners_on_create`]).
fn extract_record_data(
    table_name: Option<&str>,
    arguments: &Map<String, Value>,
) -> Option<Map<String, Value>> {
    if let Some(obj) = arguments.get("data").and_then(Value::as_object) {
        return Some(obj.clone());
    }
    let owners = table_name.is_some_and(takes_owners_on_create);
    let mut flat = Map::new();
    for (k, v) in arguments {
        let is_owner = owners && (k == OWNER_USERS_ON_CREATE_KEY || k == OWNER_TEAMS_ON_CREATE_KEY);
        if !RESERVED_TOOL_ARGUMENTS.contains(&k.as_str()) && !is_owner {
            flat.insert(k.clone(), v.clone());
        }
    }
    if flat.is_empty() {
        None
    } else {
        Some(flat)
    }
}

/// The record a create tool makes, from either `{ "data": { ... } }` or its fields at the top
/// level (Node's `OneUptimeApiService.buildCreateData`).
pub fn extract_create_data(
    table_name: &str,
    arguments: &Map<String, Value>,
) -> Option<Map<String, Value>> {
    extract_record_data(Some(table_name), arguments)
}

/// The fields an update tool changes, from either `{ "id", "data": { ... } }` or the fields at the
/// top level beside `id` (Node's `OneUptimeApiService.buildUpdateData`, #14465).
pub fn extract_update_data(arguments: &Map<String, Value>) -> Option<Map<String, Value>> {
    extract_record_data(None, arguments)
}

/// The columns a create or an update tool writes; a delete writes none.
pub(crate) fn extract_written(
    table_name: &str,
    operation: McpOperation,
    arguments: &Map<String, Value>,
) -> Map<String, Value> {
    match operation {
        McpOperation::Create => extract_create_data(table_name, arguments),
        McpOperation::Update => extract_update_data(arguments),
        _ => None,
    }
    .unwrap_or_default()
}

/// The owners a create of an incident or an alert starts with, as the create's misc data
/// (`buildCreateData`, `readOwnerIds`): each list of user or team IDs, each ID once, refused
/// before anything is saved when one is not an ID. Empty for any other table.
pub fn extract_owners_on_create(
    table_name: &str,
    arguments: &Map<String, Value>,
) -> Result<Map<String, Value>, String> {
    let mut misc = Map::new();
    if !takes_owners_on_create(table_name) {
        return Ok(misc);
    }
    for key in [OWNER_USERS_ON_CREATE_KEY, OWNER_TEAMS_ON_CREATE_KEY] {
        let values: Vec<&Value> = match arguments.get(key) {
            None | Some(Value::Null) => continue,
            Some(Value::Array(items)) => items.iter().collect(),
            Some(one) => vec![one],
        };
        let mut ids: Vec<String> = Vec::new();
        for each in values {
            let id = each.as_str().map(str::trim).unwrap_or_default();
            if uuid::Uuid::try_parse(id).is_err() || id.len() != 36 {
                let shown = match each {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                return Err(if key == OWNER_TEAMS_ON_CREATE_KEY {
                    format!("Invalid {key} entry '{shown}': expected the ID of a team of this project, a UUID like \"550e8400-e29b-41d4-a716-446655440000\". Use the list_teams tool to find one.")
                } else {
                    format!("Invalid {key} entry '{shown}': expected the ID of a user of this project, a UUID like \"550e8400-e29b-41d4-a716-446655440000\".")
                });
            }
            if !ids.iter().any(|known| known.eq_ignore_ascii_case(id)) {
                ids.push(id.to_string());
            }
        }
        if !ids.is_empty() {
            misc.insert(
                key.to_string(),
                Value::Array(ids.into_iter().map(Value::String).collect()),
            );
        }
    }
    Ok(misc)
}

/// What a backend answers for a tool it has no way to run - a server started without what the
/// tool reads or writes through: an error, never a success, as nothing was done (#14465).
pub fn not_run_message(tool_name: &str) -> String {
    format!(
        "The '{tool_name}' tool is not available on this OneUptime server yet. Nothing was done."
    )
}

/// Why a tool call failed, as Node's `buildErrorResult` reported it: the message, and for a
/// request one of OneUptime's routes refused (`OneUptimeApiError`), the status code it answered
/// with and the body it answered (`details`).
#[derive(Debug, Clone, PartialEq)]
pub struct McpToolFailure {
    /// What went wrong, as the agent reads it.
    pub message: String,
    /// The status code a route refused the request with.
    pub status_code: Option<u16>,
    /// What that route answered (`OneUptimeApiError.details`), when it answered anything.
    pub details: Option<Value>,
}

impl McpToolFailure {
    /// A request one of OneUptime's routes refused, with `status_code` and what it answered.
    pub fn from_api(message: String, status_code: u16, details: Value) -> Self {
        Self {
            message,
            status_code: Some(status_code),
            details: (!details.is_null()).then_some(details),
        }
    }

    /// A read or a write the model service refused, as the route that makes it refuses it: the
    /// status code of what the refusal is (a permission refused, a record not found, a value
    /// refused, a plan to pay for), and the body the route answers. Node's tools went through
    /// those routes, so their refusals came back as `OneUptimeApiError`s of that answer.
    pub fn of_refusal(error: &ou_db_pg::DbError) -> Self {
        let answer = error.to_wire_error(ou_wire::ErrorField::Message, None);
        Self::from_api(
            format!("API request failed: {} - {error}", answer.status),
            answer.status,
            Value::Object(answer.body),
        )
    }
}

impl From<String> for McpToolFailure {
    fn from(message: String) -> Self {
        Self {
            message,
            status_code: None,
            details: None,
        }
    }
}

/// Pluggable backend that executes cataloged MCP tools against OneUptime APIs/storage.
#[async_trait]
pub trait McpToolBackend: Send + Sync + std::fmt::Debug {
    /// Executes `tool` with `arguments` under `ctx`, enforcing tenant/RBAC checks.
    async fn execute_tool(
        &self,
        catalog: &McpCatalog,
        tool: &McpToolDescriptor,
        arguments: &Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> Result<Value, String>;

    /// [`Self::execute_tool`], with a failed route request's status code and answer kept, for
    /// the error result `tools/call` answers with. A backend that calls no route has neither.
    async fn execute_tool_reporting_status(
        &self,
        catalog: &McpCatalog,
        tool: &McpToolDescriptor,
        arguments: &Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> Result<Value, McpToolFailure> {
        self.execute_tool(catalog, tool, arguments, ctx)
            .await
            .map_err(McpToolFailure::from)
    }
}

/// In-memory CRUD & helper tool backend enforcing tenant isolation, RBAC, AlwaysAskWrites,
/// and restricted-column retries for unit and HTTP integration tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryMcpBackend {
    records: parking_lot::RwLock<BTreeMap<(String, String), BTreeMap<String, Value>>>,
    restricted_columns: parking_lot::RwLock<HashMap<String, HashSet<String>>>,
    docs_reader: Option<Arc<dyn crate::docs_tools::McpDocsReader>>,
}

#[cfg(any(test, feature = "testkit"))]
impl InMemoryMcpBackend {
    /// Creates an empty in-memory backend.
    pub fn new() -> Self {
        Self::default()
    }

    /// The docs `search_docs` and `read_docs` read; without them, the two say there are none.
    #[must_use]
    pub fn with_docs_reader(mut self, reader: Arc<dyn crate::docs_tools::McpDocsReader>) -> Self {
        self.docs_reader = Some(reader);
        self
    }

    /// Marks `column` on `table_name` as restricted to test automatic select-stripping retries.
    pub fn restrict_column(&self, table_name: impl Into<String>, column: impl Into<String>) {
        self.restricted_columns
            .write()
            .entry(table_name.into())
            .or_default()
            .insert(column.into());
    }

    /// Seeds a record under `(project_id, table_name, id)`.
    pub fn seed_record(
        &self,
        project_id: impl Into<String>,
        table_name: impl Into<String>,
        id: impl Into<String>,
        record: Value,
    ) {
        self.records
            .write()
            .entry((project_id.into(), table_name.into()))
            .or_default()
            .insert(id.into(), record);
    }

    fn enforce_rbac(tool: &McpToolDescriptor, ctx: &ToolExecutionContext) -> Result<(), String> {
        if matches!(tool.access, McpToolAccess::Public) || ctx.is_master_admin {
            return Ok(());
        }
        if let Some((status, ref msg)) = ctx.api_key_refusal {
            return Err(format!("API request failed: {status} - {msg}"));
        }
        if ctx.project_id.is_none() {
            return Err("Project context is required for this tool.".to_string());
        }
        if tool.is_mutating() && !ctx.can_write {
            return Err("Read-only credentials cannot execute mutating tools.".to_string());
        }
        if !tool.required_permissions.is_empty() && !ctx.permissions.is_empty() {
            let holds = |name: &str| {
                let mut rows = ctx.permissions.iter();
                rows.any(|row| row.is_allow_row() && row.permission == name)
            };
            let allowed = holds("ProjectOwner")
                || holds("ProjectAdmin")
                || tool.required_permissions.iter().any(|p| holds(p));
            if !allowed {
                return Err(format!(
                    "Insufficient RBAC permissions to invoke '{}'.",
                    tool.name
                ));
            }
        }
        Ok(())
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl McpToolBackend for InMemoryMcpBackend {
    async fn execute_tool_reporting_status(
        &self,
        catalog: &McpCatalog,
        tool: &McpToolDescriptor,
        arguments: &Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> Result<Value, McpToolFailure> {
        if !matches!(tool.access, McpToolAccess::Public) && !ctx.is_master_admin {
            if let Some((status, ref msg)) = ctx.api_key_refusal {
                return Err(McpToolFailure::from_api(
                    format!("API request failed: {status} - {msg}"),
                    status,
                    json!({ "message": msg }),
                ));
            }
        }
        self.execute_tool(catalog, tool, arguments, ctx)
            .await
            .map_err(McpToolFailure::from)
    }

    async fn execute_tool(
        &self,
        catalog: &McpCatalog,
        tool: &McpToolDescriptor,
        arguments: &Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> Result<Value, String> {
        Self::enforce_rbac(tool, ctx)?;

        // What a person is asked before, in every mode (always_ask)
        if let Some(ref table_name) = tool.table_name {
            let stored = ctx
                .project_id
                .clone()
                .zip(arguments.get("id").and_then(Value::as_str))
                .and_then(|(project, id)| {
                    let records = self.records.read();
                    let record = records.get(&(project, table_name.clone()))?.get(id)?;
                    record.as_object().cloned()
                });
            let written = extract_written(table_name, tool.operation, arguments);
            let found =
                find_always_ask_changes(table_name, tool.operation, &written, stored.as_ref());
            if let Some(each) = found.first() {
                return Err(asks_in_every_mode_refusal(each.change, &tool.name, None));
            }
        }

        // Built-in discovery & meta tools
        match tool.name.as_str() {
            "oneuptime_help" => {
                return Ok(json!({
                    "server": "OneUptime MCP Server",
                    "toolsets": AVAILABLE_TOOLSETS,
                    "totalTools": catalog.total_tool_count()
                }));
            }
            "oneuptime_list_resources" => {
                return Ok(catalog.list_resources_answer());
            }
            "oneuptime_describe_resource" => {
                return catalog.describe_resource_answer(arguments);
            }
            "oneuptime_whoami" => {
                let projects: Vec<Value> = ctx
                    .project_id
                    .as_ref()
                    .map(|pid| vec![json!({ "projectId": pid, "projectName": "" })])
                    .unwrap_or_default();
                let mut res = json!({
                    "success": true,
                    "operation": "oneuptime_whoami",
                    "projects": projects,
                    "projectId": ctx.project_id,
                    "userId": ctx.user_id,
                    "canWrite": ctx.can_write,
                    "mcpClientId": ctx.mcp_client_id,
                    "mcpClientName": ctx.mcp_client_name,
                    "hasDelegationToken": ctx.delegation_token.is_some(),
                    "message": "Authenticated with OneUptime."
                });
                if ctx.is_oauth {
                    if let Some(obj) = res.as_object_mut() {
                        obj.insert("authentication".to_string(), json!("oauth"));
                        obj.insert(
                            "client".to_string(),
                            json!(ctx.mcp_client_name.as_deref().unwrap_or("")),
                        );
                        obj.insert(
                            "access".to_string(),
                            json!(if ctx.can_write {
                                "read-and-write"
                            } else {
                                "read-only"
                            }),
                        );
                        obj.insert(
                            "signedInAs".to_string(),
                            json!({
                                "email": ctx.user_email.as_deref().unwrap_or(""),
                                "name": ctx.user_name.as_deref().unwrap_or(""),
                            }),
                        );
                    }
                }
                return Ok(res);
            }
            _ => {}
        }

        // This server's docs, without credentials (DocsTools).
        if let Some(result) =
            crate::docs_tools::run_docs_tool(self.docs_reader.as_deref(), &tool.name, arguments)
                .await
        {
            return result;
        }

        // Dynamic Schema-IR CRUD execution. A tool with neither a table nor a handler above did
        // nothing, and says so (#14465).
        let Some(ref table_name) = tool.table_name else {
            return Err(not_run_message(&tool.name));
        };
        // Telemetry is read from its analytics route, which this backend has none of: a
        // telemetry tool says so rather than answer that there is none.
        if tool.is_analytics {
            return Err(format!(
                "The '{}' tool reads telemetry, which this backend does not hold. Nothing was read.",
                tool.name
            ));
        }

        let project_id = ctx
            .project_id
            .clone()
            .ok_or_else(|| "projectId required".to_string())?;
        let key = (project_id.clone(), table_name.clone());

        match tool.operation {
            McpOperation::Create => {
                let mut obj = extract_create_data(table_name, arguments)
                    .ok_or_else(|| "data object is required".to_string())?;
                let id = uuid::Uuid::new_v4().to_string();
                obj.insert("_id".to_string(), Value::String(id.clone()));
                obj.insert("projectId".to_string(), Value::String(project_id));
                let val = Value::Object(obj);
                self.records
                    .write()
                    .entry(key)
                    .or_default()
                    .insert(id, val.clone());
                Ok(val)
            }
            McpOperation::Read => {
                let id = arguments
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "id is required".to_string())?;
                let restricted = self
                    .restricted_columns
                    .read()
                    .get(table_name)
                    .cloned()
                    .unwrap_or_default();
                let record = self
                    .records
                    .read()
                    .get(&key)
                    .and_then(|m| m.get(id))
                    .cloned()
                    .ok_or_else(|| format!("{table_name} '{id}' not found"))?;
                let (projected, stripped) =
                    execute_read_with_column_retry(tool.readable_columns.clone(), |select| {
                        let restricted_c = restricted.clone();
                        let rec_c = record.clone();
                        async move {
                            for col in &select {
                                if restricted_c.contains(col) {
                                    return Err(BackendReadError::RestrictedColumn(col.clone()));
                                }
                            }
                            if let Value::Object(map) = rec_c {
                                let allowed: HashSet<&str> =
                                    select.iter().map(String::as_str).collect();
                                let filtered: Map<String, Value> = map
                                    .into_iter()
                                    .filter(|(k, _)| {
                                        k == "_id"
                                            || allowed.is_empty()
                                            || allowed.contains(k.as_str())
                                    })
                                    .collect();
                                Ok(Value::Object(filtered))
                            } else {
                                Ok(rec_c)
                            }
                        }
                    })
                    .await?;
                Ok(json!({ "data": projected, "strippedColumns": stripped }))
            }
            McpOperation::List => {
                let limit = arguments
                    .get("limit")
                    .and_then(Value::as_u64)
                    .and_then(|n| usize::try_from(n).ok())
                    .unwrap_or(LIST_DEFAULT_LIMIT)
                    .clamp(1, LIST_MAX_LIMIT);
                let skip = arguments
                    .get("skip")
                    .and_then(Value::as_u64)
                    .and_then(|n| usize::try_from(n).ok())
                    .unwrap_or(0);
                let all_len = self.records.read().get(&key).map_or(0, BTreeMap::len);
                let items: Vec<Value> = self
                    .records
                    .read()
                    .get(&key)
                    .map(|m| m.values().skip(skip).take(limit).cloned().collect())
                    .unwrap_or_default();
                let count = items.len();
                let has_more = skip.saturating_add(count) < all_len;
                Ok(json!({
                    "success": true,
                    "operation": "list",
                    "resourceType": table_name,
                    "data": items,
                    "count": count,
                    "returnedCount": count,
                    "totalCount": all_len,
                    "hasMore": has_more,
                    "limit": limit,
                    "skip": skip
                }))
            }
            McpOperation::Count => {
                let count = self.records.read().get(&key).map_or(0, BTreeMap::len);
                Ok(json!({ "count": count }))
            }
            McpOperation::Update => {
                let id = arguments
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "id is required".to_string())?;
                let patch = extract_update_data(arguments)
                    .ok_or_else(|| "data object is required".to_string())?;
                let mut guard = self.records.write();
                let rec = guard
                    .get_mut(&key)
                    .and_then(|m| m.get_mut(id))
                    .ok_or_else(|| format!("{table_name} '{id}' not found"))?;
                if let Value::Object(map) = rec {
                    for (k, v) in patch {
                        map.insert(k, v);
                    }
                }
                Ok(rec.clone())
            }
            McpOperation::Delete => {
                let id = arguments
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "id is required".to_string())?;
                let removed = self
                    .records
                    .write()
                    .get_mut(&key)
                    .and_then(|m| m.remove(id))
                    .is_some();
                if !removed {
                    return Err(format!("{table_name} '{id}' not found"));
                }
                Ok(json!({ "deleted": true, "id": id }))
            }
            McpOperation::Custom => Err(not_run_message(&tool.name)),
        }
    }
}
