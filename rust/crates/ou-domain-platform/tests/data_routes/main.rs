//! Data Observability's routes, asked over HTTP by a signed-in person - or a project's API key -
//! of a platform on a database copied from Node's baseline, running the hooks the server
//! registers: what each answers the dashboard, and what it leaves behind.

#[path = "../common/mod.rs"]
mod common;

mod ai_docs_types;
mod ai_input;
mod ai_limits_unread;
mod ai_proposals;
mod alert_explanation;
mod alert_investigation;
mod alerts;
mod answers_to_ai;
mod bi;
mod change_made_without_asking;
mod check_from_sentence;
mod checks_and_badges;
mod circuit_breaker;
mod cloud_reads_and_scans;
mod compliance;
mod data_security;
mod data_security_actions;
mod data_security_api_keys;
mod data_security_coverage_c3;
mod data_security_coverage_c3b;
mod data_security_coverage_c3c;
mod data_security_coverage_c3d;
mod data_security_coverage_c3e;
mod data_security_coverage_c3f;
mod data_security_coverage_c3g;
mod data_security_from_ask_ai;
mod exposure;
mod issue_dismissals;
mod issue_group_ai;
mod issue_groups;
mod lineage;
mod one_answer;
mod pages;
mod products;
mod reach;
mod reconciliations;
mod records;
mod response_and_containment;
mod saves;
mod stores;
mod suggestion_dismissals;
mod support;
mod table_page;
mod telemetry_fixes_in_turn;
mod telemetry_proof_and_leaks;
mod trial_without_a_card;
