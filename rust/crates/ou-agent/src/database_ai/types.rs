//! What every engine's diagnostics module receives and answers (Node's
//! `Executors/Database/DiagnosticTypes.ts`). The executor connects, hands the parsed catalog
//! command over, and turns the outcome into the job's result:
//!
//! - `Ok`: it ran and answered - exit code 0, the sections as output;
//! - `Failed`: it ran, and the server answered with a problem the module understood (no such
//!   setting, a signal that did not land) - exit code 1, the sections plus the reason;
//! - `NotRun`: it stopped before changing anything (the session is this agent's own, it does not
//!   exist, it is an internal process) - no exit code and no output, which the server reads as
//!   "never ran".
//!
//! Anything a module does not understand is a [`DbError`], and the executor describes the
//! driver's error (exit code 1: the command reached the server).

use super::output::OutputSection;
use super::settings::DatabaseSettings;
use super::value::Val;
use ou_http_kit::TlsError;
use ou_resource_policy::database::{DatabaseParamValue, ParsedDatabaseCommand};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

/// How the agent names itself to the server: `application_name`, client name, `appName`.
pub const DATABASE_AI_AGENT_APPLICATION_NAME: &str = "oneuptime-database-ai-agent";

/// Waits before a write looks at its target again (a test seam).
pub type DiagnosticSleep =
    Arc<dyn Fn(u64) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// The real wait.
pub fn tokio_sleep() -> DiagnosticSleep {
    Arc::new(|ms| Box::pin(tokio::time::sleep(std::time::Duration::from_millis(ms))))
}

/// One command, connected, as a diagnostics module runs it.
pub struct DiagnosticRun<'a> {
    pub command: &'a ParsedDatabaseCommand,
    pub settings: &'a DatabaseSettings,
    /// The server-side limit for each statement (always below the job's budget).
    pub statement_timeout_ms: u64,
    /// How long a statement may wait for a lock (never longer than the statement).
    pub lock_timeout_ms: u64,
    /// How long a write waits before it looks at its target again.
    pub settle_ms: u64,
    pub sleep: DiagnosticSleep,
}

impl std::fmt::Debug for DiagnosticRun<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiagnosticRun")
            .field("operation", &self.command.operation.name)
            .field("statement_timeout_ms", &self.statement_timeout_ms)
            .field("lock_timeout_ms", &self.lock_timeout_ms)
            .finish_non_exhaustive()
    }
}

/// What a diagnostics module answered.
#[derive(Debug, Clone, PartialEq)]
pub enum DiagnosticOutcome {
    Ok(Vec<OutputSection>),
    Failed {
        sections: Vec<OutputSection>,
        reason: String,
    },
    NotRun(String),
}

/// `failed(reason)`: ran, and the server's answer was a problem.
pub fn failed(reason: impl Into<String>) -> DiagnosticOutcome {
    DiagnosticOutcome::Failed {
        sections: Vec::new(),
        reason: reason.into(),
    }
}

/// `failed(reason, sections)`.
pub fn failed_with(reason: impl Into<String>, sections: Vec<OutputSection>) -> DiagnosticOutcome {
    DiagnosticOutcome::Failed {
        sections,
        reason: reason.into(),
    }
}

/// `notRun(reason)`: stopped before anything changed.
pub fn not_run(reason: impl Into<String>) -> DiagnosticOutcome {
    DiagnosticOutcome::NotRun(reason.into())
}

/// `refusedByAgent`: "Refused by the Database AI agent: ..." for a write stopped before it
/// changed anything.
pub fn refused_by_agent(reason: impl std::fmt::Display) -> DiagnosticOutcome {
    not_run(format!("Refused by the Database AI agent: {reason}"))
}

/// What the posture probe learned of the server.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EngineProbe {
    /// "PostgreSQL 16.4", "MariaDB 11.4.2", "Valkey 8.0.1", "MongoDB 8.0.3".
    pub tool_version: Option<String>,
    /// Scalars only.
    pub details: Vec<(String, Val)>,
}

/// A driver's error, with the codes Node's agent told failures apart by: the SQLSTATE or the
/// system's error name (`code`), MySQL's error number (`errno`), MongoDB's error code.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DbError {
    pub code: Option<String>,
    pub errno: Option<i64>,
    pub mongo_code: Option<i64>,
    pub message: String,
    /// Why the TLS connection failed, where that is what happened.
    pub tls: Option<Box<TlsError>>,
}

impl DbError {
    /// An error with only words.
    pub fn message(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            ..Self::default()
        }
    }

    /// An error with a code and words.
    pub fn coded(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: Some(code.to_string()),
            message: message.into(),
            ..Self::default()
        }
    }

    /// `errorCode`: the code, as text (MongoDB's number too).
    pub fn error_code(&self) -> Option<String> {
        self.code
            .clone()
            .filter(|code| !code.is_empty())
            .or_else(|| self.mongo_code.map(|code| code.to_string()))
    }
}

impl std::fmt::Display for DbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DbError {}

/// `flagInteger`: an Integer flag's value - the one given, else the catalog's default for it,
/// else `fallback`.
pub fn flag_integer(command: &ParsedDatabaseCommand, name: &str, fallback: u64) -> u64 {
    if let Some(DatabaseParamValue::Number(given)) = command.flag(name) {
        return *given;
    }
    command
        .operation
        .flags
        .iter()
        .find(|flag| flag.name == name)
        .and_then(|flag| flag.default_value)
        .unwrap_or(fallback)
}

/// `flagString`: a word flag's value, or `None` when it was not given.
pub fn flag_string(command: &ParsedDatabaseCommand, name: &str) -> Option<String> {
    match command.flag(name) {
        Some(DatabaseParamValue::Word(word)) if !word.is_empty() => Some(word.clone()),
        _ => None,
    }
}

/// `argumentString`: the argument as text, or `None`.
pub fn argument_string(command: &ParsedDatabaseCommand) -> Option<String> {
    command.argument.as_ref().map(|argument| match argument {
        DatabaseParamValue::Number(number) => number.to_string(),
        DatabaseParamValue::Word(word) => word.clone(),
    })
}

/// The argument as a message quotes it (`String(command.argument)`).
pub fn argument_text(command: &ParsedDatabaseCommand) -> String {
    argument_string(command).unwrap_or_else(|| "null".to_string())
}

/// `sessionIdOf`: the session id a write names - a positive whole number of at most 15 digits
/// (the catalog's SessionId), re-checked here because it is the one value that reaches a KILL.
pub fn session_id_of(command: &ParsedDatabaseCommand) -> Option<u64> {
    match command.argument {
        Some(DatabaseParamValue::Number(id))
            if id > 0 && id <= 9_007_199_254_740_991 && id.to_string().len() <= 15 =>
        {
            Some(id)
        }
        _ => None,
    }
}
