//! What OneUptime remembers of a repository, as a coding agent is told it (Node's
//! `CodeAgentMemoryContextBuilder`, `memoryBrief`): a compact brief, strictly held to a number of
//! characters, every untrusted text in it redacted, made one line and quoted as data. The Runner
//! fences it as reference only (`<memory-reference>`).
//!
//! Its source here is the repository's lessons ([`super::store`]): the confirmed ones and those
//! from production regressions first, then the most relevant to the task's files.
//!
//! Not told yet, as Node told them: the outcomes of the repository's past code fixes in
//! production, the service's team notes, and its recurring failures with their postmortems'
//! takeaways. Node read those as an audience no person is - what every reader of the
//! repository may see (`ReadAudienceReader`) - which this server has no read for: read with a
//! person's permissions, or as OneUptime, they could carry a record into a pull request that
//! not every reader of it may see.

use std::sync::LazyLock;

use regex_automata::meta::Regex;
use serde_json::Value;

use chrono::{DateTime, Utc};

use super::model::{
    contains_prompt_injection, normalize_file_pattern, redact_lesson_secrets,
    strip_control_characters, LessonCategory, LessonSource, RankedLesson,
};
use super::store::LessonStore;
use crate::prompt_text;
use crate::redaction::{RedactionOptions, ToolResultSerializer};

/// The most characters a brief holds (`MAX_MEMORY_BRIEF_CHARS`).
pub const MAX_MEMORY_BRIEF_CHARS: usize = 4_000;
/// The most lessons read for one (`MAX_REPO_LESSONS_READ`).
pub const MAX_REPO_LESSONS_READ: usize = 12;
/// The most it tells (`MAX_REPO_LESSONS_IN_BRIEF`).
pub const MAX_REPO_LESSONS_IN_BRIEF: usize = 6;
/// The tag the Runner fences a brief in (`MEMORY_BRIEF_TAG`).
pub const MEMORY_BRIEF_TAG: &str = "memory-reference";

const MAX_LESSON_SUMMARY_IN_BRIEF_CHARS: usize = 160;
const MAX_LESSON_GUIDANCE_IN_BRIEF_CHARS: usize = 240;
const MIN_VIABLE_BUDGET_CHARS: usize = 60;
const REPOSITORY_LESSONS_HEADING: &str = "### Repository lessons";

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

/// What a brief told, by kind (`CodeAgentMemoryCounts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BriefCounts {
    /// Repository lessons told.
    pub repository_lessons: usize,
    /// Entries left out to fit.
    pub omitted: usize,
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

/// The lines of the lessons told, under their heading, with a word for those left out, the
/// closing fence tag neutralized (`renderGroupedSections`).
fn render(lines: &[String], omitted: usize, with_omitted_notice: bool) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let mut output = format!("{REPOSITORY_LESSONS_HEADING}\n{}", lines.join("\n"));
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

/// The brief of a repository's ranked lessons, held to `max_chars` (`assembleBrief`): the
/// confirmed ones and those from production regressions first, then the rest, at most
/// [`MAX_REPO_LESSONS_IN_BRIEF`]; those trying to command a model left out; as many as fit,
/// with a word for the rest. Empty when nothing is told.
pub fn assemble_brief(lessons: &[RankedLesson], max_chars: usize) -> (String, BriefCounts) {
    let mut counts = BriefCounts::default();
    if max_chars < MIN_VIABLE_BUDGET_CHARS {
        return (String::new(), counts);
    }
    let valid: Vec<&RankedLesson> = lessons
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
    // The priority each takes (Node's ranks among every source: the first two confirmed or
    // regression lessons interleave with the warnings of regressed fixes, which are not told
    // here); the order among lessons is theirs.
    let mut candidates: Vec<(usize, usize, String)> = Vec::new();
    let (mut tier1, mut tier2) = (0usize, 0usize);
    for (ranked, is_first_tier) in selected {
        let Some(line) = lesson_line(ranked) else {
            continue;
        };
        if is_first_tier {
            let priority = if tier1 < 2 {
                10 + tier1 * 2
            } else {
                20 + tier1
            };
            candidates.push((priority, tier1, line));
            tier1 += 1;
        } else {
            candidates.push((30, tier2, line));
            tier2 += 1;
        }
    }
    if candidates.is_empty() {
        return (String::new(), counts);
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut told: Vec<String> = Vec::new();
    for (_, _, line) in &candidates {
        let mut trial = told.clone();
        trial.push(line.clone());
        if render(&trial, 0, false).chars().count() <= max_chars {
            told = trial;
            counts.repository_lessons += 1;
        } else {
            counts.omitted += 1;
        }
    }
    // Even the first entry past a very tight budget: clipped cleanly.
    if told.is_empty() {
        let available = max_chars.saturating_sub(REPOSITORY_LESSONS_HEADING.chars().count() + 1);
        if available >= 20 {
            told.push(truncate_line_to_budget(&candidates[0].2, available));
            counts.repository_lessons += 1;
            counts.omitted = candidates.len() - 1;
        }
    }
    if told.is_empty() {
        return (String::new(), counts);
    }
    let mut brief = render(&told, counts.omitted, counts.omitted > 0);
    if brief.chars().count() > max_chars {
        brief = render(&told, counts.omitted, false);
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

/// The files a task names, as a brief reads them: normalized, each once whatever its case, at
/// most 25 (`sanitizeCandidateFilePaths`).
pub fn candidate_file_paths<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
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

/// What a coding agent is told OneUptime remembers of repository `code_repository_id` for a task
/// touching `candidate_file_paths` (`buildForCodeFixTask`, from the repository's lessons): those
/// ranked for the files - every one ranked, when the task names none - at most
/// [`MAX_REPO_LESSONS_READ`] read. Empty when nothing is remembered: memory never stops a task.
pub async fn build_for_code_fix_task(
    store: &LessonStore,
    project_id: &str,
    code_repository_id: &str,
    candidate_file_paths: &[String],
    now: DateTime<Utc>,
) -> String {
    let lessons = store
        .top_for_files(
            project_id,
            code_repository_id,
            candidate_file_paths,
            MAX_REPO_LESSONS_READ,
            candidate_file_paths.is_empty(),
            now,
        )
        .await;
    assemble_brief(&lessons, MAX_MEMORY_BRIEF_CHARS).0
}
