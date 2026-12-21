//! What OneUptime remembers of a repository, as a coding agent is told it (Node's
//! `CodeAgentMemoryContextBuilder`, `memoryBrief`, #13191): a compact brief, strictly held to a
//! number of characters, every untrusted text in it redacted, made one line and quoted as data.
//! The Runner fences it as reference only (`<memory-reference>`).
//!
//! It draws on four sources:
//!
//! 1. the repository's lessons ([`super::store`]): the confirmed ones and those from production
//!    regressions first, then the most relevant to the task's files;
//! 2. the outcomes of the repository's merged code fixes in production, regressed and verified,
//!    those touching the task's files first;
//! 3. the notes the team wrote on the task's services (`ServiceAINote`);
//! 4. the services' recurring failures and their postmortems' takeaways
//!    ([`crate::service_knowledge`]).
//!
//! The last three are read from the database as what every reader of the project may see
//! (`ReadAudience`, [`ou_db_pg::read_audience_reader::for_project`]): never a private incident or
//! alert, a record an owner or a label sets apart from somebody, or one read through such a
//! record - a pull request reaches more people than any one of them. What a run keeps to the
//! server (its context, outcome and diff) is read as OneUptime, only for the runs that read
//! returned, and only the names of the files it changed are written in. A pull request whose run
//! carries a private or unreadable incident or alert, a security case's, a Data Security issue's
//! and one opened from a chat are left out. When the project's narrowing cannot be read, none of
//! the three is read: they never fall back to reading as OneUptime. A source that fails leaves
//! the others told, and memory never stops a task.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use ou_db_pg::{InteractionProps, PgRow, PgService, ReadAudience};
use regex_automata::meta::Regex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::model::{
    contains_prompt_injection, matches_file_pattern, normalize_file_pattern, redact_lesson_secrets,
    strip_control_characters, LessonCategory, LessonSource, RankedLesson,
};
use super::store::LessonStore;
use crate::ai_memory::{read_or_nothing, select_of, MemoryReader};
use crate::code_task::context::carried_records;
use crate::postmortem_memory::{
    merge_unique_items, MAX_POSTMORTEM_CONTRIBUTING_FACTORS, MAX_POSTMORTEM_PREVENTION_ITEMS,
};
use crate::prompt_text;
use crate::redaction::{RedactionOptions, ToolResultSerializer};
use crate::service_knowledge::{
    read_services_of_alert, read_services_of_incident, FailureMode, NamedService, ServiceLessons,
    ServiceNotes,
};

/// The most characters a brief holds (`MAX_MEMORY_BRIEF_CHARS`).
pub const MAX_MEMORY_BRIEF_CHARS: usize = 4_000;
/// The tag the Runner fences a brief in (`MEMORY_BRIEF_TAG`).
pub const MEMORY_BRIEF_TAG: &str = "memory-reference";
/// The most lessons read for one (`MAX_REPO_LESSONS_READ`).
pub const MAX_REPO_LESSONS_READ: usize = 12;
/// The most it tells (`MAX_REPO_LESSONS_IN_BRIEF`).
pub const MAX_REPO_LESSONS_IN_BRIEF: usize = 6;
/// The most past pull requests read (`MAX_PULL_REQUEST_OUTCOMES_READ`).
pub const MAX_PULL_REQUEST_OUTCOMES_READ: u32 = 25;
/// The most of their outcomes told (`MAX_PULL_REQUEST_OUTCOMES_IN_BRIEF`).
pub const MAX_PULL_REQUEST_OUTCOMES_IN_BRIEF: usize = 4;
/// The most team notes told (`MAX_SERVICE_NOTES_IN_BRIEF`).
pub const MAX_SERVICE_NOTES_IN_BRIEF: usize = 4;
/// The most recurring failures told (`MAX_SERVICE_FAILURE_MODES_IN_BRIEF`).
pub const MAX_SERVICE_FAILURE_MODES_IN_BRIEF: usize = 3;
/// The most services a brief reads of (`MAX_MEMORY_SERVICES`).
pub const MAX_MEMORY_SERVICES: usize = 3;

const MAX_SERVICE_LOOKUP_ROWS: u32 = 100;
const MAX_LESSON_SUMMARY_IN_BRIEF_CHARS: usize = 160;
const MAX_LESSON_GUIDANCE_IN_BRIEF_CHARS: usize = 240;
const MAX_PR_TITLE_IN_BRIEF_CHARS: usize = 120;
const MAX_PR_SUMMARY_IN_BRIEF_CHARS: usize = 160;
const MAX_SERVICE_NAME_IN_BRIEF_CHARS: usize = 80;
const MAX_SERVICE_NOTE_IN_BRIEF_CHARS: usize = 260;
const MAX_FAILURE_CAUSE_IN_BRIEF_CHARS: usize = 180;
const MAX_FAILURE_TITLE_IN_BRIEF_CHARS: usize = 120;
const MAX_FAILURE_FIX_IN_BRIEF_CHARS: usize = 140;
const MAX_PREVENTION_ITEM_IN_BRIEF_CHARS: usize = 130;
const MAX_PREVENTION_ITEMS_PER_MODE: usize = 2;
const MAX_PR_FILES_LISTED: usize = 3;
const MIN_VIABLE_BUDGET_CHARS: usize = 60;

/// The recipes that fix a Data Security issue (`DATA_SECURITY_FIX_TASK_TYPES`): their pull
/// requests never enter a repository's shared memory.
const DATA_SECURITY_FIX_TASK_TYPES: [&str; 2] =
    ["FixInfrastructureCode", "FixSensitiveDataInTelemetry"];

fn compiled(pattern: &str) -> Option<Regex> {
    Regex::new(pattern).ok()
}

static BIDI: LazyLock<Option<Regex>> =
    LazyLock::new(|| compiled(r"[\x{200E}\x{200F}\x{202A}-\x{202E}\x{2066}-\x{2069}]"));
static HTML_COMMENT: LazyLock<Option<Regex>> = LazyLock::new(|| compiled(r"<!--[\s\S]*?-->"));
static CODE_FENCE: LazyLock<Option<Regex>> = LazyLock::new(|| compiled(r"```+"));
static ROLE_OR_FENCE_TAG: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compiled(
        r"(?i)<\s*/?\s*(?:system|assistant|user|instructions?|prompt|tool_call|function_call|memory-reference|repository-instructions)\b[^>]*>",
    )
});
static CHATML_TOKEN: LazyLock<Option<Regex>> =
    LazyLock::new(|| compiled(r"(?i)<\|im_(?:start|end)\|>"));
static LLAMA_SYS_TOKEN: LazyLock<Option<Regex>> =
    LazyLock::new(|| compiled(r"(?i)<<\s*/?\s*SYS\s*>>"));
static WHITESPACE_RUN: LazyLock<Option<Regex>> = LazyLock::new(|| compiled(r"\s+"));
static NOT_COMPARABLE: LazyLock<Option<Regex>> = LazyLock::new(|| compiled(r"[^a-z0-9]+"));

/// `text` with every match of `regex` replaced by `replacement`.
fn replace_all(regex: &Option<Regex>, text: &str, replacement: &str) -> String {
    let Some(regex) = regex else {
        return text.to_string();
    };
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for found in regex.find_iter(text) {
        out.push_str(text.get(copied..found.start()).unwrap_or_default());
        out.push_str(replacement);
        copied = found.end();
    }
    out.push_str(text.get(copied..).unwrap_or_default());
    out
}

/// The production outcome of a merged code fix a brief tells (`CodeAgentPullRequestOutcomeStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutcomeStatus {
    /// It held in production.
    Verified,
    /// It made production worse.
    Regressed,
}

/// One merged code fix of the repository whose production check settled
/// (`CodeAgentPullRequestOutcome`).
#[derive(Debug, Clone, PartialEq)]
pub struct PullRequestOutcome {
    /// Its pull request's record, lower case.
    pub pull_request_id: String,
    /// Its number on the code host.
    pub pull_request_number: Option<i64>,
    /// Its title, made fit.
    pub title: String,
    /// How it did.
    pub status: OutcomeStatus,
    /// What production showed, made fit.
    pub production_summary: Option<String>,
    /// The files its run changed.
    pub changed_files: Vec<String>,
    /// Of them, those the task touches too.
    pub matched_candidate_files: Vec<String>,
    /// When its outcome was decided.
    pub decided_at: DateTime<Utc>,
}

/// What a brief is assembled from (`CodeAgentMemorySources`).
#[derive(Debug, Clone, Copy, Default)]
pub struct MemorySources<'a> {
    /// The repository's lessons, ranked.
    pub repository_lessons: &'a [RankedLesson],
    /// Its merged code fixes' outcomes.
    pub pull_request_outcomes: &'a [PullRequestOutcome],
    /// The team's notes on its services.
    pub service_notes: &'a [ServiceNotes],
    /// What is known of its services' failures.
    pub service_lessons: &'a [ServiceLessons],
}

/// What a brief told, by kind (`CodeAgentMemoryCounts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BriefCounts {
    /// Repository lessons told.
    pub repository_lessons: usize,
    /// Regressed fixes told.
    pub regressed_outcomes: usize,
    /// Verified fixes told.
    pub verified_outcomes: usize,
    /// Team notes told.
    pub service_notes: usize,
    /// Recurring failures told.
    pub service_failure_modes: usize,
    /// Entries left out to fit.
    pub omitted: usize,
}

/// A section of a brief, in the order they are told (`MemorySectionKey`, `SECTION_ORDER`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Section {
    RepositoryLessons,
    PullRequestOutcomes,
    ServiceNotes,
    ServiceFailureModes,
}

impl Section {
    /// Its heading (`SECTION_HEADINGS`).
    fn heading(self) -> &'static str {
        match self {
            Self::RepositoryLessons => "### Repository lessons",
            Self::PullRequestOutcomes => "### Past code-fix outcomes in this repository",
            Self::ServiceNotes => "### Service team notes",
            Self::ServiceFailureModes => {
                "### Recurring service failure modes & postmortem takeaways"
            }
        }
    }
}

/// What an entry of a brief is, for its count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    RepositoryLesson,
    RegressedOutcome,
    VerifiedOutcome,
    ServiceNote,
    ServiceFailureMode,
}

/// One line a brief may tell, with its rank (`PrioritizedMemoryEntry`): the lower its priority,
/// the sooner it is told.
#[derive(Debug, Clone)]
struct Entry {
    section: Section,
    priority: usize,
    sub_rank: usize,
    line: String,
    kind: EntryKind,
}

/// Any closing `</memory-reference` in untrusted text neutralized, whatever its case, so it
/// cannot break out of the prompt's fence (`neutralizeMemoryClosingTag`).
pub fn neutralize_memory_closing_tag(text: &str) -> String {
    let closing = format!("</{MEMORY_BRIEF_TAG}");
    let (bytes, wanted) = (text.as_bytes(), closing.as_bytes());
    let mut out = String::with_capacity(text.len());
    let (mut from, mut at) = (0, 0);
    // The tag is ASCII: a match of its bytes, whatever their case, is whole characters.
    while at + wanted.len() <= bytes.len() {
        if bytes[at..at + wanted.len()].eq_ignore_ascii_case(wanted) {
            out.push_str(&text[from..at]);
            out.push_str("<\\/");
            out.push_str(&text[at + 2..at + wanted.len()]);
            at += wanted.len();
            from = at;
        } else {
            at += 1;
        }
    }
    out.push_str(&text[from..]);
    out
}

/// One untrusted text made fit for a brief (`sanitizeMemoryText`): redacted as lessons and as
/// what a model is shown are, without bidirectional overrides, comments, code fences, role or
/// fence tags and control characters, one line, held to `max_length`.
pub fn sanitize_memory_text(raw: &str, max_length: usize) -> String {
    if raw.is_empty() || max_length == 0 {
        return String::new();
    }
    let redacted = redact_lesson_secrets(raw);
    let serialized =
        ToolResultSerializer::redact_and_omit_embedded_data(&redacted, RedactionOptions::default())
            .text;
    let mut cleaned = replace_all(&BIDI, &serialized, "");
    cleaned = replace_all(&HTML_COMMENT, &cleaned, " ");
    cleaned = replace_all(&CODE_FENCE, &cleaned, "`");
    cleaned = replace_all(&ROLE_OR_FENCE_TAG, &cleaned, " ");
    cleaned = replace_all(&CHATML_TOKEN, &cleaned, " ");
    cleaned = replace_all(&LLAMA_SYS_TOKEN, &cleaned, " ");
    let cleaned = replace_all(&WHITESPACE_RUN, &strip_control_characters(&cleaned), " ");
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return String::new();
    }
    prompt_text::field(Some(cleaned), max_length, None)
        .trim()
        .to_string()
}

/// One untrusted text, made fit and quoted as JSON: always read as data (`quoteMemoryText`).
pub fn quote_memory_text(raw: &str, max_length: usize) -> String {
    let sanitized = sanitize_memory_text(raw, max_length);
    if sanitized.is_empty() {
        return String::new();
    }
    Value::String(sanitized).to_string()
}

fn describe_source(source: LessonSource) -> &'static str {
    match source {
        LessonSource::ProductionRegression => "production regression",
        LessonSource::RejectedPullRequest => "rejected PR",
        LessonSource::HumanMergedEdit => "human PR edit",
        LessonSource::ReviewComment => "PR review",
    }
}

fn describe_category(category: LessonCategory) -> &'static str {
    match category {
        LessonCategory::CodingConvention => "convention",
        LessonCategory::TestPattern => "testing",
        LessonCategory::ForbiddenPattern => "avoid",
        LessonCategory::DomainInvariant => "invariant",
        LessonCategory::ErrorHandling => "error-handling",
        LessonCategory::Performance => "performance",
        LessonCategory::Other => "guidance",
    }
}

/// A text as two are compared for being the same: lower-case words only.
fn comparable(text: &str) -> String {
    replace_all(&NOT_COMPARABLE, &text.to_lowercase(), " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// A name as a lookup compares it: lower-case letters and digits only (`normalizeLookupName`).
fn lookup_name(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect()
}

/// An id as the brief matches it: trimmed, lower case (`normalizeId`).
fn normalize_id(id: &str) -> String {
    id.trim().to_lowercase()
}

/// A date as a brief tells it: its day, or "unknown date" for none (`formatDateIso`).
fn format_date_iso(at: DateTime<Utc>) -> String {
    if at.timestamp_millis() <= 0 {
        return "unknown date".to_string();
    }
    at.format("%Y-%m-%d").to_string()
}

/// One lesson as a brief tells it (`formatRepositoryLessonLine`): its source, category, whether a
/// person confirmed it, its pull request and the files it is about, then its quoted summary and
/// guidance.
fn lesson_line(ranked: &RankedLesson) -> Option<String> {
    let lesson = &ranked.lesson;
    let summary = quote_memory_text(&lesson.summary, MAX_LESSON_SUMMARY_IN_BRIEF_CHARS);
    if summary.is_empty() {
        return None;
    }
    let guidance = quote_memory_text(&lesson.guidance, MAX_LESSON_GUIDANCE_IN_BRIEF_CHARS);
    let mut tags = vec![
        describe_source(lesson.source).to_string(),
        describe_category(lesson.category).to_string(),
    ];
    if lesson.human_confirmed {
        tags.push("confirmed".to_string());
    }
    if let Some(number) = lesson.pull_request_number {
        tags.push(format!("PR #{number}"));
    }
    let scopes: Vec<String> = if ranked.matched_patterns.is_empty() {
        &lesson.file_patterns
    } else {
        &ranked.matched_patterns
    }
    .iter()
    .take(2)
    .map(|pattern| sanitize_memory_text(pattern, 60))
    .filter(|scope| !scope.is_empty())
    .collect();
    if !scopes.is_empty() {
        tags.push(format!("scope: {}", scopes.join(", ")));
    }
    let tags = tags.join(" | ");
    Some(
        if !guidance.is_empty() && comparable(&lesson.guidance) != comparable(&lesson.summary) {
            format!("- [{tags}] {summary} — {guidance}")
        } else {
            format!("- [{tags}] {summary}")
        },
    )
}

/// One past fix as a brief tells it (`formatPullRequestOutcomeLine`): how it did in production,
/// its pull request and the files it changed - those the task touches first - then its quoted
/// title and what production showed.
fn outcome_line(outcome: &PullRequestOutcome) -> Option<String> {
    let title = quote_memory_text(&outcome.title, MAX_PR_TITLE_IN_BRIEF_CHARS);
    let summary = quote_memory_text(
        outcome.production_summary.as_deref().unwrap_or_default(),
        MAX_PR_SUMMARY_IN_BRIEF_CHARS,
    );
    if title.is_empty() && summary.is_empty() {
        return None;
    }
    let reference = match outcome.pull_request_number {
        Some(number) => format!("PR #{number}"),
        None => "Past PR".to_string(),
    };
    let verdict = match outcome.status {
        OutcomeStatus::Regressed => "REGRESSED in production (avoid repeating)",
        OutcomeStatus::Verified => "VERIFIED in production",
    };
    let files: Vec<String> = if outcome.matched_candidate_files.is_empty() {
        &outcome.changed_files
    } else {
        &outcome.matched_candidate_files
    }
    .iter()
    .take(MAX_PR_FILES_LISTED)
    .map(|path| sanitize_memory_text(path, 60))
    .filter(|path| !path.is_empty())
    .collect();
    let mut tags = vec![verdict.to_string(), reference];
    if !files.is_empty() {
        tags.push(format!("files: {}", files.join(", ")));
    }
    let parts: Vec<String> = [title, summary]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    Some(format!("- [{}] {}", tags.join(" | "), parts.join(" — ")))
}

/// One team note as a brief tells it (`formatServiceNoteLine`): its service, when it was written,
/// and what it says, quoted.
fn service_note_line(service_name: &str, note: &str, written_at: DateTime<Utc>) -> Option<String> {
    if note.is_empty() {
        return None;
    }
    let service = quote_memory_text(service_name, MAX_SERVICE_NAME_IN_BRIEF_CHARS);
    let service = if service.is_empty() {
        "\"service\"".to_string()
    } else {
        service
    };
    Some(format!(
        "- [Service {service} | {}] {}",
        format_date_iso(written_at),
        Value::String(note.to_string())
    ))
}

/// One recurring failure as a brief tells it (`formatFailureModeLine`): its service, how often and
/// when it was last seen, its cause (or the newest case's title), the fix that was verified, and
/// what its postmortems say prevents it - or what contributed.
fn failure_mode_line(service_name: &str, mode: &FailureMode) -> Option<String> {
    let newest = mode.cases.first()?;
    let service = quote_memory_text(service_name, MAX_SERVICE_NAME_IN_BRIEF_CHARS);
    let service = if service.is_empty() {
        "\"service\"".to_string()
    } else {
        service
    };
    let seen = if mode.cases.len() == 1 {
        "seen once".to_string()
    } else {
        format!("seen {}x", mode.cases.len())
    };
    let mut details: Vec<String> = Vec::new();
    match mode
        .cases
        .iter()
        .find_map(|case| case.cause.as_deref().filter(|cause| !cause.is_empty()))
    {
        Some(cause) => {
            let cause = quote_memory_text(cause, MAX_FAILURE_CAUSE_IN_BRIEF_CHARS);
            if !cause.is_empty() {
                details.push(format!("cause: {cause}"));
            }
        }
        None if !newest.title.is_empty() => {
            let title = quote_memory_text(&newest.title, MAX_FAILURE_TITLE_IN_BRIEF_CHARS);
            if !title.is_empty() {
                details.push(format!("symptom: {title}"));
            }
        }
        None => {}
    }
    if let Some(fix) = mode.cases.iter().find_map(|case| {
        case.fix
            .as_ref()
            .map(|fix| fix.text.as_str())
            .filter(|text| !text.is_empty())
    }) {
        let fix = quote_memory_text(fix, MAX_FAILURE_FIX_IN_BRIEF_CHARS);
        if !fix.is_empty() {
            details.push(format!("verified fix: {fix}"));
        }
    }
    let quoted = |items: Vec<String>| -> Vec<String> {
        items
            .into_iter()
            .take(MAX_PREVENTION_ITEMS_PER_MODE)
            .map(|item| quote_memory_text(&item, MAX_PREVENTION_ITEM_IN_BRIEF_CHARS))
            .filter(|item| !item.is_empty())
            .collect()
    };
    let prevention = quoted(merge_unique_items(
        mode.cases.iter().map(|case| {
            case.postmortem
                .as_ref()
                .map_or(&[][..], |takeaway| takeaway.prevention_takeaways.as_slice())
        }),
        MAX_POSTMORTEM_PREVENTION_ITEMS,
    ));
    if prevention.is_empty() {
        let factors = quoted(merge_unique_items(
            mode.cases.iter().map(|case| {
                case.postmortem
                    .as_ref()
                    .map_or(&[][..], |takeaway| takeaway.contributing_factors.as_slice())
            }),
            MAX_POSTMORTEM_CONTRIBUTING_FACTORS,
        ));
        if !factors.is_empty() {
            details.push(format!("factors: {}", factors.join("; ")));
        }
    } else {
        details.push(format!("prevention: {}", prevention.join("; ")));
    }
    if details.is_empty() {
        return None;
    }
    Some(format!(
        "- [Service {service} | {seen} | last {}] {}",
        format_date_iso(newest.happened_at),
        details.join(" | ")
    ))
}

/// The sections told, in their order, each under its heading, with a word for the entries left
/// out, the closing fence tag neutralized (`renderGroupedSections`).
fn render(grouped: &[(Section, Vec<String>)], omitted: usize, with_omitted_notice: bool) -> String {
    let mut sections: Vec<&(Section, Vec<String>)> = grouped
        .iter()
        .filter(|(_, lines)| !lines.is_empty())
        .collect();
    if sections.is_empty() {
        return String::new();
    }
    sections.sort_by_key(|(section, _)| *section);
    let mut output = sections
        .iter()
        .map(|(section, lines)| format!("{}\n{}", section.heading(), lines.join("\n")))
        .collect::<Vec<_>>()
        .join("\n\n");
    if with_omitted_notice && omitted > 0 {
        let plural = if omitted == 1 { "" } else { "s" };
        output.push_str(&format!(
            "\n\n({omitted} lower-priority memory item{plural} omitted to fit prompt budget.)"
        ));
    }
    neutralize_memory_closing_tag(&output)
}

/// `line` cut to `max_length`, a quoted text kept closed (`truncateLineToBudget`).
fn truncate_line_to_budget(line: &str, max_length: usize) -> String {
    if line.chars().count() <= max_length {
        return line.to_string();
    }
    if max_length <= 4 {
        return line.chars().take(max_length).collect();
    }
    let kept: String = line.chars().take(max_length - 4).collect();
    let kept = kept.trim_end();
    let mut quotes = 0;
    let mut previous = None;
    for character in kept.chars() {
        if character == '"' && previous != Some('\\') {
            quotes += 1;
        }
        previous = Some(character);
    }
    let suffix = if quotes % 2 == 1 { "...\"" } else { "..." };
    format!("{kept}{suffix}").chars().take(max_length).collect()
}

/// Past fixes in the order a brief weighs them (`sortPullRequestOutcomes`): regressed warnings
/// always before verified fixes, then those touching the task's files, the newest, the higher
/// number, and the id.
pub fn sort_pull_request_outcomes(outcomes: &[PullRequestOutcome]) -> Vec<PullRequestOutcome> {
    let mut sorted = outcomes.to_vec();
    sorted.sort_by(|a, b| {
        let regressed = |outcome: &PullRequestOutcome| outcome.status == OutcomeStatus::Regressed;
        regressed(b)
            .cmp(&regressed(a))
            .then_with(|| {
                b.matched_candidate_files
                    .len()
                    .cmp(&a.matched_candidate_files.len())
            })
            .then_with(|| b.decided_at.cmp(&a.decided_at))
            .then_with(|| {
                b.pull_request_number
                    .unwrap_or(0)
                    .cmp(&a.pull_request_number.unwrap_or(0))
            })
            .then_with(|| a.pull_request_id.cmp(&b.pull_request_id))
    });
    sorted
}

/// Two names in the order a person reads them: as words, whatever their case, then as written
/// (`localeCompare`).
fn by_name(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| a.cmp(b))
}

/// The brief of `sources`, held to `max_chars` (`assembleBrief`): the lessons first among
/// lessons, the warnings of regressed fixes interleaved with the two first confirmed or
/// regression lessons, then the rest by rank; those trying to command a model left out; as many
/// as fit, with a word for the rest. Empty when nothing is told.
pub fn assemble(sources: &MemorySources<'_>, max_chars: usize) -> (String, BriefCounts) {
    let mut counts = BriefCounts::default();
    if max_chars < MIN_VIABLE_BUDGET_CHARS {
        return (String::new(), counts);
    }
    let mut candidates: Vec<Entry> = Vec::new();

    // 1. The repository's lessons: the confirmed ones and those from production regressions first.
    let valid: Vec<&RankedLesson> = sources
        .repository_lessons
        .iter()
        .filter(|ranked| {
            !contains_prompt_injection(&ranked.lesson.summary)
                && !contains_prompt_injection(&ranked.lesson.guidance)
        })
        .collect();
    let is_tier1 = |ranked: &&RankedLesson| {
        ranked.lesson.source == LessonSource::ProductionRegression || ranked.lesson.human_confirmed
    };
    let selected: Vec<(&RankedLesson, bool)> = valid
        .iter()
        .filter(|ranked| is_tier1(ranked))
        .map(|ranked| (*ranked, true))
        .chain(
            valid
                .iter()
                .filter(|ranked| !is_tier1(ranked))
                .map(|ranked| (*ranked, false)),
        )
        .take(MAX_REPO_LESSONS_IN_BRIEF)
        .collect();
    let (mut tier1, mut tier2) = (0usize, 0usize);
    for (ranked, is_first_tier) in selected {
        let Some(line) = lesson_line(ranked) else {
            continue;
        };
        if is_first_tier {
            // The first two interleave with the first two regressed fixes (10/12 against 11/13),
            // so a tight budget keeps both kinds of warning.
            let priority = if tier1 < 2 {
                10 + tier1 * 2
            } else {
                20 + tier1
            };
            candidates.push(Entry {
                section: Section::RepositoryLessons,
                priority,
                sub_rank: tier1,
                line,
                kind: EntryKind::RepositoryLesson,
            });
            tier1 += 1;
        } else {
            candidates.push(Entry {
                section: Section::RepositoryLessons,
                priority: 30,
                sub_rank: tier2,
                line,
                kind: EntryKind::RepositoryLesson,
            });
            tier2 += 1;
        }
    }

    // 2. The repository's past fixes: room for two regressed and two verified, or more regressed
    // when few were verified.
    let sorted = sort_pull_request_outcomes(sources.pull_request_outcomes);
    let regressed: Vec<&PullRequestOutcome> = sorted
        .iter()
        .filter(|outcome| outcome.status == OutcomeStatus::Regressed)
        .collect();
    let verified: Vec<&PullRequestOutcome> = sorted
        .iter()
        .filter(|outcome| outcome.status == OutcomeStatus::Verified)
        .collect();
    let max_regressed =
        regressed
            .len()
            .min(2usize.max(
                MAX_PULL_REQUEST_OUTCOMES_IN_BRIEF.saturating_sub(2usize.min(verified.len())),
            ));
    let chosen_regressed = &regressed[..max_regressed];
    let chosen_verified = &verified[..verified
        .len()
        .min(MAX_PULL_REQUEST_OUTCOMES_IN_BRIEF.saturating_sub(max_regressed))];
    for (index, outcome) in chosen_regressed.iter().enumerate() {
        if let Some(line) = outcome_line(outcome) {
            candidates.push(Entry {
                section: Section::PullRequestOutcomes,
                priority: if index < 2 {
                    11 + index * 2
                } else {
                    25 + index
                },
                sub_rank: index,
                line,
                kind: EntryKind::RegressedOutcome,
            });
        }
    }
    for (index, outcome) in chosen_verified.iter().enumerate() {
        if let Some(line) = outcome_line(outcome) {
            candidates.push(Entry {
                section: Section::PullRequestOutcomes,
                priority: 60,
                sub_rank: index,
                line,
                kind: EntryKind::VerifiedOutcome,
            });
        }
    }

    // 3. The team's notes, the newest first.
    let mut notes: Vec<(&str, String, DateTime<Utc>)> = Vec::new();
    for of_service in sources.service_notes {
        let name = if of_service.service.name.is_empty() {
            "service"
        } else {
            of_service.service.name.as_str()
        };
        for note in &of_service.notes {
            let text = sanitize_memory_text(&note.note, MAX_SERVICE_NOTE_IN_BRIEF_CHARS);
            if !text.is_empty() {
                notes.push((name, text, note.written_at));
            }
        }
    }
    notes.sort_by(|a, b| {
        b.2.cmp(&a.2)
            .then_with(|| by_name(a.0, b.0))
            .then_with(|| a.1.cmp(&b.1))
    });
    for (index, (name, text, written_at)) in
        notes.iter().take(MAX_SERVICE_NOTES_IN_BRIEF).enumerate()
    {
        if let Some(line) = service_note_line(name, text, *written_at) {
            candidates.push(Entry {
                section: Section::ServiceNotes,
                priority: 40,
                sub_rank: index,
                line,
                kind: EntryKind::ServiceNote,
            });
        }
    }

    // 4. The services' recurring failures, the most often seen first.
    let mut modes: Vec<(&str, &FailureMode)> = Vec::new();
    for lessons in sources.service_lessons {
        let name = if lessons.service.name.is_empty() {
            "service"
        } else {
            lessons.service.name.as_str()
        };
        for mode in &lessons.failure_modes {
            if !mode.cases.is_empty() {
                modes.push((name, mode));
            }
        }
    }
    modes.sort_by(|a, b| {
        let newest = |mode: &FailureMode| mode.cases.first().map(|case| case.happened_at);
        b.1.cases
            .len()
            .cmp(&a.1.cases.len())
            .then_with(|| newest(b.1).cmp(&newest(a.1)))
            .then_with(|| by_name(a.0, b.0))
    });
    for (index, (name, mode)) in modes
        .iter()
        .take(MAX_SERVICE_FAILURE_MODES_IN_BRIEF)
        .enumerate()
    {
        if let Some(line) = failure_mode_line(name, mode) {
            candidates.push(Entry {
                section: Section::ServiceFailureModes,
                priority: 50,
                sub_rank: index,
                line,
                kind: EntryKind::ServiceFailureMode,
            });
        }
    }

    if candidates.is_empty() {
        return (String::new(), counts);
    }
    candidates.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then(a.sub_rank.cmp(&b.sub_rank))
    });

    // As many as fit, the highest priority first.
    let mut grouped: Vec<(Section, Vec<String>)> = Vec::new();
    let count = |counts: &mut BriefCounts, kind: EntryKind| match kind {
        EntryKind::RepositoryLesson => counts.repository_lessons += 1,
        EntryKind::RegressedOutcome => counts.regressed_outcomes += 1,
        EntryKind::VerifiedOutcome => counts.verified_outcomes += 1,
        EntryKind::ServiceNote => counts.service_notes += 1,
        EntryKind::ServiceFailureMode => counts.service_failure_modes += 1,
    };
    for entry in &candidates {
        let mut trial = grouped.clone();
        match trial
            .iter_mut()
            .find(|(section, _)| *section == entry.section)
        {
            Some((_, lines)) => lines.push(entry.line.clone()),
            None => trial.push((entry.section, vec![entry.line.clone()])),
        }
        if render(&trial, 0, false).chars().count() <= max_chars {
            grouped = trial;
            count(&mut counts, entry.kind);
        } else {
            counts.omitted += 1;
        }
    }
    // Even the first entry past a very tight budget: clipped cleanly.
    if grouped.is_empty() {
        let top = &candidates[0];
        let available = max_chars.saturating_sub(top.section.heading().chars().count() + 1);
        if available >= 20 {
            grouped.push((
                top.section,
                vec![truncate_line_to_budget(&top.line, available)],
            ));
            count(&mut counts, top.kind);
            counts.omitted = candidates.len() - 1;
        }
    }
    if grouped.is_empty() {
        return (String::new(), counts);
    }
    let mut brief = render(&grouped, counts.omitted, counts.omitted > 0);
    if brief.chars().count() > max_chars {
        brief = render(&grouped, counts.omitted, false);
    }
    if brief.chars().count() > max_chars {
        brief = brief
            .chars()
            .take(max_chars)
            .collect::<String>()
            .trim_end()
            .to_string();
    }
    (brief, counts)
}

/// The brief of a repository's ranked lessons alone, held to `max_chars` ([`assemble`]).
pub fn assemble_brief(lessons: &[RankedLesson], max_chars: usize) -> (String, BriefCounts) {
    assemble(
        &MemorySources {
            repository_lessons: lessons,
            ..MemorySources::default()
        },
        max_chars,
    )
}

/// The files a task names, as a brief reads them: normalized, each once whatever its case, at
/// most 25 (`sanitizeCandidateFilePaths`).
pub fn candidate_file_paths<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut kept = Vec::new();
    for raw in paths {
        let Some(normalized) = normalize_file_pattern(raw) else {
            continue;
        };
        if seen.insert(normalized.to_lowercase()) {
            kept.push(normalized);
        }
        if kept.len() >= 25 {
            break;
        }
    }
    kept
}

/// Of the files a past fix changed, those the task touches too (`findOverlappingFiles`): the same
/// path, one ending with the other, or one matching the other as a pattern.
fn overlapping_files(changed: &[String], candidates: &[String]) -> Vec<String> {
    let mut matched: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for file in changed {
        let lower = file.to_lowercase();
        for candidate in candidates {
            let candidate_lower = candidate.to_lowercase();
            let is_match = lower == candidate_lower
                || lower.ends_with(&format!("/{candidate_lower}"))
                || candidate_lower.ends_with(&format!("/{lower}"))
                || matches_file_pattern(file, candidate)
                || matches_file_pattern(candidate, file);
            if is_match && seen.insert(lower.clone()) {
                matched.push(file.clone());
                break;
            }
        }
    }
    matched
}

/// What a coding agent's brief is about (`CodeAgentMemoryContextInput`).
#[derive(Debug, Clone)]
pub struct MemoryBriefInput<'a> {
    /// The project.
    pub project_id: Uuid,
    /// The repository.
    pub code_repository_id: Uuid,
    /// Its name, which a service may share.
    pub repository_name: Option<&'a str>,
    /// The files the task touches.
    pub candidate_file_paths: &'a [String],
    /// Services the caller names, checked against the reader.
    pub services: &'a [NamedService],
    /// Services the caller names by id.
    pub service_ids: &'a [String],
    /// A service's name, matched when no service is named otherwise.
    pub service_name: Option<&'a str>,
    /// An incident whose services the task is about.
    pub incident_id: Option<Uuid>,
    /// An alert whose services the task is about.
    pub alert_id: Option<Uuid>,
    /// The incident the task is about itself, left out of what is known of its services.
    pub exclude_incident_id: Option<Uuid>,
    /// The alert the task is about itself.
    pub exclude_alert_id: Option<Uuid>,
    /// The task's own run, whose pull request is never a past fix.
    pub exclude_run_id: Option<Uuid>,
    /// The task's first turn.
    pub exclude_code_task_id: Option<Uuid>,
    /// The audience to read for, when the caller has one.
    pub read_audience: Option<&'a ReadAudience>,
    /// A person to read for instead.
    pub props: Option<&'a InteractionProps>,
    /// Now, for the lessons' decay.
    pub now: DateTime<Utc>,
    /// The most characters it holds; [`MAX_MEMORY_BRIEF_CHARS`] when none.
    pub max_chars: Option<usize>,
}

impl<'a> MemoryBriefInput<'a> {
    /// A brief of `code_repository_id` in `project_id` for a task touching `candidate_file_paths`,
    /// read for every reader of the project.
    pub fn new(
        project_id: Uuid,
        code_repository_id: Uuid,
        candidate_file_paths: &'a [String],
    ) -> Self {
        Self {
            project_id,
            code_repository_id,
            repository_name: None,
            candidate_file_paths,
            services: &[],
            service_ids: &[],
            service_name: None,
            incident_id: None,
            alert_id: None,
            exclude_incident_id: None,
            exclude_alert_id: None,
            exclude_run_id: None,
            exclude_code_task_id: None,
            read_audience: None,
            props: None,
            now: Utc::now(),
            max_chars: None,
        }
    }
}

/// Where a brief is read from: the shared cache's lessons, and the database. Without a database,
/// only the lessons are told.
#[derive(Clone, Copy)]
pub struct MemoryStores<'a> {
    /// The lessons.
    pub lessons: &'a LessonStore,
    /// The database.
    pub database: Option<MemoryDatabase<'a>>,
}

/// The database a brief reads: through the model layer (`db`) and as OneUptime (`pool`).
#[derive(Clone, Copy)]
pub struct MemoryDatabase<'a> {
    /// The model layer.
    pub db: &'a PgService,
    /// The database.
    pub pool: &'a PgPool,
}

impl std::fmt::Debug for MemoryStores<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryStores")
            .field("reads_the_database", &self.database.is_some())
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for MemoryDatabase<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryDatabase").finish_non_exhaustive()
    }
}

/// Whom a brief's database reads are made for (`resolveReader`).
enum Reader<'a> {
    /// What every reader of the project may read, worked out here.
    Project(ReadAudience),
    /// The caller's.
    Given(MemoryReader<'a>),
}

impl Reader<'_> {
    fn memory(&self) -> MemoryReader<'_> {
        match self {
            Self::Project(audience) => MemoryReader::Audience(audience),
            Self::Given(reader) => *reader,
        }
    }
}

/// The reader of a brief's database reads (`resolveReader`): the caller's audience or props, or
/// what every reader of the project may read. `None` when the project's narrowing cannot be read:
/// the database's memory is then not read at all, never as OneUptime.
async fn resolve_reader<'a>(
    database: MemoryDatabase<'_>,
    input: &MemoryBriefInput<'a>,
) -> Option<Reader<'a>> {
    if let Some(audience) = input.read_audience {
        return Some(Reader::Given(MemoryReader::Audience(audience)));
    }
    if let Some(props) = input.props {
        return Some(Reader::Given(MemoryReader::Person(props)));
    }
    match ou_db_pg::read_audience_reader::for_project(database.pool, input.project_id).await {
        Ok(audience) => Some(Reader::Project(audience)),
        Err(error) => {
            tracing::debug!(
                project_id = %input.project_id,
                "CodeAgentMemoryContextBuilder: could not resolve ReadAudience (fail-closed for DB memory): {error}"
            );
            None
        }
    }
}

/// What a coding agent is told OneUptime remembers of a repository (`build`): its four sources
/// read for the reader, each on its own - one that fails leaves the others - and assembled.
pub async fn build(
    stores: MemoryStores<'_>,
    input: &MemoryBriefInput<'_>,
) -> (String, BriefCounts) {
    let candidates = candidate_file_paths(input.candidate_file_paths.iter().map(String::as_str));
    let reader = match stores.database {
        Some(database) => resolve_reader(database, input)
            .await
            .map(|reader| (database, reader)),
        None => None,
    };
    let services = match &reader {
        Some((database, reader)) => {
            resolve_readable_services(*database, input, reader.memory()).await
        }
        None => Vec::new(),
    };
    let lessons = read_repository_lessons(stores, input, &candidates);
    let outcomes = async {
        match &reader {
            Some((database, reader)) => {
                read_pull_request_outcomes(*database, input, &candidates, reader.memory()).await
            }
            None => Vec::new(),
        }
    };
    let notes = async {
        match &reader {
            Some((database, reader)) if !services.is_empty() => {
                match crate::service_knowledge::read_notes(
                    database.db,
                    reader.memory(),
                    input.project_id,
                    &services,
                )
                .await
                {
                    Ok(notes) => notes,
                    Err(error) => {
                        tracing::debug!("CodeAgentMemoryContextBuilder: failed to read ServiceAINotes (non-blocking): {error}");
                        Vec::new()
                    }
                }
            }
            _ => Vec::new(),
        }
    };
    let knowledge = async {
        match &reader {
            Some((database, reader)) if !services.is_empty() => {
                match crate::service_knowledge::read(
                    database.db,
                    database.pool,
                    reader.memory(),
                    input.project_id,
                    &services,
                    input.exclude_incident_id,
                    input.exclude_alert_id,
                )
                .await
                {
                    Ok(lessons) => lessons,
                    Err(error) => {
                        tracing::debug!("CodeAgentMemoryContextBuilder: failed to read ServiceKnowledge (non-blocking): {error}");
                        Vec::new()
                    }
                }
            }
            _ => Vec::new(),
        }
    };
    let (repository_lessons, pull_request_outcomes, service_notes, service_lessons) =
        futures::join!(lessons, outcomes, notes, knowledge);
    assemble(
        &MemorySources {
            repository_lessons: &repository_lessons,
            pull_request_outcomes: &pull_request_outcomes,
            service_notes: &service_notes,
            service_lessons: &service_lessons,
        },
        input.max_chars.unwrap_or(MAX_MEMORY_BRIEF_CHARS),
    )
}

/// The brief alone (`buildForCodeFixTask`): empty when nothing is remembered. Memory never stops
/// a task.
pub async fn build_for_code_fix_task(
    stores: MemoryStores<'_>,
    input: &MemoryBriefInput<'_>,
) -> String {
    build(stores, input).await.0
}

/// The repository's lessons for the files, every one ranked when the task names none
/// (`readRepositoryLessons`).
async fn read_repository_lessons(
    stores: MemoryStores<'_>,
    input: &MemoryBriefInput<'_>,
    candidates: &[String],
) -> Vec<RankedLesson> {
    stores
        .lessons
        .top_for_files(
            &input.project_id.to_string(),
            &input.code_repository_id.to_string(),
            candidates,
            MAX_REPO_LESSONS_READ,
            candidates.is_empty(),
            input.now,
        )
        .await
}

/// A query of `entries`.
fn query<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
}

/// Any of `ids`.
fn any_of(ids: &[Uuid]) -> Value {
    json!({
        "_type": "Includes",
        "value": ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
    })
}

/// The id `row` holds in `key`, lower case.
fn id_at(row: &PgRow, key: &str) -> Option<String> {
    row.get(key)
        .and_then(ou_db_pg::relation_id::read)
        .map(|id| normalize_id(&id))
        .filter(|id| !id.is_empty())
}

/// The text `row` holds in `key`.
fn text_at<'a>(row: &'a PgRow, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}

/// When `row` says in `key`.
fn time_at(row: &PgRow, key: &str) -> Option<DateTime<Utc>> {
    text_at(row, key)
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.with_timezone(&Utc))
}

/// The ids a list of `row` holds in `key`, each a UUID, lower case, once (`CarriedRecords.ofRow`).
fn listed_ids(row: &PgRow, key: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for value in row.get(key).and_then(Value::as_array).into_iter().flatten() {
        if let Some(id) = value
            .as_str()
            .map(normalize_id)
            .filter(|id| Uuid::parse_str(id).is_ok())
        {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

/// The services a brief reads the team's notes and failures of, at most [`MAX_MEMORY_SERVICES`],
/// each as the reader may read it (`resolveReadableServices`): the ones the caller names, those
/// it names by id, an incident's or an alert's, or the service named like the task's service or
/// repository. A service set apart from the reader is never named or read.
async fn resolve_readable_services(
    database: MemoryDatabase<'_>,
    input: &MemoryBriefInput<'_>,
    reader: MemoryReader<'_>,
) -> Vec<NamedService> {
    let mut collected: Vec<NamedService> = Vec::new();
    let add = |collected: &mut Vec<NamedService>, id: &str, name: &str| {
        let key = normalize_id(id);
        if !key.is_empty() && !collected.iter().any(|known| known.id == key) {
            let name = name.trim();
            collected.push(NamedService {
                id: key,
                name: if name.is_empty() {
                    "Unnamed service".to_string()
                } else {
                    name.to_string()
                },
            });
        }
    };
    let resolved = async {
        // 1. The services the caller names, checked against the reader.
        let explicit: Vec<NamedService> = input
            .services
            .iter()
            .map(|service| NamedService {
                id: normalize_id(&service.id),
                name: service.name.clone(),
            })
            .filter(|service| !service.id.is_empty())
            .collect();
        if !explicit.is_empty() {
            let ids: Vec<String> = explicit.iter().map(|service| service.id.clone()).collect();
            let readable = readable_service_ids(database, input.project_id, &ids, reader).await;
            for service in &explicit {
                if readable.contains(&service.id) {
                    add(&mut collected, &service.id, &service.name);
                }
            }
        }
        // 2. The services named by id, read for the reader.
        let mut lookup: Vec<Uuid> = Vec::new();
        for raw in input.service_ids {
            let key = normalize_id(raw);
            if collected.iter().any(|known| known.id == key) {
                continue;
            }
            if let Ok(id) = Uuid::parse_str(&key) {
                if !lookup.contains(&id) {
                    lookup.push(id);
                }
            }
        }
        if !lookup.is_empty() && collected.len() < MAX_MEMORY_SERVICES {
            let rows = read_or_nothing(
                database.db,
                "Service",
                query([
                    ("projectId", json!(input.project_id.to_string())),
                    ("_id", any_of(&lookup)),
                ]),
                select_of(&["_id", "name"]),
                None,
                u32::try_from(lookup.len()).unwrap_or(u32::MAX),
                reader,
            )
            .await?;
            for row in &rows {
                if let Some(id) = id_at(row, "_id") {
                    add(
                        &mut collected,
                        &id,
                        text_at(row, "name").unwrap_or_default(),
                    );
                }
            }
        }
        // 3. An incident's services, read for an audience: never through a private record.
        if let (true, Some(audience), Some(incident_id)) = (
            collected.len() < MAX_MEMORY_SERVICES,
            reader.audience(),
            input.incident_id,
        ) {
            for service in
                read_services_of_incident(database.db, audience, input.project_id, incident_id)
                    .await
            {
                add(&mut collected, &service.id, &service.name);
            }
        }
        // An alert's, when it is not private.
        if let (true, Some(audience), Some(alert_id)) = (
            collected.len() < MAX_MEMORY_SERVICES,
            reader.audience(),
            input.alert_id,
        ) {
            let mut selected = select_of(&["_id", "isPrivate", "monitorId"]);
            selected.insert("services".to_string(), json!({ "_id": true, "name": true }));
            let rows = read_or_nothing(
                database.db,
                "Alert",
                query([
                    ("_id", json!(alert_id.to_string())),
                    ("projectId", json!(input.project_id.to_string())),
                ]),
                selected,
                None,
                1,
                reader,
            )
            .await?;
            if let Some(alert) = rows
                .first()
                .filter(|alert| alert.get("isPrivate") != Some(&Value::Bool(true)))
            {
                let listed: Vec<NamedService> = alert
                    .get("services")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|service| {
                        Some(NamedService {
                            id: normalize_id(&ou_db_pg::relation_id::read(service)?),
                            name: service
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string(),
                        })
                    })
                    .collect();
                let monitor = id_at(alert, "monitorId").and_then(|id| Uuid::parse_str(&id).ok());
                for service in read_services_of_alert(
                    database.db,
                    audience,
                    input.project_id,
                    &listed,
                    monitor,
                )
                .await
                {
                    add(&mut collected, &service.id, &service.name);
                }
            }
        }
        // 4. Else the service named like the task's service, or like its repository.
        let wanted_service = lookup_name(input.service_name.unwrap_or_default());
        let wanted_repository = lookup_name(input.repository_name.unwrap_or_default());
        if collected.is_empty() && (!wanted_service.is_empty() || !wanted_repository.is_empty()) {
            let mut sort = Map::new();
            sort.insert("name".to_string(), json!("ASC"));
            let table = ou_db_pg::metadata::find_table("Service").ok_or_else(|| {
                ou_db_pg::DbError::Database("No table is named Service.".to_string())
            })?;
            let mut find = reader.find_by(
                table,
                query([("projectId", json!(input.project_id.to_string()))]),
            );
            find.select = Some(select_of(&["_id", "name"]));
            find.sort = Some(sort);
            find.limit = MAX_SERVICE_LOOKUP_ROWS;
            let readable = match database.db.find_with(table, find).await {
                Ok(found) => found.rows,
                Err(
                    ou_db_pg::DbError::NotAuthorized(_) | ou_db_pg::DbError::PaymentRequired(_),
                ) => Vec::new(),
                Err(error) => return Err(error),
            };
            for wanted in [wanted_service, wanted_repository] {
                if !collected.is_empty() || wanted.is_empty() {
                    continue;
                }
                for row in &readable {
                    let (Some(id), Some(name)) = (id_at(row, "_id"), text_at(row, "name")) else {
                        continue;
                    };
                    if !lookup_name(name).is_empty() && lookup_name(name) == wanted {
                        add(&mut collected, &id, name);
                    }
                }
            }
        }
        Ok::<(), ou_db_pg::DbError>(())
    };
    if let Err(error) = resolved.await {
        tracing::debug!(
            "CodeAgentMemoryContextBuilder: failed to resolve linked services (non-blocking): {error}"
        );
    }
    collected.truncate(MAX_MEMORY_SERVICES);
    collected
}

/// Of some services, those the reader reads, by id (`filterReadableServiceIds`): nothing when the
/// read fails.
async fn readable_service_ids(
    database: MemoryDatabase<'_>,
    project_id: Uuid,
    ids: &[String],
    reader: MemoryReader<'_>,
) -> HashSet<String> {
    let read = async {
        if let Some(audience) = reader.audience() {
            return ou_db_pg::read_audience_reader::read_readable_ids(
                database.db,
                "Service",
                ids,
                audience,
            )
            .await;
        }
        let valid: Vec<Uuid> = ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        if valid.is_empty() {
            return Ok(HashSet::new());
        }
        let rows = read_or_nothing(
            database.db,
            "Service",
            query([
                ("projectId", json!(project_id.to_string())),
                ("_id", any_of(&valid)),
            ]),
            select_of(&["_id"]),
            None,
            u32::try_from(valid.len()).unwrap_or(u32::MAX),
            reader,
        )
        .await?;
        Ok(rows.iter().filter_map(|row| id_at(row, "_id")).collect())
    };
    match read.await {
        Ok(readable) => readable,
        Err(error) => {
            tracing::debug!(
                "CodeAgentMemoryContextBuilder: failed service readability check (fail-closed): {error}"
            );
            HashSet::new()
        }
    }
}

/// A run, as a brief weighs whether its pull request's outcome may be told.
#[derive(Debug, Clone, Default)]
struct RunFacts {
    project_id: Option<String>,
    run_type: Option<String>,
    code_fix_task_type: Option<String>,
    code_task_id: Option<String>,
    carried_incident_ids: Vec<String>,
    carried_alert_ids: Vec<String>,
    triggered_by_incident_id: Option<String>,
    triggered_by_alert_id: Option<String>,
    triggered_by_security_case_id: Option<String>,
    triggered_by_data_security_issue_id: Option<String>,
    task_context: Option<Value>,
    task_outcome: Option<Value>,
    code_changes: Option<Value>,
}

impl RunFacts {
    fn of(row: &PgRow) -> Self {
        let text = |key: &str| {
            text_at(row, key)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        Self {
            project_id: id_at(row, "projectId"),
            run_type: text("runType"),
            code_fix_task_type: text("codeFixTaskType"),
            code_task_id: id_at(row, "codeTaskId"),
            carried_incident_ids: listed_ids(row, "carriedIncidentIds"),
            carried_alert_ids: listed_ids(row, "carriedAlertIds"),
            triggered_by_incident_id: id_at(row, "triggeredByIncidentId"),
            triggered_by_alert_id: id_at(row, "triggeredByAlertId"),
            triggered_by_security_case_id: id_at(row, "triggeredBySecurityCaseId"),
            triggered_by_data_security_issue_id: id_at(row, "triggeredByDataSecurityIssueId"),
            task_context: None,
            task_outcome: None,
            code_changes: None,
        }
    }

    /// Whether its pull request never enters a repository's shared memory (`isRestrictedRun`):
    /// not a code fix, a security case's or a Data Security issue's.
    fn is_restricted(&self) -> bool {
        self.run_type
            .as_deref()
            .is_some_and(|run_type| run_type != "CodeFix")
            || self.triggered_by_security_case_id.is_some()
            || self.triggered_by_data_security_issue_id.is_some()
            || self
                .code_fix_task_type
                .as_deref()
                .is_some_and(|task_type| DATA_SECURITY_FIX_TASK_TYPES.contains(&task_type))
    }

    /// The incidents and alerts it carries: its lists, its request's context, and what started
    /// it (`CarriedRecords.ofRow`, `ofTaskContext`, `of`).
    fn carried(&self, incidents: &mut Vec<String>, alerts: &mut Vec<String>) {
        let push = |list: &mut Vec<String>, id: &str| {
            let id = normalize_id(id);
            if Uuid::parse_str(&id).is_ok() && !list.contains(&id) {
                list.push(id);
            }
        };
        for id in &self.carried_incident_ids {
            push(incidents, id);
        }
        for id in &self.carried_alert_ids {
            push(alerts, id);
        }
        let context: Vec<Value> = self
            .task_context
            .as_ref()
            .and_then(|context| context.get("request"))
            .and_then(|request| request.get("context"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let (from_incidents, from_alerts) = carried_records(&context);
        for id in &from_incidents {
            push(incidents, id);
        }
        for id in &from_alerts {
            push(alerts, id);
        }
        if let Some(id) = &self.triggered_by_incident_id {
            push(incidents, id);
        }
        if let Some(id) = &self.triggered_by_alert_id {
            push(alerts, id);
        }
    }

    /// The files it changed: its diff's, then its outcome's (`extractChangedFilesFromRun`).
    fn changed_files(&self) -> Vec<String> {
        let paths = |value: Option<&Value>, key: &str| -> Vec<String> {
            value
                .and_then(|value| value.get(key))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|file| file.get("path").and_then(Value::as_str))
                .filter(|path| !path.is_empty())
                .map(str::to_string)
                .collect()
        };
        let mut raw = paths(self.code_changes.as_ref(), "files");
        raw.extend(paths(self.task_outcome.as_ref(), "filesChanged"));
        candidate_file_paths(raw.iter().map(String::as_str))
    }
}

/// A run's context, outcome and diff, as OneUptime keeps them to itself.
type KeptToServer = (Option<Value>, Option<Value>, Option<Value>);

/// What OneUptime keeps of each run to itself - its context, outcome and diff, which nobody reads
/// through the API (`readWhatRunsKeepToServer`): for the runs the reader's own read returned and
/// no other, read as OneUptime. A run this read no longer returns (deleted since) is left out, as
/// one the reader may not read is: what it carries cannot be checked.
async fn read_what_runs_keep_to_server(
    pool: &PgPool,
    project_id: Uuid,
    runs: Vec<(String, RunFacts)>,
    with_outcome: bool,
) -> Result<Vec<(String, RunFacts)>, sqlx::Error> {
    let ids: Vec<Uuid> = runs
        .iter()
        .filter_map(|(id, _)| Uuid::parse_str(id).ok())
        .collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "taskContext", "taskOutcome", "codeChanges" FROM "AIRun"
            WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    let mut kept: HashMap<String, KeptToServer> = HashMap::new();
    for row in &rows {
        let id: Uuid = row.try_get("_id")?;
        kept.insert(
            id.to_string(),
            (
                row.try_get("taskContext")?,
                row.try_get("taskOutcome")?,
                row.try_get("codeChanges")?,
            ),
        );
    }
    Ok(runs
        .into_iter()
        .filter_map(|(id, mut run)| {
            let (context, outcome, changes) = kept.remove(&id)?;
            run.task_context = context;
            if with_outcome {
                run.task_outcome = outcome;
                run.code_changes = changes;
            }
            Some((id, run))
        })
        .collect())
}

/// The runs of `ids` as the reader reads them, with what they keep to the server.
async fn read_runs(
    database: MemoryDatabase<'_>,
    project_id: Uuid,
    ids: &[Uuid],
    reader: MemoryReader<'_>,
    with_outcome: bool,
) -> Result<Vec<(String, RunFacts)>, ou_db_pg::DbError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = read_or_nothing(
        database.db,
        "AIRun",
        query([
            ("projectId", json!(project_id.to_string())),
            ("_id", any_of(ids)),
        ]),
        select_of(&[
            "_id",
            "projectId",
            "runType",
            "codeFixTaskType",
            "codeTaskId",
            "carriedIncidentIds",
            "carriedAlertIds",
            "triggeredByIncidentId",
            "triggeredByAlertId",
            "triggeredBySecurityCaseId",
            "triggeredByDataSecurityIssueId",
        ]),
        None,
        u32::try_from(ids.len()).unwrap_or(u32::MAX),
        reader,
    )
    .await?;
    let project = project_id.to_string();
    let runs: Vec<(String, RunFacts)> = rows
        .iter()
        .filter_map(|row| {
            let id = id_at(row, "_id")?;
            let run = RunFacts::of(row);
            run.project_id
                .as_deref()
                .is_none_or(|of| of == project)
                .then_some((id, run))
        })
        .collect();
    read_what_runs_keep_to_server(database.pool, project_id, runs, with_outcome)
        .await
        .map_err(|error| {
            ou_db_pg::DbError::Database(format!("Reading what the runs keep failed: {error}"))
        })
}

/// Of some incidents or alerts, those the reader reads and that are not private, by id
/// (`readSafeIncidentIds`, `readSafeAlertIds`). Nothing when the read fails: what cannot be checked
/// is left out.
async fn read_safe_ids(
    database: MemoryDatabase<'_>,
    table: &str,
    project_id: Uuid,
    ids: &[String],
    reader: MemoryReader<'_>,
) -> HashSet<String> {
    let valid: Vec<Uuid> = ids
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    if valid.is_empty() {
        return HashSet::new();
    }
    match read_or_nothing(
        database.db,
        table,
        query([
            ("projectId", json!(project_id.to_string())),
            ("_id", any_of(&valid)),
        ]),
        select_of(&["_id", "isPrivate"]),
        None,
        u32::try_from(valid.len()).unwrap_or(u32::MAX),
        reader,
    )
    .await
    {
        Ok(rows) => rows
            .iter()
            .filter(|row| row.get("isPrivate") != Some(&Value::Bool(true)))
            .filter_map(|row| id_at(row, "_id"))
            .collect(),
        Err(error) => {
            tracing::debug!(
                "CodeAgentMemoryContextBuilder: {table} privacy check failed (fail-closed): {error}"
            );
            HashSet::new()
        }
    }
}

/// The repository's merged code fixes whose production check settled as regressed or verified,
/// as the reader reads them (`readPullRequestOutcomes`): never one of a security case, a Data
/// Security issue, a chat, or the task itself, nor one whose run - or its first turn - the reader
/// may not read, or that carries an incident or alert the reader may not read or that is private.
async fn read_pull_request_outcomes(
    database: MemoryDatabase<'_>,
    input: &MemoryBriefInput<'_>,
    candidates: &[String],
    reader: MemoryReader<'_>,
) -> Vec<PullRequestOutcome> {
    match read_pull_request_outcomes_or_fail(database, input, candidates, reader).await {
        Ok(outcomes) => outcomes,
        Err(error) => {
            tracing::debug!(
                "CodeAgentMemoryContextBuilder: failed to read past pull request outcomes (non-blocking): {error}"
            );
            Vec::new()
        }
    }
}

async fn read_pull_request_outcomes_or_fail(
    database: MemoryDatabase<'_>,
    input: &MemoryBriefInput<'_>,
    candidates: &[String],
    reader: MemoryReader<'_>,
) -> Result<Vec<PullRequestOutcome>, ou_db_pg::DbError> {
    let pull_requests = read_or_nothing(
        database.db,
        "AIAgentTaskPullRequest",
        query([
            ("projectId", json!(input.project_id.to_string())),
            (
                "codeRepositoryId",
                json!(input.code_repository_id.to_string()),
            ),
            ("pullRequestState", json!("merged")),
            (
                "productionStatus",
                json!({ "_type": "Includes", "value": ["Regressed", "Verified"] }),
            ),
        ]),
        select_of(&[
            "_id",
            "projectId",
            "aiRunId",
            "codeRepositoryId",
            "pullRequestNumber",
            "title",
            "pullRequestState",
            "productionStatus",
            "productionSummary",
            "productionStatusAt",
            "mergedAt",
            "createdAt",
            "carriedIncidentIds",
            "carriedAlertIds",
            "securityCaseId",
        ]),
        Some(("createdAt", "DESC")),
        MAX_PULL_REQUEST_OUTCOMES_READ,
        reader,
    )
    .await?;
    if pull_requests.is_empty() {
        return Ok(Vec::new());
    }
    let project = input.project_id.to_string();
    let repository = input.code_repository_id.to_string();
    let excluded_run = input.exclude_run_id.map(|id| id.to_string());
    let excluded_task = input.exclude_code_task_id.map(|id| id.to_string());

    let mut eligible: Vec<&PgRow> = Vec::new();
    let mut run_ids: Vec<Uuid> = Vec::new();
    for pull_request in &pull_requests {
        if id_at(pull_request, "projectId").is_some_and(|of| of != project)
            || id_at(pull_request, "codeRepositoryId").is_some_and(|of| of != repository)
            || text_at(pull_request, "pullRequestState") != Some("merged")
            || !matches!(
                text_at(pull_request, "productionStatus"),
                Some("Verified" | "Regressed")
            )
        {
            continue;
        }
        // A security case's pull request, and one opened from a chat (no run), never enter a
        // repository's shared memory.
        if id_at(pull_request, "securityCaseId").is_some() {
            continue;
        }
        let Some(run_id) = id_at(pull_request, "aiRunId") else {
            continue;
        };
        if excluded_run.as_deref() == Some(run_id.as_str()) {
            continue;
        }
        eligible.push(pull_request);
        if let Ok(run_id) = Uuid::parse_str(&run_id) {
            if !run_ids.contains(&run_id) {
                run_ids.push(run_id);
            }
        }
    }
    if eligible.is_empty() {
        return Ok(Vec::new());
    }

    let mut runs: HashMap<String, RunFacts> =
        read_runs(database, input.project_id, &run_ids, reader, true)
            .await?
            .into_iter()
            .collect();
    // A reply's run takes its privacy from its task's first turn too.
    let mut first_turn_ids: Vec<Uuid> = Vec::new();
    for (run_id, run) in &runs {
        if let Some(task_id) = run.code_task_id.as_deref() {
            if task_id != run_id && !runs.contains_key(task_id) {
                if let Ok(task_id) = Uuid::parse_str(task_id) {
                    if !first_turn_ids.contains(&task_id) {
                        first_turn_ids.push(task_id);
                    }
                }
            }
        }
    }
    for (id, run) in read_runs(database, input.project_id, &first_turn_ids, reader, false).await? {
        runs.insert(id, run);
    }

    let mut candidates_with_records: Vec<(&PgRow, &RunFacts, Vec<String>, Vec<String>)> =
        Vec::new();
    let (mut all_incidents, mut all_alerts): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    for pull_request in eligible {
        let Some(run_id) = id_at(pull_request, "aiRunId") else {
            continue;
        };
        // A run the reader may not read leaves its pull request out.
        let Some(run) = runs.get(&run_id) else {
            continue;
        };
        if let Some(excluded) = excluded_task.as_deref() {
            if run_id == excluded || run.code_task_id.as_deref() == Some(excluded) {
                continue;
            }
        }
        if run.is_restricted() {
            continue;
        }
        let mut first_turn: Option<&RunFacts> = None;
        if let Some(task_id) = run.code_task_id.as_deref().filter(|task| *task != run_id) {
            match runs.get(task_id) {
                Some(turn) if !turn.is_restricted() => first_turn = Some(turn),
                // A reply whose task cannot be read, or is restricted, is left out.
                _ => continue,
            }
        }
        let (mut incidents, mut alerts) = (Vec::new(), Vec::new());
        let pull_request_lists = RunFacts {
            carried_incident_ids: listed_ids(pull_request, "carriedIncidentIds"),
            carried_alert_ids: listed_ids(pull_request, "carriedAlertIds"),
            ..RunFacts::default()
        };
        pull_request_lists.carried(&mut incidents, &mut alerts);
        run.carried(&mut incidents, &mut alerts);
        if let Some(turn) = first_turn {
            turn.carried(&mut incidents, &mut alerts);
        }
        for id in &incidents {
            if !all_incidents.contains(id) {
                all_incidents.push(id.clone());
            }
        }
        for id in &alerts {
            if !all_alerts.contains(id) {
                all_alerts.push(id.clone());
            }
        }
        candidates_with_records.push((pull_request, run, incidents, alerts));
    }
    if candidates_with_records.is_empty() {
        return Ok(Vec::new());
    }
    // Every incident and alert they carry or were started by: one the reader may read, and not
    // private.
    let safe_incidents = read_safe_ids(
        database,
        "Incident",
        input.project_id,
        &all_incidents,
        reader,
    )
    .await;
    let safe_alerts = read_safe_ids(database, "Alert", input.project_id, &all_alerts, reader).await;

    let mut outcomes: Vec<PullRequestOutcome> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (pull_request, run, incidents, alerts) in candidates_with_records {
        if incidents.iter().any(|id| !safe_incidents.contains(id))
            || alerts.iter().any(|id| !safe_alerts.contains(id))
        {
            continue;
        }
        let number = pull_request
            .get("pullRequestNumber")
            .and_then(Value::as_i64)
            .filter(|number| *number > 0);
        let id = id_at(pull_request, "_id")
            .or_else(|| number.map(|number| format!("pr-{number}")))
            .unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        let dedup = match number {
            Some(number) => format!("num:{number}"),
            None => format!("id:{id}"),
        };
        if !seen.insert(dedup) {
            continue;
        }
        let changed_files = run.changed_files();
        let matched_candidate_files = overlapping_files(&changed_files, candidates);
        let status = if text_at(pull_request, "productionStatus") == Some("Regressed") {
            OutcomeStatus::Regressed
        } else {
            OutcomeStatus::Verified
        };
        let decided_at = time_at(pull_request, "productionStatusAt")
            .or_else(|| time_at(pull_request, "mergedAt"))
            .or_else(|| time_at(pull_request, "createdAt"))
            .unwrap_or(DateTime::<Utc>::UNIX_EPOCH);
        outcomes.push(PullRequestOutcome {
            pull_request_id: id,
            pull_request_number: number,
            title: sanitize_memory_text(
                text_at(pull_request, "title").unwrap_or_default(),
                MAX_PR_TITLE_IN_BRIEF_CHARS,
            ),
            status,
            production_summary: text_at(pull_request, "productionSummary")
                .map(|summary| sanitize_memory_text(summary, MAX_PR_SUMMARY_IN_BRIEF_CHARS))
                .filter(|summary| !summary.is_empty()),
            changed_files,
            matched_candidate_files,
            decided_at,
        });
    }
    Ok(sort_pull_request_outcomes(&outcomes))
}

#[cfg(test)]
#[path = "brief_tests.rs"]
mod brief_tests;
