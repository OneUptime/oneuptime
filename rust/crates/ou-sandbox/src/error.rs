//! Error types and error message sanitization for `ou-sandbox`.

use thiserror::Error;

/// Maximum length of a sanitized script error message returned across the sandbox boundary.
pub const MAX_SCRIPT_ERROR_MESSAGE_LEN: usize = 10_000;

/// Errors raised during bounded sandbox execution or host-bridge invocation.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SandboxError {
    /// The script worked past its timeout before it first waited on the
    /// host (isolated-vm's timeout, in its words).
    #[error("Script execution timed out.")]
    Timeout {
        /// Effective timeout in milliseconds.
        timeout_ms: u64,
    },
    /// The run went on past its overall deadline, `DEADLINE_GRACE_MS` after
    /// its timeout (`VMRunner`'s overall timer, in its words).
    #[error("Script execution timed out")]
    OverallTimeout {
        /// Effective timeout in milliseconds.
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
    /// The script waited as long as it may for memory that others held, and
    /// got none.
    #[error("The script waited {waited_seconds} seconds for memory that other scripts hold, and got none. Run it again later. A script that holds no more than 2 MB does not wait.")]
    NoMemoryLeft {
        /// How long it waited.
        waited_seconds: u64,
    },
    /// The script's thread or its runtime could not be started.
    #[error("The script could not be started: {0}")]
    NotStarted(String),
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
    /// The engine ended without an answer: an error of its own, whatever the
    /// script did.
    #[error("The script stopped without a result")]
    EngineStopped,
    /// A generator was told to `return`: ends its body, through its `finally`
    /// blocks. No run fails with it.
    #[error("The generator returned")]
    GeneratorReturned,
}

impl SandboxError {
    /// Whether it kept the script from getting to its end: a limit, or an error of the engine's
    /// own. Any other is the script's.
    pub fn has_cut_the_script_short(&self) -> bool {
        match self {
            Self::Timeout { .. }
            | Self::OverallTimeout { .. }
            | Self::FuelExhausted { .. }
            | Self::MemoryLimitExceeded { .. }
            | Self::NoMemoryLeft { .. }
            | Self::NotStarted(_)
            | Self::InvalidConfiguration(_)
            | Self::EngineStopped => true,
            Self::SyntaxError(_)
            | Self::RuntimeError(_)
            | Self::HttpError(_)
            | Self::GeneratorReturned => false,
        }
    }
}

/// Sanitizes an error message crossing out of the sandbox as VMRunner's
/// `sanitizeScriptError` does: ASCII control characters other than `\t`,
/// `\n` and `\r` are dropped, and the rest is cut to
/// `MAX_SCRIPT_ERROR_MESSAGE_LEN` UTF-16 code units. A character the cut goes
/// through leaves VMRunner half of it, a lone surrogate, which is U+FFFD once
/// written as UTF-8.
pub fn sanitize_error_message(raw: &str) -> String {
    let mut sanitized = String::with_capacity(raw.len().min(MAX_SCRIPT_ERROR_MESSAGE_LEN));
    let mut units = 0usize;
    for ch in raw.chars() {
        let code = ch as u32;
        if !(code == 9 || code == 10 || code == 13 || (code >= 32 && code != 127)) {
            continue;
        }
        units += ch.len_utf16();
        if units > MAX_SCRIPT_ERROR_MESSAGE_LEN {
            sanitized.push('\u{fffd}');
            break;
        }
        sanitized.push(ch);
        if units == MAX_SCRIPT_ERROR_MESSAGE_LEN {
            break;
        }
    }
    if sanitized.is_empty() {
        "Sandbox script failed".to_string()
    } else {
        sanitized
    }
}
