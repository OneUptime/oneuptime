//! Auto-resolution of open incidents and alerts when monitor template criteria change.

use super::super::*;

pub(in super::super) const RUN_TEMPLATE_CHANGES_JOB_NAME: &str =
    "MonitorTemplate:RunTemplateChanges";

/// Reads `"autoProvisionedNetworkDeviceId"` from PostgreSQL `"Monitor"` when backed by Postgres,
/// falling back to `mon.network_device_id` on in-memory stores.
pub(in super::super) async fn lookup_auto_provisioned_device_id(
    state: &CoreDomainState,
    mon: &MonitorRecord,
) -> Option<String> {
    if let Some(pool) = state.store.pg_pool() {
        let Ok(monitor_uuid) = Uuid::parse_str(&mon.id) else {
            return None;
        };
        let res: Result<Option<Option<Uuid>>, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT "autoProvisionedNetworkDeviceId"
               FROM "Monitor"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(monitor_uuid)
        .fetch_optional(pool)
        .await;
        return res.ok().flatten().flatten().map(|id| id.to_string());
    }
    mon.network_device_id.clone()
}

/// Resolves open incidents and alerts whose opening criteria (or auto-resolving template)
/// were removed from `monitor` by a template sync/link/unlink (`MonitorCriteriaReplaced.ts`).
/// Returns `(resolved_incident_count, resolved_alert_count)`. Never fails the caller's write.
pub(in super::super) async fn resolve_criteria_replaced_records(
    state: &CoreDomainState,
    monitor: &MonitorRecord,
    old_steps: Option<&Value>,
    new_steps: Option<&Value>,
    because: CriteriaReplacedBecause,
    template_name: &str,
) -> (usize, usize) {
    let removed_criteria = auto_resolve_templates_of_criteria_removed(old_steps, new_steps);
    let removed_templates = auto_resolve_templates_of_templates_removed(old_steps, new_steps);
    if removed_criteria.is_empty() && removed_templates.is_empty() {
        return (0, 0);
    }
    let Some(pool) = state.store.pg_pool() else {
        return (0, 0);
    };
    let (Ok(monitor_uuid), Ok(project_uuid)) = (
        Uuid::parse_str(&monitor.id),
        Uuid::parse_str(&monitor.project_id),
    ) else {
        return (0, 0);
    };

    let mut resolved_incidents = 0usize;
    let mut resolved_alerts = 0usize;

    let parts: [(&AutoResolveTemplateIds, bool); 2] =
        [(&removed_criteria, false), (&removed_templates, true)];

    for (templates, is_criteria_kept) in parts {
        if templates.is_empty() {
            continue;
        }
        let target = TemplateResolveTarget {
            project_id: project_uuid,
            monitor_id: monitor_uuid,
            monitor_name: &monitor.name,
            template_name,
            because,
            is_criteria_kept,
            templates,
        };
        if !templates.incidents.is_empty() {
            resolved_incidents +=
                resolve_open_incidents_for_templates(pool, state.records.as_deref(), &target).await;
        }
        if !templates.alerts.is_empty() {
            resolved_alerts +=
                resolve_open_alerts_for_templates(pool, state.records.as_deref(), &target).await;
        }
    }

    (resolved_incidents, resolved_alerts)
}

/// Context for auto-resolving open incidents or alerts when template criteria change.
pub(super) struct TemplateResolveTarget<'a> {
    pub(super) project_id: Uuid,
    pub(super) monitor_id: Uuid,
    pub(super) monitor_name: &'a str,
    pub(super) template_name: &'a str,
    pub(super) because: CriteriaReplacedBecause,
    pub(super) is_criteria_kept: bool,
    pub(super) templates: &'a AutoResolveTemplateIds,
}

async fn resolve_open_incidents_for_templates(
    pool: &sqlx::PgPool,
    records: Option<&PgService>,
    target: &TemplateResolveTarget<'_>,
) -> usize {
    let TemplateResolveTarget {
        project_id,
        monitor_id,
        monitor_name,
        template_name,
        because,
        is_criteria_kept,
        templates,
    } = *target;
    let open_rows = match sqlx::query(
        r#"SELECT i."_id", i."createdCriteriaId", i."createdIncidentTemplateId"
           FROM "Incident" i
           INNER JOIN "IncidentMonitor" im ON im."incidentId" = i."_id"
           INNER JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId" AND s."deletedAt" IS NULL
           WHERE im."monitorId" = $1
             AND i."projectId" = $2
             AND i."deletedAt" IS NULL
             AND COALESCE(s."isResolvedState", FALSE) = FALSE
             AND NOT COALESCE(
               s."order" >= (
                 SELECT MIN(r."order")
                 FROM "IncidentState" r
                 WHERE r."projectId" = $2
                   AND r."deletedAt" IS NULL
                   AND r."isResolvedState" = TRUE
                   AND r."order" IS NOT NULL
               ),
               FALSE
             )"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(
                monitor_id = %monitor_id,
                error = %err,
                "MonitorCriteriaReplaced: failed to read open incidents"
            );
            return 0;
        }
    };

    let matching_ids: Vec<Uuid> = open_rows
        .iter()
        .filter_map(|row| {
            let id: Uuid = row.try_get("_id").ok()?;
            let criteria_id: Option<String> = row.try_get("createdCriteriaId").ok().flatten();
            let template_id: Option<String> =
                row.try_get("createdIncidentTemplateId").ok().flatten();
            templates
                .matches_incident(criteria_id.as_deref(), template_id.as_deref())
                .then_some(id)
        })
        .collect();

    if matching_ids.is_empty() {
        return 0;
    }

    let resolved_state_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "IncidentState"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isResolvedState" = TRUE
           ORDER BY "order" ASC NULLS LAST, "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let Some(resolved_state_id) = resolved_state_id else {
        return 0;
    };

    let root_cause =
        criteria_replaced_root_cause(true, because, monitor_name, template_name, is_criteria_kept);
    let mut resolved_count = 0usize;

    if let (Some(service), Some(tl_table)) = (records, find_table("IncidentStateTimeline")) {
        for incident_id in matching_ids {
            let mut data = Map::new();
            data.insert("projectId".to_string(), json!(project_id));
            data.insert("incidentId".to_string(), json!(incident_id));
            data.insert("incidentStateId".to_string(), json!(resolved_state_id));
            data.insert("rootCause".to_string(), json!(&root_cause));
            data.insert(
                "shouldStatusPageSubscribersBeNotified".to_string(),
                json!(false),
            );
            match service
                .create_with(tl_table, CreateBy::new(data, InteractionProps::root()))
                .await
            {
                Ok(_) => resolved_count += 1,
                Err(DbError::BadData(ref msg))
                    if msg == "Incident state cannot be same as previous state." => {}
                Err(err) => {
                    tracing::warn!(
                        monitor_id = %monitor_id,
                        incident_id = %incident_id,
                        error = %err,
                        "MonitorCriteriaReplaced: failed to resolve incident via IncidentStateTimeline"
                    );
                }
            }
        }
        return resolved_count;
    }

    for incident_id in matching_ids {
        let updated = sqlx::query(
            r#"UPDATE "Incident" i
               SET "currentIncidentStateId" = $2,
                   "updatedAt" = NOW()
               FROM "IncidentState" s
               WHERE i."_id" = $1
                 AND i."projectId" = $3
                 AND i."deletedAt" IS NULL
                 AND s."_id" = i."currentIncidentStateId"
                 AND s."deletedAt" IS NULL
                 AND i."currentIncidentStateId" IS DISTINCT FROM $2
                 AND COALESCE(s."isResolvedState", FALSE) = FALSE
                 AND NOT COALESCE(
                   s."order" >= (
                     SELECT MIN(r."order")
                     FROM "IncidentState" r
                     WHERE r."projectId" = $3
                       AND r."deletedAt" IS NULL
                       AND r."isResolvedState" = TRUE
                       AND r."order" IS NOT NULL
                   ),
                   FALSE
                 )"#,
        )
        .bind(incident_id)
        .bind(resolved_state_id)
        .bind(project_id)
        .execute(pool)
        .await;

        let Ok(res) = updated else {
            continue;
        };
        if res.rows_affected() == 0 {
            continue;
        }

        let timeline_id = Uuid::new_v4();
        if let Err(err) = sqlx::query(
            r#"UPDATE "IncidentStateTimeline"
               SET "endsAt" = NOW(), "updatedAt" = NOW()
               WHERE "incidentId" = $1
                 AND "endsAt" IS NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(incident_id)
        .execute(pool)
        .await
        {
            tracing::warn!(
                monitor_id = %monitor_id,
                incident_id = %incident_id,
                error = %err,
                "MonitorCriteriaReplaced: failed to close prior IncidentStateTimeline row"
            );
        }

        if let Err(err) = sqlx::query(
            r#"INSERT INTO "IncidentStateTimeline" (
                   "_id", "projectId", "incidentId", "incidentStateId",
                   "rootCause", "startsAt", "isOwnerNotified",
                   "shouldStatusPageSubscribersBeNotified", "subscriberNotificationStatus",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, $5, NOW(), FALSE, FALSE, 'Skipped', 1, 'System', NOW(), NOW())"#,
        )
        .bind(timeline_id)
        .bind(project_id)
        .bind(incident_id)
        .bind(resolved_state_id)
        .bind(&root_cause)
        .execute(pool)
        .await
        {
            tracing::warn!(
                monitor_id = %monitor_id,
                incident_id = %incident_id,
                error = %err,
                "MonitorCriteriaReplaced: failed to insert IncidentStateTimeline row"
            );
        }

        resolved_count += 1;
    }

    resolved_count
}

async fn resolve_open_alerts_for_templates(
    pool: &sqlx::PgPool,
    records: Option<&PgService>,
    target: &TemplateResolveTarget<'_>,
) -> usize {
    let TemplateResolveTarget {
        project_id,
        monitor_id,
        monitor_name,
        template_name,
        because,
        is_criteria_kept,
        templates,
    } = *target;
    let open_rows = match sqlx::query(
        r#"SELECT a."_id", a."createdCriteriaId"
           FROM "Alert" a
           INNER JOIN "AlertState" s ON s."_id" = a."currentAlertStateId" AND s."deletedAt" IS NULL
           WHERE a."monitorId" = $1
             AND a."projectId" = $2
             AND a."deletedAt" IS NULL
             AND COALESCE(s."isResolvedState", FALSE) = FALSE
             AND NOT COALESCE(
               s."order" >= (
                 SELECT MIN(r."order")
                 FROM "AlertState" r
                 WHERE r."projectId" = $2
                   AND r."deletedAt" IS NULL
                   AND r."isResolvedState" = TRUE
                   AND r."order" IS NOT NULL
               ),
               FALSE
             )"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(
                monitor_id = %monitor_id,
                error = %err,
                "MonitorCriteriaReplaced: failed to read open alerts"
            );
            return 0;
        }
    };

    let matching_ids: Vec<Uuid> = open_rows
        .iter()
        .filter_map(|row| {
            let id: Uuid = row.try_get("_id").ok()?;
            let criteria_id: Option<String> = row.try_get("createdCriteriaId").ok().flatten();
            templates
                .matches_alert(criteria_id.as_deref())
                .then_some(id)
        })
        .collect();

    if matching_ids.is_empty() {
        return 0;
    }

    let resolved_state_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "AlertState"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isResolvedState" = TRUE
           ORDER BY "order" ASC NULLS LAST, "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let Some(resolved_state_id) = resolved_state_id else {
        return 0;
    };

    let root_cause = criteria_replaced_root_cause(
        false,
        because,
        monitor_name,
        template_name,
        is_criteria_kept,
    );
    let mut resolved_count = 0usize;

    if let (Some(service), Some(tl_table)) = (records, find_table("AlertStateTimeline")) {
        for alert_id in matching_ids {
            let mut data = Map::new();
            data.insert("projectId".to_string(), json!(project_id));
            data.insert("alertId".to_string(), json!(alert_id));
            data.insert("alertStateId".to_string(), json!(resolved_state_id));
            data.insert("rootCause".to_string(), json!(&root_cause));
            match service
                .create_with(tl_table, CreateBy::new(data, InteractionProps::root()))
                .await
            {
                Ok(_) => resolved_count += 1,
                Err(DbError::BadData(ref msg))
                    if msg == "Alert state cannot be same as previous state." => {}
                Err(err) => {
                    tracing::warn!(
                        monitor_id = %monitor_id,
                        alert_id = %alert_id,
                        error = %err,
                        "MonitorCriteriaReplaced: failed to resolve alert via AlertStateTimeline"
                    );
                }
            }
        }
        return resolved_count;
    }

    for alert_id in matching_ids {
        let updated = sqlx::query(
            r#"UPDATE "Alert" a
               SET "currentAlertStateId" = $2,
                   "updatedAt" = NOW()
               FROM "AlertState" s
               WHERE a."_id" = $1
                 AND a."projectId" = $3
                 AND a."deletedAt" IS NULL
                 AND s."_id" = a."currentAlertStateId"
                 AND s."deletedAt" IS NULL
                 AND a."currentAlertStateId" IS DISTINCT FROM $2
                 AND COALESCE(s."isResolvedState", FALSE) = FALSE
                 AND NOT COALESCE(
                   s."order" >= (
                     SELECT MIN(r."order")
                     FROM "AlertState" r
                     WHERE r."projectId" = $3
                       AND r."deletedAt" IS NULL
                       AND r."isResolvedState" = TRUE
                       AND r."order" IS NOT NULL
                   ),
                   FALSE
                 )"#,
        )
        .bind(alert_id)
        .bind(resolved_state_id)
        .bind(project_id)
        .execute(pool)
        .await;

        let Ok(res) = updated else {
            continue;
        };
        if res.rows_affected() == 0 {
            continue;
        }

        let timeline_id = Uuid::new_v4();
        if let Err(err) = sqlx::query(
            r#"UPDATE "AlertStateTimeline"
               SET "endsAt" = NOW(), "updatedAt" = NOW()
               WHERE "alertId" = $1
                 AND "endsAt" IS NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(alert_id)
        .execute(pool)
        .await
        {
            tracing::warn!(
                monitor_id = %monitor_id,
                alert_id = %alert_id,
                error = %err,
                "MonitorCriteriaReplaced: failed to close prior AlertStateTimeline row"
            );
        }

        if let Err(err) = sqlx::query(
            r#"INSERT INTO "AlertStateTimeline" (
                   "_id", "projectId", "alertId", "alertStateId",
                   "rootCause", "startsAt", "isOwnerNotified",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, $5, NOW(), FALSE, 1, 'System', NOW(), NOW())"#,
        )
        .bind(timeline_id)
        .bind(project_id)
        .bind(alert_id)
        .bind(resolved_state_id)
        .bind(&root_cause)
        .execute(pool)
        .await
        {
            tracing::warn!(
                monitor_id = %monitor_id,
                alert_id = %alert_id,
                error = %err,
                "MonitorCriteriaReplaced: failed to insert AlertStateTimeline row"
            );
        }

        resolved_count += 1;
    }

    resolved_count
}
