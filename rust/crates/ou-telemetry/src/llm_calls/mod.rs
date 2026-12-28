//! What an AI call did, what it said and what went wrong with its answer, read from its span.
//!
//! The checks at ingest and the pages that show a conversation read a call here, so both see the
//! same messages (`Common/Utils/Telemetry/LlmMessageParser.ts` and
//! `Common/Types/Telemetry/{LlmCallKind,LlmAnswerIssue,LlmConventions}.ts`).

mod answer_issues;
mod app_context;
mod attributes;
mod call_kind;
mod claude_model;
mod conventions;
mod cut_off_json;
mod message_parser;
mod model_reasoning;
mod providers;

pub use answer_issues::LlmAnswerIssue;
pub(crate) use answer_issues::{issues_of_row, with_final_status, IssuesOfRow};
pub use app_context::is_app_context;
pub use attributes::scalar_to_string;
pub use call_kind::LlmCallKind;
pub use claude_model::{claude_model_version, ClaudeModelVersion};
pub use conventions::{
    LLM_COMPLETION_EVENT_NAMES, LLM_INFERENCE_DETAILS_EVENT_NAME, LLM_PROMPT_EVENT_NAMES,
};
pub(crate) use conventions::{
    TEAM_KEYS, TEAM_NAME_KEYS, TOOL_NAME_KEYS, USER_EMAIL_KEYS, USER_ID_KEYS,
};
pub(crate) use message_parser::newest_question_of_row;
pub use message_parser::{
    message_text, messages_in_json, newest_question, read_call_content, LLM_MESSAGE_MAX_JSON_LENGTH,
};
pub use model_reasoning::{join_reasoning, ModelReasoning, ModelReasoningReading};
pub(crate) use providers::llm_provider_of_call;
pub use providers::{
    llm_provider_host_suffixes, llm_provider_hosts, llm_provider_name, llm_provider_of_address,
    llm_provider_stored_values, BEDROCK_HOST_PREFIX, BEDROCK_HOST_SUFFIX,
};

use ou_config::js::trim;
use serde::{Deserialize, Serialize};

/// Part kind in a normalized message (`LlmMessagePartType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LlmMessagePartType {
    /// Plain text.
    #[serde(rename = "text")]
    Text,
    /// Model reasoning / thinking.
    #[serde(rename = "reasoning")]
    Reasoning,
    /// Tool invocation requested by model.
    #[serde(rename = "tool_call")]
    ToolCall,
    /// Tool execution output returned to model.
    #[serde(rename = "tool_result")]
    ToolResult,
    /// Media attachment (image/audio/video/file).
    #[serde(rename = "media")]
    Media,
    /// Provider refusal content.
    #[serde(rename = "refusal")]
    Refusal,
    /// What the app itself told the AI in a message of the person who uses it.
    #[serde(rename = "app_context")]
    AppContext,
    /// Unrecognized structured part rendered as JSON.
    #[serde(rename = "other")]
    Other,
}

/// One normalized message part (`LlmMessagePart`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmMessagePart {
    /// Part type discriminator.
    #[serde(rename = "type")]
    pub part_type: LlmMessagePartType,
    /// Text, reasoning, refusal, tool result, or description.
    pub text: String,
    /// Tool call identifier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Tool name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// Tool call arguments (pretty JSON when structured).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
    /// Media modality (`image`, `audio`, `video`, `file`, ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modality: Option<String>,
    /// Media MIME type.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    /// External URI or provider file id (inline `data:` URIs stripped).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
}

impl LlmMessagePart {
    /// What a person or a model wrote.
    pub fn text(text: impl Into<String>) -> Self {
        Self::of_type(LlmMessagePartType::Text, text)
    }

    /// What a model thought before it answered.
    pub fn reasoning(text: impl Into<String>) -> Self {
        Self::of_type(LlmMessagePartType::Reasoning, text)
    }

    fn of_type(part_type: LlmMessagePartType, text: impl Into<String>) -> Self {
        Self {
            part_type,
            text: text.into(),
            tool_call_id: None,
            tool_name: None,
            arguments: None,
            modality: None,
            mime_type: None,
            uri: None,
        }
    }

    fn tool_call(id: String, name: String, arguments: String) -> Self {
        Self {
            tool_call_id: (!id.is_empty()).then_some(id),
            tool_name: Some(name),
            arguments: Some(arguments),
            ..Self::of_type(LlmMessagePartType::ToolCall, "")
        }
    }

    fn tool_result(text: String, id: String, name: String) -> Self {
        Self {
            tool_call_id: (!id.is_empty()).then_some(id),
            tool_name: (!name.is_empty()).then_some(name),
            ..Self::of_type(LlmMessagePartType::ToolResult, text)
        }
    }
}

/// One normalized prompt/completion message (`LlmMessage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmMessage {
    /// Normalized role (`system`, `user`, `assistant`, `tool`, ...).
    pub role: String,
    /// Optional participant name.
    pub name: String,
    /// Ordered parts of this message.
    pub parts: Vec<LlmMessagePart>,
    /// Lowercased finish reason, when present.
    pub finish_reason: String,
    /// Whether its end is missing, and with it what came after it: the client cut the text off
    /// that it is in.
    pub cut_off: bool,
}

impl LlmMessage {
    /// The message of a `role`, whole.
    pub fn of(role: &str, parts: Vec<LlmMessagePart>) -> Self {
        Self {
            role: role.to_string(),
            name: String::new(),
            parts,
            finish_reason: String::new(),
            cut_off: false,
        }
    }

    /// The message, a `role`'s unless it says whose it is. In a person's, what their app told the
    /// AI is known as that.
    fn or_role(mut self, role: &str) -> Self {
        if self.role.is_empty() {
            self.role = role.to_string();
        }
        if self.role == "user" {
            for part in &mut self.parts {
                if part.part_type == LlmMessagePartType::Text && is_app_context(&part.text) {
                    part.part_type = LlmMessagePartType::AppContext;
                }
            }
        }
        self
    }

    /// The message, finished for `reason` unless it says why it was.
    fn or_finish_reason(mut self, reason: &str) -> Self {
        if self.finish_reason.is_empty() {
            self.finish_reason = reason.to_lowercase();
        }
        self
    }

    /// Goes on with the next piece of the same answer, a text where the last piece left it.
    fn go_on_with(&mut self, piece: Self) {
        for part in piece.parts {
            let before = match part.part_type {
                // A thought in the middle of a text does not end the text.
                LlmMessagePartType::Text | LlmMessagePartType::Refusal => self
                    .parts
                    .iter_mut()
                    .rfind(|before| before.part_type != LlmMessagePartType::Reasoning),
                LlmMessagePartType::Reasoning => self.parts.last_mut(),
                _ => None,
            };
            match before.filter(|before| before.part_type == part.part_type) {
                Some(before) => before.text.push_str(&part.text),
                None => self.parts.push(part),
            }
        }
        self.finish_reason = piece.finish_reason;
    }

    /// The message without its blank texts; nothing when it says nothing, not even whose it is.
    fn without_blank_texts(mut self) -> Option<Self> {
        self.parts.retain(|part| {
            part.part_type != LlmMessagePartType::Text || !trim(&part.text).is_empty()
        });
        let says_nothing =
            self.parts.is_empty() && self.role.is_empty() && self.finish_reason.is_empty();
        (!says_nothing).then_some(self)
    }
}

/// Structured tool run info on an `execute_tool` span (`LlmToolRun`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmToolRun {
    /// Tool call ID.
    pub id: String,
    /// Tool name.
    pub name: String,
    /// Tool input arguments.
    pub arguments: String,
    /// Tool output result.
    pub result: String,
    /// Whether the end of the result is missing: the client cut it off.
    pub cut_off: bool,
}

/// One evaluation result attached to an answer span (`LlmEvaluationResult`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmEvaluationResult {
    /// Evaluation name.
    pub name: String,
    /// Score label.
    pub label: String,
    /// Numeric score, when finite.
    pub score: Option<f64>,
    /// Optional explanation.
    pub explanation: String,
}

/// Parsed prompt, answer, tool, and evaluation content of one LLM call (`LlmCallContent`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LlmCallContent {
    /// What the prompt is known by: in Gemini CLI, the id of the question it was made for.
    pub prompt_name: String,
    /// System prompt sent outside chat history.
    pub system_instructions: String,
    /// Whether the end of it is missing: the client cut it off.
    pub instructions_cut_off: bool,
    /// Input messages sent to the model.
    pub input: Vec<LlmMessage>,
    /// Output choices returned by the model.
    pub output: Vec<LlmMessage>,
    /// Lowercased deduplicated finish reasons.
    pub finish_reasons: Vec<String>,
    /// Tool invocation details for `execute_tool` spans.
    pub tool: Option<LlmToolRun>,
    /// Evaluation results attached as span events.
    pub evaluations: Vec<LlmEvaluationResult>,
    /// `error.type` attribute value.
    pub error_type: String,
}
