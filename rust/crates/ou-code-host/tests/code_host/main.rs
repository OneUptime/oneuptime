//! The code-host crate's tests: its records over Node's PostgreSQL tables, in a database
//! of each test's own copied from the Node baseline, and the Git servers it reaches, played
//! by one on this machine.

mod binding;
mod connection_api;
mod connections;
mod connector;
mod fake_git;
mod github_app_matrix;
mod host_matrix;
mod linked_pull_requests;
mod minted_tokens;
mod support;
