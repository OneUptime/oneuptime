//! Data Security's work, one project or store at a time (Node's `Server/Utils/DataSecurity` at
//! `9d77202ce4e`): the stores a project has ([`discovery`], [`declared_stores`]), what its
//! checks say of them ([`evaluator`], [`checks`]) and what becomes of that - issues
//! ([`reconciler`]), alerts and cases ([`issue_alerts`], [`integrations`]), groups of one cause
//! ([`grouper`], as each reader reads them: [`issue_groups`]) - where the data goes ([`flows`])
//! and who reaches it ([`access`], [`identities`]).
//!
//! What a store holds is sampled by [`content_scan`]. OneUptime AI works on its issues ([`ai`]).
//! Whether a security case's data exposure was a breach - its window, who read it, whose data
//! it was and what the law may ask - is worked out by [`exposure`].
//!
//! The GDPR record of processing ([`record_of_processing`], [`record_reader`],
//! [`record_writer`]) is read from the stores and the facts kept beside their drafts
//! ([`compliance_facts`]), with where their data goes ([`cloud_region_country`]), how long
//! telemetry is kept ([`store_telemetry_retention`]), whether a store needs an impact assessment
//! ([`impact_assessment`]) and who may change it ([`store_change_access`]). What OneUptime AI drafts of
//! them is held to those facts before it is kept ([`held_text`]).
//!
//! Each framework is scored over the stores in its scope ([`compliance`]), on the project's
//! Compliance page and on the pages of the resources the stores are on, less what those resources
//! turned off ([`resource_compliance`]).
//!
//! What the cloud's activity log says of a change to a sensitive store - made public, its snapshot
//! shared, its encryption taken off - is told to Security Events ([`change_signals`]). What is found
//! about a sensitive store counts for more in its risk score ([`entity_criticality`]). What is found
//! out about a store is written on its row through [`store_row`], which starts the workflows that
//! wait for it.
//!
//! [`executor`] runs the jobs; [`schedules`] and [`jobs`] decide and queue them.

pub mod access;
pub mod actions;
pub mod ai;
pub mod ask_ai_reads;
pub mod audit_evidence;
pub mod audit_evidence_reader;
mod change_signals;
pub mod checks;
pub mod cloud;
pub mod cloud_region_country;
pub mod code_fix;
pub mod code_task;
pub mod compliance;
pub mod compliance_facts;
pub mod content_scan;
pub mod data_type_candidates;
pub mod data_type_proposal;
pub mod data_type_proving;
pub mod declared_store_record;
pub mod declared_stores;
pub mod discovery;
pub(crate) mod entity_criticality;
pub mod evaluator;
pub mod executor;
pub mod exposure;
pub mod feed;
pub mod field_suggestion_state;
pub mod finding_verdict;
mod fingerprints;
pub mod fix_not_applied_notice;
pub mod fix_pull_requests;
pub mod fix_verification;
pub mod flows;
pub mod group_fix;
pub mod grouper;
pub mod grouping;
pub mod held_text;
pub mod identities;
pub mod impact_assessment;
pub mod integrations;
pub mod issue_ai_routes;
pub mod issue_alerts;
pub mod issue_groups;
pub mod issue_resolutions;
pub mod jobs;
pub mod kinds;
pub mod linked_fixes;
pub mod opened_issues;
pub mod overview;
pub mod posture;
pub mod reconciler;
pub mod record_of_processing;
pub mod record_reader;
pub mod record_writer;
pub mod resolution;
pub mod resource_compliance;
pub mod response;
pub mod risk;
pub mod routes;
pub mod row_changes;
pub mod rum_session_places;
pub mod scan_now;
pub mod schedules;
pub mod search_connection;
pub mod settings;
pub mod similar_findings;
pub mod store;
pub mod store_change_access;
pub(crate) mod store_row;
pub mod store_telemetry_retention;
pub mod telemetry;
pub mod telemetry_scrub_coverage;
pub mod telemetry_scrub_target;

pub use ou_telemetry::scrub_pattern_of_data_type;
