//! The hooks of the workflow models whose records the dashboard lists and edits through the
//! generic API, as Node's services override them:
//!
//! - `WorkflowVariable` (`WorkflowVariableService`): see [`WorkflowVariableHooks`].
//! - `Workflow`, composed after `ou-model-hooks`' own: who may change, delete and read the
//!   trigger keys of a workflow that runs with more than the default permissions
//!   (`holdRunAsToItsHolders`): see [`WorkflowRunAsHooks`].
//!   And the schedule of a saved workflow is checked.
//! - `CustomRole`, before `ou-model-hooks`' hooks of the permissions a role gives: what the
//!   workflows that run as a deleted role run as instead (`WorkflowsOfDeletedRoles`).
//!
//! [`register_model_hooks`] registers them, with what they need ([`WorkflowHookDeps`]), into
//! the registry the server hands every `PgService`.

mod deleted_roles;
mod notice;
mod run_as_holders;
mod schedules;
mod variable;

use std::sync::Arc;

use ou_db_pg::{find_table, DbError, HookRegistryError, PgHookRegistry, PgRow};
use ou_schema_ir::PgTableDescriptor;
use sqlx::PgPool;

use deleted_roles::DeletedRoleHooks;
use schedules::WorkflowScheduleHooks;

pub use notice::{ClusterKeySource, WorkflowServiceNotice};
pub use run_as_holders::{WorkflowRunAsHooks, RUN_AS_ONE_WORKFLOW_PROBLEM};
pub(crate) use variable::{assert_may_write_global_variables, GLOBAL_UPDATE_PERMISSIONS};
pub use variable::{
    WorkflowVariableHooks, GLOBAL_VARIABLE_REFUSED_MESSAGE, OAUTH2_COLUMNS,
    OAUTH2_EDITABLE_SETTINGS_COLUMNS,
};

/// What the workflow models' hooks need beside the service a write runs through: the app's
/// database, for the columns Node writes without hooks (`updateColumnsByIdWithoutHooks`) and
/// the names it compares as Node compares them, and the workflow service's notices.
#[derive(Debug, Clone)]
pub struct WorkflowHookDeps {
    pool: PgPool,
    notice: Arc<WorkflowServiceNotice>,
}

impl WorkflowHookDeps {
    /// The hooks' needs: the app's database `pool`, and `notice` to tell the workflow service
    /// a workflow changed.
    pub fn new(pool: PgPool, notice: WorkflowServiceNotice) -> Self {
        Self {
            pool,
            notice: Arc::new(notice),
        }
    }
}

/// Registers the workflow models' hooks, with `deps`, into `registry`.
pub fn register_model_hooks(
    registry: &mut PgHookRegistry,
    deps: &WorkflowHookDeps,
) -> Result<(), HookRegistryError> {
    registry.register(
        "WorkflowVariable",
        Arc::new(WorkflowVariableHooks::new(deps.clone())),
    )?;
    registry.register("CustomRole", Arc::new(DeletedRoleHooks))?;
    // After `ou-model-hooks`' `WorkflowHooks`, which own the table and tidy what a write sends.
    registry.register_additional("Workflow", Arc::new(WorkflowRunAsHooks::new()))?;
    registry.register_additional(
        "Workflow",
        Arc::new(WorkflowScheduleHooks::new(deps.clone())),
    )
}

/// The id a row holds in `column`.
fn id_in(row: &PgRow, column: &str) -> Option<String> {
    row.get(column).and_then(ou_db_pg::relation_id::read)
}

/// The table `name`, which the schema has.
fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    find_table(name).ok_or(DbError::Database(format!("{name} is not in the schema")))
}
