use super::*;
use crate::node_rows::{
    flag, id, number, object_id, related, row_json, rows_json, text, ContentRead, Filter, NodeRow,
    Selection, NEWEST_FIRST,
};
use crate::state::PlatformDomainState;
use crate::status_page_uptime::{compute_uptime_history, UptimeHistoryQuery};
use crate::PlatformError;
use axum::body::Bytes;
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

// ============================================================================
// Overview (buildOverviewBase + buildUptimeHistory)
// ============================================================================

#[derive(Debug, Deserialize, Default)]
pub(crate) struct OverviewQuery {
    pub timezone: Option<String>,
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
        .read_content(&ContentRead::of(
            &MONITOR_STATUS_SELECT,
            vec![Filter::Is("projectId", project_id)],
            PRIORITY_ASC,
        ))
        .await?;
    let resource_groups = state
        .store
        .read_content(&ContentRead::of(
            &OVERVIEW_RESOURCE_GROUP,
            vec![Filter::Is("statusPageId", page_id)],
            ORDER_ASC,
        ))
        .await?;
    let mut resources = without_archived_monitors(
        state
            .store
            .read_content(&ContentRead::of(
                &OVERVIEW_RESOURCE,
                vec![Filter::Is("statusPageId", page_id)],
                ORDER_ASC,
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

pub(super) fn members_by_group(groups: &[(Uuid, Vec<NodeRow>)]) -> HashMap<Uuid, &[NodeRow]> {
    groups
        .iter()
        .map(|(group_id, members)| (*group_id, members.as_slice()))
        .collect()
}

struct OverviewUptimeData {
    monitor_status_timelines: Vec<NodeRow>,
    uptime: crate::status_page_uptime::UptimeHistoryJson,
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
    uptime_end: DateTime<Utc>,
    now: DateTime<Utc>,
    requested_timezone: Option<&'a str>,
}

async fn load_overview_uptime(
    state: &PlatformDomainState,
    ctx: &OverviewPageContext<'_>,
    resources: &[NodeRow],
    group_members_map: &HashMap<Uuid, &[NodeRow]>,
    ranked_status_ids: &[Uuid],
    downtime_status_ids: &HashSet<Uuid>,
) -> Result<OverviewUptimeData, PlatformError> {
    let start_date = ctx.start_date;
    let uptime_end = ctx.uptime_end;
    let now = ctx.now;
    let requested_timezone = ctx.requested_timezone;
    let mut monitors_for_timeline: Vec<Uuid> = Vec::new();
    let mut seen_tl = HashSet::new();
    let mut groups_for_uptime: Vec<(Uuid, Vec<Uuid>)> = Vec::new();
    let mut seen_uptime_groups = HashSet::new();
    let mut merged_downtime_group_ids: HashSet<Uuid> = HashSet::new();

    for res in resources {
        let wants_chart = flag(res, "showStatusHistoryChart");
        let wants_pct = flag(res, "showUptimePercent");
        if !wants_chart && !wants_pct {
            continue;
        }
        if let Some(mid) = id(res, "monitorId") {
            if seen_tl.insert(mid) {
                monitors_for_timeline.push(mid);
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
                if seen_tl.insert(*mid) {
                    monitors_for_timeline.push(*mid);
                }
            }
            if seen_uptime_groups.insert(gid) {
                groups_for_uptime.push((gid, member_ids));
            }
            if wants_pct {
                merged_downtime_group_ids.insert(gid);
            }
        }
    }

    let monitor_status_timelines = if monitors_for_timeline.is_empty() {
        Vec::new()
    } else {
        let mut rows = state
            .store
            .read_content(&ContentRead::of(
                &MONITOR_STATUS_TIMELINE_OVERVIEW,
                vec![
                    Filter::IsAnyOf("monitorId", monitors_for_timeline.clone()),
                    Filter::AtOrBefore("startsAt", now),
                    Filter::AtOrAfterOrUnset("endsAt", start_date),
                ],
                STARTS_AT_DESC,
            ))
            .await?;
        rows.sort_by(|a, b| text(a, "startsAt").cmp(text(b, "startsAt")));
        rows
    };

    let uptime = if let Some(pool) = state.store.pg_pool() {
        compute_uptime_history(
            pool,
            &UptimeHistoryQuery {
                monitor_ids: &monitors_for_timeline,
                monitor_groups: &groups_for_uptime,
                merged_downtime_group_ids: &merged_downtime_group_ids,
                ranked_status_ids,
                downtime_status_ids,
                start: start_date,
                end: uptime_end,
                requested_timezone,
            },
        )
        .await?
    } else {
        crate::status_page_uptime::UptimeHistoryJson {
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
        }
    };

    Ok(OverviewUptimeData {
        monitor_status_timelines,
        uptime,
    })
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
        .read_content(&ContentRead::of(
            &INCIDENT_STATE_FULL,
            vec![Filter::Is("projectId", project_id)],
            ORDER_ASC,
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
                        Filter::IsAnyOf("currentIncidentStateId", unresolved_ids.clone()),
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
                POSTED_AT_ASC,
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
    if show_episodes && !page_monitors.is_empty() && !unresolved_ids.is_empty() {
        let candidate_eps = state
            .store
            .read_content(&ContentRead::of(
                ep_selection,
                vec![
                    Filter::Is("projectId", project_id),
                    Filter::Flag("isVisibleOnStatusPage", true),
                    Filter::IsNotTrue("isPrivate"),
                    Filter::IsAnyOf("currentIncidentStateId", unresolved_ids),
                ],
                DECLARED_DESC,
            ))
            .await?;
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
        .read_content(&ContentRead::of(
            &MAINTENANCE_STATE_SELECT,
            vec![Filter::Is("projectId", project_id)],
            ORDER_ASC,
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
        .read_content(&ContentRead::of(
            &BAR_COLOR_RULE,
            vec![Filter::Is("statusPageId", page_id)],
            ORDER_ASC,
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
    maint_selection: &'static Selection,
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
                    maint_selection,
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

/// `buildOverviewBase` + `buildUptimeHistory`: full `StatusPageAPI` overview payload.
pub(crate) async fn shown_overview(
    state: &PlatformDomainState,
    page_id: Uuid,
    requested_timezone: Option<&str>,
) -> Result<Value, PlatformError> {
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
        uptime_end,
        now,
        requested_timezone,
    };

    // 2. Uptime daily aggregates + monitor group merged downtime from PostgreSQL MonitorStatusTimeline.
    let uptime_data = load_overview_uptime(
        state,
        &overview_ctx,
        &resources,
        &group_members_map,
        &status_summary.ranked_status_ids,
        &status_summary.downtime_status_ids,
    )
    .await?;

    // 3. Active incidents, active episodes, scheduled maintenance, active announcements, bar color rules.
    let active_inc = load_overview_active_incidents_and_episodes(state, &overview_ctx).await?;

    let maint_and_ann = load_overview_maintenance_and_announcements(state, &overview_ctx).await?;

    let timeline = load_overview_timeline_events(
        state,
        &overview_ctx,
        maint_and_ann.maint_selection,
        maint_and_ann.maint_groups.started_ids,
    )
    .await?;

    // Incident states only emitted when an active incident or episode is shown (Node line 8432).
    let shown_inc_states =
        if !active_inc.active_incidents.is_empty() || !active_inc.active_episodes.is_empty() {
            rows_json(&INCIDENT_STATE_FULL, &active_inc.all_incident_states)
        } else {
            Value::Array(Vec::new())
        };

    // Strip internal statusPage fields (`projectId`, `onlyShowScopedIncidents`).
    let mut status_page_json_val = row_json(&PAGE_OVERVIEW_SETTINGS, &page);
    if let Some(obj) = status_page_json_val.as_object_mut() {
        obj.remove("projectId");
        obj.remove("onlyShowScopedIncidents");
    }

    Ok(json!({
        "overallStatus": status_summary.overall_status_json,
        "scheduledMaintenanceEventsPublicNotes": rows_json(&MAINTENANCE_PUBLIC_NOTE, &maint_and_ann.maint_notes),
        "statusPageHistoryChartBarColorRules": rows_json(&BAR_COLOR_RULE, &maint_and_ann.bar_color_rules),
        "scheduledMaintenanceEvents": rows_json(maint_and_ann.maint_selection, &maint_and_ann.active_maint),
        "activeAnnouncements": rows_json(&SHOWN_ANNOUNCEMENT, &maint_and_ann.active_announcements),
        "incidentPublicNotes": rows_json(&INCIDENT_PUBLIC_NOTE, &active_inc.incident_public_notes),
        "activeIncidents": serialize_incidents(active_inc.inc_selection, &active_inc.active_incidents, &page_monitors),
        "incidentStates": shown_inc_states,
        "activeEpisodes": active_inc.active_episodes_json,
        "episodePublicNotes": rows_json(&EPISODE_PUBLIC_NOTE, &active_inc.episode_public_notes),
        "episodeStateTimelines": rows_json(&EPISODE_STATE_TIMELINE, &active_inc.episode_state_timelines),
        "monitorGroupMergedDowntime": uptime_data.uptime.monitor_group_merged_downtime,
        "monitorStatusTimelines": rows_json(&MONITOR_STATUS_TIMELINE_OVERVIEW, &uptime_data.monitor_status_timelines),
        "uptimeDailyAggregate": uptime_data.uptime.uptime_daily_aggregate,
        "monitorGroupUptimeDailyAggregate": uptime_data.uptime.monitor_group_uptime_daily_aggregate,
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
        "timelineScheduledMaintenanceEvents": rows_json(maint_and_ann.maint_selection, &timeline.timeline_maintenance),
    }))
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

/// Extracts an optional `timezone` parameter from query string or POST JSON body.
pub(crate) fn extract_overview_timezone(query: &OverviewQuery, body: &Bytes) -> Option<String> {
    if let Some(ref tz) = query.timezone {
        if !tz.trim().is_empty() {
            return Some(tz.trim().to_string());
        }
    }
    if !body.is_empty() {
        if let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(body) {
            if let Some(tz) = map.get("timezone").and_then(Value::as_str) {
                if !tz.trim().is_empty() {
                    return Some(tz.trim().to_string());
                }
            }
        }
    }
    None
}
