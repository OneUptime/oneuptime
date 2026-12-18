//! WHAT PRODUCTION SAYS ABOUT THE CODE A PULL REQUEST CHANGES (Node's `ProductionReviewFindings`).
//!
//! The change's files, lines and functions ([`super::diff`]) matched against what production
//! reports of the same code:
//!
//! - EXCEPTIONS whose stack trace runs through a changed file - at a line the change touches,
//!   in a function it changes, or anywhere in the file - with how often they were thrown in the
//!   last week;
//! - OPERATIONS that run the changed code: their spans name a changed file or function (code
//!   attributes), they serve a route the change edits, or they are named after a function it
//!   changes - with how busy, how often failing and how slow they are;
//! - HOT FUNCTIONS: functions of the changed files that take a share of their service's
//!   profile;
//! - INCIDENTS open on the services the change runs in, or whose root cause, remediation or
//!   postmortem names a changed file or function;
//! - DEPLOYS of those services OneUptime suspects;
//! - the SLO ERROR BUDGET of those services, when an SLO is frozen or burns fast
//!   ([`crate::slo_budget`]), and whether the pull request is a fix a freeze lets through.
//!
//! Paths are matched from their end, as the repository resolution matches a stack frame
//! ([`match_changed_file`]): production names `/app/src/x.ts`, the repository
//! `services/billing/src/x.ts`. And production runs the code BEFORE this change, so a stack
//! frame's line is compared with the base lines the change touches.
//!
//! What a report keeps is aggregate and names code: an exception's type, an operation's name
//! (with the ids, addresses and numbers in it masked, as an exception's fingerprint masks
//! them), a function, a path, counts, rates and shares. Never an exception's message, a log
//! line, an attribute's value or an incident's text.
//!
//! And the commits OneUptime suspects of the exceptions and hot functions, read from the
//! repository's history on its host when a [`CommitReader`] is given ([`crate::suspect_commits`]).
//!
//! Nothing uses the findings yet: production reviews keep refusing (#14464).

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use futures::future::join_all;
use ou_db_ch::statement::{ChParamType, Statement};
use ou_db_ch::{ClickHouseClient, QuerySettings};
use ou_telemetry::exception::normalize_exception_text;
use ou_telemetry::source_maps::{max_bytes_per_resolve, ResolvedStackFrame};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::diff::{
    changed_function_names, is_line_in_ranges, match_changed_file, ChangedCode, ChangedCodeFile,
};
use super::limits::{PRODUCTION_REVIEW_LIMITS, PRODUCTION_REVIEW_WINDOWS};
use super::report::{
    ProductionReviewDeployJson, ProductionReviewExceptionJson,
    ProductionReviewExceptionSuspectCommitJson, ProductionReviewFrozenSloJson,
    ProductionReviewHotFunctionJson, ProductionReviewIncidentJson, ProductionReviewIncidentsJson,
    ProductionReviewOperationJson, ProductionReviewOperationMatch, ProductionReviewSection,
    ProductionReviewServiceJson, ProductionReviewSloBudgetJson,
    ProductionReviewSloFreezeCheckEnforcement, ProductionReviewSuspectCommitJson,
    ProductionReviewWhere,
};
use super::repository_profile::{
    RepositoryProductionProfile, ServiceOperation, ServiceTraffic, SuspectDeploy,
};
use crate::code_fix::telemetry_scope::ScopedService;
use crate::code_task::stack_repository::{candidate_paths, paths_with_line_number};
use crate::code_task::{utf16_len, utf16_prefix};
use crate::insight_scan::exception_text::sanitize_stack_trace;
use crate::insight_scan::exceptions::group_fingerprints;
use crate::service_knowledge::resolved_incident_state_ids;
use crate::slo_budget::{
    check_for_services, classify_pull_request, round_to_hundredths, EvaluatedSloSummary,
    PullRequestClassificationInput, SloBudgetCheckQueryOptions, SloErrorBudgetEvaluation,
};
use crate::stack_frame_enricher::{enrich_batch, strip_query_and_hash, EnrichInput};
use crate::suspect_commits::{
    attribute_from_code_host, AttributionInput, AttributionTarget, CommitReader,
    RankedSuspectCommit,
};
use crate::untrusted_line;

/// The exception groups read for each changed file's name (`EXCEPTION_GROUPS_PER_FILE`).
const EXCEPTION_GROUPS_PER_FILE: i64 = 25;
/// The groups of services with source maps read beside them (`SOURCE_MAPPED_EXCEPTION_GROUPS_LIMIT`).
const SOURCE_MAPPED_EXCEPTION_GROUPS_LIMIT: i64 = 50;
/// The changed files' names searched for in stack traces (`MAX_FILE_NAMES_SEARCHED`).
const MAX_FILE_NAMES_SEARCHED: usize = 20;
/// How long the check of which services have source maps may take (`DEFAULT_ENRICH_TIMEOUT_MS`).
const SOURCE_MAP_PRESENCE_TIMEOUT: Duration = Duration::from_millis(3_000);
/// The files of a script, whose traces a release's source maps may resolve
/// (`SOURCE_MAPPED_FILE_EXTENSIONS`).
const SOURCE_MAPPED_FILE_EXTENSIONS: [&str; 10] = [
    "js", "mjs", "cjs", "jsx", "ts", "tsx", "mts", "cts", "vue", "svelte",
];
/// The incidents read (`MAX_INCIDENTS_READ`).
const MAX_INCIDENTS_READ: i64 = 50;
/// The lines of a stack trace read, and the longest line (`MAX_STACK_TRACE_LINES`,
/// `MAX_STACK_TRACE_LINE_LENGTH`).
const MAX_STACK_TRACE_LINES: usize = 200;
const MAX_STACK_TRACE_LINE_LENGTH: usize = 2000;
/// The longest incident text read for what it names (`MAX_INCIDENT_TEXT_READ`).
const MAX_INCIDENT_TEXT_READ: usize = 20_000;
/// A function name shorter than this is too common to match by name alone
/// (`MIN_MATCHED_NAME_LENGTH`).
const MIN_MATCHED_NAME_LENGTH: usize = 4;
/// How long the occurrence counts may take before the totals are shown instead
/// (`OCCURRENCE_COUNT_TIMEOUT_MS`).
const OCCURRENCE_COUNT_TIMEOUT: Duration = Duration::from_secs(20);
/// The longest an operation's name is read before it is masked.
const MAX_OPERATION_NAME_READ: usize = 1000;
/// The commits a review names at most, and how long finding them may take
/// (`MAX_SUSPECT_COMMITS_IN_REVIEW`, `SUSPECT_COMMIT_ATTRIBUTION_BUDGET_MS`).
const MAX_SUSPECT_COMMITS_IN_REVIEW: usize = 3;
const SUSPECT_COMMIT_ATTRIBUTION_BUDGET: Duration = Duration::from_millis(4_000);

/// What a pull request says of itself, read for whether it is a fix a deploy freeze lets
/// through (`ProductionReviewPullRequestMetadataInput`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullRequestMetadata {
    pub title: Option<String>,
    pub branch_name: Option<String>,
    pub labels: Vec<String>,
    pub body: Option<String>,
}

/// What the findings are read for (`ProductionReviewFindingsInput`).
#[derive(Clone, Copy)]
pub struct FindingsInput<'a> {
    pub project_id: Uuid,
    pub changed: &'a ChangedCode,
    /// Every service the repository serves.
    pub services: &'a [ScopedService],
    /// Those the changed files are under ([`super::scope::touched_services`]).
    pub touched: &'a [ScopedService],
    pub profile: &'a RepositoryProductionProfile,
    pub now: DateTime<Utc>,
    /// The repository's history on its host, for the commits OneUptime suspects; none reads
    /// none.
    pub commit_reader: Option<&'a dyn CommitReader>,
    /// The commit and the branch the pull request is based on, which the history is read at.
    pub base_commit_sha: Option<&'a str>,
    pub base_ref_name: Option<&'a str>,
    /// The pull request, for whether it is a fix an SLO's deploy freeze lets through.
    pub pull_request: Option<&'a PullRequestMetadata>,
    /// Whether the repository or the pull request opts the check into failing on a freeze
    /// ([`crate::slo_budget::resolve_slo_freeze_check_enforcement`]).
    pub slo_freeze_check_enforcement: Option<ProductionReviewSloFreezeCheckEnforcement>,
}

/// The history reader is not printed.
impl std::fmt::Debug for FindingsInput<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FindingsInput")
            .field("project_id", &self.project_id)
            .field("reads_history", &self.commit_reader.is_some())
            .finish_non_exhaustive()
    }
}

/// What production says about the change (`ProductionReviewFindingsResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct Findings {
    pub services: Vec<ProductionReviewServiceJson>,
    pub exceptions: Vec<ProductionReviewExceptionJson>,
    pub operations: Vec<ProductionReviewOperationJson>,
    pub hot_functions: Vec<ProductionReviewHotFunctionJson>,
    pub incidents: ProductionReviewIncidentsJson,
    pub suspect_deploys: Vec<ProductionReviewDeployJson>,
    /// The SLO error budget of the services the change runs in, when an SLO of theirs is frozen
    /// or burns fast.
    pub slo_error_budget: Option<ProductionReviewSloBudgetJson>,
    /// The commits OneUptime suspects of the exceptions and hot functions, when the history was
    /// read.
    pub suspect_commits: Vec<ProductionReviewSuspectCommitJson>,
    /// The parts that could not be read.
    pub unread_sections: Vec<ProductionReviewSection>,
}

/// Where a stack trace runs through the change, at its closest (`ExceptionFrameMatch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExceptionFrameMatch<'a> {
    pub file: &'a ChangedCodeFile,
    pub path: String,
    pub line: Option<u32>,
    pub function_name: Option<String>,
    pub where_: ProductionReviewWhere,
}

/// JavaScript's `String.prototype.trim`.
fn js_trim(text: &str) -> &str {
    text.trim_matches(crate::llm::is_js_white_space)
}

/// A line of text telemetry sent, on one line, redacted and held to `max_length`
/// (`boundedLine`, of Node's `CodeAgentTelemetryTools`).
pub fn bounded_line(text: &str, max_length: usize) -> String {
    untrusted_line(utf16_prefix(text, max_length * 4), max_length)
}

/// A character of an identifier: a letter, a digit, `_` or `$` (`isIdentifierCharacter`).
fn is_identifier_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_' || character == '$'
}

/// Whether `text` holds `word` as a whole identifier (`containsIdentifier`).
pub fn contains_identifier(text: &str, word: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    text.match_indices(word).any(|(at, _)| {
        let before = text.get(..at).and_then(|before| before.chars().next_back());
        let after = text
            .get(at + word.len()..)
            .and_then(|after| after.chars().next());
        !before.is_some_and(is_identifier_character) && !after.is_some_and(is_identifier_character)
    })
}

/// A frame line without its file locations - the paths with a line number and a quoted file
/// (Python's `File "..."`) - so a function's name is looked for where a frame names its
/// function, never in a file name that happens to spell it (`withoutFileLocations`).
pub fn without_file_locations(line: &str) -> String {
    let mut text = line.to_string();
    for location in paths_with_line_number(line) {
        text = text.split(location).collect::<Vec<_>>().join(" ");
    }
    let mut kept = String::new();
    let mut rest = text.as_str();
    loop {
        let Some(open) = rest.find('"') else {
            kept.push_str(rest);
            break;
        };
        let Some(close) = rest.get(open + 1..).and_then(|after| after.find('"')) else {
            kept.push_str(rest);
            break;
        };
        kept.push_str(rest.get(..open).unwrap_or_default());
        kept.push(' ');
        rest = rest.get(open + 1 + close + 1..).unwrap_or_default();
    }
    kept
}

/// The digits at the start of `text`, at most nine, as a number above zero
/// (`readLineNumber`).
fn read_line_number(text: &str) -> Option<u32> {
    let digits: String = text
        .chars()
        .take_while(char::is_ascii_digit)
        .take(9)
        .collect();
    digits.parse::<u32>().ok().filter(|value| *value > 0)
}

/// The line a frame names for a path in it (`readFrameLine`): `path:42` (V8, Ruby, Go, Java)
/// or Python's `File "path", line 42`.
pub fn read_frame_line(frame_line: &str, raw_path: &str) -> Option<u32> {
    let at = frame_line.find(raw_path)?;
    let after = frame_line.get(at + raw_path.len()..)?;
    if let Some(number) = after.strip_prefix(':') {
        return read_line_number(number);
    }
    let python = after.find(", line ")?;
    if python > 2 {
        return None;
    }
    read_line_number(after.get(python + ", line ".len()..)?)
}

/// Whether what is left of a frame line once its file is taken out is only the file's line
/// and an offset - `:80 +0x1b`, Go's - so the function is on the line before
/// (`isFileAndOffsetOnly`).
pub fn is_file_and_offset_only(frame_text: &str) -> bool {
    let mut rest = js_trim(frame_text);
    if let Some(after) = rest.strip_prefix(':') {
        rest = js_trim(after.trim_start_matches(|character: char| character.is_ascii_digit()));
    }
    rest.is_empty() || rest.starts_with("+0x")
}

/// The raw paths a frame line names: Python's quoted file, and `path:line` ones
/// (`readFramePaths`).
fn read_frame_paths(frame_line: &str) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    if let Some(start) = frame_line.find("File \"") {
        let after = frame_line.get(start + 6..).unwrap_or_default();
        if let Some(close) = after.find('"') {
            paths.push(after.get(..close).unwrap_or_default().to_string());
        }
    }
    for path in paths_with_line_number(frame_line) {
        if !paths.iter().any(|known| known == path) {
            paths.push(path.to_string());
        }
    }
    paths
}

/// Where in the change a frame at `line` in `function_name` of `file` is.
fn where_of(
    line: Option<u32>,
    has_function: bool,
    file: &ChangedCodeFile,
) -> ProductionReviewWhere {
    if line.is_some_and(|line| is_line_in_ranges(line, &file.base_lines)) {
        ProductionReviewWhere::ChangedLine
    } else if has_function {
        ProductionReviewWhere::ChangedFunction
    } else {
        ProductionReviewWhere::ChangedFile
    }
}

/// Keeps `found` when it is closer than `best`; whether it is at a changed line.
fn keep_closer<'a>(
    best: &mut Option<ExceptionFrameMatch<'a>>,
    found: ExceptionFrameMatch<'a>,
) -> bool {
    if best
        .as_ref()
        .is_none_or(|kept| found.where_.rank() < kept.where_.rank())
    {
        *best = Some(found);
    }
    best.as_ref()
        .is_some_and(|kept| kept.where_ == ProductionReviewWhere::ChangedLine)
}

/// Source-map-resolved frames matched against the change's files, base lines and functions,
/// the closest match kept (`matchResolvedExceptionFrames`).
pub fn match_resolved_exception_frames<'a>(
    frames: &[ResolvedStackFrame],
    changed: &'a ChangedCode,
) -> Option<ExceptionFrameMatch<'a>> {
    let mut best: Option<ExceptionFrameMatch<'a>> = None;
    for frame in frames.iter().take(MAX_STACK_TRACE_LINES) {
        let original = frame
            .original_file_name
            .as_deref()
            .filter(|name| frame.resolved && !name.is_empty());
        let raw_path = original.map_or(frame.file_name.as_str(), strip_query_and_hash);
        if raw_path.is_empty() {
            continue;
        }
        let Some(found) = match_changed_file(raw_path, &changed.files) else {
            continue;
        };
        let line = if original.is_some() {
            frame.original_line_number.filter(|line| *line > 0)
        } else {
            Some(frame.line_number).filter(|line| *line > 0)
        };
        let candidate = original
            .and(frame.original_function_name.as_deref())
            .filter(|name| !name.is_empty())
            .unwrap_or(&frame.function_name);
        let last = last_name_segment(candidate);
        let function_name = (!candidate.is_empty())
            .then(|| {
                found
                    .file
                    .function_names
                    .iter()
                    .find(|name| **name == last || contains_identifier(candidate, name))
            })
            .flatten()
            .cloned();
        let where_ = where_of(line, function_name.is_some(), found.file);
        let is_closest = keep_closer(
            &mut best,
            ExceptionFrameMatch {
                file: found.file,
                path: found.file.path.clone(),
                line,
                function_name,
                where_,
            },
        );
        if is_closest {
            return best;
        }
    }
    best
}

/// Where a stack trace runs through the change, at its closest (`matchExceptionFrames`): a
/// frame at a base line the change touches, else one in a function it changes, else one
/// anywhere in a changed file - the topmost of its kind. None when no frame runs through a
/// changed file. Read line by line, a few hundred lines at most. Frames resolved through source
/// maps, when given, are matched first, and the closer match wins.
pub fn match_exception_frames<'a>(
    stack_trace: &str,
    changed: &'a ChangedCode,
    resolved_frames: Option<&[ResolvedStackFrame]>,
) -> Option<ExceptionFrameMatch<'a>> {
    let mut best = resolved_frames
        .filter(|frames| !frames.is_empty())
        .and_then(|frames| match_resolved_exception_frames(frames, changed));
    if best
        .as_ref()
        .is_some_and(|kept| kept.where_ == ProductionReviewWhere::ChangedLine)
    {
        return best;
    }
    let lines: Vec<&str> = stack_trace
        .split('\n')
        .take(MAX_STACK_TRACE_LINES)
        .map(|line| utf16_prefix(line, MAX_STACK_TRACE_LINE_LENGTH))
        .collect();
    for (index, line) in lines.iter().enumerate() {
        if candidate_paths(line).is_empty() {
            continue;
        }
        for raw_path in read_frame_paths(line) {
            let Some(found) = match_changed_file(&raw_path, &changed.files) else {
                continue;
            };
            let line_number = read_frame_line(line, &raw_path);
            // The function a frame runs in is on its own line - or, for Go, whose file line
            // holds nothing but the file and an offset, on the line before it.
            let frame_text = without_file_locations(line);
            let is_file_only_line = is_file_and_offset_only(&frame_text);
            let previous_text = match index.checked_sub(1).and_then(|before| lines.get(before)) {
                Some(previous) if is_file_only_line => without_file_locations(previous),
                _ => String::new(),
            };
            let function_name = found
                .file
                .function_names
                .iter()
                .find(|name| {
                    contains_identifier(&frame_text, name)
                        || (is_file_only_line && contains_identifier(&previous_text, name))
                })
                .cloned();
            let where_ = where_of(line_number, function_name.is_some(), found.file);
            let is_closest = keep_closer(
                &mut best,
                ExceptionFrameMatch {
                    file: found.file,
                    path: found.file.path.clone(),
                    line: line_number,
                    function_name,
                    where_,
                },
            );
            if is_closest {
                return best;
            }
        }
    }
    best
}

/// Whether an operation's name serves the route: the route stands in it as a whole path -
/// after the start or a space, and before the end, a space, a `?` or a `(` - so `/orders` is
/// not `/orders/:id` (`operationServesRoute`).
pub fn operation_serves_route(name: &str, route: &str) -> bool {
    if route.is_empty() {
        return false;
    }
    name.match_indices(route).any(|(at, _)| {
        let before = name.get(..at).and_then(|before| before.chars().next_back());
        let after = name
            .get(at + route.len()..)
            .and_then(|after| after.chars().next());
        before.is_none_or(|character| character == ' ')
            && after.is_none_or(|character| matches!(character, ' ' | '?' | '('))
    })
}

/// The last identifier of a qualified name: `Billing.charge` is `charge`, `charge()` too
/// (`lastNameSegment`).
pub fn last_name_segment(name: &str) -> &str {
    let mut end = name.len();
    while name.get(..end).is_some_and(|head| head.ends_with(')')) {
        let Some(open) = name.get(..end - 1).and_then(|head| head.rfind('(')) else {
            break;
        };
        end = open;
    }
    let trimmed = name.get(..end).unwrap_or_default();
    let start = trimmed
        .char_indices()
        .rev()
        .take_while(|(_, character)| is_identifier_character(*character))
        .last()
        .map_or(trimmed.len(), |(at, _)| at);
    trimmed.get(start..).unwrap_or_default()
}

/// A span's name as a report keeps it: ids, addresses and numbers masked
/// (`maskOperationName`).
pub fn mask_operation_name(name: &str) -> String {
    bounded_line(
        &normalize_exception_text(utf16_prefix(name, MAX_OPERATION_NAME_READ)),
        PRODUCTION_REVIEW_LIMITS.max_name_length,
    )
}

/// Rounded to `digits` places as `Math.round(x * 10^digits) / 10^digits` rounds.
fn round_to(value: f64, digits: i32) -> f64 {
    let scale = 10f64.powi(digits);
    (value * scale + 0.5).floor() / scale
}

/// The services the change runs in, with their traffic (`describeServices`).
pub fn describe_services(
    service_ids: &[Uuid],
    services_by_id: &HashMap<Uuid, &ScopedService>,
    traffic: &[ServiceTraffic],
) -> Vec<ProductionReviewServiceJson> {
    service_ids
        .iter()
        .take(PRODUCTION_REVIEW_LIMITS.max_services)
        .map(|id| {
            let traffic = traffic.iter().find(|entry| entry.service_id == *id);
            ProductionReviewServiceJson {
                id: id.to_string(),
                name: services_by_id
                    .get(id)
                    .map(|service| service.name.clone())
                    .unwrap_or_default(),
                request_count: traffic.map(|entry| entry.count),
                p99_ms: traffic.map(|entry| entry.p99_ms),
            }
        })
        .collect()
}

/// The operations that run the changed code, each found once - by its code attributes before a
/// route, before its name - the busiest first (`matchOperations`).
pub fn match_operations(
    changed: &ChangedCode,
    profile: &RepositoryProductionProfile,
    services_by_id: &HashMap<Uuid, &ScopedService>,
) -> Vec<ProductionReviewOperationJson> {
    let mut found: Vec<((Uuid, String), ProductionReviewOperationJson)> = Vec::new();
    let operations_by_key: HashMap<(Uuid, &str), &ServiceOperation> = profile
        .operations
        .iter()
        .map(|operation| ((operation.service_id, operation.name.as_str()), operation))
        .collect();
    let changed_functions: Vec<String> = changed_function_names(changed)
        .into_iter()
        .filter(|name| utf16_len(name) >= MIN_MATCHED_NAME_LENGTH)
        .collect();
    let mut add = |operation: &ServiceOperation,
                   matched_by: ProductionReviewOperationMatch,
                   path: Option<&str>,
                   function_name: Option<&str>| {
        let Some(service) = services_by_id.get(&operation.service_id) else {
            return;
        };
        let key = (operation.service_id, operation.name.clone());
        let existing = found.iter().position(|(known, _)| *known == key);
        if existing
            .and_then(|index| found.get(index))
            .is_some_and(|(_, kept)| kept.matched_by.rank() <= matched_by.rank())
        {
            return;
        }
        let json = ProductionReviewOperationJson {
            name: mask_operation_name(&operation.name),
            service_id: operation.service_id.to_string(),
            service_name: service.name.clone(),
            path: path.map(ToString::to_string),
            function_name: function_name
                .map(|name| bounded_line(name, PRODUCTION_REVIEW_LIMITS.max_name_length)),
            matched_by,
            request_count: operation.count,
            error_count: operation.error_count,
            p95_ms: operation.p95_ms,
        };
        match existing.and_then(|index| found.get_mut(index)) {
            Some((_, kept)) => *kept = json,
            None => found.push((key, json)),
        }
    };
    // Spans that say which file or function they were started in.
    for location in &profile.code_locations {
        let Some(operation) = operations_by_key.get(&(location.service_id, location.name.as_str()))
        else {
            continue;
        };
        let file_match = (!location.file_path.is_empty())
            .then(|| match_changed_file(&location.file_path, &changed.files))
            .flatten();
        let function_name = last_name_segment(&location.function_name);
        if let Some(file_match) = file_match {
            let is_changed = file_match
                .file
                .function_names
                .iter()
                .any(|name| name == function_name);
            add(
                operation,
                ProductionReviewOperationMatch::CodeAttribute,
                Some(&file_match.file.path),
                is_changed.then_some(function_name),
            );
        } else if location.file_path.is_empty()
            && !function_name.is_empty()
            && changed_functions.iter().any(|name| name == function_name)
        {
            add(
                operation,
                ProductionReviewOperationMatch::CodeAttribute,
                None,
                Some(function_name),
            );
        }
    }
    // Operations that serve a route the change edits.
    for file in &changed.files {
        for route in &file.routes {
            for operation in &profile.operations {
                if operation_serves_route(&operation.name, route) {
                    add(
                        operation,
                        ProductionReviewOperationMatch::Route,
                        Some(&file.path),
                        None,
                    );
                }
            }
        }
    }
    // Operations named after a function the change edits.
    if !changed_functions.is_empty() {
        for operation in &profile.operations {
            let whole = js_trim(&operation.name);
            let name = last_name_segment(whole);
            let is_named_after = utf16_len(name) >= MIN_MATCHED_NAME_LENGTH
                && changed_functions.iter().any(|changed| changed == name)
                && (whole == name
                    || whole.ends_with(&format!(".{name}"))
                    || whole.ends_with(&format!("::{name}")));
            if is_named_after {
                add(
                    operation,
                    ProductionReviewOperationMatch::FunctionName,
                    None,
                    Some(name),
                );
            }
        }
    }
    let mut operations: Vec<ProductionReviewOperationJson> =
        found.into_iter().map(|(_, operation)| operation).collect();
    operations.sort_by_key(|operation| std::cmp::Reverse(operation.request_count));
    operations.truncate(PRODUCTION_REVIEW_LIMITS.max_operations);
    operations
}

/// The functions of the changed files that take a share of their service's profile worth a
/// reviewer's attention, the changed functions first, then the largest
/// (`matchHotFunctions`).
pub fn match_hot_functions(
    changed: &ChangedCode,
    profile: &RepositoryProductionProfile,
    services_by_id: &HashMap<Uuid, &ScopedService>,
) -> Vec<ProductionReviewHotFunctionJson> {
    let mut seen: HashSet<(Uuid, String, String)> = HashSet::new();
    let mut found: Vec<ProductionReviewHotFunctionJson> = Vec::new();
    for profiled in &profile.functions {
        if profiled.total_percent < PRODUCTION_REVIEW_LIMITS.min_hot_function_percent {
            continue;
        }
        let Some(service) = services_by_id.get(&profiled.service_id) else {
            continue;
        };
        let Some(file_match) = match_changed_file(&profiled.file_name, &changed.files) else {
            continue;
        };
        let name = last_name_segment(&profiled.function_name);
        let function_name = bounded_line(
            &profiled.function_name,
            PRODUCTION_REVIEW_LIMITS.max_name_length,
        );
        let key = (
            service.id,
            file_match.file.path.clone(),
            function_name.clone(),
        );
        if !seen.insert(key) {
            continue;
        }
        found.push(ProductionReviewHotFunctionJson {
            function_name,
            path: file_match.file.path.clone(),
            service_id: service.id.to_string(),
            service_name: service.name.clone(),
            total_percent: round_to(profiled.total_percent, 1),
            self_percent: round_to(profiled.self_percent, 1),
            is_changed_function: !name.is_empty()
                && file_match
                    .file
                    .function_names
                    .iter()
                    .any(|known| known == name),
            profile_kind: bounded_line(&profiled.kind, 40),
        });
    }
    found.sort_by(|a, b| {
        b.is_changed_function.cmp(&a.is_changed_function).then(
            b.total_percent
                .partial_cmp(&a.total_percent)
                .unwrap_or(std::cmp::Ordering::Equal),
        )
    });
    found.truncate(PRODUCTION_REVIEW_LIMITS.max_hot_functions);
    found
}

/// The deploys OneUptime suspects, of the services the change runs in (`pickDeploys`).
pub fn pick_deploys(
    deploys: &[SuspectDeploy],
    service_ids: &[Uuid],
    services_by_id: &HashMap<Uuid, &ScopedService>,
) -> Vec<ProductionReviewDeployJson> {
    deploys
        .iter()
        .filter(|deploy| service_ids.contains(&deploy.service_id))
        .take(PRODUCTION_REVIEW_LIMITS.max_suspect_deploys)
        .map(|deploy| ProductionReviewDeployJson {
            service_id: deploy.service_id.to_string(),
            service_name: services_by_id
                .get(&deploy.service_id)
                .map(|service| service.name.clone())
                .unwrap_or_default(),
            at: deploy.at.clone(),
            version: deploy
                .version
                .as_deref()
                .map(|version| bounded_line(version, 60)),
            impact: bounded_line(&deploy.impact, 300),
        })
        .collect()
}

/// The changed file or function an incident's text names, or none (`findMention`): a file by
/// its path, or by its name when that name is long enough to mean one file (`charge.ts`, not
/// `a.go`); a function by its name, as a whole word.
pub fn find_mention(texts: &[Option<&str>], changed: &ChangedCode) -> Option<String> {
    let texts: Vec<&str> = texts
        .iter()
        .flatten()
        .filter(|text| !text.is_empty())
        .map(|text| utf16_prefix(text, MAX_INCIDENT_TEXT_READ))
        .collect();
    if texts.is_empty() {
        return None;
    }
    let lowered: Vec<String> = texts.iter().map(|text| text.to_lowercase()).collect();
    for file in &changed.files {
        let name = file.path.rsplit('/').next().unwrap_or(&file.path);
        let (path, name_lower) = (file.path.to_lowercase(), name.to_lowercase());
        let is_named = lowered.iter().any(|text| {
            text.contains(&path) || (utf16_len(name) >= 8 && text.contains(&name_lower))
        });
        if is_named {
            return Some(file.path.clone());
        }
    }
    changed_function_names(changed)
        .into_iter()
        .filter(|name| utf16_len(name) >= 6)
        .find(|name| texts.iter().any(|text| contains_identifier(text, name)))
        .map(|name| format!("{name}()"))
}

/// The commits most likely to have put the exceptions and the hot functions where they are,
/// read from the repository's history at the pull request's base (`attributeSuspectCommits`),
/// each exception marked with the top one that touched its file or line. Never fails: a history
/// that cannot be read leaves the findings as they are.
pub async fn attribute_suspect_commits(
    reader: &dyn CommitReader,
    exceptions: &mut [ProductionReviewExceptionJson],
    hot_functions: &[ProductionReviewHotFunctionJson],
    base_commit_sha: Option<&str>,
    base_ref_name: Option<&str>,
    now: DateTime<Utc>,
) -> Vec<ProductionReviewSuspectCommitJson> {
    let mut targets: Vec<AttributionTarget> = Vec::new();
    for (index, exception) in exceptions.iter().enumerate() {
        if exception.path.is_empty() {
            continue;
        }
        targets.push(AttributionTarget {
            file_path: exception.path.clone(),
            line_number: exception.line,
            function_name: exception.function_name.clone(),
            frame_index: Some(index),
        });
    }
    for hot in hot_functions {
        if hot.path.is_empty() {
            continue;
        }
        targets.push(AttributionTarget {
            file_path: hot.path.clone(),
            line_number: None,
            function_name: Some(hot.function_name.clone()).filter(|name| !name.is_empty()),
            frame_index: None,
        });
    }
    if targets.is_empty() {
        return Vec::new();
    }
    let result = attribute_from_code_host(
        &AttributionInput {
            targets: &targets,
            commit_sha: base_commit_sha,
            fallback_ref: base_ref_name,
            reference_time: Some(now),
            max_results: Some(MAX_SUSPECT_COMMITS_IN_REVIEW),
            budget: Some(SUSPECT_COMMIT_ATTRIBUTION_BUDGET),
            ..AttributionInput::default()
        },
        reader,
    )
    .await;
    if result.suspect_commits.is_empty() {
        return Vec::new();
    }
    for exception in exceptions.iter_mut() {
        let path = exception.path.to_lowercase();
        let touches = |commit: &&RankedSuspectCommit, with_line: bool| {
            commit.matched_frames.iter().any(|frame| {
                frame.file_path.to_lowercase() == path
                    && (!with_line
                        || exception.line.is_none()
                        || frame.line_number.is_none()
                        || frame.line_number == exception.line)
            })
        };
        let matching = result
            .suspect_commits
            .iter()
            .find(|commit| touches(commit, true))
            .or_else(|| {
                result
                    .suspect_commits
                    .iter()
                    .find(|commit| touches(commit, false))
            });
        if let Some(commit) = matching {
            let precision = commit
                .matched_frames
                .iter()
                .find(|frame| frame.file_path.to_lowercase() == path)
                .map_or(commit.best_precision, |frame| frame.precision);
            exception.suspect_commit = Some(ProductionReviewExceptionSuspectCommitJson {
                sha: commit.sha.clone(),
                short_sha: commit.short_sha.clone(),
                author: commit.author.clone(),
                subject: commit.subject.clone(),
                pull_request_number: commit.pull_request_numbers.first().copied(),
                precision: precision.as_str().to_string(),
            });
        }
    }
    result
        .suspect_commits
        .iter()
        .map(|commit| {
            let mut matched_files: Vec<String> = Vec::new();
            for frame in &commit.matched_frames {
                let label = match frame.line_number {
                    Some(line) => format!("{}:{line}", frame.file_path),
                    None => frame.file_path.clone(),
                };
                if !matched_files.contains(&label) {
                    matched_files.push(label);
                }
            }
            ProductionReviewSuspectCommitJson {
                sha: commit.sha.clone(),
                short_sha: commit.short_sha.clone(),
                subject: commit.subject.clone(),
                author: commit.author.clone(),
                author_login: commit.author_login.clone(),
                committed_at: commit.committed_at.clone(),
                pull_request_numbers: commit.pull_request_numbers.clone(),
                best_precision: commit.best_precision.as_str().to_string(),
                matched_files,
                reasons: commit.reasons.clone(),
            }
        })
        .collect()
}

/// Whether the change holds a file of a script, whose traces source maps may resolve
/// (`hasSourceMappedLanguageFiles`).
/// The SLO error budget as a review reports it (`buildSloErrorBudgetJSON`): the frozen SLOs,
/// the burning ones that are not frozen - each named with the first of its services the
/// repository serves, its names held to a line - whether the pull request is a fix a freeze
/// lets through, and whether its check asks for action or fails on it.
pub fn build_slo_error_budget_json(
    check: &SloErrorBudgetEvaluation,
    services_by_id: &HashMap<Uuid, &ScopedService>,
    pull_request: Option<&PullRequestMetadata>,
    enforcement: Option<ProductionReviewSloFreezeCheckEnforcement>,
) -> ProductionReviewSloBudgetJson {
    let max_name = PRODUCTION_REVIEW_LIMITS.max_name_length;
    let summary = |entry: &EvaluatedSloSummary| {
        let matched = entry.service_ids.iter().find_map(|id| {
            let service = Uuid::parse_str(id)
                .ok()
                .and_then(|uuid| services_by_id.get(&uuid))?;
            Some((id.clone(), service.name.clone()))
        });
        let (service_id, service_name) = match matched {
            Some((id, name)) => (Some(id), Some(name).filter(|name| !name.is_empty())),
            None => (None, None),
        };
        ProductionReviewFrozenSloJson {
            slo_id: entry.slo_id.clone(),
            slo_name: bounded_line(&entry.slo_name, max_name),
            service_id,
            service_name: service_name.map(|name| bounded_line(&name, max_name)),
            deployments_allowed: entry.deployments_allowed,
            policy_tier_name: entry
                .policy_tier_name
                .as_deref()
                .map(|name| bounded_line(name, max_name)),
            error_budget_remaining_percentage: entry
                .error_budget_remaining_percentage
                .map(round_to_hundredths),
            current_burn_rate: entry.current_burn_rate.map(round_to_hundredths),
            frozen_at: entry.frozen_at.clone().filter(|at| !at.is_empty()),
        }
    };
    let classification = classify_pull_request(&PullRequestClassificationInput {
        title: pull_request.and_then(|pull_request| pull_request.title.as_deref()),
        branch_name: pull_request.and_then(|pull_request| pull_request.branch_name.as_deref()),
        labels: pull_request.map_or(&[], |pull_request| pull_request.labels.as_slice()),
        body: pull_request.and_then(|pull_request| pull_request.body.as_deref()),
        category: None,
        is_reliability_fix: None,
    });
    let flagged_as_feature_during_freeze = check.is_frozen && !classification.is_reliability_or_fix;
    let check_enforcement = enforcement.unwrap_or_default();
    let escalates_check = flagged_as_feature_during_freeze
        && check_enforcement != ProductionReviewSloFreezeCheckEnforcement::None;
    let max_slos = PRODUCTION_REVIEW_LIMITS.max_services;
    let frozen_slos: Vec<ProductionReviewFrozenSloJson> = check
        .frozen_slos
        .iter()
        .take(max_slos)
        .map(summary)
        .collect();
    let burning_slos: Vec<ProductionReviewFrozenSloJson> = check
        .burning_slos
        .iter()
        .filter(|entry| !entry.is_frozen)
        .take(max_slos)
        .map(summary)
        .collect();
    ProductionReviewSloBudgetJson {
        evaluated_slo_count: check.evaluated_slo_count,
        deployments_allowed: check.deployments_allowed,
        is_frozen: check.is_frozen,
        is_burn_rate_elevated: check.is_burn_rate_elevated,
        is_burn_rate_critical: check.is_burn_rate_critical,
        active_policy_tier_name: check
            .active_policy_tier_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .map(|name| bounded_line(name, max_name)),
        highest_burn_rate: check.highest_burn_rate.map(round_to_hundredths),
        frozen_slos,
        burning_slos: (!burning_slos.is_empty()).then_some(burning_slos),
        is_exempt_pull_request: classification.is_reliability_or_fix,
        exemption_classification: Some(classification.classification),
        exemption_reason: classification
            .reason
            .as_deref()
            .map(|reason| bounded_line(reason, max_name)),
        flagged_as_feature_during_freeze,
        check_enforcement: Some(check_enforcement),
        escalates_check: Some(escalates_check),
    }
}

fn has_source_mapped_files(changed: &ChangedCode) -> bool {
    changed.files.iter().any(|file| {
        std::iter::once(file.path.as_str())
            .chain(file.previous_path.as_deref())
            .any(|path| {
                let name = path.rsplit('/').next().unwrap_or(path);
                name.rfind('.').is_some_and(|dot| {
                    name.get(dot + 1..).is_some_and(|extension| {
                        !extension.is_empty()
                            && SOURCE_MAPPED_FILE_EXTENSIONS
                                .contains(&extension.to_lowercase().as_str())
                    })
                })
            })
    })
}

/// A text a person typed matched literally by `ILIKE` (`escapeLikePattern`).
fn escape_like(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(character, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// One exception group as the findings read it.
#[derive(Debug, Clone, PartialEq)]
struct ExceptionGroup {
    id: Uuid,
    service_id: Uuid,
    exception_type: Option<String>,
    stack_trace: String,
    fingerprint: Option<String>,
    occurrence_count: u64,
    first_seen_at: Option<DateTime<Utc>>,
    last_seen_at: Option<DateTime<Utc>>,
    first_seen_in_release: Option<String>,
    last_seen_in_release: Option<String>,
    is_unhandled: bool,
    is_archived: bool,
}

impl ExceptionGroup {
    fn of(row: &PgRow) -> Result<Self, sqlx::Error> {
        let text = |column: &str| {
            row.try_get::<Option<String>, _>(column)
                .map(|value| value.filter(|value| !value.is_empty()))
        };
        Ok(Self {
            id: row.try_get("_id")?,
            service_id: row.try_get("primaryEntityId")?,
            exception_type: text("exceptionType")?,
            stack_trace: text("stackTrace")?.unwrap_or_default(),
            fingerprint: text("fingerprint")?,
            occurrence_count: row
                .try_get::<Option<i32>, _>("occuranceCount")?
                .unwrap_or(0)
                .max(0) as u64,
            first_seen_at: row.try_get("firstSeenAt")?,
            last_seen_at: row.try_get("lastSeenAt")?,
            first_seen_in_release: text("firstSeenInRelease")?,
            last_seen_in_release: text("lastSeenInRelease")?,
            is_unhandled: row
                .try_get::<Option<bool>, _>("unhandled")?
                .unwrap_or(false),
            is_archived: row
                .try_get::<Option<bool>, _>("isArchived")?
                .unwrap_or(false),
        })
    }
}

/// The columns of a group the findings read.
const EXCEPTION_COLUMNS: &str = r#""_id", "primaryEntityId", "exceptionType", "stackTrace", "fingerprint", "occuranceCount", "firstSeenAt", "lastSeenAt", "firstSeenInRelease", "lastSeenInRelease", "unhandled", "isArchived""#;

/// What the findings are read from: the project's exception groups, incidents and states on
/// PostgreSQL, the exceptions' occurrences on ClickHouse - all as OneUptime itself, held to the
/// project.
#[derive(Clone)]
pub struct FindingsReads {
    pool: PgPool,
    clickhouse: Option<ClickHouseClient>,
}

/// Nothing of the stores is printed.
impl std::fmt::Debug for FindingsReads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FindingsReads")
            .field("counts_occurrences", &self.clickhouse.is_some())
            .finish_non_exhaustive()
    }
}

impl FindingsReads {
    /// Reads on `pool`, counting occurrences on `clickhouse` when there is one (else each
    /// group's total is shown, and says so).
    pub fn new(pool: PgPool, clickhouse: Option<ClickHouseClient>) -> Self {
        Self { pool, clickhouse }
    }

    /// What production says about the change (`find`).
    pub async fn find(&self, input: FindingsInput<'_>) -> Findings {
        let services_by_id: HashMap<Uuid, &ScopedService> = input
            .services
            .iter()
            .map(|service| (service.id, service))
            .collect();
        let operations = match_operations(input.changed, input.profile, &services_by_id);
        let hot_functions = match_hot_functions(input.changed, input.profile, &services_by_id);
        let exceptions = if input.changed.files.is_empty() || input.services.is_empty() {
            Some(Vec::new())
        } else {
            self.read_exceptions(input.project_id, input.changed, &services_by_id, input.now)
                .await
        };
        // The services the change runs in: those its files are under, and those production
        // found running it.
        let mut run_in: Vec<Uuid> = Vec::new();
        let mut add_service = |id: Uuid| {
            if services_by_id.contains_key(&id) && !run_in.contains(&id) {
                run_in.push(id);
            }
        };
        for service in input.touched {
            add_service(service.id);
        }
        let found_in = exceptions
            .iter()
            .flatten()
            .map(|exception| exception.service_id.as_str())
            .chain(
                operations
                    .iter()
                    .map(|operation| operation.service_id.as_str()),
            )
            .chain(hot_functions.iter().map(|hot| hot.service_id.as_str()));
        for id in found_in {
            if let Ok(id) = Uuid::parse_str(id) {
                add_service(id);
            }
        }
        let incidents = if run_in.is_empty() {
            Some(ProductionReviewIncidentsJson::default())
        } else {
            self.read_incidents(input.project_id, &run_in, input.changed, input.now)
                .await
        };
        let slo_error_budget = if run_in.is_empty() {
            None
        } else {
            self.read_slo_error_budget(
                input.project_id,
                &run_in,
                &services_by_id,
                input.pull_request,
                input.slo_freeze_check_enforcement,
            )
            .await
        };
        let mut unread_sections = input.profile.unread.clone();
        if exceptions.is_none() {
            unread_sections.push(ProductionReviewSection::Exceptions);
        }
        if incidents.is_none() {
            unread_sections.push(ProductionReviewSection::Incidents);
        }
        let mut exceptions = exceptions.unwrap_or_default();
        let suspect_commits = match input.commit_reader {
            Some(reader) if !exceptions.is_empty() || !hot_functions.is_empty() => {
                attribute_suspect_commits(
                    reader,
                    &mut exceptions,
                    &hot_functions,
                    input.base_commit_sha,
                    input.base_ref_name,
                    input.now,
                )
                .await
            }
            _ => Vec::new(),
        };
        Findings {
            services: describe_services(&run_in, &services_by_id, &input.profile.traffic),
            exceptions,
            operations,
            hot_functions,
            incidents: incidents.unwrap_or_default(),
            suspect_deploys: pick_deploys(&input.profile.suspect_deploys, &run_in, &services_by_id),
            slo_error_budget,
            suspect_commits,
            unread_sections,
        }
    }

    /// The SLO error budget of the services the change runs in (`readSloErrorBudget`): none
    /// when they have no SLO, when every SLO of theirs allows deployments and burns slowly, or
    /// when it cannot be read - an SLO read never holds a review up.
    async fn read_slo_error_budget(
        &self,
        project_id: Uuid,
        run_in: &[Uuid],
        services_by_id: &HashMap<Uuid, &ScopedService>,
        pull_request: Option<&PullRequestMetadata>,
        enforcement: Option<ProductionReviewSloFreezeCheckEnforcement>,
    ) -> Option<ProductionReviewSloBudgetJson> {
        let service_ids: Vec<String> = run_in.iter().map(Uuid::to_string).collect();
        let check = check_for_services(
            &self.pool,
            &project_id.to_string(),
            &service_ids,
            &SloBudgetCheckQueryOptions::default(),
        )
        .await;
        let evaluation = &check.evaluation;
        if !evaluation.has_configured_slos
            || (!evaluation.is_frozen && !evaluation.is_burn_rate_elevated)
        {
            return None;
        }
        Some(build_slo_error_budget_json(
            evaluation,
            services_by_id,
            pull_request,
            enforcement,
        ))
    }

    /// The exception groups of the repository's services thrown in the last week whose stack
    /// traces run through a changed file - narrowed in the database to traces that name one of
    /// the files, then read frame by frame - closest to the change first, then most frequent
    /// (`readExceptions`). None when they could not be read.
    async fn read_exceptions(
        &self,
        project_id: Uuid,
        changed: &ChangedCode,
        services_by_id: &HashMap<Uuid, &ScopedService>,
        now: DateTime<Utc>,
    ) -> Option<Vec<ProductionReviewExceptionJson>> {
        let since = now - chrono::Duration::days(PRODUCTION_REVIEW_WINDOWS.exceptions_days);
        let mut file_names: Vec<&str> = Vec::new();
        for file in &changed.files {
            for path in std::iter::once(file.path.as_str()).chain(file.previous_path.as_deref()) {
                let name = path.rsplit('/').next().unwrap_or(path);
                if !name.is_empty() && !file_names.contains(&name) {
                    file_names.push(name);
                }
            }
        }
        let mut service_ids: Vec<Uuid> = services_by_id.keys().copied().collect();
        service_ids.sort();
        let groups = match self
            .read_groups(project_id, changed, &file_names, &service_ids, since)
            .await
        {
            Ok(groups) => groups,
            Err(error) => {
                tracing::warn!("Production review: could not read exceptions: {error}");
                return None;
            }
        };
        let sanitized: Vec<String> = groups
            .iter()
            .map(|group| sanitize_stack_trace(&group.stack_trace))
            .collect();
        let mut matches: Vec<Option<ExceptionFrameMatch<'_>>> = sanitized
            .iter()
            .map(|trace| match_exception_frames(trace, changed, None))
            .collect();
        // The traces a release's source maps may place closer to the change.
        let pending: Vec<usize> = groups
            .iter()
            .enumerate()
            .filter(|(index, group)| {
                matches
                    .get(*index)
                    .and_then(Option::as_ref)
                    .is_none_or(|found| found.where_ != ProductionReviewWhere::ChangedLine)
                    && services_by_id.contains_key(&group.service_id)
                    && (group.last_seen_in_release.is_some()
                        || group.first_seen_in_release.is_some())
                    && sanitized
                        .get(*index)
                        .is_some_and(|trace| !js_trim(trace).is_empty())
            })
            .map(|(index, _)| index)
            .collect();
        if !pending.is_empty() {
            let service_ids: Vec<String> = pending
                .iter()
                .filter_map(|index| groups.get(*index))
                .map(|group| group.service_id.to_string())
                .collect();
            let inputs: Vec<EnrichInput<'_>> = pending
                .iter()
                .zip(&service_ids)
                .filter_map(|(index, service_id)| {
                    let group = groups.get(*index)?;
                    Some(EnrichInput {
                        project_id,
                        service_id: Some(service_id),
                        service_version: group.last_seen_in_release.as_deref(),
                        fallback_service_version: group.first_seen_in_release.as_deref(),
                        stack_trace: sanitized.get(*index)?,
                        include_snippets: false,
                    })
                })
                .collect();
            let told = enrich_batch(Some(&self.pool), &inputs, max_bytes_per_resolve()).await;
            for (index, told) in pending.iter().zip(told) {
                if !told.is_resolved() {
                    continue;
                }
                let Some(trace) = sanitized.get(*index) else {
                    continue;
                };
                let resolved = match_exception_frames(trace, changed, Some(&told.frames));
                let Some(slot) = matches.get_mut(*index) else {
                    continue;
                };
                if let Some(resolved) = resolved {
                    let is_closer = slot
                        .as_ref()
                        .is_none_or(|kept| resolved.where_.rank() < kept.where_.rank());
                    if is_closer {
                        *slot = Some(resolved);
                    }
                }
            }
        }
        let mut matched: Vec<(&ExceptionGroup, ExceptionFrameMatch<'_>)> = groups
            .iter()
            .zip(matches)
            .filter_map(|(group, found)| {
                let found = found?;
                services_by_id
                    .contains_key(&group.service_id)
                    .then_some((group, found))
            })
            .collect();
        matched.sort_by(|(a, a_match), (b, b_match)| {
            a_match
                .where_
                .rank()
                .cmp(&b_match.where_.rank())
                .then(b.occurrence_count.cmp(&a.occurrence_count))
        });
        matched.truncate(PRODUCTION_REVIEW_LIMITS.max_exceptions);
        let listed: Vec<&ExceptionGroup> = matched.iter().map(|(group, _)| *group).collect();
        let counts = self
            .count_occurrences(project_id, &listed, since, now)
            .await;
        Some(
            matched
                .into_iter()
                .map(|(group, found)| {
                    let window_count = counts.get(&group.id).copied();
                    ProductionReviewExceptionJson {
                        exception_id: group.id.to_string(),
                        exception_type: bounded_line(
                            group.exception_type.as_deref().unwrap_or("Exception"),
                            PRODUCTION_REVIEW_LIMITS.max_name_length,
                        ),
                        service_id: group.service_id.to_string(),
                        service_name: services_by_id
                            .get(&group.service_id)
                            .map(|service| service.name.clone())
                            .unwrap_or_default(),
                        path: found.path,
                        line: found.line,
                        function_name: found.function_name,
                        where_: found.where_,
                        occurrences: window_count.unwrap_or(group.occurrence_count),
                        is_window_count: window_count.is_some(),
                        first_seen_at: group.first_seen_at.map(iso),
                        last_seen_at: group.last_seen_at.map(iso),
                        is_unhandled: group.is_unhandled,
                        is_new: group.first_seen_at.is_some_and(|first| first >= since),
                        suspect_commit: None,
                    }
                })
                .collect(),
        )
    }

    /// The groups whose stack traces name one of `file_names`, of `service_ids`, seen since
    /// `since` - and, for a change of scripts, the most thrown of the services with source
    /// maps, whose bundle paths no file name finds. An archived group is one the team chose to
    /// stop hearing about.
    async fn read_groups(
        &self,
        project_id: Uuid,
        changed: &ChangedCode,
        file_names: &[&str],
        service_ids: &[Uuid],
        since: DateTime<Utc>,
    ) -> Result<Vec<ExceptionGroup>, sqlx::Error> {
        let sql = format!(
            r#"SELECT {EXCEPTION_COLUMNS} FROM "TelemetryException"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "primaryEntityId" = ANY($2)
                 AND "lastSeenAt" >= $3 AND CAST("stackTrace" AS TEXT) ILIKE $4
               ORDER BY "occuranceCount" DESC
               LIMIT $5"#
        );
        let reads = file_names.iter().take(MAX_FILE_NAMES_SEARCHED).map(|name| {
            let pattern = format!("%{}%", escape_like(&js_trim(name).to_lowercase()));
            let sql = sql.clone();
            async move {
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(project_id)
                    .bind(service_ids)
                    .bind(since)
                    .bind(pattern)
                    .bind(EXCEPTION_GROUPS_PER_FILE)
                    .fetch_all(&self.pool)
                    .await
            }
        });
        let mut groups: Vec<ExceptionGroup> = Vec::new();
        let mut positions: HashMap<Uuid, usize> = HashMap::new();
        let mut keep = |group: ExceptionGroup| {
            if group.is_archived {
                return;
            }
            match positions
                .get(&group.id)
                .and_then(|index| groups.get_mut(*index))
            {
                Some(kept) => *kept = group,
                None => {
                    positions.insert(group.id, groups.len());
                    groups.push(group);
                }
            }
        };
        for rows in join_all(reads).await {
            for row in rows? {
                keep(ExceptionGroup::of(&row)?);
            }
        }
        if has_source_mapped_files(changed) && !service_ids.is_empty() {
            let mapped = self
                .services_with_source_maps(project_id, service_ids)
                .await;
            if !mapped.is_empty() {
                let sql = format!(
                    r#"SELECT {EXCEPTION_COLUMNS} FROM "TelemetryException"
                       WHERE "projectId" = $1 AND "deletedAt" IS NULL
                         AND "primaryEntityId" = ANY($2) AND "lastSeenAt" >= $3
                       ORDER BY "occuranceCount" DESC
                       LIMIT $4"#
                );
                let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(project_id)
                    .bind(&mapped)
                    .bind(since)
                    .bind(SOURCE_MAPPED_EXCEPTION_GROUPS_LIMIT)
                    .fetch_all(&self.pool)
                    .await;
                match rows {
                    Ok(rows) => {
                        for row in rows {
                            keep(ExceptionGroup::of(&row)?);
                        }
                    }
                    Err(error) => tracing::debug!(
                        "Production review: could not read source-mapped service exceptions: {error}"
                    ),
                }
            }
        }
        Ok(groups)
    }

    /// Of `service_ids`, those with source maps uploaded (`getServicesWithSourceMaps`): none
    /// when that cannot be told in time.
    async fn services_with_source_maps(&self, project_id: Uuid, service_ids: &[Uuid]) -> Vec<Uuid> {
        let read = sqlx::query_scalar::<_, Uuid>(
            r#"SELECT DISTINCT "serviceId" FROM "TelemetrySourceMap"
               WHERE "projectId" = $1 AND "serviceId" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(service_ids)
        .fetch_all(&self.pool);
        match tokio::time::timeout(SOURCE_MAP_PRESENCE_TIMEOUT, read).await {
            Ok(Ok(ids)) => ids,
            Ok(Err(error)) => {
                tracing::debug!(
                    "Production review: could not tell which services have source maps: {error}"
                );
                Vec::new()
            }
            Err(_) => Vec::new(),
        }
    }

    /// How often each group was thrown in the window (`countOccurrences`), counted from its
    /// occurrences by fingerprint - its own, and those of the exceptions merged into it, which
    /// count on it. A count that cannot be read, or is not read within
    /// [`OCCURRENCE_COUNT_TIMEOUT`], is left out: the group's total is shown instead, and says
    /// so.
    async fn count_occurrences(
        &self,
        project_id: Uuid,
        groups: &[&ExceptionGroup],
        since: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> HashMap<Uuid, u64> {
        let Some(clickhouse) = &self.clickhouse else {
            return HashMap::new();
        };
        let counted: Vec<(Uuid, Uuid, String)> = groups
            .iter()
            .filter_map(|group| Some((group.id, group.service_id, group.fingerprint.clone()?)))
            .collect();
        if counted.is_empty() {
            return HashMap::new();
        }
        let deadline = tokio::time::Instant::now() + OCCURRENCE_COUNT_TIMEOUT;
        let asked: Vec<(Uuid, String)> = counted
            .iter()
            .map(|(id, _, fingerprint)| (*id, fingerprint.clone()))
            .collect();
        let Ok(fingerprints) =
            tokio::time::timeout_at(deadline, group_fingerprints(&self.pool, project_id, &asked))
                .await
        else {
            return HashMap::new();
        };
        let counts = counted.into_iter().map(|(id, service_id, fingerprint)| {
            let group = fingerprints.get(&id).cloned().unwrap_or_else(|| vec![fingerprint]);
            async move {
                let mut statement = Statement::new();
                statement
                    .push_sql("SELECT count() AS cnt FROM ExceptionItemV3 WHERE projectId = ")
                    .push_param(ChParamType::String, project_id.to_string())
                    .push_sql(" AND primaryEntityId = ")
                    .push_param(ChParamType::String, service_id.to_string())
                    .push_sql(" AND fingerprint IN ")
                    .push_hex_set_param(&group)
                    .push_sql(" AND time >= ")
                    .push_param(ChParamType::DateTime64, ou_db_ch::format_clickhouse_datetime64(since))
                    .push_sql(" AND time <= ")
                    .push_param(ChParamType::DateTime64, ou_db_ch::format_clickhouse_datetime64(now));
                let settings = QuerySettings::default();
                let read = clickhouse.query_statement_rows::<Value>(&statement, &settings);
                match tokio::time::timeout_at(deadline, read).await {
                    Ok(Ok(rows)) => {
                        let count = rows.first().and_then(|row| match row.get("cnt") {
                            Some(Value::Number(number)) => number.as_u64(),
                            Some(Value::String(text)) => text.trim().parse().ok(),
                            _ => None,
                        });
                        count.map(|count| (id, count))
                    }
                    Ok(Err(error)) => {
                        tracing::debug!("Production review: could not count an exception's occurrences: {error}");
                        None
                    }
                    Err(_) => None,
                }
            }
        });
        join_all(counts).await.into_iter().flatten().collect()
    }

    /// The incidents declared in the window on the services the change runs in - never a
    /// private one - with which are open and which name the change in their root cause,
    /// remediation or postmortem (`readIncidents`). Their text is read for that and kept
    /// nowhere. None when they could not be read.
    async fn read_incidents(
        &self,
        project_id: Uuid,
        service_ids: &[Uuid],
        changed: &ChangedCode,
        now: DateTime<Utc>,
    ) -> Option<ProductionReviewIncidentsJson> {
        let since = now - chrono::Duration::days(PRODUCTION_REVIEW_WINDOWS.incidents_days);
        let read = async {
            let resolved = resolved_incident_state_ids(&self.pool, project_id)
                .await
                .map_err(|error| error.to_string())?;
            let rows = sqlx::query(
                r#"SELECT i."_id", i."incidentNumber", i."incidentNumberWithPrefix", i."createdAt",
                          i."rootCause", i."remediationNotes", i."postmortemNote",
                          i."currentIncidentStateId", st."name" AS "stateName",
                          sev."name" AS "severityName"
                   FROM "Incident" i
                   LEFT JOIN "IncidentState" st ON st."_id" = i."currentIncidentStateId"
                   LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId"
                   WHERE i."projectId" = $1 AND i."deletedAt" IS NULL AND i."createdAt" >= $2
                     AND (i."isPrivate" IS NULL OR i."isPrivate" = FALSE)
                     AND EXISTS (SELECT 1 FROM "IncidentService" s
                                 WHERE s."incidentId" = i."_id" AND s."serviceId" = ANY($3))
                   ORDER BY i."createdAt" DESC
                   LIMIT $4"#,
            )
            .bind(project_id)
            .bind(since)
            .bind(service_ids)
            .bind(MAX_INCIDENTS_READ)
            .fetch_all(&self.pool)
            .await
            .map_err(|error| error.to_string())?;
            Ok::<_, String>((resolved, rows))
        };
        let (resolved, rows) = match read.await {
            Ok(read) => read,
            Err(error) => {
                tracing::warn!("Production review: could not read incidents: {error}");
                return None;
            }
        };
        let items: Vec<ProductionReviewIncidentJson> = rows
            .iter()
            .filter_map(|row| {
                let id: Uuid = row.try_get("_id").ok()?;
                let text = |column: &str| {
                    row.try_get::<Option<String>, _>(column)
                        .ok()
                        .flatten()
                        .filter(|text| !text.is_empty())
                };
                let state_id: Option<Uuid> = row.try_get("currentIncidentStateId").ok().flatten();
                let number: Option<i32> = row.try_get("incidentNumber").ok().flatten();
                let created_at: Option<DateTime<Utc>> = row.try_get("createdAt").ok().flatten();
                let label = text("incidentNumberWithPrefix")
                    .or_else(|| number.map(|number| format!("#{number}")))
                    .unwrap_or_else(|| "Incident".to_string());
                let (root_cause, remediation, postmortem) = (
                    text("rootCause"),
                    text("remediationNotes"),
                    text("postmortemNote"),
                );
                Some(ProductionReviewIncidentJson {
                    incident_id: id.to_string(),
                    label: bounded_line(&label, 40),
                    severity: text("severityName").map(|name| bounded_line(&name, 40)),
                    state: text("stateName").map(|name| bounded_line(&name, 40)),
                    is_open: !state_id.is_some_and(|state| resolved.contains(&state)),
                    declared_at: iso(created_at.unwrap_or(now)),
                    mentions: find_mention(
                        &[
                            root_cause.as_deref(),
                            remediation.as_deref(),
                            postmortem.as_deref(),
                        ],
                        changed,
                    ),
                })
            })
            .collect();
        let mut notable: Vec<ProductionReviewIncidentJson> = items
            .iter()
            .filter(|item| item.is_open || item.mentions.is_some())
            .cloned()
            .collect();
        notable.sort_by(|a, b| {
            b.is_open
                .cmp(&a.is_open)
                .then_with(|| b.declared_at.cmp(&a.declared_at))
        });
        notable.truncate(PRODUCTION_REVIEW_LIMITS.max_incidents);
        Some(ProductionReviewIncidentsJson {
            total: items.len() as u64,
            open: items.iter().filter(|item| item.is_open).count() as u64,
            items: notable,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::production_review::diff::{read_changed_code, PullRequestFileInput};
    use crate::production_review::repository_profile::{CodeLocation, ProfiledFunction};

    const CHECKOUT: Uuid = Uuid::from_u128(0x1a2b3c4d_aaaa_4222_8333_444455556666);
    const WORKER: Uuid = Uuid::from_u128(0x1a2b3c4d_bbbb_4222_8333_444455556666);
    const OTHER: Uuid = Uuid::from_u128(0x1a2b3c4d_cccc_4222_8333_444455556666);

    const CHARGE_PATCH: &str = "@@ -40,5 +40,8 @@ export function chargeCard(card) {\n   const amount = card.amount;\n-  const id = card.id;\n+  if (!card) {\n+    throw new Error('no card');\n+  }\n+  const id = card.id;\n   return pay(id, amount);\n@@ -90,2 +93,3 @@ export function refundCard(order) {\n   const total = order.total;\n+  audit(order);";

    const ROUTES_PATCH: &str =
        "@@ -1,2 +1,2 @@\n-router.get(\"/api/orders/:id\", show);\n+router.get(\"/api/orders/:id\", showOrder);";

    fn file(path: &str, patch: &str) -> PullRequestFileInput {
        PullRequestFileInput {
            filename: path.to_string(),
            previous_filename: None,
            status: "modified".to_string(),
            patch: Some(patch.to_string()),
        }
    }

    fn changed() -> ChangedCode {
        read_changed_code(
            &[
                file("services/checkout/src/billing/charge.ts", CHARGE_PATCH),
                file("services/checkout/src/routes/orders.ts", ROUTES_PATCH),
            ],
            false,
        )
    }

    fn scoped(id: Uuid, name: &str, path: Option<&str>) -> ScopedService {
        ScopedService {
            id,
            name: name.to_string(),
            method: "stack-trace",
            evidence: String::new(),
            path_in_repository: path.map(ToString::to_string),
        }
    }

    fn services() -> Vec<ScopedService> {
        vec![
            scoped(CHECKOUT, "checkout-api", Some("services/checkout")),
            scoped(WORKER, "billing-worker", None),
        ]
    }

    fn by_id(services: &[ScopedService]) -> HashMap<Uuid, &ScopedService> {
        services
            .iter()
            .map(|service| (service.id, service))
            .collect()
    }

    fn operation(
        service_id: Uuid,
        name: &str,
        count: u64,
        errors: u64,
        p95: f64,
    ) -> ServiceOperation {
        ServiceOperation {
            service_id,
            name: name.to_string(),
            count,
            error_count: errors,
            p95_ms: p95,
        }
    }

    fn function(name: &str, file: &str, total: f64, own: f64) -> ProfiledFunction {
        ProfiledFunction {
            service_id: CHECKOUT,
            function_name: name.to_string(),
            file_name: file.to_string(),
            total_percent: total,
            self_percent: own,
            kind: "CPU time".to_string(),
        }
    }

    fn profile() -> RepositoryProductionProfile {
        RepositoryProductionProfile {
            read_at: "2026-10-22T10:00:00.000Z".to_string(),
            traffic: vec![ServiceTraffic {
                service_id: CHECKOUT,
                count: 12_431,
                p99_ms: 840.0,
            }],
            operations: vec![
                operation(CHECKOUT, "GET /api/orders/:id", 3200, 13, 840.0),
                operation(CHECKOUT, "POST /charge", 900, 2, 300.0),
                operation(CHECKOUT, "BillingService.refundCard", 120, 0, 40.0),
                operation(CHECKOUT, "GET /api/orders/:id/items", 5000, 0, 20.0),
            ],
            code_locations: vec![CodeLocation {
                service_id: CHECKOUT,
                name: "POST /charge".to_string(),
                file_path: "/app/src/billing/charge.ts".to_string(),
                function_name: "chargeCard".to_string(),
                count: 40,
            }],
            functions: vec![
                function(
                    "Billing.chargeCard",
                    "/app/src/billing/charge.ts",
                    12.34,
                    4.06,
                ),
                function("tinyHelper", "/app/src/billing/charge.ts", 0.4, 0.4),
                function("elsewhere", "/app/src/other.ts", 30.0, 30.0),
            ],
            suspect_deploys: vec![
                SuspectDeploy {
                    service_id: CHECKOUT,
                    at: "2026-10-22T08:00:00.000Z".to_string(),
                    version: Some("v1.4.2".to_string()),
                    impact: "error rate rose from 0.2% to 2.1%".to_string(),
                },
                SuspectDeploy {
                    service_id: OTHER,
                    at: "2026-10-22T08:00:00.000Z".to_string(),
                    version: None,
                    impact: "not this repository's".to_string(),
                },
            ],
            unread: Vec::new(),
        }
    }

    fn matched(
        stack_trace: &str,
        changed: &ChangedCode,
    ) -> Option<(String, Option<u32>, Option<String>, ProductionReviewWhere)> {
        match_exception_frames(stack_trace, changed, None)
            .map(|found| (found.path, found.line, found.function_name, found.where_))
    }

    #[test]
    fn a_frame_is_placed_at_a_changed_line_in_a_changed_function_or_in_a_changed_file() {
        let changed = changed();
        assert_eq!(
            matched(
                "TypeError: Cannot read properties of undefined (reading 'id')\n    at chargeCard (/app/src/billing/charge.ts:41:20)\n    at handler (/app/src/server.ts:10:3)",
                &changed
            ),
            Some((
                "services/checkout/src/billing/charge.ts".to_string(),
                Some(41),
                Some("chargeCard".to_string()),
                ProductionReviewWhere::ChangedLine
            ))
        );
        let refund = matched(
            "Error: x\n    at refundCard (/app/src/billing/charge.ts:120:5)",
            &changed,
        );
        assert_eq!(
            refund.map(|(_, _, function, where_)| (function, where_)),
            Some((
                Some("refundCard".to_string()),
                ProductionReviewWhere::ChangedFunction
            ))
        );
        let other = matched(
            "Error: x\n    at other (/app/src/billing/charge.ts:7:5)",
            &changed,
        );
        assert_eq!(
            other.map(|(_, _, function, where_)| (function, where_)),
            Some((None, ProductionReviewWhere::ChangedFile))
        );
        // The closest wins, even below another of a changed file.
        let closest = matched(
            "Error: x\n    at other (/app/src/billing/charge.ts:7:5)\n    at chargeCard (/app/src/billing/charge.ts:41:5)",
            &changed,
        );
        assert_eq!(
            closest.map(|(_, _, _, where_)| where_),
            Some(ProductionReviewWhere::ChangedLine)
        );
        // A trace through no changed file, or a dependency's copy of one, matches nothing.
        assert_eq!(
            matched("Error\n    at x (/app/src/server.ts:1:1)", &changed),
            None
        );
        assert_eq!(
            matched(
                "Error\n    at x (/app/node_modules/lib/src/billing/charge.ts:41:1)",
                &changed
            ),
            None
        );
    }

    #[test]
    fn python_go_and_java_frames_are_read_in_their_own_shapes() {
        let python = read_changed_code(
            &[file(
                "app/billing.py",
                "@@ -10,1 +10,2 @@ def charge_card(card):\n-    x = card.id\n+    x = card and card.id",
            )],
            false,
        );
        assert_eq!(
            matched(
                "Traceback (most recent call last):\n  File \"/usr/src/app/app/billing.py\", line 10, in charge_card\n    x = card.id\nAttributeError: 'NoneType' object has no attribute 'id'",
                &python
            )
            .map(|(_, line, function, where_)| (line, function, where_)),
            Some((Some(10), Some("charge_card".to_string()), ProductionReviewWhere::ChangedLine))
        );
        let go = read_changed_code(
            &[file(
                "pkg/server/server.go",
                "@@ -1,1 +1,1 @@\n-func (s *Server) Charge(ctx context.Context) error {\n+func (s *Server) Charge(ctx context.Context, id string) error {",
            )],
            false,
        );
        assert_eq!(
            matched(
                "goroutine 1 [running]:\nmain.(*Server).Charge(0xc000010000)\n\t/app/pkg/server/server.go:80 +0x1b",
                &go
            )
            .map(|(_, _, function, where_)| (function, where_)),
            Some((Some("Charge".to_string()), ProductionReviewWhere::ChangedFunction))
        );
        let go_line = read_changed_code(
            &[file(
                "pkg/server/server.go",
                "@@ -80,1 +80,1 @@\n-\treturn s.charge(ctx)\n+\treturn s.chargeOnce(ctx)",
            )],
            false,
        );
        assert_eq!(
            matched("\t/app/pkg/server/server.go:80 +0x1b", &go_line)
                .map(|(_, line, _, where_)| (line, where_)),
            Some((Some(80), ProductionReviewWhere::ChangedLine))
        );
        let java = read_changed_code(
            &[file(
                "src/main/java/com/acme/Billing.java",
                "@@ -20,1 +20,1 @@\n-  public Receipt charge(Card card) {\n+  public Receipt charge(Card card, Money m) {",
            )],
            false,
        );
        assert_eq!(
            matched(
                "java.lang.NullPointerException\n\tat com.acme.Billing.charge(Billing.java:20)\n\tat com.acme.Api.post(Api.java:9)",
                &java
            )
            .map(|(_, _, function, where_)| (function, where_)),
            Some((Some("charge".to_string()), ProductionReviewWhere::ChangedLine))
        );
        for (rest, expected) in [
            (":80 +0x1b", true),
            (":80", true),
            ("", true),
            ("   ", true),
            (" +0x1b", true),
            (":80 +0x1b extra", true),
            (":12:5)", false),
            (", line 10, in charge_card", false),
            (":20)", false),
            (":80 in Charge", false),
            ("Charge", false),
        ] {
            assert_eq!(is_file_and_offset_only(rest), expected, "{rest:?}");
        }
    }

    #[test]
    fn a_huge_trace_is_read_a_few_hundred_lines_in_time_in_line_with_it() {
        let huge = format!(
            "{}{}",
            "    at x (/app/src/a.ts:1:1)\n".repeat(100_000),
            "(".repeat(400_000)
        );
        let started = Instant::now();
        assert_eq!(matched(&huge, &changed()), None);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_frame_names_its_line_after_its_path_or_as_python_writes_it() {
        assert_eq!(
            read_frame_line("at f (/app/a.ts:42:7)", "/app/a.ts"),
            Some(42)
        );
        assert_eq!(
            read_frame_line("File \"/app/a.py\", line 7, in f", "/app/a.py"),
            Some(7)
        );
        assert_eq!(read_frame_line("at f (/app/a.ts)", "/app/a.ts"), None);
        assert_eq!(read_frame_line("at f (/app/a.ts:0)", "/app/a.ts"), None);
        assert_eq!(read_frame_line("nothing here", "/app/a.ts"), None);
    }

    #[test]
    fn an_operation_serves_a_route_it_names_as_a_whole_path() {
        assert!(operation_serves_route(
            "GET /api/orders/:id",
            "/api/orders/:id"
        ));
        assert!(operation_serves_route("/api/orders/:id", "/api/orders/:id"));
        assert!(operation_serves_route(
            "GET /api/orders/:id?x=1",
            "/api/orders/:id"
        ));
        assert!(!operation_serves_route(
            "GET /api/orders/:id/items",
            "/api/orders/:id"
        ));
        assert!(!operation_serves_route(
            "GET /v2/api/orders/:id",
            "/api/orders/:id"
        ));
        assert!(!operation_serves_route("POST /charge", "/api/orders/:id"));
    }

    #[test]
    fn a_qualified_name_ends_in_its_function_and_an_operation_keeps_its_shape_without_ids() {
        assert_eq!(last_name_segment("Billing.chargeCard"), "chargeCard");
        assert_eq!(last_name_segment("com.acme.Billing::charge()"), "charge");
        assert_eq!(last_name_segment("chargeCard"), "chargeCard");
        assert_eq!(last_name_segment("GET /x"), "x");
        assert_eq!(last_name_segment(""), "");
        assert_eq!(
            mask_operation_name("SELECT * FROM users WHERE email = 'bob@example.com' AND id = 550e8400-e29b-41d4-a716-446655440000"),
            "SELECT * FROM users WHERE email = '<EMAIL>' AND id = <UUID>"
        );
        assert!(!mask_operation_name(&format!("GET /x\n{}", "y".repeat(500))).contains('\n'));
        assert!(contains_identifier("at chargeCard (", "chargeCard"));
        assert!(!contains_identifier("at chargeCards (", "chargeCard"));
        assert!(!contains_identifier("anything", ""));
        assert_eq!(
            without_file_locations("  File \"/app/a.py\", line 3, in charge at /app/b.ts:4:5"),
            "  File  , line 3, in charge at  :4:5"
        );
    }

    #[test]
    fn the_operations_that_run_the_change_are_found_once_each_busiest_first() {
        let services = services();
        let operations = match_operations(&changed(), &profile(), &by_id(&services));
        assert_eq!(
            operations
                .iter()
                .map(|operation| (operation.name.as_str(), operation.matched_by))
                .collect::<Vec<_>>(),
            [
                ("GET /api/orders/:id", ProductionReviewOperationMatch::Route),
                (
                    "POST /charge",
                    ProductionReviewOperationMatch::CodeAttribute
                ),
                (
                    "BillingService.refundCard",
                    ProductionReviewOperationMatch::FunctionName
                ),
            ]
        );
        assert_eq!(
            operations.get(1),
            Some(&ProductionReviewOperationJson {
                name: "POST /charge".to_string(),
                service_id: CHECKOUT.to_string(),
                service_name: "checkout-api".to_string(),
                path: Some("services/checkout/src/billing/charge.ts".to_string()),
                function_name: Some("chargeCard".to_string()),
                matched_by: ProductionReviewOperationMatch::CodeAttribute,
                request_count: 900,
                error_count: 2,
                p95_ms: 300.0,
            })
        );
        // Another service's operation, or a function name too short to mean one, is none.
        let mut outside = profile();
        outside.operations = vec![operation(
            Uuid::from_u128(9),
            "GET /api/orders/:id",
            1,
            0,
            1.0,
        )];
        outside.code_locations.clear();
        assert!(match_operations(&changed(), &outside, &by_id(&services)).is_empty());
        let short = read_changed_code(
            &[file(
                "src/a.ts",
                "@@ -1,1 +1,1 @@\n-function run() {\n+function run(x) {",
            )],
            false,
        );
        let mut named = profile();
        named.operations = vec![operation(CHECKOUT, "run", 9, 0, 1.0)];
        named.code_locations.clear();
        assert!(match_operations(&short, &named, &by_id(&services)).is_empty());
    }

    #[test]
    fn hot_functions_deploys_and_services_are_held_to_the_services_the_change_runs_in() {
        let services = services();
        let services_by_id = by_id(&services);
        assert_eq!(
            match_hot_functions(&changed(), &profile(), &services_by_id),
            [ProductionReviewHotFunctionJson {
                function_name: "Billing.chargeCard".to_string(),
                path: "services/checkout/src/billing/charge.ts".to_string(),
                service_id: CHECKOUT.to_string(),
                service_name: "checkout-api".to_string(),
                total_percent: 12.3,
                self_percent: 4.1,
                is_changed_function: true,
                profile_kind: "CPU time".to_string(),
            }]
        );
        assert_eq!(
            pick_deploys(&profile().suspect_deploys, &[CHECKOUT], &services_by_id),
            [ProductionReviewDeployJson {
                service_id: CHECKOUT.to_string(),
                service_name: "checkout-api".to_string(),
                at: "2026-10-22T08:00:00.000Z".to_string(),
                version: Some("v1.4.2".to_string()),
                impact: "error rate rose from 0.2% to 2.1%".to_string(),
            }]
        );
        assert_eq!(
            describe_services(&[CHECKOUT, WORKER], &services_by_id, &profile().traffic),
            [
                ProductionReviewServiceJson {
                    id: CHECKOUT.to_string(),
                    name: "checkout-api".to_string(),
                    request_count: Some(12_431),
                    p99_ms: Some(840.0),
                },
                ProductionReviewServiceJson {
                    id: WORKER.to_string(),
                    name: "billing-worker".to_string(),
                    request_count: None,
                    p99_ms: None,
                },
            ]
        );
    }

    #[test]
    fn an_incident_mentions_a_changed_file_or_function_as_a_whole_word() {
        let changed = changed();
        assert_eq!(
            find_mention(
                &[
                    None,
                    Some("Root cause: a null card in services/checkout/src/billing/charge.ts")
                ],
                &changed
            ),
            Some("services/checkout/src/billing/charge.ts".to_string())
        );
        assert_eq!(
            find_mention(&[Some("The bug was in CHARGE.TS, line 41")], &changed),
            Some("services/checkout/src/billing/charge.ts".to_string())
        );
        assert_eq!(
            find_mention(&[Some("refundCard double-refunded orders")], &changed),
            Some("refundCard()".to_string())
        );
        assert_eq!(
            find_mention(&[Some("refundCards were late")], &changed),
            None
        );
        assert_eq!(
            find_mention(&[Some("A DNS outage"), Some(""), None], &changed),
            None
        );
    }

    const PROJECT: Uuid = Uuid::from_u128(0x1a2b3c4d_1111_4222_8333_444455556666);
    const GROUP: Uuid = Uuid::from_u128(0x2b3c4d5e_0000_4000_8000_000000000001);

    fn precise(at: DateTime<Utc>) -> String {
        at.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
    }

    /// `count` occurrences of the exception with `fingerprint` of `service`, at `at`.
    fn occurrences(
        service: Uuid,
        fingerprint: &str,
        at: DateTime<Utc>,
        count: i64,
    ) -> Vec<serde_json::Value> {
        (0..count)
            .map(|index| {
                let time = at + chrono::Duration::seconds(index);
                serde_json::json!({
                    "_id": Uuid::new_v4().to_string(),
                    "projectId": PROJECT.to_string(),
                    "primaryEntityId": service.to_string(),
                    "primaryEntityType": "OpenTelemetry",
                    "time": precise(time),
                    "timeUnixNano": time.timestamp_nanos_opt().unwrap_or_default(),
                    "exceptionType": "TypeError",
                    "fingerprint": fingerprint,
                    "retentionDate": (time + chrono::Duration::days(30)).format("%Y-%m-%d %H:%M:%S").to_string(),
                    "createdAt": time.format("%Y-%m-%d %H:%M:%S").to_string()
                })
            })
            .collect()
    }

    #[tokio::test]
    async fn exceptions_and_incidents_are_read_from_the_projects_rows(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let Some((_ch, clickhouse)) = ou_db_ch::testing::fresh_clickhouse().await? else {
            return Ok(());
        };
        let now = Utc::now();
        let trace = "TypeError: Cannot read properties of undefined (reading 'id') for bob@example.com\n    at chargeCard (/app/src/billing/charge.ts:41:20)";
        let server_trace = "RangeError\n    at x (/app/src/server.ts:1:1)";
        let (resolved, investigating) = (Uuid::new_v4(), Uuid::new_v4());
        let severity = Uuid::new_v4();
        let incident = |number: i32,
                        state: Uuid,
                        private: bool,
                        root_cause: &str,
                        service: Uuid| {
            let id = Uuid::new_v4();
            format!(
                r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "isPrivate", "rootCause", "createdAt")
                   VALUES ('{id}', 1, '{PROJECT}', 'Checkout down for Acme Corp', 'incident-{number}', '{state}', '{severity}', {number}, 'INC-{number}', {private}, '{root_cause}', now() - interval '{number} hours');
                   INSERT INTO "IncidentService" ("incidentId", "serviceId") VALUES ('{id}', '{service}');"#
            )
        };
        let sql = [
            format!(
                r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
                   VALUES ('{PROJECT}', 'Findings Co', 'findings-co', 1, now(), now());
                   INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{CHECKOUT}', 1, '{PROJECT}', 'checkout-api', 'checkout-api'),
                          ('{WORKER}', 1, '{PROJECT}', 'billing-worker', 'billing-worker'),
                          ('{OTHER}', 1, '{PROJECT}', 'elsewhere', 'elsewhere');
                   INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
                   VALUES ('{investigating}', 1, '{PROJECT}', 'Investigating', 'investigating', '#f00', 2, false, false),
                          ('{resolved}', 1, '{PROJECT}', 'Resolved', 'resolved', '#0f0', 3, false, true);
                   INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES ('{severity}', 1, '{PROJECT}', 'Critical', 'critical', '#f00', 1);
                   INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId", "exceptionType", "stackTrace", "fingerprint", "occuranceCount", "firstSeenAt", "lastSeenAt", "unhandled", "isArchived", "mergedIntoTelemetryExceptionId")
                   VALUES ('{GROUP}', 1, '{PROJECT}', '{CHECKOUT}', 'TypeError', $${trace}$$, 'fp-1', 52000, now() - interval '2 days', now() - interval '2 hours', true, false, NULL),
                          ('{}', 1, '{PROJECT}', '{CHECKOUT}', 'RangeError', $${server_trace}$$, 'fp-2', 9, now() - interval '2 days', now() - interval '2 hours', false, false, NULL),
                          ('{}', 1, '{PROJECT}', '{CHECKOUT}', 'TypeError', $${trace}$$, 'fp-3', 99999, now() - interval '2 days', now() - interval '2 hours', false, true, NULL),
                          ('{}', 1, '{PROJECT}', '{CHECKOUT}', 'TypeError', 'merged', 'fp-merged', 3, now() - interval '20 days', now() - interval '20 days', false, false, '{GROUP}'),
                          ('{}', 1, '{PROJECT}', '{OTHER}', 'TypeError', $${trace}$$, 'fp-4', 77777, now() - interval '2 days', now() - interval '2 hours', false, false, NULL);"#,
                Uuid::new_v4(),
                Uuid::new_v4(),
                Uuid::new_v4(),
                Uuid::new_v4(),
            ),
            incident(1, investigating, false, "", CHECKOUT),
            incident(2, resolved, false, "a null card in services/checkout/src/billing/charge.ts", CHECKOUT),
            incident(3, investigating, true, "", CHECKOUT),
            incident(4, resolved, false, "A DNS outage", CHECKOUT),
            incident(5, investigating, false, "", OTHER),
        ]
        .join("\n");
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&pool)
            .await?;
        let mut rows = occurrences(CHECKOUT, "fp-1", now - chrono::Duration::days(1), 7);
        rows.extend(occurrences(
            CHECKOUT,
            "fp-merged",
            now - chrono::Duration::hours(5),
            5,
        ));
        rows.extend(occurrences(
            CHECKOUT,
            "fp-1",
            now - chrono::Duration::days(10),
            3,
        ));
        let lines: String = rows.iter().map(|row| format!("{row}\n")).collect();
        clickhouse
            .insert_json_each_row_bytes("ExceptionItemV3Local", lines.as_bytes())
            .await?;

        let reads = FindingsReads::new(pool.clone(), Some(clickhouse));
        let services = services();
        let changed = changed();
        let profile = profile();
        let touched = [services[0].clone()];
        let findings = reads
            .find(FindingsInput {
                project_id: PROJECT,
                changed: &changed,
                services: &services,
                touched: &touched,
                profile: &profile,
                now,
                commit_reader: None,
                base_commit_sha: None,
                base_ref_name: None,
                pull_request: None,
                slo_freeze_check_enforcement: None,
            })
            .await;
        assert_eq!(findings.exceptions.len(), 1, "{:?}", findings.exceptions);
        let exception = &findings.exceptions[0];
        assert_eq!(
            (
                exception.exception_id.as_str(),
                exception.exception_type.as_str(),
                exception.path.as_str(),
                exception.line,
                exception.function_name.as_deref(),
                exception.where_,
                exception.occurrences,
                exception.is_window_count,
                exception.is_unhandled,
                exception.is_new,
            ),
            (
                GROUP.to_string().as_str(),
                "TypeError",
                "services/checkout/src/billing/charge.ts",
                Some(41),
                Some("chargeCard"),
                ProductionReviewWhere::ChangedLine,
                12,
                true,
                true,
                true,
            )
        );
        let written = serde_json::to_string(&findings.exceptions)?;
        assert!(!written.contains("bob@example.com") && !written.contains("Cannot read"));
        assert_eq!(
            findings
                .incidents
                .items
                .iter()
                .map(|item| (
                    item.label.as_str(),
                    item.is_open,
                    item.mentions.as_deref(),
                    item.state.as_deref(),
                    item.severity.as_deref()
                ))
                .collect::<Vec<_>>(),
            [
                ("INC-1", true, None, Some("Investigating"), Some("Critical")),
                (
                    "INC-2",
                    false,
                    Some("services/checkout/src/billing/charge.ts"),
                    Some("Resolved"),
                    Some("Critical")
                ),
            ]
        );
        assert_eq!((findings.incidents.total, findings.incidents.open), (3, 1));
        assert_eq!(
            findings
                .services
                .iter()
                .map(|service| service.id.clone())
                .collect::<Vec<_>>(),
            [CHECKOUT.to_string()]
        );
        assert_eq!(findings.operations.len(), 3);
        assert_eq!(findings.hot_functions.len(), 1);
        assert_eq!(findings.suspect_deploys.len(), 1);
        assert!(findings.unread_sections.is_empty());

        // Without a ClickHouse to count in, each group's total is shown, and says so.
        let totals = FindingsReads::new(pool.clone(), None)
            .find(FindingsInput {
                project_id: PROJECT,
                changed: &changed,
                services: &services,
                touched: &touched,
                profile: &profile,
                now,
                commit_reader: None,
                base_commit_sha: None,
                base_ref_name: None,
                pull_request: None,
                slo_freeze_check_enforcement: None,
            })
            .await;
        assert_eq!(
            totals
                .exceptions
                .first()
                .map(|exception| (exception.occurrences, exception.is_window_count)),
            Some((52000, false))
        );
        // A read that fails is no list at all, and says the part is unread.
        pool.close().await;
        let failed = FindingsReads::new(pool, None)
            .find(FindingsInput {
                project_id: PROJECT,
                changed: &changed,
                services: &services,
                touched: &touched,
                profile: &profile,
                now,
                commit_reader: None,
                base_commit_sha: None,
                base_ref_name: None,
                pull_request: None,
                slo_freeze_check_enforcement: None,
            })
            .await;
        assert_eq!(
            failed.unread_sections,
            [
                ProductionReviewSection::Exceptions,
                ProductionReviewSection::Incidents
            ]
        );
        Ok(())
    }

    /// A history of the test's own: one commit that changed charge.ts's line 41.
    struct History;

    #[async_trait::async_trait]
    impl CommitReader for History {
        async fn compare(
            &self,
            _base: &str,
            _head: &str,
        ) -> Result<crate::suspect_commits::CommitRange, crate::suspect_commits::CommitReadError>
        {
            Ok(crate::suspect_commits::CommitRange::default())
        }

        async fn commit(
            &self,
            sha: &str,
        ) -> Result<
            (
                crate::suspect_commits::CommitSummary,
                Vec<crate::suspect_commits::CommitFile>,
            ),
            crate::suspect_commits::CommitReadError,
        > {
            Err(crate::suspect_commits::CommitReadError::Failed(format!(
                "no {sha}"
            )))
        }

        async fn pull_requests_of_commit(
            &self,
            _sha: &str,
        ) -> Result<
            Vec<crate::suspect_commits::PullRequestSummary>,
            crate::suspect_commits::CommitReadError,
        > {
            Ok(Vec::new())
        }

        fn lists_commits_of_file(&self) -> bool {
            true
        }

        async fn commits_of_file(
            &self,
            _file_path: &str,
            _reference: Option<&str>,
            _limit: usize,
        ) -> Result<
            Vec<crate::suspect_commits::CommitSummary>,
            crate::suspect_commits::CommitReadError,
        > {
            Ok(vec![crate::suspect_commits::CommitSummary {
                sha: "4444444444444444444444444444444444444444".to_string(),
                message: "feat: read card.id directly (#421)".to_string(),
                author_name: "Alice".to_string(),
                author_login: Some("alice".to_string()),
                date: Some("2026-10-22T11:00:00.000Z".to_string()),
                pull_request_numbers: Vec::new(),
            }])
        }

        fn reads_patches(&self) -> bool {
            true
        }

        async fn commit_with_patches(
            &self,
            sha: &str,
        ) -> Result<
            (
                crate::suspect_commits::CommitSummary,
                Vec<crate::suspect_commits::ChangedFile>,
            ),
            crate::suspect_commits::CommitReadError,
        > {
            Ok((
                crate::suspect_commits::CommitSummary {
                    sha: sha.to_string(),
                    ..crate::suspect_commits::CommitSummary::default()
                },
                vec![crate::suspect_commits::ChangedFile {
                    filename: "services/checkout/src/billing/charge.ts".to_string(),
                    previous_filename: None,
                    status: "modified".to_string(),
                    patch: Some(
                        "@@ -40,2 +40,3 @@\n   const amount = card.amount;\n+  const id = card.id;"
                            .to_string(),
                    ),
                }],
            ))
        }
    }

    #[tokio::test]
    async fn the_commits_that_touched_an_exceptions_line_are_named_on_it() {
        let mut exceptions = vec![ProductionReviewExceptionJson {
            exception_id: GROUP.to_string(),
            exception_type: "TypeError".to_string(),
            service_id: CHECKOUT.to_string(),
            service_name: "checkout-api".to_string(),
            path: "services/checkout/src/billing/charge.ts".to_string(),
            line: Some(41),
            function_name: Some("chargeCard".to_string()),
            where_: ProductionReviewWhere::ChangedLine,
            occurrences: 12,
            is_window_count: true,
            first_seen_at: None,
            last_seen_at: None,
            is_unhandled: true,
            is_new: true,
            suspect_commit: None,
        }];
        let commits = attribute_suspect_commits(
            &History,
            &mut exceptions,
            &[],
            None,
            Some("main"),
            Utc::now(),
        )
        .await;
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].pull_request_numbers, [421]);
        assert_eq!(commits[0].best_precision, "exact-hunk-line");
        assert_eq!(
            commits[0].matched_files,
            ["services/checkout/src/billing/charge.ts:41"]
        );
        let marked = exceptions[0].suspect_commit.as_ref();
        assert_eq!(
            marked.map(|commit| (
                commit.short_sha.as_str(),
                commit.pull_request_number,
                commit.precision.as_str()
            )),
            Some(("4444444", Some(421), "exact-hunk-line"))
        );
        // Nothing to attribute, nothing asked.
        assert!(
            attribute_suspect_commits(&History, &mut [], &[], None, None, Utc::now())
                .await
                .is_empty()
        );
    }
}
