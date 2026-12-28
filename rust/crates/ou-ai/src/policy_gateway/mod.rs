//! OneUptime's policy gateway (Node's `PolicyGatewayService`, `PolicyGatewayEvaluator` and
//! `Types/Policy/PolicyGateway`): what is asked before OneUptime AI changes anything - may it go
//! ahead, does it need a person's approval first (one, or two distinct people), or never.
//!
//! The answer is the most restrictive of everything that applies: deny over two-person approval
//! over approval over allow. It weighs the action's risk tier; the hard safety rules of a
//! mutating action (a protected or default branch is never written directly; CI workflows,
//! Terraform, secrets and keys need two people; protected namespaces and environments need one
//! or two); the change freezes in force - an ongoing scheduled maintenance event, an open
//! critical incident, the SLO error budget of the services or repository the change is to,
//! frozen or burning fast ([`crate::slo_budget`]) - which a reliability fix is exempt from; the
//! project's "Require two approvals for riskier fixes"; and any rules a caller brings. Anything
//! malformed, and any state that cannot be read, is a refusal: it fails closed. Every decision
//! is kept in a tamper-evident chain per project and logged.
//!
//! Asked before a fix a person starts outside Code is offered or queued
//! ([`crate::code_fix::start_gate`]), as Node's `CodeFixStartGate` asked it.

pub mod evaluator;
pub mod service;
pub mod types;

#[cfg(test)]
mod tests;

pub use evaluator::{evaluate, match_policy_glob, normalize_policy_file_path};
pub use service::{compute_decision_digest, verify_audit_chain, PolicyGateway};
