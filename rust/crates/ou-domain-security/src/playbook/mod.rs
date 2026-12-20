//! Security playbooks (`Server/Utils/SecurityPlaybook`): the steps that respond to a case, run by
//! themselves when a case opens or by a person from the case ([`engine`]), each step as
//! [`actions`] takes it.

pub mod action;
pub mod actions;
pub mod address_blocks;
pub mod approvals;
pub mod automate;
pub mod condition;
pub mod containment;
pub mod data_store_response;
pub mod engine;
pub mod escalate;
pub mod investigate;
pub mod lines;
pub mod notify;
pub mod one_step;
pub mod respond;
pub mod result;
pub mod run_hooks;
pub mod step;
pub mod targets;
