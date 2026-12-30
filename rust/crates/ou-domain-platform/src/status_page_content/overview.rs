use super::*;
use crate::node_rows::{
    flag, id, number, object_id, related, row_json, rows_json, text, ContentRead, Filter, NodeRow,
    Selection, NEWEST_FIRST,
};
use crate::pg_store::failed;
use crate::state::PlatformDomainState;
use crate::status_page_uptime::{compute_uptime_history, UptimeHistoryJson, UptimeHistoryQuery};
use crate::PlatformError;
use axum::body::Bytes;
use axum::http::Method;
use chrono::{DateTime, Duration, Utc};
use ou_model_hooks::service_hours::ServiceHours;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

// ============================================================================
// Overview (buildOverviewBase + buildUptimeHistory)
// ============================================================================

/// What a reader asks of the overview in its address.
#[derive(Debug, Deserialize, Default)]
pub(crate) struct OverviewQuery {
    pub timezone: Option<String>,
    /// `false` leaves out the rows of the timeline, most of the answer of a page whose monitors
    /// flap.
    #[serde(rename = "monitorStatusTimelines")]
    pub monitor_status_timelines: Option<String>,
}

/// What a page's resources are drawn from: its settings, groups and resources, the project's
/// monitor statuses, and what each resource shows now.
pub(super) struct PageResources {
    pub(super) page: NodeRow,
    pub(super) monitor_statuses: Vec<NodeRow>,
    pub(super) resource_groups: Vec<NodeRow>,
    pub(super) resources: Vec<NodeRow>,
    /// Each monitor group a resource names, with its members.
    pub(super) monitor_groups: Vec<(Uuid, Vec<NodeRow>)>,
    pub(super) statuses: OverviewResourceStatusSummary,
}

pub(super) struct OverviewResourceStatusSummary {
    pub(super) downtime_status_ids: HashSet<Uuid>,
    ranked_status_ids: Vec<Uuid>,
    /// The status of each monitor group something checks.
    pub(super) monitor_group_statuses: HashMap<Uuid, Uuid>,
    pub(super) not_monitored_resource_ids: Vec<String>,
    not_monitored_yet_resource_ids: Vec<String>,
    overall_status_json: Value,
}

pub(super) fn compute_overview_resource_statuses(
    page: &NodeRow,
    monitor_statuses: &[NodeRow],
    resource_groups: &[NodeRow],
    resources: &mut [NodeRow],
    groups: &[(Uuid, Vec<NodeRow>)],
    group_members_map: &HashMap<Uuid, &[NodeRow]>,
) -> OverviewResourceStatusSummary {
    let status_by_id: HashMap<Uuid, &NodeRow> = monitor_statuses
        .iter()
        .filter_map(|s| id(s, "_id").map(|sid| (sid, s)))
        .collect();
    let starting_status_ids: HashSet<Uuid> = monitor_statuses
        .iter()
        .filter(|s| flag(s, "isOperationalState"))
        .filter_map(|s| id(s, "_id"))
        .collect();

    let downtime_status_ids: HashSet<Uuid> = page
        .get("downtimeMonitorStatuses")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|s| s.get("_id").and_then(Value::as_str))
                .filter_map(|s| Uuid::parse_str(s).ok())
                .collect()
        })
        .unwrap_or_default();

    let mut ranked_statuses: Vec<(bool, f64, Uuid)> = monitor_statuses
        .iter()
        .filter_map(|s| {
            let sid = id(s, "_id")?;
            let is_down = downtime_status_ids.contains(&sid);
            let prio = number(s, "priority").unwrap_or(0.0);
            Some((is_down, prio, sid))
        })
        .collect();
    ranked_statuses.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.total_cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    let ranked_status_ids: Vec<Uuid> = ranked_statuses.iter().map(|(_, _, sid)| *sid).collect();
    let status_rank: HashMap<Uuid, usize> = ranked_status_ids
        .iter()
        .enumerate()
        .map(|(i, sid)| (*sid, i))
        .collect();

    let mut monitor_group_statuses: HashMap<Uuid, Uuid> = HashMap::new();
    for (gid, members) in groups {
        let live_members: Vec<&NodeRow> = members
            .iter()
            .filter(|m| {
                related(m, "monitor")
                    .is_some_and(|mon| !is_monitor_nothing_live(mon, &starting_status_ids))
            })
            .collect();
        if live_members.is_empty() {
            continue;
        }
        let worst = live_members
            .iter()
            .filter_map(|m| related(m, "monitor").and_then(|mon| id(mon, "currentMonitorStatusId")))
            .max_by_key(|sid| status_rank.get(sid).copied().unwrap_or(0));
        if let Some(status_id) = worst {
            monitor_group_statuses.insert(*gid, status_id);
        }
    }

    let mut not_monitored_resource_ids: Vec<String> = Vec::new();
    let mut not_monitored_yet_resource_ids: Vec<String> = Vec::new();
    for res in resources.iter() {
        let res_id = text(res, "_id");
        if res_id.is_empty() {
            continue;
        }
        if let Some(mon) = related(res, "monitor") {
            if is_monitor_nothing_live(mon, &starting_status_ids) {
                not_monitored_resource_ids.push(res_id.to_string());
            }
            if is_monitor_not_monitored_yet(mon, &starting_status_ids) {
                not_monitored_yet_resource_ids.push(res_id.to_string());
            }
        } else if let Some(gid) = id(res, "monitorGroupId") {
            let members = group_members_map.get(&gid).copied().unwrap_or(&[]);
            if !members.is_empty() {
                let all_off_or_unmeasured = members.iter().all(|m| {
                    related(m, "monitor")
                        .is_some_and(|mon| is_monitor_nothing_live(mon, &starting_status_ids))
                });
                if all_off_or_unmeasured {
                    not_monitored_resource_ids.push(res_id.to_string());
                }
                let all_unmeasured = members.iter().all(|m| {
                    related(m, "monitor")
                        .is_some_and(|mon| is_monitor_not_monitored_yet(mon, &starting_status_ids))
                });
                if all_unmeasured {
                    not_monitored_yet_resource_ids.push(res_id.to_string());
                }
            }
        }
    }

    // Compute overallStatus honoring per-group statusAggregation / offlineThresholdPercent
    // rules (Node's `StatusPageGroupStatusAggregationUtil.getOverallMonitorStatus`), and
    // returning null when every resource on the page is unmonitored.
    let not_monitored_set: HashSet<&str> = not_monitored_resource_ids
        .iter()
        .map(String::as_str)
        .collect();
    let overall_status_json = compute_overall_status_for_page(
        resource_groups,
        resources,
        monitor_statuses,
        &status_by_id,
        &monitor_group_statuses,
        &not_monitored_set,
    )
    .map(|s| row_json(&MONITOR_STATUS_SELECT, s))
    .unwrap_or(Value::Null);

    // Strip internal not-monitored-yet fields (`firstMeasuredAt`, `monitorType`) from resource monitors.
    for res in resources.iter_mut() {
        if let Some(Value::Object(mon)) = res.get_mut("monitor") {
            mon.remove("firstMeasuredAt");
            mon.remove("monitorType");
        }
    }

    OverviewResourceStatusSummary {
        downtime_status_ids,
        ranked_status_ids,
        monitor_group_statuses,
        not_monitored_resource_ids,
        not_monitored_yet_resource_ids,
        overall_status_json,
    }
}

/// Reads what a page's resources are drawn from (`getStatusPageResourcesAndTimelines`).
pub(super) async fn load_page_resources(
    state: &PlatformDomainState,
    page_id: Uuid,
) -> Result<PageResources, PlatformError> {
    let page = page_row(state, page_id, &PAGE_OVERVIEW_SETTINGS).await?;
    let project_id = id(&page, "projectId").unwrap_or_default();
    let monitor_statuses = state
        .store
        .read_content(&ContentRead::of_list(
            &MONITOR_STATUS_SELECT,
            vec![Filter::Is("projectId", project_id)],
        ))
        .await?;
    let resource_groups = state
        .store
        .read_content(&ContentRead::of_list(
            &OVERVIEW_RESOURCE_GROUP,
            vec![Filter::Is("statusPageId", page_id)],
        ))
        .await?;
    let mut resources = without_archived_monitors(
        state
            .store
            .read_content(&ContentRead::of_list(
                &OVERVIEW_RESOURCE,
                vec![Filter::Is("statusPageId", page_id)],
            ))
            .await?,
    );
    let monitor_groups = group_members(state, &monitor_group_ids(&resources)).await?;
    let statuses = compute_overview_resource_statuses(
        &page,
        &monitor_statuses,
        &resource_groups,
        &mut resources,
        &monitor_groups,
        &members_by_group(&monitor_groups),
    );
    Ok(PageResources {
        page,
        monitor_statuses,
        resource_groups,
        resources,
        monitor_groups,
        statuses,
    })
}

/// The hours the uptime of `page` is measured over; `None` around the clock.
pub(super) async fn service_hours_of(
    state: &PlatformDomainState,
    page: &NodeRow,
) -> Result<Option<ServiceHours>, PlatformError> {
    let Some(pool) = state.store.pg_pool() else {
        return Ok(None);
    };
    let hours = ServiceHours::load(
        pool,
        page.get("serviceHours"),
        page.get("serviceHoursTimezone").and_then(Value::as_str),
        id(page, "serviceHoursHolidayCalendarId"),
    )
    .await
    .map_err(failed)?;
    Ok(hours)
}

pub(super) fn members_by_group(groups: &[(Uuid, Vec<NodeRow>)]) -> HashMap<Uuid, &[NodeRow]> {
    groups
        .iter()
        .map(|(group_id, members)| (*group_id, members.as_slice()))
        .collect()
}

/// What the history of a page's uptime and the rows of its timeline are read from: the same for
/// every reader of one overview.
pub(super) struct UptimeInputs {
    /// Each monitor whose history or uptime the page shows, on its own or in a group.
    monitor_ids: Vec<Uuid>,
    monitor_groups: Vec<(Uuid, Vec<Uuid>)>,
    /// The groups whose uptime is shown as a percentage.
    merged_downtime_group_ids: HashSet<Uuid>,
    ranked_status_ids: Vec<Uuid>,
    downtime_status_ids: HashSet<Uuid>,
    /// The hours the page is measured over; `None` around the clock.
    service_hours: Option<ServiceHours>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    read_at: DateTime<Utc>,
}

struct OverviewPageContext<'a> {
    page: &'a NodeRow,
    page_id: Uuid,
    project_id: Uuid,
    only_show_scoped: bool,
    mode: &'a str,
    show_incidents: bool,
    show_episodes: bool,
    show_related: bool,
    show_maintenance: bool,
    show_announcements: bool,
    page_monitors: &'a [Uuid],
    start_date: DateTime<Utc>,
    now: DateTime<Utc>,
}

/// Which monitors and groups the page draws a history or an uptime percentage of, and over what
/// window.
fn uptime_inputs(
    resources: &[NodeRow],
    group_members_map: &HashMap<Uuid, &[NodeRow]>,
    statuses: &OverviewResourceStatusSummary,
    service_hours: Option<ServiceHours>,
    (start, end): (DateTime<Utc>, DateTime<Utc>),
    read_at: DateTime<Utc>,
) -> UptimeInputs {
    let mut monitor_ids: Vec<Uuid> = Vec::new();
    let mut seen_monitors = HashSet::new();
    let mut monitor_groups: Vec<(Uuid, Vec<Uuid>)> = Vec::new();
    let mut seen_groups = HashSet::new();
    let mut merged_downtime_group_ids: HashSet<Uuid> = HashSet::new();

    for res in resources {
        let wants_chart = flag(res, "showStatusHistoryChart");
        let wants_pct = flag(res, "showUptimePercent");
        if !wants_chart && !wants_pct {
            continue;
        }
        if let Some(mid) = id(res, "monitorId") {
            if seen_monitors.insert(mid) {
                monitor_ids.push(mid);
            }
        }
        if let Some(gid) = id(res, "monitorGroupId") {
            let member_ids: Vec<Uuid> = group_members_map
                .get(&gid)
                .copied()
                .unwrap_or(&[])
                .iter()
                .filter_map(|m| id(m, "monitorId"))
                .collect();
            for mid in &member_ids {
                if seen_monitors.insert(*mid) {
                    monitor_ids.push(*mid);
                }
            }
            if seen_groups.insert(gid) {
                monitor_groups.push((gid, member_ids));
            }
            if wants_pct {
                merged_downtime_group_ids.insert(gid);
            }
        }
    }
    UptimeInputs {
        monitor_ids,
        monitor_groups,
        merged_downtime_group_ids,
        ranked_status_ids: statuses.ranked_status_ids.clone(),
        downtime_status_ids: statuses.downtime_status_ids.clone(),
        service_hours,
        start,
        end,
        read_at,
    }
}

impl UptimeInputs {
    /// The time zone of the hours the page is measured over; `None` around the clock.
    pub(super) fn service_hours_timezone(&self) -> Option<&'static str> {
        self.service_hours.as_ref().map(ServiceHours::timezone)
    }

    /// The history of the page's uptime, cut into the days of `timezone` (`buildUptimeHistory`).
    pub(super) async fn history(
        &self,
        state: &PlatformDomainState,
        timezone: &str,
    ) -> Result<UptimeHistoryJson, PlatformError> {
        let Some(pool) = state.store.pg_pool() else {
            return Ok(UptimeHistoryJson {
                uptime_daily_aggregate: json!({
                    "monitors": [],
                    "isComplete": true,
                    "completeFrom": Value::Null,
                    "timezone": "UTC",
                }),
                monitor_group_uptime_daily_aggregate: json!({
                    "monitorGroups": [],
                    "timezone": "UTC",
                }),
                monitor_group_merged_downtime: json!({}),
            });
        };
        let query = UptimeHistoryQuery {
            monitor_ids: &self.monitor_ids,
            monitor_groups: &self.monitor_groups,
            merged_downtime_group_ids: &self.merged_downtime_group_ids,
            ranked_status_ids: &self.ranked_status_ids,
            downtime_status_ids: &self.downtime_status_ids,
            service_hours: self.service_hours.as_ref(),
            start: self.start,
            end: self.end,
            requested_timezone: Some(timezone),
        };
        compute_uptime_history(pool, &query).await
    }

    /// Every status change of the page's monitors in the window of its history, newest first
    /// (`buildMonitorStatusTimelines`).
    pub(super) async fn timeline_rows(
        &self,
        state: &PlatformDomainState,
    ) -> Result<Value, PlatformError> {
        if self.monitor_ids.is_empty() {
            return Ok(json!([]));
        }
        let rows = state
            .store
            .read_content(&ContentRead::of(
                &MONITOR_STATUS_TIMELINE_OVERVIEW,
                vec![
                    Filter::IsAnyOf("monitorId", self.monitor_ids.clone()),
                    Filter::AtOrBefore("startsAt", self.read_at),
                    Filter::AtOrAfterOrUnset("endsAt", self.start),
                ],
                STARTS_AT_DESC,
            ))
            .await?;
        Ok(rows_json(&MONITOR_STATUS_TIMELINE_OVERVIEW, &rows))
    }
}

struct OverviewActiveIncidentsAndEpisodes {
    all_incident_states: Vec<NodeRow>,
    inc_selection: &'static Selection,
    active_incidents: Vec<NodeRow>,
    incident_public_notes: Vec<NodeRow>,
    incident_state_timelines: Vec<NodeRow>,
    active_episodes: Vec<NodeRow>,
    active_episodes_json: Value,
    episode_public_notes: Vec<NodeRow>,
    episode_state_timelines: Vec<NodeRow>,
}

async fn load_overview_active_incidents_and_episodes(
    state: &PlatformDomainState,
    ctx: &OverviewPageContext<'_>,
) -> Result<OverviewActiveIncidentsAndEpisodes, PlatformError> {
    let &OverviewPageContext {
        page,
        page_id,
        project_id,
        only_show_scoped,
        mode,
        show_incidents,
        show_episodes,
        show_related,
        page_monitors,
        ..
    } = ctx;
    let all_incident_states = state
        .store
        .read_content(&ContentRead::of_list(
            &INCIDENT_STATE_FULL,
            vec![Filter::Is("projectId", project_id)],
        ))
        .await?;
    let unresolved_ids = unresolved_incident_state_ids(&all_incident_states);

    let inc_selection = if flag(page, "showIncidentLabelsOnStatusPage") {
        &SHOWN_INCIDENT_WITH_LABELS
    } else {
        &SHOWN_INCIDENT
    };
    let active_incidents =
        if show_incidents && !page_monitors.is_empty() && !unresolved_ids.is_empty() {
            state
                .store
                .read_content(&ContentRead::of(
                    inc_selection,
                    vec![
                        Filter::Is("projectId", project_id),
                        Filter::IsNotTrue("isPrivate"),
                        Filter::Flag("isVisibleOnStatusPage", true),
                        Filter::IncidentScope {
                            status_page_id: page_id,
                            only_show_scoped,
                        },
                        Filter::Pairs {
                            join_table: "IncidentMonitor",
                            owner: "incidentId",
                            other: "monitorId",
                            ids: page_monitors.to_vec(),
                        },
                        Filter::IsAnyOf("currentIncidentStateId", unresolved_ids),
                    ],
                    DECLARED_DESC,
                ))
                .await?
        } else {
            Vec::new()
        };
    let active_inc_ids: Vec<Uuid> = active_incidents
        .iter()
        .filter_map(|row| id(row, "_id"))
        .collect();
    let incident_public_notes = if active_inc_ids.is_empty() {
        Vec::new()
    } else {
        state
            .store
            .read_content(&ContentRead::of(
                &INCIDENT_PUBLIC_NOTE,
                vec![
                    Filter::IsAnyOf("incidentId", active_inc_ids.clone()),
                    Filter::Is("projectId", project_id),
                    Filter::Flag("isPublished", true),
                ],
                POSTED_AT_DESC,
            ))
            .await?
    };
    let incident_state_timelines = if active_inc_ids.is_empty() {
        Vec::new()
    } else {
        state
            .store
            .read_content(&ContentRead::of(
                &INCIDENT_STATE_TIMELINE,
                vec![
                    Filter::IsAnyOf("incidentId", active_inc_ids),
                    Filter::Is("projectId", project_id),
                ],
                STARTS_AT_DESC,
            ))
            .await?
    };

    let ep_selection = if flag(page, "showEpisodeLabelsOnStatusPage") {
        &SHOWN_EPISODE_WITH_LABELS
    } else {
        &SHOWN_EPISODE
    };
    let mut active_episodes: Vec<NodeRow> = Vec::new();
    let mut active_episodes_json = Value::Array(Vec::new());
    if show_episodes && !page_monitors.is_empty() {
        let candidate_eps =
            open_episodes(state, project_id, ep_selection, &all_incident_states).await?;
        let ep_ids: Vec<Uuid> = candidate_eps.iter().filter_map(|e| id(e, "_id")).collect();
        if !ep_ids.is_empty() {
            let by_ep = shown_incidents_by_episode(
                state,
                page_id,
                project_id,
                only_show_scoped,
                &SHOWN_INCIDENT,
                &ep_ids,
                page_monitors,
            )
            .await?;
            active_episodes = candidate_eps
                .into_iter()
                .filter(|ep| {
                    id(ep, "_id")
                        .and_then(|eid| by_ep.get(&eid))
                        .is_some_and(|list| !list.is_empty())
                })
                .collect();
            active_episodes_json = serialize_episodes(
                ep_selection,
                &SHOWN_INCIDENT,
                &active_episodes,
                &by_ep,
                mode,
                show_related,
                page_monitors,
            );
        }
    }
    let active_ep_ids: Vec<Uuid> = active_episodes
        .iter()
        .filter_map(|e| id(e, "_id"))
        .collect();
    let episode_public_notes = if active_ep_ids.is_empty() {
        Vec::new()
    } else {
        state
            .store
            .read_content(&ContentRead::of(
                &EPISODE_PUBLIC_NOTE,
                vec![
                    Filter::IsAnyOf("incidentEpisodeId", active_ep_ids.clone()),
                    Filter::Is("projectId", project_id),
                    Filter::Flag("isPublished", true),
                ],
                POSTED_AT_DESC,
            ))
            .await?
    };
    let episode_state_timelines = if active_ep_ids.is_empty() {
        Vec::new()
    } else {
        state
            .store
            .read_content(&ContentRead::of(
                &EPISODE_STATE_TIMELINE,
                vec![
                    Filter::IsAnyOf("incidentEpisodeId", active_ep_ids),
                    Filter::Is("projectId", project_id),
                ],
                STARTS_AT_DESC,
            ))
            .await?
    };

    Ok(OverviewActiveIncidentsAndEpisodes {
        all_incident_states,
        inc_selection,
        active_incidents,
        incident_public_notes,
        incident_state_timelines,
        active_episodes,
        active_episodes_json,
        episode_public_notes,
        episode_state_timelines,
    })
}

struct OverviewMaintenanceAndAnnouncements {
    maint_states: Vec<NodeRow>,
    maint_groups: MaintenanceStateGroups,
    maint_selection: &'static Selection,
    active_maint: Vec<NodeRow>,
    maint_notes: Vec<NodeRow>,
    maint_timelines: Vec<NodeRow>,
    active_announcements: Vec<NodeRow>,
    bar_color_rules: Vec<NodeRow>,
}

async fn load_overview_maintenance_and_announcements(
    state: &PlatformDomainState,
    ctx: &OverviewPageContext<'_>,
) -> Result<OverviewMaintenanceAndAnnouncements, PlatformError> {
    let &OverviewPageContext {
        page,
        page_id,
        project_id,
        show_maintenance,
        show_announcements,
        now,
        ..
    } = ctx;
    let maint_states = state
        .store
        .read_content(&ContentRead::of_list(
            &MAINTENANCE_STATE_SELECT,
            vec![Filter::Is("projectId", project_id)],
        ))
        .await?;
    let maint_groups = classify_maintenance_states(&maint_states);
    let maint_selection = if flag(page, "showScheduledEventLabelsOnStatusPage") {
        &SHOWN_MAINTENANCE_WITH_LABELS
    } else {
        &SHOWN_MAINTENANCE
    };
    let mut active_maint: Vec<NodeRow> = Vec::new();
    if show_maintenance {
        let base = vec![
            Filter::Pairs {
                join_table: "ScheduledMaintenanceStatusPage",
                owner: "scheduledMaintenanceId",
                other: "statusPageId",
                ids: vec![page_id],
            },
            Filter::Is("projectId", project_id),
            Filter::Flag("isVisibleOnStatusPage", true),
            Filter::AtOrBeforeOrUnset("publishOnStatusPageAt", now),
        ];
        if !maint_groups.in_progress_ids.is_empty() {
            let mut f = base.clone();
            f.push(Filter::IsAnyOf(
                "currentScheduledMaintenanceStateId",
                maint_groups.in_progress_ids.clone(),
            ));
            active_maint = state
                .store
                .read_content(&ContentRead::of(maint_selection, f, STARTS_AT_ASC))
                .await?;
        }
        if !maint_groups.waiting_ids.is_empty() {
            let mut f = base;
            f.push(Filter::IsAnyOf(
                "currentScheduledMaintenanceStateId",
                maint_groups.waiting_ids.clone(),
            ));
            let upcoming = state
                .store
                .read_content(&ContentRead::of(maint_selection, f, STARTS_AT_ASC))
                .await?;
            dedup_rows_by_id(&mut active_maint, upcoming);
        }
    }
    let active_maint_ids: Vec<Uuid> = active_maint.iter().filter_map(|e| id(e, "_id")).collect();
    let maint_notes = if active_maint_ids.is_empty() {
        Vec::new()
    } else {
        state
            .store
            .read_content(&ContentRead::of(
                &MAINTENANCE_PUBLIC_NOTE,
                vec![
                    Filter::IsAnyOf("scheduledMaintenanceId", active_maint_ids.clone()),
                    Filter::Is("projectId", project_id),
                    Filter::Flag("isPublished", true),
                ],
                POSTED_AT_ASC,
            ))
            .await?
    };
    let maint_timelines = if active_maint_ids.is_empty() {
        Vec::new()
    } else {
        state
            .store
            .read_content(&ContentRead::of(
                &MAINTENANCE_STATE_TIMELINE,
                vec![
                    Filter::IsAnyOf("scheduledMaintenanceId", active_maint_ids),
                    Filter::Is("projectId", project_id),
                ],
                STARTS_AT_DESC,
            ))
            .await?
    };

    let active_announcements = if show_announcements {
        state
            .store
            .read_content(&ContentRead::of(
                &SHOWN_ANNOUNCEMENT,
                vec![
                    Filter::Pairs {
                        join_table: "AnnouncementStatusPage",
                        owner: "announcementId",
                        other: "statusPageId",
                        ids: vec![page_id],
                    },
                    Filter::Is("projectId", project_id),
                    Filter::AtOrBefore("showAnnouncementAt", now),
                    Filter::AfterOrUnset("endAnnouncementAt", now),
                ],
                NEWEST_FIRST,
            ))
            .await?
    } else {
        Vec::new()
    };

    let bar_color_rules = state
        .store
        .read_content(&ContentRead::of_list(
            &BAR_COLOR_RULE,
            vec![Filter::Is("statusPageId", page_id)],
        ))
        .await?;

    Ok(OverviewMaintenanceAndAnnouncements {
        maint_states,
        maint_groups,
        maint_selection,
        active_maint,
        maint_notes,
        maint_timelines,
        active_announcements,
        bar_color_rules,
    })
}

struct OverviewTimelineEvents {
    timeline_incidents: Vec<NodeRow>,
    timeline_episodes_json: Value,
    timeline_maintenance: Vec<NodeRow>,
}

async fn load_overview_timeline_events(
    state: &PlatformDomainState,
    ctx: &OverviewPageContext<'_>,
    started_maint_ids: Vec<Uuid>,
) -> Result<OverviewTimelineEvents, PlatformError> {
    let &OverviewPageContext {
        page,
        page_id,
        project_id,
        only_show_scoped,
        mode,
        show_incidents,
        show_maintenance,
        page_monitors,
        start_date,
        now,
        ..
    } = ctx;
    // A page that shows episodes but no incidents names no incident: its uptime history lists
    // the episodes of the window's incidents.
    let shows_episodes_only = mode == "EpisodesOnly";
    let mut timeline_incidents =
        if (show_incidents || shows_episodes_only) && !page_monitors.is_empty() {
            state
                .store
                .read_content(&ContentRead::of(
                    &TIMELINE_INCIDENT,
                    vec![
                        Filter::Is("projectId", project_id),
                        Filter::IsNotTrue("isPrivate"),
                        Filter::Flag("isVisibleOnStatusPage", true),
                        Filter::IncidentScope {
                            status_page_id: page_id,
                            only_show_scoped,
                        },
                        Filter::Pairs {
                            join_table: "IncidentMonitor",
                            owner: "incidentId",
                            other: "monitorId",
                            ids: page_monitors.to_vec(),
                        },
                        Filter::Within("declaredAt", start_date, now),
                    ],
                    DECLARED_DESC,
                ))
                .await?
        } else {
            Vec::new()
        };

    // Nor does one that groups incidents by episode and hides them there: an incident of an
    // episode it shows is replaced by the episode, and one of none stays.
    let hides_grouped_incidents =
        mode == "GroupedByEpisode" && !shows_related_incidents_on_episodes(page);
    let timeline_episodes_json = if shows_episodes_only || hides_grouped_incidents {
        let (episodes, grouped) =
            timeline_episodes(state, project_id, &timeline_incidents, page_monitors).await?;
        timeline_incidents.retain(|incident| {
            !shows_episodes_only && id(incident, "_id").is_none_or(|id| !grouped.contains(&id))
        });
        episodes
    } else {
        json!([])
    };

    let timeline_maintenance =
        if show_maintenance && !page_monitors.is_empty() && !started_maint_ids.is_empty() {
            state
                .store
                .read_content(&ContentRead::of(
                    &TIMELINE_MAINTENANCE,
                    vec![
                        Filter::Pairs {
                            join_table: "ScheduledMaintenanceStatusPage",
                            owner: "scheduledMaintenanceId",
                            other: "statusPageId",
                            ids: vec![page_id],
                        },
                        Filter::Is("projectId", project_id),
                        Filter::Flag("isVisibleOnStatusPage", true),
                        Filter::AtOrBeforeOrUnset("publishOnStatusPageAt", now),
                        Filter::IsAnyOf("currentScheduledMaintenanceStateId", started_maint_ids),
                        Filter::AtOrBefore("startsAt", now),
                        Filter::AtOrAfter("endsAt", start_date),
                    ],
                    STARTS_AT_DESC,
                ))
                .await?
        } else {
            Vec::new()
        };

    Ok(OverviewTimelineEvents {
        timeline_incidents,
        timeline_episodes_json,
        timeline_maintenance,
    })
}

/// What a page shows but for the history of its uptime and the rows of its timeline, and what
/// those two are read from (`buildOverviewBase`).
pub(super) async fn read_overview(
    state: &PlatformDomainState,
    page_id: Uuid,
) -> Result<(Value, UptimeInputs), PlatformError> {
    // 1. Monitor statuses, resource groups, and status page resources.
    let PageResources {
        page,
        monitor_statuses,
        resource_groups,
        resources,
        monitor_groups: groups,
        statuses: status_summary,
    } = load_page_resources(state, page_id).await?;
    let page_monitors = monitors_on_page(&resources, &groups);
    let group_members_map = members_by_group(&groups);
    let project_id = id(&page, "projectId").unwrap_or_default();
    let only_show_scoped = flag(&page, "onlyShowScopedIncidents");
    let mode = incident_list_mode(&page);
    let show_incidents = flag(&page, "showIncidentsOnStatusPage");
    let show_episodes = flag(&page, "showEpisodesOnStatusPage");
    let show_maintenance = flag(&page, "showScheduledMaintenanceEventsOnStatusPage");
    let show_announcements = flag(&page, "showAnnouncementsOnStatusPage");
    let show_related = shows_related_incidents_on_episodes(&page);

    let uptime_days = number(&page, "showUptimeHistoryInDays")
        .map(|d| (d.floor() as i64).clamp(1, 90))
        .unwrap_or(90);
    let now = state.config.now();
    // Quantize the uptime window to 10-second ticks (matching `max-age=10`) so
    // consecutive public GET /overview requests produce a stable ETag and 304.
    let uptime_end =
        chrono::DateTime::from_timestamp((now.timestamp() / 10) * 10, 0).unwrap_or(now);
    let start_date = uptime_end - Duration::days(uptime_days);

    let overview_ctx = OverviewPageContext {
        page: &page,
        page_id,
        project_id,
        only_show_scoped,
        mode,
        show_incidents,
        show_episodes,
        show_related,
        show_maintenance,
        show_announcements,
        page_monitors: &page_monitors,
        start_date,
        now,
    };

    // 2. What the uptime history is cut from, for each reader in the days of their time zone.
    let service_hours = service_hours_of(state, &page).await?;
    let told_of_hours = service_hours.as_ref().map(ServiceHours::told);
    let uptime = uptime_inputs(
        &resources,
        &group_members_map,
        &status_summary,
        service_hours,
        (start_date, uptime_end),
        now,
    );

    // 3. Active incidents, active episodes, scheduled maintenance, active announcements, bar color rules.
    let active_inc = load_overview_active_incidents_and_episodes(state, &overview_ctx).await?;

    let maint_and_ann = load_overview_maintenance_and_announcements(state, &overview_ctx).await?;

    let timeline =
        load_overview_timeline_events(state, &overview_ctx, maint_and_ann.maint_groups.started_ids)
            .await?;

    // Incident states only emitted when an active incident or episode is shown (Node line 8432).
    let shown_inc_states =
        if !active_inc.active_incidents.is_empty() || !active_inc.active_episodes.is_empty() {
            rows_json(&INCIDENT_STATE_FULL, &active_inc.all_incident_states)
        } else {
            Value::Array(Vec::new())
        };

    // Strip internal statusPage fields (`projectId`, `onlyShowScopedIncidents`), and say which
    // hours the page is measured over.
    let mut status_page_json_val = row_json(&PAGE_OVERVIEW_SETTINGS, &page);
    if let Some(obj) = status_page_json_val.as_object_mut() {
        obj.remove("projectId");
        obj.remove("onlyShowScopedIncidents");
        obj.remove("serviceHours");
        obj.remove("serviceHoursTimezone");
        obj.remove("serviceHoursHolidayCalendarId");
        obj.extend(told_of_hours.unwrap_or_default());
    }

    let overview = json!({
        "overallStatus": status_summary.overall_status_json,
        "scheduledMaintenanceEventsPublicNotes": rows_json(&MAINTENANCE_PUBLIC_NOTE, &maint_and_ann.maint_notes),
        "statusPageHistoryChartBarColorRules": rows_json(&BAR_COLOR_RULE, &maint_and_ann.bar_color_rules),
        "scheduledMaintenanceEvents": serialize_maintenances(
            maint_and_ann.maint_selection,
            &maint_and_ann.active_maint,
            &page_monitors,
            false,
        ),
        "activeAnnouncements": rows_json(&SHOWN_ANNOUNCEMENT, &maint_and_ann.active_announcements),
        "incidentPublicNotes": rows_json(&INCIDENT_PUBLIC_NOTE, &active_inc.incident_public_notes),
        "activeIncidents": serialize_incidents(active_inc.inc_selection, &active_inc.active_incidents, &page_monitors),
        "incidentStates": shown_inc_states,
        "activeEpisodes": active_inc.active_episodes_json,
        "episodePublicNotes": rows_json(&EPISODE_PUBLIC_NOTE, &active_inc.episode_public_notes),
        "episodeStateTimelines": rows_json(&EPISODE_STATE_TIMELINE, &active_inc.episode_state_timelines),
        "resourceGroups": rows_json(&OVERVIEW_RESOURCE_GROUP, &resource_groups),
        "monitorStatuses": rows_json(&MONITOR_STATUS_SELECT, &monitor_statuses),
        "statusPageResources": rows_json(&OVERVIEW_RESOURCE, &resources),
        "incidentStateTimelines": rows_json(&INCIDENT_STATE_TIMELINE, &active_inc.incident_state_timelines),
        "statusPage": status_page_json_val,
        "scheduledMaintenanceStateTimelines": rows_json(&MAINTENANCE_STATE_TIMELINE, &maint_and_ann.maint_timelines),
        "scheduledMaintenanceStates": rows_json(&MAINTENANCE_STATE_SELECT, &maint_and_ann.maint_states),
        "monitorGroupCurrentStatuses": monitor_group_statuses_json(&groups, &status_summary),
        "notMonitoredResourceIds": status_summary.not_monitored_resource_ids,
        "notMonitoredYetResourceIds": status_summary.not_monitored_yet_resource_ids,
        "monitorsInGroup": monitors_in_group_json(&groups),
        "timelineIncidents": serialize_incidents(&TIMELINE_INCIDENT, &timeline.timeline_incidents, &page_monitors),
        "timelineEpisodes": timeline.timeline_episodes_json,
        "incidentListMode": mode,
        "timelineScheduledMaintenanceEvents": serialize_maintenances(
            &TIMELINE_MAINTENANCE,
            &timeline.timeline_maintenance,
            &page_monitors,
            true,
        ),
    });
    Ok((overview, uptime))
}

/// The status of each monitor group something checks, by the group's id.
fn monitor_group_statuses_json(
    groups: &[(Uuid, Vec<NodeRow>)],
    statuses: &OverviewResourceStatusSummary,
) -> Value {
    let mut written = Map::new();
    for (group_id, _) in groups {
        if let Some(status) = statuses.monitor_group_statuses.get(group_id) {
            written.insert(group_id.to_string(), object_id(&status.to_string()));
        }
    }
    Value::Object(written)
}

/// What a reader asks of the overview: a `POST` in its body, and in its address where the body
/// says nothing.
pub(super) struct OverviewAsked {
    pub(super) timezone: Option<String>,
    /// Whether the rows of the timeline are in the answer: they are unless the reader says
    /// `false` (`StatusPageOverviewTimelines.areAskedFor`).
    pub(super) with_timeline_rows: bool,
}

impl OverviewAsked {
    /// Reads both. The body of a `GET` counts for nothing, as a cache in front of OneUptime keeps
    /// its answer by the address alone.
    pub(super) fn read(method: &Method, query: &OverviewQuery, body: &Bytes) -> Self {
        let sent = if method == Method::GET {
            Value::Null
        } else {
            serde_json::from_slice(body).unwrap_or(Value::Null)
        };
        let asked = |name: &str, in_address: &Option<String>| match sent.get(name) {
            None | Some(Value::Null) => in_address.clone().map(Value::String),
            Some(in_body) => Some(in_body.clone()),
        };
        let timezone = asked("timezone", &query.timezone);
        let rows = asked("monitorStatusTimelines", &query.monitor_status_timelines);
        Self {
            timezone: timezone.and_then(|zone| zone.as_str().map(str::to_owned)),
            with_timeline_rows: match rows {
                Some(Value::Bool(is_asked_for)) => is_asked_for,
                Some(Value::String(text)) => !text.trim().eq_ignore_ascii_case("false"),
                _ => true,
            },
        }
    }
}
