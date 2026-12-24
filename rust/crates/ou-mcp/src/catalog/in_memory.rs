//! A backend for tests: tools run on records held in memory, asked for and answered as they are
//! over the API's routes.

use super::*;
use crate::always_ask::{asks_in_every_mode_refusal, find_always_ask_changes};
use crate::api_client::{McpApiClient, McpApiResponse};
use crate::record_tools::RecordRequest;
use crate::toolsets::AVAILABLE_TOOLSETS;
use async_trait::async_trait;
use parking_lot::RwLock;
use std::sync::Arc;

/// The records of each table of a project, by their ID.
type Records = BTreeMap<(String, String), BTreeMap<String, Value>>;

/// In-memory [`McpToolBackend`] that holds a caller to its project, to its permissions and to
/// what OneUptime asks a person before.
#[derive(Debug, Default)]
pub struct InMemoryMcpBackend {
    records: RwLock<Records>,
    docs_reader: Option<Arc<dyn crate::docs_tools::McpDocsReader>>,
}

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

    fn enforce_rbac(
        tool: &McpToolDescriptor,
        ctx: &ToolExecutionContext,
    ) -> Result<(), McpToolFailure> {
        if matches!(tool.access, McpToolAccess::Public) || ctx.is_master_admin {
            return Ok(());
        }
        if let Some((status, ref msg)) = ctx.api_key_refusal {
            return Err(McpToolFailure::from_api(
                format!("API request failed: {status} - {msg}"),
                status,
                json!({ "message": msg }),
            ));
        }
        if ctx.project_id.is_none() {
            return Err("Project context is required for this tool."
                .to_owned()
                .into());
        }
        if tool.is_mutating() && !ctx.can_write {
            return Err("Read-only credentials cannot execute mutating tools."
                .to_owned()
                .into());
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
                return Err(
                    format!("Insufficient RBAC permissions to invoke '{}'.", tool.name).into(),
                );
            }
        }
        Ok(())
    }

    /// Runs a tool of the records `table` holds.
    async fn run_record_tool(
        &self,
        tool: &McpToolDescriptor,
        table: &'static PgTableDescriptor,
        arguments: &Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> Result<Value, McpToolFailure> {
        let request = RecordRequest::of(tool, table, arguments)?;
        let project_id = ctx
            .project_id
            .clone()
            .ok_or_else(|| "projectId required".to_owned())?;
        let api = InMemoryApi {
            records: &self.records,
            of: (project_id, table.table_name.to_owned()),
        };
        // What a person is asked before, in every mode (always_ask).
        let stored = arguments
            .get("id")
            .and_then(Value::as_str)
            .and_then(|id| api.find(id));
        let found = find_always_ask_changes(
            table.table_name,
            tool.operation,
            &extract_written(table.table_name, tool.operation, arguments),
            stored.as_ref().and_then(Value::as_object),
        );
        if let Some(each) = found.first() {
            return Err(asks_in_every_mode_refusal(each.change, &tool.name, None).into());
        }
        request.send(&api, &[]).await
    }
}

/// The API's routes to one table, over the records one project has of it.
#[derive(Debug)]
struct InMemoryApi<'a> {
    records: &'a RwLock<Records>,
    of: (String, String),
}

impl InMemoryApi<'_> {
    fn find(&self, id: &str) -> Option<Value> {
        self.records.read().get(&self.of)?.get(id).cloned()
    }
}

fn answered(body: Value) -> McpApiResponse {
    McpApiResponse { status: 200, body }
}

fn not_found(table: &str) -> McpApiResponse {
    McpApiResponse {
        status: 404,
        body: json!({ "message": format!("{table} not found.") }),
    }
}

#[async_trait]
impl McpApiClient for InMemoryApi<'_> {
    async fn post_json(
        &self,
        path: &str,
        body: Value,
        _headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        if let Some(record) = path.strip_suffix("/get-item") {
            let id = record.rsplit('/').next().unwrap_or_default();
            return Ok(self
                .find(id)
                .map_or_else(|| not_found(&self.of.1), answered));
        }
        let mut records = self.records.write();
        let records = records.entry(self.of.clone()).or_default();
        let count = records.len();
        if path.ends_with("/count") {
            return Ok(answered(json!({ "count": count })));
        }
        if path.ends_with("/get-list") {
            let number = |name: &str| body.get(name)?.as_u64()?.try_into().ok();
            let (skip, limit) = (
                number("skip").unwrap_or(0),
                number("limit").unwrap_or(LIST_DEFAULT_LIMIT),
            );
            let page: Vec<&Value> = records.values().skip(skip).take(limit).collect();
            return Ok(answered(json!({ "data": page, "count": count })));
        }
        let id = uuid::Uuid::new_v4().to_string();
        let mut record = body.get("data").cloned().unwrap_or_default();
        record["_id"] = json!(id);
        record["projectId"] = json!(self.of.0);
        records.insert(id, record.clone());
        Ok(answered(record))
    }

    async fn put_json(
        &self,
        path: &str,
        body: Value,
        _headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        let id = path.rsplit('/').next().unwrap_or_default();
        let mut records = self.records.write();
        let Some(record) = records.get_mut(&self.of).and_then(|r| r.get_mut(id)) else {
            return Ok(not_found(&self.of.1));
        };
        if let (Some(record), Some(data)) = (record.as_object_mut(), body["data"].as_object()) {
            record.extend(data.clone());
        }
        Ok(answered(json!({})))
    }

    async fn delete_json(
        &self,
        path: &str,
        _headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        let id = path.rsplit('/').next().unwrap_or_default();
        let mut records = self.records.write();
        let removed = records.get_mut(&self.of).and_then(|r| r.remove(id));
        Ok(removed.map_or_else(|| not_found(&self.of.1), |_| answered(json!({}))))
    }
}

#[async_trait]
impl McpToolBackend for InMemoryMcpBackend {
    async fn execute_tool(
        &self,
        catalog: &McpCatalog,
        tool: &McpToolDescriptor,
        arguments: &Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> Result<Value, String> {
        self.execute_tool_reporting_status(catalog, tool, arguments, ctx)
            .await
            .map_err(|failure| failure.message)
    }

    async fn execute_tool_reporting_status(
        &self,
        catalog: &McpCatalog,
        tool: &McpToolDescriptor,
        arguments: &Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> Result<Value, McpToolFailure> {
        Self::enforce_rbac(tool, ctx)?;
        match tool.name.as_str() {
            "oneuptime_help" => {
                return Ok(json!({
                    "server": "OneUptime MCP Server",
                    "toolsets": AVAILABLE_TOOLSETS,
                    "totalTools": catalog.total_tool_count()
                }));
            }
            "oneuptime_list_resources" => return Ok(catalog.list_resources_answer()),
            "oneuptime_describe_resource" => {
                return Ok(catalog.describe_resource_answer(arguments)?);
            }
            "oneuptime_whoami" => return Ok(whoami(ctx)),
            _ => {}
        }
        // This server's docs, without credentials (DocsTools).
        let docs = self.docs_reader.as_deref();
        if let Some(result) = crate::docs_tools::run_docs_tool(docs, &tool.name, arguments).await {
            return Ok(result?);
        }
        // Telemetry is read from its analytics route, which this backend has none of: a
        // telemetry tool says so rather than answer that there is none.
        if tool.is_analytics {
            return Err(format!(
                "The '{}' tool reads telemetry, which this backend does not hold. Nothing was read.",
                tool.name
            )
            .into());
        }
        // A tool with neither a table nor a handler above did nothing, and says so (#14465).
        match tool.table_name.as_deref().and_then(find_pg_table) {
            Some(table) => self.run_record_tool(tool, table, arguments, ctx).await,
            None => Err(not_run_message(&tool.name).into()),
        }
    }
}

fn whoami(ctx: &ToolExecutionContext) -> Value {
    let projects: Vec<Value> = ctx
        .project_id
        .iter()
        .map(|project| json!({ "projectId": project, "projectName": "" }))
        .collect();
    let mut answer = json!({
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
        answer["authentication"] = json!("oauth");
        answer["client"] = json!(ctx.mcp_client_name.as_deref().unwrap_or(""));
        answer["access"] = json!(match ctx.can_write {
            true => "read-and-write",
            false => "read-only",
        });
        answer["signedInAs"] = json!({
            "email": ctx.user_email.as_deref().unwrap_or(""),
            "name": ctx.user_name.as_deref().unwrap_or(""),
        });
    }
    answer
}
