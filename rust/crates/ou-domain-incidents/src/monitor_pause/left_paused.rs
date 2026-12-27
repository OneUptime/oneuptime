//! The monitors that are marked as paused although nothing pauses them (#17520). What paused them
//! let go of them, and a read failed or the server stopped before they were given back. No probe
//! is given such a monitor and nobody is told, so a job looks for them.

use super::{operational_status, LetGo, MonitorPauses, PauseFlag, PAUSES_ITS_MONITORS};
use crate::maintenance_phase::EventPhase;
use crate::pg::pg_failed;
use crate::state::DomainError;
use ou_db_pg::PgService;
use ou_runtime::job_failures::one_failed;
use ou_workers::execution::JobDeadline;
use sqlx::PgPool;
use uuid::Uuid;

/// While an incident or an event of a monitor changed its state this many minutes ago or less,
/// what that does to the monitor may still be under way.
pub(super) const UNDER_WAY_MINUTES: i32 = 2;

/// Gives each of these monitors back as what paused it would have, and answers how many. One
/// project that fails is logged and the rest go on.
pub(crate) async fn give_back_monitors_nothing_pauses(
    service: &PgService,
    pool: &PgPool,
    deadline: &JobDeadline,
) -> Result<u64, DomainError> {
    let (incident, event) = (
        PauseFlag::Incident.column(),
        PauseFlag::Maintenance.column(),
    );
    let projects: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT DISTINCT "projectId" FROM "Monitor"
           WHERE ("{incident}" = TRUE OR "{event}" = TRUE)
             AND "projectId" IS NOT NULL AND "deletedAt" IS NULL"#
    )))
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("monitor_pause.projects", e))?;
    let mut given_back = 0;
    for project_id in projects {
        if deadline.has_passed() {
            break;
        }
        match give_back_in_project(service, pool, project_id).await {
            Ok(monitors) => given_back += monitors,
            Err(error) => {
                tracing::error!(
                    %project_id,
                    error = %error,
                    "Looking for the monitors that are paused although nothing pauses them failed"
                );
                one_failed("projects", &error);
            }
        }
    }
    Ok(given_back)
}

async fn give_back_in_project(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
) -> Result<u64, DomainError> {
    let mut pauses = MonitorPauses::new(service, pool, project_id, 0).await?;
    let may_be: Vec<Uuid> = pauses.may_be_left_paused().await?;
    if may_be.is_empty() {
        return Ok(0);
    }
    pauses.is_many = may_be.len() > 1;
    let operational = operational_status(pool, project_id).await?;
    let mut given_back: Vec<Uuid> = Vec::new();
    for monitor_id in may_be {
        match pauses
            .give_back_if_left_paused(monitor_id, operational)
            .await
        {
            Ok(true) => given_back.push(monitor_id),
            Ok(false) => {}
            Err(error) => {
                tracing::error!(
                    %project_id,
                    error = %error,
                    "Giving monitor {monitor_id} back, which nothing pauses, failed; it is tried again."
                );
                one_failed("monitors", &error);
            }
        }
    }
    let cleared = pauses.resolved_incidents_hold_nothing(&given_back).await;
    pauses.follow_up().await;
    if !given_back.is_empty() {
        // Whoever let go of them did not get that far.
        tracing::warn!(
            %project_id,
            "{} monitor(s) were paused although nothing paused them, and are checked again.",
            given_back.len()
        );
    }
    cleared.map(|()| given_back.len() as u64)
}

impl MonitorPauses<'_> {
    /// The project's monitors that are marked as paused by an incident or by maintenance, and that
    /// none seems to pause. Whether an event in a state of the project's own does, only
    /// [`Self::read`] works out.
    async fn may_be_left_paused(&self) -> Result<Vec<Uuid>, DomainError> {
        let in_progress: Vec<Uuid> = self
            .maintenance_states
            .iter()
            .filter(|state| EventPhase::by_flags(state) == Some(EventPhase::InProgress))
            .map(|state| state.id)
            .collect();
        let (incident, event) = (
            PauseFlag::Incident.column(),
            PauseFlag::Maintenance.column(),
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT m."_id"
               FROM "Monitor" m
               WHERE m."projectId" = $1 AND m."deletedAt" IS NULL
                 AND ((m."{incident}" = TRUE
                       AND (m."keepMonitoringDuringIncidents" = TRUE
                            OR NOT EXISTS (
                              SELECT 1 FROM "IncidentMonitor" im
                              JOIN "Incident" i ON i."_id" = im."incidentId"
                              WHERE im."monitorId" = m."_id"
                                AND i."projectId" = m."projectId"
                                AND {PAUSES_ITS_MONITORS}
                                AND i."currentIncidentStateId" = ANY($2))))
                      OR (m."{event}" = TRUE
                          AND NOT EXISTS (
                            SELECT 1 FROM "ScheduledMaintenanceMonitor" em
                            JOIN "ScheduledMaintenance" e ON e."_id" = em."scheduledMaintenanceId"
                            WHERE em."monitorId" = m."_id"
                              AND e."projectId" = m."projectId"
                              AND e."deletedAt" IS NULL
                              AND e."currentScheduledMaintenanceStateId" = ANY($3))))
               ORDER BY m."_id""#
        )))
        .bind(self.project_id)
        .bind(&self.open_incident_states)
        .bind(&in_progress)
        .fetch_all(self.pool)
        .await
        .map_err(|e| pg_failed("monitor_pause.left_paused", e))
    }

    /// Gives the monitor back unless something does pause it, or what changed last on it is still
    /// under way. Whether it did.
    async fn give_back_if_left_paused(
        &mut self,
        monitor_id: Uuid,
        operational: Option<Uuid>,
    ) -> Result<bool, DomainError> {
        let Some(state) = self.read(monitor_id).await? else {
            return Ok(false);
        };
        let let_go = if state.is_in_maintenance && state.events.is_empty() {
            LetGo::MaintenanceEvent
        } else if state.is_marked_paused && !state.is_paused_by_incident() {
            LetGo::Incident { starts_at: None }
        } else {
            return Ok(false);
        };
        if self.is_change_under_way(monitor_id).await? {
            return Ok(false);
        }
        self.give_back(monitor_id, operational, let_go).await?;
        Ok(true)
    }

    async fn is_change_under_way(&self, monitor_id: Uuid) -> Result<bool, DomainError> {
        sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "IncidentMonitor" im
                   JOIN "IncidentStateTimeline" t ON t."incidentId" = im."incidentId"
                   WHERE im."monitorId" = $1
                     AND t."createdAt" > NOW() - MAKE_INTERVAL(mins => $2))
               OR EXISTS(
                   SELECT 1 FROM "ScheduledMaintenanceMonitor" em
                   JOIN "ScheduledMaintenanceStateTimeline" t
                     ON t."scheduledMaintenanceId" = em."scheduledMaintenanceId"
                   WHERE em."monitorId" = $1
                     AND t."createdAt" > NOW() - MAKE_INTERVAL(mins => $2))"#,
        )
        .bind(monitor_id)
        .bind(UNDER_WAY_MINUTES)
        .fetch_one(self.pool)
        .await
        .map_err(|e| pg_failed("monitor_pause.under_way", e))
    }

    /// The resolved incidents of these monitors hold nothing from here, as if their own release
    /// had got that far: opening one again, or deleting it, leaves its monitors alone.
    async fn resolved_incidents_hold_nothing(&self, monitors: &[Uuid]) -> Result<(), DomainError> {
        if monitors.is_empty() {
            return Ok(());
        }
        let released: Vec<Uuid> = sqlx::query_scalar(
            r#"UPDATE "Incident" i
               SET "holdsMonitors" = FALSE, "updatedAt" = NOW(), "version" = "version" + 1
               WHERE i."projectId" = $1
                 AND i."deletedAt" IS NULL
                 AND i."holdsMonitors" = TRUE
                 AND i."currentIncidentStateId" <> ALL($2)
                 AND EXISTS (SELECT 1 FROM "IncidentMonitor" im
                             WHERE im."incidentId" = i."_id" AND im."monitorId" = ANY($3))
               RETURNING i."_id""#,
        )
        .bind(self.project_id)
        .bind(&self.open_incident_states)
        .bind(monitors)
        .fetch_all(self.pool)
        .await
        .map_err(|e| pg_failed("monitor_pause.resolved_hold_nothing", e))?;
        (self.service)
            .announce_update("Incident", &released, &["holdsMonitors"])
            .await;
        Ok(())
    }
}
