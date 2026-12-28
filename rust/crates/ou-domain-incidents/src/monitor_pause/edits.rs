//! What an edit of an incident, or of a maintenance event, does to the monitors it holds
//! (`IncidentService.updateMonitorsForIncidentEdit`,
//! `ScheduledMaintenanceService.applyAttachmentChangeToEvent` and
//! `applyMonitorStatusToStartedEvent`), and so does the delete of a state of an event.
//!
//! Each is read before the edit and after it, and what differs is worked out: the record as it
//! is stored, never the edit's own words, decides which monitors change. The edit is saved by
//! then, so a step that fails is logged and the rest go on.

use super::{
    each_once, give_monitors_back, hold_monitors_in_maintenance, is_event_holding, pg_failed,
    record_holds_monitors, LetGo, MonitorPauses, StatusChange, Writer,
};
use crate::hooks::request_network_site_rollups;
use crate::maintenance_phase::EventPhase;
use crate::rules::{load_maintenance_states, load_state_definitions};
use crate::state::{is_resolved_among, DomainError};
use ou_db_pg::{InteractionProps, PgService};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// What an edit writes of the monitors and network sites a record holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct MonitorEdit {
    /// Which monitors it lists.
    pub monitors: bool,
    /// Which network sites it lists (`ScheduledMaintenance.networkSites`).
    pub network_sites: bool,
    /// The status it puts them in, or that it puts them in none.
    pub status: bool,
    /// Whether it pauses them.
    pub pause: bool,
}

/// What an incident says of its monitors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IncidentHold {
    /// "INC-12", as a status change says it.
    name: String,
    /// Declared by OneUptime rather than by hand.
    is_automatic: bool,
    /// Whether it holds its monitors; none for one from before that was recorded, which does.
    holds_monitors: Option<bool>,
    is_resolved: bool,
    /// The status it puts them in.
    status_id: Option<Uuid>,
    monitors: Vec<Uuid>,
}

/// What a maintenance event says of its monitors and network sites.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EventHold {
    /// Whether it holds its monitors now.
    is_holding: bool,
    /// Whether it is in progress right now (`EventPhase::InProgress`, for network site rollups).
    is_in_progress: bool,
    /// Whether it has started (`hasScheduledMaintenanceStarted`).
    pub has_started: bool,
    /// The status it puts them in when it starts.
    pub status_id: Option<Uuid>,
    monitors: Vec<Uuid>,
    network_sites: Vec<Uuid>,
}

/// The monitors of `these` that are none of `others`.
fn without(these: &[Uuid], others: &[Uuid]) -> Vec<Uuid> {
    these
        .iter()
        .filter(|monitor| !others.contains(monitor))
        .copied()
        .collect()
}

/// An incident as it stands; none for one that is gone.
pub(crate) async fn read_incident(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
) -> Result<Option<IncidentHold>, DomainError> {
    let failed = |e| pg_failed("monitor_edit.incident", e);
    let row = sqlx::query(
        r#"SELECT i."changeMonitorStatusToId", i."holdsMonitors", i."currentIncidentStateId",
                  COALESCE(i."isCreatedAutomatically", FALSE) AS "isAuto",
                  COALESCE(NULLIF(i."incidentNumberWithPrefix", ''),
                           '#' || i."incidentNumber"::text, '') AS "name",
                  ARRAY(SELECT im."monitorId" FROM "IncidentMonitor" im
                        WHERE im."incidentId" = i."_id") AS "monitors"
           FROM "Incident" i
           WHERE i."_id" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    let Some(row) = row else {
        return Ok(None);
    };
    let state: Option<Uuid> = row.try_get("currentIncidentStateId").map_err(failed)?;
    let states = load_state_definitions(pool, "IncidentState", project_id).await?;
    Ok(Some(IncidentHold {
        name: row.try_get("name").map_err(failed)?,
        is_automatic: row.try_get("isAuto").map_err(failed)?,
        holds_monitors: row.try_get("holdsMonitors").map_err(failed)?,
        is_resolved: state.is_some_and(|state| is_resolved_among(&states, &state.to_string())),
        status_id: row.try_get("changeMonitorStatusToId").map_err(failed)?,
        monitors: each_once(row.try_get("monitors").map_err(failed)?),
    }))
}

/// A maintenance event as it stands; none for one that is gone.
pub(crate) async fn read_event(
    pool: &PgPool,
    project_id: Uuid,
    event_id: Uuid,
) -> Result<Option<EventHold>, DomainError> {
    let failed = |e| pg_failed("monitor_edit.event", e);
    let row = sqlx::query(
        r#"SELECT e."changeMonitorStatusToId", e."currentScheduledMaintenanceStateId" AS "stateId",
                  ARRAY(SELECT em."monitorId" FROM "ScheduledMaintenanceMonitor" em
                        WHERE em."scheduledMaintenanceId" = e."_id") AS "monitors",
                  ARRAY(SELECT es."networkSiteId" FROM "ScheduledMaintenanceNetworkSite" es
                        WHERE es."scheduledMaintenanceId" = e."_id") AS "networkSites"
           FROM "ScheduledMaintenance" e
           WHERE e."_id" = $1 AND e."projectId" = $2 AND e."deletedAt" IS NULL"#,
    )
    .bind(event_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    let Some(row) = row else {
        return Ok(None);
    };
    let state_id: Option<Uuid> = row.try_get("stateId").map_err(failed)?;
    let states = load_maintenance_states(pool, project_id).await?;
    let state = states.iter().find(|state| Some(state.id) == state_id);
    let phase = state.map(|state| EventPhase::of(&states, state));
    let is_holding = match state.map(EventPhase::by_flags) {
        None => false,
        Some(Some(phase)) => phase == EventPhase::InProgress,
        // A state of the project's own: only its timeline can tell.
        Some(None) => is_event_holding(pool, project_id, event_id, None, &states).await?,
    };
    Ok(Some(EventHold {
        is_holding,
        is_in_progress: phase == Some(EventPhase::InProgress),
        has_started: phase.is_some_and(|p| p != EventPhase::NotStarted),
        status_id: row.try_get("changeMonitorStatusToId").map_err(failed)?,
        monitors: each_once(row.try_get("monitors").map_err(failed)?),
        network_sites: each_once(row.try_get("networkSites").map_err(failed)?),
    }))
}

/// Does to an incident's monitors what an edit of it means for them.
///
/// The monitors taken off it are given back, when it was open and held them. A resolved
/// incident does nothing else: nothing would clear what it did. An open one puts the monitors
/// added in its status - all of them only when the edit changes that status, since each save
/// would otherwise overwrite what a probe has seen since - with the permissions of whoever
/// edited it (`by`); then, declared by hand, pauses them, and holds them from then on, even
/// one declared resolved and reopened since. One whose status was taken away, or whose Pause
/// Monitoring was switched, has its monitors worked out again.
pub(crate) async fn apply_incident_edit(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
    before: &IncidentHold,
    edit: MonitorEdit,
    by: &InteractionProps,
) -> Result<(), DomainError> {
    let Some(now) = read_incident(pool, project_id, incident_id).await? else {
        return Ok(());
    };
    let removed = without(&before.monitors, &now.monitors);
    if !removed.is_empty() && !before.is_resolved && before.holds_monitors != Some(false) {
        let let_go = LetGo::Incident { starts_at: None };
        let given_back = give_monitors_back(service, pool, project_id, &removed, let_go).await;
        if let Err(error) = given_back {
            tracing::error!(%project_id, %incident_id, error = %error, "Giving back the monitors taken off an incident failed");
        }
    }

    let added = without(&now.monitors, &before.monitors);
    let is_status_changed =
        edit.status && now.status_id.is_some() && now.status_id != before.status_id;
    let changes_them = !now.is_resolved && (!added.is_empty() || is_status_changed);
    let works_them_out = changes_them || edit.pause || (edit.status && now.status_id.is_none());
    if !works_them_out {
        return Ok(());
    }

    let mut pauses = MonitorPauses::new(service, pool, project_id, now.monitors.len()).await?;
    if changes_them {
        if before.holds_monitors != Some(true) {
            record_holds_monitors(service, pool, project_id, incident_id, true).await?;
        }
        if let Some(status) = now.status_id {
            let change = StatusChange {
                cause: Some(format!(
                    "Status was changed because Incident {} was updated.",
                    now.name
                )),
                ..StatusChange::default()
            };
            let monitors = if is_status_changed {
                &now.monitors
            } else {
                &added
            };
            let writer = Writer::Incident(incident_id);
            if let Err(error) = pauses
                .put_in_status(monitors, status, writer, &change, by)
                .await
            {
                tracing::error!(%project_id, %incident_id, error = %error, "Monitor status change failed in IncidentService.onUpdateSuccess");
            }
        }
    }
    if !now.is_automatic {
        pauses.sync(&now.monitors).await;
    }
    pauses.follow_up().await;
    Ok(())
}

/// Does to a maintenance event's monitors what an edit of it means for them.
///
/// Only while it holds its monitors: one still scheduled picks its list and its status up when
/// it starts, and one that is over holds nothing. The state can move between the read before
/// the edit and its write, so both reads decide: a monitor taken off is given back when the
/// event held its monitors on either side, and one put on is held when it holds them now. A
/// status changed as the event started is put on its monitors, as if the edit had come first;
/// one taken away leaves them the status they have, and their time is left out of uptime.
pub(crate) async fn apply_event_edit(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    event_id: Uuid,
    before: &EventHold,
    edit: MonitorEdit,
) -> Result<(), DomainError> {
    let Some(now) = read_event(pool, project_id, event_id).await? else {
        return Ok(());
    };
    if edit.status && now.status_id != before.status_id && now.is_holding {
        let mut pauses = MonitorPauses::new(service, pool, project_id, now.monitors.len()).await?;
        if let Some(status) = now.status_id {
            pauses
                .put_in_event_status(&now.monitors, event_id, status)
                .await;
        }
        pauses.sync(&now.monitors).await;
        pauses.follow_up().await;
    }
    if edit.monitors {
        if before.is_holding || now.is_holding {
            let removed = without(&before.monitors, &now.monitors);
            // Only release monitors that are actually flagged as held by scheduled maintenance
            // (Node `restoreMonitorsDetachedFromEvent`): a monitor never flagged must not be
            // forced into operational status.
            if !removed.is_empty() {
                let held_removed: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "_id" FROM "Monitor"
                       WHERE "_id" = ANY($1)
                         AND "projectId" = $2
                         AND "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = TRUE
                         AND "deletedAt" IS NULL"#,
                )
                .bind(&removed)
                .bind(project_id)
                .fetch_all(pool)
                .await
                .map_err(|e| pg_failed("monitor_edit.held_removed", e))?;
                if !held_removed.is_empty() {
                    let let_go = LetGo::MaintenanceEvent;
                    let given_back =
                        give_monitors_back(service, pool, project_id, &held_removed, let_go).await;
                    if let Err(error) = given_back {
                        tracing::error!(%project_id, scheduled_maintenance_id = %event_id, error = %error, "Giving back the monitors taken off a maintenance event failed");
                    }
                }
            }
        }
        if now.is_holding {
            let added = without(&now.monitors, &before.monitors);
            hold_monitors_in_maintenance(service, pool, project_id, event_id, &added).await?;
        }
    }
    if edit.network_sites && (before.is_in_progress || now.is_in_progress) {
        let mut changed_sites = without(&now.network_sites, &before.network_sites);
        changed_sites.extend(without(&before.network_sites, &now.network_sites));
        if !changed_sites.is_empty() {
            request_network_site_rollups(pool, project_id, &changed_sites).await;
        }
    }
    Ok(())
}

/// Holds the monitors of a maintenance event again, as its start did, when a state deleted from its
/// timeline had ended it (#18590): it is in progress, and was not `before`. One that was in progress
/// all along keeps them as they are, with a status that somebody gave one since. Those of a start
/// that was deleted are given back by [`super::give_back_monitors_nothing_pauses`].
pub(crate) async fn hold_again_if_going_on(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    event_id: Uuid,
    before: &EventHold,
) -> Result<(), DomainError> {
    let now = read_event(pool, project_id, event_id).await?;
    match now.filter(|now| now.is_holding && !before.is_holding) {
        Some(now) => {
            hold_monitors_in_maintenance(service, pool, project_id, event_id, &now.monitors).await
        }
        None => Ok(()),
    }
}
