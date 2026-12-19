//! Data Security's work, one project or store at a time (Node's `Server/Utils/DataSecurity` at
//! `9d77202ce4e`): the stores a project has ([`discovery`], [`declared_stores`]), what its
//! checks say of them ([`evaluator`], [`checks`]) and what becomes of that - issues
//! ([`reconciler`]), alerts and cases ([`issue_alerts`], [`integrations`]), groups of one cause
//! ([`grouper`]) - where the data goes ([`flows`]) and who reaches it ([`access`],
//! [`identities`]).
//!
//! What a store holds is sampled by [`content_scan`]. OneUptime AI works on its issues ([`ai`]).
//! Whether a security case's data exposure was a breach - its window, who read it, whose data
//! it was and what the law may ask - is worked out by [`exposure`].
//!
//! [`executor`] runs the jobs; [`schedules`] and [`jobs`] decide and queue them.

pub mod access;
pub mod ai;
pub mod checks;
pub mod content_scan;
pub mod declared_store_record;
pub mod declared_stores;
pub mod discovery;
pub mod evaluator;
pub mod executor;
pub mod exposure;
pub mod feed;
pub mod flows;
pub mod grouper;
pub mod grouping;
pub mod identities;
pub mod integrations;
pub mod issue_alerts;
pub mod jobs;
pub mod kinds;
pub mod overview;
pub mod posture;
pub mod reconciler;
pub mod resolution;
pub mod risk;
pub mod routes;
pub mod row_changes;
pub mod scan_now;
pub mod schedules;
pub mod search_connection;
pub mod settings;
pub mod similar_findings;
pub mod store;
