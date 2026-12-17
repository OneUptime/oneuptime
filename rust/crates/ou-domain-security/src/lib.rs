//! The Security product's responses, over what `ou-domain-platform` detects and records: the
//! playbooks that respond to a case ([`playbook`]), and what each of a case's detections matched
//! ([`case_matches`]).
//!
//! The server registers its jobs ([`register_executors`]) and model hooks
//! ([`register_model_hooks`]) after `ou-domain-platform`'s.

pub mod case_matches;
pub mod executors;
pub mod incidents;
pub mod playbook;

pub use executors::register_executors;

use ou_db_pg::{HookRegistryError, PgHookRegistry};
use sqlx::PgPool;
use std::sync::Arc;

/// Registers the hooks of the tables of the security responses into `registry`, over the
/// database `pool`.
///
/// # Errors
///
/// When a table's hooks are registered already.
pub fn register_model_hooks(
    registry: &mut PgHookRegistry,
    pool: Option<PgPool>,
) -> Result<(), HookRegistryError> {
    registry.register(
        "SecurityPlaybookRun",
        Arc::new(playbook::run_hooks::SecurityPlaybookRunHooks::new(pool)),
    )
}
