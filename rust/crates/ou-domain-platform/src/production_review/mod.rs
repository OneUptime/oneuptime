//! What a production review reads of the data a pull request touches, beyond production's
//! telemetry: the answers to `ou_ai::production_review::runner::DataReads`.
//!
//! - [`data_changes`]: what the pull request's migrations and dbt models change of a table
//!   (the readers of Node's `ProductionReviewDataImpact`);
//! - [`sensitive_data`]: OneUptime's own rules for the Sensitive data section - what the change
//!   writes to telemetry, does to a store, or adds a column for (Node's
//!   `ProductionReview/SensitiveData`).
//!
//! Each reads text a pull request's author wrote, so each is held to what it may read and takes
//! time in line with it; [`js_regex`] reads Node's own patterns as JavaScript does.

pub mod data_changes;
pub mod js_regex;
pub mod sensitive_data;
