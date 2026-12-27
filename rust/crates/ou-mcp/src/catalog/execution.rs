//! What runs a tool: who calls it, what its arguments say of a record to write, and why a call
//! failed.

use super::*;
use async_trait::async_trait;
use ou_db_pg::UserPermission;
use serde_json::{Map, Value};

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
    /// The columns the call's `sort` names, in the order the call names them, which its
    /// arguments, read into a [`Map`], do not keep. Empty when it names one at most.
    pub sort_order: Vec<String>,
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
            .field("sort_order", &self.sort_order)
            .finish()
    }
}

/// The arguments of a generated tool that are never a record's field (Node's `reservedFields`).
const RESERVED_TOOL_ARGUMENTS: &[&str] = &["id", "query", "select", "skip", "limit", "sort"];

/// The owners a create starts with, beside its fields (`OWNER_USERS_ON_CREATE_KEY`, #8198).
pub(crate) const OWNER_USERS_ON_CREATE_KEY: &str = "ownerUsers";
/// The teams a create starts with as owners (`OWNER_TEAMS_ON_CREATE_KEY`, #8198).
pub(crate) const OWNER_TEAMS_ON_CREATE_KEY: &str = "ownerTeams";
/// The tables whose create takes the owners it starts with (`TABLES_TAKING_OWNERS_ON_CREATE`).
const TABLES_TAKING_OWNERS_ON_CREATE: &[&str] = &["Alert", "Incident"];

/// Whether a create of `table_name` takes the owners it starts with (`takesOwnersOnCreate`).
pub(crate) fn takes_owners_on_create(table_name: &str) -> bool {
    TABLES_TAKING_OWNERS_ON_CREATE.contains(&table_name)
}

/// The fields a create or an update tool writes (`OneUptimeApiService.buildCreateData` /
/// `buildUpdateData`): `{ "data": { ... } }`, or every argument that is not one of
/// [`RESERVED_TOOL_ARGUMENTS`]. A create of an incident or an alert leaves out its owners, which
/// go beside its fields ([`extract_owners_on_create`]). Every other tool writes none.
pub(crate) fn extract_written(
    table_name: &str,
    operation: McpOperation,
    arguments: &Map<String, Value>,
) -> Map<String, Value> {
    if !matches!(operation, McpOperation::Create | McpOperation::Update) {
        return Map::new();
    }
    let in_data = arguments.get("data").and_then(Value::as_object);
    let owners = operation == McpOperation::Create && takes_owners_on_create(table_name);
    in_data
        .unwrap_or(arguments)
        .iter()
        .filter(|(key, _)| {
            let key = key.as_str();
            let is_owner = key == OWNER_USERS_ON_CREATE_KEY || key == OWNER_TEAMS_ON_CREATE_KEY;
            !(owners && is_owner || in_data.is_none() && RESERVED_TOOL_ARGUMENTS.contains(&key))
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// The owners a create of an incident or an alert starts with, as the create's misc data
/// (`buildCreateData`, `readOwnerIds`): each list of user or team IDs, each ID once, refused
/// before anything is saved when one is not an ID. Empty for any other table.
pub(crate) fn extract_owners_on_create(
    table_name: &str,
    arguments: &Map<String, Value>,
) -> Result<Map<String, Value>, String> {
    let mut misc = Map::new();
    if !takes_owners_on_create(table_name) {
        return Ok(misc);
    }
    let in_data = arguments.get("data");
    for key in [OWNER_USERS_ON_CREATE_KEY, OWNER_TEAMS_ON_CREATE_KEY] {
        let named = arguments.get(key).or_else(|| in_data?.get(key));
        let values: Vec<&Value> = match named {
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
        let answer = error.to_wire_error(ou_wire::ErrorField::Error, None);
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
        tool: &McpToolDescriptor,
        arguments: &Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> Result<Value, String>;

    /// [`Self::execute_tool`], with a failed route request's status code and answer kept, for
    /// the error result `tools/call` answers with. A backend that calls no route has neither.
    async fn execute_tool_reporting_status(
        &self,
        tool: &McpToolDescriptor,
        arguments: &Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> Result<Value, McpToolFailure> {
        self.execute_tool(tool, arguments, ctx)
            .await
            .map_err(McpToolFailure::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_execution_context_debug_redacts_secrets() {
        let ctx = ToolExecutionContext {
            project_id: Some("proj-1".to_owned()),
            delegation_token: Some("super-secret-delegation-tok".to_owned()),
            api_key: Some("super-secret-api-key".to_owned()),
            ..ToolExecutionContext::default()
        };
        let rendered = format!("{ctx:?}");
        assert!(
            !rendered.contains("super-secret-delegation-tok"),
            "{rendered}"
        );
        assert!(!rendered.contains("super-secret-api-key"), "{rendered}");
        assert!(rendered.contains("[REDACTED]"), "{rendered}");
    }
}
