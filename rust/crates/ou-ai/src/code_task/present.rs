//! What Code shows of a task (Node's `CodeTaskPresenter`, `CodeTaskSteps`, `CodeTaskOrigin`
//! and `FixProductionReportUtil`): the summary a list row and a conversation's header show,
//! each turn of a conversation with its steps, and where a task came from.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{InteractionProps, PgRow, PgService};
use ou_telemetry::exception::normalize_exception_text;
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::access::{ids_query, select_of, table, text_at, uuid_at};
use super::reads::{ChangeStats, Event, PullRequest, Turn};
use crate::code_fix::types::{CodeTaskRetry, CodeTaskRetryFacts, TransientAIFailure};
use crate::daily_limits::to_iso_string;
use crate::production_review::read_filter;
use crate::redaction::ToolResultSerializer;

/// The longest a list row's reply is (`MAX_CODE_TASK_SUMMARY_REPLY_LENGTH`).
const MAX_SUMMARY_REPLY_LENGTH: usize = 600;

/// The longest a step's subject is (`MAX_STEP_SUBJECT_LENGTH`).
const MAX_STEP_SUBJECT_LENGTH: usize = 300;

/// The longest an origin's label is (`LABEL_LENGTH`).
const LABEL_LENGTH: usize = 120;

/// The longest a bracketed log prefix is (`MAX_PREFIX_GROUP_LENGTH`).
const MAX_PREFIX_GROUP_LENGTH: usize = 120;

/// Progress lines that say nothing a person reads (`NOISE_PREFIXES`).
const NOISE_PREFIXES: [&str; 8] = [
    "Starting ",
    "Starting:",
    "Completed:",
    "Cleaning up workspace",
    "Task completed",
    "Initializing in-house code agent",
    "Starting tool loop",
    "Tool loop finished",
];

/// How a git step that failed ends (`GIT_FAILURE_ENDINGS`).
const GIT_FAILURE_ENDINGS: [&str; 2] = [" (failed)", " (timed out)"];

/// The characters a branch name may not hold (`BRANCH_NAME_REFUSED_CHARACTERS`).
const BRANCH_NAME_REFUSED_CHARACTERS: &str = " ~^:?*[\\";

/// The longest a branch name is (`CODE_TASK_LIMITS.maxBranchNameLength`).
const MAX_BRANCH_NAME_LENGTH: usize = 255;

/// The keys a context item is shown with beside its type and label (`toContextItem`).
const CONTEXT_ITEM_KEYS: [&str; 14] = [
    "recordId",
    "url",
    "path",
    "text",
    "traceId",
    "search",
    "serviceId",
    "functionName",
    "fileName",
    "profileType",
    "startTime",
    "endTime",
    "beforeStartTime",
    "beforeEndTime",
];

/// `CodeTaskStateUtil.fromRun`.
pub(crate) fn state_of(status: Option<&str>, needs_user_input: Option<bool>) -> &'static str {
    match status {
        Some("Completed") if needs_user_input == Some(true) => "WaitingForYou",
        Some("Completed") | Some("NoFixFound") => "Done",
        Some("Error") | Some("Stale") => "Failed",
        Some("Cancelled") => "Stopped",
        _ => "Working",
    }
}

/// The state of `turn`.
pub(crate) fn turn_state(turn: &Turn) -> &'static str {
    state_of(turn.status.as_deref(), turn.needs_user_input)
}

/// JavaScript's `trim`'s whitespace.
pub(crate) fn is_js_space(character: char) -> bool {
    ou_config::js::is_whitespace(character)
}

/// JavaScript's `trim`.
pub(crate) fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// The first `units` UTF-16 code units of `text`, as JavaScript's `substring(0, units)`
/// takes them (never splitting a character).
pub(crate) fn utf16_prefix(text: &str, units: usize) -> &str {
    let mut taken = 0;
    for (index, character) in text.char_indices() {
        taken += character.len_utf16();
        if taken > units {
            return &text[..index];
        }
    }
    text
}

/// How long `text` is to JavaScript.
pub(crate) fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text` held to `max` characters, cut with "…" (`cut`).
fn cut(text: &str, max: usize) -> String {
    if utf16_len(text) > max {
        format!("{}…", utf16_prefix(text, max - 1))
    } else {
        text.to_string()
    }
}

/// `CodeTaskBranchName.isValid`.
pub(crate) fn is_valid_branch_name(name: &str) -> bool {
    if name.is_empty() || utf16_len(name) > MAX_BRANCH_NAME_LENGTH || name == "@" {
        return false;
    }
    if name.starts_with('-')
        || name.starts_with('/')
        || name.ends_with('/')
        || name.ends_with('.')
        || name.contains("..")
        || name.contains("@{")
        || name.contains("//")
    {
        return false;
    }
    if name.chars().any(|character| {
        (character as u32) < 32
            || character as u32 == 127
            || BRANCH_NAME_REFUSED_CHARACTERS.contains(character)
    }) {
        return false;
    }
    name.split('/')
        .all(|part| !part.starts_with('.') && !part.ends_with(".lock"))
}

/// `getCodeTaskRequest`: what a person asked, when the context holds a request.
pub(crate) struct Request {
    pub(crate) message: String,
    pub(crate) context: Vec<Value>,
    pub(crate) base_branch: Option<String>,
}

/// `getCodeTaskRequest`.
pub(crate) fn read_request(task_context: Option<&Value>) -> Option<Request> {
    let request = task_context?.get("request")?.as_object()?;
    let message = request.get("message")?.as_str()?;
    if js_trim(message).is_empty() {
        return None;
    }
    Some(Request {
        message: message.to_string(),
        context: request
            .get("context")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        base_branch: request
            .get("baseBranch")
            .and_then(Value::as_str)
            .filter(|branch| is_valid_branch_name(branch))
            .map(str::to_string),
    })
}

/// `CodeTaskPresenter.toContextItem`: a context item without its snapshot.
fn context_item_json(item: &Value) -> Value {
    let mut json = Map::new();
    json.insert(
        "type".to_string(),
        item.get("type").cloned().unwrap_or(Value::Null),
    );
    json.insert(
        "label".to_string(),
        item.get("label").cloned().unwrap_or(Value::Null),
    );
    for key in CONTEXT_ITEM_KEYS {
        if let Some(value) = item.get(key).filter(|value| is_truthy(value)) {
            json.insert(key.to_string(), value.clone());
        }
    }
    if let Some(hours) = item.get("hours").filter(|value| is_truthy(value)) {
        json.insert("hours".to_string(), hours.clone());
    }
    Value::Object(json)
}

/// JavaScript's truthiness of a JSON value.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `CodeTaskSteps.stripLogPrefix`: a progress line without the bracketed groups a log line
/// starts with.
fn strip_log_prefix(message: &str) -> String {
    let mut text = js_trim(message).to_string();
    for _ in 0..4 {
        if !text.starts_with('[') {
            break;
        }
        let Some(end) = text.find("] ") else {
            if let Some(close) = text.find(']') {
                if close == text.len() - 1 && utf16_len(&text[..close]) <= MAX_PREFIX_GROUP_LENGTH {
                    text.clear();
                }
            }
            break;
        };
        if utf16_len(&text[..end]) > MAX_PREFIX_GROUP_LENGTH {
            break;
        }
        text = text[end + 2..].trim_start_matches(is_js_space).to_string();
    }
    js_trim(&text).to_string()
}

/// `beforeLastParenthesis`.
fn before_last_parenthesis(text: &str) -> String {
    match text.rfind(" (") {
        Some(index) if index > 0 => js_trim(&text[..index]).to_string(),
        _ => js_trim(text).to_string(),
    }
}

/// `unquote`.
fn unquote(text: &str) -> String {
    let trimmed = js_trim(text);
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        trimmed[1..trimmed.len() - 1].to_string()
    } else {
        trimmed.to_string()
    }
}

/// A step of a turn (`CodeTaskStepJSON`).
fn step(
    sequence: i64,
    kind: &str,
    subject: &str,
    is_error: bool,
    created_at: Option<&str>,
) -> Value {
    let mut json = Map::new();
    json.insert("sequence".to_string(), json!(sequence));
    json.insert("kind".to_string(), json!(kind));
    json.insert(
        "subject".to_string(),
        json!(cut(subject, MAX_STEP_SUBJECT_LENGTH)),
    );
    json.insert("isError".to_string(), json!(is_error));
    if let Some(created_at) = created_at {
        json.insert("createdAt".to_string(), json!(created_at));
    }
    Value::Object(json)
}

/// The text of what an event said.
fn event_message(event: &Event) -> &str {
    event
        .result_summary
        .as_ref()
        .and_then(|summary| summary.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("")
}

/// `CodeTaskSteps.fromEvent`.
fn step_from_event(event: &Event) -> Option<Value> {
    let created_at = event.created_at.map(to_iso_string);
    let created_at = created_at.as_deref();
    let sequence = event.sequence;
    if event.event_type == "ActionExecuted"
        && event.tool_name.as_deref() == Some("open_pull_request")
    {
        return Some(step(
            sequence,
            "PullRequest",
            event_message(event),
            false,
            created_at,
        ));
    }
    if event.event_type != "ProgressLog" {
        return None;
    }
    let message = strip_log_prefix(event_message(event));
    if message.is_empty() {
        return None;
    }
    let severity = event
        .result_summary
        .as_ref()
        .and_then(|summary| summary.get("severity"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();
    let is_error_line = severity == "error";
    if let Some(tool) = event.tool_name.as_deref().filter(|tool| !tool.is_empty()) {
        return Some(step_from_tool_line(
            tool,
            &message,
            sequence,
            created_at,
            is_error_line,
        ));
    }
    if !is_error_line
        && NOISE_PREFIXES
            .iter()
            .any(|prefix| message.starts_with(prefix))
    {
        return None;
    }
    Some(step(sequence, "Note", &message, is_error_line, created_at))
}

/// `CodeTaskSteps.fromToolLine`.
fn step_from_tool_line(
    tool: &str,
    narration: &str,
    sequence: i64,
    created_at: Option<&str>,
    is_error_line: bool,
) -> Value {
    let of = |kind: &str, subject: &str| step(sequence, kind, subject, is_error_line, created_at);
    match tool {
        "read_file" => {
            if let Some(rest) = narration.strip_prefix("read ") {
                return of("Read", rest);
            }
        }
        "write_file" => {
            if let Some(rest) = narration.strip_prefix("wrote ") {
                return of("Edited", &before_last_parenthesis(rest));
            }
        }
        "edit_file" => {
            if let Some(rest) = narration.strip_prefix("edited ") {
                return of("Edited", &before_last_parenthesis(rest));
            }
        }
        "find_files" => {
            if let Some(rest) = narration.strip_prefix("searched file names for ") {
                return of("Searched", &unquote(rest));
            }
        }
        "git" => {
            if narration.starts_with("ran git ") {
                let ending = GIT_FAILURE_ENDINGS
                    .iter()
                    .find(|ending| narration.ends_with(*ending));
                let end = narration.len() - ending.map(|ending| ending.len()).unwrap_or(0);
                let subject = narration.get(4..end.max(4)).unwrap_or("");
                return step(
                    sequence,
                    "Ran",
                    subject,
                    is_error_line || ending.is_some(),
                    created_at,
                );
            }
        }
        "list_directory" => {
            if let Some(rest) = narration.strip_prefix("listed ") {
                return of("Listed", rest);
            }
        }
        "search_files" => {
            if let Some(rest) = narration.strip_prefix("searched files for ") {
                return of("Searched", &unquote(rest));
            }
        }
        "run_command" => {
            if let Some(rest) = narration.strip_prefix("ran ") {
                return of("Ran", &before_last_parenthesis(rest));
            }
        }
        _ => {}
    }
    // The words of a tool that failed name it first: "read_file src/a.ts failed: no such file",
    // and "Tool read_file failed" from an earlier Runner. A plan or a question can hold " failed"
    // for what it is about.
    let has_failed = narration
        .strip_prefix("Tool ")
        .unwrap_or(narration)
        .strip_prefix(tool)
        .is_some_and(|said| said.contains(" failed"));
    step(
        sequence,
        "Note",
        narration,
        is_error_line || narration.starts_with("refused") || has_failed,
        created_at,
    )
}

/// `CodeTaskSteps.fromEvents`: the steps a turn's events show, a note repeating the tool
/// line before it left out.
pub(crate) fn steps_from_events(events: &[Event]) -> Vec<Value> {
    let mut steps = Vec::new();
    let mut last_tool_narration: Option<String> = None;
    for event in events {
        let Some(step) = step_from_event(event) else {
            continue;
        };
        let narration = strip_log_prefix(event_message(event));
        if event
            .tool_name
            .as_deref()
            .is_some_and(|tool| !tool.is_empty())
        {
            last_tool_narration = Some(narration);
        } else if step.get("kind").and_then(Value::as_str) == Some("Note")
            && last_tool_narration.as_deref() == Some(narration.as_str())
        {
            continue;
        }
        steps.push(step);
    }
    steps
}

/// `CodeTaskPresenter.getRetry`.
pub(crate) fn retry_json(turn: &Turn) -> Option<Value> {
    let reason = turn.retry_reason.as_deref();
    CodeTaskRetry::describe(&CodeTaskRetryFacts {
        retries_done: turn.auto_retry_count,
        next_attempt_at: turn.next_attempt_at,
        is_queued: turn.status.as_deref() == Some("Queued"),
        reason,
        kind: TransientAIFailure::classify(reason),
    })
    .and_then(|retry| serde_json::to_value(retry).ok())
}

/// `FixProductionStatusHelper.fromDatabaseValue`.
fn production_status(value: Option<&str>) -> Option<&'static str> {
    [
        "AwaitingDeploy",
        "Watching",
        "Verified",
        "Regressed",
        "Unverifiable",
    ]
    .into_iter()
    .find(|status| value == Some(*status))
}

/// The checks a fix is watched in production with (`FixProductionCheck`).
pub(crate) const PRODUCTION_CHECKS: [&str; 12] = [
    "Exception",
    "Performance",
    "Recurrence",
    "Telemetry",
    "TelemetryLeak",
    "StoreConfiguration",
    "Profile",
    "LogPattern",
    "MetricHealth",
    "RumUx",
    "CostOptimization",
    "LlmQuality",
];

/// `FixProductionCheckHelper.fromDatabaseValue`: an exception check for a row made before
/// checks were kept.
fn production_check(value: Option<&str>) -> Option<&'static str> {
    match value.filter(|value| !value.is_empty()) {
        None => Some("Exception"),
        Some(value) => PRODUCTION_CHECKS.into_iter().find(|check| *check == value),
    }
}

/// `FixProductionReportUtil.fromPullRequest`: how a merged fix does in production.
pub(crate) fn production_report(pull_request: &PullRequest) -> Option<Value> {
    let status = production_status(pull_request.production_status.as_deref())?;
    let check = production_check(pull_request.production_check.as_deref())?;
    let mut report = Map::new();
    report.insert("status".to_string(), json!(status));
    report.insert("check".to_string(), json!(check));
    if let Some(summary) = pull_request
        .production_summary
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        report.insert("summary".to_string(), json!(summary));
    }
    if let Some(at) = pull_request.production_status_at {
        report.insert("statusAt".to_string(), json!(to_iso_string(at)));
    }
    if let Some(at) = pull_request.deployed_at {
        report.insert("deployedAt".to_string(), json!(to_iso_string(at)));
    }
    if let Some(version) = pull_request
        .deployed_version
        .as_deref()
        .filter(|v| !v.is_empty())
    {
        report.insert("deployedVersion".to_string(), json!(version));
    }
    if let Some(sha) = pull_request
        .deployed_commit_sha
        .as_deref()
        .filter(|v| !v.is_empty())
    {
        report.insert("deployedCommitSha".to_string(), json!(sha));
    }
    if status == "Regressed" {
        report.insert(
            "pullRequestId".to_string(),
            json!(pull_request.id.to_string()),
        );
        if pull_request
            .merge_commit_sha
            .as_deref()
            .is_some_and(|sha| !sha.is_empty())
            && pull_request.code_repository_id.is_some()
        {
            report.insert("canRevert".to_string(), json!(true));
        }
        let baseline = pull_request.production_baseline.as_ref();
        let revert = baseline.and_then(|baseline| baseline.get("revert"));
        for (key, value) in [
            (
                "revertPullRequestUrl",
                revert.and_then(|revert| revert.get("pullRequestUrl")),
            ),
            (
                "revertAiRunId",
                revert.and_then(|revert| revert.get("aiRunId")),
            ),
            (
                "round2AiRunId",
                baseline
                    .and_then(|baseline| baseline.get("round2FollowUp"))
                    .and_then(|follow_up| follow_up.get("aiRunId")),
            ),
        ] {
            if let Some(value) = value.filter(|value| is_truthy(value)) {
                report.insert(key.to_string(), value.clone());
            }
        }
    }
    Some(Value::Object(report))
}

/// `CodeTaskPresenter.toPullRequest`.
pub(crate) fn pull_request_json(pull_request: &PullRequest) -> Value {
    let mut json = Map::new();
    json.insert(
        "state".to_string(),
        json!(pull_request
            .state
            .as_deref()
            .filter(|state| !state.is_empty())
            .unwrap_or("open")),
    );
    if let Some(number) = pull_request.number.filter(|number| *number != 0) {
        json.insert("number".to_string(), json!(number));
    }
    if let Some(url) = pull_request.url.as_deref().filter(|url| !url.is_empty()) {
        json.insert("url".to_string(), json!(url));
    }
    if let Some(title) = pull_request
        .title
        .as_deref()
        .filter(|title| !title.is_empty())
    {
        json.insert("title".to_string(), json!(title));
    }
    if let Some(branch) = pull_request
        .head_ref_name
        .as_deref()
        .filter(|branch| !branch.is_empty())
    {
        json.insert("branch".to_string(), json!(branch));
    }
    if let Some(production) = production_report(pull_request) {
        json.insert("production".to_string(), production);
    }
    Value::Object(json)
}

/// The pull request a task shows: its newest open one, else its newest (`getTurnFacts`).
pub(crate) fn shown_pull_request(pull_requests: &[PullRequest]) -> Option<&PullRequest> {
    pull_requests
        .iter()
        .find(|pull_request| pull_request.is_open())
        .or_else(|| pull_requests.first())
}

/// `CodeTaskChangeStats.fromOutcomes`.
pub(crate) fn change_stats<'a>(
    outcomes: impl Iterator<Item = Option<&'a Value>>,
) -> Option<ChangeStats> {
    let mut paths = std::collections::HashSet::new();
    let mut additions = 0i64;
    let mut deletions = 0i64;
    for outcome in outcomes.flatten() {
        let Some(files) = outcome.get("filesChanged").and_then(Value::as_array) else {
            continue;
        };
        for file in files {
            let Some(path) = file.get("path").and_then(Value::as_str) else {
                continue;
            };
            paths.insert(path.to_string());
            additions += count_of(file.get("additions"));
            deletions += count_of(file.get("deletions"));
        }
    }
    (!paths.is_empty()).then(|| ChangeStats {
        files: i64::try_from(paths.len()).unwrap_or(i64::MAX),
        additions,
        deletions,
    })
}

/// `CodeTaskChangeStats.toCount`.
fn count_of(value: Option<&Value>) -> i64 {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite() && *number > 0.0)
        .map(|number| number.floor() as i64)
        .unwrap_or(0)
}

/// A task's change stats as JSON.
pub(crate) fn change_stats_json(stats: &ChangeStats) -> Value {
    json!({
        "files": stats.files,
        "additions": stats.additions,
        "deletions": stats.deletions,
    })
}

/// The records a task's origin is about, as the reader may read them
/// (`CodeTaskOriginSubjects`).
#[derive(Debug, Default)]
pub(crate) struct Subjects {
    exceptions: HashMap<Uuid, PgRow>,
    incidents: HashMap<Uuid, PgRow>,
    alerts: HashMap<Uuid, PgRow>,
    insights: HashMap<Uuid, PgRow>,
    security_cases: HashMap<Uuid, PgRow>,
}

impl Subjects {
    /// The insight `id` names, as it was read: its title and type.
    pub(crate) fn insight(&self, id: Uuid) -> Option<&PgRow> {
        self.insights.get(&id)
    }
}

/// `isFixOfSecurityCase`.
fn is_fix_of_security_case(turn: &Turn) -> bool {
    turn.triggered_by_security_case_id.is_some()
        && (!CodeFixTaskType::is_code_request(turn.code_fix_task_type.as_deref())
            || turn.user_id.is_none())
}

/// `isAboutInsight`.
pub(crate) fn is_about_insight(turn: &Turn) -> bool {
    CodeFixTaskType::is_code_request(turn.code_fix_task_type.as_deref())
        && turn.triggered_by_ai_insight_id.is_some()
}

/// `isStartedByOneUptime`.
pub(crate) fn is_started_by_oneuptime(turn: &Turn) -> bool {
    is_about_insight(turn) && turn.user_id.is_none()
}

/// `CodeTaskOrigin.loadSubjects`: the records the runs are about, each read as the reader
/// may read it - one they may not read is no subject.
pub(crate) async fn load_subjects(
    db: &PgService,
    project_id: Uuid,
    runs: &[&Turn],
    props: &InteractionProps,
) -> Subjects {
    let mut exception_ids = Vec::new();
    let mut incident_ids = Vec::new();
    let mut alert_ids = Vec::new();
    let mut insight_ids = Vec::new();
    let mut security_case_ids = Vec::new();
    for run in runs {
        if is_about_insight(run) {
            insight_ids.extend(run.triggered_by_ai_insight_id);
        }
        if is_fix_of_security_case(run) {
            security_case_ids.extend(run.triggered_by_security_case_id);
        }
        exception_ids.extend(run.triggered_by_telemetry_exception_id);
        incident_ids.extend(run.triggered_by_incident_id);
        alert_ids.extend(run.triggered_by_alert_id);
    }
    Subjects {
        exceptions: read_subjects(
            db,
            "TelemetryException",
            project_id,
            &exception_ids,
            &["_id", "message", "exceptionType"],
            props,
        )
        .await,
        incidents: read_subjects(
            db,
            "Incident",
            project_id,
            &incident_ids,
            &["_id", "title", "incidentNumber", "incidentNumberWithPrefix"],
            props,
        )
        .await,
        alerts: read_subjects(
            db,
            "Alert",
            project_id,
            &alert_ids,
            &["_id", "title", "alertNumber", "alertNumberWithPrefix"],
            props,
        )
        .await,
        insights: read_subjects(
            db,
            "AIInsight",
            project_id,
            &insight_ids,
            &["_id", "title", "insightType"],
            props,
        )
        .await,
        security_cases: read_subjects(
            db,
            "SecurityCase",
            project_id,
            &security_case_ids,
            &["_id", "title", "caseNumber", "caseNumberWithPrefix"],
            props,
        )
        .await,
    }
}

/// The rows of `table_name` that `ids` names and the reader may read, by id; none when the
/// read is refused (`readable`).
async fn read_subjects(
    db: &PgService,
    table_name: &str,
    project_id: Uuid,
    ids: &[Uuid],
    columns: &[&str],
    props: &InteractionProps,
) -> HashMap<Uuid, PgRow> {
    let mut read = HashMap::new();
    let mut ids = ids.to_vec();
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        return read;
    }
    let Ok(table) = table(table_name) else {
        return read;
    };
    let mut query = Map::new();
    query.insert("_id".to_string(), ids_query(&ids));
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    let found = db
        .find_by(
            table,
            query,
            Some(&select_of(columns)),
            None,
            0,
            u32::try_from(ids.len()).unwrap_or(LIMIT_MAX),
            props,
            false,
        )
        .await;
    if let Ok(found) = found {
        for row in found.rows {
            if let Some(id) = uuid_at(&row, "_id") {
                read.insert(id, row);
            }
        }
    }
    read
}

/// `CodeTaskOrigin.shorten`: on one line, held to `LABEL_LENGTH`.
fn shorten(text: &str) -> String {
    let one_line = text
        .split(is_js_space)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if utf16_len(&one_line) > LABEL_LENGTH {
        format!(
            "{}…",
            utf16_prefix(&one_line, LABEL_LENGTH - 1).trim_end_matches(is_js_space)
        )
    } else {
        one_line
    }
}

/// A number a row holds in `key`, as text.
fn number_at(row: &PgRow, key: &str) -> Option<String> {
    match row.get(key)? {
        Value::Number(number) => Some(number.to_string()),
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

/// `CodeTaskOrigin.numbered`: "INC-12: title".
fn numbered(row: &PgRow, with_prefix: &str, plain: &str) -> String {
    let handle = text_at(row, with_prefix)
        .or_else(|| number_at(row, plain).map(|number| format!("#{number}")))
        .unwrap_or_default();
    let title = text_at(row, "title").unwrap_or_default();
    match (handle.is_empty(), title.is_empty()) {
        (true, _) => title,
        (false, true) => handle,
        (false, false) => format!("{handle}: {title}"),
    }
}

/// `CodeTaskOrigin.describeException`: "TypeError: message", its secrets hidden.
fn describe_exception(row: &PgRow) -> String {
    let message = ToolResultSerializer::redact(&normalize_exception_text(
        &text_at(row, "message").unwrap_or_default(),
    ))
    .text;
    let exception_type = text_at(row, "exceptionType").unwrap_or_default();
    match (exception_type.is_empty(), message.is_empty()) {
        (false, false) => format!("{exception_type}: {message}"),
        (false, true) => exception_type,
        _ => message,
    }
}

/// An origin (`CodeTaskOriginJSON`).
fn origin(kind: &str, label: String, record_id: Option<String>) -> Map<String, Value> {
    let mut json = Map::new();
    json.insert("type".to_string(), json!(kind));
    json.insert("label".to_string(), json!(label));
    if let Some(record_id) = record_id {
        json.insert("recordId".to_string(), json!(record_id));
    }
    json
}

/// The text `value` holds in `key`, up to `max` characters (`readFixText`).
fn fix_text(value: &Value, key: &str, max: usize) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(|text| utf16_prefix(text, max).to_string())
        .unwrap_or_default()
}

/// Whether `value` is a JSON object.
fn is_object(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| value.is_object())
}

/// Whether `text` is a UUID (`ObjectID.isValidUUID`).
fn is_uuid(text: &str) -> bool {
    Uuid::parse_str(text).is_ok() && text.len() == 36
}

/// `CodeTaskOrigin.describe`: where a task came from, as its first turn says.
pub(crate) fn describe_origin(
    run: &Turn,
    subjects: &Subjects,
    task_context: Option<&Value>,
    requester_name: Option<&str>,
) -> Value {
    Value::Object(describe_origin_map(
        run,
        subjects,
        task_context,
        requester_name,
    ))
}

fn describe_origin_map(
    run: &Turn,
    subjects: &Subjects,
    task_context: Option<&Value>,
    requester_name: Option<&str>,
) -> Map<String, Value> {
    let task_type = run.code_fix_task_type.as_deref();
    if is_started_by_oneuptime(run) {
        if let Some(insight_id) = run.triggered_by_ai_insight_id {
            let insight = subjects.insights.get(&insight_id);
            let mut json = origin(
                "Insight",
                insight
                    .map(|row| shorten(&text_at(row, "title").unwrap_or_default()))
                    .unwrap_or_default(),
                Some(insight_id.to_string()),
            );
            if let Some(kind) = insight.and_then(|row| text_at(row, "insightType")) {
                json.insert("insightType".to_string(), json!(kind));
            }
            return json;
        }
    }
    if CodeFixTaskType::is_code_request(task_type) {
        if is_fix_of_security_case(run) {
            return describe_security_case(run, subjects);
        }
        return origin("Request", requester_name.unwrap_or("").to_string(), None);
    }
    if let Some(github) = read_github_context(task_context) {
        let (is_pull_request, number) = github;
        let organization = task_context
            .and_then(|context| context.get("github"))
            .and_then(|github| github.get("organizationName"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let repository = task_context
            .and_then(|context| context.get("github"))
            .and_then(|github| github.get("repositoryName"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let mut json = origin(
            if is_pull_request {
                "GitHubPullRequest"
            } else {
                "GitHubIssue"
            },
            format!("#{number}"),
            None,
        );
        json.insert(
            "url".to_string(),
            json!(format!(
                "https://github.com/{}/{}/{}/{number}",
                encode_uri_component(organization),
                encode_uri_component(repository),
                if is_pull_request { "pull" } else { "issues" }
            )),
        );
        return json;
    }
    if let Some(pull_request) = read_code_host_pull_request(task_context) {
        let is_gitlab = pull_request.get("provider").and_then(Value::as_str) == Some("GitLab");
        let number = pull_request
            .get("pullRequestNumber")
            .map(Value::to_string)
            .unwrap_or_default();
        let mut json = origin(
            if is_gitlab {
                "GitLabMergeRequest"
            } else {
                "CodeHostPullRequest"
            },
            format!("{}{number}", if is_gitlab { "!" } else { "#" }),
            None,
        );
        if let Some(url) = pull_request
            .get("pullRequestUrl")
            .and_then(Value::as_str)
            .filter(|url| !url.is_empty())
        {
            json.insert("url".to_string(), json!(url));
        }
        return json;
    }
    if is_fix_of_security_case(run) {
        return describe_security_case(run, subjects);
    }
    if let Some(id) = run.triggered_by_telemetry_exception_id {
        return origin(
            "Exception",
            subjects
                .exceptions
                .get(&id)
                .map(|row| shorten(&describe_exception(row)))
                .unwrap_or_default(),
            Some(id.to_string()),
        );
    }
    if let Some(id) = run.triggered_by_incident_id {
        return origin(
            "Incident",
            subjects
                .incidents
                .get(&id)
                .map(|row| shorten(&numbered(row, "incidentNumberWithPrefix", "incidentNumber")))
                .unwrap_or_default(),
            Some(id.to_string()),
        );
    }
    if let Some(id) = run.triggered_by_alert_id {
        return origin(
            "Alert",
            subjects
                .alerts
                .get(&id)
                .map(|row| shorten(&numbered(row, "alertNumberWithPrefix", "alertNumber")))
                .unwrap_or_default(),
            Some(id.to_string()),
        );
    }
    let context = task_context.unwrap_or(&Value::Null);
    if let Some(fix) = read_infrastructure_fix(context.get("infrastructureFix")) {
        let cause = fix_text(fix, "cause", 300);
        let title = fix_text(fix, "title", 300);
        let title = if title.is_empty() {
            "Fix the cause of Data Security issues".to_string()
        } else {
            title
        };
        return origin(
            "DataSecurityIssueGroup",
            shorten(if cause.is_empty() { &title } else { &cause }),
            Some(fix_text(fix, "groupId", 100)),
        );
    }
    if let Some(fix) = read_telemetry_leak_fix(context.get("telemetryLeakFix")) {
        let first_issue = |key: &str| {
            fix.get(key)
                .and_then(Value::as_array)
                .and_then(|items| items.first())
                .and_then(|item| item.get("issueId"))
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_string)
        };
        let first_issue_id = first_issue("issues")
            .or_else(|| first_issue("leaks"))
            .unwrap_or_default();
        let service_name = fix_text(fix, "serviceName", 300);
        let title = fix_text(fix, "title", 300);
        let title = if title.is_empty() {
            "Stop writing sensitive data to telemetry".to_string()
        } else {
            title
        };
        return origin(
            "DataSecurityTelemetryLeaks",
            shorten(if service_name.is_empty() {
                &title
            } else {
                &service_name
            }),
            is_uuid(&first_issue_id).then_some(first_issue_id),
        );
    }
    if let Some(fix) = read_cost_optimization_fix(context.get("costOptimizationFix")) {
        let service_id = fix_text(fix, "serviceId", 100);
        let service_name = fix_text(fix, "serviceName", 300);
        let resource_name = js_trim(&fix_text(fix, "resourceName", 300)).to_string();
        let title = fix_text(fix, "title", 300);
        if !service_id.is_empty() && is_uuid(&service_id) {
            let label = [&service_name, &resource_name, &title]
                .into_iter()
                .find(|text| !text.is_empty())
                .cloned()
                .unwrap_or_default();
            return origin("Service", shorten(&label), Some(service_id));
        }
        let label = [&title, &resource_name]
            .into_iter()
            .find(|text| !text.is_empty())
            .cloned()
            .unwrap_or_default();
        return origin("Unknown", shorten(&label), None);
    }
    if let Some(fix) = read_llm_quality_fix(context.get("llmQualityFix")) {
        let service_id = js_trim(&fix_text(fix, "serviceId", 100)).to_string();
        let service_name = fix_text(fix, "serviceName", 300);
        let model = fix_text(fix, "model", 300);
        let title = fix_text(fix, "title", 300);
        if !service_id.is_empty() && is_uuid(&service_id) {
            let label = [&service_name, &model, &title]
                .into_iter()
                .find(|text| !text.is_empty())
                .cloned()
                .unwrap_or_default();
            return origin("Service", shorten(&label), Some(service_id));
        }
        let label = [&title, &service_name, &model]
            .into_iter()
            .find(|text| !text.is_empty())
            .cloned()
            .unwrap_or_else(|| "AI quality fix".to_string());
        return origin("Unknown", shorten(&label), None);
    }
    if let Some(trace_id) = context
        .get("traceId")
        .and_then(Value::as_str)
        .filter(|trace| !trace.is_empty())
    {
        let service_name = context
            .get("serviceName")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .unwrap_or(trace_id);
        return origin("Trace", shorten(service_name), Some(trace_id.to_string()));
    }
    if let Some(service_id) = context
        .get("telemetryServiceId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    {
        let service_name = context
            .get("serviceName")
            .and_then(Value::as_str)
            .unwrap_or("");
        return origin(
            "Service",
            shorten(service_name),
            Some(service_id.to_string()),
        );
    }
    if let Some(insight_id) = run.triggered_by_ai_insight_id {
        let mut json = origin("Insight", String::new(), Some(insight_id.to_string()));
        if let Some(kind) = subjects
            .insights
            .get(&insight_id)
            .and_then(|row| text_at(row, "insightType"))
        {
            json.insert("insightType".to_string(), json!(kind));
        }
        return json;
    }
    origin("Unknown", String::new(), None)
}

/// `describeSecurityCase`.
fn describe_security_case(run: &Turn, subjects: &Subjects) -> Map<String, Value> {
    let id = run.triggered_by_security_case_id;
    origin(
        "SecurityCase",
        id.and_then(|id| subjects.security_cases.get(&id))
            .map(|row| shorten(&numbered(row, "caseNumberWithPrefix", "caseNumber")))
            .unwrap_or_default(),
        id.map(|id| id.to_string()),
    )
}

/// `getGitHubTaskContext`: whether the run is about a pull request, and its or the issue's
/// number.
pub(crate) fn read_github_context(task_context: Option<&Value>) -> Option<(bool, String)> {
    let github = task_context?.get("github")?;
    for key in [
        "codeRepositoryId",
        "installationId",
        "organizationName",
        "repositoryName",
        "commandType",
    ] {
        let value = github.get(key)?.as_str()?;
        if js_trim(value).is_empty() {
            return None;
        }
    }
    let issue = github.get("issueNumber").filter(|value| value.is_number());
    let pull_request = github
        .get("pullRequestNumber")
        .filter(|value| value.is_number());
    match (issue, pull_request) {
        (None, Some(number)) => Some((true, number.to_string())),
        (Some(number), None) => Some((false, number.to_string())),
        _ => None,
    }
}

/// `getCodeHostPullRequestTaskContext`: a pull request on a host other than GitHub that
/// reviews pull requests.
fn read_code_host_pull_request(task_context: Option<&Value>) -> Option<&Value> {
    let pull_request = is_object(task_context?.get("codeHostPullRequest"))?;
    let repository = pull_request.get("codeRepositoryId")?.as_str()?;
    if js_trim(repository).is_empty() {
        return None;
    }
    let provider = pull_request.get("provider")?.as_str()?;
    if !matches!(provider, "GitLab" | "Forgejo") {
        return None;
    }
    let number = pull_request.get("pullRequestNumber")?;
    let is_whole = number
        .as_i64()
        .is_some_and(|n| (1..=9_007_199_254_740_991).contains(&n))
        || number
            .as_f64()
            .is_some_and(|n| n.fract() == 0.0 && (1.0..=9_007_199_254_740_991.0).contains(&n));
    is_whole.then_some(pull_request)
}

/// Whether `value` holds non-blank text in `key`.
fn has_text(value: &Value, key: &str) -> bool {
    value
        .get(key)
        .and_then(Value::as_str)
        .is_some_and(|text| !js_trim(text).is_empty())
}

/// `getInfrastructureFixTaskContext`, as far as its origin is read: a group, what to do, and
/// a store.
fn read_infrastructure_fix(value: Option<&Value>) -> Option<&Value> {
    let fix = is_object(value)?;
    let has_store = fix
        .get("stores")
        .and_then(Value::as_array)
        .is_some_and(|stores| {
            stores
                .iter()
                .any(|store| has_text(store, "name") && has_text(store, "issueId"))
        });
    (has_text(fix, "groupId") && has_text(fix, "request") && has_store).then_some(fix)
}

/// `getTelemetryLeakFixTaskContext`, as far as its origin is read.
fn read_telemetry_leak_fix(value: Option<&Value>) -> Option<&Value> {
    let fix = is_object(value)?;
    let has_leak = fix
        .get("leaks")
        .and_then(Value::as_array)
        .is_some_and(|leaks| leaks.iter().any(Value::is_object));
    (has_text(fix, "serviceId") && has_text(fix, "request") && has_leak).then_some(fix)
}

/// `getCostOptimizationFixTaskContext`, as far as its origin is read.
fn read_cost_optimization_fix(value: Option<&Value>) -> Option<&Value> {
    let fix = is_object(value)?;
    let is_target = matches!(
        fix.get("targetKind").and_then(Value::as_str),
        Some("KubernetesWorkload" | "CloudResource")
    );
    (is_target
        && has_text(fix, "resourceName")
        && has_text(fix, "request")
        && is_object(fix.get("sizing")).is_some())
    .then_some(fix)
}

/// `getLlmQualityFixTaskContext`, as far as its origin is read.
pub(crate) fn read_llm_quality_fix(value: Option<&Value>) -> Option<&Value> {
    let fix = is_object(value)?;
    let has_cluster = fix
        .get("clusters")
        .and_then(Value::as_array)
        .is_some_and(|clusters| clusters.iter().any(Value::is_object));
    (fix.get("privacyRedacted") == Some(&Value::Bool(true))
        && has_text(fix, "primaryFailureMode")
        && has_text(fix, "request")
        && has_cluster)
        .then_some(fix)
}

/// JavaScript's `encodeURIComponent`.
fn encode_uri_component(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// A person who asked (`CodeTaskPersonJSON`).
pub(crate) fn person_json(id: Uuid, name: &str) -> Value {
    json!({ "id": id.to_string(), "name": name })
}

/// What a summary is made of (`CodeTaskSummaryFacts`, with what `toSummary` reads beside).
pub(crate) struct SummaryFacts<'a> {
    pub(crate) task: &'a Turn,
    pub(crate) latest: &'a Turn,
    pub(crate) turn_count: i64,
    pub(crate) last_activity_at: DateTime<Utc>,
    pub(crate) pull_request: Option<&'a PullRequest>,
    pub(crate) changes: Option<ChangeStats>,
    pub(crate) last_reply: Option<String>,
    pub(crate) origin: Value,
    pub(crate) requested_by: Option<Value>,
}

/// `getLastActivity`: the latest of the task's creation and `moments`.
pub(crate) fn last_activity(
    task: &Turn,
    moments: impl Iterator<Item = Option<DateTime<Utc>>>,
) -> DateTime<Utc> {
    let mut last = task.created_at.unwrap_or_else(Utc::now);
    for moment in moments.flatten() {
        if moment > last {
            last = moment;
        }
    }
    last
}

/// `CodeTaskPresenter.toSummary`.
pub(crate) fn summary_json(facts: SummaryFacts<'_>) -> Map<String, Value> {
    let task = facts.task;
    let latest = facts.latest;
    let state = turn_state(latest);
    let label = facts
        .origin
        .get("label")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut json = Map::new();
    json.insert("id".to_string(), json!(task.id.to_string()));
    json.insert(
        "title".to_string(),
        json!(task
            .title
            .clone()
            .filter(|title| !title.is_empty())
            .unwrap_or(label)),
    );
    json.insert(
        "recipe".to_string(),
        json!(CodeFixTaskType::from_database_value(task.code_fix_task_type.as_deref()).as_str()),
    );
    json.insert("state".to_string(), json!(state));
    json.insert(
        "isQueued".to_string(),
        json!(latest.status.as_deref() == Some("Queued")),
    );
    json.insert(
        "createdAt".to_string(),
        json!(to_iso_string(task.created_at.unwrap_or_else(Utc::now))),
    );
    json.insert(
        "lastActivityAt".to_string(),
        json!(to_iso_string(facts.last_activity_at)),
    );
    json.insert("origin".to_string(), facts.origin);
    json.insert("turnCount".to_string(), json!(facts.turn_count));
    if let Some(number) = task.task_number.filter(|number| *number != 0) {
        json.insert("taskNumber".to_string(), json!(number));
    }
    if latest.code_task_id.is_some() {
        if let Some(recipe) = latest
            .code_fix_task_type
            .as_deref()
            .filter(|recipe| !recipe.is_empty())
        {
            json.insert(
                "latestRecipe".to_string(),
                json!(CodeFixTaskType::from_database_value(Some(recipe)).as_str()),
            );
        }
    }
    if let Some(requested_by) = facts.requested_by {
        json.insert("requestedBy".to_string(), requested_by);
    }
    if let Some(pull_request) = facts.pull_request {
        json.insert("pullRequest".to_string(), pull_request_json(pull_request));
    }
    if let Some(repository) = task.code_repository_id {
        json.insert(
            "codeRepositoryId".to_string(),
            json!(repository.to_string()),
        );
    }
    if let Some(changes) = facts.changes {
        json.insert("changes".to_string(), change_stats_json(&changes));
    }
    if let Some(retry) = retry_json(latest) {
        json.insert("retry".to_string(), retry);
    }
    if let Some(error) = latest
        .error_message
        .as_deref()
        .filter(|error| !error.is_empty())
    {
        if state == "Failed" || state == "Stopped" {
            json.insert("errorMessage".to_string(), json!(error));
        }
    }
    if let Some(at) = latest.started_at {
        json.insert("startedAt".to_string(), json!(to_iso_string(at)));
    }
    if let Some(at) = latest.completed_at {
        json.insert("completedAt".to_string(), json!(to_iso_string(at)));
    }
    let reply = facts.last_reply.unwrap_or_default();
    let reply = js_trim(&reply);
    if !reply.is_empty() {
        json.insert(
            "latestReply".to_string(),
            json!(cut(reply, MAX_SUMMARY_REPLY_LENGTH)),
        );
    }
    json
}

/// What a turn is shown with (`toTurn`'s data).
pub(crate) struct TurnFacts<'a> {
    pub(crate) turn: &'a Turn,
    pub(crate) is_first: bool,
    pub(crate) origin: Option<&'a Value>,
    pub(crate) people: &'a HashMap<Uuid, String>,
    pub(crate) pull_requests: Vec<&'a PullRequest>,
    pub(crate) events: &'a [Event],
    pub(crate) can_see_changes: bool,
}

/// `CodeTaskPresenter.toTurn`.
pub(crate) fn turn_json(facts: TurnFacts<'_>) -> Value {
    let turn = facts.turn;
    let recipe = CodeFixTaskType::from_database_value(turn.code_fix_task_type.as_deref());
    let mut json = Map::new();
    json.insert("runId".to_string(), json!(turn.id.to_string()));
    json.insert("recipe".to_string(), json!(recipe.as_str()));
    json.insert(
        "status".to_string(),
        json!(turn
            .status
            .as_deref()
            .filter(|status| !status.is_empty())
            .unwrap_or("Queued")),
    );
    json.insert("state".to_string(), json!(turn_state(turn)));
    json.insert(
        "createdAt".to_string(),
        json!(to_iso_string(turn.created_at.unwrap_or_else(Utc::now))),
    );
    json.insert(
        "steps".to_string(),
        Value::Array(steps_from_events(facts.events)),
    );
    json.insert(
        "pullRequests".to_string(),
        Value::Array(
            facts
                .pull_requests
                .iter()
                .map(|pr| pull_request_json(pr))
                .collect(),
        ),
    );
    json.insert(
        "needsInput".to_string(),
        json!(turn.needs_user_input == Some(true) && turn.status.as_deref() == Some("Completed")),
    );
    if let Some(at) = turn.started_at {
        json.insert("startedAt".to_string(), json!(to_iso_string(at)));
    }
    if let Some(at) = turn.completed_at {
        json.insert("completedAt".to_string(), json!(to_iso_string(at)));
    }
    if let Some(user) = turn.user_id {
        if let Some(name) = facts.people.get(&user) {
            json.insert("requestedBy".to_string(), person_json(user, name));
        }
    }
    let request = CodeFixTaskType::is_code_request(Some(recipe.as_str()))
        .then(|| read_request(turn.task_context.as_ref()))
        .flatten();
    match request {
        Some(request) => {
            let mut asked = Map::new();
            asked.insert("message".to_string(), json!(request.message));
            asked.insert(
                "context".to_string(),
                Value::Array(request.context.iter().map(context_item_json).collect()),
            );
            if facts.is_first {
                if let Some(branch) = request.base_branch {
                    asked.insert("baseBranch".to_string(), json!(branch));
                }
            }
            json.insert("request".to_string(), Value::Object(asked));
            if facts.is_first {
                if let Some(origin) = facts
                    .origin
                    .filter(|origin| origin.get("type").and_then(Value::as_str) != Some("Request"))
                {
                    json.insert("origin".to_string(), origin.clone());
                }
            }
        }
        None => {
            if facts.is_first {
                if let Some(origin) = facts.origin {
                    json.insert("origin".to_string(), origin.clone());
                }
            }
        }
    }
    if let Some(outcome) = turn
        .task_outcome
        .as_ref()
        .filter(|outcome| is_truthy(outcome))
    {
        json.insert("outcome".to_string(), outcome.clone());
    }
    if facts.can_see_changes {
        if let Some(changes) = turn
            .code_changes
            .as_ref()
            .filter(|changes| is_truthy(changes))
        {
            json.insert("changes".to_string(), changes.clone());
        }
    }
    if let Some(error) = turn
        .error_message
        .as_deref()
        .filter(|error| !error.is_empty())
    {
        json.insert("errorMessage".to_string(), json!(error));
    }
    if let Some(retry) = retry_json(turn) {
        json.insert("retry".to_string(), retry);
    }
    Value::Object(json)
}

/// `getWorkMilliseconds`: how long the turns worked, added up.
pub(crate) fn work_milliseconds(turns: &[Turn]) -> i64 {
    turns
        .iter()
        .filter_map(|turn| Some((turn.started_at?, turn.completed_at?)))
        .map(|(started, completed)| (completed - started).num_milliseconds())
        .filter(|took| *took > 0)
        .sum()
}

/// `CodeTaskPresenter.keepReviewsForReader`: the production reviews `turns` hold, each held to
/// the incidents the reader may read now and to whether they may read Data Security, in place
/// (`ProductionReviewReadFilter`) - every incident they list asked of the incidents as the
/// reader, in one read. A review's sentence is written in its host's words, read from
/// `task_context` - the task's, for its turns - or each turn's own. Turns that hold no review are
/// not read for.
pub(crate) async fn keep_reviews_for_reader(
    db: &PgService,
    project_id: Uuid,
    turns: &mut [&mut Turn],
    task_context: Option<&Value>,
    props: &InteractionProps,
) {
    let reviewing: Vec<usize> = turns
        .iter()
        .enumerate()
        .filter(|(_, turn)| review_of(turn).is_some())
        .map(|(index, _)| index)
        .collect();
    if reviewing.is_empty() {
        return;
    }
    let (readable, can_read_data_security) = {
        let reports: Vec<Option<&Value>> = reviewing
            .iter()
            .map(|index| review_of(turns[*index]))
            .collect();
        (
            read_readable_incident_ids(db, project_id, &reports, props).await,
            can_read_data_security(db, project_id, &reports, props).await,
        )
    };
    for index in reviewing {
        let turn = &mut *turns[index];
        let term = read_filter::term(task_context.or(turn.task_context.as_ref()));
        if let Some(outcome) = turn.task_outcome.as_mut() {
            read_filter::keep_outcome(outcome, &readable, term, can_read_data_security);
        }
    }
}

/// `ProductionReviewReadFilter.readReadableIncidentIds`: of the incidents `reports` list, the
/// ones the reader may read now, by id in lower case - read as the reader, every incident in one
/// read, so whatever narrows their reads narrows this too, and an incident that is gone is read
/// by no one. Every one for root. None when the incidents could not be read: what is not known
/// to be theirs to read is left out.
async fn read_readable_incident_ids(
    db: &PgService,
    project_id: Uuid,
    reports: &[Option<&Value>],
    props: &InteractionProps,
) -> HashSet<String> {
    let mut ids: Vec<Uuid> = Vec::new();
    for report in reports {
        for id in read_filter::incident_ids(*report) {
            if let Ok(id) = Uuid::parse_str(&id) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
    }
    if ids.is_empty() {
        return HashSet::new();
    }
    if props.is_root || props.is_master_admin {
        return ids.iter().map(Uuid::to_string).collect();
    }
    read_subjects(db, "Incident", project_id, &ids, &["_id"], props)
        .await
        .into_keys()
        .map(|id| id.to_string())
        .collect()
}

/// `ProductionReviewReadFilter.canReadDataSecurity`: whether the reader may read Data Security's
/// findings - what production knows of a review's Sensitive data points - read as the reader in
/// one read. Root may; a review that knows nothing of production asks nothing; what cannot be
/// read is not known to be theirs.
async fn can_read_data_security(
    db: &PgService,
    project_id: Uuid,
    reports: &[Option<&Value>],
    props: &InteractionProps,
) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    let knows_production = reports.iter().any(|report| {
        report
            .and_then(|report| report.get("sensitiveData"))
            .and_then(|section| section.get("points"))
            .and_then(Value::as_array)
            .is_some_and(|points| points.iter().any(|point| point.get("production").is_some()))
    });
    if !knows_production {
        return false;
    }
    let Ok(table) = table("DataStoreFinding") else {
        return false;
    };
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    db.find_by(
        table,
        query,
        Some(&select_of(&["_id"])),
        None,
        0,
        1,
        props,
        false,
    )
    .await
    .is_ok()
}

/// The review a turn ended with (`taskOutcome.productionReview`), when it holds one.
fn review_of(turn: &Turn) -> Option<&Value> {
    turn.task_outcome
        .as_ref()
        .and_then(|outcome| outcome.get("productionReview"))
        .filter(|report| is_truthy(report))
}

#[cfg(test)]
#[path = "present_tests.rs"]
mod present_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn event(sequence: i64, tool: Option<&str>, message: &str) -> Event {
        Event {
            ai_run_id: Uuid::nil(),
            sequence,
            event_type: "ProgressLog".to_string(),
            tool_name: tool.map(str::to_string),
            result_summary: Some(json!({ "message": message })),
            created_at: None,
        }
    }

    #[test]
    fn tool_lines_become_steps_and_their_echo_is_left_out() {
        let steps = steps_from_events(&[
            event(1, None, "[agent] [run] Starting tool loop"),
            event(2, Some("read_file"), "[agent] read src/app.ts"),
            event(3, None, "[agent] read src/app.ts"),
            event(4, Some("git"), "ran git push origin fix (failed)"),
            event(5, Some("write_file"), "wrote src/app.ts (12 lines)"),
            event(6, Some("search_files"), "searched files for \"TODO\""),
            event(7, None, "Fixed the null check"),
        ]);
        let kinds: Vec<_> = steps
            .iter()
            .map(|step| {
                (
                    step["kind"].as_str().unwrap_or(""),
                    step["subject"].as_str().unwrap_or(""),
                )
            })
            .collect();
        assert_eq!(
            kinds,
            vec![
                ("Read", "src/app.ts"),
                ("Ran", "git push origin fix"),
                ("Edited", "src/app.ts"),
                ("Searched", "TODO"),
                ("Note", "Fixed the null check"),
            ]
        );
        assert_eq!(steps[1]["isError"], json!(true));
    }

    #[test]
    fn long_labels_are_shortened_on_one_line() {
        let text = format!("TypeError:\n  {}", "x".repeat(200));
        let short = shorten(&text);
        assert_eq!(utf16_len(&short), LABEL_LENGTH);
        assert!(short.ends_with('…'));
        assert!(!short.contains('\n'));
    }

    #[test]
    fn branch_names_git_refuses_are_refused() {
        assert!(is_valid_branch_name("feature/login"));
        assert!(!is_valid_branch_name("feature..x"));
        assert!(!is_valid_branch_name("a b"));
        assert!(!is_valid_branch_name("x.lock"));
        assert!(!is_valid_branch_name("@"));
    }

    #[test]
    fn states_follow_the_latest_turn() {
        assert_eq!(state_of(Some("Completed"), Some(true)), "WaitingForYou");
        assert_eq!(state_of(Some("NoFixFound"), None), "Done");
        assert_eq!(state_of(Some("Stale"), None), "Failed");
        assert_eq!(state_of(Some("Cancelled"), None), "Stopped");
        assert_eq!(state_of(None, None), "Working");
    }

    #[test]
    fn a_regressed_fix_can_be_reverted() {
        let pull_request = PullRequest {
            id: Uuid::nil(),
            code_repository_id: Some(Uuid::nil()),
            production_status: Some("Regressed".to_string()),
            merge_commit_sha: Some("abc".to_string()),
            production_baseline: Some(json!({ "revert": { "aiRunId": "r1" } })),
            ..PullRequest::default()
        };
        let json = pull_request_json(&pull_request);
        assert_eq!(json["state"], json!("open"));
        assert_eq!(json["production"]["check"], json!("Exception"));
        assert_eq!(json["production"]["canRevert"], json!(true));
        assert_eq!(json["production"]["revertAiRunId"], json!("r1"));
    }
}
