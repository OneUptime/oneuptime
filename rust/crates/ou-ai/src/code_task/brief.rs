//! What a Runner is told when it takes a request from Code (Node's `CodeTaskAgentBrief`),
//! the answer of `POST /api/ai-agent-data/get-code-task-details`.
//!
//! Everything is derived from the run - never from what the Runner sends: the repository is
//! the run's own, the branch to work on is the one the task's open pull request already has
//! (or a new one, named here), and the conversation is the task's earlier turns, oldest
//! first.
//!
//! Every text a person, a record or the AI wrote is redacted the way the AI toolbox redacts
//! what it gives a model, before it leaves the server: a request's own words, its notes, the
//! AI's earlier replies, an exception's message and stack. Record snapshots were redacted when
//! they were taken. The conversation is capped, newest kept, so a long task cannot crowd the
//! code out of the prompt: a task of more turns than are read is read from its first turn and
//! its newest, and the brief says how many were left out between them.
//!
//! An exception's frames are told as the source maps uploaded for its release name them
//! ([`crate::stack_frame_enricher`]).
//!
//! What OneUptime remembers of the repository goes with it (`memoryBrief`): the repository's
//! lessons for the files the task is about, its past fixes' outcomes in production, and the team
//! notes and recurring failures of the services the task names - as every reader of the project
//! may see them ([`crate::code_fix::lessons::brief`]).

use std::collections::HashMap;
use std::sync::LazyLock;

use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{DbError, InteractionProps, PgService};
use ou_telemetry::exception::normalize_exception_text;
use ou_telemetry::source_maps::max_bytes_per_resolve;
use regex_automata::meta::Regex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::access::{connection_summaries, not_reachable_message, text_at, ConnectionState};
use super::present::{
    describe_origin, is_about_insight, is_js_space, is_started_by_oneuptime, load_subjects,
    read_github_context, read_llm_quality_fix, read_request, utf16_len, utf16_prefix, Subjects,
};
use super::reads::{Runs, Turn};
use crate::code_fix::lessons::brief::{
    build_for_code_fix_task, MemoryBriefInput, MemoryDatabase, MemoryStores,
};
use crate::prompt_text;
use crate::redaction::{RedactionOptions, ToolResultSerializer};
use crate::stack_frame_enricher::{
    enrich, format_source_snippets, EnrichInput, EnrichedStackTrace,
};

/// `MAX_CONVERSATION_LENGTH`: the most characters the earlier turns are told in.
pub(crate) const MAX_CONVERSATION_LENGTH: usize = 40_000;

/// `MAX_EARLIER_REPLY_LENGTH`: the most characters of one earlier reply.
pub(crate) const MAX_EARLIER_REPLY_LENGTH: usize = 6_000;

/// `CODE_TASK_BRIEF_ASKED_AGAIN`: what a fix asked again says it was asked.
pub(crate) const CODE_TASK_BRIEF_ASKED_AGAIN: &str = "Asked OneUptime AI to try this fix again.";

/// The conversation's entries a reply's turn makes: what the person asked, and what AI
/// answered (`ENTRIES_PER_REPLY_TURN`).
const ENTRIES_PER_REPLY_TURN: i64 = 2;
const MAX_ORIGIN_DETAIL_LENGTH: usize = 6_000;
/// An insight's title, as the pull request names the finding.
const MAX_FINDING_LENGTH: usize = 300;
const STACK_TRACE_LINES: usize = 40;
/// The most files an earlier reply names.
const MAX_FILES_NAMED: usize = 30;

/// A Firefox or Safari stack frame, which is not indented (`BROWSER_FRAME_LINE_REGEX`).
static BROWSER_FRAME_LINE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"^[^@:\n]{0,256}@(?:\[(?:native|wasm) code\]|self-hosted:[0-9]{1,9}(?::[0-9]{1,9})?|[A-Za-z][A-Za-z0-9+.-]{0,31}:[^\s]{1,2048}:[0-9]{1,9}(?::[0-9]{1,9})?)\r?$",
    )
    .ok()
});

/// What the brief is built from: the run the Runner works on, in its project and repository.
pub(crate) struct BriefInput<'a> {
    pub(crate) pool: &'a PgPool,
    pub(crate) db: &'a PgService,
    /// The Dashboard's address (`DashboardClientUrl`), the links are made from.
    pub(crate) dashboard_url: &'a str,
    pub(crate) project_id: Uuid,
    pub(crate) run_id: Uuid,
    /// The repository, as the Runner may be told of it (its commands only to a project's own
    /// Runner).
    pub(crate) repository: Map<String, Value>,
    pub(crate) repository_id: Uuid,
    /// Where the repository's lessons are kept; none tells none.
    pub(crate) lessons: Option<&'a crate::code_fix::lessons::store::LessonStore>,
}

/// The files a task is about, as its memory is read for them (`collectCandidateFilePaths`):
/// those its request names, the code locations it carries, and those its earlier turns changed.
fn candidate_paths(request: &[Value], task: &Turn, earlier_turns: &[Turn]) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    for item in request {
        for key in ["path", "fileName"] {
            if let Some(path) = item
                .get(key)
                .and_then(Value::as_str)
                .filter(|path| !path.is_empty())
            {
                paths.push(path.to_string());
            }
        }
    }
    let locations = task
        .task_context
        .as_ref()
        .and_then(|context| context.get("codeLocations"))
        .and_then(Value::as_array);
    for location in locations.into_iter().flatten() {
        if let Some(path) = location
            .get("filePath")
            .and_then(Value::as_str)
            .filter(|path| !path.is_empty())
        {
            paths.push(path.to_string());
        }
    }
    for turn in earlier_turns {
        let changed = turn
            .task_outcome
            .as_ref()
            .and_then(|outcome| outcome.get("filesChanged"))
            .and_then(Value::as_array);
        for file in changed.into_iter().flatten() {
            if let Some(path) = file
                .get("path")
                .and_then(Value::as_str)
                .filter(|path| !path.is_empty())
            {
                paths.push(path.to_string());
            }
        }
    }
    crate::code_fix::lessons::brief::candidate_file_paths(paths.iter().map(String::as_str))
}

/// The services a task is about, as its memory is read for them (`collectServiceIds`): those its
/// request's context names, and the telemetry service it was started for.
fn service_ids(request: &[Value], task: &Turn) -> Vec<String> {
    let mut ids: Vec<String> = request
        .iter()
        .filter_map(|item| item.get("serviceId").and_then(Value::as_str))
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .collect();
    if let Some(id) = task
        .task_context
        .as_ref()
        .and_then(|context| context.get("telemetryServiceId"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    {
        ids.push(id.to_string());
    }
    ids
}

/// Redacted the way the AI toolbox redacts what it gives a model (`redact`).
fn redact(text: &str) -> String {
    ToolResultSerializer::redact_and_omit_embedded_data(text, RedactionOptions::default()).text
}

/// `cut`: at most `max` characters, saying it was cut.
fn cut(text: &str, max: usize) -> String {
    if utf16_len(text) > max {
        format!("{}\n… [truncated]", utf16_prefix(text, max))
    } else {
        text.to_string()
    }
}

/// `sanitizeExceptionMessage`.
pub(super) fn sanitize_exception_message(message: &str) -> String {
    if message.is_empty() {
        return String::new();
    }
    ToolResultSerializer::redact(&normalize_exception_text(message)).text
}

/// `sanitizeStackTrace`: the header and message lines normalized as an exception's message
/// is, the frames kept as they are (their file:line references are what the AI needs), and
/// every line's secrets hidden.
pub(super) fn sanitize_stack_trace(stack_trace: &str) -> String {
    if stack_trace.is_empty() {
        return String::new();
    }
    let normalized = stack_trace
        .split('\n')
        .map(|line| {
            let is_frame = line.chars().next().is_some_and(is_js_space)
                || BROWSER_FRAME_LINE
                    .as_ref()
                    .is_some_and(|regex| regex.is_match(line));
            if is_frame {
                line.to_string()
            } else {
                normalize_exception_text(line)
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    ToolResultSerializer::redact(&normalized).text
}

/// `describeRecipe`.
pub(crate) fn describe_recipe(task_type: Option<&str>) -> &'static str {
    match CodeFixTaskType::from_database_value(task_type) {
        CodeFixTaskType::WriteRegressionTest => "write a regression test for an exception",
        CodeFixTaskType::ImproveExceptionHandling => "improve how an exception is handled",
        CodeFixTaskType::ImproveInstrumentation => {
            "add the instrumentation an investigation was missing"
        }
        CodeFixTaskType::ImproveLogging => "improve a service's logging",
        CodeFixTaskType::ImproveTracing => "improve a service's tracing",
        CodeFixTaskType::FixPerformance => "fix a slow trace",
        CodeFixTaskType::FixRumUx => "fix a frontend UX regression",
        CodeFixTaskType::FixFromIncident => "fix the cause an investigation found",
        CodeFixTaskType::FixLlmQuality => {
            "synthesize golden eval tests and fix an LLM quality, tool-loop, or cost regression"
        }
        CodeFixTaskType::GitHubIssueFix => "fix a GitHub issue",
        CodeFixTaskType::GitHubPullRequestRevision => "revise a GitHub pull request",
        CodeFixTaskType::GitHubPullRequestReview => "review a GitHub pull request",
        CodeFixTaskType::CodeRequest => "a request",
        _ => "fix an exception",
    }
}

/// Where an insight opens in the Dashboard, after the Dashboard's own address: in its lane's
/// product, or in AI Insights for every other kind (`getAiInsightDashboardPath`).
pub(crate) fn insight_dashboard_path(
    project_id: Uuid,
    insight_id: Uuid,
    insight_type: Option<&str>,
) -> String {
    let lane = match insight_type.unwrap_or_default() {
        "ProfileHotspot" => Some("profiles"),
        "TraceSlowOperation" | "TraceFailingOperation" | "TraceMissingTracing" => Some("traces"),
        "NewException" | "ExceptionSpike" | "ExceptionMissingStackTrace" => Some("exceptions"),
        "LogErrorPattern" | "LogMissingLogging" | "LogNoisyPattern" => Some("logs"),
        "MetricHighCardinality"
        | "MetricHistogramBuckets"
        | "MetricMissingMetrics"
        | "MetricMissingRequestMetrics" => Some("metrics"),
        _ => None,
    };
    match lane {
        Some(lane) => format!("/{project_id}/{lane}/ai/insights/{insight_id}"),
        None => format!("/{project_id}/ai/insights/{insight_id}"),
    }
}

/// A pull request of the task, as the brief reads it.
#[derive(Debug, Clone, Default)]
struct TaskPullRequest {
    ai_run_id: Option<Uuid>,
    code_repository_id: Option<Uuid>,
    title: Option<String>,
    description: Option<String>,
    url: Option<String>,
    number: Option<i64>,
    state: Option<String>,
    head_ref_name: Option<String>,
    base_ref_name: Option<String>,
}

/// What a statement failed with, as a server error.
fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!(
        "Reading a code task for its Runner failed: {error}"
    ))
}

/// The pull requests the runs `run_ids` opened, newest first (`getPullRequests`).
async fn pull_requests(
    pool: &PgPool,
    project_id: Uuid,
    run_ids: &[Uuid],
) -> Result<Vec<TaskPullRequest>, DbError> {
    if run_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        "SELECT \"aiRunId\", \"codeRepositoryId\", \"title\", \"description\", \
         \"pullRequestUrl\", \"pullRequestNumber\"::bigint AS \"pullRequestNumber\", \
         \"pullRequestState\", \"headRefName\", \"baseRefName\" FROM \"AIAgentTaskPullRequest\" \
         WHERE \"projectId\" = $1 AND \"deletedAt\" IS NULL AND \"aiRunId\" = ANY($2::uuid[]) \
         ORDER BY \"createdAt\" DESC, \"_id\" ASC LIMIT 10000",
    )
    .bind(project_id)
    .bind(run_ids)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    rows.iter()
        .map(|row| {
            Ok(TaskPullRequest {
                ai_run_id: row.try_get("aiRunId")?,
                code_repository_id: row.try_get("codeRepositoryId")?,
                title: row.try_get("title")?,
                description: row.try_get("description")?,
                url: row.try_get("pullRequestUrl")?,
                number: row.try_get("pullRequestNumber")?,
                state: row.try_get("pullRequestState")?,
                head_ref_name: row.try_get("headRefName")?,
                base_ref_name: row.try_get("baseRefName")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(failed)
}

/// `getWorkingPullRequest`: the newest pull request of the task that is still open, on a
/// branch, in the task's repository.
fn working_pull_request(
    pull_requests: &[TaskPullRequest],
    repository_id: Uuid,
) -> Option<&TaskPullRequest> {
    pull_requests.iter().find(|pull_request| {
        pull_request
            .state
            .as_deref()
            .filter(|state| !state.is_empty())
            .unwrap_or("open")
            == "open"
            && pull_request
                .head_ref_name
                .as_deref()
                .is_some_and(|branch| !branch.is_empty())
            && pull_request.code_repository_id == Some(repository_id)
    })
}

/// `toAgentContextItem`: a piece of a request's context - with what it holds for the turn
/// worked on, named only for the earlier ones.
fn agent_context_item(item: &Value, with_content: bool) -> Value {
    let text = |key: &str| {
        item.get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    };
    let mut json = Map::new();
    json.insert(
        "type".to_string(),
        item.get("type").cloned().unwrap_or(Value::Null),
    );
    json.insert(
        "label".to_string(),
        json!(redact(text("label").unwrap_or_default())),
    );
    if let Some(path) = text("path") {
        json.insert("path".to_string(), json!(path));
    }
    if let Some(url) = text("url") {
        json.insert("url".to_string(), json!(url));
    }
    if with_content {
        let is_note = item.get("type").and_then(Value::as_str) == Some("Note");
        if let (true, Some(note)) = (is_note, text("text")) {
            json.insert("content".to_string(), json!(redact(note)));
        } else if let Some(snapshot) = text("snapshot") {
            // Redacted when it was taken (`CodeTaskContextBuilder`).
            json.insert("content".to_string(), json!(snapshot));
        }
    }
    Value::Object(json)
}

/// The characters an entry of the conversation takes (`capConversation`'s `lengthOf`).
fn length_of(entry: &Value) -> usize {
    let text_length =
        |value: Option<&Value>| utf16_len(value.and_then(Value::as_str).unwrap_or(""));
    text_length(entry.get("text"))
        + entry
            .get("context")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .map(|item| text_length(item.get("label")) + text_length(item.get("content")))
                    .sum::<usize>()
            })
            .unwrap_or(0)
}

/// `capConversation`: the newest entries that fit, and how many older ones were left out. The
/// first is always kept: it says what the task is about.
pub(crate) fn cap_conversation(entries: Vec<Value>) -> (Vec<Value>, i64) {
    let total: usize = entries.iter().map(length_of).sum();
    if total <= MAX_CONVERSATION_LENGTH || entries.len() <= 2 {
        return (entries, 0);
    }
    let mut entries = entries.into_iter();
    let Some(first) = entries.next() else {
        return (Vec::new(), 0);
    };
    let rest: Vec<Value> = entries.collect();
    let mut budget = MAX_CONVERSATION_LENGTH.saturating_sub(length_of(&first));
    let mut kept = Vec::new();
    for entry in rest.iter().rev() {
        let length = length_of(entry);
        if length > budget {
            break;
        }
        budget -= length;
        kept.push(entry.clone());
    }
    kept.reverse();
    let omitted = i64::try_from(rest.len() - kept.len()).unwrap_or(i64::MAX);
    let mut capped = vec![first];
    capped.extend(kept);
    (capped, omitted)
}

/// `describeReply`: what the AI answered in an earlier turn - or why it did not.
fn describe_reply(turn: &Turn, pull_requests: &[&TaskPullRequest]) -> String {
    let outcome = turn.task_outcome.as_ref();
    let summary = outcome
        .and_then(|outcome| outcome.get("summary"))
        .and_then(Value::as_str)
        .filter(|summary| !summary.is_empty());
    let mut parts = Vec::new();
    if let Some(summary) = summary {
        parts.push(cut(summary, MAX_EARLIER_REPLY_LENGTH));
    }
    for pull_request in pull_requests {
        let number = pull_request
            .number
            .filter(|number| *number != 0)
            .map_or_else(|| "?".to_string(), |number| number.to_string());
        let mut line = format!(
            "Opened pull request #{number}: {}",
            pull_request.title.as_deref().unwrap_or_default()
        );
        if let (Some(description), None) = (
            pull_request
                .description
                .as_deref()
                .filter(|text| !text.is_empty()),
            summary,
        ) {
            line.push('\n');
            line.push_str(&prompt_text::field(
                Some(description),
                MAX_EARLIER_REPLY_LENGTH,
                None,
            ));
        }
        parts.push(line);
    }
    let files: Vec<&str> = outcome
        .and_then(|outcome| outcome.get("filesChanged"))
        .and_then(Value::as_array)
        .map(|files| {
            files
                .iter()
                .take(MAX_FILES_NAMED)
                .map(|file| file.get("path").and_then(Value::as_str).unwrap_or_default())
                .collect()
        })
        .unwrap_or_default();
    if !files.is_empty() {
        parts.push(format!("Changed: {}", files.join(", ")));
    }
    let error = turn
        .error_message
        .as_deref()
        .filter(|error| !error.is_empty());
    match turn.status.as_deref() {
        Some("Error" | "Stale") => parts.push(match error {
            Some(error) => format!("This turn failed: {error}"),
            None => "This turn failed.".to_string(),
        }),
        Some("Cancelled") => parts.push("This turn was stopped before it finished.".to_string()),
        Some("NoFixFound") => parts.push(match error {
            Some(error) => format!("No change was made: {error}"),
            None => "No change was made.".to_string(),
        }),
        _ => {}
    }
    if parts.is_empty() {
        parts.push("(No reply was recorded for this turn.)".to_string());
    }
    redact(&parts.join("\n\n"))
}

/// The text `value` holds in `key`, when it is a string.
fn str_at<'v>(value: Option<&'v Value>, key: &str) -> Option<&'v str> {
    value?.get(key)?.as_str()
}

/// `describeOrigin`: how a task OneUptime started began, in words the AI can work from.
async fn describe_origin_text(pool: &PgPool, turn: &Turn, subjects: &Subjects) -> String {
    let task_context = turn.task_context.as_ref();
    let origin = describe_origin(turn, subjects, task_context, None);
    let kind = origin
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let label = origin
        .get("label")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut lines = vec![format!(
        "OneUptime started this task on its own ({}).",
        describe_recipe(turn.code_fix_task_type.as_deref())
    )];
    if kind == "SecurityCase" {
        let named = if label.is_empty() {
            origin
                .get("recordId")
                .and_then(Value::as_str)
                .unwrap_or_default()
        } else {
            label
        };
        lines.push(format!("It came from security case {named}."));
    }
    if matches!(kind, "Exception" | "SecurityCase") {
        if let Some(exception_id) = turn.triggered_by_telemetry_exception_id {
            lines.extend(describe_exception(pool, exception_id).await);
        }
    } else if matches!(kind, "Incident" | "Alert") {
        lines.push(format!("It came from {} {label}.", kind.to_lowercase()));
        let investigated = str_at(task_context, "sourceInvestigationRunId")
            .is_some_and(|id| !id.trim().is_empty());
        if let (true, Some(analysis)) = (
            investigated,
            str_at(task_context, "sourceInvestigationAnalysisMarkdown")
                .filter(|analysis| !analysis.trim().is_empty()),
        ) {
            lines.push(format!(
                "The investigation's analysis:\n{}",
                cut(analysis, MAX_ORIGIN_DETAIL_LENGTH)
            ));
        }
    } else if kind == "Trace" {
        let findings: Vec<String> = task_context
            .and_then(|context| context.get("performanceFindings"))
            .and_then(Value::as_array)
            .map(|findings| {
                findings
                    .iter()
                    .map(|finding| {
                        format!(
                            "- {}",
                            finding
                                .get("headline")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let service = str_at(task_context, "serviceName")
            .filter(|name| !name.is_empty())
            .map(|name| format!(" in {name}"))
            .unwrap_or_default();
        lines.push(format!("It came from a slow trace{service}."));
        if !findings.is_empty() {
            lines.push(format!("What was found:\n{}", findings.join("\n")));
        }
    } else if kind == "Service" {
        lines.push(format!("It is about the service {label}."));
    } else if matches!(kind, "GitHubIssue" | "GitHubPullRequest") {
        let what = if kind == "GitHubIssue" {
            "issue"
        } else {
            "pull request"
        };
        lines.push(format!("It came from GitHub {what} {label}."));
        if read_github_context(task_context).is_some() {
            if let Some(instruction) = task_context
                .and_then(|context| context.get("github"))
                .and_then(|github| github.get("instruction"))
                .and_then(Value::as_str)
                .filter(|instruction| !instruction.is_empty())
            {
                lines.push(format!("What was asked there: {instruction}"));
            }
        }
    }
    if let Some(fix) =
        read_llm_quality_fix(task_context.and_then(|context| context.get("llmQualityFix")))
    {
        lines.push(format!(
            "Privacy-redacted LLM failure summary ({}):\n{}",
            fix.get("primaryFailureMode")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            cut(
                fix.get("request")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
                MAX_ORIGIN_DETAIL_LENGTH
            )
        ));
    }
    redact(&cut(&lines.join("\n\n"), MAX_ORIGIN_DETAIL_LENGTH * 2))
}

/// The exception a fix is about, as the AI is told it: its type and message, and the top of
/// its stack - a minified one as the source maps uploaded for its release name its lines, with
/// the source around them. Nothing when it is gone, or cannot be read.
async fn describe_exception(pool: &PgPool, exception_id: Uuid) -> Vec<String> {
    let row = sqlx::query(
        "SELECT \"message\", \"exceptionType\", \"stackTrace\", \"projectId\", \
         \"primaryEntityId\", \"firstSeenInRelease\", \"lastSeenInRelease\" \
         FROM \"TelemetryException\" WHERE \"_id\" = $1 AND \"deletedAt\" IS NULL LIMIT 1",
    )
    .bind(exception_id)
    .fetch_optional(pool)
    .await;
    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => return Vec::new(),
        Err(error) => {
            tracing::warn!(
                exception_id = %exception_id,
                error = %error,
                "could not read the exception a code task is about"
            );
            return Vec::new();
        }
    };
    let text = |key: &str| -> String {
        row.try_get::<Option<String>, _>(key)
            .ok()
            .flatten()
            .unwrap_or_default()
    };
    let exception_type = text("exceptionType");
    let mut lines = vec![format!(
        "The exception: {}: {}",
        if exception_type.is_empty() {
            "Exception"
        } else {
            &exception_type
        },
        sanitize_exception_message(&text("message"))
    )];
    let raw_stack_trace = text("stackTrace");
    let uuid = |key: &str| row.try_get::<Option<Uuid>, _>(key).ok().flatten();
    let service_id = uuid("primaryEntityId").map(|id| id.to_string());
    let (last_release, first_release) = (text("lastSeenInRelease"), text("firstSeenInRelease"));
    let enriched = match uuid("projectId") {
        Some(project_id)
            if service_id.is_some()
                && !raw_stack_trace.is_empty()
                && (!last_release.is_empty() || !first_release.is_empty()) =>
        {
            Some(
                enrich(
                    Some(pool),
                    EnrichInput {
                        project_id,
                        service_id: service_id.as_deref(),
                        service_version: Some(&last_release),
                        fallback_service_version: Some(&first_release),
                        stack_trace: &raw_stack_trace,
                        include_snippets: true,
                    },
                    max_bytes_per_resolve(),
                )
                .await,
            )
        }
        _ => None,
    }
    .filter(EnrichedStackTrace::is_resolved);
    let stack_trace =
        sanitize_stack_trace(enriched.as_ref().map_or(raw_stack_trace.as_str(), |told| {
            told.enriched_stack_trace.as_str()
        }))
        .split('\n')
        .take(STACK_TRACE_LINES)
        .collect::<Vec<_>>()
        .join("\n");
    if !stack_trace.trim().is_empty() {
        lines.push(format!("Stack trace:\n{stack_trace}"));
    }
    if let Some(told) = &enriched {
        let source = format_source_snippets(&told.frames, 3);
        if !source.is_empty() {
            lines.push(format!("Source code context (from source maps):\n{source}"));
        }
    }
    lines
}

/// `describeTurn`: one earlier turn, as what the person said and what the AI answered.
async fn describe_turn(
    pool: &PgPool,
    turn: &Turn,
    is_first: bool,
    people: &HashMap<Uuid, String>,
    subjects: &Subjects,
    pull_requests: &[TaskPullRequest],
) -> [Value; 2] {
    let author = turn.user_id.and_then(|user| people.get(&user));
    let request = CodeFixTaskType::is_code_request(turn.code_fix_task_type.as_deref())
        .then(|| read_request(turn.task_context.as_ref()))
        .flatten();
    let mut person = Map::new();
    person.insert("role".to_string(), json!("person"));
    if let Some(request) = request {
        match author.filter(|author| !author.is_empty()) {
            Some(author) => {
                person.insert("author".to_string(), json!(author));
            }
            None if is_started_by_oneuptime(turn) => {
                person.insert("author".to_string(), json!("OneUptime"));
            }
            None => {}
        }
        person.insert("text".to_string(), json!(redact(&request.message)));
        person.insert(
            "context".to_string(),
            Value::Array(
                request
                    .context
                    .iter()
                    // Earlier turns' records are named; this turn's are read in full.
                    .map(|item| agent_context_item(item, false))
                    .collect(),
            ),
        );
    } else if is_first {
        person.insert(
            "text".to_string(),
            json!(describe_origin_text(pool, turn, subjects).await),
        );
    } else {
        // A fix OneUptime started, asked again with its own context.
        if let Some(author) = author.filter(|author| !author.is_empty()) {
            person.insert("author".to_string(), json!(author));
        }
        person.insert("text".to_string(), json!(CODE_TASK_BRIEF_ASKED_AGAIN));
    }
    let own: Vec<&TaskPullRequest> = pull_requests
        .iter()
        .filter(|pull_request| pull_request.ai_run_id == Some(turn.id))
        .collect();
    [
        Value::Object(person),
        json!({ "role": "ai", "text": describe_reply(turn, &own) }),
    ]
}

/// `getTaskTitle`: a task's title - its request's, or what started it.
fn task_title(task: &Turn, subjects: &Subjects) -> String {
    if let Some(title) = task.title.as_deref().filter(|title| !title.is_empty()) {
        return redact(title);
    }
    let origin = describe_origin(task, subjects, task.task_context.as_ref(), None);
    let label = origin
        .get("label")
        .and_then(Value::as_str)
        .filter(|label| !label.is_empty())
        .unwrap_or_else(|| describe_recipe(task.code_fix_task_type.as_deref()));
    redact(label)
}

/// Refused unless the repository a request was made in reaches its Git server now: a request
/// can wait in the queue while the GitHub App is uninstalled, or the repository's access
/// token is refused (`AIAgentCodeTaskAPI`'s reachability check).
pub(crate) async fn assert_repository_reachable(
    db: &PgService,
    project_id: Uuid,
    run_id: Uuid,
    repository_id: Uuid,
) -> Result<(), DbError> {
    let summaries = connection_summaries(db, project_id, &[repository_id]).await?;
    let connection = summaries.get(&repository_id);
    if connection.is_some_and(|connection| connection.state == ConnectionState::Connected) {
        return Ok(());
    }
    tracing::error!(
        run_id = %run_id,
        repository_id = %repository_id,
        state = ?connection.map(|connection| &connection.state),
        "refusing code task details: the repository is not reachable"
    );
    Err(DbError::BadData(not_reachable_message(connection)))
}

/// `CodeTaskAgentBrief.build`: the brief for the run `input.run_id`, a request from Code.
pub(crate) async fn build(input: BriefInput<'_>) -> Result<Value, DbError> {
    let runs = Runs {
        pool: input.pool,
        project_id: input.project_id,
    };
    let run = runs
        .find_turn(input.run_id, input.run_id, true)
        .await?
        .ok_or_else(|| DbError::BadData("Task not found".to_string()))?;
    let request = read_request(run.task_context.as_ref())
        .ok_or_else(|| DbError::BadData("This task is not a request from Code.".to_string()))?;
    let task = runs
        .find_task(run.code_task_id.unwrap_or(run.id), None, true)
        .await?
        .ok_or_else(|| DbError::BadData("This task no longer exists.".to_string()))?;

    // The task's first turn and its newest: the turn worked on is the newest (a task takes
    // one turn at a time), so the turns right before it are among them however long the
    // conversation is.
    let (newest, newest_left_out) = runs.turns(&task, true).await?;
    let (earlier_turns, older_turns_left_out) =
        match newest.iter().position(|turn| turn.id == run.id) {
            // The turns left out come after the first turn: none is before it.
            Some(index) => (
                newest[..index].to_vec(),
                if index == 0 { 0 } else { newest_left_out },
            ),
            None => match run.created_at {
                Some(created_at) => {
                    runs.turns_created_before(&task, Some(created_at), true)
                        .await?
                }
                // Nothing says when it was asked: only the turn that says what the task is.
                None => (vec![task.clone()], 0),
            },
        };

    // Every pull request of the task, not only the turns read: the one a reply pushes to may
    // have been opened by a turn long left out.
    let run_ids: Vec<Uuid> = if newest_left_out == 0 {
        newest.iter().map(|turn| turn.id).collect()
    } else {
        runs.run_ids(task.id).await?
    };
    let pull_requests = pull_requests(input.pool, input.project_id, &run_ids).await?;
    let mut user_ids: Vec<Uuid> = earlier_turns
        .iter()
        .filter_map(|turn| turn.user_id)
        .collect();
    user_ids.extend(run.user_id);
    let people = runs.people(&user_ids).await?;
    // The Runner works for the task: what started it is named in full.
    let subjects = load_subjects(
        input.db,
        input.project_id,
        &[&task],
        &InteractionProps::root(),
    )
    .await;

    let working = working_pull_request(&pull_requests, input.repository_id);
    let mut conversation = Vec::new();
    for turn in &earlier_turns {
        conversation.extend(
            describe_turn(
                input.pool,
                turn,
                turn.id == task.id,
                &people,
                &subjects,
                &pull_requests,
            )
            .await,
        );
    }
    let (conversation, omitted) = cap_conversation(conversation);

    let task_id = task.id.to_string();
    let run_id = run.id.to_string();
    // The branch the task starts from: the one the person picked when they asked, kept on
    // its first turn, or the repository's main branch. It is handed over as the main branch
    // too, which every Runner clones and branches from.
    let base_branch = read_request(task.task_context.as_ref()).and_then(|first| first.base_branch);
    let task_number = task.task_number.filter(|number| *number != 0);
    let dashboard = input.dashboard_url.trim_end_matches('/');

    // The name a service may share with the repository, for the memory below.
    let repository_name = ["repositoryName", "name"].into_iter().find_map(|key| {
        input
            .repository
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    });
    let mut repository = input.repository;
    if let Some(branch) = &base_branch {
        repository.insert("mainBranchName".to_string(), json!(branch));
    }

    let mut brief = Map::new();
    brief.insert("taskType".to_string(), json!("CodeRequest"));
    brief.insert("taskId".to_string(), json!(task_id));
    if let Some(number) = task_number {
        brief.insert("taskNumber".to_string(), json!(number));
    }
    brief.insert("taskTitle".to_string(), json!(task_title(&task, &subjects)));
    brief.insert(
        "taskUrl".to_string(),
        json!(format!(
            "{dashboard}/{}/code/tasks/{task_id}",
            input.project_id
        )),
    );
    if let Some(name) = run.user_id.and_then(|user| people.get(&user)) {
        brief.insert("requestedBy".to_string(), json!(name));
    }
    if let (true, Some(insight_id)) = (is_about_insight(&task), task.triggered_by_ai_insight_id) {
        let insight = subjects.insight(insight_id);
        let title = insight
            .and_then(|row| text_at(row, "title"))
            .unwrap_or_default();
        let insight_type = insight.and_then(|row| text_at(row, "insightType"));
        brief.insert(
            "startedBy".to_string(),
            json!({
                "finding": cut(&redact(&title), MAX_FINDING_LENGTH),
                "findingUrl": format!(
                    "{dashboard}{}",
                    insight_dashboard_path(input.project_id, insight_id, insight_type.as_deref())
                ),
            }),
        );
    }
    brief.insert("repository".to_string(), Value::Object(repository));
    brief.insert(
        "workingBranch".to_string(),
        json!(working.and_then(|pull_request| pull_request.head_ref_name.clone())),
    );
    brief.insert(
        "pullRequest".to_string(),
        match working {
            Some(pull_request) => json!({
                "number": pull_request.number.filter(|number| *number != 0),
                "url": pull_request.url.as_deref().filter(|url| !url.is_empty()),
                "title": pull_request.title.as_deref().filter(|title| !title.is_empty()),
                "baseRefName": pull_request
                    .base_ref_name
                    .as_deref()
                    .filter(|branch| !branch.is_empty()),
            }),
            None => Value::Null,
        },
    );
    brief.insert(
        "newBranchName".to_string(),
        json!(format!(
            "oneuptime-task-{}-{}",
            task_number.map_or_else(
                || task_id.chars().take(8).collect::<String>(),
                |number| number.to_string()
            ),
            run_id.chars().take(8).collect::<String>()
        )),
    );
    brief.insert("baseBranch".to_string(), json!(base_branch));
    brief.insert(
        "request".to_string(),
        json!({
            "message": redact(&request.message),
            "context": request
                .context
                .iter()
                .map(|item| agent_context_item(item, true))
                .collect::<Vec<_>>(),
        }),
    );
    brief.insert("conversation".to_string(), Value::Array(conversation));
    // What OneUptime remembers of the repository, for the files and services the task is about,
    // as every reader of the project may see it.
    if let Some(lessons) = input.lessons {
        let candidates = candidate_paths(&request.context, &task, &earlier_turns);
        let service_ids = service_ids(&request.context, &task);
        let service_name = task
            .task_context
            .as_ref()
            .and_then(|context| context.get("serviceName"))
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty());
        let mut memory_input =
            MemoryBriefInput::new(input.project_id, input.repository_id, &candidates);
        memory_input.repository_name = repository_name.as_deref();
        memory_input.service_ids = &service_ids;
        memory_input.service_name = service_name;
        memory_input.exclude_incident_id = run
            .triggered_by_incident_id
            .or(task.triggered_by_incident_id);
        memory_input.exclude_alert_id = run.triggered_by_alert_id.or(task.triggered_by_alert_id);
        memory_input.exclude_run_id = Some(run.id);
        memory_input.exclude_code_task_id = Some(task.id);
        let memory = build_for_code_fix_task(
            MemoryStores {
                lessons,
                database: Some(MemoryDatabase {
                    db: input.db,
                    pool: input.pool,
                }),
            },
            &memory_input,
        )
        .await;
        if !memory.is_empty() {
            brief.insert("memoryBrief".to_string(), json!(memory));
        }
    }
    // What the conversation leaves out, in its own entries: the ones cut to fit, and each
    // older turn not read - a request and its reply.
    brief.insert(
        "omittedTurns".to_string(),
        json!(omitted + older_turns_left_out * ENTRIES_PER_REPLY_TURN),
    );
    Ok(Value::Object(brief))
}

#[cfg(test)]
#[path = "brief_tests.rs"]
mod brief_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_conversation_keeps_its_first_entry_and_its_newest() {
        let entry = |text: String| json!({ "role": "person", "text": text });
        let short = vec![entry("a".into()), entry("b".into()), entry("c".into())];
        assert_eq!(cap_conversation(short.clone()), (short, 0));
        let long = vec![
            entry("first".into()),
            entry("x".repeat(30_000)),
            entry("y".repeat(20_000)),
            entry("z".repeat(10_000)),
        ];
        let (kept, omitted) = cap_conversation(long);
        assert_eq!(omitted, 1);
        assert_eq!(kept.len(), 3);
        assert_eq!(kept[0]["text"], "first");
        assert_eq!(kept[1]["text"].as_str().map(str::len), Some(20_000));
    }

    #[test]
    fn a_stack_keeps_its_frames_and_normalizes_its_header() {
        let stack = "Error: user 550e8400-e29b-41d4-a716-446655440000 failed\n    at handler (src/app.ts:42:7)\nfn@https://example.com/app.js:1:98217";
        let sanitized = sanitize_stack_trace(stack);
        assert!(sanitized.contains("<UUID>"), "{sanitized}");
        assert!(
            sanitized.contains("    at handler (src/app.ts:42:7)"),
            "{sanitized}"
        );
        assert!(
            sanitized.contains("fn@https://example.com/app.js:1:98217"),
            "{sanitized}"
        );
    }

    #[test]
    fn an_insight_opens_in_its_lanes_product() {
        let project = Uuid::nil();
        let insight = Uuid::nil();
        assert!(
            insight_dashboard_path(project, insight, Some("ProfileHotspot"))
                .contains("/profiles/ai/insights/")
        );
        assert!(insight_dashboard_path(project, insight, Some("Other"))
            .ends_with(&format!("/{project}/ai/insights/{insight}")));
    }

    #[test]
    fn a_reply_says_what_happened() {
        let turn = Turn {
            status: Some("NoFixFound".to_string()),
            ..Turn::default()
        };
        assert_eq!(describe_reply(&turn, &[]), "No change was made.");
        let turn = Turn {
            status: Some("Completed".to_string()),
            ..Turn::default()
        };
        assert_eq!(
            describe_reply(&turn, &[]),
            "(No reply was recorded for this turn.)"
        );
        assert_eq!(describe_recipe(None), "fix an exception");
        assert_eq!(describe_recipe(Some("CodeRequest")), "a request");
    }
}
