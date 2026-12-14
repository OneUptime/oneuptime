//! PostgreSQL computation of [`StatusPageContent`] from Node's status page,
//! monitor, incident, episode, scheduled maintenance, and announcement tables.

use crate::pg_store::{failed, id_of, PgPlatformStore};
use crate::state::{StatusPageContent, StoreResult};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

struct MonitorStatusInfo {
    name: String,
    color: String,
    priority: i32,
}

struct TimelineRow {
    monitor_id: Uuid,
    status_id: Uuid,
    starts_at: DateTime<Utc>,
    ends_at: Option<DateTime<Utc>>,
    is_monitoring_off: bool,
}

fn default_operational_content() -> StatusPageContent {
    StatusPageContent {
        overall_status: "Operational".to_string(),
        uptime_percentage: 100.0,
        resources: Vec::new(),
        incidents: Vec::new(),
        episodes: Vec::new(),
        scheduled_maintenances: Vec::new(),
        announcements: Vec::new(),
    }
}

impl PgPlatformStore {
    pub(crate) async fn pg_status_page_content(
        &self,
        status_page_id: &str,
    ) -> StoreResult<StatusPageContent> {
        let Some(page_id) = id_of(status_page_id) else {
            return Ok(default_operational_content());
        };

        let Some(page_row) = sqlx::query(
            r#"SELECT "projectId",
                      "showIncidentsOnStatusPage",
                      "showEpisodesOnStatusPage",
                      "showScheduledMaintenanceEventsOnStatusPage",
                      "showAnnouncementsOnStatusPage",
                      "showIncidentHistoryInDays",
                      "showEpisodeHistoryInDays",
                      "showScheduledEventHistoryInDays",
                      "showAnnouncementHistoryInDays",
                      "reportDataInDays",
                      "onlyShowScopedIncidents"
               FROM "StatusPage"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(page_id)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?
        else {
            return Ok(default_operational_content());
        };

        let project_id: Uuid = page_row.try_get("projectId").map_err(failed)?;
        let show_incidents: bool = page_row
            .try_get("showIncidentsOnStatusPage")
            .map_err(failed)?;
        let show_episodes: bool = page_row
            .try_get("showEpisodesOnStatusPage")
            .map_err(failed)?;
        let show_maintenances: bool = page_row
            .try_get("showScheduledMaintenanceEventsOnStatusPage")
            .map_err(failed)?;
        let show_announcements: bool = page_row
            .try_get("showAnnouncementsOnStatusPage")
            .map_err(failed)?;
        let incident_history_days: i32 = page_row
            .try_get("showIncidentHistoryInDays")
            .map_err(failed)?;
        let episode_history_days: i32 = page_row
            .try_get("showEpisodeHistoryInDays")
            .map_err(failed)?;
        let maintenance_history_days: i32 = page_row
            .try_get("showScheduledEventHistoryInDays")
            .map_err(failed)?;
        let announcement_history_days: i32 = page_row
            .try_get("showAnnouncementHistoryInDays")
            .map_err(failed)?;
        let report_days: i32 = page_row
            .try_get::<Option<i32>, _>("reportDataInDays")
            .map_err(failed)?
            .unwrap_or(30)
            .max(1);
        let only_show_scoped_incidents: bool = page_row
            .try_get("onlyShowScopedIncidents")
            .map_err(failed)?;

        // 1. Resources + direct monitors + monitor groups
        let resource_rows = sqlx::query(
            r#"SELECT r."_id", r."displayName", r."displayDescription", r."displayTooltip",
                      r."monitorId", r."monitorGroupId", r."statusPageGroupId", r."order",
                      m."isArchived" AS "monitorIsArchived",
                      m."disableActiveMonitoring" AS "monitorDisabled",
                      ms."name" AS "statusName", ms."color" AS "statusColor",
                      ms."priority" AS "statusPriority"
               FROM "StatusPageResource" r
               LEFT JOIN "Monitor" m ON m."_id" = r."monitorId" AND m."deletedAt" IS NULL
               LEFT JOIN "MonitorStatus" ms
                 ON ms."_id" = m."currentMonitorStatusId" AND ms."deletedAt" IS NULL
               WHERE r."statusPageId" = $1 AND r."deletedAt" IS NULL
               ORDER BY r."order" ASC, r."_id" ASC"#,
        )
        .bind(page_id)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;

        let mut group_ids: Vec<Uuid> = Vec::new();
        for row in &resource_rows {
            if let Some(gid) = row
                .try_get::<Option<Uuid>, _>("monitorGroupId")
                .map_err(failed)?
            {
                if !group_ids.contains(&gid) {
                    group_ids.push(gid);
                }
            }
        }

        let mut group_monitors: HashMap<Uuid, Vec<(Uuid, Option<MonitorStatusInfo>, bool)>> =
            HashMap::new();
        if !group_ids.is_empty() {
            let group_rows = sqlx::query(
                r#"SELECT mgr."monitorGroupId", mgr."monitorId",
                          m."disableActiveMonitoring" AS "monitorDisabled",
                          ms."name" AS "statusName", ms."color" AS "statusColor",
                          ms."priority" AS "statusPriority"
                   FROM "MonitorGroupResource" mgr
                   JOIN "Monitor" m
                     ON m."_id" = mgr."monitorId"
                    AND m."deletedAt" IS NULL
                    AND m."isArchived" = false
                   LEFT JOIN "MonitorStatus" ms
                     ON ms."_id" = m."currentMonitorStatusId" AND ms."deletedAt" IS NULL
                   WHERE mgr."monitorGroupId" = ANY($1) AND mgr."deletedAt" IS NULL
                   ORDER BY mgr."createdAt" ASC, mgr."_id" ASC"#,
            )
            .bind(&group_ids)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;

            for grow in &group_rows {
                let gid: Uuid = grow.try_get("monitorGroupId").map_err(failed)?;
                let mid: Uuid = grow.try_get("monitorId").map_err(failed)?;
                let disabled: bool = grow.try_get("monitorDisabled").map_err(failed)?;
                let status = match (
                    grow.try_get::<Option<String>, _>("statusName")
                        .map_err(failed)?,
                    grow.try_get::<Option<String>, _>("statusColor")
                        .map_err(failed)?,
                    grow.try_get::<Option<i32>, _>("statusPriority")
                        .map_err(failed)?,
                ) {
                    (Some(name), color, Some(priority)) => Some(MonitorStatusInfo {
                        name,
                        color: color.unwrap_or_default(),
                        priority,
                    }),
                    _ => None,
                };
                group_monitors
                    .entry(gid)
                    .or_default()
                    .push((mid, status, disabled));
            }
        }

        let mut monitor_id_set: HashSet<Uuid> = HashSet::new();
        let mut monitor_ids: Vec<Uuid> = Vec::new();
        let mut worst_overall: Option<(i32, String)> = None;
        let mut resources: Vec<Value> = Vec::with_capacity(resource_rows.len());

        for row in &resource_rows {
            let monitor_archived: Option<bool> =
                row.try_get("monitorIsArchived").map_err(failed)?;
            if monitor_archived == Some(true) {
                continue;
            }
            let rid: Uuid = row.try_get("_id").map_err(failed)?;
            let rid_str = rid.to_string();
            let display_name: String = row.try_get("displayName").map_err(failed)?;
            let display_description: Option<String> =
                row.try_get("displayDescription").map_err(failed)?;
            let display_tooltip: Option<String> = row.try_get("displayTooltip").map_err(failed)?;
            let monitor_id: Option<Uuid> = row.try_get("monitorId").map_err(failed)?;
            let monitor_group_id: Option<Uuid> = row.try_get("monitorGroupId").map_err(failed)?;
            let status_page_group_id: Option<Uuid> =
                row.try_get("statusPageGroupId").map_err(failed)?;
            let order: i32 = row.try_get("order").map_err(failed)?;
            let monitor_disabled: bool = row
                .try_get::<Option<bool>, _>("monitorDisabled")
                .map_err(failed)?
                .unwrap_or(false);

            let mut resource_status: Option<MonitorStatusInfo> = None;

            if let Some(mid) = monitor_id {
                if monitor_id_set.insert(mid) {
                    monitor_ids.push(mid);
                }
                if !monitor_disabled {
                    if let (Some(name), color, Some(priority)) = (
                        row.try_get::<Option<String>, _>("statusName")
                            .map_err(failed)?,
                        row.try_get::<Option<String>, _>("statusColor")
                            .map_err(failed)?,
                        row.try_get::<Option<i32>, _>("statusPriority")
                            .map_err(failed)?,
                    ) {
                        consider_worst(&mut worst_overall, priority, &name);
                        resource_status = Some(MonitorStatusInfo {
                            name,
                            color: color.unwrap_or_default(),
                            priority,
                        });
                    }
                }
            } else if let Some(gid) = monitor_group_id {
                if let Some(members) = group_monitors.get(&gid) {
                    for (mid, status, disabled) in members {
                        if monitor_id_set.insert(*mid) {
                            monitor_ids.push(*mid);
                        }
                        if !*disabled {
                            if let Some(st) = status {
                                consider_worst(&mut worst_overall, st.priority, &st.name);
                                let replace = resource_status
                                    .as_ref()
                                    .is_none_or(|cur| st.priority > cur.priority);
                                if replace {
                                    resource_status = Some(MonitorStatusInfo {
                                        name: st.name.clone(),
                                        color: st.color.clone(),
                                        priority: st.priority,
                                    });
                                }
                            }
                        }
                    }
                }
            }

            resources.push(json!({
                "id": rid_str,
                "_id": rid_str,
                "name": display_name,
                "displayName": display_name,
                "displayDescription": display_description,
                "displayTooltip": display_tooltip,
                "monitorId": monitor_id.map(|u| u.to_string()),
                "monitorGroupId": monitor_group_id.map(|u| u.to_string()),
                "statusPageGroupId": status_page_group_id.map(|u| u.to_string()),
                "order": order,
                "currentStatus": resource_status.as_ref().map(|s| s.name.as_str()),
                "currentStatusColor": resource_status.as_ref().map(|s| s.color.as_str()),
            }));
        }

        let overall_status = worst_overall
            .map(|(_, name)| name)
            .unwrap_or_else(|| "Operational".to_string());

        // 2. Uptime percentage over reportDataInDays
        let now = Utc::now();
        let window_start = now - Duration::days(i64::from(report_days));
        let uptime_percentage = self
            .compute_status_page_uptime(page_id, project_id, &monitor_ids, window_start, now)
            .await
            .map_err(failed)?;

        // 3. Incidents
        let incidents = if show_incidents {
            let since = now - Duration::days(i64::from(incident_history_days.max(1)));
            let rows = sqlx::query(
                r#"SELECT i."_id", i."title", i."description", i."declaredAt",
                          i."incidentNumber", i."incidentNumberWithPrefix",
                          st."name" AS "stateName", st."color" AS "stateColor"
                   FROM "Incident" i
                   LEFT JOIN "IncidentState" st ON st."_id" = i."currentIncidentStateId"
                   WHERE i."projectId" = $1
                     AND i."deletedAt" IS NULL
                     AND COALESCE(i."isVisibleOnStatusPage", true) = true
                     AND COALESCE(i."isPrivate", false) = false
                     AND (i."declaredAt" >= $2 OR COALESCE(st."isResolvedState", false) = false)
                     AND (
                         EXISTS (
                             SELECT 1 FROM "IncidentStatusPage" isp
                             WHERE isp."incidentId" = i."_id" AND isp."statusPageId" = $3
                         )
                         OR (
                             NOT $4
                             AND NOT i."isScopedToStatusPages"
                             AND EXISTS (
                                 SELECT 1 FROM "IncidentMonitor" im
                                 WHERE im."incidentId" = i."_id" AND im."monitorId" = ANY($5)
                             )
                         )
                     )
                   ORDER BY i."declaredAt" DESC, i."_id" DESC"#,
            )
            .bind(project_id)
            .bind(since)
            .bind(page_id)
            .bind(only_show_scoped_incidents)
            .bind(&monitor_ids)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;

            rows.iter()
                .map(|row| -> Result<Value, sqlx::Error> {
                    let id = row.try_get::<Uuid, _>("_id")?.to_string();
                    let title: String = row.try_get("title")?;
                    let description: Option<String> = row.try_get("description")?;
                    let declared_at: DateTime<Utc> = row.try_get("declaredAt")?;
                    let number: Option<i32> = row.try_get("incidentNumber")?;
                    let number_prefix: Option<String> = row.try_get("incidentNumberWithPrefix")?;
                    let state_name: Option<String> = row.try_get("stateName")?;
                    let state_color: Option<String> = row.try_get("stateColor")?;
                    Ok(json!({
                        "id": id,
                        "_id": id,
                        "title": title,
                        "description": description.unwrap_or_default(),
                        "declaredAt": declared_at.to_rfc3339(),
                        "incidentNumber": number,
                        "incidentNumberWithPrefix": number_prefix,
                        "stateName": state_name,
                        "stateColor": state_color,
                    }))
                })
                .collect::<Result<Vec<_>, _>>()
                .map_err(failed)?
        } else {
            Vec::new()
        };

        // 4. Episodes
        let episodes = if show_episodes {
            let since = now - Duration::days(i64::from(episode_history_days.max(1)));
            let rows = sqlx::query(
                r#"SELECT e."_id", e."title", e."description",
                          COALESCE(e."declaredAt", e."createdAt") AS "declaredAt",
                          e."episodeNumber", e."episodeNumberWithPrefix",
                          st."name" AS "stateName", st."color" AS "stateColor"
                   FROM "IncidentEpisode" e
                   LEFT JOIN "IncidentState" st ON st."_id" = e."currentIncidentStateId"
                   WHERE e."projectId" = $1
                     AND e."deletedAt" IS NULL
                     AND e."isVisibleOnStatusPage" = true
                     AND COALESCE(e."isPrivate", false) = false
                     AND (
                         COALESCE(e."declaredAt", e."createdAt") >= $2
                         OR COALESCE(st."isResolvedState", false) = false
                     )
                     AND EXISTS (
                         SELECT 1
                         FROM "IncidentEpisodeMember" iem
                         JOIN "Incident" inc
                           ON inc."_id" = iem."incidentId" AND inc."deletedAt" IS NULL
                         WHERE iem."incidentEpisodeId" = e."_id"
                           AND iem."deletedAt" IS NULL
                           AND COALESCE(inc."isVisibleOnStatusPage", true) = true
                           AND COALESCE(inc."isPrivate", false) = false
                           AND (
                               EXISTS (
                                   SELECT 1 FROM "IncidentStatusPage" isp
                                   WHERE isp."incidentId" = inc."_id" AND isp."statusPageId" = $3
                               )
                               OR (
                                   NOT $4
                                   AND NOT inc."isScopedToStatusPages"
                                   AND EXISTS (
                                       SELECT 1 FROM "IncidentMonitor" im
                                       WHERE im."incidentId" = inc."_id"
                                         AND im."monitorId" = ANY($5)
                                   )
                               )
                           )
                     )
                   ORDER BY COALESCE(e."declaredAt", e."createdAt") DESC, e."_id" DESC"#,
            )
            .bind(project_id)
            .bind(since)
            .bind(page_id)
            .bind(only_show_scoped_incidents)
            .bind(&monitor_ids)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;

            rows.iter()
                .map(|row| -> Result<Value, sqlx::Error> {
                    let id = row.try_get::<Uuid, _>("_id")?.to_string();
                    let title: String = row.try_get("title")?;
                    let description: Option<String> = row.try_get("description")?;
                    let declared_at: DateTime<Utc> = row.try_get("declaredAt")?;
                    let number: Option<i32> = row.try_get("episodeNumber")?;
                    let number_prefix: Option<String> = row.try_get("episodeNumberWithPrefix")?;
                    let state_name: Option<String> = row.try_get("stateName")?;
                    let state_color: Option<String> = row.try_get("stateColor")?;
                    Ok(json!({
                        "id": id,
                        "_id": id,
                        "title": title,
                        "description": description.unwrap_or_default(),
                        "declaredAt": declared_at.to_rfc3339(),
                        "episodeNumber": number,
                        "episodeNumberWithPrefix": number_prefix,
                        "stateName": state_name,
                        "stateColor": state_color,
                    }))
                })
                .collect::<Result<Vec<_>, _>>()
                .map_err(failed)?
        } else {
            Vec::new()
        };

        // 5. Scheduled maintenances
        let scheduled_maintenances = if show_maintenances {
            let since = now - Duration::days(i64::from(maintenance_history_days.max(1)));
            let rows = sqlx::query(
                r#"SELECT m."_id", m."title", m."description", m."startsAt", m."endsAt",
                          m."scheduledMaintenanceNumber", m."scheduledMaintenanceNumberWithPrefix",
                          st."name" AS "stateName", st."color" AS "stateColor"
                   FROM "ScheduledMaintenance" m
                   LEFT JOIN "ScheduledMaintenanceState" st
                     ON st."_id" = m."currentScheduledMaintenanceStateId"
                   WHERE m."projectId" = $1
                     AND m."deletedAt" IS NULL
                     AND COALESCE(m."isVisibleOnStatusPage", true) = true
                     AND (m."publishOnStatusPageAt" IS NULL OR m."publishOnStatusPageAt" <= $2)
                     AND (m."endsAt" >= $3 OR COALESCE(st."isEndedState", false) = false)
                     AND (
                         EXISTS (
                             SELECT 1 FROM "ScheduledMaintenanceStatusPage" smsp
                             WHERE smsp."scheduledMaintenanceId" = m."_id"
                               AND smsp."statusPageId" = $4
                         )
                         OR EXISTS (
                             SELECT 1 FROM "ScheduledMaintenanceMonitor" smm
                             WHERE smm."scheduledMaintenanceId" = m."_id"
                               AND smm."monitorId" = ANY($5)
                         )
                     )
                   ORDER BY m."startsAt" DESC, m."_id" DESC"#,
            )
            .bind(project_id)
            .bind(now)
            .bind(since)
            .bind(page_id)
            .bind(&monitor_ids)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;

            rows.iter()
                .map(|row| -> Result<Value, sqlx::Error> {
                    let id = row.try_get::<Uuid, _>("_id")?.to_string();
                    let title: String = row.try_get("title")?;
                    let description: Option<String> = row.try_get("description")?;
                    let starts_at: DateTime<Utc> = row.try_get("startsAt")?;
                    let ends_at: DateTime<Utc> = row.try_get("endsAt")?;
                    let number: Option<i32> = row.try_get("scheduledMaintenanceNumber")?;
                    let number_prefix: Option<String> =
                        row.try_get("scheduledMaintenanceNumberWithPrefix")?;
                    let state_name: Option<String> = row.try_get("stateName")?;
                    let state_color: Option<String> = row.try_get("stateColor")?;
                    Ok(json!({
                        "id": id,
                        "_id": id,
                        "title": title,
                        "description": description.unwrap_or_default(),
                        "startsAt": starts_at.to_rfc3339(),
                        "endsAt": ends_at.to_rfc3339(),
                        "scheduledMaintenanceNumber": number,
                        "scheduledMaintenanceNumberWithPrefix": number_prefix,
                        "stateName": state_name,
                        "stateColor": state_color,
                    }))
                })
                .collect::<Result<Vec<_>, _>>()
                .map_err(failed)?
        } else {
            Vec::new()
        };

        // 6. Announcements (join table is "AnnouncementStatusPage")
        let announcements = if show_announcements {
            let since = now - Duration::days(i64::from(announcement_history_days.max(1)));
            let rows = sqlx::query(
                r#"SELECT a."_id", a."title", a."description",
                          a."showAnnouncementAt", a."endAnnouncementAt"
                   FROM "StatusPageAnnouncement" a
                   WHERE a."projectId" = $1
                     AND a."deletedAt" IS NULL
                     AND EXISTS (
                         SELECT 1 FROM "AnnouncementStatusPage" asp
                         WHERE asp."announcementId" = a."_id" AND asp."statusPageId" = $2
                     )
                     AND a."showAnnouncementAt" <= $3
                     AND (
                         a."showAnnouncementAt" >= $4
                         OR (a."endAnnouncementAt" IS NOT NULL AND a."endAnnouncementAt" >= $3)
                     )
                   ORDER BY a."showAnnouncementAt" DESC, a."_id" DESC"#,
            )
            .bind(project_id)
            .bind(page_id)
            .bind(now)
            .bind(since)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;

            rows.iter()
                .map(|row| -> Result<Value, sqlx::Error> {
                    let id = row.try_get::<Uuid, _>("_id")?.to_string();
                    let title: String = row.try_get("title")?;
                    let description: String = row.try_get("description")?;
                    let show_at: DateTime<Utc> = row.try_get("showAnnouncementAt")?;
                    let end_at: Option<DateTime<Utc>> = row.try_get("endAnnouncementAt")?;
                    Ok(json!({
                        "id": id,
                        "_id": id,
                        "title": title,
                        "description": description,
                        "showAnnouncementAt": show_at.to_rfc3339(),
                        "endAnnouncementAt": end_at.map(|d| d.to_rfc3339()),
                    }))
                })
                .collect::<Result<Vec<_>, _>>()
                .map_err(failed)?
        } else {
            Vec::new()
        };

        Ok(StatusPageContent {
            overall_status,
            uptime_percentage,
            resources,
            incidents,
            episodes,
            scheduled_maintenances,
            announcements,
        })
    }

    async fn compute_status_page_uptime(
        &self,
        page_id: Uuid,
        project_id: Uuid,
        monitor_ids: &[Uuid],
        window_start: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<f64, sqlx::Error> {
        if monitor_ids.is_empty() {
            return Ok(100.0);
        }

        let explicit_down: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "monitorStatusId" FROM "StatusPageDownMonitorStatus"
               WHERE "statusPageId" = $1"#,
        )
        .bind(page_id)
        .fetch_all(self.pool())
        .await?;

        let down_status_ids: HashSet<Uuid> = if !explicit_down.is_empty() {
            explicit_down.into_iter().collect()
        } else {
            sqlx::query_scalar(
                r#"SELECT "_id" FROM "MonitorStatus"
                   WHERE "projectId" = $1 AND "isOfflineState" = true AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .fetch_all(self.pool())
            .await?
            .into_iter()
            .collect()
        };

        if down_status_ids.is_empty() {
            return Ok(100.0);
        }

        let rows = sqlx::query(
            r#"SELECT "monitorId", "monitorStatusId",
                      COALESCE("startsAt", "createdAt") AS "startsAt",
                      "endsAt", "isMonitoringOff"
               FROM "MonitorStatusTimeline"
               WHERE "monitorId" = ANY($1)
                 AND "deletedAt" IS NULL
                 AND COALESCE("startsAt", "createdAt") < $2
                 AND ("endsAt" IS NULL OR "endsAt" > $3)
               ORDER BY "monitorId" ASC,
                        COALESCE("startsAt", "createdAt") ASC,
                        "endsAt" ASC NULLS LAST,
                        "_id" ASC"#,
        )
        .bind(monitor_ids)
        .bind(now)
        .bind(window_start)
        .fetch_all(self.pool())
        .await?;

        let mut by_monitor: BTreeMap<Uuid, Vec<TimelineRow>> = BTreeMap::new();
        for row in &rows {
            let entry = TimelineRow {
                monitor_id: row.try_get("monitorId")?,
                status_id: row.try_get("monitorStatusId")?,
                starts_at: row.try_get("startsAt")?,
                ends_at: row.try_get("endsAt")?,
                is_monitoring_off: row.try_get("isMonitoringOff")?,
            };
            by_monitor.entry(entry.monitor_id).or_default().push(entry);
        }

        let mut total_ms: f64 = 0.0;
        let mut down_ms: f64 = 0.0;
        for entries in by_monitor.values() {
            for (idx, entry) in entries.iter().enumerate() {
                let effective_end = entry
                    .ends_at
                    .or_else(|| entries.get(idx + 1).map(|next| next.starts_at))
                    .unwrap_or(now);
                let seg_start = entry.starts_at.max(window_start);
                let seg_end = effective_end.min(now);
                if seg_end <= seg_start || entry.is_monitoring_off {
                    continue;
                }
                let span_ms = (seg_end - seg_start).num_milliseconds() as f64;
                total_ms += span_ms;
                if down_status_ids.contains(&entry.status_id) {
                    down_ms += span_ms;
                }
            }
        }

        if total_ms <= 0.0 {
            Ok(100.0)
        } else {
            Ok((((total_ms - down_ms) / total_ms) * 100.0).clamp(0.0, 100.0))
        }
    }
}

fn consider_worst(current: &mut Option<(i32, String)>, priority: i32, name: &str) {
    let replace = match current {
        None => true,
        Some((cur_priority, cur_name)) => {
            priority > *cur_priority || (priority == *cur_priority && name > cur_name.as_str())
        }
    };
    if replace {
        *current = Some((priority, name.to_string()));
    }
}
