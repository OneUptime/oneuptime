//! `ExternalMcpToolReadOnlyMark` (`ExternalMcpToolReadOnlyMarkService`): a Project Admin's
//! word that one tool of an external MCP server only reads.
//!
//! A mark is made by a person, for a server of the project and a tool OneUptime read on it,
//! that its server says nothing about; it holds the tool as OneUptime last read it, whatever
//! the request said. Marking a tool again takes its earlier marks away, as the same person.

use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CreateBy, DbError, DeleteBy, HookContext, ModelHooks, OnCreate, PgRow,
};
use serde_json::{json, Map, Value};

use super::{id_in, is_valid_uuid, root_read, table};
use crate::external_mcp_tools::{
    external_mcp_tool_read_only_status, read_external_mcp_server_tools,
    ExternalMcpToolReadOnlyStatus, MAX_EXTERNAL_MCP_TOOL_NAME_CHARS,
};
use crate::llm::is_js_white_space;

/// A mark asked for by no person (`EXTERNAL_MCP_TOOL_MARK_NEEDS_A_PERSON_MESSAGE`).
pub const EXTERNAL_MCP_TOOL_MARK_NEEDS_A_PERSON_MESSAGE: &str = "Only a person signed in to OneUptime can mark a tool read-only: an API key, a workflow or OneUptime itself cannot.";

/// A mark that names no server (`EXTERNAL_MCP_TOOL_MARK_SERVER_REQUIRED_MESSAGE`).
pub const EXTERNAL_MCP_TOOL_MARK_SERVER_REQUIRED_MESSAGE: &str = "externalMcpServerId is required";

/// A mark that names no tool (`EXTERNAL_MCP_TOOL_MARK_TOOL_REQUIRED_MESSAGE`).
pub const EXTERNAL_MCP_TOOL_MARK_TOOL_REQUIRED_MESSAGE: &str = "toolName is required";

/// A mark for a server that is not the project's (`EXTERNAL_MCP_TOOL_MARK_SERVER_NOT_FOUND_MESSAGE`).
pub const EXTERNAL_MCP_TOOL_MARK_SERVER_NOT_FOUND_MESSAGE: &str =
    "MCP server not found, or you do not have access to it.";

/// The names a write can name the server by: the id column, then the relation.
const SERVER_REFERENCE_NAMES: [&str; 2] = ["externalMcpServerId", "externalMcpServer"];

/// The server's name in a refusal of two that disagree.
const SERVER_TITLE: &str = "External MCP Server";

/// A mark for a tool OneUptime has not read on the server (`getExternalMcpToolNotReadMessage`).
pub fn external_mcp_tool_not_read_message(tool_name: &str) -> String {
    format!("OneUptime has not read a tool named \"{tool_name}\" on this server. Test the connection to read its tools again.")
}

/// A mark for a tool its server marks read-only (`getExternalMcpToolReadsOnlyMessage`).
pub fn external_mcp_tool_reads_only_message(tool_name: &str) -> String {
    format!("{tool_name} needs no mark: its server marks it read-only already.")
}

/// A mark for a tool its server marks as one that may change something
/// (`getExternalMcpToolServerMarksChangeMessage`).
pub fn external_mcp_tool_server_marks_change_message(tool_name: &str) -> String {
    format!("{tool_name} cannot be marked read-only: its server marks it as one that may change something (readOnlyHint false or destructiveHint true).")
}

/// A mark for a tool read before OneUptime kept what a mark holds
/// (`getExternalMcpToolNotFingerprintedMessage`).
pub fn external_mcp_tool_not_fingerprinted_message(tool_name: &str) -> String {
    format!(
        "Test the connection again first: OneUptime read {tool_name} before it kept what a mark holds."
    )
}

/// The tool a mark names, trimmed (`readToolName`).
fn read_tool_name(value: Option<&Value>) -> Result<String, DbError> {
    let name = value
        .and_then(Value::as_str)
        .map(|name| name.trim_matches(is_js_white_space))
        .filter(|name| !name.is_empty())
        .ok_or_else(|| {
            DbError::BadData(EXTERNAL_MCP_TOOL_MARK_TOOL_REQUIRED_MESSAGE.to_string())
        })?;
    if name.encode_utf16().count() > MAX_EXTERNAL_MCP_TOOL_NAME_CHARS {
        return Err(DbError::BadData(external_mcp_tool_not_read_message(name)));
    }
    Ok(name.to_string())
}

/// The server a mark names, under either of its names, kept in the id column for the saved
/// row (`readServerId`): an id that is no id names no server.
fn read_server_id(data: &mut Map<String, Value>) -> Result<String, DbError> {
    let server_id = relation_id::read_into_id_column(data, &SERVER_REFERENCE_NAMES, SERVER_TITLE)?
        .ok_or_else(|| {
            DbError::BadData(EXTERNAL_MCP_TOOL_MARK_SERVER_REQUIRED_MESSAGE.to_string())
        })?;
    if !is_valid_uuid(&server_id) {
        return Err(DbError::BadData(
            EXTERNAL_MCP_TOOL_MARK_SERVER_NOT_FOUND_MESSAGE.to_string(),
        ));
    }
    Ok(server_id)
}

/// The hooks of `ExternalMcpToolReadOnlyMark` (`ExternalMcpToolReadOnlyMarkService`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ExternalMcpToolReadOnlyMarkHooks;

#[async_trait]
impl ModelHooks for ExternalMcpToolReadOnlyMarkHooks {
    /// Only someone who may create marks reaches this, once the server is known to be the
    /// project's: the create's checks refuse everyone else before any hook runs.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        // A mark is a person's word: nobody else's write is one, OneUptime's included.
        if create_by.props.user_id.as_deref().is_none_or(str::is_empty) {
            return Err(DbError::NotAuthorized(
                EXTERNAL_MCP_TOOL_MARK_NEEDS_A_PERSON_MESSAGE.to_string(),
            ));
        }
        let project_id = create_by
            .data
            .get("projectId")
            .and_then(relation_id::read)
            .or_else(|| create_by.props.tenant_id.clone())
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                DbError::BadData(EXTERNAL_MCP_TOOL_MARK_SERVER_NOT_FOUND_MESSAGE.to_string())
            })?;
        let server_id = read_server_id(&mut create_by.data)?;
        let tool_name = read_tool_name(create_by.data.get("toolName"))?;
        let query = json!({"_id": server_id, "projectId": project_id});
        let server = root_read(
            ctx.service,
            table("ExternalMcpServer")?,
            query,
            &["_id", "projectId", "tools"],
        )
        .await?
        .filter(|server| id_in(server, "projectId").as_deref() == Some(project_id.as_str()))
        .ok_or_else(|| {
            DbError::BadData(EXTERNAL_MCP_TOOL_MARK_SERVER_NOT_FOUND_MESSAGE.to_string())
        })?;
        let tools = read_external_mcp_server_tools(server.get("tools").unwrap_or(&Value::Null));
        let tool = tools
            .into_iter()
            .find(|candidate| candidate.name == tool_name)
            .ok_or_else(|| DbError::BadData(external_mcp_tool_not_read_message(&tool_name)))?;
        match external_mcp_tool_read_only_status(&tool, &[]) {
            ExternalMcpToolReadOnlyStatus::ServerMarksReadOnly => {
                return Err(DbError::BadData(external_mcp_tool_reads_only_message(
                    &tool.name,
                )));
            }
            ExternalMcpToolReadOnlyStatus::ServerMarksChange => {
                return Err(DbError::BadData(
                    external_mcp_tool_server_marks_change_message(&tool.name),
                ));
            }
            _ => {}
        }
        let fingerprint = tool.fingerprint.ok_or_else(|| {
            DbError::BadData(external_mcp_tool_not_fingerprinted_message(&tool.name))
        })?;
        // The tool as OneUptime read it, whatever the request said it was.
        create_by
            .data
            .insert("toolName".to_string(), Value::String(tool.name));
        create_by
            .data
            .insert("toolFingerprint".to_string(), Value::String(fingerprint));
        Ok(OnCreate::new(create_by))
    }

    /// The tool's earlier marks are taken away, as the person who marked it again, so the
    /// audit log has both. A failure leaves them: a tool with two marks is marked as the
    /// newest holds, and the page shows one.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let data = &on_create.create_by.data;
        // Under either of its names, as the create hook read it.
        let server_id = relation_id::read_consistent(data, &SERVER_REFERENCE_NAMES, SERVER_TITLE)?;
        let tool_name = data.get("toolName").and_then(Value::as_str);
        let (Some(id), Some(server_id), Some(tool_name)) =
            (id_in(&created, "_id"), server_id, tool_name)
        else {
            return Ok(created);
        };
        let mut query = Map::new();
        query.insert("externalMcpServerId".to_string(), json!(server_id));
        query.insert("toolName".to_string(), json!(tool_name));
        query.insert("_id".to_string(), json!({"_type": "NotEqual", "value": id}));
        let mut earlier = DeleteBy::new(query, on_create.create_by.props.clone());
        earlier.limit = ou_wire::LIMIT_MAX;
        if let Err(error) = ctx.service.delete_by(ctx.table, earlier).await {
            let message = format!("External MCP server {server_id}: could not take away the earlier read-only marks of {tool_name}: {error}");
            tracing::error!("{message}");
        }
        Ok(created)
    }
}
