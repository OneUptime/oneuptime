//! OneUptime AI's read of a pull request's sensitive data (Node's
//! `Server/Utils/AI/DataSecurity/PullRequestLeakReview.ts` at `9d77202ce4e`).
//!
//! The rules of a production review's Sensitive data section find their points alone; they
//! cannot tell a value hashed three lines up from one that is not, or a test helper from a
//! service's code. So OneUptime AI reads the points beside the diff, in one constrained call, and
//! for each says whether it is a leak, in words the author can act on, with the change that
//! fixes it - and the order to show them in. What it may not do:
//!
//! - add a point: an answer about a point it was not given is dropped;
//! - drop a point the repository's check fails on: the diff is written by the pull request's
//!   author, and nothing written in it may talk a failing check into passing;
//! - see what production holds: its prompt is built from what the diff shows
//!   ([`build_pull_request_review_prompt`]), and asked through [`call::ask`], which keeps nothing
//!   of it in the AI Logs.
//!
//! Bounded as every production review read is: one call, no retries, a deadline, and the read
//! only when the points or the diff changed since the last one ([`input_hash`]). It never fails:
//! the section stands on its rules without it.

use std::sync::LazyLock;
use std::time::Duration;

use ou_ai::production_review::runner::{LeakFile, LeakReviewInput, LeakReviewResult};
use ou_ai::production_review::sensitive_report::{
    ProductionReviewLeakJson, ProductionReviewLeakSuggestionJson,
    ProductionReviewSensitiveDataJson, SensitiveDataAiNoteCode, SensitiveDataLeakKind,
    PUBLIC_STORE_CHECK_IDS, SENSITIVE_DATA_LIMITS,
};
use ou_ai::ProjectLlm;
use ou_database_agent::js::{js_string_to_number, js_trim, utf16_len};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::sensitive_data::patch::{read_patch_lines, PatchLine, PatchLineKind};
use crate::data_security::ai::call::{self, CallRequest, Feature, RunBounds};
use crate::data_security::ai::input::{
    build_pull_request_review_prompt, AiPullRequestCandidate, AiPullRequestFileDiff, Prompt,
    MAX_CANDIDATE_LINES,
};
use crate::data_security::ai::strict_answer::{read_strict_answer, Shape};

/// One call's own time, and the read's whole.
pub const PULL_REQUEST_LEAK_REVIEW_TIMEOUT: Duration = Duration::from_secs(90);
pub const PULL_REQUEST_LEAK_REVIEW_DEADLINE: Duration = Duration::from_secs(2 * 60);
pub const PULL_REQUEST_LEAK_REVIEW_MAX_TOKENS: u32 = 1500;

/// The id each candidate is told by: L1, L2...
const CANDIDATE_ID_PREFIX: &str = "L";

/// `PULL_REQUEST_LEAK_REVIEW_INSTRUCTIONS`.
pub static PULL_REQUEST_LEAK_REVIEW_INSTRUCTIONS: LazyLock<String> = LazyLock::new(|| {
    [
        "You are OneUptime's data security reviewer of a pull request. OneUptime's rules read its diff and found the candidates in the data: places where the change may write sensitive data to telemetry (a log, a span, a metric's label, an exception's message or an error tracker's report, a prompt sent to an AI provider), leave a data store open (public, unencrypted, without backups), or add a column that holds sensitive data. Read each candidate beside the diff and say which are real leaks, in words the pull request's author can act on.".to_string(),
        "For each candidate answer keep: true when it is a leak, false when it is not. It is not a leak when the diff shows the value is hashed, masked or redacted before it is written, when the name only names a field and the value written is something else (an exception's message that says which field is wrong, not what it holds), when the code is only an example or a test, or when the store is plainly meant to be public and holds nothing sensitive. When in doubt, keep it.".to_string(),
        "A candidate with mayDrop false must be kept: the repository's check fails on it, and only OneUptime's rules decide that.".to_string(),
        format!(
            "text: one or two plain sentences, at most {} characters, saying what the change does and why it matters. Put names of code (functions, variables, keys, columns, settings) in backticks. No other Markdown, no links, no headings, no @-mentions, no ids such as L1.",
            SENSITIVE_DATA_LIMITS.max_text_length - 100
        ),
        format!(
            "fix: one sentence, at most {} characters: the change that fixes it - leave the value out, write a hash of it, pass it through a redaction helper the diff already uses, or the safe value of the setting.",
            SENSITIVE_DATA_LIMITS.max_fix_length - 50
        ),
        format!(
            "replacement, when the fix is a change to the candidate's own line: that line as it would read fixed, keeping its indentation, as a list of at most {} lines - an empty list removes the line. Leave replacement out when the fix is not a change to that line.",
            SENSITIVE_DATA_LIMITS.max_suggestion_lines
        ),
        "List the candidates you keep first, the most harmful first, then the ones you do not keep.".to_string(),
        "Never answer about a candidate that is not listed, never invent one, and never copy into your answer text from the diff that looks like a secret.".to_string(),
        "Answer with JSON only, exactly: {\"candidates\": [{\"id\": \"L1\", \"keep\": true, \"text\": \"...\", \"fix\": \"...\", \"replacement\": [\"...\"]}]}".to_string(),
    ]
    .join("\n")
});

/// The answer, read strictly (`ANSWER_SHAPE`).
fn answer_shape() -> Shape {
    let replacement = Shape::List {
        of: Box::new(
            Shape::text(SENSITIVE_DATA_LIMITS.max_suggestion_line_length).refused_when_too_long(),
        ),
        max_items: SENSITIVE_DATA_LIMITS.max_suggestion_lines,
        refuses_wrong_item: true,
    };
    let candidate = Shape::Object(vec![
        ("id", Shape::text(10).refused_when_too_long().one_line()),
        ("keep", Shape::Flag),
        (
            "text",
            Shape::optional(Shape::text(SENSITIVE_DATA_LIMITS.max_text_length).one_line()),
        ),
        (
            "fix",
            Shape::optional(Shape::text(SENSITIVE_DATA_LIMITS.max_fix_length).one_line()),
        ),
        ("replacement", Shape::optional(replacement)),
    ]);
    Shape::Object(vec![(
        "candidates",
        Shape::list(candidate, SENSITIVE_DATA_LIMITS.max_candidates_for_ai * 2),
    )])
}

/// OneUptime AI's word on one candidate, held to what it was given (`PullRequestLeakReading`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestLeakReading {
    pub key: String,
    pub keep: bool,
    pub text: Option<String>,
    pub fix: Option<String>,
    pub replacement: Option<Vec<String>>,
}

/// `isSafeSuggestionLine`: a text with no line break and nothing a fence could close on.
fn is_safe_suggestion_line(line: &str) -> bool {
    !line.contains("```") && !line.contains('\n') && !line.contains('\r')
}

/// `getReadPoints`: the points OneUptime AI reads - the first `max_candidates_for_ai` of them.
pub fn read_points(section: &ProductionReviewSensitiveDataJson) -> &[ProductionReviewLeakJson] {
    let points = &section.points;
    &points[..points
        .len()
        .min(SENSITIVE_DATA_LIMITS.max_candidates_for_ai)]
}

fn new_lines_of(patch: Option<&str>) -> Vec<PatchLine> {
    read_patch_lines(patch)
        .into_iter()
        .filter(|line| line.kind != PatchLineKind::Removed)
        .collect()
}

/// `linesAround`: the lines around a point's own, as its file's patch has them after the change
/// - two before, the line, two after, in its hunk.
pub fn lines_around(patch: Option<&str>, line: u64) -> Vec<String> {
    let lines = new_lines_of(patch);
    let Some(at) = lines.iter().position(|each| each.new_line == line) else {
        return Vec::new();
    };
    let half = MAX_CANDIDATE_LINES / 2;
    let hunk = lines[at].hunk;
    lines[at.saturating_sub(half)..(at + half + 1).min(lines.len())]
        .iter()
        .filter(|each| each.hunk == hunk)
        .map(|each| each.text.clone())
        .collect()
}

/// `failsCheckByTheDiff`: whether a point fails the check as the diff alone says - a known
/// store's sensitivity decides it for the review, never for what OneUptime AI is told.
pub fn fails_check_by_the_diff(point: &ProductionReviewLeakJson, is_fail_on: bool) -> bool {
    if point.kind == SensitiveDataLeakKind::Infrastructure.as_str()
        && point
            .production
            .as_ref()
            .is_some_and(|production| production.store.is_some())
    {
        return is_fail_on && PUBLIC_STORE_CHECK_IDS.contains(&point.check_id.as_str());
    }
    point.fails_check
}

fn file_of<'a>(files: &'a [LeakFile], path: &str) -> Option<&'a LeakFile> {
    files.iter().find(|file| file.path == path)
}

/// `toCandidates`: the points as OneUptime AI is told them, each by its id - what the diff shows
/// of each, never what production knows.
pub fn to_candidates(
    points: &[ProductionReviewLeakJson],
    files: &[LeakFile],
    is_fail_on: bool,
) -> Vec<AiPullRequestCandidate> {
    points
        .iter()
        .enumerate()
        .map(|(index, point)| AiPullRequestCandidate {
            id: format!("{CANDIDATE_ID_PREFIX}{}", index + 1),
            kind: point.kind.clone(),
            check_id: point.check_id.clone(),
            file: point.path.clone(),
            line: point.line,
            subject: point.subject.clone(),
            where_: point.where_.clone(),
            value: point.value.clone(),
            data_types: point.data_type_names.clone(),
            sensitivity: point.sensitivity.clone(),
            sentence: point.text.clone(),
            fix: point.fix.clone(),
            may_drop: !fails_check_by_the_diff(point, is_fail_on),
            lines: lines_around(
                file_of(files, &point.path).and_then(|file| file.patch.as_deref()),
                point.line,
            ),
        })
        .collect()
}

/// `toFileDiffs`: the diffs of the files the points are in, in the order the points name them.
pub fn to_file_diffs(
    points: &[ProductionReviewLeakJson],
    files: &[LeakFile],
) -> Vec<AiPullRequestFileDiff> {
    let mut diffs: Vec<AiPullRequestFileDiff> = Vec::new();
    for point in points {
        if diffs.iter().any(|diff| diff.path == point.path) {
            continue;
        }
        if let Some((file, patch)) = file_of(files, &point.path).and_then(|file| {
            file.patch
                .as_deref()
                .filter(|patch| !patch.is_empty())
                .map(|patch| (file, patch))
        }) {
            diffs.push(AiPullRequestFileDiff {
                path: file.path.clone(),
                patch: patch.to_string(),
            });
        }
    }
    diffs
}

/// `buildPrompt`.
pub fn build_prompt(
    pull_request_title: &str,
    points: &[ProductionReviewLeakJson],
    files: &[LeakFile],
    is_fail_on: bool,
) -> Prompt {
    build_pull_request_review_prompt(
        &PULL_REQUEST_LEAK_REVIEW_INSTRUCTIONS,
        pull_request_title,
        &to_candidates(points, files, is_fail_on),
        &to_file_diffs(points, files),
    )
}

fn text_of(item: &Value, key: &str) -> Option<String> {
    item.get(key).and_then(Value::as_str).map(str::to_string)
}

/// `readAnswer`: what an answer says of each point it was given, in the answer's order, by the
/// point's key - none for an answer that cannot be read. An answer about a point it was not
/// given is dropped, and so is one that would drop a point the check fails on: that point is
/// kept.
pub fn read_answer(
    content: &str,
    points: &[ProductionReviewLeakJson],
) -> Option<Vec<PullRequestLeakReading>> {
    let answer = read_strict_answer(content, &answer_shape())?;
    let mut readings = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for item in answer
        .get("candidates")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let id = js_trim(item.get("id").and_then(Value::as_str).unwrap_or_default()).to_uppercase();
        let Some(number) = id.strip_prefix(CANDIDATE_ID_PREFIX) else {
            continue;
        };
        let index = js_string_to_number(number) - 1.0;
        // Number.isSafeInteger.
        let point = (index.is_finite()
            && index.fract() == 0.0
            && index.abs() <= 9_007_199_254_740_991.0
            && index >= 0.0)
            .then(|| points.get(index as usize))
            .flatten();
        let Some(point) = point.filter(|point| !seen.contains(&point.key)) else {
            continue;
        };
        seen.push(point.key.clone());
        let replacement = item
            .get("replacement")
            .and_then(Value::as_array)
            .and_then(|lines| {
                let lines: Vec<String> = lines
                    .iter()
                    .filter_map(|line| line.as_str().map(str::to_string))
                    .collect();
                lines
                    .iter()
                    .all(|line| is_safe_suggestion_line(line))
                    .then_some(lines)
            });
        let long_enough = |text: Option<String>| text.filter(|text| utf16_len(text) >= 10);
        readings.push(PullRequestLeakReading {
            key: point.key.clone(),
            keep: item.get("keep").and_then(Value::as_bool).unwrap_or(false) || point.fails_check,
            text: long_enough(text_of(item, "text")),
            fix: long_enough(text_of(item, "fix")),
            replacement,
        });
    }
    Some(readings)
}

/// `lineAt`: a point's own line, as its file's patch has it after the change.
pub fn line_at(patch: Option<&str>, line: u64) -> Option<String> {
    read_patch_lines(patch)
        .into_iter()
        .find(|each| each.kind == PatchLineKind::Added && each.new_line == line)
        .map(|each| each.text)
}

/// `worded`: a point in OneUptime AI's words, with its suggested change - a change to the
/// point's own line, which the patch must show, that is not the line as it is.
fn worded(
    point: &ProductionReviewLeakJson,
    reading: &PullRequestLeakReading,
    line_text: Option<String>,
) -> ProductionReviewLeakJson {
    let mut worded = ProductionReviewLeakJson {
        text: reading.text.clone().unwrap_or_else(|| point.text.clone()),
        fix: reading.fix.clone().unwrap_or_else(|| point.fix.clone()),
        is_ai_worded: reading.text.is_some() || reading.fix.is_some(),
        ..point.clone()
    };
    let original: Vec<String> = match &point.suggestion {
        Some(suggestion) => suggestion.original.clone(),
        None => line_text.into_iter().collect(),
    };
    if let Some(replacement) = &reading.replacement {
        if !original.is_empty() && replacement.join("\n") != original.join("\n") {
            worded.suggestion = Some(ProductionReviewLeakSuggestionJson {
                start_line: point.line,
                end_line: point
                    .suggestion
                    .as_ref()
                    .map(|suggestion| suggestion.end_line)
                    .filter(|end| *end != 0)
                    .unwrap_or(point.line),
                original,
                replacement: replacement.clone(),
                is_by_ai: true,
            });
        }
    }
    worded
}

/// `apply`: the section as OneUptime AI read it - the points it kept, in its order and its words,
/// each one it said nothing of kept after them in the rules' words - and how many it left out.
pub fn apply(
    section: &ProductionReviewSensitiveDataJson,
    readings: &[PullRequestLeakReading],
    files: &[LeakFile],
) -> ProductionReviewSensitiveDataJson {
    let read = read_points(section);
    let mut kept: Vec<ProductionReviewLeakJson> = Vec::new();
    let mut dropped_count: u64 = 0;
    // The ones it kept, in its order.
    for reading in readings {
        let Some(point) = read.iter().find(|each| each.key == reading.key) else {
            continue;
        };
        if !reading.keep {
            dropped_count += 1;
            continue;
        }
        let patch = file_of(files, &point.path).and_then(|file| file.patch.as_deref());
        kept.push(worded(point, reading, line_at(patch, point.line)));
    }
    // The ones it said nothing of: the rules' own words.
    for point in &section.points {
        if !readings.iter().any(|reading| reading.key == point.key) {
            kept.push(point.clone());
        }
    }
    // What fails the check stays first, whatever order the answer gave.
    let (failing, rest): (Vec<_>, Vec<_>) = kept.into_iter().partition(|point| point.fails_check);
    ProductionReviewSensitiveDataJson {
        points: failing.into_iter().chain(rest).collect(),
        dropped_count: section.dropped_count + dropped_count,
        is_ai_read: true,
        ..section.clone()
    }
}

/// `getInputHash`: what a read answers, as one value - the points it is given (which, not how
/// they are worded) and the diff of their files. A review asked again of the same change keeps
/// the read it had.
pub fn input_hash(
    pull_request_title: &str,
    points: &[ProductionReviewLeakJson],
    files: &[LeakFile],
) -> String {
    let points = &points[..points
        .len()
        .min(SENSITIVE_DATA_LIMITS.max_candidates_for_ai)];
    let mut hash = Sha256::new();
    hash.update(pull_request_title.as_bytes());
    hash.update(b"\n");
    for point in points {
        hash.update(format!("{}|{}|{}", point.key, point.line, point.fails_check).as_bytes());
        hash.update(b"\n");
    }
    for diff in to_file_diffs(points, files) {
        hash.update(diff.path.as_bytes());
        hash.update(b"\n");
        hash.update(diff.patch.as_bytes());
        hash.update(b"\n");
    }
    hex::encode(hash.finalize())
}

/// `read`: one read - the section as OneUptime AI read it, or as the rules left it and why.
/// Never fails.
pub async fn read(llm: &dyn ProjectLlm, input: LeakReviewInput<'_>) -> LeakReviewResult {
    let points = read_points(input.section);
    if points.is_empty() {
        return LeakReviewResult {
            section: input.section.clone(),
            note: None,
        };
    }
    let prompt = build_prompt(
        input.pull_request_title,
        points,
        input.files,
        input.section.is_fail_on,
    );
    let picked = input
        .picked_llm_provider_id
        .map(|id| id.to_string())
        .unwrap_or_default();
    let call = call::ask_within(
        llm,
        CallRequest {
            project_id: input.project_id,
            user_id: None,
            feature: Feature::ReviewPullRequests,
            prompt: &prompt,
            max_tokens: PULL_REQUEST_LEAK_REVIEW_MAX_TOKENS,
            temperature: Some(0.0),
            protect_request_parameters: true,
            rule_picked_provider_id: &picked,
        },
        RunBounds {
            ai_run_id: Some(input.ai_run_id),
            request_timeout_in_ms: u64::try_from(PULL_REQUEST_LEAK_REVIEW_TIMEOUT.as_millis()).ok(),
            request_retries: Some(0),
        },
    );
    let failed = || LeakReviewResult {
        section: input.section.clone(),
        note: Some(SensitiveDataAiNoteCode::Failed),
    };
    match tokio::time::timeout(PULL_REQUEST_LEAK_REVIEW_DEADLINE, call).await {
        Ok(Ok(response)) => match read_answer(&response.content, points) {
            Some(readings) => LeakReviewResult {
                section: apply(input.section, &readings, input.files),
                note: None,
            },
            None => failed(),
        },
        Ok(Err(error)) => {
            tracing::warn!(ai_run_id = %input.ai_run_id, "Production review: OneUptime AI's read of the sensitive data failed: {error}");
            failed()
        }
        Err(_) => {
            tracing::warn!(ai_run_id = %input.ai_run_id, "Production review: OneUptime AI's read of the sensitive data took longer than {} seconds.", PULL_REQUEST_LEAK_REVIEW_DEADLINE.as_secs());
            failed()
        }
    }
}

#[cfg(test)]
mod tests;
