//! GitHub, reached through the OneUptime GitHub App (Node's
//! `Server/Utils/CodeRepository/GitHub`).
//!
//! - [`app`]: what this server asks GitHub as the App - a code fix's pull request opened,
//!   a review posted, a comment or reaction written in a thread - with a token it mints
//!   (`GitHubUtil`, `GitHubConversation`).
//! - [`binding`]: which project an installation of the app belongs to
//!   (`GitHubInstallationBinding`).
//! - [`command`]: what a comment asks of the App (`GitHubCommandParser`).
//! - [`oauth`]: GitHub App OAuth code exchange, installation administration checks,
//!   and paginated installation repository listing (`GitHubUtil`).
//! - [`reply_composer`]: the words the App writes in a thread about a run
//!   (`GitHubReplyComposer`).
//! - [`write_failure`]: whether a write GitHub did not take is refused for good, or may be
//!   tried again, and when (`GitHubWriteFailure`).

pub mod app;
pub mod binding;
pub mod command;
pub mod oauth;
pub mod reply_composer;
pub mod write_failure;
