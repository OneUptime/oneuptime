//! One change of a project's tree of network sites at a time (Node's
//! `NetworkSiteHierarchyLock`).
//!
//! Where a site may be, and which type may be above which, is checked against the tree as it
//! stands, and a site that moves takes the sites below it along. A change made in between would
//! have been checked against a tree that is no more, or would keep the place it had before.

use super::hooks::json_uuid_field;
use super::*;
use ou_jobs::lock::SharedLock;
use std::collections::BTreeSet;
use std::time::Duration;

/// How long a change waits for those before it.
const LONGEST_WAIT: Duration = Duration::from_secs(15);

const BUSY_MESSAGE: &str = "Other changes to this project's network sites are still being saved. Please try again in a moment.";

/// The turn of a change of the tree, which the changes after it wait for. It ends with
/// [`Self::end`], and with a change that was refused, once it is dropped.
#[derive(Debug, Default)]
pub(crate) struct SiteTreeTurn(Vec<SharedLock>);

impl SiteTreeTurn {
    /// Waits until no other change of the trees of `projects` is under way.
    pub(crate) async fn wait_for(pool: &PgPool, projects: BTreeSet<Uuid>) -> Result<Self, DbError> {
        let mut turn = Self::default();
        // In the set's order, so that two changes of the same projects never wait for each other.
        for project in projects {
            let name = format!("network-site-tree:{project}");
            let lock = SharedLock::wait_for(pool, &name, LONGEST_WAIT)
                .await
                .map_err(|error| DbError::Database(error.to_string()))?;
            let lock = lock.ok_or_else(|| DbError::Conflict(BUSY_MESSAGE.to_string()))?;
            turn.0.push(lock);
        }
        Ok(turn)
    }

    /// The turn of a create.
    pub(crate) async fn of_create(
        ctx: HookContext<'_>,
        create_by: &CreateBy,
    ) -> Result<Self, DbError> {
        let tenant = create_by.props.normalized_tenant_id();
        let project = tenant
            .and_then(|id| Uuid::parse_str(&id).ok())
            .or_else(|| json_uuid_field(&create_by.data, "projectId"));
        Self::of(ctx, project.into_iter().collect()).await
    }

    /// The turn of an update. Its rows are to be read once this has returned: the change before
    /// it may have written them.
    pub(crate) async fn of_update(
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<Self, DbError> {
        let select = Map::from_iter([("projectId".to_string(), Value::Bool(true))]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;
        Self::of_rows(ctx, &rows).await
    }

    /// The turn of a write of `rows`, which were read with their project.
    pub(crate) async fn of_rows(ctx: HookContext<'_>, rows: &[PgRow]) -> Result<Self, DbError> {
        let projects = rows
            .iter()
            .filter_map(|row| json_uuid_field(row, "projectId"));
        Self::of(ctx, projects.collect()).await
    }

    async fn of(ctx: HookContext<'_>, projects: BTreeSet<Uuid>) -> Result<Self, DbError> {
        match ctx.service.primary_pool() {
            Some(pool) => Self::wait_for(pool, projects).await,
            None => Ok(Self::default()),
        }
    }

    /// Lets the next change go ahead.
    pub(crate) async fn end(self) {
        for lock in self.0 {
            lock.release().await;
        }
    }

    /// [`Self::end`], of the turn that the hook before a write carried forward.
    pub(crate) async fn end_carried(carried: &mut CarryForward) {
        if let Some(turn) = carried.take::<Self>() {
            turn.end().await;
        }
    }
}
