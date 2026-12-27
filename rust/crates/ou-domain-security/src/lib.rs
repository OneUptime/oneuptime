//! The Security product's responses, over what `ou-domain-platform` detects and records: the
//! playbooks that respond to a case ([`playbook`]) and the automatic response policies' decisions
//! ([`automatic_response`]), run by the jobs of [`executors`].
//!
//! The server registers its jobs ([`register_executors_with_code_tasks`]) and model hooks
//! ([`register_model_hooks`]) after `ou-domain-platform`'s.

pub mod automatic_response;
pub mod executors;
pub mod playbook;

#[cfg(any(test, feature = "testkit"))]
pub use executors::register_executors;
pub use executors::register_executors_with_code_tasks;

use ou_db_pg::workspace_messaging::WorkspaceMessaging;
use ou_db_pg::{HookRegistryError, PgHookRegistry};
use sqlx::PgPool;
use std::sync::Arc;

/// Registers the hooks of the tables of the security responses into `registry`, over the
/// database `pool`, with `messaging` posting in the workspaces.
///
/// # Errors
///
/// When a table's hooks are registered already.
pub fn register_model_hooks(
    registry: &mut PgHookRegistry,
    pool: Option<PgPool>,
    messaging: Arc<dyn WorkspaceMessaging>,
) -> Result<(), HookRegistryError> {
    registry.register(
        "SecurityPlaybookRun",
        Arc::new(playbook::run_hooks::SecurityPlaybookRunHooks::new(
            pool, messaging,
        )),
    )
}
