//! Shared MCP proxy validation rules (cloud metadata hostnames, stdio command and environment
//! blocklists) used by both the server (`ou-ai`) and the Runner (`ou-runbook`).

use serde_json::Value;

use crate::js_json::utf16_len;
use crate::kubectl_policy::js_trim;

/// Maximum UTF-16 length of a stdio executable path (`MAX_MCP_PROXY_STDIO_COMMAND_CHARS`).
pub const MAX_STDIO_COMMAND_CHARS: usize = 512;
/// Maximum number of stdio command arguments (`MAX_MCP_PROXY_STDIO_ARGS`).
pub const MAX_STDIO_ARGS: usize = 64;
/// Maximum UTF-16 length of one stdio argument (`MAX_MCP_PROXY_STDIO_ARG_CHARS`).
pub const MAX_STDIO_ARG_CHARS: usize = 4_096;
/// Maximum UTF-16 length of a stdio working directory (`MAX_MCP_PROXY_STDIO_WORKDIR_CHARS`).
pub const MAX_STDIO_WORKDIR_CHARS: usize = 1_024;
/// Maximum number of stdio environment entries (`MAX_MCP_PROXY_STDIO_ENV_ENTRIES`).
pub const MAX_STDIO_ENV_ENTRIES: usize = 32;
/// Maximum UTF-16 length of a stdio environment variable name.
pub const MAX_STDIO_ENV_KEY_CHARS: usize = 128;
/// Maximum UTF-16 length of a stdio environment variable value.
pub const MAX_STDIO_ENV_VALUE_CHARS: usize = 4_096;

/// Environment variable prefixes a stdio MCP server may not be handed.
const BLOCKED_STDIO_ENV_PREFIXES: &[&str] = &["ONEUPTIME_RUNNER_", "LD_", "DYLD_", "BASH_FUNC_"];

/// Environment variable names a stdio MCP server may not be handed.
const BLOCKED_STDIO_ENV_NAMES: &[&str] = &[
    "ONEUPTIME_INGESTION_KEY",
    "ONEUPTIME_SECRET",
    "ONEUPTIME_GIT_ACCESS_TOKEN",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
    "PATH",
    "HOME",
    "SHELL",
    "NODE_OPTIONS",
    "NODE_PATH",
    "NODE_EXTRA_CA_CERTS",
    "NODE_TLS_REJECT_UNAUTHORIZED",
    "PYTHONPATH",
    "PYTHONSTARTUP",
    "PYTHONHOME",
    "RUBYOPT",
    "RUBYLIB",
    "PERL5OPT",
    "PERL5LIB",
    "BASH_ENV",
    "ENV",
    "CDPATH",
    "IFS",
    "PROMPT_COMMAND",
    "SHELLOPTS",
    "ZDOTDIR",
    "GCONV_PATH",
    "HOSTALIASES",
    "LOCALDOMAIN",
    "RES_OPTIONS",
];

/// Cloud metadata hostnames a target URL may not name (`MCP_PROXY_BLOCKED_METADATA_HOSTNAMES`).
const BLOCKED_METADATA_HOSTNAMES: &[&str] = &[
    "metadata.google.internal",
    "metadata.goog",
    "metadata",
    "instance-data",
    "instance-data.ec2.internal",
    "metadata.azure.internal",
    "metadata.tencentyun.com",
    "metadata.packet.net",
    "metadata.platformequinix.com",
    "169.254.169.254",
    "169.254.169.253",
    "169.254.170.2",
    "100.100.100.200",
    "168.63.129.16",
    "192.0.0.192",
    "fd00:ec2::254",
    "fd20:ce::254",
    "::ffff:169.254.169.254",
    "::ffff:a9fe:a9fe",
];

/// Characters a stdio command may not hold (`SHELL_METACHARACTERS`).
const SHELL_METACHARACTERS: &[char] = &[
    ';', '|', '&', '$', '`', '(', ')', '<', '>', '"', '\'', '\\', '*', '?', '[', ']', '{', '}',
    '~', '!', '#', '\n', '\r', '\t', ' ',
];

/// Returns `true` when `text` contains any ASCII control character (`< 0x20` or `0x7f`).
pub fn has_control_characters(text: &str) -> bool {
    text.chars().any(|c| u32::from(c) < 32 || c == '\u{7f}')
}

/// Node's `isBlockedMetadataHostname`.
pub fn is_blocked_metadata_hostname(hostname: &str) -> bool {
    let lowered = js_trim(hostname).to_lowercase();
    let without_dots = lowered.trim_end_matches('.');
    let without_open = without_dots.strip_prefix('[').unwrap_or(without_dots);
    let normalized = without_open.strip_suffix(']').unwrap_or(without_open);
    normalized.is_empty()
        || BLOCKED_METADATA_HOSTNAMES.contains(&normalized)
        || normalized.starts_with("169.254.")
        || normalized.starts_with("fd00:ec2:")
        || [
            ".metadata.google.internal",
            ".metadata.goog",
            ".metadata.azure.internal",
        ]
        .iter()
        .any(|suffix| normalized.ends_with(suffix))
}

/// Node's `isBlockedMcpStdioEnvName`.
pub fn is_blocked_stdio_env_name(name: &str) -> bool {
    let upper = js_trim(name).to_uppercase();
    upper.is_empty()
        || BLOCKED_STDIO_ENV_NAMES.contains(&upper.as_str())
        || BLOCKED_STDIO_ENV_PREFIXES
            .iter()
            .any(|prefix| upper.starts_with(prefix))
}

/// Node's `validateMcpStdioCommand`.
pub fn validate_stdio_command(value: Option<&Value>) -> Result<String, String> {
    let Some(raw) = value.and_then(Value::as_str) else {
        return Err("Stdio command must be a non-empty string.".to_string());
    };
    let command = js_trim(raw);
    if command.is_empty() {
        return Err("Stdio command is required.".to_string());
    }
    if utf16_len(command) > MAX_STDIO_COMMAND_CHARS {
        return Err(format!(
            "Stdio command can be at most {MAX_STDIO_COMMAND_CHARS} characters long."
        ));
    }
    if has_control_characters(command) {
        return Err("Stdio command cannot contain control characters or null bytes.".to_string());
    }
    if command.contains(SHELL_METACHARACTERS) {
        return Err(
            "Stdio command cannot contain whitespace, quotes, or shell metacharacters.".to_string(),
        );
    }
    if command.starts_with('-') {
        return Err("Stdio command cannot start with '-'.".to_string());
    }
    if command.contains('/') {
        if !command.starts_with('/') {
            return Err(
                "Stdio command with a path separator must be an absolute path starting with '/'."
                    .to_string(),
            );
        }
        if command
            .split('/')
            .any(|segment| segment == ".." || segment == ".")
            || command.ends_with('/')
        {
            return Err(
                "Stdio command path cannot contain '.' or '..' traversal segments or end with '/'."
                    .to_string(),
            );
        }
    }
    Ok(command.to_string())
}
