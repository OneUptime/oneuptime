//! Recurring scheduled maintenance event generation from templates.

use super::*;

// ============================================================================
// 5. ScheduledMaintenance:ScheduleRecurringEvents (`#14420` Finding 1)
// ============================================================================

/// Relation mapping from `ScheduledMaintenanceTemplate*` join table to `ScheduledMaintenance`
/// `PgService` M2M field name, filtered to live rows belonging to the template's `projectId`.
const TEMPLATE_RELATIONS: [(&str, &str, &str, &str); 19] = [
    (
        "ScheduledMaintenanceTemplateMonitor",
        "monitorId",
        "Monitor",
        "monitors",
    ),
    (
        "ScheduledMaintenanceTemplateStatusPage",
        "statusPageId",
        "StatusPage",
        "statusPages",
    ),
    (
        "ScheduledMaintenanceTemplateLabel",
        "labelId",
        "Label",
        "labels",
    ),
    (
        "ScheduledMaintenanceTemplateHost",
        "hostId",
        "Host",
        "hosts",
    ),
    (
        "ScheduledMaintenanceTemplateKubernetesCluster",
        "kubernetesClusterId",
        "KubernetesCluster",
        "kubernetesClusters",
    ),
    (
        "ScheduledMaintenanceTemplateDockerHost",
        "dockerHostId",
        "DockerHost",
        "dockerHosts",
    ),
    (
        "ScheduledMaintenanceTemplatePodmanHost",
        "podmanHostId",
        "PodmanHost",
        "podmanHosts",
    ),
    (
        "ScheduledMaintenanceTemplateService",
        "serviceId",
        "Service",
        "services",
    ),
    (
        "ScheduledMaintenanceTemplateCephCluster",
        "cephClusterId",
        "CephCluster",
        "cephClusters",
    ),
    (
        "ScheduledMaintenanceTemplateCloudResource",
        "cloudResourceId",
        "CloudResource",
        "cloudResources",
    ),
    (
        "ScheduledMaintenanceTemplateDatabaseServer",
        "databaseServerId",
        "DatabaseServer",
        "databaseServers",
    ),
    (
        "ScheduledMaintenanceTemplateDockerSwarmCluster",
        "dockerSwarmClusterId",
        "DockerSwarmCluster",
        "dockerSwarmClusters",
    ),
    (
        "ScheduledMaintenanceTemplateIoTFleet",
        "iotFleetId",
        "IoTFleet",
        "iotFleets",
    ),
    (
        "ScheduledMaintenanceTemplateNetworkSite",
        "networkSiteId",
        "NetworkSite",
        "networkSites",
    ),
    (
        "ScheduledMaintenanceTemplateOpenStackCloud",
        "openStackCloudId",
        "OpenStackCloud",
        "openStackClouds",
    ),
    (
        "ScheduledMaintenanceTemplateProxmoxCluster",
        "proxmoxClusterId",
        "ProxmoxCluster",
        "proxmoxClusters",
    ),
    (
        "ScheduledMaintenanceTemplateStorageArray",
        "storageArrayId",
        "StorageArray",
        "storageArrays",
    ),
    (
        "ScheduledMaintenanceTemplateVMwareVCenter",
        "vmwareVCenterId",
        "VMwareVCenter",
        "vmwareVCenters",
    ),
    (
        "ScheduledMaintenanceTemplateXcpNgPool",
        "xcpNgPoolId",
        "XcpNgPool",
        "xcpNgPools",
    ),
];

/// Creates due recurring `ScheduledMaintenance` events from `ScheduledMaintenanceTemplate`
/// using DST-safe calendar recurrence, copying all template relations & owners and creating the
/// event through `deps.service.create_with` so hooks, rules, timelines, and reminders run.
pub async fn schedule_recurring_maintenance_events(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let maint_table = find_table("ScheduledMaintenance")
        .ok_or_else(|| HandlerError::Failed("ScheduledMaintenance table missing".to_string()))?;

    let mut after_id: Option<Uuid> = None;
    let mut created_count = 0u64;

    loop {
        if deadline.has_passed() {
            break;
        }
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "title", "description", "changeMonitorStatusToId",
                      "shouldStatusPageSubscribersBeNotifiedOnEventCreated",
                      "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing",
                      "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded",
                      "customFields", "recurringInterval",
                      "firstEventScheduledAt", "firstEventStartsAt", "firstEventEndsAt",
                      "scheduleNextEventAt", "sendSubscriberNotificationsOnBeforeTheEvent",
                      "timezone"
               FROM "ScheduledMaintenanceTemplate"
               WHERE "deletedAt" IS NULL
                 AND COALESCE("isRecurringEvent", FALSE) = TRUE
                 AND "scheduleNextEventAt" IS NOT NULL
                 AND "scheduleNextEventAt" <= $1
                 AND ($2::uuid IS NULL OR "_id" > $2)
               ORDER BY "_id" ASC
               LIMIT $3"#,
        )
        .bind(now)
        .bind(after_id)
        .bind(PAGE_SIZE)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;

        if rows.is_empty() {
            break;
        }

        for row in &rows {
            let tpl_id: Uuid = row.try_get("_id").map_err(failed)?;
            after_id = Some(tpl_id);
            if deadline.has_passed() {
                break;
            }
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;

            let res: Result<bool, String> = async {
                let first_scheduled: Option<DateTime<Utc>> =
                    row.try_get("firstEventScheduledAt").ok().flatten();
                let first_starts: Option<DateTime<Utc>> =
                    row.try_get("firstEventStartsAt").ok().flatten();
                let first_ends: Option<DateTime<Utc>> =
                    row.try_get("firstEventEndsAt").ok().flatten();
                let due_at: Option<DateTime<Utc>> =
                    row.try_get("scheduleNextEventAt").ok().flatten();
                let recurring_val: Option<Value> = row.try_get("recurringInterval").ok().flatten();
                let timezone: Option<String> = row.try_get("timezone").ok().flatten();

                let (Some(first_scheduled), Some(first_starts), Some(first_ends), Some(due_at)) =
                    (first_scheduled, first_starts, first_ends, due_at)
                else {
                    return Ok(false);
                };

                let Some(schedule) = MaintenanceTemplateSchedule::from_fields(
                    first_scheduled,
                    first_starts,
                    first_ends,
                    recurring_val.as_ref(),
                    timezone.as_deref(),
                ) else {
                    return Ok(false);
                };

                let due = schedule.due_event(due_at, now);

                // Persist next schedule time BEFORE creating the event so a transient failure
                // or slow hook cannot cause duplicate events on overlapping ticks.
                sqlx::query(
                    r#"UPDATE "ScheduledMaintenanceTemplate"
                       SET "scheduleNextEventAt" = $2,
                           "updatedAt" = NOW(),
                           "version" = "version" + 1
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(tpl_id)
                .bind(due.next_event_at)
                .execute(&deps.pool)
                .await
                .map_err(|e| e.to_string())?;

                let Some(event_times) = due.event else {
                    return Ok(false);
                };

                let title: String = row
                    .try_get::<Option<String>, _>("title")
                    .ok()
                    .flatten()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "Scheduled Maintenance".to_string());
                let description: Option<String> = row.try_get("description").ok().flatten();
                let change_mon_status: Option<Uuid> =
                    row.try_get("changeMonitorStatusToId").ok().flatten();
                let notify_created: bool = row
                    .try_get("shouldStatusPageSubscribersBeNotifiedOnEventCreated")
                    .unwrap_or(true);
                let notify_ongoing: bool = row
                    .try_get("shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing")
                    .unwrap_or(true);
                let notify_ended: bool = row
                    .try_get("shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded")
                    .unwrap_or(true);
                let custom_fields: Option<Value> = row.try_get("customFields").ok().flatten();
                let before_event_notifs: Option<Value> = row
                    .try_get("sendSubscriberNotificationsOnBeforeTheEvent")
                    .ok()
                    .flatten();

                let mut data = Map::new();
                data.insert("projectId".to_string(), json!(project_id.to_string()));
                data.insert("title".to_string(), json!(title));
                if let Some(desc) = description {
                    data.insert("description".to_string(), json!(desc));
                }
                data.insert(
                    "startsAt".to_string(),
                    json!(event_times.starts_at.to_rfc3339()),
                );
                // An event that ends before it starts is refused, and a template may have been
                // saved with such hours: its events are over as they start.
                let ends_at = event_times.ends_at.max(event_times.starts_at);
                data.insert("endsAt".to_string(), json!(ends_at.to_rfc3339()));
                if let Some(status_id) = change_mon_status {
                    // Verify status still exists in project before referencing it.
                    let exists: bool = sqlx::query_scalar(
                        r#"SELECT EXISTS(
                               SELECT 1 FROM "MonitorStatus"
                               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                           )"#,
                    )
                    .bind(status_id)
                    .bind(project_id)
                    .fetch_one(&deps.pool)
                    .await
                    .map_err(|e| e.to_string())?;
                    if exists {
                        data.insert(
                            "changeMonitorStatusToId".to_string(),
                            json!(status_id.to_string()),
                        );
                    }
                }
                data.insert(
                    "shouldStatusPageSubscribersBeNotifiedOnEventCreated".to_string(),
                    json!(notify_created),
                );
                data.insert(
                    "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing".to_string(),
                    json!(notify_ongoing),
                );
                data.insert(
                    "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded".to_string(),
                    json!(notify_ended),
                );
                if let Some(cf) = custom_fields {
                    data.insert("customFields".to_string(), cf);
                }
                if let Some(before_notifs) = before_event_notifs {
                    data.insert(
                        "sendSubscriberNotificationsOnBeforeTheEvent".to_string(),
                        before_notifs,
                    );
                }

                // Copy all live project-scoped M2M relations from the template.
                for (join_tbl, target_col, target_tbl, field_name) in TEMPLATE_RELATIONS {
                    let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                        r#"SELECT j."{target_col}"
                           FROM "{join_tbl}" j
                           JOIN "{target_tbl}" t
                             ON t."_id" = j."{target_col}"
                            AND t."projectId" = $2
                            AND t."deletedAt" IS NULL
                           WHERE j."scheduledMaintenanceTemplateId" = $1"#
                    )))
                    .bind(tpl_id)
                    .bind(project_id)
                    .fetch_all(&deps.pool)
                    .await
                    .map_err(|e| e.to_string())?;
                    if !ids.is_empty() {
                        let stubs: Vec<Value> = ids
                            .into_iter()
                            .map(|id| json!({ "_id": id.to_string() }))
                            .collect();
                        data.insert(field_name.to_string(), Value::Array(stubs));
                    }
                }

                // Copy template owners via `miscDataProps` (`ownerUsers` / `ownerTeams`).
                let owner_users: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "userId"
                       FROM "ScheduledMaintenanceTemplateOwnerUser"
                       WHERE "scheduledMaintenanceTemplateId" = $1
                         AND "projectId" = $2
                         AND "deletedAt" IS NULL"#,
                )
                .bind(tpl_id)
                .bind(project_id)
                .fetch_all(&deps.pool)
                .await
                .map_err(|e| e.to_string())?;
                let owner_teams: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "teamId"
                       FROM "ScheduledMaintenanceTemplateOwnerTeam"
                       WHERE "scheduledMaintenanceTemplateId" = $1
                         AND "projectId" = $2
                         AND "deletedAt" IS NULL"#,
                )
                .bind(tpl_id)
                .bind(project_id)
                .fetch_all(&deps.pool)
                .await
                .map_err(|e| e.to_string())?;

                let mut create_by = CreateBy::new(data, root());
                if !owner_users.is_empty() {
                    create_by.misc_data_props.insert(
                        "ownerUsers".to_string(),
                        Value::Array(
                            owner_users
                                .into_iter()
                                .map(|u| json!(u.to_string()))
                                .collect(),
                        ),
                    );
                }
                if !owner_teams.is_empty() {
                    create_by.misc_data_props.insert(
                        "ownerTeams".to_string(),
                        Value::Array(
                            owner_teams
                                .into_iter()
                                .map(|t| json!(t.to_string()))
                                .collect(),
                        ),
                    );
                }

                deps.service
                    .create_with(maint_table, create_by)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(true)
            }
            .await;

            match res {
                Ok(true) => created_count = created_count.saturating_add(1),
                Ok(false) => {}
                Err(err) => {
                    tracing::error!(
                        template_id = %tpl_id,
                        project_id = %project_id,
                        error = %err,
                        "ScheduleRecurringEvents failed for template; continuing"
                    );
                }
            }
        }

        if i64::try_from(rows.len()).unwrap_or(0) < PAGE_SIZE {
            break;
        }
    }

    Ok(created_count)
}
