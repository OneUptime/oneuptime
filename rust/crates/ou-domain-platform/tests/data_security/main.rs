//! Data Security's discovery and evaluation, as Node's do them: its rules against what Node's
//! own answer (`node_rules.json`), and each job against a real PostgreSQL holding the Node
//! release's schema (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

mod ai;
mod ai_docs_types;
mod closed_issues;
mod cloud_responses;
mod dataset_scans;
mod discovery;
mod entity_criticality;
mod evaluation;
mod flows;
mod found_lately;
mod given_names;
mod group_naming;
mod grouping;
mod kept_passwords;
mod masked_samples;
mod opened_issues;
mod owners;
mod partial_jobs_live;
mod probe_scans;
mod production_review;
mod pure_units;
mod registry;
mod rules;
#[path = "../common/started_workflows.rs"]
mod started_workflows;
mod store_workflows;
mod support;
mod unread_configuration;
mod ways_in;
mod worse_issues;
