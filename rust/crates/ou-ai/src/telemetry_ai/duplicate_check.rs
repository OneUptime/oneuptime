//! What OneUptime AI is told to decide whether an exception's similar exceptions are the same
//! bug, and how its answer is read (`ExceptionDuplicateCheckPrompt`).
//!
//! The exception is T and the candidates C1, C2, ...: never their ids, and an answer about a
//! reference the prompt did not hold is dropped. Every value is cut first, then scrubbed
//! ([`sanitize_exception_message`]), and only the top frames of each stack trace are sent.

use std::collections::{HashMap, HashSet};

use ou_telemetry::pipelines::trim_js;
use ou_telemetry::{innermost_part, parse_stack_trace_innermost_first, StackFrame};
use serde_json::{json, Value};

use super::text::{
    bounded_similar_text, extract_json_object, sanitize_exception_message, utf16_len, utf16_prefix,
    MAX_DUPLICATE_REASON_LENGTH, MAX_SIMILAR_EXCEPTIONS,
};

/// The AI Log's label of a check (`EXCEPTION_DUPLICATE_CHECK_FEATURE`).
pub const EXCEPTION_DUPLICATE_CHECK_FEATURE: &str = "ExceptionDuplicateCheck";

/// The most of a message the prompt holds (`MAX_DUPLICATE_PROMPT_MESSAGE_LENGTH`).
const MAX_PROMPT_MESSAGE_LENGTH: usize = 500;

/// The most of a type, a frame's file or its function (`MAX_DUPLICATE_PROMPT_TITLE_LENGTH`).
const MAX_PROMPT_TITLE_LENGTH: usize = 200;

/// The most of a stack trace read for its frames (`MAX_DUPLICATE_PROMPT_STACK_TRACE_LENGTH`).
const MAX_PROMPT_STACK_TRACE_LENGTH: usize = 8000;

/// The most frames of each exception the prompt holds (`MAX_DUPLICATE_PROMPT_FRAMES`).
const MAX_PROMPT_FRAMES: usize = 5;

/// What OneUptime AI is told it is doing (`EXCEPTION_DUPLICATE_CHECK_SYSTEM_PROMPT`).
pub const EXCEPTION_DUPLICATE_CHECK_SYSTEM_PROMPT: &str = r#"You are OneUptime AI, deciding whether exceptions an engineer is looking at are the same bug.
You are given one exception (T) and a few others that look like it (C1, C2, ...): each with its type, message, the top frames of its stack trace (the application's own code first), how often it happened, and whether it was resolved or archived. Values were scrubbed: placeholders such as <UUID>, <EMAIL> or <NUMBER> stand for the real values.
Answer with ONE JSON object and nothing else:
{
  "items": [{"ref": "C1", "verdict": "duplicate" | "related" | "different", "reason": "One sentence: why, citing the frame or the words that decide it."}]
}
Rules:
- duplicate: the same root cause as T, so one fix fixes both. related: the same area or a shared cause, but a different bug. different: otherwise.
- One item per candidate, using its reference exactly. Never invent a reference.
- Do not guess values that were scrubbed.
- Do not wrap the JSON in prose."#;

/// An exception as the check reads it (`DuplicateCheckException`): its message and stack
/// trace are their first characters, as the similar exceptions were read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DuplicateCheckException {
    pub telemetry_exception_id: String,
    pub exception_type: String,
    pub message: String,
    pub stack_trace: String,
    pub occurrence_count: i64,
    pub is_resolved: bool,
    pub is_archived: bool,
}

/// What OneUptime AI decided about one similar exception (`DuplicateVerdictKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuplicateVerdictKind {
    /// The same root cause: fixing one fixes the other.
    Duplicate,
    /// The same area or a shared cause, but not the same bug.
    Related,
    Different,
}

impl DuplicateVerdictKind {
    /// As the page reads it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Duplicate => "duplicate",
            Self::Related => "related",
            Self::Different => "different",
        }
    }

    /// The verdict `value` names, when it names one.
    pub fn read(value: Option<&Value>) -> Option<Self> {
        match value.and_then(Value::as_str)? {
            "duplicate" => Some(Self::Duplicate),
            "related" => Some(Self::Related),
            "different" => Some(Self::Different),
            _ => None,
        }
    }
}

/// One verdict (`DuplicateVerdict`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateVerdict {
    pub telemetry_exception_id: String,
    pub verdict: DuplicateVerdictKind,
    /// One sentence: why.
    pub reason: String,
}

impl DuplicateVerdict {
    /// `{ telemetryExceptionId, verdict, reason }`, as the page reads it and the answer is
    /// kept.
    pub fn to_json(&self) -> Value {
        json!({
            "telemetryExceptionId": self.telemetry_exception_id,
            "verdict": self.verdict.as_str(),
            "reason": self.reason,
        })
    }
}

/// `value` cut to `max`, then scrubbed and trimmed (`scrubbedText`): a value can be megabytes
/// long.
fn scrubbed_text(value: &str, max: usize) -> String {
    trim_js(&sanitize_exception_message(utf16_prefix(value, max))).to_string()
}

/// Its innermost frames, the application's own first (`topFrames`).
fn top_frames(stack_trace: &str) -> Vec<String> {
    let read = innermost_part(stack_trace, MAX_PROMPT_STACK_TRACE_LENGTH);
    let frames = parse_stack_trace_innermost_first(read);
    let (own, library): (Vec<&StackFrame>, Vec<&StackFrame>) =
        frames.iter().partition(|frame| frame.in_app);
    own.into_iter()
        .chain(library)
        .take(MAX_PROMPT_FRAMES)
        .map(|frame| {
            let line = frame
                .line_number
                .filter(|line| *line != 0)
                .map(|line| format!(":{line}"))
                .unwrap_or_default();
            let place = scrubbed_text(
                &format!("{}{line}", frame.file_name),
                MAX_PROMPT_TITLE_LENGTH,
            );
            let name = scrubbed_text(&frame.function_name, MAX_PROMPT_TITLE_LENGTH);
            let name = if name.is_empty() {
                "(anonymous)"
            } else {
                &name
            };
            let library = if frame.in_app { "" } else { " [library]" };
            format!("{name} ({place}){library}")
        })
        .collect()
}

/// The reference of the candidate at `index` (`candidateReference`): C1, C2, ...
pub fn candidate_reference(index: usize) -> String {
    format!("C{}", index + 1)
}

/// An exception's lines in the prompt (`describe`).
fn describe(reference: &str, exception: &DuplicateCheckException) -> Vec<String> {
    let status = if exception.is_archived {
        "archived"
    } else if exception.is_resolved {
        "resolved"
    } else {
        "unresolved"
    };
    let exception_type = scrubbed_text(&exception.exception_type, MAX_PROMPT_TITLE_LENGTH);
    let message = scrubbed_text(&exception.message, MAX_PROMPT_MESSAGE_LENGTH);
    let mut lines = vec![
        format!("## {reference} ({status})"),
        format!(
            "Type: {}",
            if exception_type.is_empty() {
                "unknown"
            } else {
                &exception_type
            }
        ),
        format!(
            "Message: {}",
            if message.is_empty() {
                "(no message)"
            } else {
                &message
            }
        ),
        format!("Occurrences: {}", exception.occurrence_count),
    ];
    let frames = top_frames(&exception.stack_trace);
    if !frames.is_empty() {
        lines.push("Top frames:".to_string());
        lines.extend(frames.into_iter().map(|frame| format!("- {frame}")));
    }
    lines.push(String::new());
    lines
}

/// What the model is asked (`buildExceptionDuplicateCheckPrompt`): the exception, then each
/// candidate.
pub fn build_exception_duplicate_check_prompt(
    target: &DuplicateCheckException,
    candidates: &[DuplicateCheckException],
) -> String {
    let mut lines = describe("T", target);
    for (index, candidate) in candidates.iter().take(MAX_SIMILAR_EXCEPTIONS).enumerate() {
        lines.extend(describe(&candidate_reference(index), candidate));
    }
    trim_js(&lines.join("\n")).to_string()
}

/// The verdicts a model's answer holds, mapped back to the candidates
/// (`parseExceptionDuplicateCheckResponse`), or `None` when it holds no list of them. An item
/// about a reference the prompt did not hold, a second item about the same one, or one with a
/// verdict it does not know is dropped: that candidate has no verdict.
pub fn parse_exception_duplicate_check_response(
    content: &str,
    candidates: &[DuplicateCheckException],
) -> Option<Vec<DuplicateVerdict>> {
    let parsed = extract_json_object(content)?;
    let items = parsed.get("items")?.as_array()?;
    let given: Vec<&DuplicateCheckException> =
        candidates.iter().take(MAX_SIMILAR_EXCEPTIONS).collect();
    let by_reference: HashMap<String, usize> = (0..given.len())
        .map(|index| (candidate_reference(index), index))
        .collect();
    let mut covered: HashSet<usize> = HashSet::new();
    let mut verdicts = Vec::new();
    for item in items.iter().filter_map(Value::as_object) {
        let index = item
            .get("ref")
            .and_then(Value::as_str)
            .and_then(|reference| by_reference.get(&trim_js(reference).to_uppercase()))
            .copied();
        let (Some(index), Some(verdict)) = (index, DuplicateVerdictKind::read(item.get("verdict")))
        else {
            continue;
        };
        if !covered.insert(index) {
            continue;
        }
        let Some(candidate) = given.get(index) else {
            continue;
        };
        verdicts.push(DuplicateVerdict {
            telemetry_exception_id: candidate.telemetry_exception_id.clone(),
            verdict,
            reason: bounded_similar_text(item.get("reason"), MAX_DUPLICATE_REASON_LENGTH),
        });
    }
    Some(verdicts)
}

/// Verdicts as they were kept, checked and bounded (`readDuplicateVerdicts`).
pub fn read_duplicate_verdicts(value: Option<&Value>) -> Vec<DuplicateVerdict> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut verdicts = Vec::new();
    let entries = value
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    for entry in entries.iter().filter_map(Value::as_object) {
        let Some(id) = entry
            .get("telemetryExceptionId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty() && utf16_len(id) <= 64)
        else {
            continue;
        };
        let Some(verdict) = DuplicateVerdictKind::read(entry.get("verdict")) else {
            continue;
        };
        if !seen.insert(id.to_string()) {
            continue;
        }
        verdicts.push(DuplicateVerdict {
            telemetry_exception_id: id.to_string(),
            verdict,
            reason: bounded_similar_text(entry.get("reason"), MAX_DUPLICATE_REASON_LENGTH),
        });
    }
    verdicts.truncate(MAX_SIMILAR_EXCEPTIONS);
    verdicts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exception(id: &str, message: &str, stack_trace: &str) -> DuplicateCheckException {
        DuplicateCheckException {
            telemetry_exception_id: id.to_string(),
            exception_type: "TypeError".to_string(),
            message: message.to_string(),
            stack_trace: stack_trace.to_string(),
            occurrence_count: 3,
            is_resolved: false,
            is_archived: false,
        }
    }

    #[test]
    fn the_prompt_names_t_and_each_candidate_with_its_top_frames() {
        let stack = "TypeError: x is undefined\n    at checkout (/app/src/cart.js:42:7)\n    at next (/app/node_modules/express/lib/router.js:10:3)";
        let target = exception(
            "t",
            "Cannot read properties of undefined (reading 'id')",
            stack,
        );
        let mut resolved = exception("c", "", "");
        resolved.is_resolved = true;
        resolved.exception_type = String::new();
        let prompt = build_exception_duplicate_check_prompt(&target, &[resolved]);
        assert!(prompt.starts_with("## T (unresolved)\nType: TypeError\nMessage: Cannot read properties of undefined (reading 'id')\nOccurrences: 3\nTop frames:\n- checkout (/app/src/cart.js:42)\n- next (/app/node_modules/express/lib/router.js:10) [library]\n"), "{prompt}");
        assert!(
            prompt.ends_with(
                "## C1 (resolved)\nType: unknown\nMessage: (no message)\nOccurrences: 3"
            ),
            "{prompt}"
        );
    }

    #[test]
    fn an_answer_is_mapped_back_to_the_candidates_it_names() {
        let candidates = vec![exception("first", "a", ""), exception("second", "b", "")];
        let answer = r#"```json
{"items": [
  {"ref": " c2 ", "verdict": "duplicate", "reason": "Same frame."},
  {"ref": "C2", "verdict": "related", "reason": "Again."},
  {"ref": "C3", "verdict": "duplicate", "reason": "Made up."},
  {"ref": "C1", "verdict": "maybe", "reason": "Unknown verdict."},
  "not an item"
]}
```"#;
        let verdicts = parse_exception_duplicate_check_response(answer, &candidates);
        assert_eq!(
            verdicts,
            Some(vec![DuplicateVerdict {
                telemetry_exception_id: "second".to_string(),
                verdict: DuplicateVerdictKind::Duplicate,
                reason: "Same frame.".to_string(),
            }])
        );
        assert_eq!(
            parse_exception_duplicate_check_response("{\"items\": 1}", &candidates),
            None
        );
        assert_eq!(
            parse_exception_duplicate_check_response("nothing", &candidates),
            None
        );
    }

    #[test]
    fn kept_verdicts_are_read_checked() {
        let kept = json!([
            {"telemetryExceptionId": "a", "verdict": "related", "reason": "  Near.  "},
            {"telemetryExceptionId": "a", "verdict": "duplicate", "reason": "Again."},
            {"telemetryExceptionId": "", "verdict": "duplicate"},
            {"telemetryExceptionId": "b", "verdict": "sure"},
            {"telemetryExceptionId": "c", "verdict": "different", "reason": 4},
        ]);
        let verdicts = read_duplicate_verdicts(Some(&kept));
        let read: Vec<(&str, &str, &str)> = verdicts
            .iter()
            .map(|v| {
                (
                    v.telemetry_exception_id.as_str(),
                    v.verdict.as_str(),
                    v.reason.as_str(),
                )
            })
            .collect();
        assert_eq!(
            read,
            vec![("a", "related", "Near."), ("c", "different", "")]
        );
        assert!(read_duplicate_verdicts(None).is_empty());
    }
}
