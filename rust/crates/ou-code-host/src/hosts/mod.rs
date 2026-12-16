//! The Git servers that are not GitHub - GitLab, Forgejo and Gitea, and any Git server
//! over HTTPS - as OneUptime's server reaches them (Node's `Server/Utils/CodeRepository/
//! CodeHost`):
//!
//! - [`http`]: the guarded transport every request goes through, and its errors.
//! - [`api`]: a Git server's JSON API, with the rules every client keeps.
//! - [`gitlab`], [`forgejo`]: the two APIs, read with an access token.
//! - [`smart_http`]: a plain Git repository, read with Git's own protocol.
//! - [`address`]: the addresses a person types, as OneUptime keeps them.
//! - [`types`]: what the clients hand on, the same whichever server answered.
//! - [`connection_api`]: a repository's server, reached through its connection.

pub mod address;
pub mod api;
pub mod connection_api;
pub mod forgejo;
pub mod gitlab;
pub mod http;
pub mod smart_http;
pub mod types;
