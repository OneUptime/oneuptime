//! The tools of an external MCP server as OneUptime keeps them on its row
//! (`ExternalMcpServerTool`), and whether OneUptime AI calls one without asking anyone
//! (`getExternalMcpToolReadOnlyStatus`): what a Project Admin's read-only mark is decided on.
//!
//! A tool is read for what that decision takes: its name, its server's word and its
//! fingerprint. What else Node reads of it for people and for the AI (its title, description,
//! caution, argument names and compensating action) is not read here.

use std::collections::HashSet;

use serde_json::Value;

use crate::llm::is_js_white_space;

/// The most tools a server's row keeps (`MAX_EXTERNAL_MCP_SERVER_TOOLS`).
pub const MAX_EXTERNAL_MCP_SERVER_TOOLS: usize = 200;

/// A tool name longer than this is not offered (`MAX_EXTERNAL_MCP_TOOL_NAME_CHARS`): no real
/// server needs one.
pub const MAX_EXTERNAL_MCP_TOOL_NAME_CHARS: usize = 128;

/// One tool of a server, as its row keeps it: what a read-only mark is decided on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalMcpServerTool {
    /// The tool's name, as the server calls it.
    pub name: String,
    /// The server marks it read-only (`annotations.readOnlyHint`).
    pub reads_only: bool,
    /// The server marks it as one that may change something (`readOnlyHint: false` or
    /// `destructiveHint: true`).
    pub server_marks_as_change: bool,
    /// What OneUptime read of it (its name, description and input schema), as a mark holds
    /// it; none for a tool read before OneUptime kept it.
    pub fingerprint: Option<String>,
}

/// Whether OneUptime AI calls a tool without asking (`ExternalMcpToolReadOnlyStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalMcpToolReadOnlyStatus {
    /// The server marks it read-only (`readOnlyHint: true`).
    ServerMarksReadOnly,
    /// A Project Admin marked it read-only, and the tool is as it was then.
    MarkedReadOnly,
    /// A Project Admin marked it, and the server has changed it since.
    MarkLapsed,
    /// The server does not say, and nobody marked it: it may change something.
    NotMarked,
    /// The server marks it as one that may change something: it cannot be marked.
    ServerMarksChange,
}

/// Whether `value` is a fingerprint as OneUptime takes one (`isExternalMcpToolFingerprint`):
/// 64 lowercase hex characters.
pub fn is_external_mcp_tool_fingerprint(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// One stored tool, or `None` when `value` is not one (`readExternalMcpServerTool`): an
/// object whose `name` has something in it and, as stored, is no longer than a tool name may
/// be. The name is kept trimmed.
pub fn read_external_mcp_server_tool(value: &Value) -> Option<ExternalMcpServerTool> {
    let raw = value.as_object()?;
    let name = raw.get("name")?.as_str()?;
    let trimmed = name.trim_matches(is_js_white_space);
    if trimmed.is_empty() || name.encode_utf16().count() > MAX_EXTERNAL_MCP_TOOL_NAME_CHARS {
        return None;
    }
    let is_true = |key: &str| raw.get(key) == Some(&Value::Bool(true));
    Some(ExternalMcpServerTool {
        name: trimmed.to_string(),
        reads_only: is_true("readsOnly"),
        server_marks_as_change: is_true("serverMarksAsChange"),
        fingerprint: raw
            .get("fingerprint")
            .and_then(Value::as_str)
            .filter(|fingerprint| is_external_mcp_tool_fingerprint(fingerprint))
            .map(str::to_string),
    })
}

/// The tools a stored value holds (`readExternalMcpServerTools`): each name once, at most
/// [`MAX_EXTERNAL_MCP_SERVER_TOOLS`], in the order the server listed them.
pub fn read_external_mcp_server_tools(value: &Value) -> Vec<ExternalMcpServerTool> {
    let mut tools = Vec::new();
    let mut names = HashSet::new();
    for entry in value.as_array().map(Vec::as_slice).unwrap_or_default() {
        if tools.len() >= MAX_EXTERNAL_MCP_SERVER_TOOLS {
            break;
        }
        match read_external_mcp_server_tool(entry) {
            Some(tool) if names.insert(tool.name.clone()) => tools.push(tool),
            _ => {}
        }
    }
    tools
}

/// Whether OneUptime AI calls `tool` without asking, given what each of its marks holds
/// (`getExternalMcpToolReadOnlyStatus`; `None` for a mark that holds no fingerprint): what its
/// server says wins; else a mark holds while the tool is as it was when it was marked.
pub fn external_mcp_tool_read_only_status(
    tool: &ExternalMcpServerTool,
    mark_fingerprints: &[Option<&str>],
) -> ExternalMcpToolReadOnlyStatus {
    if tool.reads_only {
        return ExternalMcpToolReadOnlyStatus::ServerMarksReadOnly;
    }
    if tool.server_marks_as_change {
        return ExternalMcpToolReadOnlyStatus::ServerMarksChange;
    }
    if mark_fingerprints.is_empty() {
        return ExternalMcpToolReadOnlyStatus::NotMarked;
    }
    let holds = tool
        .fingerprint
        .as_deref()
        .is_some_and(|fingerprint| mark_fingerprints.contains(&Some(fingerprint)));
    if holds {
        ExternalMcpToolReadOnlyStatus::MarkedReadOnly
    } else {
        ExternalMcpToolReadOnlyStatus::MarkLapsed
    }
}
