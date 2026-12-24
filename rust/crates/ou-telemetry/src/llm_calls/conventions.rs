//! Where instrumentations write what an AI call said (`Common/Types/Telemetry/LlmConventions.ts`):
//! the GenAI conventions, OpenLLMetry, OpenInference and the Vercel AI SDK. In each list the
//! first name that is present is read.

/// The prompt as one JSON list of messages, or as a text.
pub(super) const PROMPT_JSON_KEYS: &[&str] = &[
    "gen_ai.input.messages",
    "gen_ai.prompt",
    "ai.prompt.messages",
    "input.value",
];

/// The answer as one JSON list of messages, or as a text.
pub(super) const COMPLETION_JSON_KEYS: &[&str] = &[
    "gen_ai.output.messages",
    "gen_ai.completion",
    "ai.response.text",
    "output.value",
];

/// The system prompt when it is sent apart from the chat history.
pub(super) const SYSTEM_INSTRUCTIONS_KEYS: &[&str] = &["gen_ai.system_instructions"];

/// Why the model stopped.
pub(super) const FINISH_REASON_KEYS: &[&str] = &[
    "gen_ai.response.finish_reasons",
    "gen_ai.response.finish_reason",
    "llm.response.finish_reason",
    "ai.response.finishReason",
];

/// Why the call failed, when it did.
pub(super) const ERROR_TYPE_KEYS: &[&str] = &["error.type"];

/// The tool calls the Vercel AI SDK keeps apart from the answer's text.
pub(super) const RESPONSE_TOOL_CALLS_KEYS: &[&str] = &["ai.response.toolCalls"];

/// The tool a tool run ran.
pub(crate) const TOOL_NAME_KEYS: &[&str] = &["gen_ai.tool.name", "tool.name", "ai.toolCall.name"];

/// The attributes that name the person who made a call, by id: the employee, never the customer
/// of the app that calls the model, so `gen_ai.user`, `llm.user` and LiteLLM's `end_user` are not
/// among them.
pub(crate) const USER_ID_KEYS: &[&str] = &[
    "user.id",
    "enduser.id",
    "litellm.metadata.user_api_key_user_id",
    "metadata.user_api_key_user_id",
    "traceloop.association.properties.user_id",
    "langfuse.user.id",
    "user.account_uuid",
    "user.account_id",
    "cursor.user.id",
];

/// The attributes that name them by e-mail address.
pub(crate) const USER_EMAIL_KEYS: &[&str] = &[
    "user.email",
    "litellm.metadata.user_api_key_user_email",
    "metadata.user_api_key_user_email",
    "traceloop.association.properties.user_email",
    "enduser.email",
];

/// The attributes that name the team, or the cost centre, a call is charged to.
pub(crate) const TEAM_KEYS: &[&str] = &[
    "team.id",
    "team",
    "cost_center",
    "department",
    "litellm.metadata.user_api_key_team_id",
    "litellm.team.id",
    "metadata.user_api_key_team_id",
    "cursor.team.id",
];

/// What a team is called, for a call that carries none of [`TEAM_KEYS`].
pub(crate) const TEAM_NAME_KEYS: &[&str] = &[
    "team.name",
    "litellm.metadata.user_api_key_team_alias",
    "metadata.user_api_key_team_alias",
];

/// Which call of the model asked for a tool run.
pub(super) const TOOL_CALL_ID_KEYS: &[&str] = &["gen_ai.tool.call.id", "ai.toolCall.id"];

/// What a tool run was given.
pub(super) const TOOL_CALL_ARGUMENTS_KEYS: &[&str] = &[
    "gen_ai.tool.call.arguments",
    "ai.toolCall.args",
    "input.value",
];

/// What a tool run returned.
pub(super) const TOOL_CALL_RESULT_KEYS: &[&str] = &[
    "gen_ai.tool.call.result",
    "ai.toolCall.result",
    "output.value",
];

/// How the keys below one indexed message are spelled.
#[derive(Debug, Clone, Copy)]
pub(super) enum IndexedStyle {
    /// `gen_ai.prompt.0.content`, `gen_ai.prompt.0.tool_calls.0.name`.
    OpenLlmetry,
    /// `llm.input_messages.0.message.content`,
    /// `llm.input_messages.0.message.tool_calls.0.tool_call.function.name`.
    OpenInference,
}

/// Messages spread over indexed keys (`{prefix}.{index}.{field}`).
#[derive(Debug)]
pub(super) struct IndexedConvention {
    pub(super) prefix: &'static str,
    pub(super) style: IndexedStyle,
}

/// The prompt in indexed keys.
pub(super) const PROMPT_INDEXED_CONVENTIONS: &[IndexedConvention] = &[
    IndexedConvention {
        prefix: "gen_ai.prompt.",
        style: IndexedStyle::OpenLlmetry,
    },
    IndexedConvention {
        prefix: "llm.input_messages.",
        style: IndexedStyle::OpenInference,
    },
];

/// The answer in indexed keys.
pub(super) const COMPLETION_INDEXED_CONVENTIONS: &[IndexedConvention] = &[
    IndexedConvention {
        prefix: "gen_ai.completion.",
        style: IndexedStyle::OpenLlmetry,
    },
    IndexedConvention {
        prefix: "llm.output_messages.",
        style: IndexedStyle::OpenInference,
    },
];

/// The events that carry the chat history sent to the model, one per message.
pub const LLM_PROMPT_EVENT_NAMES: &[&str] = &[
    "gen_ai.system.message",
    "gen_ai.user.message",
    "gen_ai.assistant.message",
    "gen_ai.tool.message",
];

/// The events that carry the model's answer.
pub const LLM_COMPLETION_EVENT_NAMES: &[&str] = &["gen_ai.choice"];

/// The one event that carries all a call said, as the current conventions send it.
pub const LLM_INFERENCE_DETAILS_EVENT_NAME: &str = "gen_ai.client.inference.operation.details";

/// Where an event keeps its whole message as one JSON text (Azure's AI Inference SDK, Semantic
/// Kernel).
pub(super) const EVENT_CONTENT_KEY: &str = "gen_ai.event.content";

/// What an evaluation of the answer said: a guardrail, an eval library, a person's thumbs-down.
pub(super) const EVALUATION_RESULT_EVENT_NAME: &str = "gen_ai.evaluation.result";
