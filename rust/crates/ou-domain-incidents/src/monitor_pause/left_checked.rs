//! The monitors that are checked although a maintenance event in progress lists them (#18590). The
//! start of the event, or an edit of its list, is saved before its monitors are paused, and a read
//! failed or the server stopped in between. They would go down with the planned work and page
//! people, so the job that looks for monitors left paused looks for these too.

use super::left_paused::UNDER_WAY_MINUTES;
use super::{hold_monitors_in_maintenance, MonitorPauses, PauseFlag};
use crate::maintenance_phase::EventPhase;
use crate::pg::pg_failed;
use crate::state::DomainError;
use ou_db_pg::PgService;
use ou_runtime::job_failures::one_failed;
use ou_workers::execution::JobDeadline;
use sqlx::PgPool;
use uuid::Uuid;

/// Holds each of these monitors as the start of its event would have, and answers how many. One
/// project that fails is logged and the rest go on.
pub(crate) async fn hold_monitors_of_events_in_progress(
    service: &PgService,
    pool: &PgPool,
    deadline: &JobDeadline,
) -> Result<u64, DomainError> {
    let paused = PauseFlag::Maintenance.column();
    let projects: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT DISTINCT e."projectId"
           FROM "ScheduledMaintenance" e
           JOIN "ScheduledMaintenanceState" s ON s."_id" = e."currentScheduledMaintenanceStateId"
           JOIN "ScheduledMaintenanceMonitor" em ON em."scheduledMaintenanceId" = e."_id"
           JOIN "Monitor" m ON m."_id" = em."monitorId" AND m."projectId" = e."projectId"
           WHERE e."deletedAt" IS NULL AND m."deletedAt" IS NULL
             AND m."{paused}" IS NOT TRUE
             AND s."isScheduledState" IS NOT TRUE
             AND s."isEndedState" IS NOT TRUE
             AND s."isResolvedState" IS NOT TRUE"#
    )))
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("monitor_pause.projects_in_maintenance", e))?;
    let mut held = 0;
    for project_id in projects {
        if deadline.has_passed() {
            break;
        }
        match hold_in_project(service, pool, project_id).await {
            Ok(monitors) => held += monitors,
            Err(error) => {
                tracing::error!(
                    %project_id,
                    error = %error,
                    "Looking for the monitors that a maintenance event in progress does not pause failed"
                );
                one_failed("projects", &error);
            }
        }
    }
    Ok(held)
}

async fn hold_in_project(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
) -> Result<u64, DomainError> {
    let mut pauses = MonitorPauses::new(service, pool, project_id, 0).await?;
    let mut held = 0;
    for (event_id, state_id, monitor_ids) in pauses.may_be_left_checked().await? {
        let is_held = match pauses.is_holding(event_id, state_id).await {
            Ok(true) => {
                hold_monitors_in_maintenance(service, pool, project_id, event_id, &monitor_ids)
                    .await
                    .map(|()| true)
            }
            not_in_progress => not_in_progress,
        };
        match is_held {
            Ok(true) => {
                held += monitor_ids.len() as u64;
                // Whoever started it, or put them on it, did not get that far.
                tracing::warn!(
                    %project_id,
                    scheduled_maintenance_id = %event_id,
                    "{} monitor(s) of a maintenance event in progress were still checked, and are paused.",
                    monitor_ids.len()
                );
            }
            Ok(false) => {}
            Err(error) => {
                tracing::error!(
                    %project_id,
                    scheduled_maintenance_id = %event_id,
                    error = %error,
                    "Pausing the monitors of a maintenance event in progress failed; it is tried again."
                );
                one_failed("maintenance events", &error);
            }
        }
    }
    Ok(held)
}

impl MonitorPauses<'_> {
    /// The project's events that may be in progress and list monitors that maintenance does not
    /// pause: each with its state and those monitors. Whether an event in a state of the project's
    /// own holds its monitors, only [`Self::is_holding`] works out. One whose state changed a moment
    /// ago is left out: its start may still be at it.
    async fn may_be_left_checked(&self) -> Result<Vec<(Uuid, Uuid, Vec<Uuid>)>, DomainError> {
        let states = &self.maintenance_states;
        let may_hold: Vec<Uuid> = states
            .iter()
            .filter(|state| match EventPhase::by_flags(state) {
                Some(phase) => phase == EventPhase::InProgress,
                None => EventPhase::of(states, state) != EventPhase::Over,
            })
            .map(|state| state.id)
            .collect();
        let paused = PauseFlag::Maintenance.column();
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT e."_id", e."currentScheduledMaintenanceStateId",
                      ARRAY_AGG(m."_id" ORDER BY m."_id")
               FROM "ScheduledMaintenance" e
               JOIN "ScheduledMaintenanceMonitor" em ON em."scheduledMaintenanceId" = e."_id"
               JOIN "Monitor" m ON m."_id" = em."monitorId" AND m."projectId" = e."projectId"
               WHERE e."projectId" = $1 AND e."deletedAt" IS NULL AND m."deletedAt" IS NULL
                 AND e."currentScheduledMaintenanceStateId" = ANY($2)
                 AND m."{paused}" IS NOT TRUE
                 AND NOT EXISTS (
                   SELECT 1 FROM "ScheduledMaintenanceStateTimeline" t
                   WHERE t."scheduledMaintenanceId" = e."_id"
                     AND t."createdAt" > NOW() - MAKE_INTERVAL(mins => $3))
               GROUP BY e."_id"
               ORDER BY e."createdAt", e."_id""#
        )))
        .bind(self.project_id)
        .bind(&may_hold)
        .bind(UNDER_WAY_MINUTES)
        .fetch_all(self.pool)
        .await
        .map_err(|e| pg_failed("monitor_pause.left_checked", e))
    }
}
