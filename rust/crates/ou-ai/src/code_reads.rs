//! The project's connected code, read for OneUptime AI and the MCP server alike (Node's
//! `CodeTools.ts`): `search_code` finds file paths by a part of their name, and `read_code_file`
//! reads a file's lines, numbered (#15686).
//!
//! The trust posture is narrower than the telemetry tools': source is only read, only of the
//! repositories the caller may read whose files OneUptime reads now
//! ([`code_tool_repositories`]) - a GitHub one through the GitHub App installation the project is
//! bound to, a GitLab, Forgejo or Gitea one through its connection, a Git one on Azure DevOps
//! through its file API - and every line goes through the same redaction as telemetry, which
//! a repository's config files are a likelier home for a live credential than a log line is.

use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::Value;
use uuid::Uuid;

use crate::change_code::{code_tool_repositories, CodeToolRepository};
use crate::code_task::RepositoryReaders;
use crate::redaction::{
    private_key_blocks, redaction_placeholders, RedactionOptions, ToolResultSerializer,
};
use crate::setup_actions::words::english_number;
use crate::suspect_commits::normalize_commit_sha;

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
/// The most one result holds, in bytes (the serializer's).
const MAX_PAYLOAD_BYTES: usize = 64 * 1024;

/// Where OneUptime reads code, as the tools tell the agent when it reads none.
const READ_HOSTS: &str = "GitHub, GitLab, Forgejo, Gitea and Azure DevOps repositories are read";

/// What a code tool reads with, and as whom.
#[derive(Clone, Copy)]
pub struct CodeReadContext<'a> {
    /// The app's service, the repositories are read through.
    pub db: &'a PgService,
    /// Who reads: the repositories they may read are the ones the tools see.
    pub props: &'a InteractionProps,
    /// What the repositories' files are read with, when this server reads them.
    pub readers: Option<&'a RepositoryReaders>,
    /// The project.
    pub project_id: Uuid,
}

impl CodeReadContext<'_> {
    fn readers(&self) -> Result<&RepositoryReaders, CodeReadError> {
        self.readers
            .ok_or_else(|| CodeReadError::Said("This server reads no repository's code.".to_string()))
    }
}

/// A code tool's arguments, as it was called: Node's `ToolArgs`.
pub trait CodeToolArguments {
    /// A text, trimmed, when it holds anything (`getString`).
    fn string(&self, key: &str) -> Option<&str>;
    /// A whole number between `min` and `max`: the argument, rounded down, when it is a number
    /// or a text that writes one; else `default` (`getNumber`).
    fn number(&self, key: &str, default: i64, min: i64, max: i64) -> i64;
}

/// JavaScript's `String.prototype.trim`.
fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

impl CodeToolArguments for Value {
    fn string(&self, key: &str) -> Option<&str> {
        self.get(key)
            .and_then(Value::as_str)
            .map(js_trim)
            .filter(|text| !text.is_empty())
    }

    fn number(&self, key: &str, default: i64, min: i64, max: i64) -> i64 {
        let given = match self.get(key) {
            Some(Value::Number(number)) => number.as_f64(),
            Some(Value::String(text)) if !js_trim(text).is_empty() => {
                js_trim(text).parse::<f64>().ok()
            }
            _ => None,
        }
        .filter(|number| number.is_finite());
        match given {
            // Held to the bounds first: a number too large for an i64 is the largest allowed.
            Some(number) => number.floor().clamp(min as f64, max as f64) as i64,
            None => default.clamp(min, max),
        }
    }
}

/// Why a code tool read nothing.
#[derive(Debug)]
pub enum CodeReadError {
    /// The repositories were refused, or could not be read: the store's own error, so whoever
    /// answers can say a refusal as one.
    Store(DbError),
    /// What the agent is told.
    Said(String),
}

impl From<String> for CodeReadError {
    fn from(message: String) -> Self {
        Self::Said(message)
    }
}

impl std::fmt::Display for CodeReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Store(error) => write!(f, "{error}"),
            Self::Said(message) => f.write_str(message),
        }
    }
}

/// What a code tool read, as the agent reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeRead {
    /// The answer.
    pub text: String,
    /// How many paths or lines it shows.
    pub row_count: usize,
    /// How many values the redaction hid.
    pub redaction_count: usize,
    /// Whether it shows less than there is.
    pub is_truncated: bool,
    /// What it was read from, in words.
    pub label: String,
}

/// An id as Node's `ObjectID` takes it: the 8-4-4-4-12 hex form.
fn parse_node_uuid(text: &str) -> Option<Uuid> {
    let well_formed = text.len() == 36
        && text.char_indices().all(|(at, c)| match at {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        });
    well_formed.then(|| Uuid::parse_str(text).ok()).flatten()
}

/// Free text as the serializer writes it (`serializeText`): redacted, held to
/// [`MAX_PAYLOAD_BYTES`], and "(no data found)" when it is empty.
struct Serialized {
    text: String,
    redaction_count: usize,
    is_truncated: bool,
}

fn serialize_text(text: &str) -> Serialized {
    let redacted = ToolResultSerializer::redact_and_omit_embedded_data(
        text,
        RedactionOptions {
            keep_security_observables: false,
        },
    );
    let is_truncated = redacted.text.len() > MAX_PAYLOAD_BYTES;
    let text = if is_truncated {
        format!(
            "{}\u{2026} [payload truncated]",
            String::from_utf8_lossy(&redacted.text.as_bytes()[..MAX_PAYLOAD_BYTES])
        )
    } else if redacted.text.is_empty() {
        "(no data found)".to_owned()
    } else {
        redacted.text
    };
    Serialized {
        text,
        redaction_count: redacted.redaction_count,
        is_truncated,
    }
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

/// `resolveTargetRepository`: the one repository a call acts on - the one `repositoryId` names,
/// or the project's only readable one. Several is a mistake the agent fixes by naming one, never
/// a guess.
async fn target_repository(
    ctx: &CodeReadContext<'_>,
    args: &dyn CodeToolArguments,
) -> Result<CodeToolRepository, CodeReadError> {
    let project_id = ctx.project_id;
    let requested = args.string("repositoryId");
    // An id that is none matches no repository of the project.
    let requested_id = requested.map(|id| parse_node_uuid(id).unwrap_or(Uuid::nil()));
    let found = code_tool_repositories(ctx.db, project_id, ctx.props, requested_id)
        .await
        .map_err(CodeReadError::Store)?;
    let mut readable = found.readable;
    if readable.is_empty() {
        return Err(CodeReadError::Said(match (requested, found.plain_git.is_empty()) {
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
        return Err(CodeReadError::Said(format!(
            "This project has several repositories, so repositoryId is required. Choose one of: {}.",
            names.join(", ")
        )));
    }
    Ok(readable.remove(0))
}

/// `search_code`: the file paths of the repository that hold `query`, the shortest first.
pub async fn search_code(
    ctx: &CodeReadContext<'_>,
    args: &dyn CodeToolArguments,
) -> Result<CodeRead, CodeReadError> {
    let Some(query) = args.string("query") else {
        return Err(CodeReadError::Said(
            "query is required \u{2014} pass part of a file or directory name to match.".to_string(),
        ));
    };
    let limit = usize::try_from(args.number("limit", 20, 1, MAX_SEARCH_RESULTS)).unwrap_or(20);
    let repository = target_repository(ctx, args).await?;
    let paths = ctx.readers()?.code_tree(ctx.project_id, &repository).await?;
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
    Ok(CodeRead {
        text,
        row_count: shown.len(),
        redaction_count: 0,
        is_truncated,
        label: format!(
            "Code search \"{query}\" in {full_name} ({} of {})",
            english_number(i64::try_from(shown.len()).unwrap_or(i64::MAX)),
            english_number(i64::try_from(matches.len()).unwrap_or(i64::MAX))
        ),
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
    let trimmed = js_trim(name);
    trimmed
        .strip_prefix("refs/heads/")
        .unwrap_or(trimmed)
        .to_string()
}

/// `read_code_file`: a file's lines, numbered, on the repository's main branch or the one
/// asked for - or at a commit - with the window asked for, at most 400 lines.
pub async fn read_code_file(
    ctx: &CodeReadContext<'_>,
    args: &dyn CodeToolArguments,
) -> Result<CodeRead, CodeReadError> {
    let Some(file_path) = args.string("filePath") else {
        return Err(CodeReadError::Said("filePath is required.".to_string()));
    };
    let repository = target_repository(ctx, args).await?;
    let project_id = ctx.project_id;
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
    let Some(file) = ctx
        .readers()?
        .code_file(
            project_id,
            &repository,
            &branch,
            file_path,
            commit_sha.as_deref(),
        )
        .await?
    else {
        return Err(CodeReadError::Said(format!(
            "No readable file at \"{file_path}\" on branch {branch} of {full_name}. It may not exist, or may be a directory or a binary file. Use search_code to find the exact path."
        )));
    };
    let reference = file.reference.clone();
    let all_lines = split_code_file_lines(&file.content);
    if all_lines.is_empty() {
        return Ok(CodeRead {
            text: format!(
                "file: {file_path}\nrepository: {full_name}@{reference}\n\n(this file is empty \u{2014} 0 bytes)"
            ),
            row_count: 0,
            redaction_count: 0,
            is_truncated: false,
            label: format!("{file_path} (empty)"),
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
    let serialized = serialize_text(&numbered);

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
    Ok(CodeRead {
        text: format!("{header}\n\n{}{footer}{values_hidden}", serialized.text),
        row_count: selected.len(),
        redaction_count: serialized.redaction_count,
        is_truncated: is_truncated || serialized.is_truncated,
        label: format!("{file_path}:{start_line}-{actual_end_line} ({full_name})"),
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
            hosted_at: crate::change_code::CodeRepositoryType::Git,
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
