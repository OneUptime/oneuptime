//! Ask AI, the Dashboard's chat (Node's `AIChatAPI` and `ChatAgentRunner`, #14462): a person
//! asks about their project, and OneUptime AI answers from the project's own records, read by
//! the tools the person may read, on the provider the project (or the conversation) uses.
//!
//! - `routes`: `POST /ai-chat/send-message`, `respond-to-approval`, `cancel-run`,
//!   `message-feedback`, `message-test-page` and `rename-conversation`, with Node's bodies,
//!   answers, refusals and status codes.
//! - `turn`: one question's answer, in the background: the conversation so far and the page it
//!   is about, through [`crate::agentic::AgenticStepRunner`], every model call through the
//!   project's [`crate::service::ProjectLlm`]. The shared thread under an incident's or alert's
//!   investigation is answered by it too ([`crate::investigation_thread`]).
//! - `prompt`, `history`, `page_context`, `tools`, `test_page` and `store`: what the model is
//!   told, what it is shown of earlier messages, the page a question is asked on, the tools a
//!   person is offered, a test page sent from an answer, and the rows.
//!
//! What this server does not do yet, and says so rather than pretend: Ask AI here only reads
//! (no action it proposes waits for an approval, whatever the conversation's permission mode),
//! runs no command on the infrastructure, reaches no external MCP server, draws no chart or
//! card, and does not compact a long conversation.

pub mod history;
pub mod page_context;
pub mod prompt;
pub(crate) mod routes;
pub mod store;
pub mod test_page;
pub mod tools;
pub mod turn;

pub use routes::{
    MAX_CONCURRENT_RUNS_PER_PROJECT, MAX_CONVERSATION_TITLE_LENGTH, MAX_USER_MESSAGE_LENGTH,
    STOPPED_BY_USER_TEXT,
};
pub use turn::{CHAT_TITLE_FEATURE, INVESTIGATION_THREAD_FEATURE, OBSERVABILITY_CHAT_FEATURE};
