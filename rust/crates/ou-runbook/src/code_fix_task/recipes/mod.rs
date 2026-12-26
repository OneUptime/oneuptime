//! What the code agent is told for each kind of code task, and what the commit and the pull
//! request with its change say.

mod data_security;
mod exceptions;
mod subjects;

use super::{detail, detail_str, one_line, short_title};
use crate::code_agent::CodeFixTaskType;
use data_security::{InfrastructureFix, TelemetryLeakFix};
use exceptions::{ExceptionKind, ExceptionTask};
use serde_json::Value;
use subjects::{SubjectKind, SubjectTask};

/// The most of a stack trace that a pull request shows, in characters.
const STACK_TRACE_LENGTH: usize = 2_000;
/// The most of an analysis that a pull request shows, in characters.
const ANALYSIS_LENGTH: usize = 6_000;
/// The most of a subject's title in the first line of a commit.
const COMMIT_TITLE_LENGTH: usize = 50;
/// The most of a title that a pull request takes.
const PULL_REQUEST_TITLE_LENGTH: usize = 70;

/// The texts of one task: what the agent is asked, and what its change is presented with.
#[derive(Debug, Clone)]
pub(super) enum Recipe {
    /// An exception: its fix, its regression test or its handling.
    Exception(ExceptionTask),
    /// An incident, an alert, a slow trace, or a service's logging and tracing.
    Subject(SubjectTask),
    /// The cause of a group of Data Security issues, in infrastructure code.
    Infrastructure(InfrastructureFix),
    /// Sensitive data that a service writes to its telemetry.
    Leaks(TelemetryLeakFix),
}

impl Recipe {
    /// The recipe of `task_type`, with what the server sent about the task. None for the
    /// kinds that have no text of their own.
    pub(super) fn of(task_type: CodeFixTaskType, details: &Value, task: &Value) -> Option<Self> {
        let exception = |kind| Some(Self::Exception(ExceptionTask::read(kind, details)));
        let subject = |kind| Some(Self::Subject(SubjectTask::read(kind, details, task)));
        match task_type {
            CodeFixTaskType::FixException => exception(ExceptionKind::Fix),
            CodeFixTaskType::WriteRegressionTest => exception(ExceptionKind::RegressionTest),
            CodeFixTaskType::ImproveExceptionHandling => exception(ExceptionKind::Handling),
            CodeFixTaskType::ImproveInstrumentation => subject(SubjectKind::Instrumentation),
            CodeFixTaskType::ImproveLogging => subject(SubjectKind::Logging),
            CodeFixTaskType::ImproveTracing => subject(SubjectKind::Tracing),
            CodeFixTaskType::FixFromIncident => subject(SubjectKind::Incident),
            CodeFixTaskType::FixPerformance => subject(SubjectKind::Performance),
            CodeFixTaskType::FixInfrastructureCode => {
                Some(Self::Infrastructure(InfrastructureFix::read(details, task)))
            }
            CodeFixTaskType::FixSensitiveDataInTelemetry => {
                Some(Self::Leaks(TelemetryLeakFix::read(details, task)))
            }
            _ => None,
        }
    }

    /// What the agent is asked to do, in the repository's `folder` when the server knows it.
    pub(super) fn prompt(&self, folder: Option<&str>) -> String {
        match self {
            Self::Exception(task) => task.prompt(folder),
            Self::Subject(task) => task.prompt(folder),
            Self::Infrastructure(fix) => fix.prompt(folder),
            Self::Leaks(fix) => fix.prompt(folder),
        }
    }

    /// The message of the change's commit.
    pub(super) fn commit_message(&self) -> String {
        match self {
            Self::Exception(task) => task.commit_message(),
            Self::Subject(task) => task.commit_message(),
            Self::Infrastructure(fix) => fix.commit_message(),
            Self::Leaks(fix) => fix.commit_message(),
        }
    }

    /// The title of its pull request.
    pub(super) fn pull_request_title(&self) -> String {
        match self {
            Self::Exception(task) => task.title(),
            Self::Subject(task) => task.pull_request_title(),
            Self::Infrastructure(fix) => fix.pull_request_title(),
            Self::Leaks(fix) => fix.pull_request_title(),
        }
    }

    /// The description of its pull request, with the agent's own `summary` of the change.
    pub(super) fn pull_request_body(&self, summary: &str) -> String {
        let summary = if summary.trim().is_empty() {
            "_No summary._"
        } else {
            summary
        };
        match self {
            Self::Exception(task) => task.pull_request_body(summary),
            Self::Subject(task) => task.pull_request_body(summary),
            Self::Infrastructure(fix) => fix.pull_request_body(summary),
            Self::Leaks(fix) => fix.pull_request_body(summary),
        }
    }
}

/// `prompt`, after the folder of the service's code when it is known.
fn in_folder(folder: Option<&str>, prompt: String) -> String {
    match folder {
        Some(folder) => {
            format!("The service code is located in the `{folder}` directory.\n\n{prompt}")
        }
        None => prompt,
    }
}

/// The first `max` characters of `text`, and a note when there is more.
fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}\n...(truncated)", &text[..end]),
        None => text.to_string(),
    }
}
