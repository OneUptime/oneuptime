//! Error types and error message sanitization for `ou-sandbox`.

use thiserror::Error;

/// Maximum length of a sanitized script error message returned across the sandbox boundary.
pub const MAX_SCRIPT_ERROR_MESSAGE_LEN: usize = 10_000;

/// Errors raised during bounded sandbox execution or host-bridge invocation.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SandboxError {
    /// Execution exceeded the configured wall-clock deadline.
    #[error("Script execution timed out after {timeout_ms}ms")]
    Timeout {
        /// Effective wall-clock timeout in milliseconds.
        timeout_ms: u64,
    },
    /// Execution exhausted the instruction/step fuel budget.
    #[error("Script execution exceeded instruction fuel limit ({limit})")]
    FuelExhausted {
        /// Configured fuel budget.
        limit: u64,
    },
    /// Execution exceeded the per-invocation memory budget.
    #[error("Script memory limit exceeded ({attempted_bytes} bytes > {limit_bytes} bytes)")]
    MemoryLimitExceeded {
        /// Configured memory budget in bytes.
        limit_bytes: usize,
        /// Attempted allocation size in bytes.
        attempted_bytes: usize,
    },
    /// Execution exceeded the maximum call/recursion depth.
    #[error("Maximum call stack size exceeded (limit {max_depth})")]
    StackOverflow {
        /// Configured call stack depth limit.
        max_depth: usize,
    },
    /// Script failed to parse.
    #[error("SyntaxError: {0}")]
    SyntaxError(String),
    /// Script threw an error or violated a runtime constraint.
    #[error("{0}")]
    RuntimeError(String),
    /// Host HTTP bridge refused or failed a request.
    #[error("{0}")]
    HttpError(String),
    /// Invalid sandbox configuration or parameter.
    #[error("{0}")]
    InvalidConfiguration(String),
}

/// Sanitizes an error message crossing out of the sandbox by stripping ASCII control
/// characters other than `\t`, `\n`, and `\r`, and truncating to `MAX_SCRIPT_ERROR_MESSAGE_LEN`.
pub fn sanitize_error_message(raw: &str) -> String {
    let mut sanitized = String::with_capacity(raw.len().min(MAX_SCRIPT_ERROR_MESSAGE_LEN));
    let mut count = 0usize;
    for ch in raw.chars() {
        if count >= MAX_SCRIPT_ERROR_MESSAGE_LEN {
            break;
        }
        let code = ch as u32;
        if code == 9 || code == 10 || code == 13 || (code >= 32 && code != 127) {
            sanitized.push(ch);
            count += 1;
        }
    }
    if sanitized.is_empty() {
        "Sandbox script failed".to_string()
    } else {
        sanitized
    }
}
