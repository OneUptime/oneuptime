//! The data checks that alert through a monitor follow its alerts (Node's `DataCheckHealthSync`).
//!
//! A check fails while an alert of its monitor is open that everybody may see, and keeps how it
//! stands ([`ou_db_pg::data_check_health`]): Checks lists the failing ones first by it, and the
//! workflows that wait for a check to fail start by it. So that is worked out again as soon as an
//! alert opens, moves to another state or monitor, is made private or public, or is deleted, and
//! when the monitor itself is. Alerts that move along with others run no hook of their own: whoever
//! moves them asks for it (`announce_moves`). An alert is open while its state stands above the
//! resolved one in the project's list, so a state that takes another place there, or goes, does it
//! too.
//!
//! Nothing here fails the write of an alert, a monitor or a state.

use super::{columns, id_of, IncidentsHookDeps};
use async_trait::async_trait;
use ou_db_pg::data_check_health::{
    checks_of_monitors, refresh_checks, refresh_checks_of_alert_states, refresh_checks_of_alerts,
};
use ou_db_pg::relation_id::is_present;
use ou_db_pg::{
    CarryForward, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps, ModelHooks,
    MovedRow, OnDelete, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// What says of an alert whether it is open, and whether everybody may see it.
const OPEN_TO_EVERYBODY_KEYS: [&str; 3] = ["currentAlertStateId", "currentAlertState", "isPrivate"];

/// An alert's two names of its monitor, the ID column first.
const MONITOR_KEYS: [&str; 2] = ["monitorId", "monitor"];

/// What says of an alert state whether an alert in it is open.
const STATE_KEYS: [&str; 2] = ["order", "isResolvedState"];

/// Registers the hooks. Without a database of their own there is nothing for them to do.
pub(super) fn register(
    registry: &mut PgHookRegistry,
    deps: &IncidentsHookDeps,
) -> Result<(), HookRegistryError> {
    let Some(pool) = &deps.postgres else {
        return Ok(());
    };
    for (table, monitor_column) in [("Alert", "monitorId"), ("Monitor", "_id")] {
        let hooks = ChecksFollow {
            pool: pool.clone(),
            monitor_column,
        };
        registry.register_additional(table, Arc::new(hooks))?;
    }
    registry.register_additional("AlertState", Arc::new(ChecksFollowStates(pool.clone())))
}

/// The hook of alerts, and of the monitors that raise them.
struct ChecksFollow {
    pool: PgPool,
    /// Where a row of the table names the monitor that checks alert through.
    monitor_column: &'static str,
}

/// The checks that alert through the monitors of rows, read before a write after which the rows do
/// not say any more which monitors those were.
#[derive(Debug)]
struct ChecksBefore(Vec<Uuid>);

impl ChecksFollow {
    async fn checks_of(&self, rows: &[PgRow]) -> CarryForward {
        let monitors: Vec<Uuid> = rows
            .iter()
            .filter_map(|row| id_of(row, self.monitor_column).parse().ok())
            .collect();
        CarryForward::new(ChecksBefore(
            checks_of_monitors(&self.pool, &monitors).await,
        ))
    }

    /// Has the checks follow that were read before the write.
    async fn follow(&self, carried: &mut CarryForward) {
        if let Some(ChecksBefore(checks)) = carried.take() {
            refresh_checks(&self.pool, &checks, None).await;
        }
    }
}

#[async_trait]
impl ModelHooks for ChecksFollow {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !is_present(&update_by.data, &MONITOR_KEYS) {
            return Ok(OnUpdate::new(update_by));
        }
        let select = columns(&["_id", self.monitor_column]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let checks = self.checks_of(&rows).await;
        Ok(OnUpdate::with_carry_forward(update_by, checks))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let written = &on_update.update_by.data;
        if is_present(written, &OPEN_TO_EVERYBODY_KEYS) || is_present(written, &MONITOR_KEYS) {
            refresh_checks_of_alerts(&self.pool, updated_ids).await;
        }
        self.follow(&mut on_update.carry_forward).await;
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = columns(&["_id", self.monitor_column]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let checks = self.checks_of(&rows).await;
        Ok(OnDelete::with_carry_forward(delete_by, checks))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.follow(&mut on_delete.carry_forward).await;
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.follow(&mut on_delete.carry_forward).await;
        Ok(())
    }
}

/// The hook of alert states.
struct ChecksFollowStates(PgPool);

#[async_trait]
impl ModelHooks for ChecksFollowStates {
    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if is_present(&on_update.update_by.data, &STATE_KEYS) {
            refresh_checks_of_alert_states(&self.0, updated_ids).await;
        }
        Ok(())
    }

    async fn on_move_in_list_success(
        &self,
        _ctx: HookContext<'_>,
        row: &PgRow,
        _changed_rows: &[MovedRow],
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        let moved: Option<Uuid> = id_of(row, "_id").parse().ok();
        refresh_checks_of_alert_states(&self.0, moved.as_slice()).await;
        Ok(())
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        refresh_checks_of_alert_states(&self.0, deleted_ids).await;
        Ok(())
    }
}
