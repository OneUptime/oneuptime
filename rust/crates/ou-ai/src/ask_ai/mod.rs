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
//!   12 setup actions (`create_workflow` + guided setup actions in [`crate::setup_actions`]) and
//!   all 28 operational write actions ([`operational_actions`]) - each left on the answer's
//!   card for the person to approve or deny before it runs, or, for non-always-ask actions in
//!   Auto-run, run at once; and the decisions that resume the turn.
//! - `carried_records`: the incidents and alerts a pull request opened from a conversation
//!   carries, which only people who may read every one of them read.
//! - `prompt`, `history`, `page_context`, `tools`, `tool_choice`, `test_page`, `test_page_notes`
//!   and `store`: what the model is told, what it is shown of earlier messages, the page a
//!   question is asked on, the tools a person is offered and those of them a question needs, a
//!   test page sent from an answer and what became of it, and the rows.

pub mod actions;
pub(crate) mod carried_records;
pub mod history;
mod operational_actions;
pub mod page_context;
pub mod page_infrastructure;
pub mod prompt;
pub mod records_seen;
pub(crate) mod routes;
pub mod store;
pub mod test_page;
mod test_page_notes;
mod tool_choice;
pub mod tools;
pub mod turn;
pub(crate) mod turn_tracker;

pub use actions::PermissionMode;
pub use routes::{
    MAX_CONCURRENT_RUNS_PER_PROJECT, MAX_CONVERSATION_TITLE_LENGTH, MAX_USER_MESSAGE_LENGTH,
    STOPPED_BY_USER_TEXT,
};
pub use turn::{CHAT_TITLE_FEATURE, INVESTIGATION_THREAD_FEATURE, OBSERVABILITY_CHAT_FEATURE};
pub use turn_tracker::{drain_active_turns, TurnDrainReport};
