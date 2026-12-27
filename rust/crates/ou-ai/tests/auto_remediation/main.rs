//! The jobs over the fixes OneUptime AI proposes and makes (`ou_ai::auto_remediation`, #14507),
//! and over how much it may do without asking (`ou_ai::adaptive_autonomy`),
//! over a PostgreSQL database of each test's own: the fixes are made by the rule engine where
//! it makes them, and what is checked is what a person sees: the fix, its incident's or
//! alert's feed, and the messages its channels get.

mod ai_logs;
mod approval;
mod approved_rollback;
mod autonomy;
mod chat_approvals;
mod cloud_rounds;
mod code_repositories;
mod command_rounds;
mod commands;
mod commands_of_a_fix;
mod decide_again;
mod decision_card;
mod decisions;
mod fix_card;
mod lasting_fix;
mod mcp_round;
mod next_round;
mod openstack_workflow_fix;
mod plan;
mod provider_parameters;
mod queue;
mod readers;
mod recent_changes;
mod rollback_rules;
mod rounds;
mod service;
mod shell_policy;
mod signals;
mod stopped_kubectl;
mod stranded;
mod support;
mod track_records;
mod try_again;
mod verifier;
