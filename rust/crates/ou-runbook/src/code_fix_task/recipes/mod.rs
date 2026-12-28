//! What the code agent is told for each kind of code task, and what the commit and the pull
//! request with its change say.

mod data_security;
mod exceptions;
mod subjects;

use super::{detail, detail_str, one_line, short_title};
use crate::code_agent::CodeFixTaskType;
use data_security::{InfrastructureFix, TelemetryLeakFix};
use exceptions::{ExceptionKind, ExceptionTask};
use ou_markdown::{FeedMarkdown, MarkdownArg};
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
        let neutralized = md_ai(summary);
        let summary = if summary.trim().is_empty() {
            "_No summary._"
        } else {
            neutralized.as_str()
        };
        match self {
            Self::Exception(task) => task.pull_request_body(summary),
            Self::Subject(task) => task.pull_request_body(summary),
            Self::Infrastructure(fix) => fix.pull_request_body(summary),
            Self::Leaks(fix) => fix.pull_request_body(summary),
        }
    }
}

/// Escapes untrusted plain text placed inside a Markdown sentence in a pull request body.
pub(super) fn md_text(value: &str) -> String {
    FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(value)]).into_string()
}

/// Neutralizes AI-authored Markdown placed in a pull request body.
pub(super) fn md_ai(value: &str) -> String {
    FeedMarkdown::ai_written(value).into_string()
}

/// Wraps `value` in an inline Markdown code span whose backtick fence cannot be closed by `value`.
pub(super) fn md_code_span(value: &str) -> String {
    FeedMarkdown::code(&one_line(value)).into_string()
}

/// Wraps `value` in a fenced code block whose fence is longer than any backtick run in `value`.
pub(super) fn md_fenced(value: &str) -> String {
    let normalized = value.replace("\r\n", "\n").replace('\r', "\n");
    FeedMarkdown::template(&["```\n", "\n```"], &[MarkdownArg::Text(&normalized)]).into_string()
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

#[cfg(test)]
mod markdown_escape_tests {
    use super::*;
    use ou_markdown::WORD_JOINER;
    use serde_json::json;

    #[test]
    fn exception_pr_body_escapes_untrusted_fields_and_fence_breakout() {
        let details = json!({
            "exception": {
                "id": "exc-1",
                "exceptionType": "Err [x](https://evil.example)",
                "message": "bad **<!channel>** <script>alert(1)</script>",
                "stackTrace": "at a()\n```\n[injected](https://evil.example)\n```",
                "aiClassification": "expected`[x](https://evil.example)`",
                "service": { "name": "api [click](https://evil.example)" }
            }
        });
        let task = ExceptionTask::read(ExceptionKind::Handling, &details);
        let body = Recipe::Exception(task)
            .pull_request_body("Fixed it. <script>bad()</script> [bad](javascript:alert(1))");
        assert!(body.contains("**Service:** api \\[click\\]"), "{body}");
        assert!(body.contains("**Type:** Err \\[x\\]"), "{body}");
        assert!(!body.contains("<!channel>"), "{body}");
        assert!(body.contains("\\<script>alert(1)\\</script>"), "{body}");
        assert!(
            !body.replace("\\<script>", "").contains("<script>"),
            "{body}"
        );
        assert!(
            body.contains(&format!("<{WORD_JOINER}script>bad()")),
            "{body}"
        );
        assert!(!body.contains("[bad](javascript:"), "{body}");
        assert!(
            body.contains(&format!("[bad]{WORD_JOINER}(javascript:alert(1))")),
            "{body}"
        );
        assert!(
            body.contains("````\nat a()\n```\n[injected](https://evil.example)\n```\n````"),
            "{body}"
        );
        assert!(!body.contains("`````"), "{body}");
        assert!(
            body.contains("(triage verdict: `` expected`[x](https://evil.example)` ``)"),
            "{body}"
        );
    }

    #[test]
    fn subject_pr_body_escapes_title_service_trace_and_ai_analysis() {
        let details = json!({
            "subjectType": "incident",
            "subjectTitle": "DB [down](https://evil.example) **now**",
            "serviceName": "orders [svc](https://evil.example)",
            "traceId": "tr`123`",
            "analysisMarkdown": "Root cause.\n<script>x()</script>"
        });
        let task = SubjectTask::read(SubjectKind::Incident, &details, &json!({}));
        let body = Recipe::Subject(task).pull_request_body("Patched.");
        assert!(body.contains("**Incident:** DB \\[down\\]"), "{body}");
        assert!(body.contains("**Service:** orders \\[svc\\]"), "{body}");
        assert!(!body.contains("<script>"), "{body}");

        let perf = SubjectTask::read(SubjectKind::Performance, &details, &json!({}));
        let perf_body = Recipe::Subject(perf).pull_request_body("Batched.");
        assert!(
            perf_body.contains("**Trace:** `` tr`123` ``"),
            "{perf_body}"
        );
    }
}
