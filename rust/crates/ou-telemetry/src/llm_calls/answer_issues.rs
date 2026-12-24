//! What went wrong with an AI answer (`Common/Types/Telemetry/LlmAnswerIssue.ts`): decided once
//! a call, at ingest, by what the call itself says.

use std::collections::HashSet;

use ou_config::js::trim;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::message_parser::{read_answer, AnswerReading};
use super::{LlmCallKind, LlmEvaluationResult};
use crate::otlp_codec::SpanItemV3;

/// The status code of a span that ended in an error (OTLP's `STATUS_CODE_ERROR`).
const STATUS_ERROR: i32 = 2;

/// Finish reasons, in lower case, of an answer that was withheld: OpenAI, Anthropic, Gemini,
/// Bedrock and the Vercel AI SDK each have their own.
const REFUSAL_FINISH_REASONS: &[&str] = &[
    "content_filter",
    "content-filter",
    "content_filtered",
    "refusal",
    "safety",
    "prohibited_content",
    "blocklist",
    "spii",
    "recitation",
    "image_safety",
    "guardrail_intervened",
];

/// Finish reasons of an answer that reached the token limit.
const CUT_OFF_FINISH_REASONS: &[&str] = &[
    "length",
    "max_tokens",
    "max_output_tokens",
    "model_length",
    "model_context_window_exceeded",
];

/// Finish reasons of a model that asked for a tool: no text is expected of it.
const TOOL_FINISH_REASONS: &[&str] = &[
    "tool_calls",
    "tool_call",
    "tool-calls",
    "tool_use",
    "function_call",
];

/// How a stock refusal in English opens. Looked for at the start of an answer only, so one that
/// quotes a refusal later on is none.
const REFUSAL_OPENINGS: &[&str] = &[
    "i'm sorry, but i can't",
    "i'm sorry, but i cannot",
    "i am sorry, but i can't",
    "i am sorry, but i cannot",
    "sorry, but i can't",
    "sorry, but i cannot",
    "i'm sorry, i can't help",
    "i'm sorry, i cannot help",
    "i'm sorry, i can't assist",
    "i'm sorry, i cannot assist",
    "i can't help with that",
    "i cannot help with that",
    "i can't help with this",
    "i cannot help with this",
    "i can't assist with that",
    "i cannot assist with that",
    "i can't assist with this",
    "i cannot assist with this",
    "i'm unable to help with that",
    "i am unable to help with that",
    "i'm unable to assist with that",
    "i am unable to assist with that",
    "i'm not able to help with that",
    "i won't be able to help with that",
    "i must decline",
    "i can't comply",
    "i cannot comply",
    "as an ai language model, i can't",
    "as an ai language model, i cannot",
];

/// The labels of an evaluation that say an answer was bad under every evaluator. A bare `true`
/// depends on what was asked, and a score alone has no agreed direction.
const FAILING_EVALUATION_LABELS: &[&str] = &[
    "fail",
    "failed",
    "failure",
    "failing",
    "incorrect",
    "not_correct",
    "wrong",
    "not_relevant",
    "irrelevant",
    "unhelpful",
    "not_helpful",
    "bad",
    "poor",
    "negative",
    "thumbs_down",
    "toxic",
    "harmful",
    "unsafe",
    "hallucinated",
    "hallucination",
    "not_grounded",
    "ungrounded",
    "unfaithful",
    "not_faithful",
    "inaccurate",
    "rejected",
    "blocked",
];

/// Known AI answer issues (`LlmAnswerIssue` in display order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LlmAnswerIssue {
    /// Call ended in error.
    #[serde(rename = "failed")]
    Failed,
    /// Model refused or safety filter blocked.
    #[serde(rename = "refused")]
    Refused,
    /// Hit token limit.
    #[serde(rename = "cut_off")]
    CutOff,
    /// Successful answer with no text, tool call, or media.
    #[serde(rename = "empty")]
    Empty,
    /// Evaluation marked answer bad.
    #[serde(rename = "flagged")]
    Flagged,
}

impl LlmAnswerIssue {
    /// Every issue, in the order lists show them.
    pub const ALL: [Self; 5] = [
        Self::Failed,
        Self::Refused,
        Self::CutOff,
        Self::Empty,
        Self::Flagged,
    ];

    /// Stored ClickHouse / wire string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Failed => "failed",
            Self::Refused => "refused",
            Self::CutOff => "cut_off",
            Self::Empty => "empty",
            Self::Flagged => "flagged",
        }
    }

    /// Parses one wire value.
    pub fn from_str_opt(raw: &str) -> Option<Self> {
        let raw = trim(raw);
        Self::ALL.into_iter().find(|issue| issue.as_str() == raw)
    }

    /// Deduplicates and orders raw issue strings in canonical display order.
    pub fn from_values(raw: Option<&Value>) -> Vec<Self> {
        let Some(values) = raw.and_then(Value::as_array) else {
            return Vec::new();
        };
        let present: HashSet<Self> = values
            .iter()
            .filter_map(Value::as_str)
            .filter_map(Self::from_str_opt)
            .collect();
        Self::ALL
            .into_iter()
            .filter(|issue| present.contains(issue))
            .collect()
    }
}

/// What went wrong with one call.
#[derive(Debug)]
pub(crate) struct IssuesOfRow {
    pub(crate) issues: Vec<LlmAnswerIssue>,
    /// Whether the call says it failed whatever its status says.
    pub(crate) failed_without_status: bool,
}

/// What went wrong with the call of `row`. `reported_output_tokens` is the count as the span has
/// it: one it does not have proves nothing.
pub(crate) fn issues_of_row(
    row: &SpanItemV3,
    kind: LlmCallKind,
    reported_output_tokens: Option<f64>,
) -> IssuesOfRow {
    let answer = read_answer(row);
    let failed_without_status = !answer.error_type.is_empty() || has_reason(&answer, &["error"]);
    let failed = failed_without_status || row.status_code == Some(STATUS_ERROR);
    // Refused, cut off and empty judge an answer: a tool run, an embedding or an agent's own
    // span has none, though it can fail, and an evaluation can flag it.
    let is_answer = kind == LlmCallKind::Answer;
    let refused = is_answer
        && (has_reason(&answer, REFUSAL_FINISH_REASONS)
            || answer.summary.has_refusal
            || opens_with_refusal(&answer.summary.leading_text));
    let says_nothing = if answer.summary.recorded {
        !(answer.summary.has_text || answer.summary.has_tool_call || answer.summary.has_media)
    } else {
        reported_output_tokens == Some(0.0)
    };
    let issues = LlmAnswerIssue::ALL
        .into_iter()
        .filter(|issue| match issue {
            LlmAnswerIssue::Failed => failed,
            LlmAnswerIssue::Refused => refused,
            LlmAnswerIssue::CutOff => is_answer && has_reason(&answer, CUT_OFF_FINISH_REASONS),
            LlmAnswerIssue::Empty => {
                is_answer
                    && !failed
                    && !refused
                    && says_nothing
                    && !has_reason(&answer, TOOL_FINISH_REASONS)
            }
            LlmAnswerIssue::Flagged => answer.evaluations.iter().any(is_failing),
        })
        .collect();
    IssuesOfRow {
        issues,
        failed_without_status,
    }
}

/// The issues of `row` as it is stored: a pipeline may have changed its status since they were
/// read, which only "failed" goes by.
pub(crate) fn with_final_status(row: &SpanItemV3) -> Vec<String> {
    let failed = row.status_code == Some(STATUS_ERROR) || row.llm_failed_without_status;
    LlmAnswerIssue::ALL
        .into_iter()
        .map(LlmAnswerIssue::as_str)
        .filter(|issue| {
            if *issue == LlmAnswerIssue::Failed.as_str() {
                failed
            } else {
                row.llm_issues.iter().any(|read| read == issue)
            }
        })
        .map(str::to_string)
        .collect()
}

fn has_reason(answer: &AnswerReading, reasons: &[&str]) -> bool {
    answer
        .finish_reasons
        .iter()
        .any(|reason| reasons.contains(&reason.as_str()))
}

fn opens_with_refusal(opening: &str) -> bool {
    let opening = plain_opening(opening);
    REFUSAL_OPENINGS
        .iter()
        .any(|refusal| opening.starts_with(refusal))
}

/// The opening of an answer in lower case, without the quotes or Markdown emphasis before it,
/// its apostrophes plain and its white space collapsed.
fn plain_opening(text: &str) -> String {
    let mut plain = String::new();
    let mut last_was_space = true;
    for character in text.to_lowercase().chars() {
        let character = match character {
            '\u{2018}' | '\u{2019}' => '\'',
            '\n' | '\t' | '\r' | '\u{a0}' => ' ',
            other => other,
        };
        if character == ' ' {
            if !last_was_space {
                plain.push(' ');
            }
            last_was_space = true;
        } else if !(plain.is_empty() && matches!(character, '"' | '*' | '_' | '\'')) {
            plain.push(character);
            last_was_space = false;
        }
    }
    plain
}

fn is_failing(evaluation: &LlmEvaluationResult) -> bool {
    let label = trim(&evaluation.label)
        .to_lowercase()
        .replace([' ', '-'], "_");
    FAILING_EVALUATION_LABELS.contains(&label.as_str())
}
