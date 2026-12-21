//! Domain-engine-backed Wave 4 pre-`17.0.0` data migrations (monitors & network
//! devices):
//!
//! - `CloseOrphanedMonitorStatusTimelineRows`
//! - `BackfillMonitorBackedDeviceStatus`
//! - `BackfillMonitorBackedDeviceReachability`
//! - `NormalizeMonitoringInterval`
//! - `RecordMonitoringOffOnStatusTimelines`
//! - `RestampDevicesOfMonitorsNotChecked`
//! - `ResolveWhatMonitorsTurnedOffWouldHaveResolved`
//! - `BackfillNetworkDeviceManufacturer`

use ou_db_pg::metadata::find_table;
use ou_db_pg::{CreateBy, DbError, InteractionProps};
use ou_domain_core::monitor_status_hooks::record_monitoring_switch;
use ou_domain_core::monitors_parity::extract_auto_resolve_templates;
use ou_domain_core::network_manufacturer::refresh_manufacturer;
use ou_domain_core::network_site_rollup::{
    is_monitor_backed, request_rollups_for_sites_and_ancestors,
};
use ou_model_hooks::DashboardUrl;
use ou_monitor::schedule::normalize_interval;
use ou_workers::executors::monitor_status_timelines::{
    repair_stale_open_rows, STALE_OPEN_ROW_BATCH_SIZE,
};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use uuid::Uuid;

const DEVICE_PAGE_SIZE: i64 = 10_000;
const MANUFACTURER_PAGE_SIZE: i64 = 500;
const MANUFACTURER_PAGE_ATTEMPTS: usize = 3;
const INTERVAL_PAGE_SIZE: i64 = 1000;

pub(super) async fn run_pre17_monitors_network_migration(
    name: &str,
    deps: &ExecutorDeps,
) -> Option<Result<(), String>> {
    match name {
        "CloseOrphanedMonitorStatusTimelineRows" => {
            Some(close_orphaned_monitor_status_timeline_rows(&deps.pool).await)
        }
        "BackfillMonitorBackedDeviceStatus" => {
            Some(backfill_monitor_backed_device_status(&deps.pool).await)
        }
        "BackfillMonitorBackedDeviceReachability" => {
            Some(backfill_monitor_backed_device_reachability(&deps.pool).await)
        }
        "NormalizeMonitoringInterval" => Some(normalize_monitoring_interval(&deps.pool).await),
        "RecordMonitoringOffOnStatusTimelines" => {
            Some(record_monitoring_off_on_status_timelines(deps).await)
        }
        "RestampDevicesOfMonitorsNotChecked" => {
            Some(restamp_devices_of_monitors_not_checked(&deps.pool).await)
        }
        "ResolveWhatMonitorsTurnedOffWouldHaveResolved" => {
            Some(resolve_what_monitors_turned_off_would_have_resolved(deps).await)
        }
        "BackfillNetworkDeviceManufacturer" => {
            Some(backfill_network_device_manufacturer(&deps.pool).await)
        }
        _ => None,
    }
}

// ============================================================================
// 1. CloseOrphanedMonitorStatusTimelineRows (#92)
// ============================================================================

async fn close_orphaned_monitor_status_timeline_rows(pool: &PgPool) -> Result<(), String> {
    let result = repair_stale_open_rows(pool, STALE_OPEN_ROW_BATCH_SIZE)
        .await
        .map_err(|err| err.to_string())?;
    tracing::info!(
        scanned = result.scanned,
        repaired = result.repaired,
        monitors = result.monitors_with_stale_rows,
        failed = result.failed_monitor_ids.len(),
        "CloseOrphanedMonitorStatusTimelineRows completed."
    );
    if !result.failed_monitor_ids.is_empty() {
        return Err(format!(
            "CloseOrphanedMonitorStatusTimelineRows failed for {} monitor(s): {:?}",
            result.failed_monitor_ids.len(),
            result.failed_monitor_ids
        ));
    }
    Ok(())
}

// ============================================================================
// Shared: refresh_stamped_monitor_status (#102, #106, #167)
// ============================================================================

/// Exact Rust port of `NetworkDeviceService.refreshStampedMonitorStatus`.
async fn refresh_stamped_monitor_status(
    pool: &PgPool,
    device_id: Uuid,
    clear_when_not_monitor_backed: bool,
) -> Result<bool, String> {
    let row = sqlx::query(
        r#"SELECT "projectId", "siteId", "monitoringMethod", "monitorId",
                  "currentMonitorStatusId", "isReachable"
           FROM "NetworkDevice"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(device_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| err.to_string())?;

    let Some(row) = row else {
        return Ok(false);
    };

    let project_id: Uuid = row.try_get("projectId").map_err(|err| err.to_string())?;
    let site_id: Option<Uuid> = row.try_get("siteId").map_err(|err| err.to_string())?;
    let monitoring_method: Option<String> = row
        .try_get("monitoringMethod")
        .map_err(|err| err.to_string())?;
    let monitor_id: Option<Uuid> = row.try_get("monitorId").map_err(|err| err.to_string())?;
    let current_status_id: Option<Uuid> = row
        .try_get("currentMonitorStatusId")
        .map_err(|err| err.to_string())?;
    let current_reachable: Option<bool> =
        row.try_get("isReachable").map_err(|err| err.to_string())?;

    let backed = is_monitor_backed(monitoring_method.as_deref());
    if !backed && !clear_when_not_monitor_backed {
        return Ok(false);
    }

    let mut next_status_id: Option<Uuid> = None;
    let mut next_reachable: Option<bool> = None;

    if backed {
        if let Some(monitor_id) = monitor_id {
            let monitor_row = sqlx::query(
                r#"SELECT m."currentMonitorStatusId", m."isArchived",
                          m."disableActiveMonitoring", ms."isOfflineState"
                   FROM "Monitor" m
                   LEFT JOIN "MonitorStatus" ms
                     ON ms."_id" = m."currentMonitorStatusId" AND ms."deletedAt" IS NULL
                   WHERE m."_id" = $1 AND m."projectId" = $2 AND m."deletedAt" IS NULL"#,
            )
            .bind(monitor_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .map_err(|err| err.to_string())?;

            if let Some(m) = monitor_row {
                let is_archived: Option<bool> = m.try_get("isArchived").ok().flatten();
                let is_disabled: Option<bool> = m.try_get("disableActiveMonitoring").ok().flatten();
                if is_archived != Some(true) && is_disabled != Some(true) {
                    let status_id: Option<Uuid> =
                        m.try_get("currentMonitorStatusId").ok().flatten();
                    let is_offline: Option<bool> = m.try_get("isOfflineState").ok().flatten();
                    next_status_id = status_id;
                    if status_id.is_some() {
                        next_reachable = Some(is_offline != Some(true));
                    }
                }
            }
        }
    }

    if current_status_id == next_status_id && current_reachable == next_reachable {
        return Ok(false);
    }

    sqlx::query(
        r#"UPDATE "NetworkDevice"
           SET "currentMonitorStatusId" = $2,
               "isReachable" = $3,
               "updatedAt" = now(),
               "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(device_id)
    .bind(next_status_id)
    .bind(next_reachable)
    .execute(pool)
    .await
    .map_err(|err| err.to_string())?;

    if let Some(site_id) = site_id {
        request_rollups_for_sites_and_ancestors(pool, project_id, &[site_id]).await;
    }

    Ok(true)
}

// ============================================================================
// 2. BackfillMonitorBackedDeviceStatus (#102)
// ============================================================================

async fn backfill_monitor_backed_device_status(pool: &PgPool) -> Result<(), String> {
    let mut after_id: Option<Uuid> = None;
    let mut refreshed: usize = 0;

    loop {
        let rows = match after_id {
            Some(cursor) => sqlx::query(
                r#"SELECT "_id", "monitoringMethod"
                   FROM "NetworkDevice"
                   WHERE "monitorId" IS NOT NULL
                     AND "deletedAt" IS NULL
                     AND "_id" > $2
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(DEVICE_PAGE_SIZE)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(|err| err.to_string())?,
            None => sqlx::query(
                r#"SELECT "_id", "monitoringMethod"
                   FROM "NetworkDevice"
                   WHERE "monitorId" IS NOT NULL
                     AND "deletedAt" IS NULL
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(DEVICE_PAGE_SIZE)
            .fetch_all(pool)
            .await
            .map_err(|err| err.to_string())?,
        };

        let len = rows.len();
        let mut last = None;
        for row in rows {
            let device_id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
            last = Some(device_id);
            let method: Option<String> = row.try_get("monitoringMethod").ok().flatten();
            if !is_monitor_backed(method.as_deref()) {
                continue;
            }
            match refresh_stamped_monitor_status(pool, device_id, false).await {
                Ok(true) => refreshed += 1,
                Ok(false) => {}
                Err(err) => {
                    tracing::error!(
                        %device_id,
                        error = %err,
                        "BackfillMonitorBackedDeviceStatus: failed refreshing device"
                    );
                }
            }
        }
        if (len as i64) < DEVICE_PAGE_SIZE {
            break;
        }
        after_id = last;
    }

    tracing::info!("BackfillMonitorBackedDeviceStatus: refreshed {refreshed} device(s).");
    Ok(())
}

// ============================================================================
// 3. BackfillMonitorBackedDeviceReachability (#106)
// ============================================================================

async fn backfill_monitor_backed_device_reachability(pool: &PgPool) -> Result<(), String> {
    let mut after_id: Option<Uuid> = None;
    let mut cleaned: usize = 0;

    loop {
        let rows = match after_id {
            Some(cursor) => sqlx::query(
                r#"SELECT "_id", "monitoringMethod",
                          ("lastSeenAt" IS NOT NULL
                           OR "lastPolledAt" IS NOT NULL
                           OR "isSnmpReachable" IS NOT NULL
                           OR "lastSnmpSeenAt" IS NOT NULL
                           OR "interfacesUp" IS NOT NULL
                           OR "interfacesDown" IS NOT NULL) AS "hasResidue"
                   FROM "NetworkDevice"
                   WHERE "deletedAt" IS NULL AND "_id" > $2
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(DEVICE_PAGE_SIZE)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(|err| err.to_string())?,
            None => sqlx::query(
                r#"SELECT "_id", "monitoringMethod",
                          ("lastSeenAt" IS NOT NULL
                           OR "lastPolledAt" IS NOT NULL
                           OR "isSnmpReachable" IS NOT NULL
                           OR "lastSnmpSeenAt" IS NOT NULL
                           OR "interfacesUp" IS NOT NULL
                           OR "interfacesDown" IS NOT NULL) AS "hasResidue"
                   FROM "NetworkDevice"
                   WHERE "deletedAt" IS NULL
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(DEVICE_PAGE_SIZE)
            .fetch_all(pool)
            .await
            .map_err(|err| err.to_string())?,
        };

        let len = rows.len();
        let mut last = None;
        for row in rows {
            let device_id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
            last = Some(device_id);
            let method: Option<String> = row.try_get("monitoringMethod").ok().flatten();
            if !is_monitor_backed(method.as_deref()) {
                continue;
            }
            let has_residue: bool = row.try_get("hasResidue").unwrap_or(false);
            if has_residue {
                if let Err(err) = sqlx::query(
                    r#"UPDATE "NetworkDevice"
                       SET "lastSeenAt" = NULL,
                           "lastPolledAt" = NULL,
                           "isSnmpReachable" = NULL,
                           "lastSnmpSeenAt" = NULL,
                           "interfacesUp" = NULL,
                           "interfacesDown" = NULL,
                           "updatedAt" = now(),
                           "version" = "version" + 1
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(device_id)
                .execute(pool)
                .await
                {
                    tracing::error!(
                        %device_id,
                        error = %err,
                        "BackfillMonitorBackedDeviceReachability: failed clearing poll residue"
                    );
                    continue;
                }
            }
            match refresh_stamped_monitor_status(pool, device_id, false).await {
                Ok(changed) => {
                    if has_residue || changed {
                        cleaned += 1;
                    }
                }
                Err(err) => {
                    tracing::error!(
                        %device_id,
                        error = %err,
                        "BackfillMonitorBackedDeviceReachability: failed refreshing device"
                    );
                }
            }
        }
        if (len as i64) < DEVICE_PAGE_SIZE {
            break;
        }
        after_id = last;
    }

    tracing::info!("BackfillMonitorBackedDeviceReachability: updated {cleaned} device(s).");
    Ok(())
}

// ============================================================================
// 4. NormalizeMonitoringInterval (#114)
// ============================================================================

async fn normalize_monitoring_interval(pool: &PgPool) -> Result<(), String> {
    let mut normalized_count: usize = 0;
    let mut unrecognized_count: usize = 0;
    let mut samples: Vec<String> = Vec::new();

    for table in ["MonitorTemplate", "Monitor"] {
        let mut after_id: Option<Uuid> = None;
        let select_first = format!(
            r#"SELECT "_id", "monitoringInterval"
               FROM "{table}"
               WHERE "deletedAt" IS NULL
               ORDER BY "_id" ASC
               LIMIT $1"#
        );
        let select_cursor = format!(
            r#"SELECT "_id", "monitoringInterval"
               FROM "{table}"
               WHERE "deletedAt" IS NULL AND "_id" > $2
               ORDER BY "_id" ASC
               LIMIT $1"#
        );
        let update_sql = format!(
            r#"UPDATE "{table}"
               SET "monitoringInterval" = $2,
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        );

        loop {
            let rows = match after_id {
                Some(cursor) => sqlx::query(sqlx::AssertSqlSafe(select_cursor.as_str()))
                    .bind(INTERVAL_PAGE_SIZE)
                    .bind(cursor)
                    .fetch_all(pool)
                    .await
                    .map_err(|err| err.to_string())?,
                None => sqlx::query(sqlx::AssertSqlSafe(select_first.as_str()))
                    .bind(INTERVAL_PAGE_SIZE)
                    .fetch_all(pool)
                    .await
                    .map_err(|err| err.to_string())?,
            };
            let len = rows.len();
            let mut last = None;
            for row in rows {
                let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
                last = Some(id);
                let raw: Option<String> = row.try_get("monitoringInterval").ok().flatten();
                let Some(raw) = raw else {
                    continue;
                };
                if raw.split_whitespace().next().is_none() {
                    continue;
                }
                match normalize_interval(&raw) {
                    None => {
                        unrecognized_count += 1;
                        if samples.len() < 50 {
                            samples.push(format!("{table}:{id}={raw:?}"));
                        }
                    }
                    Some(canonical) if canonical == raw => {}
                    Some(canonical) => {
                        match sqlx::query(sqlx::AssertSqlSafe(update_sql.as_str()))
                            .bind(id)
                            .bind(&canonical)
                            .execute(pool)
                            .await
                        {
                            Ok(_) => normalized_count += 1,
                            Err(err) => {
                                tracing::error!(
                                    %id,
                                    table,
                                    error = %err,
                                    "NormalizeMonitoringInterval: failed updating row"
                                );
                            }
                        }
                    }
                }
            }
            if (len as i64) < INTERVAL_PAGE_SIZE {
                break;
            }
            after_id = last;
        }
    }

    if unrecognized_count > 0 {
        tracing::warn!(
            unrecognized = unrecognized_count,
            samples = ?samples,
            "NormalizeMonitoringInterval: left unrecognized intervals unchanged."
        );
    }
    tracing::info!("NormalizeMonitoringInterval: normalized {normalized_count} interval(s).");
    Ok(())
}

// ============================================================================
// 5. RecordMonitoringOffOnStatusTimelines (#165)
// ============================================================================

async fn record_monitoring_off_on_status_timelines(deps: &ExecutorDeps) -> Result<(), String> {
    let dashboard_url = DashboardUrl::from_env(&deps.env);
    let mut after_id: Option<Uuid> = None;
    let mut recorded: usize = 0;

    loop {
        let ids: Vec<Uuid> = match after_id {
            Some(cursor) => sqlx::query_scalar(
                r#"SELECT "_id" FROM "Monitor"
                   WHERE "disableActiveMonitoring" = true
                     AND "deletedAt" IS NULL
                     AND "_id" > $2
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(DEVICE_PAGE_SIZE)
            .bind(cursor)
            .fetch_all(&deps.pool)
            .await
            .map_err(|err| err.to_string())?,
            None => sqlx::query_scalar(
                r#"SELECT "_id" FROM "Monitor"
                   WHERE "disableActiveMonitoring" = true
                     AND "deletedAt" IS NULL
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(DEVICE_PAGE_SIZE)
            .fetch_all(&deps.pool)
            .await
            .map_err(|err| err.to_string())?,
        };
        if ids.is_empty() {
            break;
        }
        let len = ids.len();
        let last = ids.last().copied();
        for monitor_id in ids {
            match record_monitoring_switch(&deps.service, &dashboard_url, monitor_id, true, None)
                .await
            {
                Ok(true) => recorded += 1,
                Ok(false) => {}
                Err(err) => {
                    tracing::error!(
                        %monitor_id,
                        error = %err,
                        "RecordMonitoringOffOnStatusTimelines: failed recording switch"
                    );
                }
            }
        }
        if (len as i64) < DEVICE_PAGE_SIZE {
            break;
        }
        after_id = last;
    }

    tracing::info!(
        "RecordMonitoringOffOnStatusTimelines: recorded monitoring-off timeline on {recorded} monitor(s)."
    );
    Ok(())
}

// ============================================================================
// 6. RestampDevicesOfMonitorsNotChecked (#167)
// ============================================================================

async fn restamp_devices_of_monitors_not_checked(pool: &PgPool) -> Result<(), String> {
    let mut after_id: Option<Uuid> = None;
    let mut restamped: usize = 0;

    loop {
        let rows = match after_id {
            Some(cursor) => sqlx::query(
                r#"SELECT "_id", "monitorId", "monitoringMethod",
                          "currentMonitorStatusId", "isReachable"
                   FROM "NetworkDevice"
                   WHERE "monitorId" IS NOT NULL
                     AND "deletedAt" IS NULL
                     AND "_id" > $2
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(DEVICE_PAGE_SIZE)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(|err| err.to_string())?,
            None => sqlx::query(
                r#"SELECT "_id", "monitorId", "monitoringMethod",
                          "currentMonitorStatusId", "isReachable"
                   FROM "NetworkDevice"
                   WHERE "monitorId" IS NOT NULL
                     AND "deletedAt" IS NULL
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(DEVICE_PAGE_SIZE)
            .fetch_all(pool)
            .await
            .map_err(|err| err.to_string())?,
        };

        let len = rows.len();
        let mut last = None;
        let mut candidates: Vec<(Uuid, Uuid)> = Vec::new();
        let mut monitor_id_set: HashSet<Uuid> = HashSet::new();

        for row in rows {
            let device_id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
            last = Some(device_id);
            let monitor_id: Option<Uuid> = row.try_get("monitorId").ok().flatten();
            let method: Option<String> = row.try_get("monitoringMethod").ok().flatten();
            let status_id: Option<Uuid> = row.try_get("currentMonitorStatusId").ok().flatten();
            let reachable: Option<bool> = row.try_get("isReachable").ok().flatten();
            let Some(monitor_id) = monitor_id else {
                continue;
            };
            if is_monitor_backed(method.as_deref()) && (status_id.is_some() || reachable.is_some())
            {
                candidates.push((device_id, monitor_id));
                monitor_id_set.insert(monitor_id);
            }
        }

        if !monitor_id_set.is_empty() {
            let monitor_ids: Vec<Uuid> = monitor_id_set.into_iter().collect();
            let monitor_rows = sqlx::query(
                r#"SELECT "_id", "isArchived", "disableActiveMonitoring"
                   FROM "Monitor"
                   WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
            )
            .bind(&monitor_ids)
            .fetch_all(pool)
            .await
            .map_err(|err| err.to_string())?;

            let mut not_checked_ids: HashSet<Uuid> = HashSet::new();
            for m in monitor_rows {
                let id: Uuid = m.try_get("_id").map_err(|err| err.to_string())?;
                let archived: Option<bool> = m.try_get("isArchived").ok().flatten();
                let disabled: Option<bool> = m.try_get("disableActiveMonitoring").ok().flatten();
                if archived == Some(true) || disabled == Some(true) {
                    not_checked_ids.insert(id);
                }
            }

            for (device_id, monitor_id) in candidates {
                if !not_checked_ids.contains(&monitor_id) {
                    continue;
                }
                match refresh_stamped_monitor_status(pool, device_id, false).await {
                    Ok(true) => restamped += 1,
                    Ok(false) => {}
                    Err(err) => {
                        tracing::error!(
                            %device_id,
                            error = %err,
                            "RestampDevicesOfMonitorsNotChecked: failed restamping device"
                        );
                    }
                }
            }
        }

        if (len as i64) < DEVICE_PAGE_SIZE {
            break;
        }
        after_id = last;
    }

    tracing::info!("RestampDevicesOfMonitorsNotChecked: restamped {restamped} device(s).");
    Ok(())
}

// ============================================================================
// 7. ResolveWhatMonitorsTurnedOffWouldHaveResolved (#179)
// ============================================================================

async fn load_resolved_and_unresolved_state_ids(
    pool: &PgPool,
    state_table: &str,
    project_id: Uuid,
) -> Option<(Uuid, Vec<Uuid>)> {
    let sql = format!(
        r#"SELECT "_id", "order", COALESCE("isResolvedState", false) AS "isResolvedState"
           FROM "{state_table}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC NULLS LAST, "_id" ASC"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .fetch_all(pool)
        .await
        .ok()?;
    let mut resolved_id: Option<Uuid> = None;
    let mut resolved_order: Option<i16> = None;
    let mut parsed: Vec<(Uuid, Option<i16>, bool)> = Vec::with_capacity(rows.len());
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let order: Option<i16> = row.try_get("order").ok().flatten();
        let is_res: bool = row.try_get("isResolvedState").unwrap_or(false);
        if resolved_id.is_none() && is_res {
            resolved_id = Some(id);
            resolved_order = order;
        }
        parsed.push((id, order, is_res));
    }
    let resolved_id = resolved_id?;
    let unresolved: Vec<Uuid> = parsed
        .into_iter()
        .filter(|&(id, order, is_res)| {
            if is_res || id == resolved_id {
                return false;
            }
            match (order, resolved_order) {
                (Some(o), Some(ro)) => o < ro,
                _ => true,
            }
        })
        .map(|(id, _, _)| id)
        .collect();
    if unresolved.is_empty() {
        return None;
    }
    Some((resolved_id, unresolved))
}

/// Fail-safe check: returns `true` on any DB error so an incident a human may
/// have worked on is left open.
async fn has_person_worked_on_incident(pool: &PgPool, incident_id: Uuid) -> bool {
    for table in [
        "IncidentStateTimeline",
        "IncidentInternalNote",
        "IncidentPublicNote",
    ] {
        let sql = format!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "{table}"
                   WHERE "incidentId" = $1
                     AND "createdByUserId" IS NOT NULL
                     AND "deletedAt" IS NULL
               )"#
        );
        match sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(incident_id)
            .fetch_one(pool)
            .await
        {
            Ok(true) => return true,
            Ok(false) => {}
            Err(err) => {
                tracing::error!(
                    %incident_id,
                    table,
                    error = %err,
                    "ResolveWhatMonitorsTurnedOffWouldHaveResolved: fail-safe leaving incident open"
                );
                return true;
            }
        }
    }
    false
}

/// Fail-safe check: returns `true` on any DB error so an alert a human may have
/// worked on is left open.
async fn has_person_worked_on_alert(pool: &PgPool, alert_id: Uuid) -> bool {
    for table in ["AlertStateTimeline", "AlertInternalNote"] {
        let sql = format!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "{table}"
                   WHERE "alertId" = $1
                     AND "createdByUserId" IS NOT NULL
                     AND "deletedAt" IS NULL
               )"#
        );
        match sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(alert_id)
            .fetch_one(pool)
            .await
        {
            Ok(true) => return true,
            Ok(false) => {}
            Err(err) => {
                tracing::error!(
                    %alert_id,
                    table,
                    error = %err,
                    "ResolveWhatMonitorsTurnedOffWouldHaveResolved: fail-safe leaving alert open"
                );
                return true;
            }
        }
    }
    false
}

fn escape_md_inline(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(
            ch,
            '\\' | '`'
                | '*'
                | '_'
                | '{'
                | '}'
                | '['
                | ']'
                | '('
                | ')'
                | '#'
                | '+'
                | '-'
                | '.'
                | '!'
                | '|'
                | '~'
                | '>'
                | '<'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

async fn resolve_what_monitors_turned_off_would_have_resolved(
    deps: &ExecutorDeps,
) -> Result<(), String> {
    let Some(inc_timeline_table) = find_table("IncidentStateTimeline") else {
        return Err("IncidentStateTimeline table metadata missing".to_string());
    };
    let Some(alert_timeline_table) = find_table("AlertStateTimeline") else {
        return Err("AlertStateTimeline table metadata missing".to_string());
    };
    let root = InteractionProps::root();

    let mut after_id: Option<Uuid> = None;
    let mut resolved_incidents: usize = 0;
    let mut resolved_alerts: usize = 0;

    loop {
        let monitor_ids: Vec<Uuid> = match after_id {
            Some(cursor) => sqlx::query_scalar(
                r#"SELECT "_id" FROM "Monitor"
                   WHERE "disableActiveMonitoring" = true
                     AND "isArchived" = false
                     AND "deletedAt" IS NULL
                     AND "_id" > $2
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(DEVICE_PAGE_SIZE)
            .bind(cursor)
            .fetch_all(&deps.pool)
            .await
            .map_err(|err| err.to_string())?,
            None => sqlx::query_scalar(
                r#"SELECT "_id" FROM "Monitor"
                   WHERE "disableActiveMonitoring" = true
                     AND "isArchived" = false
                     AND "deletedAt" IS NULL
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(DEVICE_PAGE_SIZE)
            .fetch_all(&deps.pool)
            .await
            .map_err(|err| err.to_string())?,
        };

        if monitor_ids.is_empty() {
            break;
        }
        let len = monitor_ids.len();
        let last = monitor_ids.last().copied();

        for monitor_id in monitor_ids {
            let row = match sqlx::query(
                r#"SELECT "projectId", "name", "monitorSteps", "disableActiveMonitoring"
                   FROM "Monitor"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(monitor_id)
            .fetch_optional(&deps.pool)
            .await
            {
                Ok(Some(r)) => r,
                Ok(None) => continue,
                Err(err) => {
                    tracing::error!(
                        %monitor_id,
                        error = %err,
                        "ResolveWhatMonitorsTurnedOffWouldHaveResolved: failed re-reading monitor"
                    );
                    continue;
                }
            };
            let disabled: Option<bool> = row.try_get("disableActiveMonitoring").ok().flatten();
            if disabled != Some(true) {
                continue;
            }
            let Ok(project_id) = row.try_get::<Uuid, _>("projectId") else {
                continue;
            };
            let name: String = row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .unwrap_or_default();
            let steps: Option<Value> = row.try_get("monitorSteps").ok().flatten();
            let templates = extract_auto_resolve_templates(steps.as_ref());
            if templates.is_empty() {
                continue;
            }
            let escaped_name = escape_md_inline(&name);

            // Incidents
            if !templates.incidents.is_empty() {
                if let Some((resolved_state_id, unresolved_ids)) =
                    load_resolved_and_unresolved_state_ids(&deps.pool, "IncidentState", project_id)
                        .await
                {
                    let inc_rows = match sqlx::query(
                        r#"SELECT i."_id", i."createdCriteriaId", i."createdIncidentTemplateId"
                           FROM "Incident" i
                           INNER JOIN "IncidentMonitor" im ON im."incidentId" = i."_id"
                           WHERE im."monitorId" = $1
                             AND i."projectId" = $2
                             AND i."currentIncidentStateId" = ANY($3::uuid[])
                             AND i."deletedAt" IS NULL
                           LIMIT 10000"#,
                    )
                    .bind(monitor_id)
                    .bind(project_id)
                    .bind(&unresolved_ids)
                    .fetch_all(&deps.pool)
                    .await
                    {
                        Ok(rows) => rows,
                        Err(err) => {
                            tracing::error!(
                                %monitor_id,
                                error = %err,
                                "ResolveWhatMonitorsTurnedOffWouldHaveResolved: failed loading incidents"
                            );
                            Vec::new()
                        }
                    };

                    let root_cause = format!(
                        "Monitoring is off for the monitor **{escaped_name}**. This incident was set to resolve on its own once the monitor recovered, and nothing checks the monitor while its monitoring is off, so it was resolved when OneUptime was upgraded. If monitoring is turned back on while the problem is still there, a new incident is opened."
                    );

                    for inc in inc_rows {
                        let Ok(incident_id) = inc.try_get::<Uuid, _>("_id") else {
                            continue;
                        };
                        let criteria_id: Option<String> =
                            inc.try_get("createdCriteriaId").ok().flatten();
                        let template_id: Option<String> =
                            inc.try_get("createdIncidentTemplateId").ok().flatten();
                        if !templates
                            .matches_incident(criteria_id.as_deref(), template_id.as_deref())
                        {
                            continue;
                        }
                        if has_person_worked_on_incident(&deps.pool, incident_id).await {
                            continue;
                        }
                        let mut data = Map::new();
                        data.insert("projectId".to_string(), json!(project_id.to_string()));
                        data.insert("incidentId".to_string(), json!(incident_id.to_string()));
                        data.insert(
                            "incidentStateId".to_string(),
                            json!(resolved_state_id.to_string()),
                        );
                        data.insert("rootCause".to_string(), json!(root_cause));
                        match deps
                            .service
                            .create_with(inc_timeline_table, CreateBy::new(data, root.clone()))
                            .await
                        {
                            Ok(_) => resolved_incidents += 1,
                            Err(DbError::BadData(msg))
                                if msg == "Incident state cannot be same as previous state." => {}
                            Err(err) => {
                                tracing::error!(
                                    %incident_id,
                                    error = %err,
                                    "ResolveWhatMonitorsTurnedOffWouldHaveResolved: failed resolving incident"
                                );
                            }
                        }
                    }
                }
            }

            // Alerts
            if !templates.alerts.is_empty() {
                if let Some((resolved_state_id, unresolved_ids)) =
                    load_resolved_and_unresolved_state_ids(&deps.pool, "AlertState", project_id)
                        .await
                {
                    let alert_rows = match sqlx::query(
                        r#"SELECT "_id", "createdCriteriaId"
                           FROM "Alert"
                           WHERE "monitorId" = $1
                             AND "projectId" = $2
                             AND "currentAlertStateId" = ANY($3::uuid[])
                             AND "deletedAt" IS NULL
                           LIMIT 10000"#,
                    )
                    .bind(monitor_id)
                    .bind(project_id)
                    .bind(&unresolved_ids)
                    .fetch_all(&deps.pool)
                    .await
                    {
                        Ok(rows) => rows,
                        Err(err) => {
                            tracing::error!(
                                %monitor_id,
                                error = %err,
                                "ResolveWhatMonitorsTurnedOffWouldHaveResolved: failed loading alerts"
                            );
                            Vec::new()
                        }
                    };

                    let root_cause = format!(
                        "Monitoring is off for the monitor **{escaped_name}**. This alert was set to resolve on its own once the monitor recovered, and nothing checks the monitor while its monitoring is off, so it was resolved when OneUptime was upgraded. If monitoring is turned back on while the problem is still there, a new alert is opened."
                    );

                    for al in alert_rows {
                        let Ok(alert_id) = al.try_get::<Uuid, _>("_id") else {
                            continue;
                        };
                        let criteria_id: Option<String> =
                            al.try_get("createdCriteriaId").ok().flatten();
                        if !templates.matches_alert(criteria_id.as_deref()) {
                            continue;
                        }
                        if has_person_worked_on_alert(&deps.pool, alert_id).await {
                            continue;
                        }
                        let mut data = Map::new();
                        data.insert("projectId".to_string(), json!(project_id.to_string()));
                        data.insert("alertId".to_string(), json!(alert_id.to_string()));
                        data.insert(
                            "alertStateId".to_string(),
                            json!(resolved_state_id.to_string()),
                        );
                        data.insert("rootCause".to_string(), json!(root_cause));
                        match deps
                            .service
                            .create_with(alert_timeline_table, CreateBy::new(data, root.clone()))
                            .await
                        {
                            Ok(_) => resolved_alerts += 1,
                            Err(DbError::BadData(msg))
                                if msg == "Alert state cannot be same as previous state." => {}
                            Err(err) => {
                                tracing::error!(
                                    %alert_id,
                                    error = %err,
                                    "ResolveWhatMonitorsTurnedOffWouldHaveResolved: failed resolving alert"
                                );
                            }
                        }
                    }
                }
            }
        }

        if (len as i64) < DEVICE_PAGE_SIZE {
            break;
        }
        after_id = last;
    }

    tracing::info!(
        "ResolveWhatMonitorsTurnedOffWouldHaveResolved: resolved {resolved_incidents} incident(s) and {resolved_alerts} alert(s)."
    );
    Ok(())
}

// ============================================================================
// 8. BackfillNetworkDeviceManufacturer (#192)
// ============================================================================

async fn backfill_network_device_manufacturer(pool: &PgPool) -> Result<(), String> {
    let mut after_id: Option<Uuid> = None;
    let mut updated_total: u64 = 0;

    loop {
        let ids: Vec<Uuid> = match after_id {
            Some(cursor) => sqlx::query_scalar(
                r#"SELECT "_id" FROM "NetworkDevice"
                   WHERE "deletedAt" IS NULL AND "_id" > $2
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(MANUFACTURER_PAGE_SIZE)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(|err| err.to_string())?,
            None => sqlx::query_scalar(
                r#"SELECT "_id" FROM "NetworkDevice"
                   WHERE "deletedAt" IS NULL
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(MANUFACTURER_PAGE_SIZE)
            .fetch_all(pool)
            .await
            .map_err(|err| err.to_string())?,
        };

        if ids.is_empty() {
            break;
        }
        let len = ids.len();
        let last = ids.last().copied();

        let mut attempt = 0usize;
        loop {
            attempt += 1;
            match refresh_manufacturer(pool, &ids).await {
                Ok(n) => {
                    updated_total += n;
                    break;
                }
                Err(err) if attempt < MANUFACTURER_PAGE_ATTEMPTS => {
                    tracing::warn!(
                        attempt,
                        error = %err,
                        "BackfillNetworkDeviceManufacturer: page attempt failed, retrying"
                    );
                }
                Err(err) => {
                    return Err(format!(
                        "BackfillNetworkDeviceManufacturer failed after {attempt} attempts: {err}"
                    ));
                }
            }
        }

        if (len as i64) < MANUFACTURER_PAGE_SIZE {
            break;
        }
        after_id = last;
    }

    tracing::info!(
        "BackfillNetworkDeviceManufacturer: refreshed manufacturer on {updated_total} device(s)."
    );
    Ok(())
}
