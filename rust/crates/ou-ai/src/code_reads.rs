//! The project's connected code, read for OneUptime AI and MCP (Node's `CodeTools.ts`,
//! `#15686`, `#15634`):
//! - `list_code_repositories`: lists the repositories whose code can be read, and names those
//!   whose code cannot;
//! - `find_code_for_exception`: finds the repository an exception's code is in and the files and
//!   lines its stack trace names;
//! - `search_code`: finds file paths by a part of their name, shortest first;
//! - `read_code_file`: reads a file's lines, numbered, bounded, and redacted.
//!
//! Every read goes through [`code_tool_repositories`] and `PgService` under the caller's
//! `InteractionProps`: only repositories the caller may read whose files OneUptime reads now are
//! opened, and every line goes through the same secret/PII redaction as telemetry.

use std::fmt;
use std::sync::{Arc, OnceLock};

use ou_code_host::allowance::{is_code_repository_allowed, CodeRepositoryAllowance};
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService};
use ou_telemetry::source_maps::{max_bytes_per_resolve, ResolvedStackFrame};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::agentic::{ReadDetails, ToolExecutionOutcome};
use crate::ask_ai::records_seen::{LineRange, LinesShown, RecordSeen};
use crate::change_code::{code_tool_repositories, CodeToolRepositories, CodeToolRepository};
use crate::code_changes::lines::{
    code_line_prefix_length, code_lines_with_numbers, describe_line_ranges, english_list, joined,
    lines_shown, split_code_file_lines,
};
use crate::code_changes::seen::{normalize_branch_name, see_file, VersionFingerprints};
use crate::code_changes::values::{placeholders_written, shown_runs};
use crate::code_task::readiness::resolve_repository_for_exception;
use crate::code_task::{match_frame_to_repository_path, RepositoryReaders};
use crate::read_widgets::ReadLabel;
use crate::redaction::private_key_blocks;
use crate::setup_actions::words::{text as said, Sentence, SentenceValue};
use crate::stack_frame_enricher::{enrich, format_source_snippets, EnrichInput};
use crate::suspect_commits::normalize_commit_sha;
use crate::tool_serialize::{
    arg_number, arg_string, js_trim, parse_node_uuid, serialize_rows, serialize_text, Page, Row,
    Serialized, HIDE_ALL,
};

/// Tool name: map an exception's stack trace to a repository and source files.
pub const FIND_CODE_FOR_EXCEPTION: &str = "find_code_for_exception";
/// Tool name: search file paths in a connected code repository.
pub const SEARCH_CODE: &str = "search_code";
/// Tool name: read numbered lines from a file in a connected code repository.
pub const READ_CODE_FILE: &str = "read_code_file";

/// What a server that installed no code readers answers.
pub const NO_CODE_READERS_MESSAGE: &str = "This server reads no repository's code.";

/// The most lines one read shows.
const MAX_LINES_PER_READ: usize = 400;
/// The lines shown on each side of `aroundLine`.
const DEFAULT_CONTEXT_LINES: usize = 60;
/// The most paths a search shows.
const MAX_SEARCH_RESULTS: i64 = 40;
/// The most bytes of numbered lines one read shows: under the serializer's own cap, so the range
/// a read says it shows is the range it holds.
const MAX_CODE_PAYLOAD_BYTES: usize = 12 * 1024;
/// The most repositories one list shows.
const MOST_REPOSITORIES: u32 = 50;
/// The most stack frames an exception's answer names (`selectedFrames`), from its top.
const MAX_FRAMES_NAMED: usize = 15;
/// The most snippets of resolved source an exception's answer shows.
const MAX_SOURCE_SNIPPETS: usize = 3;

/// Where OneUptime reads code, as the tools tell the agent when it reads none.
const READ_HOSTS: &str = "GitHub, GitLab, Forgejo, Gitea and Azure DevOps repositories are read";

static READERS: OnceLock<Arc<RepositoryReaders>> = OnceLock::new();

/// Installs the server's repository readers (once, at boot): `false` when one already was.
pub fn install_repository_readers(readers: Arc<RepositoryReaders>) -> bool {
    READERS.set(readers).is_ok()
}

/// The server's repository readers, when it installed them.
pub fn installed_repository_readers() -> Option<Arc<RepositoryReaders>> {
    READERS.get().cloned()
}

/// Whether `tool_name` is one of the code read tools.
pub fn is_code_read_tool(tool_name: &str) -> bool {
    matches!(
        tool_name,
        FIND_CODE_FOR_EXCEPTION | SEARCH_CODE | READ_CODE_FILE
    )
}

/// Output of one code read tool, usable by both `ou-ai` (`ToolExecutionOutcome`) and `ou-mcp`.
#[derive(Debug, Clone, PartialEq)]
pub struct CodeReadOutput {
    pub result: Serialized,
    pub label: ReadLabel,
    /// Dashboard citation page (`Some("Exceptions")` for `find_code_for_exception`).
    pub citation_page: Option<&'static str>,
    /// The file `read_code_file` showed: what a change of it is held to.
    pub(crate) file: Option<FileShown>,
}

/// A file as a read showed it: its version, and which of its lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileShown {
    /// Its repository.
    pub(crate) repository_id: Uuid,
    /// The branch it was asked for on, though it was read at a commit.
    pub(crate) branch: String,
    /// Its path.
    pub(crate) file_path: String,
    /// The git blob of the version shown: at a commit, the one that commit has.
    pub(crate) blob_sha: String,
    /// How many lines it has.
    pub(crate) line_count: usize,
    /// The lines of it shown; none for all of them.
    pub(crate) lines_shown: Option<LinesShown>,
}

impl FileShown {
    /// What an answer keeps of it: whether its text was cut again before the model had it, which
    /// takes a line too long to be shown whole, so none of its lines counts as read.
    pub(crate) fn seen(
        self,
        fingerprints: &VersionFingerprints,
        is_cut: bool,
    ) -> Option<RecordSeen> {
        let lines_shown = match is_cut && self.line_count > 0 {
            true => Some(LinesShown {
                line_count: self.line_count,
                ranges: Vec::new(),
            }),
            false => self.lines_shown,
        };
        see_file(
            self.repository_id,
            &self.branch,
            &self.file_path,
            Some(fingerprints.of_blob(&self.blob_sha)),
            lines_shown,
        )
    }
}

impl CodeReadOutput {
    /// Converts into `ou-ai`'s [`ToolExecutionOutcome`].
    pub fn into_outcome(self) -> ToolExecutionOutcome {
        ToolExecutionOutcome {
            success: true,
            text: self.result.text,
            row_count: Some(self.result.row_count),
            error_message: None,
            details: Some(ReadDetails {
                redaction_count: self.result.redaction_count,
                is_truncated: self.result.is_truncated,
                ..ReadDetails::of(
                    self.label,
                    self.citation_page.map(|page| json!({ "type": page })),
                )
            }),
        }
    }
}

/// A count, as a source's words say it.
fn figure(count: usize) -> SentenceValue {
    SentenceValue::Figure(i64::try_from(count).unwrap_or(i64::MAX))
}

/// Failure of a code read tool, preserving `DbError` status codes for MCP callers.
#[derive(Debug)]
pub enum CodeReadError {
    BadData(String),
    Db(DbError),
}

impl CodeReadError {
    pub fn bad_data(message: impl Into<String>) -> Self {
        Self::BadData(message.into())
    }
}

impl fmt::Display for CodeReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadData(message) => f.write_str(message),
            Self::Db(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for CodeReadError {}

impl From<DbError> for CodeReadError {
    fn from(error: DbError) -> Self {
        Self::Db(error)
    }
}

/// Runs `tool_name` for `project_id` as `props` through `readers` (the installed ones when none
/// are given), or returns `None` when `tool_name` is not a code read tool.
pub async fn run(
    readers: Option<Arc<RepositoryReaders>>,
    project_id: Uuid,
    props: &InteractionProps,
    tool_name: &str,
    args: &Map<String, Value>,
) -> Option<Result<ToolExecutionOutcome, String>> {
    let read = read(readers, project_id, props, tool_name, args).await?;
    Some(read.map(CodeReadOutput::into_outcome))
}

/// As [`run`], with the file a read showed.
pub(crate) async fn read(
    readers: Option<Arc<RepositoryReaders>>,
    project_id: Uuid,
    props: &InteractionProps,
    tool_name: &str,
    args: &Map<String, Value>,
) -> Option<Result<CodeReadOutput, String>> {
    if !is_code_read_tool(tool_name) {
        return None;
    }
    let Some(readers) = readers.or_else(installed_repository_readers) else {
        return Some(Err(NO_CODE_READERS_MESSAGE.to_string()));
    };
    let service = readers.service();
    let read = match tool_name {
        FIND_CODE_FOR_EXCEPTION => {
            find_code_for_exception(service, &readers, project_id, props, args).await
        }
        SEARCH_CODE => search_code(service, &readers, project_id, props, args).await,
        READ_CODE_FILE => read_code_file(service, &readers, project_id, props, args).await,
        _ => return None,
    };
    Some(read.map_err(|error| error.to_string()))
}

/// Unwraps a wire-typed column value (`{ "_type": ..., "value": ... }` -> inner value).
fn plain<'a>(record: &'a PgRow, column: &str) -> Option<&'a Value> {
    let value = record.get(column)?;
    match value.as_object() {
        Some(wrapped) if wrapped.contains_key("_type") => wrapped.get("value"),
        _ => Some(value),
    }
}

fn row_text(record: &PgRow, column: &str) -> Option<String> {
    plain(record, column)
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// A repository as the code tools name it: its name and where it is.
fn name_repository(repository: &CodeToolRepository) -> String {
    format!(
        "{} ({})",
        repository.name.as_deref().unwrap_or_default(),
        repository.full_name()
    )
}

/// `describePlainGitRepositories`: the plain Git repositories, named, and why the code tools
/// cannot open them.
fn describe_plain_git_repositories(repositories: &[CodeToolRepository]) -> String {
    let is_one = repositories.len() == 1;
    let (it, its) = match is_one {
        true => ("it", "its"),
        false => ("them", "their"),
    };
    let names: Vec<String> = repositories.iter().map(name_repository).collect();
    format!(
        "{} {}: OneUptime reads {its} branches, not {its} files, so search_code and read_code_file cannot open {it}. A task in Code still works in {it} - a Runner clones {it} - and AI pushes its change on a branch.",
        names.join(", "),
        match is_one {
            true => "is a plain Git repository",
            false => "are plain Git repositories",
        }
    )
}

/// The project's repositories `props` may read (`findCodeToolRepositories`), or the one
/// `repository_id` names, held to those `readers` read: a repository that the AI rules of a run
/// leave out is not named either.
async fn repositories_to_name(
    service: &PgService,
    readers: &RepositoryReaders,
    project_id: Uuid,
    props: &InteractionProps,
    repository_id: Option<Uuid>,
) -> Result<CodeToolRepositories, DbError> {
    let mut found = code_tool_repositories(service, project_id, props, repository_id).await?;
    found
        .readable
        .retain(|repository| readers.may_read(repository.id));
    found
        .plain_git
        .retain(|repository| readers.may_read(repository.id));
    Ok(found)
}

/// `list_code_repositories`: the repositories `props` may read whose code can be read, by name,
/// each with the id the other code tools take. Those on a plain Git server are named after them,
/// as ones whose code none of the tools opens. A run whose AI rules name repositories is told of
/// those alone.
pub(crate) async fn list_code_repositories(
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    allowance: &CodeRepositoryAllowance,
    args: &Map<String, Value>,
) -> Result<CodeReadOutput, CodeReadError> {
    let mut found = code_tool_repositories(service, project_id, props, None).await?;
    let is_allowed = |repository: &CodeToolRepository| {
        is_code_repository_allowed(Some(allowance), Some(&json!(repository.id.to_string())))
    };
    found.readable.retain(is_allowed);
    found.plain_git.retain(is_allowed);
    found.readable.sort_by_cached_key(|repository| {
        let name = repository.name.as_deref().unwrap_or_default();
        name.to_lowercase()
    });
    let page = Page::asked(args, MOST_REPOSITORIES, MOST_REPOSITORIES);
    let rows: Vec<Row> = found
        .readable
        .iter()
        .skip(page.skip as usize)
        .take(page.limit as usize)
        .map(|repository| {
            vec![
                ("repositoryId", json!(repository.id.to_string())),
                ("name", json!(repository.name)),
                ("repository", json!(repository.full_name())),
                ("branch", json!(repository.main_branch_name)),
                ("description", json!(repository.description)),
            ]
        })
        .collect();
    let count = found.readable.len();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    result.is_truncated |= count > rows.len();
    result.text = match count {
        0 => format!(
            "(no code repository in this project whose source OneUptime can read — {READ_HOSTS})"
        ),
        _ => page.saying_which_rows(rows.len(), count as u64, &result.text),
    };
    if !found.plain_git.is_empty() {
        let unread = serialize_text(&describe_plain_git_repositories(&found.plain_git), 0);
        result.redaction_count += unread.redaction_count;
        result.text = format!("{}\n\n{}", result.text, unread.text);
    }
    Ok(CodeReadOutput {
        result,
        label: Sentence::of(
            "Connected code repositories ({{count}})",
            vec![("count", figure(count))],
        )
        .into(),
        citation_page: None,
        file: None,
    })
}

/// `resolveTargetRepository`: the one repository a call acts on - the one `repositoryId` names,
/// or the project's only readable one. Several is a mistake the agent fixes by naming one, never
/// a guess.
pub(crate) async fn target_repository(
    service: &PgService,
    readers: &RepositoryReaders,
    project_id: Uuid,
    props: &InteractionProps,
    args: &Map<String, Value>,
) -> Result<CodeToolRepository, CodeReadError> {
    let requested = arg_string(args, "repositoryId");
    // An id that is none matches no repository of the project.
    let requested_id = requested.map(|id| parse_node_uuid(id).unwrap_or(Uuid::nil()));
    let found = repositories_to_name(service, readers, project_id, props, requested_id).await?;
    let mut readable = found.readable;
    if readable.is_empty() {
        return Err(CodeReadError::bad_data(match (requested, found.plain_git.is_empty()) {
            (Some(_), false) => format!(
                "OneUptime cannot read the code of this repository. {}",
                describe_plain_git_repositories(&found.plain_git)
            ),
            (Some(id), true) => format!(
                "No readable repository with id {id} in this project. Call list_code_repositories to see which repositories are connected."
            ),
            (None, false) => format!(
                "This project has no connected code repository whose source OneUptime can read: {READ_HOSTS}. {}",
                describe_plain_git_repositories(&found.plain_git)
            ),
            (None, true) => format!(
                "This project has no connected code repository whose source OneUptime can read. Connect one in Code: {READ_HOSTS} (another Git server's files are not)."
            ),
        }));
    }
    if readable.len() > 1 {
        let names: Vec<String> = readable
            .iter()
            .map(|repository| {
                format!(
                    "{} (repositoryId={})",
                    repository.name.as_deref().unwrap_or_default(),
                    repository.id
                )
            })
            .collect();
        return Err(CodeReadError::bad_data(format!(
            "This project has several repositories, so repositoryId is required. Choose one of: {}.",
            names.join(", ")
        )));
    }
    Ok(readable.remove(0))
}

/// `summarizeExceptionForLlm`: the exception in one line - its type, message and count, each
/// redacted as any value a tool hands on is: the message is whatever the monitored app threw.
fn describe_exception(exception: &PgRow) -> Serialized {
    let exception_type = row_text(exception, "exceptionType")
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Error".to_string());
    let value = |key: &str| plain(exception, key).cloned().unwrap_or(Value::Null);
    let row: Row = vec![
        ("exceptionType", json!(exception_type)),
        ("message", value("message")),
        ("occurrences", value("occuranceCount")),
    ];
    let serialized = serialize_rows(&[row], HIDE_ALL);
    Serialized {
        text: format!(
            "exception: {}",
            serialized
                .text
                .strip_prefix("- ")
                .unwrap_or(&serialized.text)
        ),
        ..serialized
    }
}

/// A frame as an answer names it: the file and line of its source once a source map resolved
/// it, and its function; the file the repository's own path when it is one of `tree`'s, which
/// alone `read_code_file` opens.
fn frame_row(frame: &ResolvedStackFrame, tree: &[String]) -> (Row, bool) {
    let file = match (frame.resolved, frame.original_file_name.as_deref()) {
        (true, Some(original)) if !original.is_empty() => original,
        _ => frame.file_name.as_str(),
    };
    let line = match (frame.resolved, frame.original_line_number) {
        (true, Some(original)) if original > 0 => original,
        _ => frame.line_number,
    };
    let function = frame
        .original_function_name
        .as_deref()
        .filter(|name| frame.resolved && !name.is_empty())
        .unwrap_or(&frame.function_name);
    let path = match_frame_to_repository_path(file, tree);
    let openable = path.is_some();
    let mut row: Row = vec![
        ("file", json!(path.unwrap_or_else(|| file.to_string()))),
        ("line", json!(line)),
        ("function", json!(function)),
        ("isApplicationCode", json!(frame.in_app)),
        // Only a path of the repository's own is safe to hand to read_code_file.
        ("openableWithReadCodeFile", json!(openable)),
    ];
    if frame.resolved {
        row.push(("sourceMapResolved", json!(true)));
    }
    (row, openable)
}

/// `find_code_for_exception`: the repository an exception's code is in, and the files and lines
/// its stack trace names - the bridge from a telemetry signal to the code that caused it.
pub async fn find_code_for_exception(
    service: &PgService,
    readers: &RepositoryReaders,
    project_id: Uuid,
    props: &InteractionProps,
    args: &Map<String, Value>,
) -> Result<CodeReadOutput, CodeReadError> {
    let Some(asked) = arg_string(args, "exceptionId") else {
        return Err(CodeReadError::bad_data(
            "exceptionId is required. Get one from top_exceptions.",
        ));
    };
    let not_found = || {
        CodeReadError::bad_data(format!(
            "No exception found with id {asked} in this project."
        ))
    };
    let id = parse_node_uuid(asked).ok_or_else(not_found)?;
    // As the caller: one they may not read is not found.
    let table = find_table("TelemetryException")
        .ok_or_else(|| CodeReadError::bad_data("TelemetryException table is not registered."))?;
    let query = json!({
        "projectId": project_id.to_string(),
        "_id": id.to_string(),
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let select = json!({
        "_id": true,
        "message": true,
        "exceptionType": true,
        "stackTrace": true,
        "fingerprint": true,
        "occuranceCount": true,
        "firstSeenAt": true,
        "lastSeenAt": true,
        "primaryEntityId": true,
        "firstSeenInRelease": true,
        "lastSeenInRelease": true,
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let exception = service
        .find_by(table, query, Some(&select), None, 0, 1, props, false)
        .await?
        .rows
        .into_iter()
        .next()
        .ok_or_else(not_found)?;
    let described = describe_exception(&exception);
    let stack_trace = row_text(&exception, "stackTrace").unwrap_or_default();
    if js_trim(&stack_trace).is_empty() {
        return Ok(CodeReadOutput {
            result: Serialized {
                text: format!(
                    "{}\n\nThis exception has no stack trace recorded, so its code location cannot be determined. Consider search_code if you know roughly what the code is called.",
                    described.text
                ),
                row_count: 0,
                redaction_count: described.redaction_count,
                is_truncated: false,
            },
            label: Sentence::plain("Code location for exception (no stack trace)").into(),
            citation_page: None,
            file: None,
        });
    }

    // A minified trace's frames, as the source maps uploaded for its release name them.
    let service_id = row_text(&exception, "primaryEntityId");
    let last_release = row_text(&exception, "lastSeenInRelease");
    let first_release = row_text(&exception, "firstSeenInRelease");
    let enriched = enrich(
        service.primary_pool(),
        EnrichInput {
            project_id,
            service_id: service_id.as_deref(),
            service_version: last_release.as_deref(),
            fallback_service_version: first_release.as_deref(),
            stack_trace: &stack_trace,
            include_snippets: true,
        },
        max_bytes_per_resolve(),
    )
    .await;
    let resolved_frames: &[ResolvedStackFrame] = match enriched.is_resolved() {
        true => &enriched.frames,
        false => &[],
    };
    let resolution = resolve_repository_for_exception(
        service,
        readers,
        project_id,
        &stack_trace,
        resolved_frames,
    )
    .await?;
    // Resolved as OneUptime itself, it may name a repository the caller may not read: it is
    // told only when they may.
    let readable = match resolution {
        Some(resolution) => {
            repositories_to_name(service, readers, project_id, props, Some(resolution.id))
                .await?
                .readable
                .into_iter()
                .next()
                .map(|repository| (resolution, repository))
        }
        None => None,
    };

    // The application's own frames first: a library's is almost never where the fix is.
    let frames = &enriched.frames;
    let app_frames = frames.iter().filter(|frame| frame.in_app).count();
    let selected: Vec<ResolvedStackFrame> = frames
        .iter()
        .filter(|frame| frame.in_app || app_frames == 0)
        .take(MAX_FRAMES_NAMED)
        .cloned()
        .collect();
    // A frame names its file as the running process saw it; read_code_file opens a path of the
    // repository's. A tree that cannot be read leaves the frames named as they ran.
    let tree = match &readable {
        Some((_, repository)) => readers
            .code_tree(project_id, repository)
            .await
            .unwrap_or_else(|why| {
                tracing::debug!(%why, "find_code_for_exception: the repository's files were not read");
                Arc::new(Vec::new())
            }),
        None => Arc::new(Vec::new()),
    };
    let (rows, openable): (Vec<Row>, Vec<bool>) =
        selected.iter().map(|frame| frame_row(frame, &tree)).unzip();
    let openable = openable.into_iter().filter(|openable| *openable).count();
    let serialized = serialize_rows(&rows, HIDE_ALL);

    let mut header = vec![described.text.clone()];
    match &readable {
        Some((resolution, _)) => {
            header.push(format!(
                "resolvedRepository: {}/{}",
                resolution.organization_name, resolution.repository_name
            ));
            header.push(format!("repositoryId: {}", resolution.id));
            header.push(format!(
                "howResolved: {} ({})",
                resolution.method, resolution.evidence
            ));
            header.push(match openable > 0 {
                true => format!(
                    "Use read_code_file with repositoryId={} and a file path below that has openableWithReadCodeFile=true, passing aroundLine=<the frame's line>.",
                    resolution.id
                ),
                false => "None of these frames could be matched to a file in the repository's tree, so their paths are raw runtime paths and read_code_file will not open them. Use search_code to find the real path first.".to_string(),
            });
        }
        None => header.push(
            "resolvedRepository: none \u{2014} could not match this stack trace to any connected repository you can read. Say so rather than guessing which repo or file it is.".to_string(),
        ),
    }
    if enriched.resolved_count > 0 {
        header.push(format!(
            "sourceMaps: resolved {} of {} stack frame(s) via uploaded source maps{}.",
            enriched.resolved_count,
            frames.len(),
            enriched
                .resolved_service_version
                .as_deref()
                .map(|release| format!(" (release {release})"))
                .unwrap_or_default()
        ));
    }
    if app_frames == 0 && !frames.is_empty() {
        header.push(
            "note: every frame looks like library/framework code, so these are NOT application code."
                .to_string(),
        );
    }

    let snippets = match enriched.resolved_count > 0 {
        true => format_source_snippets(&selected, MAX_SOURCE_SNIPPETS),
        false => String::new(),
    };
    let snippets = (!snippets.is_empty()).then(|| serialize_text(&snippets, 1));
    let frames_text = match rows.is_empty() {
        false => format!(
            "\n\nstack frames (most recent first):\n{}{}",
            serialized.text,
            snippets
                .as_ref()
                .map(|snippets| format!("\n\nresolved source snippets:\n{}", snippets.text))
                .unwrap_or_default()
        ),
        true => format!(
            "\n\nThe stack trace could not be parsed into frames. Raw stack trace:\n{}",
            serialize_text(&stack_trace, 1).text
        ),
    };
    let label = match &readable {
        Some((resolution, _)) => {
            let repository = format!(
                "{}/{}",
                resolution.organization_name, resolution.repository_name
            );
            Sentence::of(
                "Code location: {{repository}} ({{count}} frames)",
                vec![
                    ("repository", said(&repository)),
                    ("count", figure(rows.len())),
                ],
            )
        }
        None => Sentence::plain("Code location for exception (no repository matched)"),
    };
    Ok(CodeReadOutput {
        result: Serialized {
            text: format!("{}{frames_text}", header.join("\n")),
            row_count: rows.len(),
            redaction_count: described.redaction_count
                + serialized.redaction_count
                + snippets
                    .as_ref()
                    .map_or(0, |snippets| snippets.redaction_count),
            is_truncated: serialized.is_truncated
                || snippets
                    .as_ref()
                    .is_some_and(|snippets| snippets.is_truncated),
        },
        label: label.into(),
        citation_page: Some("Exceptions"),
        file: None,
    })
}

/// `search_code`: the file paths of the repository that hold `query`, the shortest first.
pub async fn search_code(
    service: &PgService,
    readers: &RepositoryReaders,
    project_id: Uuid,
    props: &InteractionProps,
    args: &Map<String, Value>,
) -> Result<CodeReadOutput, CodeReadError> {
    let Some(query) = arg_string(args, "query") else {
        return Err(CodeReadError::bad_data(
            "query is required \u{2014} pass part of a file or directory name to match.",
        ));
    };
    let limit = usize::try_from(arg_number(args, "limit", 20, 1, MAX_SEARCH_RESULTS)).unwrap_or(20);
    let repository = target_repository(service, readers, project_id, props, args).await?;
    let paths = readers
        .code_tree(project_id, &repository)
        .await
        .map_err(CodeReadError::bad_data)?;
    let needle = query.to_lowercase();
    let mut matches: Vec<&String> = paths
        .iter()
        .filter(|path| path.to_lowercase().contains(&needle))
        .collect();
    // The shortest first: `src/billing/charge.ts` is likelier meant than a fixture beside it.
    matches.sort_by_key(|path| path.encode_utf16().count());
    let shown = &matches[..matches.len().min(limit)];
    let full_name = repository.full_name();
    let text = match shown.is_empty() {
        true => format!("(no file paths in {full_name} match \"{query}\")"),
        false => shown
            .iter()
            .map(|path| format!("- {path}"))
            .collect::<Vec<_>>()
            .join("\n"),
    };
    let is_truncated = matches.len() > shown.len();
    let text = match is_truncated {
        true => format!(
            "{text}\n\u{2026} [showing {} of {} matches; narrow the query to see the rest]",
            shown.len(),
            matches.len()
        ),
        false => text,
    };
    let result = Serialized {
        text,
        row_count: shown.len(),
        redaction_count: 0,
        is_truncated,
    };
    Ok(CodeReadOutput {
        result,
        label: Sentence::of(
            r#"Code search "{{query}}" in {{repository}} ({{count}} of {{total}})"#,
            vec![
                ("query", said(query)),
                ("repository", said(&full_name)),
                ("count", figure(shown.len())),
                ("total", figure(matches.len())),
            ],
        )
        .into(),
        citation_page: None,
        file: None,
    })
}

/// `findCodePrivateKeyBlockLines`: the runs of lines each private key block takes, from its
/// header's line to its footer's.
fn private_key_block_lines(content: &str) -> Vec<LineRange> {
    let bytes = content.as_bytes();
    let line_at = |offset: usize| {
        bytes[..offset.min(bytes.len())]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count()
            + 1
    };
    private_key_blocks(content)
        .into_iter()
        .map(|(start, end)| LineRange {
            first: line_at(start),
            last: line_at(start.max(end.saturating_sub(1))),
        })
        .collect()
}

/// `widenCodeLinesToWholeRuns`: a window widened so it cuts no run: a run it starts inside
/// starts it, and a run it ends inside ends it.
fn widen_to_whole_runs(window: LineRange, runs: &[LineRange]) -> LineRange {
    let mut widened = window;
    for run in runs {
        if run.first < widened.first && widened.first <= run.last {
            widened.first = run.first;
        }
        if run.first <= widened.last && widened.last < run.last {
            widened.last = run.last;
        }
    }
    widened
}

/// `takeLinesWithinByteBudget`: as many whole lines as fit [`MAX_CODE_PAYLOAD_BYTES`], numbered.
fn lines_within_budget(lines: &[&str], start_line: usize) -> usize {
    let prefix = code_line_prefix_length((start_line + lines.len()).saturating_sub(1));
    let mut bytes = 0;
    let mut kept = 0;
    for line in lines {
        let line_bytes = line.len() + prefix + 1;
        if kept > 0 && bytes + line_bytes > MAX_CODE_PAYLOAD_BYTES {
            break;
        }
        bytes += line_bytes;
        kept += 1;
    }
    kept
}

/// `findLinesWithValuesHidden`: the runs of lines of a read the serializer did not leave as the
/// file has them, under their numbers, whose text holds a placeholder more often than the
/// file's does; and those placeholders, in the order the agent meets them.
fn lines_with_values_hidden(
    numbered: &[String],
    first_line: usize,
    prefix_length: usize,
    shown: &str,
) -> (Vec<LineRange>, Vec<String>) {
    let mut runs: Vec<LineRange> = Vec::new();
    let mut placeholders: Vec<String> = Vec::new();
    if shown.is_empty() {
        return (runs, placeholders);
    }
    let parts: Vec<&str> = shown.split('\n').collect();
    for run in shown_runs(numbered, prefix_length, &parts) {
        let written = match run.is_changed {
            true => placeholders_written(
                &parts[run.parts].join("\n"),
                &numbered[run.lines.clone()].join("\n"),
            ),
            false => Vec::new(),
        };
        if written.is_empty() {
            continue;
        }
        runs.push(LineRange {
            first: first_line + run.lines.start,
            last: first_line + run.lines.end - 1,
        });
        for one in written {
            if !placeholders.contains(&one.placeholder) {
                placeholders.push(one.placeholder);
            }
        }
    }
    (joined(runs), placeholders)
}

/// `describeValuesHiddenOnRead`: what the agent is told of the values hidden in what it read,
/// before it writes anything from it.
fn describe_values_hidden(runs: &[LineRange], placeholders: &[String]) -> Option<String> {
    if runs.is_empty() {
        return None;
    }
    Some(format!(
        "\u{2026} [values that look like secrets or personal data are hidden from you on {}, as {}. A commit or pull request writes this file whole: keep each of those lines exactly as you see it here, and OneUptime writes its value back as the file has it. Do not change those lines, and never write a placeholder anywhere else: OneUptime cannot write a value back there, so the change would put the placeholder where a real value belongs. If one of those lines needs to change, leave that change to a person.]",
        describe_line_ranges(runs),
        english_list(placeholders)
    ))
}

/// `read_code_file`: a file's lines, numbered, on the repository's main branch or the one
/// asked for - or at a commit - with the window asked for, at most 400 lines.
pub async fn read_code_file(
    service: &PgService,
    readers: &RepositoryReaders,
    project_id: Uuid,
    props: &InteractionProps,
    args: &Map<String, Value>,
) -> Result<CodeReadOutput, CodeReadError> {
    let Some(file_path) = arg_string(args, "filePath") else {
        return Err(CodeReadError::bad_data("filePath is required."));
    };
    let repository = target_repository(service, readers, project_id, props, args).await?;
    let branch = Some(normalize_branch_name(
        arg_string(args, "branchName").unwrap_or_default(),
    ))
    .filter(|name| !name.is_empty())
    .or_else(|| {
        repository
            .main_branch_name
            .clone()
            .filter(|name| !name.is_empty())
    })
    .unwrap_or_else(|| "main".to_string());
    let commit_sha = normalize_commit_sha(arg_string(args, "commitSha"));
    let full_name = repository.full_name();
    let Some(file) = readers
        .code_file(
            project_id,
            &repository,
            &branch,
            file_path,
            commit_sha.as_deref(),
        )
        .await
        .map_err(CodeReadError::bad_data)?
    else {
        return Err(CodeReadError::bad_data(format!(
            "No readable file at \"{file_path}\" on branch {branch} of {full_name}. It may not exist, or may be a directory or a binary file. Use search_code to find the exact path."
        )));
    };
    let reference = &file.reference;
    let all_lines = split_code_file_lines(&file.content);
    let mut shown = FileShown {
        repository_id: repository.id,
        branch,
        file_path: file_path.to_string(),
        blob_sha: file.blob_sha.clone(),
        line_count: all_lines.len(),
        lines_shown: None,
    };
    if all_lines.is_empty() {
        return Ok(CodeReadOutput {
            result: Serialized {
                text: format!(
                    "file: {file_path}\nrepository: {full_name}@{reference}\n\n(this file is empty \u{2014} 0 bytes)"
                ),
                row_count: 0,
                redaction_count: 0,
                is_truncated: false,
            },
            label: Sentence::of("{{file}} (empty)", vec![("file", said(file_path))]).into(),
            citation_page: None,
            file: Some(shown),
        });
    }

    let count = i64::try_from(all_lines.len()).unwrap_or(i64::MAX);
    let read_line = |key: &str| usize::try_from(arg_number(args, key, 0, 0, count)).unwrap_or(0);
    let mut start_line = read_line("startLine");
    let mut end_line = read_line("endLine");
    let around_line = read_line("aroundLine");
    if start_line == 0 && around_line > 0 {
        start_line = around_line.saturating_sub(DEFAULT_CONTEXT_LINES).max(1);
        if end_line == 0 {
            end_line = all_lines.len().min(around_line + DEFAULT_CONTEXT_LINES);
        }
    }
    if start_line == 0 {
        start_line = 1;
    }
    if end_line == 0 || end_line < start_line {
        end_line = all_lines.len();
    }
    let requested_end_line = end_line;
    if end_line - start_line + 1 > MAX_LINES_PER_READ {
        end_line = start_line + MAX_LINES_PER_READ - 1;
    }
    let budgeted = lines_within_budget(&all_lines[start_line - 1..end_line], start_line);
    let window = widen_to_whole_runs(
        LineRange {
            first: start_line,
            last: start_line + budgeted - 1,
        },
        &private_key_block_lines(&file.content),
    );
    start_line = window.first;
    let selected = &all_lines[window.first - 1..window.last.min(all_lines.len())];
    let actual_end_line = start_line + selected.len() - 1;
    let is_truncated = actual_end_line < requested_end_line;
    let numbered = code_lines_with_numbers(selected, start_line);
    let serialized = serialize_text(&numbered.join("\n"), selected.len());

    let header = [
        format!("file: {file_path}"),
        format!("repository: {full_name}@{reference}"),
        format!(
            "showing lines {start_line}-{actual_end_line} of {}",
            all_lines.len()
        ),
    ]
    .join("\n");
    let footer = match is_truncated {
        true => format!(
            "\n\u{2026} [stopped at line {actual_end_line}; call again with startLine={} to read on]",
            actual_end_line + 1
        ),
        false => String::new(),
    };
    let whole_lines_shown = match serialized.is_truncated {
        true => serialized
            .text
            .rfind('\n')
            .map_or("", |at| &serialized.text[..at]),
        false => serialized.text.as_str(),
    };
    // The lines the text still holds whole, when the serializer cut it.
    let lines_kept = match serialized.is_truncated {
        true => serialized.text.matches('\n').count().min(selected.len()),
        false => selected.len(),
    };
    shown.lines_shown = lines_shown(
        all_lines.len(),
        start_line,
        (start_line + lines_kept).saturating_sub(1),
    );
    let (runs, placeholders) = lines_with_values_hidden(
        &numbered,
        start_line,
        code_line_prefix_length(start_line + selected.len() - 1),
        whole_lines_shown,
    );
    let values_hidden = describe_values_hidden(&runs, &placeholders)
        .map_or_else(String::new, |note| format!("\n{note}"));
    Ok(CodeReadOutput {
        result: Serialized {
            text: format!("{header}\n\n{}{footer}{values_hidden}", serialized.text),
            row_count: selected.len(),
            redaction_count: serialized.redaction_count,
            is_truncated: is_truncated || serialized.is_truncated,
        },
        label: Sentence::of(
            "{{file}}:{{start}}-{{end}} ({{repository}})",
            vec![
                ("file", said(file_path)),
                ("start", SentenceValue::Number(start_line as f64)),
                ("end", SentenceValue::Number(actual_end_line as f64)),
                ("repository", said(&full_name)),
            ],
        )
        .into(),
        citation_page: None,
        file: Some(shown),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_never_cuts_a_private_key_block() {
        let runs = [LineRange { first: 3, last: 6 }];
        assert_eq!(
            widen_to_whole_runs(LineRange { first: 4, last: 5 }, &runs),
            LineRange { first: 3, last: 6 }
        );
        assert_eq!(
            widen_to_whole_runs(LineRange { first: 1, last: 4 }, &runs),
            LineRange { first: 1, last: 6 }
        );
        assert_eq!(
            widen_to_whole_runs(LineRange { first: 7, last: 9 }, &runs),
            LineRange { first: 7, last: 9 }
        );
        let content =
            "a\n-----BEGIN RSA PRIVATE KEY-----\nMIIB\n-----END RSA PRIVATE KEY-----\nb\n";
        assert_eq!(
            private_key_block_lines(content),
            vec![LineRange { first: 2, last: 4 }]
        );
    }

    #[test]
    fn the_lines_whose_values_were_hidden_are_said_by_their_numbers() {
        let numbered = [
            "1| host = db",
            "2| password = hunter2hunter2",
            "3| port = 5432",
        ]
        .map(str::to_string);
        let shown = "1| host = db\n2| password = [redacted]\n3| port = 5432";
        let (runs, placeholders) = lines_with_values_hidden(&numbered, 1, 3, shown);
        assert_eq!(runs, vec![LineRange { first: 2, last: 2 }]);
        assert_eq!(placeholders, vec!["[redacted]"]);
        let note = describe_values_hidden(&runs, &placeholders).unwrap_or_default();
        assert!(note.starts_with(
            "\u{2026} [values that look like secrets or personal data are hidden from you on line 2, as [redacted]."
        ));
        let own = ["1| x = [redacted]".to_string()];
        let (runs, _) = lines_with_values_hidden(&own, 1, 3, &own[0]);
        assert!(runs.is_empty());
    }

    #[test]
    fn a_read_keeps_whole_lines_within_its_budget() {
        let long = "x".repeat(5000);
        let lines = [long.as_str(), long.as_str(), long.as_str()];
        assert_eq!(lines_within_budget(&lines, 1), 2);
        assert_eq!(lines_within_budget(&[&"y".repeat(20_000)], 1), 1);
    }

    #[test]
    fn plain_git_repositories_are_said_apart() {
        let repository = CodeToolRepository {
            id: Uuid::nil(),
            name: Some("Infra".to_string()),
            organization_name: Some("acme".to_string()),
            repository_name: Some("infra".to_string()),
            hosted_at: crate::change_code::CodeRepositoryType::Git,
            repository_url: None,
            main_branch_name: None,
            description: None,
            github_app_installation_id: None,
        };
        assert_eq!(
            describe_plain_git_repositories(&[repository]),
            "Infra (acme/infra) is a plain Git repository: OneUptime reads its branches, not its files, so search_code and read_code_file cannot open it. A task in Code still works in it - a Runner clones it - and AI pushes its change on a branch."
        );
    }
}

#[cfg(test)]
#[path = "code_reads_coverage_tests.rs"]
mod coverage_tests;

#[cfg(test)]
#[path = "code_reads_allowance_tests.rs"]
mod allowance_tests;
