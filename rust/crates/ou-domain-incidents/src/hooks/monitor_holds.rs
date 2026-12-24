//! The monitors an incident or a maintenance event holds follow an edit of it
//! (`IncidentService` and `ScheduledMaintenanceService`'s update hooks), an event's follow the
//! delete of one of its states, and a monitor follows its own switches
//! (`MonitorService.onUpdateSuccess`): what each edit means for the monitors is
//! [`crate::monitor_pause`]'s.
//!
//! The edit is saved by the time its monitors are worked out, so what fails then is logged and
//! never turned into the edit's failure.

use super::{columns, id_of, refuse, IncidentsHookDeps};
use crate::monitor_pause::{
    apply_event_edit, apply_incident_edit, hold_again_if_going_on, read_event, read_incident,
    sync_monitors, EventHold, IncidentHold, MonitorEdit,
};
use crate::state::DomainError;
use async_trait::async_trait;
use ou_db_pg::relation_id::{is_present, read_consistent};
use ou_db_pg::{
    CarryForward, DbError, DeleteBy, HookContext, HookRegistryError, ModelHooks, OnDelete,
    OnUpdate, PgHookRegistry, UpdateBy,
};
use serde_json::Value;
use sqlx::PgPool;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// The status a record puts its monitors in, as a write names it.
const MONITOR_STATUS_KEYS: [&str; 2] = ["changeMonitorStatusToId", "changeMonitorStatusTo"];

/// What a change to an event's status gets once the event has started: its monitors were moved
/// by the one it held, and would not follow another.
pub const MONITOR_STATUS_LOCKED_AFTER_START_MESSAGE: &str =
    "Change Monitor Status to can no longer be changed: this event has already started.";

/// Registers the hooks of an incident's and a maintenance event's edits, and of the delete of an
/// event's state. Without a database of their own to read there is nothing for them to do.
pub(super) fn register(
    registry: &mut PgHookRegistry,
    deps: &IncidentsHookDeps,
) -> Result<(), HookRegistryError> {
    let Some(pool) = &deps.postgres else {
        return Ok(());
    };
    registry.register_additional("Incident", Arc::new(IncidentEditHooks(pool.clone())))?;
    registry.register_additional(
        "ScheduledMaintenance",
        Arc::new(EventEditHooks(pool.clone())),
    )?;
    registry.register_additional(
        "ScheduledMaintenanceStateTimeline",
        Arc::new(EventStateHooks(pool.clone())),
    )
}

/// Registers the hooks that pause or resume a monitor whose own switches changed. After those
/// that mark monitoring turned off or on on its status timeline: a monitor turned back on while
/// an incident pauses it is marked as counting again, then as paused.
pub fn register_monitor_pause_hooks(
    registry: &mut PgHookRegistry,
    pool: &PgPool,
) -> Result<(), HookRegistryError> {
    registry.register_additional("Monitor", Arc::new(MonitorSwitchHooks(pool.clone())))
}

fn unread(error: DomainError) -> DbError {
    DbError::Database(error.to_string())
}

/// What an update writes of the monitors/sites its record holds.
fn edit_of(update_by: &UpdateBy) -> MonitorEdit {
    let data = &update_by.data;
    MonitorEdit {
        monitors: data.contains_key("monitors")
            || update_by
                .list_changes
                .as_ref()
                .is_some_and(|lists| lists.contains_key("monitors")),
        network_sites: data.contains_key("networkSites")
            || update_by
                .list_changes
                .as_ref()
                .is_some_and(|lists| lists.contains_key("networkSites")),
        status: is_present(data, &MONITOR_STATUS_KEYS),
        pause: data.contains_key("pauseMonitoring"),
    }
}

/// The records an update is about to write, as (id, project), with the update held to them.
async fn records_of(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<Vec<(Uuid, Uuid)>, DbError> {
    let select = columns(&["_id", "projectId"]);
    let rows = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let id = Uuid::parse_str(&id_of(row, "_id")).ok()?;
            let project = Uuid::parse_str(&id_of(row, "projectId")).ok()?;
            Some((id, project))
        })
        .collect())
}

/// What each record held before an update, by its id, with its project.
struct HeldBefore<T> {
    edit: MonitorEdit,
    records: Vec<(Uuid, Uuid, T)>,
}

impl<T> HeldBefore<T> {
    /// The records the update wrote.
    fn written<'a>(&'a self, updated_ids: &'a [Uuid]) -> impl Iterator<Item = &'a (Uuid, Uuid, T)> {
        self.records
            .iter()
            .filter(|(id, ..)| updated_ids.contains(id))
    }
}

/// `Incident`'s update hooks for its monitors.
#[derive(Debug)]
struct IncidentEditHooks(PgPool);

#[async_trait]
impl ModelHooks for IncidentEditHooks {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let edit = edit_of(&update_by);
        if edit == MonitorEdit::default() {
            return Ok(OnUpdate::new(update_by));
        }
        // Two names of the status that disagree are refused before anything is written.
        read_consistent(&update_by.data, &MONITOR_STATUS_KEYS, "Monitor Status")?;
        let mut records = Vec::new();
        for (id, project) in records_of(ctx, &mut update_by).await? {
            let before = read_incident(&self.0, project, id).await.map_err(unread)?;
            records.extend(before.map(|before| (id, project, before)));
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(HeldBefore { edit, records }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(held) = on_update.carry_forward.take::<HeldBefore<IncidentHold>>() else {
            return Ok(());
        };
        let by = &on_update.update_by.props;
        for (id, project, before) in held.written(updated_ids) {
            let (pool, edit) = (&self.0, held.edit);
            let applied =
                apply_incident_edit(ctx.service, pool, *project, *id, before, edit, by).await;
            if let Err(error) = applied {
                tracing::error!(
                    project_id = %project,
                    incident_id = %id,
                    error = %error,
                    "Pausing or resuming the incident's monitors failed in IncidentService.onUpdateSuccess"
                );
            }
        }
        Ok(())
    }
}

/// `ScheduledMaintenance`'s update hooks for its monitors.
#[derive(Debug)]
struct EventEditHooks(PgPool);

#[async_trait]
impl ModelHooks for EventEditHooks {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let edit = edit_of(&update_by);
        if !edit.monitors && !edit.network_sites && !edit.status {
            return Ok(OnUpdate::new(update_by));
        }
        let status = read_consistent(&update_by.data, &MONITOR_STATUS_KEYS, "Monitor Status")?
            .and_then(|status| Uuid::parse_str(&status).ok());
        let mut records = Vec::new();
        for (id, project) in records_of(ctx, &mut update_by).await? {
            let Some(before) = read_event(&self.0, project, id).await.map_err(unread)? else {
                continue;
            };
            // Sending back the status the event holds already is no change.
            if edit.status && before.has_started && before.status_id != status {
                return refuse(MONITOR_STATUS_LOCKED_AFTER_START_MESSAGE);
            }
            records.push((id, project, before));
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(HeldBefore { edit, records }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(held) = on_update.carry_forward.take::<HeldBefore<EventHold>>() else {
            return Ok(());
        };
        for (id, project, before) in held.written(updated_ids) {
            let applied =
                apply_event_edit(ctx.service, &self.0, *project, *id, before, held.edit).await;
            if let Err(error) = applied {
                tracing::error!(
                    project_id = %project,
                    scheduled_maintenance_id = %id,
                    error = %error,
                    "ScheduledMaintenanceService.onUpdateSuccess: could not apply the edit of the monitors of scheduled maintenance {id}; the update itself is saved."
                );
            }
        }
        Ok(())
    }
}

/// `ScheduledMaintenanceStateTimeline`'s delete hooks for the monitors of the event. They run after
/// the timeline's own, which put the event in the state it has then.
#[derive(Debug)]
struct EventStateHooks(PgPool);

/// The event of a state that is deleted, as it was before.
struct EventBefore {
    event: Uuid,
    project: Uuid,
    held: EventHold,
}

#[async_trait]
impl ModelHooks for EventStateHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = columns(&["_id", "projectId", "scheduledMaintenanceId"]);
        let state = ctx
            .service
            .find_one_row_and_hold_delete_to_it(ctx.table, &mut delete_by, &select)
            .await?
            .row
            .unwrap_or_default();
        let (Ok(event), Ok(project)) = (
            Uuid::parse_str(&id_of(&state, "scheduledMaintenanceId")),
            Uuid::parse_str(&id_of(&state, "projectId")),
        ) else {
            return Ok(OnDelete::new(delete_by));
        };
        let held = read_event(&self.0, project, event).await.map_err(unread)?;
        let before = held.map(|held| EventBefore {
            event,
            project,
            held,
        });
        Ok(OnDelete::with_carry_forward(
            delete_by,
            before.map(CarryForward::new).unwrap_or_default(),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(before) = on_delete.carry_forward.take::<EventBefore>() else {
            return Ok(());
        };
        if deleted_ids.is_empty() {
            return Ok(());
        }
        let EventBefore {
            event,
            project,
            held,
        } = before;
        let held_again = hold_again_if_going_on(ctx.service, &self.0, project, event, &held).await;
        if let Err(error) = held_again {
            tracing::error!(
                project_id = %project,
                scheduled_maintenance_id = %event,
                error = %error,
                "Pausing the monitors of a maintenance event that is in progress again failed; a job pauses them soon."
            );
        }
        Ok(())
    }
}

/// `Monitor`'s update hooks for Keep monitoring during incidents, and for monitoring turned
/// back on.
#[derive(Debug)]
struct MonitorSwitchHooks(PgPool);

/// The monitors an update may pause or resume, by their projects.
struct Switched(BTreeMap<Uuid, Vec<Uuid>>);

#[async_trait]
impl ModelHooks for MonitorSwitchHooks {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let is_kept_written = update_by.data.contains_key("keepMonitoringDuringIncidents");
        let turns_on = update_by.data.get("disableActiveMonitoring") == Some(&Value::Bool(false));
        if !is_kept_written && !turns_on {
            return Ok(OnUpdate::new(update_by));
        }
        let select = columns(&["_id", "projectId", "disableActiveMonitoring"]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let mut switched: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
        for row in &rows {
            let was_off = row.get("disableActiveMonitoring") == Some(&Value::Bool(true));
            if let (true, Ok(id), Ok(project)) = (
                is_kept_written || was_off,
                Uuid::parse_str(&id_of(row, "_id")),
                Uuid::parse_str(&id_of(row, "projectId")),
            ) {
                switched.entry(project).or_default().push(id);
            }
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(Switched(switched)),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(Switched(switched)) = on_update.carry_forward.take::<Switched>() else {
            return Ok(());
        };
        let updated: HashSet<Uuid> = updated_ids.iter().copied().collect();
        for (project, mut monitors) in switched {
            monitors.retain(|monitor| updated.contains(monitor));
            let synced = sync_monitors(ctx.service, &self.0, project, &monitors).await;
            if let Err(error) = synced {
                tracing::error!(
                    project_id = %project,
                    error = %error,
                    "Pausing or resuming a monitor for its incidents after Keep monitoring during incidents changed failed in MonitorService.onUpdateSuccess"
                );
            }
        }
        Ok(())
    }
}
