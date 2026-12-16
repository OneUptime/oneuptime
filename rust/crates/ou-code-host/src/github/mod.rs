//! GitHub, reached through the OneUptime GitHub App (Node's
//! `Server/Utils/CodeRepository/GitHub`).
//!
//! - [`app`]: what this server asks GitHub as the App - a code fix's pull request opened,
//!   a review posted - with a token it mints for the one repository (`GitHubUtil`,
//!   `GitHubConversation`).
//! - [`binding`]: which project an installation of the app belongs to
//!   (`GitHubInstallationBinding`).

pub mod app;
pub mod binding;
