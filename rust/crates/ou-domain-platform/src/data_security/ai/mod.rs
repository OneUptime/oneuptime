//! OneUptime AI's work in Data Security (Node's `Server/Utils/AI/DataSecurity` at `9d77202ce4e`).
//!
//! Every new or reopened issue is worked on as the project's AI switches and its Data Security AI
//! rules say ([`engine`]): OneUptime AI's analysis of it ([`analysis`]) - written from what
//! OneUptime's own records say ([`dossier`], [`input`]), asked in OneUptime's words ([`prompt`])
//! through the one Data Security call ([`call`]), read strictly ([`strict_answer`]) and held to
//! its facts ([`facts`]) - and one record of what each kind of work did, or why it did nothing
//! ([`decision`]). The store's owners' email waits for it, and carries what each owner may read
//! of it ([`owner_notice`], [`reader`]).
//!
//! OneUptime AI proposes owners for a store that has none, and the owner rules several stores'
//! owners share ([`owners`]), each change recorded as a proposal ([`proposals`]) a person
//! approves, dismisses or undoes ([`proposal_actions`], [`proposal_routes`], [`approval_steps`]).
//! One whose change was started and never said what came of it is ended (`unfinished`).
//!
//! OneUptime AI names each group of issues one mistake made, from its facts only
//! ([`group_naming`], [`group_names`]).
//!
//! A compliance draft - an exposure's write-up among them - is written from facts made once and
//! kept with it ([`compliance_fact_list`], [`exposure_facts`]).
//!
//! What OneUptime AI is sent for an issue is shown to the team ([`ai_input`]): the analysis'
//! input, and what Fix with AI asks the coding agent ([`fix_request`], [`check_commands`]).
//!
//! [`executor`] runs the jobs; [`jobs`] queues the owners' work.

pub mod ai_input;
pub mod analysis;
pub mod approval_steps;
pub mod audit_evidence;
pub mod call;
pub mod check_commands;
pub mod check_texts;
pub mod compliance_fact_list;
pub mod compliance_input;
pub mod containment_notice;
pub mod data;
pub mod data_type_action;
pub mod data_types;
pub mod decision;
pub mod dossier;
pub mod engine;
pub mod executor;
pub mod exposure_facts;
pub mod facts;
pub mod field_suggestion;
pub mod finding_verdicts;
pub mod fix_request;
pub mod group_fix_actions;
pub mod group_fix_proof;
pub mod group_names;
pub mod group_naming;
pub mod group_prompt;
pub mod group_proposals;
pub mod group_timelines;
pub mod impact_assessment;
pub mod input;
pub mod instruction_like;
pub mod jobs;
pub mod owner_notice;
pub mod owners;
pub mod plan;
pub mod prompt;
pub mod proposal_actions;
pub mod proposal_routes;
pub mod proposals;
pub mod reader;
pub mod record_dossier;
pub mod record_draft;
pub mod rule_match;
pub mod scan_tuning;
pub mod scrub_action;
pub mod scrub_plan;
pub mod scrub_writer;
mod shared_document;
pub mod strict_answer;
pub mod telemetry_fix_prompt;
pub mod telemetry_fixes;
mod unfinished;
