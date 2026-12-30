//! The Sensitive data section's rules (Node's `ProductionReview/SensitiveData` at
//! `9d77202ce4e`): a leak of sensitive data caught in a pull request before it merges.
//!
//! Every check Data Security runs reads what is already in production: a log line with an email
//! is found by the hourly scan after it shipped, a public bucket after Terraform applied it, a
//! plain-text password column after the migration ran and the table filled. A production review
//! reads the pull request before it merges, so it is where such a leak is cheapest to fix. Its
//! rules look at three kinds of change over the diff:
//!
//! - telemetry ([`telemetry_write_rules`]): code that writes a value to a log, a span or event
//!   attribute, a metric label, an exception or an error tracker's report, a prompt sent to an
//!   AI provider, or a recorded session's identity, whose name a data type's field-name hints
//!   point at ([`names`]), or a whole request body or user record;
//! - infrastructure ([`infrastructure_rules`]): Terraform, CloudFormation, Bicep, Pulumi or
//!   Kubernetes that makes a store public, turns off its encryption, backups or access logging,
//!   opens its firewall to every address or shares a snapshot;
//! - migrations and models ([`migration_rules`]): a new column whose name says it holds personal
//!   data, a password column not stored as a hash, a column of card numbers or security codes.
//!
//! [`rules`] runs them over a pull request's files; each finding is a [`candidate`] of a point.
//! The diff is read line by line ([`patch`]), code token by token ([`code`]), and a kind of data
//! is said in a sentence of OneUptime's own ([`words`]).

pub mod candidate;
pub mod code;
pub mod infrastructure_rules;
pub mod migration_rules;
pub mod names;
pub mod patch;
pub mod rules;
pub mod section;
pub mod telemetry_write_rules;
pub mod words;
