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
//! - `actions`: what a conversation's permission mode lets Ask AI change for the person - the
//!   setup actions and `create_workflow` ([`crate::setup_actions`]) - each left on the answer's
//!   card for the person to approve or deny before it runs, or, for `create_workflow` in
//!   Auto-run, run at once; and the decisions that resume the turn.
//! - `prompt`, `history`, `page_context`, `tools`, `test_page` and `store`: what the model is
//!   told, what it is shown of earlier messages, the page a question is asked on, the tools a
//!   person is offered, a test page sent from an answer, and the rows.
//!
//! What this server does not do yet, and says so rather than pretend: of the changes Node's Ask
//! AI made, only the setup actions ported here and building a workflow are offered (no
//! incident, alert, note, investigation or code change, and no change to a workflow that
//! exists); it runs no command on the infrastructure, draws no chart, and of Node's cards only
//! those its actions leave once they ran, and it does not compact a long conversation.

pub mod actions;
pub mod history;
pub mod page_context;
pub mod prompt;
pub(crate) mod routes;
pub mod store;
pub mod test_page;
pub mod tools;
pub mod turn;

pub use actions::PermissionMode;
pub use routes::{
    MAX_CONCURRENT_RUNS_PER_PROJECT, MAX_CONVERSATION_TITLE_LENGTH, MAX_USER_MESSAGE_LENGTH,
    STOPPED_BY_USER_TEXT,
};
pub use turn::{CHAT_TITLE_FEATURE, INVESTIGATION_THREAD_FEATURE, OBSERVABILITY_CHAT_FEATURE};
