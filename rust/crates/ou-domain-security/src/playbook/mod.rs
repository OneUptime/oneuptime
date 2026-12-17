//! Security playbooks (`Server/Utils/SecurityPlaybook`): the steps that respond to a case - tell
//! people, look things up, contain an attacker - run by themselves when a case opens or by a
//! person from the case, what disrupts somebody waiting for approval.

pub mod action;
pub mod actions;
pub mod address_blocks;
pub mod approvals;
pub mod condition;
pub mod engine;
pub mod hold;
pub mod lines;
pub mod one_step;
pub mod result;
pub mod run_hooks;
pub mod step;
pub mod targets;
pub mod webhook;
