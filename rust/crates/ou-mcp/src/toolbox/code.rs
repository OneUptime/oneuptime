//! The project's connected code, read for an agent (Node's `CodeTools.ts`):
//! `find_code_for_exception` finds the repository an exception's code is in and the files and
//! lines its stack trace names, `search_code` finds file paths by a part of their name, and
//! `read_code_file` reads a file's lines, numbered.
//!
//! The trust posture is narrower than the telemetry tools': source is only read, only of the
//! repositories the caller may read whose files OneUptime reads now
//! ([`code_tool_repositories`]) - a GitHub one through the GitHub App installation the project is
//! bound to, a GitLab, Forgejo or Gitea one through its connection, a Git one on Azure DevOps
//! through its file API - and every line goes through the same redaction as telemetry, which
//! a repository's config files are a likelier home for a live credential than a log line is.

use std::sync::Arc;

use ou_ai::change_code::{code_tool_repositories, CodeToolRepository};
use ou_ai::code_task::match_frame_to_repository_path;
use ou_ai::code_task::readiness::resolve_repository_for_exception;
use ou_ai::redaction::{private_key_blocks, redaction_placeholders};
use ou_ai::setup_actions::words::english_number;
use ou_ai::stack_frame_enricher::{enrich, format_source_snippets, EnrichInput};
use ou_ai::suspect_commits::normalize_commit_sha;
use ou_db_pg::PgRow;
use ou_telemetry::source_maps::{max_bytes_per_resolve, ResolvedStackFrame};
use serde_json::{json, Value};
use uuid::Uuid;

use super::args::Args;
use super::citation::CitationTarget;
use super::error::ToolError;
use super::read::{plain, text, Page, Reader};
use super::serialize::{serialize_rows, serialize_text, Row, Serialized, HIDE_ALL};
use super::ToolOutput;
use crate::caller::{js_trim, parse_node_uuid};

/// The most lines one read shows.
const MAX_LINES_PER_READ: usize = 400;
/// The lines shown on each side of `aroundLine`.
const DEFAULT_CONTEXT_LINES: usize = 60;
/// The most paths a search shows.
const MAX_SEARCH_RESULTS: i64 = 40;
/// The most bytes of numbered lines one read shows: under the serializer's own cap, so the range
/// a read says it shows is the range it holds.
const MAX_CODE_PAYLOAD_BYTES: usize = 12 * 1024;
/// The most runs of lines a message writes out; the rest it counts.
const MAX_LINE_RANGES_WRITTEN: usize = 20;
/// The most stack frames an exception's answer names (`selectedFrames`), from its top.
const MAX_FRAMES_NAMED: usize = 15;
/// The most snippets of resolved source an exception's answer shows.
const MAX_SOURCE_SNIPPETS: usize = 3;

/// Where OneUptime reads code, as the tools tell the agent when it reads none.
const READ_HOSTS: &str = "GitHub, GitLab, Forgejo, Gitea and Azure DevOps repositories are read";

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

/// `resolveTargetRepository`: the one repository a call acts on - the one `repositoryId` names,
/// or the project's only readable one. Several is a mistake the agent fixes by naming one, never
/// a guess.
async fn target_repository(
    read: Reader<'_>,
    args: &Args<'_>,
) -> Result<CodeToolRepository, ToolError> {
    let project_id = Uuid::parse_str(read.project_id())
        .map_err(|_| ToolError::bad_data("The project is not one OneUptime knows."))?;
    let requested = args.string("repositoryId");
    // An id that is none matches no repository of the project.
    let requested_id = requested.map(|id| parse_node_uuid(id).unwrap_or(Uuid::nil()));
    let found =
        code_tool_repositories(read.service, project_id, &read.caller.props, requested_id).await?;
    let mut readable = found.readable;
    if readable.is_empty() {
        return Err(ToolError::bad_data(match (requested, found.plain_git.is_empty()) {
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
        return Err(ToolError::bad_data(format!(
            "This project has several repositories, so repositoryId is required. Choose one of: {}.",
            names.join(", ")
        )));
    }
    Ok(readable.remove(0))
}

/// What reads the repositories' files on this server.
fn readers<'a>(read: &Reader<'a>) -> Result<&'a ou_ai::code_task::RepositoryReaders, ToolError> {
    read.code_readers
        .ok_or_else(|| ToolError::bad_data("This server reads no repository's code."))
}

/// `summarizeExceptionForLlm`: the exception in one line - its type, message and count, each
/// redacted as any value a tool hands on is: the message is whatever the monitored app threw.
fn describe_exception(exception: &PgRow) -> Serialized {
    let exception_type = text(exception, "exceptionType")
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
pub(super) async fn find_code_for_exception(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let Some(asked) = args.string("exceptionId") else {
        return Err(ToolError::bad_data(
            "exceptionId is required. Get one from top_exceptions.",
        ));
    };
    let not_found = || {
        ToolError::bad_data(format!(
            "No exception found with id {asked} in this project."
        ))
    };
    let id = parse_node_uuid(asked).ok_or_else(not_found)?;
    // As the caller: one they may not read is not found.
    let exception = read
        .records(
            "TelemetryException",
            json!({ "_id": id.to_string() }),
            json!({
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
            }),
            json!({}),
            Page::first(1),
        )
        .await?
        .into_iter()
        .next()
        .ok_or_else(not_found)?;
    let described = describe_exception(&exception);
    let stack_trace = text(&exception, "stackTrace").unwrap_or_default();
    if js_trim(&stack_trace).is_empty() {
        return Ok(ToolOutput {
            result: Serialized {
                text: format!(
                    "{}\n\nThis exception has no stack trace recorded, so its code location cannot be determined. Consider search_code if you know roughly what the code is called.",
                    described.text
                ),
                row_count: 0,
                redaction_count: described.redaction_count,
                is_truncated: false,
            },
            label: "Code location for exception (no stack trace)".to_string(),
            target: None,
        });
    }

    let project_id = Uuid::parse_str(read.project_id())
        .map_err(|_| ToolError::bad_data("The project is not one OneUptime knows."))?;
    let readers = readers(&read)?;
    // A minified trace's frames, as the source maps uploaded for its release name them.
    let service_id = text(&exception, "primaryEntityId");
    let last_release = text(&exception, "lastSeenInRelease");
    let first_release = text(&exception, "firstSeenInRelease");
    let enriched = enrich(
        read.service.primary_pool(),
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
        read.service,
        readers,
        project_id,
        &stack_trace,
        resolved_frames,
    )
    .await?;
    // Resolved as OneUptime itself, it may name a repository the caller may not read: it is
    // told only when they may.
    let readable = match resolution {
        Some(resolution) => code_tool_repositories(
            read.service,
            project_id,
            &read.caller.props,
            Some(resolution.id),
        )
        .await?
        .readable
        .into_iter()
        .next()
        .map(|repository| (resolution, repository)),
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
        Some((resolution, _)) => format!(
            "Code location: {}/{} ({} frames)",
            resolution.organization_name,
            resolution.repository_name,
            english_number(i64::try_from(rows.len()).unwrap_or(i64::MAX))
        ),
        None => "Code location for exception (no repository matched)".to_string(),
    };
    Ok(ToolOutput {
        result: Serialized {
            text: format!("{}{frames_text}", header.join("\n")),
            row_count: rows.len(),
            // Every value handed on counts what it hid.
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
        label,
        target: Some(CitationTarget::page("Exceptions")),
    })
}

/// `search_code`: the file paths of the repository that hold `query`, the shortest first.
pub(super) async fn search_code(read: Reader<'_>, args: Args<'_>) -> Result<ToolOutput, ToolError> {
    let Some(query) = args.string("query") else {
        return Err(ToolError::bad_data(
            "query is required \u{2014} pass part of a file or directory name to match.",
        ));
    };
    let limit = usize::try_from(args.number("limit", 20, 1, MAX_SEARCH_RESULTS)).unwrap_or(20);
    let repository = target_repository(read, &args).await?;
    let project_id = Uuid::parse_str(read.project_id())
        .map_err(|_| ToolError::bad_data("The project is not one OneUptime knows."))?;
    let paths = readers(&read)?
        .code_tree(project_id, &repository)
        .await
        .map_err(ToolError::bad_data)?;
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
    Ok(ToolOutput {
        result,
        label: format!(
            "Code search \"{query}\" in {full_name} ({} of {})",
            english_number(i64::try_from(shown.len()).unwrap_or(i64::MAX)),
            english_number(i64::try_from(matches.len()).unwrap_or(i64::MAX))
        ),
        target: None,
    })
}

/// `splitCodeFileLines`: a file's lines, split at each newline: none after a last one, none for
/// an empty file.
fn split_code_file_lines(content: &str) -> Vec<&str> {
    if content.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<&str> = content.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    lines
}

/// `CodeHostText.countLines`: the lines of a text, not counting the empty one after its last
/// newline.
fn count_lines(content: &str) -> usize {
    if content.is_empty() {
        return 0;
    }
    let lines = content.split('\n').count();
    match content.ends_with('\n') {
        true => lines - 1,
        false => lines,
    }
}

/// `getCodeLinePrefixLength`: how long each line's `NNN| ` is, up to `last_line`.
fn code_line_prefix_length(last_line: usize) -> usize {
    last_line.to_string().len() + 2
}

/// `formatCodeLinesWithNumbers`: each line with its number before it, `NNN| `.
fn format_code_lines_with_numbers(lines: &[&str], start_line: usize) -> String {
    let width = (start_line + lines.len())
        .saturating_sub(1)
        .to_string()
        .len();
    lines
        .iter()
        .enumerate()
        .map(|(index, line)| format!("{:>width$}| {line}", start_line + index))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A run of a file's lines, numbered from 1 (`CodeLineRun`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LineRun {
    first: usize,
    last: usize,
}

/// `findCodePrivateKeyBlockLines`: the runs of lines each private key block takes, from its
/// header's line to its footer's.
fn private_key_block_lines(content: &str) -> Vec<LineRun> {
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
        .map(|(start, end)| LineRun {
            first: line_at(start),
            last: line_at(start.max(end.saturating_sub(1))),
        })
        .collect()
}

/// `widenCodeLinesToWholeRuns`: a window widened so it cuts no run: a run it starts inside
/// starts it, and a run it ends inside ends it.
fn widen_to_whole_runs(window: LineRun, runs: &[LineRun]) -> LineRun {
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
    let prefix = (start_line + lines.len())
        .saturating_sub(1)
        .to_string()
        .len()
        + 2;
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

/// `findCodePlaceholdersWritten`, as a read asks it: the placeholders `shown` holds more often
/// than `file` does, in the order `shown` first holds them.
fn placeholders_written(
    shown: &str,
    file: &str,
    placeholders: &[&'static str],
) -> Vec<&'static str> {
    let mut written: Vec<(usize, &'static str)> = placeholders
        .iter()
        .filter_map(|placeholder| {
            let first = shown.find(placeholder)?;
            let line = shown[..first].matches('\n').count();
            (shown.matches(placeholder).count() > file.matches(placeholder).count())
                .then_some((line, *placeholder))
        })
        .collect();
    // A stable sort: the placeholders' order stands between two first held on one line.
    written.sort_by_key(|(line, _)| *line);
    written
        .into_iter()
        .map(|(_, placeholder)| placeholder)
        .collect()
}

/// `findLinesWithValuesHidden`: the runs of lines of a read the serializer did not leave as the
/// file has them, under their numbers, whose text holds a placeholder more often than the
/// file's does; and those placeholders, in the order the agent meets them.
fn lines_with_values_hidden(
    numbered: &[&str],
    first_line: usize,
    prefix_length: usize,
    shown: &str,
) -> (Vec<LineRun>, Vec<&'static str>) {
    let mut runs: Vec<LineRun> = Vec::new();
    let mut placeholders: Vec<&'static str> = Vec::new();
    if shown.is_empty() || numbered.is_empty() {
        return (runs, placeholders);
    }
    let all = redaction_placeholders();
    let parts: Vec<&str> = shown.split('\n').collect();
    let prefix = |text: &str| -> String { text.chars().take(prefix_length).collect() };
    let line_by_prefix: std::collections::HashMap<String, usize> = numbered
        .iter()
        .enumerate()
        .map(|(index, line)| (prefix(line), index))
        .collect();
    let (mut line, mut part) = (0, 0);
    while part < parts.len() && line < numbered.len() {
        if parts[part] == numbered[line] {
            line += 1;
            part += 1;
            continue;
        }
        // The run the serializer changed ends where a later line's number starts a part.
        let mut next = part + 1;
        let mut end = numbered.len();
        while next < parts.len() {
            if let Some(at) = line_by_prefix.get(&prefix(parts[next])) {
                if *at > line {
                    end = *at;
                    break;
                }
            }
            next += 1;
        }
        let written = placeholders_written(
            &parts[part..next].join("\n"),
            &numbered[line..end].join("\n"),
            &all,
        );
        if !written.is_empty() {
            let first = first_line + line;
            let last = first_line + end - 1;
            match runs.last_mut() {
                // Runs side by side read as one: "lines 1-3".
                Some(previous) if previous.last + 1 == first => previous.last = last,
                _ => runs.push(LineRun { first, last }),
            }
            for placeholder in written {
                if !placeholders.contains(&placeholder) {
                    placeholders.push(placeholder);
                }
            }
        }
        line = end;
        part = next;
    }
    (runs, placeholders)
}

/// "a", "a and b", "a, b and c".
fn english_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// `describeLineRanges`: "line 7", "lines 1-339 and 461-2000", the first few written out and
/// the rest counted.
fn describe_line_ranges(runs: &[LineRun]) -> String {
    let mut written: Vec<String> = runs
        .iter()
        .take(MAX_LINE_RANGES_WRITTEN)
        .map(|run| match run.first == run.last {
            true => run.first.to_string(),
            false => format!("{}-{}", run.first, run.last),
        })
        .collect();
    let rest = runs.len() - written.len();
    if rest > 0 {
        written.push(format!(
            "{rest} more {} of lines",
            if rest == 1 { "run" } else { "runs" }
        ));
    }
    let one = runs.len() == 1 && runs[0].first == runs[0].last;
    format!(
        "{} {}",
        if one { "line" } else { "lines" },
        english_list(&written)
    )
}

/// `describeValuesHiddenOnRead`: what the agent is told of the values hidden in what it read,
/// before it writes anything from it.
fn describe_values_hidden(runs: &[LineRun], placeholders: &[&'static str]) -> Option<String> {
    if runs.is_empty() {
        return None;
    }
    let placeholders: Vec<String> = placeholders.iter().map(|p| (*p).to_string()).collect();
    Some(format!(
        "\u{2026} [values that look like secrets or personal data are hidden from you on {}, as {}. A commit or pull request writes this file whole: keep each of those lines exactly as you see it here, and OneUptime writes its value back as the file has it. Do not change those lines, and never write a placeholder anywhere else: OneUptime cannot write a value back there, so the change would put the placeholder where a real value belongs. If one of those lines needs to change, leave that change to a person.]",
        describe_line_ranges(runs),
        english_list(&placeholders)
    ))
}

/// `normalizeCodeBranchName`: a branch's name, trimmed, without a `refs/heads/` before it.
fn normalize_branch_name(name: &str) -> String {
    let trimmed = crate::caller::js_trim(name);
    trimmed
        .strip_prefix("refs/heads/")
        .unwrap_or(trimmed)
        .to_string()
}

/// `read_code_file`: a file's lines, numbered, on the repository's main branch or the one
/// asked for - or at a commit - with the window asked for, at most 400 lines.
pub(super) async fn read_code_file(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let Some(file_path) = args.string("filePath") else {
        return Err(ToolError::bad_data("filePath is required."));
    };
    let repository = target_repository(read, &args).await?;
    let project_id = Uuid::parse_str(read.project_id())
        .map_err(|_| ToolError::bad_data("The project is not one OneUptime knows."))?;
    let branch = Some(normalize_branch_name(
        args.string("branchName").unwrap_or_default(),
    ))
    .filter(|name| !name.is_empty())
    .or_else(|| {
        repository
            .main_branch_name
            .clone()
            .filter(|name| !name.is_empty())
    })
    .unwrap_or_else(|| "main".to_string());
    let commit_sha = normalize_commit_sha(args.string("commitSha"));
    let full_name = repository.full_name();
    let Some(file) = readers(&read)?
        .code_file(
            project_id,
            &repository,
            &branch,
            file_path,
            commit_sha.as_deref(),
        )
        .await
        .map_err(ToolError::bad_data)?
    else {
        return Err(ToolError::bad_data(format!(
            "No readable file at \"{file_path}\" on branch {branch} of {full_name}. It may not exist, or may be a directory or a binary file. Use search_code to find the exact path."
        )));
    };
    let reference = file.reference.clone();
    let all_lines = split_code_file_lines(&file.content);
    if all_lines.is_empty() {
        return Ok(ToolOutput {
            result: Serialized {
                text: format!(
                    "file: {file_path}\nrepository: {full_name}@{reference}\n\n(this file is empty \u{2014} 0 bytes)"
                ),
                row_count: 0,
                redaction_count: 0,
                is_truncated: false,
            },
            label: format!("{file_path} (empty)"),
            target: None,
        });
    }

    // The window: `aroundLine` is the frame that threw, with the lines either side.
    let count = i64::try_from(all_lines.len()).unwrap_or(i64::MAX);
    let read_line = |key: &str| usize::try_from(args.number(key, 0, 0, count)).unwrap_or(0);
    let mut start_line = read_line("startLine");
    let mut end_line = read_line("endLine");
    let around_line = read_line("aroundLine");
    if start_line == 0 && around_line > 0 {
        start_line = around_line.saturating_sub(DEFAULT_CONTEXT_LINES).max(1);
        // An endLine the caller asked for is never dropped.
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
    // Held to a window rather than refused: a part of the file still answers.
    let requested_end_line = end_line;
    if end_line - start_line + 1 > MAX_LINES_PER_READ {
        end_line = start_line + MAX_LINES_PER_READ - 1;
    }
    let budgeted = lines_within_budget(&all_lines[start_line - 1..end_line], start_line);
    // A private key block shows whole or not at all: a window that cuts one is widened to it.
    let window = widen_to_whole_runs(
        LineRun {
            first: start_line,
            last: start_line + budgeted - 1,
        },
        &private_key_block_lines(&file.content),
    );
    start_line = window.first;
    let selected = &all_lines[window.first - 1..window.last.min(all_lines.len())];
    let actual_end_line = start_line + selected.len() - 1;
    let is_truncated = actual_end_line < requested_end_line;
    let numbered = format_code_lines_with_numbers(selected, start_line);
    let serialized = serialize_text(&numbered, selected.len());

    let header = [
        format!("file: {file_path}"),
        format!("repository: {full_name}@{reference}"),
        format!(
            "showing lines {start_line}-{actual_end_line} of {}",
            count_lines(&file.content)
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
    // The lines whose values were hidden, told before the agent writes anything from them.
    let whole_lines_shown = match serialized.is_truncated {
        true => serialized
            .text
            .rfind('\n')
            .map_or("", |at| &serialized.text[..at]),
        false => serialized.text.as_str(),
    };
    let numbered_lines: Vec<&str> = numbered.split('\n').collect();
    let (runs, placeholders) = lines_with_values_hidden(
        &numbered_lines,
        start_line,
        code_line_prefix_length(start_line + selected.len() - 1),
        whole_lines_shown,
    );
    let values_hidden = describe_values_hidden(&runs, &placeholders)
        .map_or_else(String::new, |note| format!("\n{note}"));
    Ok(ToolOutput {
        result: Serialized {
            text: format!("{header}\n\n{}{footer}{values_hidden}", serialized.text),
            row_count: selected.len(),
            redaction_count: serialized.redaction_count,
            is_truncated: is_truncated || serialized.is_truncated,
        },
        label: format!("{file_path}:{start_line}-{actual_end_line} ({full_name})"),
        target: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_files_lines_are_split_numbered_and_counted_as_node_does() {
        assert_eq!(split_code_file_lines(""), Vec::<&str>::new());
        assert_eq!(split_code_file_lines("a\nb\n"), vec!["a", "b"]);
        assert_eq!(split_code_file_lines("a\n\n"), vec!["a", ""]);
        assert_eq!(count_lines("a\nb\n"), 2);
        assert_eq!(count_lines("a\nb"), 2);
        assert_eq!(
            format_code_lines_with_numbers(&["x", "y"], 9),
            " 9| x\n10| y"
        );
        assert_eq!(code_line_prefix_length(10), 4);
        assert_eq!(normalize_branch_name(" refs/heads/release "), "release");
    }

    #[test]
    fn a_window_never_cuts_a_private_key_block() {
        let runs = [LineRun { first: 3, last: 6 }];
        assert_eq!(
            widen_to_whole_runs(LineRun { first: 4, last: 5 }, &runs),
            LineRun { first: 3, last: 6 }
        );
        assert_eq!(
            widen_to_whole_runs(LineRun { first: 1, last: 4 }, &runs),
            LineRun { first: 1, last: 6 }
        );
        assert_eq!(
            widen_to_whole_runs(LineRun { first: 7, last: 9 }, &runs),
            LineRun { first: 7, last: 9 }
        );
        let content =
            "a\n-----BEGIN RSA PRIVATE KEY-----\nMIIB\n-----END RSA PRIVATE KEY-----\nb\n";
        assert_eq!(
            private_key_block_lines(content),
            vec![LineRun { first: 2, last: 4 }]
        );
    }

    #[test]
    fn the_lines_whose_values_were_hidden_are_said_by_their_numbers() {
        let numbered = [
            "1| host = db",
            "2| password = hunter2hunter2",
            "3| port = 5432",
        ];
        let shown = "1| host = db\n2| password = [redacted]\n3| port = 5432";
        let (runs, placeholders) = lines_with_values_hidden(&numbered, 1, 3, shown);
        assert_eq!(runs, vec![LineRun { first: 2, last: 2 }]);
        assert_eq!(placeholders, vec!["[redacted]"]);
        let note = describe_values_hidden(&runs, &placeholders).unwrap_or_default();
        assert!(note.starts_with(
            "\u{2026} [values that look like secrets or personal data are hidden from you on line 2, as [redacted]."
        ));
        // A placeholder the file holds itself is not one hidden.
        let (runs, _) = lines_with_values_hidden(&["1| x = [redacted]"], 1, 3, "1| x = [redacted]");
        assert!(runs.is_empty());
        assert_eq!(
            describe_line_ranges(&[LineRun { first: 1, last: 3 }, LineRun { first: 7, last: 7 }]),
            "lines 1-3 and 7"
        );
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
            hosted_at: ou_ai::change_code::CodeRepositoryType::Git,
            repository_url: None,
            main_branch_name: None,
            github_app_installation_id: None,
        };
        assert_eq!(
            describe_plain_git_repositories(&[repository]),
            "Infra (acme/infra) is a plain Git repository: OneUptime reads its branches, not its files, so search_code and read_code_file cannot open it. A task in Code still works in it - a Runner clones it - and AI pushes its change on a branch."
        );
    }
}
