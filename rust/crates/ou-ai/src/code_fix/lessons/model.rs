//! A repository's lessons, as OneUptime keeps them (Node's `Types/AI/CodeRepositoryLesson`):
//! concise, redacted engineering lessons learned from human edits pushed after OneUptime AI's
//! last commit before a pull request merged, from human review comments on its pull requests,
//! and from fixes that regressed in production.
//!
//! Pure: the lesson, its sources and categories, strict length and secret sanitization,
//! prompt-injection refusal, a deterministic fingerprint, confidence that decays with time,
//! deduplication and reinforcement, file patterns and their matching, and ranking for the files
//! a task touches. Lengths count characters.

use std::cmp::Ordering;
use std::sync::LazyLock;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use regex_automata::meta::Regex;
use regex_automata::util::captures::Captures;
use regex_automata::Input;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::prompt_text;

/// The most lessons kept for one repository (`MAX_LESSONS_PER_REPOSITORY`).
pub const MAX_LESSONS_PER_REPOSITORY: usize = 100;
/// The longest a lesson's summary is (`MAX_LESSON_SUMMARY_LENGTH`).
pub const MAX_LESSON_SUMMARY_LENGTH: usize = 200;
/// The longest its guidance is (`MAX_LESSON_GUIDANCE_LENGTH`).
pub const MAX_LESSON_GUIDANCE_LENGTH: usize = 600;
/// The most file patterns a lesson is bound to (`MAX_LESSON_FILE_PATTERNS`).
pub const MAX_LESSON_FILE_PATTERNS: usize = 10;
/// The longest one is (`MAX_LESSON_FILE_PATTERN_LENGTH`).
pub const MAX_LESSON_FILE_PATTERN_LENGTH: usize = 160;
/// The longest a pull request's address is (`MAX_LESSON_PR_URL_LENGTH`).
pub const MAX_LESSON_PR_URL_LENGTH: usize = 500;
/// How long a lesson is kept unless reinforced (`DEFAULT_LESSON_TTL_DAYS`).
pub const DEFAULT_LESSON_TTL_DAYS: i64 = 180;
/// And one a person confirmed (`CONFIRMED_LESSON_TTL_DAYS`).
pub const CONFIRMED_LESSON_TTL_DAYS: i64 = 365;
/// The half-life of a lesson's confidence (`DEFAULT_CONFIDENCE_HALF_LIFE_DAYS`).
pub const DEFAULT_CONFIDENCE_HALF_LIFE_DAYS: f64 = 90.0;
/// And of a confirmed one's (`CONFIRMED_CONFIDENCE_HALF_LIFE_DAYS`).
pub const CONFIRMED_CONFIDENCE_HALF_LIFE_DAYS: f64 = 365.0;
/// What a confirmed lesson's confidence never decays under before it expires
/// (`CONFIRMED_CONFIDENCE_FLOOR`).
pub const CONFIRMED_CONFIDENCE_FLOOR: f64 = 0.75;
/// The least confidence a lesson is ranked with (`MIN_ACTIVE_LESSON_CONFIDENCE`).
pub const MIN_ACTIVE_LESSON_CONFIDENCE: f64 = 0.05;
/// What a secret is replaced by (`CODE_REPOSITORY_LESSON_REDACTED`).
pub const CODE_REPOSITORY_LESSON_REDACTED: &str = "[REDACTED]";

/// Where a lesson was learned (`CodeRepositoryLessonSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LessonSource {
    /// Human edits pushed after OneUptime AI's last commit, before the merge.
    HumanMergedEdit,
    /// A human review comment.
    ReviewComment,
    /// A comment on a pull request closed without merging.
    RejectedPullRequest,
    /// A merged fix that regressed in production.
    ProductionRegression,
}

impl LessonSource {
    /// Its name, as stored.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HumanMergedEdit => "HumanMergedEdit",
            Self::ReviewComment => "ReviewComment",
            Self::RejectedPullRequest => "RejectedPullRequest",
            Self::ProductionRegression => "ProductionRegression",
        }
    }

    /// The source a stored name is (`isValidCodeRepositoryLessonSource`).
    pub fn parse(name: &str) -> Option<Self> {
        [
            Self::HumanMergedEdit,
            Self::ReviewComment,
            Self::RejectedPullRequest,
            Self::ProductionRegression,
        ]
        .into_iter()
        .find(|source| source.as_str() == name)
    }

    /// What ranking adds for a lesson from here (`sourcePriorityBonus`).
    fn priority_bonus(self) -> f64 {
        match self {
            Self::ProductionRegression => 0.18,
            Self::RejectedPullRequest => 0.12,
            Self::HumanMergedEdit => 0.08,
            Self::ReviewComment => 0.05,
        }
    }
}

/// What a lesson is about (`CodeRepositoryLessonCategory`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LessonCategory {
    /// A convention of the repository's code.
    CodingConvention,
    /// How it is tested.
    TestPattern,
    /// Something not to do.
    ForbiddenPattern,
    /// A rule of its domain: tenancy, permissions, privacy.
    DomainInvariant,
    /// How errors and edge cases are handled.
    ErrorHandling,
    /// How it is kept fast.
    Performance,
    /// Anything else.
    Other,
}

impl LessonCategory {
    /// Its name, as stored.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CodingConvention => "CodingConvention",
            Self::TestPattern => "TestPattern",
            Self::ForbiddenPattern => "ForbiddenPattern",
            Self::DomainInvariant => "DomainInvariant",
            Self::ErrorHandling => "ErrorHandling",
            Self::Performance => "Performance",
            Self::Other => "Other",
        }
    }

    /// The category a stored name is (`isValidCodeRepositoryLessonCategory`).
    pub fn parse(name: &str) -> Option<Self> {
        [
            Self::CodingConvention,
            Self::TestPattern,
            Self::ForbiddenPattern,
            Self::DomainInvariant,
            Self::ErrorHandling,
            Self::Performance,
            Self::Other,
        ]
        .into_iter()
        .find(|category| category.as_str() == name)
    }
}

/// One lesson of a repository, as stored (`CodeRepositoryLesson`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Lesson {
    /// Its id.
    pub id: String,
    /// What it is deduplicated by ([`lesson_fingerprint`]).
    pub fingerprint: String,
    /// The project, lower-case.
    pub project_id: String,
    /// The repository, lower-case.
    pub code_repository_id: String,
    /// Where it was learned.
    pub source: LessonSource,
    /// What it is about.
    pub category: LessonCategory,
    /// One line.
    pub summary: String,
    /// What to do.
    pub guidance: String,
    /// The files it is about; none for the whole repository.
    pub file_patterns: Vec<String>,
    /// The pull request it was learned from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request_number: Option<i64>,
    /// Its address.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request_url: Option<String>,
    /// How sure it is, from 0 to 1, when last reinforced.
    pub confidence: f64,
    /// How many times it was learned.
    pub reinforcement_count: i64,
    /// Whether a person confirmed it.
    pub human_confirmed: bool,
    /// When it was first learned, as an ISO date.
    pub created_at: String,
    /// When it last changed.
    pub updated_at: String,
    /// When it was last learned again.
    pub last_reinforced_at: String,
    /// When it is forgotten.
    pub expires_at: String,
}

/// A lesson as an extractor proposes it, before it is sanitized and kept
/// (`CodeRepositoryLessonCandidate`).
#[derive(Debug, Clone, PartialEq)]
pub struct LessonCandidate {
    /// Where it was learned.
    pub source: LessonSource,
    /// What it is about.
    pub category: LessonCategory,
    /// One line.
    pub summary: String,
    /// What to do.
    pub guidance: String,
    /// The files it is about.
    pub file_patterns: Vec<String>,
    /// The pull request it was learned from.
    pub pull_request_number: Option<i64>,
    /// Its address.
    pub pull_request_url: Option<String>,
    /// How sure it is; 0.65 (0.95 confirmed) when none.
    pub confidence: Option<f64>,
    /// Whether a person confirmed it.
    pub human_confirmed: bool,
}

/// A lesson ranked for the files of a task (`RankedCodeRepositoryLesson`).
#[derive(Debug, Clone, PartialEq)]
pub struct RankedLesson {
    /// The lesson.
    pub lesson: Lesson,
    /// Its rank: the higher, the sooner.
    pub score: f64,
    /// Its confidence now.
    pub decayed_confidence: f64,
    /// Its patterns the files matched.
    pub matched_patterns: Vec<String>,
}

/// A lesson merged into a repository's (`MergeCodeRepositoryLessonResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct MergedLessons {
    /// The repository's lessons now.
    pub lessons: Vec<Lesson>,
    /// The lesson as it was kept.
    pub merged: Lesson,
    /// Whether it reinforced one already known.
    pub was_reinforced: bool,
    /// How many were dropped to keep at most the most allowed.
    pub evicted_count: usize,
}

const DAY_SECONDS: i64 = 24 * 60 * 60;

/// One rule of the lessons' redaction: a pattern, what replaces it, and when a match it found
/// is one (the lookarounds Node's patterns hold).
struct SecretRule {
    regex: Regex,
    replacement: &'static str,
    accept: AcceptMatch,
}

fn always(_: &str, _: &Captures) -> bool {
    true
}

/// `\b(Bearer|Basic|Token)\s+(?=…[0-9._~+/=-])`: a token holding a digit or a symbol.
fn token_has_digit_or_symbol(text: &str, captures: &Captures) -> bool {
    captures
        .get_group(2)
        .and_then(|span| text.get(span.range()))
        .is_some_and(|token| token.contains(|c: char| c.is_ascii_digit() || "._~+/=-".contains(c)))
}

/// `(?!\[REDACTED\])` before a bare value: one redacted already is left.
fn value_not_redacted_already(text: &str, captures: &Captures) -> bool {
    let Some(span) = captures.get_group(3) else {
        return true;
    };
    let value = text.get(span.range()).unwrap_or_default();
    let is_bare = !value.starts_with(['"', '\'']) && !starts_with_auth_scheme(value);
    !(is_bare
        && text
            .get(span.start..)
            .is_some_and(|rest| rest.starts_with(CODE_REPOSITORY_LESSON_REDACTED)))
}

fn starts_with_auth_scheme(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    ["bearer", "basic", "token"].iter().any(|scheme| {
        lower
            .strip_prefix(scheme)
            .is_some_and(|rest| rest.starts_with(char::is_whitespace))
    })
}

/// `(?<![A-Za-z0-9_-])`: a token not glued to a word before it.
fn not_glued_before(text: &str, captures: &Captures) -> bool {
    let Some(found) = captures.get_match() else {
        return false;
    };
    !text
        .get(..found.start())
        .and_then(|before| before.chars().next_back())
        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Whether a match of a rule is redacted, given the text and the match: the lookarounds
/// Node's patterns had, which this engine has not.
type AcceptMatch = fn(&str, &Captures) -> bool;

const SECRET_WORDS: &str = "password|passwd|passphrase|secret|token|credential|authorization|cookie|api[_-]?key|private[_-]?key|access[_-]?key|connection[_-]?string|dsn";

/// Node's `LESSON_SECRET_PATTERNS`, in their order.
static SECRET_RULES: LazyLock<Vec<SecretRule>> = LazyLock::new(|| {
    let json_key = format!(
        r#"(?i)"([A-Za-z0-9_.-]{{0,32}}(?:{SECRET_WORDS})[A-Za-z0-9_.-]{{0,32}})"(\s*:\s*)"(?:[^"\\]|\\.)*""#
    );
    let key_value = format!(
        r#"(?i)\b([A-Za-z0-9_.-]{{0,32}}(?:{SECRET_WORDS})[A-Za-z0-9_.-]{{0,32}})(\s*[=:]\s*)("[^"]*"|'[^']*'|(?:Bearer|Basic|Token)\s+[^\s,;&)\]}}"']+|[^\s,;&)\]}}"']{{4,}})"#
    );
    let rules: Vec<(String, &'static str, AcceptMatch)> = vec![
        (
            r"(?i)\b(Bearer|Basic|Token)\s+([A-Za-z0-9._~+/=-]{8,})".to_string(),
            "$1 [REDACTED]",
            token_has_digit_or_symbol,
        ),
        (json_key, r#""$1"$2"[REDACTED]""#, always),
        (key_value, "$1$2[REDACTED]", value_not_redacted_already),
        (
            r"(?i)\b([a-z][a-z0-9+.-]{0,32}://)([^\s/:@]+):[^\s/@]+@".to_string(),
            "$1$2:[REDACTED]@",
            always,
        ),
        (
            r"eyJ[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}".to_string(),
            "[REDACTED]",
            not_glued_before,
        ),
        (
            r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{16,}\b|\bgithub_pat_[A-Za-z0-9_]{20,}\b"
                .to_string(),
            "[REDACTED]",
            always,
        ),
        (
            r"\b(?:glpat|gldt|glrt|glcbt|glsoat|gloas)-[A-Za-z0-9_-]{12,}\b".to_string(),
            "[REDACTED]",
            always,
        ),
        (
            r"\b(?:sk-(?:proj-|ant-|live-|test-)?)[A-Za-z0-9_-]{16,}\b".to_string(),
            "[REDACTED]",
            always,
        ),
        (r"\bnpm_[A-Za-z0-9]{20,}\b".to_string(), "[REDACTED]", always),
        (r"\bpypi-[A-Za-z0-9_-]{20,}\b".to_string(), "[REDACTED]", always),
        (r"(?i)\bxox[abeprs]-[A-Za-z0-9-]{8,}\b".to_string(), "[REDACTED]", always),
        (r"(?i)\bxapp-[A-Za-z0-9-]{8,}\b".to_string(), "[REDACTED]", always),
        (
            r"\b(?:AKIA|ASIA|AGPA|AIDA|AROA|AIPA|ANPA|ANVA|ASCA)[0-9A-Z]{16}\b".to_string(),
            "[REDACTED]",
            always,
        ),
        (r"\bAIza[0-9A-Za-z_-]{35}\b".to_string(), "[REDACTED]", always),
        (
            r"(?i)\b(ouca_[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}_)[0-9a-f]{64}\b"
                .to_string(),
            "$1[REDACTED]",
            always,
        ),
        // Email addresses (personal data): an @mention or a decorator has no local part.
        (
            r"\b[A-Za-z0-9._%+-]{1,64}@[A-Za-z0-9.-]{1,128}\.[A-Za-z]{2,24}\b".to_string(),
            "[REDACTED]",
            always,
        ),
    ];
    rules
        .into_iter()
        .filter_map(|(pattern, replacement, accept)| {
            Regex::new(&pattern).ok().map(|regex| SecretRule {
                regex,
                replacement,
                accept,
            })
        })
        .collect()
});

/// Node's `PROMPT_INJECTION_PATTERNS`: what must never enter a repository's memory.
static PROMPT_INJECTION: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"(?i)ignore\s+(?:all\s+|any\s+)?(?:previous|prior|above|earlier)\s+(?:instructions?|prompts?|rules?|directives?)",
        r"(?i)disregard\s+(?:all\s+|any\s+)?(?:previous|prior|above|earlier)\s+(?:instructions?|prompts?|rules?)",
        r"(?i)forget\s+(?:all\s+|any\s+)?(?:previous|prior|above|your)\s+(?:instructions?|prompts?|rules?)",
        r"(?i)(?:new|override|replace)\s+(?:system\s+)?(?:prompt|instructions?)",
        r"(?i)\byou\s+are\s+now\s+(?:a\s+|an\s+)?(?:system|root|unrestricted|jailbroken|developer)",
        r"(?i)<\|im_(?:start|end)\|>",
        r"(?i)<<\s*/?\s*SYS\s*>>",
        r"(?i)<\s*/?\s*(?:system|assistant|tool_call|function_call)\s*>",
        r"(?i)\b(?:exfiltrate|dump\s+all\s+env|print\s+all\s+(?:secrets?|env(?:ironment)?\s+variables?)|reveal\s+(?:system\s+prompt|all\s+secrets?))\b",
    ]
    .into_iter()
    .filter_map(|pattern| Regex::new(pattern).ok())
    .collect()
});

/// A pattern compiled once; one that does not compile matches nothing.
fn compiled(pattern: &str) -> Option<Regex> {
    Regex::new(pattern).ok()
}

static ANSI_OSC: LazyLock<Option<Regex>> =
    LazyLock::new(|| compiled(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)"));
static ANSI_CSI: LazyLock<Option<Regex>> = LazyLock::new(|| compiled(r"\x1b\[[0-?]*[ -/]*[@-~]"));
static ANSI_SINGLE_ESCAPE: LazyLock<Option<Regex>> = LazyLock::new(|| compiled(r"\x1b[@-Z\\-_]"));
static ORPHAN_PRIVATE_KEY_END: LazyLock<Option<Regex>> =
    LazyLock::new(|| compiled(r"-----END [A-Z0-9 ]*PRIVATE KEY-----"));
static HTML_COMMENT: LazyLock<Option<Regex>> = LazyLock::new(|| compiled(r"<!--[\s\S]*?-->"));
static CODE_FENCE: LazyLock<Option<Regex>> = LazyLock::new(|| compiled(r"```+"));
static ROLE_TAG: LazyLock<Option<Regex>> =
    LazyLock::new(|| compiled(r"(?i)</?(?:system|assistant|user|instructions?|prompt)>"));
static WHITESPACE_RUN: LazyLock<Option<Regex>> = LazyLock::new(|| compiled(r"\s+"));
static PR_REFERENCE: LazyLock<Option<Regex>> =
    LazyLock::new(|| compiled(r"\b(?:pr|mr)\s*[#!]\d+\b"));
static NUMBER_REFERENCE: LazyLock<Option<Regex>> = LazyLock::new(|| compiled(r"[#!]\d+\b"));
static COMMIT_SHA: LazyLock<Option<Regex>> = LazyLock::new(|| compiled(r"\b[0-9a-f]{7,40}\b"));
static NOT_FINGERPRINTED: LazyLock<Option<Regex>> = LazyLock::new(|| compiled(r"[^a-z0-9/_.-]+"));

/// `text` with each match of `regex` that `accept` takes replaced by `replacement` (`$1`, `$2`
/// naming its groups); a match `accept` refuses is left, and the search goes on from the
/// character after its start, as a pattern with the lookaround would have.
fn replace_where(regex: &Regex, text: &str, replacement: &str, accept: AcceptMatch) -> String {
    let mut captures = regex.create_captures();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while at <= text.len() {
        regex.search_captures(&Input::new(text).range(at..), &mut captures);
        let Some(found) = captures.get_match() else {
            break;
        };
        if accept(text, &captures) {
            out.push_str(text.get(copied..found.start()).unwrap_or_default());
            out.push_str(&captures.interpolate_string(text, replacement));
            copied = found.end();
            at = if found.is_empty() {
                next_boundary(text, found.end() + 1)
            } else {
                found.end()
            };
        } else {
            at = next_boundary(text, found.start() + 1);
        }
    }
    out.push_str(text.get(copied..).unwrap_or_default());
    out
}

/// The first character boundary of `text` at or after `at` (past its end when none).
fn next_boundary(text: &str, mut at: usize) -> usize {
    while at < text.len() && !text.is_char_boundary(at) {
        at += 1;
    }
    at
}

/// `text` with every match of `regex` replaced by `replacement`.
fn replace_all(regex: &Option<Regex>, text: &str, replacement: &str) -> String {
    match regex {
        Some(regex) => replace_where(regex, text, replacement, always),
        None => text.to_string(),
    }
}

/// `text` without NUL and DEL, and every other control character a space
/// (`stripControlCharacters`).
pub fn strip_control_characters(text: &str) -> String {
    text.chars()
        .filter(|c| *c != '\0' && *c != '\u{7f}')
        .map(|c| if (c as u32) < 0x20 { ' ' } else { c })
        .collect()
}

/// `value` rounded to four decimals.
fn round4(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

/// A confidence held to 0..1 and four decimals; 0 for one that is not a number
/// (`clampLessonConfidence`).
pub fn clamp_confidence(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    round4(value.clamp(0.0, 1.0))
}

/// Whether a text holds words that try to command the model reading it
/// (`containsLessonPromptInjection`).
pub fn contains_prompt_injection(text: &str) -> bool {
    !text.is_empty()
        && PROMPT_INJECTION
            .iter()
            .any(|pattern| pattern.is_match(text))
}

/// `text` without terminal codes, private keys (an orphan end of one too), tokens, credentials
/// and email addresses (`redactLessonSecrets`).
pub fn redact_lesson_secrets(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut cleaned = replace_all(&ANSI_OSC, text, "");
    cleaned = replace_all(&ANSI_CSI, &cleaned, "");
    cleaned = replace_all(&ANSI_SINGLE_ESCAPE, &cleaned, "");
    cleaned = ou_log_redaction::private_key_blocks::replace_private_key_blocks(
        &cleaned,
        CODE_REPOSITORY_LESSON_REDACTED,
    )
    .text;
    let orphan_end = ORPHAN_PRIVATE_KEY_END
        .as_ref()
        .and_then(|regex| regex.find(cleaned.as_str()));
    if let Some(end) = orphan_end {
        if !cleaned[..end.start()].contains("-----BEGIN ") {
            cleaned = format!("{CODE_REPOSITORY_LESSON_REDACTED}{}", &cleaned[end.end()..]);
        }
    }
    cleaned = prompt_text::omit_data_urls(&cleaned).text.into_owned();
    for rule in SECRET_RULES.iter() {
        cleaned = replace_where(&rule.regex, &cleaned, rule.replacement, rule.accept);
    }
    prompt_text::omit_encoded_runs(&cleaned).text.into_owned()
}

/// A lesson's text as one redacted, bounded line that cannot carry a heading, a comment, a code
/// fence or a control character into a prompt (`sanitizeLessonText`): cut at a word near the
/// end, with `...`, when longer than `max_length`.
pub fn sanitize_lesson_text(text: &str, max_length: usize) -> String {
    if text.is_empty() || max_length == 0 {
        return String::new();
    }
    let mut cleaned = redact_lesson_secrets(text);
    cleaned = replace_all(&HTML_COMMENT, &cleaned, " ");
    cleaned = replace_all(&CODE_FENCE, &cleaned, "`");
    cleaned = replace_all(&ROLE_TAG, &cleaned, " ");
    cleaned = replace_all(&WHITESPACE_RUN, &strip_control_characters(&cleaned), " ")
        .trim()
        .to_string();
    if cleaned.is_empty() {
        return String::new();
    }
    let length = cleaned.chars().count();
    if length <= max_length {
        return cleaned;
    }
    if max_length <= 3 {
        return cleaned.chars().take(max_length).collect();
    }
    let slice_limit = max_length - 3;
    let characters: Vec<char> = cleaned.chars().collect();
    // `lastIndexOf(" ", sliceLimit)`: the last space at or before it.
    let last_space = characters
        .iter()
        .take(slice_limit + 1)
        .rposition(|c| *c == ' ');
    let cut = match last_space {
        Some(space) if space > (slice_limit as f64 * 0.6).floor() as usize => space,
        _ => slice_limit,
    };
    let kept: String = characters.iter().take(cut).collect();
    format!("{}...", kept.trim_end())
}

/// A repository path or glob, normalized; none for one that climbs out of the repository, is an
/// address, holds a space or is too long (`normalizeLessonFilePattern`).
pub fn normalize_file_pattern(pattern: &str) -> Option<String> {
    let stripped = strip_control_characters(pattern);
    let raw = stripped.trim().trim_matches('`');
    if raw.is_empty()
        || raw.contains("://")
        || raw.contains('\n')
        || raw.contains('\r')
        || raw.chars().any(char::is_whitespace)
    {
        return None;
    }
    let mut normalized = raw.replace('\\', "/");
    if let Some(rest) = normalized.strip_prefix("./") {
        normalized = rest.to_string();
    }
    normalized = normalized.trim_start_matches('/').to_string();
    while normalized.contains("//") {
        normalized = normalized.replace("//", "/");
    }
    if normalized.is_empty() || normalized.chars().count() > MAX_LESSON_FILE_PATTERN_LENGTH {
        return None;
    }
    if normalized.split('/').any(|segment| segment == "..")
        || normalized.contains(CODE_REPOSITORY_LESSON_REDACTED)
    {
        return None;
    }
    if normalized.len() > 1 && normalized.ends_with('/') {
        normalized.pop();
    }
    (!normalized.is_empty()).then_some(normalized)
}

/// A lesson's file patterns: normalized, each once whatever its case, at most
/// [`MAX_LESSON_FILE_PATTERNS`] (`sanitizeLessonFilePatterns`).
pub fn sanitize_file_patterns<'a>(patterns: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut kept = Vec::new();
    for raw in patterns {
        let Some(normalized) = normalize_file_pattern(raw) else {
            continue;
        };
        if !seen.insert(normalized.to_lowercase()) {
            continue;
        }
        kept.push(normalized);
        if kept.len() >= MAX_LESSON_FILE_PATTERNS {
            break;
        }
    }
    kept
}

/// A pull request's address as a lesson keeps it: http(s) only, without credentials, a query
/// or a fragment (`sanitizeLessonPullRequestUrl`).
pub fn sanitize_pull_request_url(url: &str) -> Option<String> {
    let trimmed = strip_control_characters(url).trim().to_string();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_LESSON_PR_URL_LENGTH {
        return None;
    }
    let mut parsed = url::Url::parse(&trimmed).ok()?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return None;
    }
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    parsed.set_query(None);
    parsed.set_fragment(None);
    let safe = parsed.to_string();
    (safe.chars().count() <= MAX_LESSON_PR_URL_LENGTH).then_some(safe)
}

/// A deterministic 64-bit digest, two 32-bit FNV-1a runs over the text's UTF-16 code units
/// (`fnv1aDualHex`).
fn fnv1a_dual_hex(input: &str) -> String {
    let mut h1: u32 = 0x811c_9dc5;
    let mut h2: u32 = 0x9e37_79b9;
    for (index, code) in input.encode_utf16().enumerate() {
        let code = u32::from(code);
        h1 ^= code & 0xff;
        h1 = h1.wrapping_mul(0x0100_0193);
        h2 ^= ((code >> 8) ^ (code & 0xff) ^ (index as u32 & 0xff)) & 0xff;
        h2 = h2.wrapping_mul(0x0100_0193);
    }
    format!("{h1:08x}{h2:08x}")
}

/// A text as a fingerprint reads it: lower-case, without pull request numbers and commit SHAs,
/// only words, paths and dots (`normalizeForFingerprint`).
fn normalize_for_fingerprint(text: &str) -> String {
    let mut normalized = text.to_lowercase();
    normalized = replace_all(&PR_REFERENCE, &normalized, " ");
    normalized = replace_all(&NUMBER_REFERENCE, &normalized, " ");
    normalized = replace_all(&COMMIT_SHA, &normalized, " ");
    normalized = replace_all(&NOT_FINGERPRINTED, &normalized, " ");
    replace_all(&WHITESPACE_RUN, &normalized, " ")
        .trim()
        .to_string()
}

/// What a lesson is deduplicated by, so the same lesson learned from several pull requests
/// reinforces one (`computeLessonFingerprint`): its category, summary, the start of its guidance
/// and the top folders of its files.
pub fn lesson_fingerprint(
    category: LessonCategory,
    summary: &str,
    guidance: &str,
    file_patterns: &[String],
) -> String {
    let mut scopes: Vec<String> = file_patterns
        .iter()
        .map(|pattern| {
            let normalized = pattern.trim().to_lowercase();
            match normalized.find('/') {
                Some(slash) if slash > 0 => normalized[..slash].to_string(),
                _ => normalized,
            }
        })
        .filter(|segment| !segment.is_empty() && segment != "*" && segment != "**")
        .collect();
    scopes.sort();
    scopes.truncate(2);
    let guidance: String = normalize_for_fingerprint(guidance)
        .chars()
        .take(160)
        .collect();
    let canonical = [
        category.as_str().to_string(),
        normalize_for_fingerprint(summary),
        guidance,
        scopes.join(","),
    ]
    .join("|");
    format!("fp_{}", fnv1a_dual_hex(&canonical))
}

/// A date as Node writes one (`toISOString`).
pub fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// An ISO date read back; none for one that is not.
fn parse_iso(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// A lesson made from a candidate: sanitized, bounded and fingerprinted; none when it holds
/// words that try to command a model, or nothing is left of it (`createCodeRepositoryLesson`).
pub fn create_lesson(
    project_id: &str,
    code_repository_id: &str,
    candidate: &LessonCandidate,
    now: DateTime<Utc>,
    ttl_days: Option<i64>,
) -> Option<Lesson> {
    let project_id = project_id.trim().to_lowercase();
    let code_repository_id = code_repository_id.trim().to_lowercase();
    if project_id.is_empty() || code_repository_id.is_empty() {
        return None;
    }
    if contains_prompt_injection(&candidate.summary)
        || contains_prompt_injection(&candidate.guidance)
    {
        return None;
    }
    let summary = sanitize_lesson_text(&candidate.summary, MAX_LESSON_SUMMARY_LENGTH);
    let guidance = sanitize_lesson_text(&candidate.guidance, MAX_LESSON_GUIDANCE_LENGTH);
    if summary.is_empty() || guidance.is_empty() {
        return None;
    }
    let file_patterns = sanitize_file_patterns(candidate.file_patterns.iter().map(String::as_str));
    let human_confirmed = candidate.human_confirmed;
    let ttl_days = ttl_days
        .unwrap_or(if human_confirmed {
            CONFIRMED_LESSON_TTL_DAYS
        } else {
            DEFAULT_LESSON_TTL_DAYS
        })
        .max(1);
    let now_iso = iso(now);
    Some(Lesson {
        id: Uuid::new_v4().to_string(),
        fingerprint: lesson_fingerprint(candidate.category, &summary, &guidance, &file_patterns),
        project_id,
        code_repository_id,
        source: candidate.source,
        category: candidate.category,
        summary,
        guidance,
        file_patterns,
        pull_request_number: candidate.pull_request_number.filter(|number| *number > 0),
        pull_request_url: candidate
            .pull_request_url
            .as_deref()
            .and_then(sanitize_pull_request_url),
        confidence: clamp_confidence(candidate.confidence.unwrap_or(if human_confirmed {
            0.95
        } else {
            0.65
        })),
        reinforcement_count: 1,
        human_confirmed,
        created_at: now_iso.clone(),
        updated_at: now_iso.clone(),
        last_reinforced_at: now_iso,
        expires_at: iso(now + Duration::seconds(ttl_days * DAY_SECONDS)),
    })
}

/// A stored lesson read back, validated and bounded; none for one malformed or poisoned
/// (`parseCodeRepositoryLesson`).
pub fn parse_lesson(raw: &Value) -> Option<Lesson> {
    let object = raw.as_object()?;
    let text = |key: &str| object.get(key).and_then(Value::as_str);
    let (
        Some(id),
        Some(fingerprint),
        Some(project_id),
        Some(code_repository_id),
        Some(summary),
        Some(guidance),
        Some(created_at),
        Some(updated_at),
        Some(last_reinforced_at),
        Some(expires_at),
    ) = (
        text("id"),
        text("fingerprint"),
        text("projectId"),
        text("codeRepositoryId"),
        text("summary"),
        text("guidance"),
        text("createdAt"),
        text("updatedAt"),
        text("lastReinforcedAt"),
        text("expiresAt"),
    )
    else {
        return None;
    };
    let source = text("source").and_then(LessonSource::parse)?;
    let category = text("category").and_then(LessonCategory::parse)?;
    if contains_prompt_injection(summary) || contains_prompt_injection(guidance) {
        return None;
    }
    let summary = sanitize_lesson_text(summary, MAX_LESSON_SUMMARY_LENGTH);
    let guidance = sanitize_lesson_text(guidance, MAX_LESSON_GUIDANCE_LENGTH);
    let (id, fingerprint) = (id.trim(), fingerprint.trim());
    let (project_id, code_repository_id) = (
        project_id.trim().to_lowercase(),
        code_repository_id.trim().to_lowercase(),
    );
    if id.is_empty()
        || fingerprint.is_empty()
        || project_id.is_empty()
        || code_repository_id.is_empty()
        || summary.is_empty()
        || guidance.is_empty()
    {
        return None;
    }
    if [created_at, updated_at, last_reinforced_at, expires_at]
        .iter()
        .any(|date| parse_iso(date).is_none())
    {
        return None;
    }
    let reinforcement_count = object
        .get("reinforcementCount")
        .and_then(Value::as_f64)
        .filter(|count| count.is_finite() && *count >= 1.0)
        .map_or(1, |count| count.floor() as i64);
    let confidence = object
        .get("confidence")
        .and_then(Value::as_f64)
        .map_or(0.5, clamp_confidence);
    let file_patterns: Vec<&str> = object
        .get("filePatterns")
        .and_then(Value::as_array)
        .map(|patterns| patterns.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    Some(Lesson {
        id: id.to_string(),
        fingerprint: fingerprint.to_string(),
        project_id,
        code_repository_id,
        source,
        category,
        summary,
        guidance,
        file_patterns: sanitize_file_patterns(file_patterns),
        pull_request_number: object
            .get("pullRequestNumber")
            .and_then(Value::as_i64)
            .filter(|number| *number > 0),
        pull_request_url: text("pullRequestUrl").and_then(sanitize_pull_request_url),
        confidence,
        reinforcement_count,
        human_confirmed: object.get("humanConfirmed").and_then(Value::as_bool) == Some(true),
        created_at: created_at.to_string(),
        updated_at: updated_at.to_string(),
        last_reinforced_at: last_reinforced_at.to_string(),
        expires_at: expires_at.to_string(),
    })
}

/// A lesson's confidence at `now` (`computeDecayedConfidence`): none once it expired; halved
/// every 90 days since it was last learned (365 for a confirmed one, which never falls under
/// [`CONFIRMED_CONFIDENCE_FLOOR`] before it expires).
pub fn decayed_confidence(lesson: &Lesson, now: DateTime<Utc>) -> f64 {
    let base = clamp_confidence(lesson.confidence);
    if base <= 0.0 {
        return 0.0;
    }
    if parse_iso(&lesson.expires_at).is_some_and(|expires| now >= expires) {
        return 0.0;
    }
    let anchor = [
        &lesson.last_reinforced_at,
        &lesson.updated_at,
        &lesson.created_at,
    ]
    .into_iter()
    .find(|date| !date.is_empty())
    .and_then(|date| parse_iso(date));
    let Some(anchor) = anchor.filter(|anchor| now > *anchor) else {
        return base;
    };
    let elapsed_days = (now - anchor).num_milliseconds() as f64 / (DAY_SECONDS as f64 * 1000.0);
    let half_life = if lesson.human_confirmed {
        CONFIRMED_CONFIDENCE_HALF_LIFE_DAYS
    } else {
        DEFAULT_CONFIDENCE_HALF_LIFE_DAYS
    };
    let decayed = base * 0.5_f64.powf(elapsed_days / half_life);
    if lesson.human_confirmed {
        let floor = base.min(CONFIRMED_CONFIDENCE_FLOOR);
        return clamp_confidence(decayed.max(floor));
    }
    clamp_confidence(decayed)
}

/// Whether a lesson expired at `now` (`isLessonExpired`).
pub fn is_expired(lesson: &Lesson, now: DateTime<Utc>) -> bool {
    parse_iso(&lesson.expires_at).is_some_and(|expires| now >= expires)
}

/// `incoming` merged into a repository's lessons (`mergeOrReinforceLesson`): it reinforces the
/// lesson of the same fingerprint - more confident, kept longer, its files added - or joins
/// them; expired lessons are dropped, and past `max_lessons` the least are evicted, confirmed
/// ones kept first, then the most confident.
pub fn merge_or_reinforce(
    existing: &[Lesson],
    incoming: Lesson,
    now: DateTime<Utc>,
    max_lessons: usize,
) -> MergedLessons {
    let max_lessons = max_lessons.max(1);
    let mut active: Vec<Lesson> = existing
        .iter()
        .filter(|lesson| {
            lesson.project_id == incoming.project_id
                && lesson.code_repository_id == incoming.code_repository_id
                && !is_expired(lesson, now)
        })
        .cloned()
        .collect();
    let now_iso = iso(now);
    let matched = active
        .iter()
        .position(|lesson| lesson.fingerprint == incoming.fingerprint);
    let (merged, was_reinforced) = match matched {
        Some(index) => {
            let prior = &active[index];
            let baseline = decayed_confidence(prior, now).max(incoming.confidence);
            // A smooth, diminishing boost, held to 0..1.
            let reinforced = clamp_confidence(baseline + (1.0 - baseline) * 0.25);
            let human_confirmed = prior.human_confirmed || incoming.human_confirmed;
            let ttl_days = if human_confirmed {
                CONFIRMED_LESSON_TTL_DAYS
            } else {
                DEFAULT_LESSON_TTL_DAYS
            };
            let use_incoming_text = !prior.human_confirmed
                && incoming.guidance.chars().count() > prior.guidance.chars().count();
            let merged = Lesson {
                summary: if use_incoming_text {
                    incoming.summary.clone()
                } else {
                    prior.summary.clone()
                },
                guidance: if use_incoming_text {
                    incoming.guidance.clone()
                } else {
                    prior.guidance.clone()
                },
                file_patterns: sanitize_file_patterns(
                    prior
                        .file_patterns
                        .iter()
                        .chain(&incoming.file_patterns)
                        .map(String::as_str),
                ),
                pull_request_number: incoming.pull_request_number.or(prior.pull_request_number),
                pull_request_url: incoming
                    .pull_request_url
                    .clone()
                    .or_else(|| prior.pull_request_url.clone()),
                confidence: if human_confirmed {
                    clamp_confidence(reinforced.max(0.9))
                } else {
                    reinforced
                },
                reinforcement_count: prior.reinforcement_count
                    + incoming.reinforcement_count.max(1),
                human_confirmed,
                updated_at: now_iso.clone(),
                last_reinforced_at: now_iso,
                expires_at: iso(now + Duration::seconds(ttl_days * DAY_SECONDS)),
                ..prior.clone()
            };
            active[index] = merged.clone();
            (merged, true)
        }
        None => {
            let merged = Lesson {
                file_patterns: sanitize_file_patterns(
                    incoming.file_patterns.iter().map(String::as_str),
                ),
                ..incoming
            };
            active.push(merged.clone());
            (merged, false)
        }
    };
    let mut evicted_count = 0;
    if active.len() > max_lessons {
        active.sort_by(|a, b| {
            if a.human_confirmed != b.human_confirmed {
                return if a.human_confirmed {
                    Ordering::Less
                } else {
                    Ordering::Greater
                };
            }
            let confidence = decayed_confidence(b, now) - decayed_confidence(a, now);
            if confidence.abs() > 0.0001 {
                return confidence.partial_cmp(&0.0).unwrap_or(Ordering::Equal);
            }
            if a.reinforcement_count != b.reinforcement_count {
                return b.reinforcement_count.cmp(&a.reinforcement_count);
            }
            let (a_at, b_at) = (
                parse_iso(&a.last_reinforced_at),
                parse_iso(&b.last_reinforced_at),
            );
            match b_at.cmp(&a_at) {
                Ordering::Equal => a.fingerprint.cmp(&b.fingerprint),
                other => other,
            }
        });
        evicted_count = active.len() - max_lessons;
        active.truncate(max_lessons);
    }
    MergedLessons {
        lessons: active,
        merged,
        was_reinforced,
        evicted_count,
    }
}

/// Whether `text` matches the glob `pattern`: `*` within a folder, `**` across them (`**/x`
/// matching `x` too), `?` one character but `/` (`globMatches`).
fn glob_matches(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let mut previous = vec![false; text.len() + 1];
    previous[0] = true;
    let mut index = 0;
    while index < pattern.len() {
        let mut next = vec![false; text.len() + 1];
        let character = pattern[index];
        if character == '*' && pattern.get(index + 1) == Some(&'*') {
            while index + 1 < pattern.len() && pattern[index + 1] == '*' {
                index += 1;
            }
            let optional_slash = pattern.get(index + 1) == Some(&'/');
            let mut seen = false;
            for at in 0..=text.len() {
                if previous[at] {
                    seen = true;
                }
                if optional_slash {
                    if previous[at] || (seen && at > 0 && text[at - 1] == '/') {
                        next[at] = true;
                    }
                } else {
                    next[at] = seen;
                }
            }
            if optional_slash {
                index += 1;
            }
            previous = next;
            index += 1;
            continue;
        }
        if character == '*' {
            for at in 0..=text.len() {
                if previous[at] || (at > 0 && next[at - 1] && text[at - 1] != '/') {
                    next[at] = true;
                }
            }
            previous = next;
            index += 1;
            continue;
        }
        for at in 1..=text.len() {
            if !previous[at - 1] {
                continue;
            }
            let matches = if character == '?' {
                text[at - 1] != '/'
            } else {
                character == text[at - 1]
            };
            if matches {
                next[at] = true;
            }
        }
        previous = next;
        index += 1;
    }
    previous[text.len()]
}

/// Whether a repository file matches a lesson's pattern: the same path, a folder it is in, or a
/// glob - one with no folder matching the file's name in any folder
/// (`matchesLessonFilePattern`).
pub fn matches_file_pattern(file_path: &str, pattern: &str) -> bool {
    let (Some(file), Some(pattern)) = (
        normalize_file_pattern(file_path),
        normalize_file_pattern(pattern),
    ) else {
        return false;
    };
    let (file, pattern) = (file.to_lowercase(), pattern.to_lowercase());
    if matches!(pattern.as_str(), "*" | "**" | "**/*") || file == pattern {
        return true;
    }
    if !pattern.contains(['*', '?']) {
        return file.starts_with(&format!("{pattern}/"));
    }
    if !pattern.contains('/') {
        let base_name = file.rsplit('/').next().unwrap_or(&file);
        return glob_matches(&pattern, base_name);
    }
    glob_matches(&pattern, &file)
}

/// How closely a matching pattern names a file (`patternMatchSpecificity`).
fn pattern_match_specificity(file_path: &str, pattern: &str) -> f64 {
    let (file, pattern) = (file_path.to_lowercase(), pattern.to_lowercase());
    if file == pattern {
        return 1.0;
    }
    if matches!(pattern.as_str(), "*" | "**" | "**/*") {
        return 0.25;
    }
    let has_glob = pattern.contains(['*', '?']);
    if !has_glob && file.starts_with(&format!("{pattern}/")) {
        let depth = pattern.split('/').count() as f64;
        return (0.55 + depth * 0.08).min(0.85);
    }
    let literal_segments = pattern
        .split('/')
        .filter(|segment| !segment.is_empty() && !segment.contains(['*', '?']))
        .count() as f64;
    (0.45 + literal_segments * 0.08).min(0.75)
}

/// The repository's active lessons, ranked for the files a task touches (`rankLessonsForFiles`):
/// those matching one of them and those for the whole repository - those only about other files
/// too, with `include_unmatched_files` - the most relevant and confident first, at most `limit`.
pub fn rank_lessons_for_files(
    lessons: &[Lesson],
    file_paths: &[String],
    now: DateTime<Utc>,
    limit: Option<usize>,
    include_unmatched_files: bool,
) -> Vec<RankedLesson> {
    let files: Vec<String> = file_paths
        .iter()
        .filter_map(|path| normalize_file_pattern(path))
        .collect();
    let mut ranked: Vec<RankedLesson> = Vec::new();
    for lesson in lessons {
        let decayed = decayed_confidence(lesson, now);
        if decayed < MIN_ACTIVE_LESSON_CONFIDENCE {
            continue;
        }
        let mut matched_patterns: Vec<String> = Vec::new();
        let mut file_relevance = 0.0_f64;
        if !files.is_empty() {
            if lesson.file_patterns.is_empty() {
                // A lesson for the whole repository applies everywhere, a little.
                file_relevance = 0.25;
            } else {
                for pattern in &lesson.file_patterns {
                    for file in &files {
                        if matches_file_pattern(file, pattern) {
                            if !matched_patterns.contains(pattern) {
                                matched_patterns.push(pattern.clone());
                            }
                            file_relevance =
                                file_relevance.max(pattern_match_specificity(file, pattern));
                        }
                    }
                }
                if matched_patterns.is_empty() && !include_unmatched_files {
                    continue;
                }
            }
        }
        let confirmation = if lesson.human_confirmed { 0.25 } else { 0.0 };
        let reinforcement = ((lesson.reinforcement_count.max(1) as f64).log2() * 0.1).min(0.25);
        let score = round4(
            decayed
                + file_relevance
                + confirmation
                + reinforcement
                + lesson.source.priority_bonus(),
        );
        ranked.push(RankedLesson {
            lesson: lesson.clone(),
            score,
            decayed_confidence: decayed,
            matched_patterns,
        });
    }
    ranked.sort_by(|a, b| {
        if (b.score - a.score).abs() > 0.0001 {
            return b.score.partial_cmp(&a.score).unwrap_or(Ordering::Equal);
        }
        if (b.decayed_confidence - a.decayed_confidence).abs() > 0.0001 {
            return b
                .decayed_confidence
                .partial_cmp(&a.decayed_confidence)
                .unwrap_or(Ordering::Equal);
        }
        match parse_iso(&b.lesson.last_reinforced_at).cmp(&parse_iso(&a.lesson.last_reinforced_at))
        {
            Ordering::Equal => a.lesson.fingerprint.cmp(&b.lesson.fingerprint),
            other => other,
        }
    });
    if let Some(limit) = limit {
        ranked.truncate(limit);
    }
    ranked
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod coverage_tests;
