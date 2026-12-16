//! Monitor pause, resume, and status transition management for Incidents and Scheduled
//! Maintenance events (`MonitorIncidentPause`, `ScheduledMaintenanceStateTimelineService`,
//! `#14418` Finding 2, `#14420` Finding 2).
//!
//! Guarantees:
//! - Opening a manual incident pauses active monitoring (`disableActiveMonitoringBecauseOfManualIncident`)
//!   unless `pauseMonitoring = false` or `Monitor.keepMonitoringDuringIncidents = true`, and applies
//!   `Incident.changeMonitorStatusToId` with a proper `MonitorStatusTimeline` row.
//! - Starting a scheduled maintenance event pauses active monitoring
//!   (`disableActiveMonitoringBecauseOfScheduledMaintenanceEvent`) and applies
//!   `ScheduledMaintenance.changeMonitorStatusToId` with a `MonitorStatusTimeline` row.
//! - Resolving/deleting an incident or ending/deleting a maintenance event clears its pause flag
//!   whenever no other active holding incident / in-progress event still holds the monitor,
//!   and either moves the monitor to the most severe remaining held status (highest
//!   `MonitorStatus.priority`) or restores it to the project's canonical operational status
//!   with a `MonitorStatusTimeline` row.

use crate::rules::{advisory_lock_key, load_maintenance_states, load_state_definitions};
use crate::state::{is_resolved_among, DomainError};
use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row};
use uuid::Uuid;

fn pg_failed(context: &str, err: sqlx::Error) -> DomainError {
    tracing::error!(context, error = %err, "monitor_pause PostgreSQL error");
    DomainError::ServiceUnavailable(crate::pg::STORE_UNAVAILABLE_MESSAGE.to_string())
}

/// Records a monitor status change transactionally under a PostgreSQL advisory lock:
/// closes the predecessor `MonitorStatusTimeline` row (`endsAt = starts_at`), inserts a new
/// dated `MonitorStatusTimeline` row, and updates `Monitor.currentMonitorStatusId`.
#[allow(clippy::too_many_arguments)]
pub async fn record_monitor_status_change(
    pool: &PgPool,
    project_id: Uuid,
    monitor_id: Uuid,
    new_status_id: Uuid,
    root_cause: &str,
    starts_at: DateTime<Utc>,
    is_monitoring_off: bool,
    paused_by: Option<&str>,
) -> Result<bool, DomainError> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| pg_failed("monitor_status.begin", e))?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(advisory_lock_key(
            "MonitorStatusTimeline",
            &monitor_id.to_string(),
        ))
        .execute(&mut *tx)
        .await
        .map_err(|e| pg_failed("monitor_status.lock", e))?;

    let current: Option<(Option<Uuid>,)> = sqlx::query_as(
        r#"SELECT "currentMonitorStatusId"
           FROM "Monitor"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| pg_failed("monitor_status.read_monitor", e))?;

    let Some((current_status,)) = current else {
        tx.commit()
            .await
            .map_err(|e| pg_failed("monitor_status.commit_missing", e))?;
        return Ok(false);
    };

    let last_tl: Option<(Uuid, Uuid, Option<bool>, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "monitorStatusId", "isMonitoringOff", "pausedBy"
           FROM "MonitorStatusTimeline"
           WHERE "monitorId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           ORDER BY "startsAt" DESC NULLS LAST, "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| pg_failed("monitor_status.read_last_tl", e))?;

    let already_same = current_status == Some(new_status_id)
        && last_tl.as_ref().is_some_and(|(_, st, off, pb)| {
            *st == new_status_id
                && off.unwrap_or(false) == is_monitoring_off
                && pb.as_deref() == paused_by
        });
    if already_same {
        tx.commit()
            .await
            .map_err(|e| pg_failed("monitor_status.commit_noop", e))?;
        return Ok(false);
    }

    // Close open previous row(s) at `starts_at`.
    sqlx::query(
        r#"UPDATE "MonitorStatusTimeline"
           SET "endsAt" = $3,
               "updatedAt" = NOW(),
               "version" = "version" + 1
           WHERE "monitorId" = $1
             AND "projectId" = $2
             AND "endsAt" IS NULL
             AND "deletedAt" IS NULL"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(starts_at)
    .execute(&mut *tx)
    .await
    .map_err(|e| pg_failed("monitor_status.close_prev", e))?;

    sqlx::query(
        r#"INSERT INTO "MonitorStatusTimeline"
           ("_id", "version", "projectId", "monitorId", "monitorStatusId",
            "startsAt", "isOwnerNotified", "rootCause", "isMonitoringOff", "pausedBy",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, TRUE, $6, $7, $8, 'System', $5, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(monitor_id)
    .bind(new_status_id)
    .bind(starts_at)
    .bind(root_cause)
    .bind(is_monitoring_off)
    .bind(paused_by)
    .execute(&mut *tx)
    .await
    .map_err(|e| pg_failed("monitor_status.insert_tl", e))?;

    sqlx::query(
        r#"UPDATE "Monitor"
           SET "currentMonitorStatusId" = $2,
               "updatedAt" = NOW(),
               "version" = "version" + 1
           WHERE "_id" = $1 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(monitor_id)
    .bind(new_status_id)
    .bind(project_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| pg_failed("monitor_status.update_monitor", e))?;

    tx.commit()
        .await
        .map_err(|e| pg_failed("monitor_status.commit", e))?;
    Ok(true)
}

/// Applies monitor pause and `changeMonitorStatusToId` when a new `Incident` is created.
pub async fn apply_monitors_on_incident_create(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
    starts_at: DateTime<Utc>,
) -> Result<(), DomainError> {
    let row = sqlx::query(
        r#"SELECT COALESCE("isCreatedAutomatically", FALSE) AS "isAuto",
                  COALESCE("holdsMonitors", TRUE) AS "holdsMonitors",
                  COALESCE("pauseMonitoring", TRUE) AS "pauseMonitoring",
                  "changeMonitorStatusToId",
                  "currentIncidentStateId",
                  "incidentNumber",
                  "incidentNumberWithPrefix"
           FROM "Incident"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| pg_failed("incident_create.read", e))?;
    let Some(row) = row else {
        return Ok(());
    };

    let holds_monitors: bool = row.try_get("holdsMonitors").unwrap_or(true);
    if !holds_monitors {
        return Ok(());
    }
    let state_id: Uuid = row
        .try_get("currentIncidentStateId")
        .map_err(|e| pg_failed("incident_create.state", e))?;
    let states = load_state_definitions(pool, "IncidentState", project_id).await?;
    if is_resolved_among(&states, &state_id.to_string()) {
        return Ok(());
    }

    let monitor_ids: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "monitorId" FROM "IncidentMonitor" WHERE "incidentId" = $1"#)
            .bind(incident_id)
            .fetch_all(pool)
            .await
            .map_err(|e| pg_failed("incident_create.monitors", e))?;
    if monitor_ids.is_empty() {
        return Ok(());
    }

    let is_auto: bool = row.try_get("isAuto").unwrap_or(false);
    let pause_monitoring: bool = row.try_get("pauseMonitoring").unwrap_or(true);
    let change_status_to: Option<Uuid> = row.try_get("changeMonitorStatusToId").ok().flatten();

    // Pause active monitoring for manual incidents when `pauseMonitoring` is on and the monitor
    // does not opt into `keepMonitoringDuringIncidents`.
    if !is_auto && pause_monitoring {
        sqlx::query(
            r#"UPDATE "Monitor"
               SET "disableActiveMonitoringBecauseOfManualIncident" = TRUE,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "projectId" = $1
                 AND "_id" = ANY($2)
                 AND COALESCE("keepMonitoringDuringIncidents", FALSE) = FALSE
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&monitor_ids)
        .execute(pool)
        .await
        .map_err(|e| pg_failed("incident_create.pause_monitors", e))?;
    }

    if let Some(target_status_id) = change_status_to {
        // Verify target status belongs to this project and is not deleted.
        let status_exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "MonitorStatus"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               )"#,
        )
        .bind(target_status_id)
        .bind(project_id)
        .fetch_one(pool)
        .await
        .map_err(|e| pg_failed("incident_create.verify_status", e))?;

        if status_exists {
            let num_label: String = row
                .try_get::<Option<String>, _>("incidentNumberWithPrefix")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    row.try_get::<Option<i32>, _>("incidentNumber")
                        .ok()
                        .flatten()
                        .map_or_else(|| "an incident".to_string(), |n| format!("#{n}"))
                });
            let cause = format!("Monitor status changed because Incident {num_label} was created.");
            for &mid in &monitor_ids {
                if let Err(err) = record_monitor_status_change(
                    pool,
                    project_id,
                    mid,
                    target_status_id,
                    &cause,
                    starts_at,
                    false,
                    (!is_auto && pause_monitoring).then_some("ManualIncident"),
                )
                .await
                {
                    tracing::error!(
                        project_id = %project_id,
                        incident_id = %incident_id,
                        monitor_id = %mid,
                        error = %err,
                        "Failed applying changeMonitorStatusToId on incident create"
                    );
                }
            }
        }
    }

    Ok(())
}

/// Releases monitors held by an incident when it resolves (sets `holdsMonitors = false`,
/// clears `disableActiveMonitoringBecauseOfManualIncident` if no other open manual holding
/// incident holds each monitor, and moves each monitor to its most severe remaining held
/// status or back to operational).
pub async fn release_monitors_on_incident_resolve(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
    starts_at: DateTime<Utc>,
) -> Result<(), DomainError> {
    let holds: Option<bool> = sqlx::query_scalar(
        r#"SELECT COALESCE("holdsMonitors", TRUE)
           FROM "Incident"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| pg_failed("incident_resolve.holds", e))?;

    if holds != Some(true) {
        return Ok(());
    }

    let monitor_ids: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "monitorId" FROM "IncidentMonitor" WHERE "incidentId" = $1"#)
            .bind(incident_id)
            .fetch_all(pool)
            .await
            .map_err(|e| pg_failed("incident_resolve.monitors", e))?;

    // Release hold first so remaining-holder queries exclude this incident cleanly.
    sqlx::query(
        r#"UPDATE "Incident"
           SET "holdsMonitors" = FALSE,
               "updatedAt" = NOW(),
               "version" = "version" + 1
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .execute(pool)
    .await
    .map_err(|e| pg_failed("incident_resolve.clear_holds", e))?;

    if !monitor_ids.is_empty() {
        sync_monitors_after_release(
            pool,
            project_id,
            &monitor_ids,
            starts_at,
            "Monitor status restored to operational because the incident was resolved.",
        )
        .await?;
    }
    Ok(())
}

/// Pauses active monitoring and applies `changeMonitorStatusToId` when a `ScheduledMaintenance`
/// event transitions into an in-progress (Ongoing) state.
pub async fn pause_monitors_on_maintenance_start(
    pool: &PgPool,
    project_id: Uuid,
    event_id: Uuid,
    starts_at: DateTime<Utc>,
) -> Result<(), DomainError> {
    let row = sqlx::query(
        r#"SELECT "changeMonitorStatusToId",
                  "scheduledMaintenanceNumber",
                  "scheduledMaintenanceNumberWithPrefix"
           FROM "ScheduledMaintenance"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(event_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| pg_failed("maint_start.read", e))?;
    let Some(row) = row else {
        return Ok(());
    };

    let monitor_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "monitorId"
           FROM "ScheduledMaintenanceMonitor"
           WHERE "scheduledMaintenanceId" = $1"#,
    )
    .bind(event_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("maint_start.monitors", e))?;
    if monitor_ids.is_empty() {
        return Ok(());
    }

    sqlx::query(
        r#"UPDATE "Monitor"
           SET "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = TRUE,
               "updatedAt" = NOW(),
               "version" = "version" + 1
           WHERE "projectId" = $1
             AND "_id" = ANY($2)
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&monitor_ids)
    .execute(pool)
    .await
    .map_err(|e| pg_failed("maint_start.pause_monitors", e))?;

    let change_status_to: Option<Uuid> = row.try_get("changeMonitorStatusToId").ok().flatten();
    if let Some(target_status_id) = change_status_to {
        let status_exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "MonitorStatus"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               )"#,
        )
        .bind(target_status_id)
        .bind(project_id)
        .fetch_one(pool)
        .await
        .map_err(|e| pg_failed("maint_start.verify_status", e))?;

        if status_exists {
            let num_label: String = row
                .try_get::<Option<String>, _>("scheduledMaintenanceNumberWithPrefix")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    row.try_get::<Option<i32>, _>("scheduledMaintenanceNumber")
                        .ok()
                        .flatten()
                        .map_or_else(|| "an event".to_string(), |n| format!("#{n}"))
                });
            let cause = format!(
                "Monitor status changed because Scheduled Maintenance {num_label} started."
            );
            for &mid in &monitor_ids {
                if let Err(err) = record_monitor_status_change(
                    pool,
                    project_id,
                    mid,
                    target_status_id,
                    &cause,
                    starts_at,
                    false,
                    Some("ScheduledMaintenance"),
                )
                .await
                {
                    tracing::error!(
                        project_id = %project_id,
                        event_id = %event_id,
                        monitor_id = %mid,
                        error = %err,
                        "Failed applying changeMonitorStatusToId on maintenance start"
                    );
                }
            }
        }
    }

    Ok(())
}

/// Releases monitors held by a `ScheduledMaintenance` event when it ends or completes.
pub async fn release_monitors_on_maintenance_end(
    pool: &PgPool,
    project_id: Uuid,
    event_id: Uuid,
    starts_at: DateTime<Utc>,
) -> Result<(), DomainError> {
    let monitor_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "monitorId"
           FROM "ScheduledMaintenanceMonitor"
           WHERE "scheduledMaintenanceId" = $1"#,
    )
    .bind(event_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("maint_end.monitors", e))?;
    if monitor_ids.is_empty() {
        return Ok(());
    }
    sync_monitors_after_release(
        pool,
        project_id,
        &monitor_ids,
        starts_at,
        "Monitor status restored to operational because scheduled maintenance ended.",
    )
    .await
}

/// Recomputes both pause flags and monitor status for `monitor_ids` after an incident or
/// scheduled maintenance event resolves, ends, or is deleted.
pub async fn sync_monitors_after_release(
    pool: &PgPool,
    project_id: Uuid,
    monitor_ids: &[Uuid],
    starts_at: DateTime<Utc>,
    operational_root_cause: &str,
) -> Result<(), DomainError> {
    if monitor_ids.is_empty() {
        return Ok(());
    }

    let inc_states = load_state_definitions(pool, "IncidentState", project_id).await?;
    let unresolved_inc_states: Vec<Uuid> = inc_states
        .iter()
        .filter(|s| !is_resolved_among(&inc_states, &s.id))
        .filter_map(|s| Uuid::parse_str(&s.id).ok())
        .collect();

    let maint_states = load_maintenance_states(pool, project_id).await?;
    let ongoing_ord = maint_states.iter().find(|s| s.is_ongoing).map(|s| s.order);
    let ended_ord = maint_states
        .iter()
        .find(|s| s.is_ended || s.is_resolved)
        .map(|s| s.order);
    let in_progress_maint_states: Vec<Uuid> = maint_states
        .iter()
        .filter(|s| {
            if s.is_ended || s.is_resolved {
                return false;
            }
            if s.is_ongoing {
                return true;
            }
            match (ongoing_ord, ended_ord) {
                (Some(o), Some(e)) => s.order >= o && s.order < e,
                (Some(o), None) => s.order >= o,
                _ => false,
            }
        })
        .map(|s| s.id)
        .collect();

    let operational_status: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "MonitorStatus"
           WHERE "projectId" = $1
             AND "isOperationalState" = TRUE
             AND "deletedAt" IS NULL
           ORDER BY "priority" ASC, "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| pg_failed("sync_monitors.operational_status", e))?;

    for &monitor_id in monitor_ids {
        let keep_during_inc: Option<bool> = sqlx::query_scalar(
            r#"SELECT COALESCE("keepMonitoringDuringIncidents", FALSE)
               FROM "Monitor"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(monitor_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| pg_failed("sync_monitors.read_monitor", e))?;
        let Some(keep_during_inc) = keep_during_inc else {
            continue;
        };

        // Check remaining manual holding incidents.
        let has_manual_inc: bool = if unresolved_inc_states.is_empty() || keep_during_inc {
            false
        } else {
            sqlx::query_scalar(
                r#"SELECT EXISTS(
                       SELECT 1
                       FROM "IncidentMonitor" im
                       JOIN "Incident" i ON i."_id" = im."incidentId"
                       WHERE im."monitorId" = $1
                         AND i."projectId" = $2
                         AND i."deletedAt" IS NULL
                         AND COALESCE(i."isCreatedAutomatically", FALSE) = FALSE
                         AND COALESCE(i."holdsMonitors", TRUE) = TRUE
                         AND COALESCE(i."pauseMonitoring", TRUE) = TRUE
                         AND i."currentIncidentStateId" = ANY($3)
                   )"#,
            )
            .bind(monitor_id)
            .bind(project_id)
            .bind(&unresolved_inc_states)
            .fetch_one(pool)
            .await
            .map_err(|e| pg_failed("sync_monitors.manual_inc", e))?
        };

        // Check remaining in-progress maintenance events.
        let has_in_progress_maint: bool = if in_progress_maint_states.is_empty() {
            false
        } else {
            sqlx::query_scalar(
                r#"SELECT EXISTS(
                       SELECT 1
                       FROM "ScheduledMaintenanceMonitor" smm
                       JOIN "ScheduledMaintenance" sm ON sm."_id" = smm."scheduledMaintenanceId"
                       WHERE smm."monitorId" = $1
                         AND sm."projectId" = $2
                         AND sm."deletedAt" IS NULL
                         AND sm."currentScheduledMaintenanceStateId" = ANY($3)
                   )"#,
            )
            .bind(monitor_id)
            .bind(project_id)
            .bind(&in_progress_maint_states)
            .fetch_one(pool)
            .await
            .map_err(|e| pg_failed("sync_monitors.in_progress_maint", e))?
        };

        // Sync both pause flags accurately.
        sqlx::query(
            r#"UPDATE "Monitor"
               SET "disableActiveMonitoringBecauseOfManualIncident" = $3,
                   "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = $4,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(monitor_id)
        .bind(project_id)
        .bind(has_manual_inc)
        .bind(has_in_progress_maint)
        .execute(pool)
        .await
        .map_err(|e| pg_failed("sync_monitors.update_flags", e))?;

        // Check if any remaining open holding incident or in-progress maintenance specifies a status.
        let mut held_status_ids: Vec<Uuid> = Vec::new();
        if !unresolved_inc_states.is_empty() {
            let inc_held: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT DISTINCT i."changeMonitorStatusToId"
                   FROM "IncidentMonitor" im
                   JOIN "Incident" i ON i."_id" = im."incidentId"
                   WHERE im."monitorId" = $1
                     AND i."projectId" = $2
                     AND i."deletedAt" IS NULL
                     AND COALESCE(i."holdsMonitors", TRUE) = TRUE
                     AND i."changeMonitorStatusToId" IS NOT NULL
                     AND i."currentIncidentStateId" = ANY($3)"#,
            )
            .bind(monitor_id)
            .bind(project_id)
            .bind(&unresolved_inc_states)
            .fetch_all(pool)
            .await
            .map_err(|e| pg_failed("sync_monitors.inc_held_statuses", e))?;
            held_status_ids.extend(inc_held);
        }
        if !in_progress_maint_states.is_empty() {
            let maint_held: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT DISTINCT sm."changeMonitorStatusToId"
                   FROM "ScheduledMaintenanceMonitor" smm
                   JOIN "ScheduledMaintenance" sm ON sm."_id" = smm."scheduledMaintenanceId"
                   WHERE smm."monitorId" = $1
                     AND sm."projectId" = $2
                     AND sm."deletedAt" IS NULL
                     AND sm."changeMonitorStatusToId" IS NOT NULL
                     AND sm."currentScheduledMaintenanceStateId" = ANY($3)"#,
            )
            .bind(monitor_id)
            .bind(project_id)
            .bind(&in_progress_maint_states)
            .fetch_all(pool)
            .await
            .map_err(|e| pg_failed("sync_monitors.maint_held_statuses", e))?;
            held_status_ids.extend(maint_held);
        }

        if !held_status_ids.is_empty() {
            // Most severe held status = highest `priority` (`MonitorIncidentPause` #11432).
            let most_severe: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id"
                   FROM "MonitorStatus"
                   WHERE "projectId" = $1
                     AND "_id" = ANY($2)
                     AND "deletedAt" IS NULL
                   ORDER BY "priority" DESC, "createdAt" ASC
                   LIMIT 1"#,
            )
            .bind(project_id)
            .bind(&held_status_ids)
            .fetch_optional(pool)
            .await
            .map_err(|e| pg_failed("sync_monitors.most_severe", e))?;

            if let Some(held_status) = most_severe {
                let paused_by = if has_in_progress_maint {
                    Some("ScheduledMaintenance")
                } else if has_manual_inc {
                    Some("ManualIncident")
                } else {
                    None
                };
                record_monitor_status_change(
                    pool,
                    project_id,
                    monitor_id,
                    held_status,
                    "Monitor kept in the most severe status held by remaining active incidents or maintenance.",
                    starts_at,
                    false,
                    paused_by,
                )
                .await?;
            }
            continue;
        }

        // Check if any open incident (even without changeMonitorStatusToId) still holds this monitor.
        let has_any_open_inc: bool = if unresolved_inc_states.is_empty() {
            false
        } else {
            sqlx::query_scalar(
                r#"SELECT EXISTS(
                       SELECT 1
                       FROM "IncidentMonitor" im
                       JOIN "Incident" i ON i."_id" = im."incidentId"
                       WHERE im."monitorId" = $1
                         AND i."projectId" = $2
                         AND i."deletedAt" IS NULL
                         AND COALESCE(i."holdsMonitors", TRUE) = TRUE
                         AND i."currentIncidentStateId" = ANY($3)
                   )"#,
            )
            .bind(monitor_id)
            .bind(project_id)
            .bind(&unresolved_inc_states)
            .fetch_one(pool)
            .await
            .map_err(|e| pg_failed("sync_monitors.any_open_inc", e))?
        };

        if !has_any_open_inc && !has_in_progress_maint {
            if let Some(op_status) = operational_status {
                record_monitor_status_change(
                    pool,
                    project_id,
                    monitor_id,
                    op_status,
                    operational_root_cause,
                    starts_at,
                    false,
                    None,
                )
                .await?;
            }
        }
    }

    Ok(())
}
