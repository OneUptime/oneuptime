//! The Git servers that are not GitHub - GitLab, Forgejo and Gitea, and any Git server
//! over HTTPS - as OneUptime's server reaches them (Node's `Server/Utils/CodeRepository/
//! CodeHost`):
//!
//! - [`http`]: the guarded transport every request goes through, and its errors.
//! - [`api`]: a Git server's JSON API, with the rules every client keeps.
//! - [`gitlab`], [`forgejo`]: the two APIs, read with an access token.
//! - [`commits`]: what a deploy shipped - commits, their files and pull requests - on either of
//!   them.
//! - [`learning`]: what a merged or closed pull request is read for, to learn from it.
//! - [`changed_files`], [`failing_ci`]: the files a pull request changes, and what its
//!   failing CI said, on either of them. [`unified_diff`] reads a diff file by file.
//! - [`smart_http`]: a plain Git repository, read with Git's own protocol; [`azure_devops`]: one
//!   on Azure DevOps, whose tree is read through the file API beside it.
//! - [`address`]: the addresses a person types, as OneUptime keeps them.
//! - [`reviews`]: what a production review reads and writes beyond that - a repository's
//!   visibility, the pull requests changed since a poll, commit statuses, and suggested changes
//!   on their lines.
//! - [`types`]: what the clients hand on, the same whichever server answered.
//! - [`writes`]: what OneUptime writes to a repository without a clone - a branch, one commit of
//!   whole files held to them as they were read, and a pull (or merge) request.
//! - [`connection_api`]: a repository's server, reached through its connection.

pub mod address;
pub mod api;
pub mod azure_devops;
pub mod changed_files;
pub mod commits;
pub mod connection_api;
pub mod failing_ci;
pub mod forgejo;
pub mod gitlab;
pub mod http;
pub mod learning;
pub mod reviews;
pub mod smart_http;
pub mod types;
pub mod unified_diff;
pub mod writes;
