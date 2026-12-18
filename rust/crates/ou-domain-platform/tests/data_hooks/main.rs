//! The hooks of the Data Observability and Data Security tables in
//! `ou_domain_platform::security_data_hooks`, run by a `PgService` over a database copied from
//! Node's baseline as the server runs them: each write is refused in Node's words, stored as
//! Node's service tidies it, and followed by the work Node's service did - the rows it
//! deleted, the stores it made due, the jobs it queued.

mod bi_connection;
mod data_assets;
mod data_security_issue_pull_requests;
mod data_security_issues;
mod data_security_records;
mod data_security_rules;
mod data_source;
mod data_stores;
mod products_and_reports;
mod settings;
mod support;
