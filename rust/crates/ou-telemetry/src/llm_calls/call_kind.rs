//! What an AI call did (`Common/Types/Telemetry/LlmCallKind.ts`): one word for what the GenAI
//! conventions, OpenLLMetry and OpenInference each name their own way. Decided at ingest and
//! stored in the span's `llmCallKind`: the checks of an answer and the AI monitor judge answers
//! only, not the tool runs, embeddings and agents around them.

use ou_config::js::trim;
use serde::{Deserialize, Serialize};

const ANSWER_OPERATIONS: &[&str] = &[
    "chat",
    "text_completion",
    "generate_content",
    "completion",
    "llm",
    "completions",
    "chat_completion",
    "chat.completions",
    "generate",
    "generation",
    "responses",
    "response",
    // Gemini CLI, which names a tool's run `tool_call` and an agent's `agent_call`.
    "llm_call",
];

const TOOL_OPERATIONS: &[&str] = &[
    "execute_tool",
    "tool",
    "tool_call",
    "function",
    "function_call",
];

const AGENT_OPERATIONS: &[&str] = &[
    "invoke_agent",
    "create_agent",
    "invoke_workflow",
    "plan",
    "agent",
    "chain",
    "workflow",
    "task",
    "agent_call",
];

const EMBEDDING_OPERATIONS: &[&str] = &["embeddings", "embedding", "embed"];

const RETRIEVAL_OPERATIONS: &[&str] = &[
    "retrieval",
    "search_memory",
    "retriever",
    "reranker",
    "rerank",
    "retrieve",
    "vector_search",
];

/// Classification of one AI span (`LlmCallKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LlmCallKind {
    /// Model response generation.
    Answer,
    /// Agent/chain/workflow wrapper.
    Agent,
    /// Tool execution.
    Tool,
    /// Embeddings.
    Embedding,
    /// Retrieval / rerank / vector search.
    Retrieval,
    /// Other GenAI span.
    Other,
}

impl LlmCallKind {
    /// The value of the `llmCallKind` column.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Answer => "answer",
            Self::Agent => "agent",
            Self::Tool => "tool",
            Self::Embedding => "embedding",
            Self::Retrieval => "retrieval",
            Self::Other => "other",
        }
    }

    /// Parses a stored `llmCallKind` column value.
    pub fn from_stored(raw: &str) -> Option<Self> {
        [
            Self::Answer,
            Self::Agent,
            Self::Tool,
            Self::Embedding,
            Self::Retrieval,
            Self::Other,
        ]
        .into_iter()
        .find(|kind| kind.as_str() == trim(raw))
    }

    /// What a call did (`LlmCallKindUtil.getKind`): its operation says it. Next to an operation
    /// that is not known a tool's name still means a tool ran; without an operation, as older
    /// instrumentations send a call, a tool's name, a model or an agent's name decide, in this
    /// order.
    pub fn infer(operation: &str, model: &str, tool_name: &str, agent_name: &str) -> Self {
        let operation = trim(operation).to_lowercase();
        let is_one_of = |operations: &[&str]| operations.contains(&operation.as_str());
        let is_named = |name: &str| !trim(name).is_empty();
        if is_one_of(ANSWER_OPERATIONS) {
            Self::Answer
        } else if is_one_of(TOOL_OPERATIONS) {
            Self::Tool
        } else if is_one_of(AGENT_OPERATIONS) {
            Self::Agent
        } else if is_one_of(EMBEDDING_OPERATIONS) {
            Self::Embedding
        } else if is_one_of(RETRIEVAL_OPERATIONS) {
            Self::Retrieval
        } else if is_named(tool_name) {
            Self::Tool
        } else if !operation.is_empty() {
            Self::Other
        } else if is_named(model) {
            Self::Answer
        } else if is_named(agent_name) {
            Self::Agent
        } else {
            Self::Other
        }
    }
}
