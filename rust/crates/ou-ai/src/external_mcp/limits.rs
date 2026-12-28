//! What OneUptime holds a project's MCP servers to (`ExternalMcpServerLimits`), and how long it
//! waits for one (`ExternalMcpTimeouts`).

use std::time::Duration;

use ou_config::EnvSource;

pub use crate::external_mcp_tools::{
    MAX_EXTERNAL_MCP_SERVER_TOOLS, MAX_EXTERNAL_MCP_TOOL_NAME_CHARS,
};

/// How many MCP servers a project can have (`MAX_EXTERNAL_MCP_SERVERS_PER_PROJECT`).
pub const MAX_EXTERNAL_MCP_SERVERS_PER_PROJECT: i64 = 20;

/// How many pages of `tools/list` OneUptime reads (`MAX_EXTERNAL_MCP_SERVER_TOOL_PAGES`).
pub const MAX_EXTERNAL_MCP_SERVER_TOOL_PAGES: usize = 20;

/// How much of a tool's description is kept (`MAX_EXTERNAL_MCP_TOOL_DESCRIPTION_CHARS`).
pub const MAX_EXTERNAL_MCP_TOOL_DESCRIPTION_CHARS: usize = 1000;

/// The most a server's one answer may hold (`MAX_EXTERNAL_MCP_RESPONSE_BYTES`).
pub const MAX_EXTERNAL_MCP_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

/// How many headers a server's sign-in can have (`MAX_EXTERNAL_MCP_SERVER_HEADERS`).
pub const MAX_EXTERNAL_MCP_SERVER_HEADERS: usize = 10;
/// The longest header name (`MAX_EXTERNAL_MCP_HEADER_NAME_CHARS`).
pub const MAX_EXTERNAL_MCP_HEADER_NAME_CHARS: usize = 100;
/// The longest header value (`MAX_EXTERNAL_MCP_HEADER_VALUE_CHARS`).
pub const MAX_EXTERNAL_MCP_HEADER_VALUE_CHARS: usize = 4096;

/// The longest URL (`MAX_EXTERNAL_MCP_URL_CHARS`).
pub const MAX_EXTERNAL_MCP_URL_CHARS: usize = 2048;
/// The longest secret (`MAX_EXTERNAL_MCP_SECRET_CHARS`).
pub const MAX_EXTERNAL_MCP_SECRET_CHARS: usize = 8192;

/// How long connecting may take by default (`EXTERNAL_MCP_CONNECT_TIMEOUT_MS`), and its range.
pub const EXTERNAL_MCP_CONNECT_TIMEOUT_MS: i64 = 20 * 1000;
const MIN_EXTERNAL_MCP_CONNECT_TIMEOUT_MS: i64 = 1000;
const MAX_EXTERNAL_MCP_CONNECT_TIMEOUT_MS: i64 = 5 * 60 * 1000;

/// How long listing tools may take by default (`EXTERNAL_MCP_LIST_TIMEOUT_MS`), and its range.
pub const EXTERNAL_MCP_LIST_TIMEOUT_MS: i64 = 30 * 1000;
const MIN_EXTERNAL_MCP_LIST_TIMEOUT_MS: i64 = 1000;
const MAX_EXTERNAL_MCP_LIST_TIMEOUT_MS: i64 = 5 * 60 * 1000;

/// How long a tool call may take by default (`EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS`), and its
/// range.
pub const EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS: i64 = 5 * 60 * 1000;
/// The shortest tool call timeout (`MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS`).
pub const MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS: i64 = 1000;
/// The longest tool call timeout (`MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS`).
pub const MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS: i64 = 60 * 60 * 1000;

/// The tool call timeout a server may set, in seconds
/// (`MIN_`/`MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_SECONDS`).
pub const MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_SECONDS: i64 =
    MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS / 1000;
/// See [`MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_SECONDS`].
pub const MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_SECONDS: i64 =
    MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS / 1000;

/// The settings the timeouts are read from (`ExternalMcpTimeouts`).
pub const EXTERNAL_MCP_CONNECT_TIMEOUT_ENV_VAR: &str = "EXTERNAL_MCP_CONNECT_TIMEOUT_MS";
/// See [`EXTERNAL_MCP_CONNECT_TIMEOUT_ENV_VAR`].
pub const EXTERNAL_MCP_LIST_TIMEOUT_ENV_VAR: &str = "EXTERNAL_MCP_LIST_TIMEOUT_MS";
/// See [`EXTERNAL_MCP_CONNECT_TIMEOUT_ENV_VAR`].
pub const EXTERNAL_MCP_TOOL_CALL_TIMEOUT_ENV_VAR: &str = "EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS";

/// How long OneUptime waits for an MCP server, in milliseconds (`ExternalMcpTimeouts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpTimeouts {
    /// Starting a session: the InitializeRequest, and a token request of its sign-in.
    pub connect_ms: u64,
    /// Each page of `tools/list`.
    pub list_ms: u64,
    /// A tool call, unless the server sets its own.
    pub call_ms: u64,
}

impl Default for McpTimeouts {
    fn default() -> Self {
        Self {
            connect_ms: EXTERNAL_MCP_CONNECT_TIMEOUT_MS.unsigned_abs(),
            list_ms: EXTERNAL_MCP_LIST_TIMEOUT_MS.unsigned_abs(),
            call_ms: EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS.unsigned_abs(),
        }
    }
}

impl McpTimeouts {
    /// The timeouts `env` sets, as Node's `parseIntEnvVar` reads them: a whole number in the
    /// setting's range, else the default.
    pub fn from_env(env: &EnvSource) -> Self {
        // Node reads them without recording a warning.
        let mut warnings = Vec::new();
        let read = |key: &str, default: i64, min: i64, max: i64, warnings: &mut Vec<_>| {
            env.parse_int(key, default, Some(min), Some(max), warnings)
                .unsigned_abs()
        };
        Self {
            connect_ms: read(
                EXTERNAL_MCP_CONNECT_TIMEOUT_ENV_VAR,
                EXTERNAL_MCP_CONNECT_TIMEOUT_MS,
                MIN_EXTERNAL_MCP_CONNECT_TIMEOUT_MS,
                MAX_EXTERNAL_MCP_CONNECT_TIMEOUT_MS,
                &mut warnings,
            ),
            list_ms: read(
                EXTERNAL_MCP_LIST_TIMEOUT_ENV_VAR,
                EXTERNAL_MCP_LIST_TIMEOUT_MS,
                MIN_EXTERNAL_MCP_LIST_TIMEOUT_MS,
                MAX_EXTERNAL_MCP_LIST_TIMEOUT_MS,
                &mut warnings,
            ),
            call_ms: read(
                EXTERNAL_MCP_TOOL_CALL_TIMEOUT_ENV_VAR,
                EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
                MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
                MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
                &mut warnings,
            ),
        }
    }

    /// The connect timeout.
    pub fn connect(&self) -> Duration {
        Duration::from_millis(self.connect_ms)
    }

    /// The timeout of each page of `tools/list`.
    pub fn list(&self) -> Duration {
        Duration::from_millis(self.list_ms)
    }
}

#[cfg(test)]
#[path = "limits_tests.rs"]
mod coverage_tests;
