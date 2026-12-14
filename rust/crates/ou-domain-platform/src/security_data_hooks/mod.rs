//! The model hooks of the platform's security and data tables: each table's writes through
//! `PgService` store, refuse, queue and record what Node's service of it does.
//!
//! - `SecurityBlock` (`SecurityBlockService`): [`security_block`], with the blocklist's rules
//!   ([`security_block_rules`], [`security_block_indicator`], [`network_address_block`]), its
//!   case timeline lines ([`security_block_timeline`], [`security_case_feed`],
//!   [`security_case_step_checks`]) and its reconciles ([`security_blocklist_jobs`]).
//! - `SecurityAutomaticResponsePolicy` (`SecurityAutomaticResponsePolicyService`):
//!   [`security_automatic_response_policy`].

mod common;
pub mod network_address_block;
pub mod security_automatic_response_policy;
pub mod security_block;
pub mod security_block_indicator;
pub mod security_block_rules;
pub mod security_block_timeline;
pub mod security_blocklist_jobs;
pub mod security_case_feed;
pub mod security_case_step_checks;

pub use common::SecurityDataHookDeps;

use ou_db_pg::{HookRegistryError, PgHookRegistry};
use security_automatic_response_policy::SecurityAutomaticResponsePolicyHooks;
use security_block::{SecurityBlockHooks, UnreadBlockTargets};
use std::sync::Arc;

/// Registers the hooks of the platform's security and data tables into `registry`, reaching
/// `deps`.
pub fn register_model_hooks(
    registry: &mut PgHookRegistry,
    deps: &SecurityDataHookDeps,
) -> Result<(), HookRegistryError> {
    let targets = Arc::new(UnreadBlockTargets);
    let block = SecurityBlockHooks::new(deps.clone(), targets);
    registry.register("SecurityBlock", Arc::new(block))?;
    registry.register(
        "SecurityAutomaticResponsePolicy",
        Arc::new(SecurityAutomaticResponsePolicyHooks),
    )?;
    Ok(())
}
