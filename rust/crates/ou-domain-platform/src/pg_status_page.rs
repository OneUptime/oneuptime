//! PostgreSQL computation of [`StatusPageContent`] from Node's status page,
//! monitor, incident, episode, scheduled maintenance, and announcement tables.

use crate::pg_store::{failed, id_of, id_text, PgPlatformStore};
use crate::state::{
    StatusPageContent, StatusPageMasterPageForm, StatusPageMasterPageImage,
    StatusPageMasterPageLink, StatusPageMasterPageRecord, StoreResult,
};
use crate::status_page_content::MAX_HISTORY_IN_DAYS;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::PlanType;
use ou_markdown::description_for_visitors;
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// How often the server has an image that is written into an answer as a list of numbers: as the
/// database gave it, as it was read from that, and as the text of the answer, where each byte takes
/// up to four letters.
const COPIES_AS_NUMBERS: usize = 6;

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
        let history_days = |column: &str| {
            page_row
                .try_get::<i32, _>(column)
                .map(|days| days.clamp(1, MAX_HISTORY_IN_DAYS))
                .map_err(failed)
        };
        let incident_history_days = history_days("showIncidentHistoryInDays")?;
        let episode_history_days = history_days("showEpisodeHistoryInDays")?;
        let maintenance_history_days = history_days("showScheduledEventHistoryInDays")?;
        let announcement_history_days = history_days("showAnnouncementHistoryInDays")?;
        let report_days: i32 = page_row
            .try_get::<Option<i32>, _>("reportDataInDays")
            .map_err(failed)?
            .unwrap_or(30)
            .clamp(1, MAX_HISTORY_IN_DAYS);
        let only_show_scoped_incidents: bool = page_row
            .try_get("onlyShowScopedIncidents")
            .map_err(failed)?;

        // 1. Resources + direct monitors + monitor groups
        let (resources, monitor_ids, overall_status) =
            self.load_status_page_resources(page_id).await?;

        // 2. Uptime percentage over reportDataInDays
        let now = Utc::now();
        let window_start = now - Duration::days(i64::from(report_days));
        let uptime_percentage = self
            .compute_status_page_uptime(page_id, project_id, &monitor_ids, window_start, now)
            .await
            .map_err(failed)?;

        // 3. Incidents
        let incidents = if show_incidents {
            let since = now - Duration::days(i64::from(incident_history_days));
            self.load_status_page_incidents(
                project_id,
                page_id,
                since,
                only_show_scoped_incidents,
                &monitor_ids,
            )
            .await?
        } else {
            Vec::new()
        };

        // 4. Episodes
        let episodes = if show_episodes {
            let since = now - Duration::days(i64::from(episode_history_days));
            self.load_status_page_episodes(
                project_id,
                page_id,
                since,
                only_show_scoped_incidents,
                &monitor_ids,
            )
            .await?
        } else {
            Vec::new()
        };

        // 5. Scheduled maintenances
        let scheduled_maintenances = if show_maintenances {
            let since = now - Duration::days(i64::from(maintenance_history_days));
            self.load_status_page_maintenances(project_id, page_id, now, since, &monitor_ids)
                .await?
        } else {
            Vec::new()
        };

        // 6. Announcements (join table is "AnnouncementStatusPage")
        let announcements = if show_announcements {
            let since = now - Duration::days(i64::from(announcement_history_days));
            self.load_status_page_announcements(project_id, page_id, now, since)
                .await?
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

    async fn load_status_page_resources(
        &self,
        page_id: Uuid,
    ) -> StoreResult<(Vec<Value>, Vec<Uuid>, String)> {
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
        Ok((resources, monitor_ids, overall_status))
    }

    async fn load_status_page_incidents(
        &self,
        project_id: Uuid,
        page_id: Uuid,
        since: DateTime<Utc>,
        only_show_scoped_incidents: bool,
        monitor_ids: &[Uuid],
    ) -> StoreResult<Vec<Value>> {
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
        .bind(monitor_ids)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;

        rows.iter()
            .map(|row| -> Result<Value, sqlx::Error> {
                let id = row.try_get::<Uuid, _>("_id")?.to_string();
                let title: String = row.try_get("title")?;
                let description: Option<String> = row.try_get("description")?;
                let description = description_for_visitors(description.as_deref());
                let declared_at: DateTime<Utc> = row.try_get("declaredAt")?;
                let number: Option<i32> = row.try_get("incidentNumber")?;
                let number_prefix: Option<String> = row.try_get("incidentNumberWithPrefix")?;
                let state_name: Option<String> = row.try_get("stateName")?;
                let state_color: Option<String> = row.try_get("stateColor")?;
                Ok(json!({
                    "id": id,
                    "_id": id,
                    "title": title,
                    "description": description,
                    "declaredAt": declared_at.to_rfc3339(),
                    "incidentNumber": number,
                    "incidentNumberWithPrefix": number_prefix,
                    "stateName": state_name,
                    "stateColor": state_color,
                }))
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)
    }

    async fn load_status_page_episodes(
        &self,
        project_id: Uuid,
        page_id: Uuid,
        since: DateTime<Utc>,
        only_show_scoped_incidents: bool,
        monitor_ids: &[Uuid],
    ) -> StoreResult<Vec<Value>> {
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
        .bind(monitor_ids)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;

        rows.iter()
            .map(|row| -> Result<Value, sqlx::Error> {
                let id = row.try_get::<Uuid, _>("_id")?.to_string();
                let title: String = row.try_get("title")?;
                let description: Option<String> = row.try_get("description")?;
                let description = description_for_visitors(description.as_deref());
                let declared_at: DateTime<Utc> = row.try_get("declaredAt")?;
                let number: Option<i32> = row.try_get("episodeNumber")?;
                let number_prefix: Option<String> = row.try_get("episodeNumberWithPrefix")?;
                let state_name: Option<String> = row.try_get("stateName")?;
                let state_color: Option<String> = row.try_get("stateColor")?;
                Ok(json!({
                    "id": id,
                    "_id": id,
                    "title": title,
                    "description": description,
                    "declaredAt": declared_at.to_rfc3339(),
                    "episodeNumber": number,
                    "episodeNumberWithPrefix": number_prefix,
                    "stateName": state_name,
                    "stateColor": state_color,
                }))
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)
    }

    async fn load_status_page_maintenances(
        &self,
        project_id: Uuid,
        page_id: Uuid,
        now: DateTime<Utc>,
        since: DateTime<Utc>,
        monitor_ids: &[Uuid],
    ) -> StoreResult<Vec<Value>> {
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
        .bind(monitor_ids)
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
            .map_err(failed)
    }

    async fn load_status_page_announcements(
        &self,
        project_id: Uuid,
        page_id: Uuid,
        now: DateTime<Utc>,
        since: DateTime<Utc>,
    ) -> StoreResult<Vec<Value>> {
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
            .map_err(failed)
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

    pub(crate) async fn pg_has_verified_status_page_custom_domain(
        &self,
        status_page_id: &str,
        normalized_host: &str,
    ) -> StoreResult<bool> {
        let Some(page_id) = id_of(status_page_id) else {
            return Ok(false);
        };
        let found: Option<i32> = sqlx::query_scalar(
            r#"SELECT 1
               FROM "StatusPageDomain" spd
               JOIN "Domain" d ON d."_id" = spd."domainId" AND d."deletedAt" IS NULL
               WHERE spd."statusPageId" = $1
                 AND lower(spd."fullDomain") = $2
                 AND spd."isCnameVerified" = true
                 AND d."isVerified" = true
                 AND spd."deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(page_id)
        .bind(normalized_host.to_ascii_lowercase())
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        Ok(found.is_some())
    }

    pub(crate) async fn pg_get_status_page_master_page(
        &self,
        status_page_id: &str,
        include_customizations: bool,
        include_image_files: bool,
    ) -> StoreResult<Option<StatusPageMasterPageRecord>> {
        let Some(page_id) = id_of(status_page_id) else {
            return Ok(None);
        };

        let custom_cols = if include_customizations {
            r#", sp."customCSS", sp."customJavaScript", sp."headerHTML", sp."footerHTML""#
        } else {
            ""
        };
        let sql = format!(
            r#"SELECT sp."_id",
                      sp."projectId",
                      sp."name",
                      sp."slug",
                      sp."isArchived",
                      sp."coverImageFileId",
                      sp."logoFileId",
                      sp."darkThemeLogoFileId",
                      sp."faviconFileId",
                      sp."logoAltText",
                      sp."coverImageAltText",
                      sp."pageTitle",
                      sp."pageDescription",
                      sp."copyrightText",
                      sp."hidePoweredByOneUptimeBranding",
                      sp."enableEmailSubscribers",
                      sp."enableSlackSubscribers",
                      sp."enableMicrosoftTeamsSubscribers",
                      sp."enableWebhookSubscribers",
                      sp."enableSmsSubscribers",
                      sp."isPublicStatusPage",
                      sp."enableMasterPassword",
                      sp."masterPassword",
                      sp."allowSubscribersToChooseResources",
                      sp."allowSubscribersToChooseEventTypes",
                      sp."limitSubscribersToPrivateUsers",
                      sp."requireSsoForLogin",
                      sp."enableMagicLinkLogin",
                      sp."showIncidentsOnStatusPage",
                      sp."showAnnouncementsOnStatusPage",
                      sp."showScheduledMaintenanceEventsOnStatusPage",
                      sp."showSubscriberPageOnStatusPage",
                      sp."defaultLanguage",
                      sp."enabledLanguages",
                      sp."theme",
                      sp."visualTheme",
                      sp."ipWhitelist",
                      COALESCE(p."isBlocked", false) AS "isProjectBlocked",
                      p."paymentProviderPlanId",
                      p."paymentProviderSubscriptionStatus",
                      p."paymentProviderMeteredSubscriptionStatus"{custom_cols}
               FROM "StatusPage" sp
               LEFT JOIN "Project" p
                 ON p."_id" = sp."projectId" AND p."deletedAt" IS NULL
               WHERE sp."_id" = $1 AND sp."deletedAt" IS NULL
               LIMIT 1"#
        );

        let Some(row) = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(page_id)
            .fetch_optional(self.pool())
            .await
            .map_err(failed)?
        else {
            return Ok(None);
        };

        let is_project_blocked: bool = row.try_get("isProjectBlocked").map_err(failed)?;
        if is_project_blocked {
            return Ok(None);
        }

        let is_archived: bool = row
            .try_get::<Option<bool>, _>("isArchived")
            .map_err(failed)?
            .unwrap_or(false);
        let id = id_text(&row, "_id").map_err(failed)?;
        let project_id = id_text(&row, "projectId").map_err(failed)?;
        let name: String = row.try_get("name").map_err(failed)?;
        let slug: Option<String> = row.try_get("slug").map_err(failed)?;

        if is_archived {
            return Ok(Some(StatusPageMasterPageRecord {
                id,
                project_id,
                is_archived: true,
                name,
                slug,
                ..StatusPageMasterPageRecord::default()
            }));
        }

        let plan_id: Option<String> = row.try_get("paymentProviderPlanId").map_err(failed)?;
        let sub_status: Option<String> = row
            .try_get("paymentProviderSubscriptionStatus")
            .map_err(failed)?;
        let metered_status: Option<String> = row
            .try_get("paymentProviderMeteredSubscriptionStatus")
            .map_err(failed)?;
        let project_on_forms_plan = self.project_satisfies_plan(
            PlanType::Growth,
            plan_id.as_deref(),
            sub_status.as_deref(),
            metered_status.as_deref(),
        );

        let cover_image_file_uuid: Option<Uuid> =
            row.try_get("coverImageFileId").map_err(failed)?;
        let logo_file_uuid: Option<Uuid> = row.try_get("logoFileId").map_err(failed)?;
        let dark_theme_logo_file_uuid: Option<Uuid> =
            row.try_get("darkThemeLogoFileId").map_err(failed)?;
        let favicon_file_uuid: Option<Uuid> = row.try_get("faviconFileId").map_err(failed)?;

        let images_by_id = self
            .load_master_page_images(
                [
                    cover_image_file_uuid,
                    logo_file_uuid,
                    dark_theme_logo_file_uuid,
                    favicon_file_uuid,
                ],
                include_image_files,
            )
            .await?;

        let (sso_count, header_links, footer_links, forms) =
            self.load_master_page_links_and_forms(page_id).await?;

        let master_password_raw: Option<String> = row.try_get("masterPassword").map_err(failed)?;
        let has_master_password = master_password_raw
            .as_deref()
            .is_some_and(|s| !s.is_empty());

        let (custom_css, custom_javascript, header_html, footer_html) = if include_customizations {
            (
                row.try_get("customCSS").map_err(failed)?,
                row.try_get("customJavaScript").map_err(failed)?,
                row.try_get("headerHTML").map_err(failed)?,
                row.try_get("footerHTML").map_err(failed)?,
            )
        } else {
            (None, None, None, None)
        };

        Ok(Some(StatusPageMasterPageRecord {
            id,
            project_id,
            is_project_blocked: false,
            project_on_forms_plan,
            is_archived: false,
            name,
            slug,
            cover_image_file_id: cover_image_file_uuid.map(|u| u.to_string()),
            logo_file_id: logo_file_uuid.map(|u| u.to_string()),
            dark_theme_logo_file_id: dark_theme_logo_file_uuid.map(|u| u.to_string()),
            favicon_file_id: favicon_file_uuid.map(|u| u.to_string()),
            cover_image_file: cover_image_file_uuid.and_then(|u| images_by_id.get(&u).cloned()),
            logo_file: logo_file_uuid.and_then(|u| images_by_id.get(&u).cloned()),
            dark_theme_logo_file: dark_theme_logo_file_uuid
                .and_then(|u| images_by_id.get(&u).cloned()),
            favicon_file: favicon_file_uuid.and_then(|u| images_by_id.get(&u).cloned()),
            logo_alt_text: row.try_get("logoAltText").map_err(failed)?,
            cover_image_alt_text: row.try_get("coverImageAltText").map_err(failed)?,
            page_title: row.try_get("pageTitle").map_err(failed)?,
            page_description: row.try_get("pageDescription").map_err(failed)?,
            copyright_text: row.try_get("copyrightText").map_err(failed)?,
            hide_powered_by_oneuptime_branding: row
                .try_get::<Option<bool>, _>("hidePoweredByOneUptimeBranding")
                .map_err(failed)?
                .unwrap_or(false),
            enable_email_subscribers: row
                .try_get::<Option<bool>, _>("enableEmailSubscribers")
                .map_err(failed)?
                .unwrap_or(true),
            enable_slack_subscribers: row
                .try_get::<Option<bool>, _>("enableSlackSubscribers")
                .map_err(failed)?
                .unwrap_or(false),
            enable_microsoft_teams_subscribers: row
                .try_get::<Option<bool>, _>("enableMicrosoftTeamsSubscribers")
                .map_err(failed)?
                .unwrap_or(false),
            enable_webhook_subscribers: row
                .try_get::<Option<bool>, _>("enableWebhookSubscribers")
                .map_err(failed)?
                .unwrap_or(false),
            enable_sms_subscribers: row
                .try_get::<Option<bool>, _>("enableSmsSubscribers")
                .map_err(failed)?
                .unwrap_or(false),
            is_public_status_page: row
                .try_get::<Option<bool>, _>("isPublicStatusPage")
                .map_err(failed)?
                .unwrap_or(true),
            enable_master_password: row
                .try_get::<Option<bool>, _>("enableMasterPassword")
                .map_err(failed)?
                .unwrap_or(false),
            has_master_password,
            allow_subscribers_to_choose_resources: row
                .try_get::<Option<bool>, _>("allowSubscribersToChooseResources")
                .map_err(failed)?
                .unwrap_or(false),
            allow_subscribers_to_choose_event_types: row
                .try_get::<Option<bool>, _>("allowSubscribersToChooseEventTypes")
                .map_err(failed)?
                .unwrap_or(false),
            limit_subscribers_to_private_users: row
                .try_get::<Option<bool>, _>("limitSubscribersToPrivateUsers")
                .map_err(failed)?
                .unwrap_or(false),
            require_sso_for_login: row
                .try_get::<Option<bool>, _>("requireSsoForLogin")
                .map_err(failed)?
                .unwrap_or(false),
            enable_magic_link_login: row
                .try_get::<Option<bool>, _>("enableMagicLinkLogin")
                .map_err(failed)?
                .unwrap_or(true),
            show_incidents_on_status_page: row
                .try_get::<Option<bool>, _>("showIncidentsOnStatusPage")
                .map_err(failed)?
                .unwrap_or(true),
            show_announcements_on_status_page: row
                .try_get::<Option<bool>, _>("showAnnouncementsOnStatusPage")
                .map_err(failed)?
                .unwrap_or(true),
            show_scheduled_maintenance_events_on_status_page: row
                .try_get::<Option<bool>, _>("showScheduledMaintenanceEventsOnStatusPage")
                .map_err(failed)?
                .unwrap_or(true),
            show_subscriber_page_on_status_page: row
                .try_get::<Option<bool>, _>("showSubscriberPageOnStatusPage")
                .map_err(failed)?
                .unwrap_or(true),
            default_language: row.try_get("defaultLanguage").map_err(failed)?,
            enabled_languages: row.try_get("enabledLanguages").map_err(failed)?,
            theme: row.try_get("theme").map_err(failed)?,
            visual_theme: row.try_get("visualTheme").map_err(failed)?,
            ip_whitelist: row.try_get("ipWhitelist").map_err(failed)?,
            custom_css,
            custom_javascript,
            header_html,
            footer_html,
            header_links,
            footer_links,
            has_enabled_sso: u64::try_from(sso_count).unwrap_or(0),
            forms,
        }))
    }

    async fn load_master_page_images(
        &self,
        maybe_ids: [Option<Uuid>; 4],
        include_image_files: bool,
    ) -> StoreResult<HashMap<Uuid, StatusPageMasterPageImage>> {
        let mut file_uuids: Vec<Uuid> = Vec::new();
        for uuid in maybe_ids.into_iter().flatten() {
            if !file_uuids.contains(&uuid) {
                file_uuids.push(uuid);
            }
        }
        let mut images_by_id: HashMap<Uuid, StatusPageMasterPageImage> = HashMap::new();
        if file_uuids.is_empty() {
            return Ok(images_by_id);
        }
        if include_image_files {
            self.hold_files(&file_uuids, COPIES_AS_NUMBERS).await?;
            let file_rows = sqlx::query(
                r#"SELECT "_id", "projectId", "name", "fileType", "file"
                   FROM "File"
                   WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
            )
            .bind(&file_uuids)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;
            for frow in &file_rows {
                let fid: Uuid = frow.try_get("_id").map_err(failed)?;
                let fproj: Option<Uuid> = frow.try_get("projectId").map_err(failed)?;
                let fname: String = frow.try_get("name").map_err(failed)?;
                let ftype: String = frow.try_get("fileType").map_err(failed)?;
                let bytes: Vec<u8> = frow.try_get("file").map_err(failed)?;
                images_by_id.insert(
                    fid,
                    StatusPageMasterPageImage {
                        id: fid.to_string(),
                        project_id: fproj.map(|u| u.to_string()),
                        name: fname,
                        file_type: ftype,
                        bytes: Some(bytes),
                    },
                );
            }
        } else {
            let file_rows = sqlx::query(
                r#"SELECT "_id", "projectId"
                   FROM "File"
                   WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
            )
            .bind(&file_uuids)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;
            for frow in &file_rows {
                let fid: Uuid = frow.try_get("_id").map_err(failed)?;
                let fproj: Option<Uuid> = frow.try_get("projectId").map_err(failed)?;
                images_by_id.insert(
                    fid,
                    StatusPageMasterPageImage {
                        id: fid.to_string(),
                        project_id: fproj.map(|u| u.to_string()),
                        name: String::new(),
                        file_type: String::new(),
                        bytes: None,
                    },
                );
            }
        }
        Ok(images_by_id)
    }

    async fn load_master_page_links_and_forms(
        &self,
        page_id: Uuid,
    ) -> StoreResult<(
        i64,
        Vec<StatusPageMasterPageLink>,
        Vec<StatusPageMasterPageLink>,
        Vec<StatusPageMasterPageForm>,
    )> {
        let sso_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint
               FROM "StatusPageSSO"
               WHERE "statusPageId" = $1
                 AND "isEnabled" = true
                 AND "deletedAt" IS NULL"#,
        )
        .bind(page_id)
        .fetch_one(self.pool())
        .await
        .map_err(failed)?;

        let header_rows = sqlx::query(
            r#"SELECT "_id", "title", "link", "order"
               FROM "StatusPageHeaderLink"
               WHERE "statusPageId" = $1 AND "deletedAt" IS NULL
               ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC
               LIMIT 10000"#,
        )
        .bind(page_id)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        let header_links: Vec<StatusPageMasterPageLink> = header_rows
            .iter()
            .map(|r| -> Result<StatusPageMasterPageLink, sqlx::Error> {
                Ok(StatusPageMasterPageLink {
                    id: id_text(r, "_id")?,
                    title: r.try_get("title")?,
                    link: r.try_get("link")?,
                    order: r.try_get("order")?,
                })
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)?;

        let footer_rows = sqlx::query(
            r#"SELECT "_id", "title", "link", "order"
               FROM "StatusPageFooterLink"
               WHERE "statusPageId" = $1 AND "deletedAt" IS NULL
               ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC
               LIMIT 10000"#,
        )
        .bind(page_id)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        let footer_links: Vec<StatusPageMasterPageLink> = footer_rows
            .iter()
            .map(|r| -> Result<StatusPageMasterPageLink, sqlx::Error> {
                Ok(StatusPageMasterPageLink {
                    id: id_text(r, "_id")?,
                    title: r.try_get("title")?,
                    link: r.try_get("link")?,
                    order: r.try_get("order")?,
                })
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)?;

        let form_rows = sqlx::query(
            r#"SELECT f."_id",
                      f."projectId",
                      f."isEnabled",
                      COALESCE(f."requireSignIn", false) AS "requireSignIn"
               FROM "StatusPageForm" spf
               JOIN "Form" f
                 ON f."_id" = spf."formId" AND f."deletedAt" IS NULL
               WHERE spf."statusPageId" = $1"#,
        )
        .bind(page_id)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        let forms: Vec<StatusPageMasterPageForm> = form_rows
            .iter()
            .map(|r| -> Result<StatusPageMasterPageForm, sqlx::Error> {
                Ok(StatusPageMasterPageForm {
                    id: id_text(r, "_id")?,
                    project_id: id_text(r, "projectId")?,
                    is_enabled: r.try_get("isEnabled")?,
                    require_sign_in: r.try_get("requireSignIn")?,
                })
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)?;

        Ok((sso_count, header_links, footer_links, forms))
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
