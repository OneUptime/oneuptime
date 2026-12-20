use super::*;
use crate::node_rows::{flag, id, rows_json, text, ContentRead, Filter, NodeRow, NEWEST_FIRST};
use crate::state::PlatformDomainState;
use crate::{PlatformError, RequestHeaders};
use axum::extract::{Path, State};
use axum::http::Method;
use axum::response::Response;
use chrono::Duration;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// Announcements (readShownAnnouncements)
// ============================================================================

/// `readShownAnnouncements`: the announcements the page shows, as its
/// Announcements tab reads them, or the one asked for.
pub(super) async fn shown_announcements(
    state: &PlatformDomainState,
    page_id: Uuid,
    announcement_id: Option<&str>,
) -> Result<Value, PlatformError> {
    let page = page_row(state, page_id, &PAGE_ANNOUNCEMENT_SETTINGS).await?;
    if !flag(&page, "showAnnouncementsOnStatusPage") {
        return Err(PlatformError::BadData(
            ANNOUNCEMENTS_NOT_ENABLED.to_string(),
        ));
    }
    let now = state.config.now();
    let history_in_days = history_in_days(page.get("showAnnouncementHistoryInDays"));
    let project_id = id(&page, "projectId").unwrap_or_default();
    let mut filters = vec![
        Filter::Pairs {
            join_table: "AnnouncementStatusPage",
            owner: "announcementId",
            other: "statusPageId",
            ids: vec![page_id],
        },
        Filter::Is("projectId", project_id),
    ];
    match announcement_id {
        // By its ID there is no history window, but one still to come is
        // not shown yet.
        Some(announcement_id) => {
            filters.push(Filter::Is("_id", item_id("_id", announcement_id)?));
            filters.push(Filter::AtOrBefore("showAnnouncementAt", now));
        }
        None => filters.push(Filter::Within(
            "showAnnouncementAt",
            now - Duration::days(history_in_days),
            now,
        )),
    }
    let announcements = state
        .store
        .read_content(&ContentRead::of(&SHOWN_ANNOUNCEMENT, filters, NEWEST_FIRST))
        .await?;
    let resources = without_archived_monitors(
        state
            .store
            .read_content(&ContentRead::of(
                &LISTED_RESOURCE,
                vec![Filter::Is("statusPageId", page_id)],
                NEWEST_FIRST,
            ))
            .await?,
    );
    let groups = group_members(state, &monitor_group_ids(&resources)).await?;
    Ok(json!({
        "historyInDays": history_in_days,
        "announcements": rows_json(&SHOWN_ANNOUNCEMENT, &announcements),
        "statusPageResources": rows_json(&LISTED_RESOURCE, &resources),
        "monitorsInGroup": monitors_in_group_json(&groups),
    }))
}

/// `POST|GET /status-page/announcements/:statusPageIdOrDomain`.
pub(crate) async fn announcements(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    let page = readable_page(&state, &headers, &id_or_domain).await?;
    let body = shown_announcements(&state, page.id, None).await?;
    Ok(status_page_json(
        &method,
        &headers,
        page.is_open_to_everyone,
        &body,
    ))
}

/// `POST|GET /status-page/announcements/:statusPageIdOrDomain/:announcementId`.
pub(crate) async fn announcement(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path((id_or_domain, announcement_id)): Path<(String, String)>,
) -> Result<Response, PlatformError> {
    let page = readable_page(&state, &headers, &id_or_domain).await?;
    let body = shown_announcements(&state, page.id, Some(&announcement_id)).await?;
    Ok(status_page_json(
        &method,
        &headers,
        page.is_open_to_everyone,
        &body,
    ))
}

// ============================================================================
// Incidents (readShownIncidents)
// ============================================================================

/// `readShownIncidents`: full `StatusPageAPI` response for `/incidents/:idOrDomain`
/// and `/incidents/:idOrDomain/:incidentId`.
pub(crate) async fn shown_incidents(
    state: &PlatformDomainState,
    page_id: Uuid,
    incident_id: Option<&str>,
    category: Option<&str>,
) -> Result<Value, PlatformError> {
    let page = page_row(state, page_id, &PAGE_INCIDENT_SETTINGS).await?;
    if !flag(&page, "showIncidentsOnStatusPage") {
        return Err(PlatformError::BadData(INCIDENTS_NOT_ENABLED.to_string()));
    }
    let project_id = id(&page, "projectId").unwrap_or_default();
    let mode = incident_list_mode(&page);
    let category_mappings = crate::incident_categories::mappings(state, page_id).await?;
    let category_filter = match category.filter(|value| !value.is_empty()) {
        None => None,
        Some("uncategorized") => Some(Filter::IncidentCategory {
            status_page_id: page_id,
            category_id: None,
        }),
        Some(raw) => {
            let category_id = item_id("category", raw)?;
            if !category_mappings
                .iter()
                .any(|row| id(row, "_id") == Some(category_id))
            {
                return Err(PlatformError::BadData(
                    "Choose an incident category from this status page.".to_string(),
                ));
            }
            Some(Filter::IncidentCategory {
                status_page_id: page_id,
                category_id: Some(category_id),
            })
        }
    };
    let only_show_scoped = flag(&page, "onlyShowScopedIncidents");
    let show_labels = flag(&page, "showIncidentLabelsOnStatusPage");
    let incident_selection = if show_labels {
        &SHOWN_INCIDENT_WITH_LABELS
    } else {
        &SHOWN_INCIDENT
    };

    let resources = without_archived_monitors(
        state
            .store
            .read_content(&ContentRead::of(
                &LISTED_RESOURCE,
                vec![Filter::Is("statusPageId", page_id)],
                NEWEST_FIRST,
            ))
            .await?,
    );
    let groups = group_members(state, &monitor_group_ids(&resources)).await?;
    let page_monitors = monitors_on_page(&resources, &groups);
    let now = state.config.now();
    let hist_days = history_in_days(page.get("showIncidentHistoryInDays"));

    let incident_states = state
        .store
        .read_content(&ContentRead::of(
            &INCIDENT_STATE_FULL,
            vec![Filter::Is("projectId", project_id)],
            ORDER_ASC,
        ))
        .await?;

    let target_incident_uuid = match incident_id {
        Some(raw) => Some(item_id("_id", raw)?),
        None => None,
    };

    let mut incidents: Vec<NodeRow>;
    {
        let mut base_filters = vec![
            Filter::Is("projectId", project_id),
            Filter::IsNotTrue("isPrivate"),
            Filter::Flag("isVisibleOnStatusPage", true),
            Filter::IncidentScope {
                status_page_id: page_id,
                only_show_scoped,
            },
            Filter::IncidentReach {
                status_page_id: page_id,
                monitor_ids: page_monitors.clone(),
            },
        ];
        if let Some(filter) = category_filter {
            base_filters.push(filter);
        }
        if let Some(inc_uuid) = target_incident_uuid {
            base_filters.push(Filter::Is("_id", inc_uuid));
            incidents = state
                .store
                .read_content(&ContentRead::of(
                    incident_selection,
                    base_filters,
                    DECLARED_DESC,
                ))
                .await?;
        } else {
            let mut window_filters = base_filters.clone();
            window_filters.push(Filter::Within(
                "createdAt",
                now - Duration::days(hist_days),
                now,
            ));
            incidents = state
                .store
                .read_content(&ContentRead::of(
                    incident_selection,
                    window_filters,
                    DECLARED_DESC,
                ))
                .await?;
            // Also fetch active (unresolved) incidents outside the history window.
            let unresolved = unresolved_incident_state_ids(&incident_states);
            if !unresolved.is_empty() {
                let mut active_filters = base_filters;
                active_filters.push(Filter::IsAnyOf("currentIncidentStateId", unresolved));
                let active = state
                    .store
                    .read_content(&ContentRead::of(
                        incident_selection,
                        active_filters,
                        DECLARED_DESC,
                    ))
                    .await?;
                dedup_rows_by_id(&mut incidents, active);
            }
        }
    }

    crate::incident_categories::map_labels(&mut incidents, &category_mappings);
    let shown_incident_ids: Vec<Uuid> = incidents.iter().filter_map(|row| id(row, "_id")).collect();

    let public_notes = if shown_incident_ids.is_empty() {
        Vec::new()
    } else {
        state
            .store
            .read_content(&ContentRead::of(
                &INCIDENT_PUBLIC_NOTE,
                vec![
                    Filter::IsAnyOf("incidentId", shown_incident_ids.clone()),
                    Filter::Is("projectId", project_id),
                    Filter::Flag("isPublished", true),
                ],
                POSTED_AT_ASC,
            ))
            .await?
    };

    let state_timelines = if shown_incident_ids.is_empty() {
        Vec::new()
    } else {
        state
            .store
            .read_content(&ContentRead::of(
                &INCIDENT_STATE_TIMELINE,
                vec![
                    Filter::IsAnyOf("incidentId", shown_incident_ids.clone()),
                    Filter::Is("projectId", project_id),
                ],
                STARTS_AT_DESC,
            ))
            .await?
    };

    let mut response = json!({
        "historyInDays": hist_days,
        "incidentCategories": crate::incident_categories::public_categories(state, &page_id.to_string()).await?,
        "incidentListMode": mode,
        "incidentPublicNotes": rows_json(&INCIDENT_PUBLIC_NOTE, &public_notes),
        "incidentStates": rows_json(&INCIDENT_STATE_FULL, &incident_states),
        "incidents": serialize_incidents(incident_selection, &incidents, &page_monitors),
        "statusPageResources": rows_json(&LISTED_RESOURCE, &resources),
        "incidentStateTimelines": rows_json(&INCIDENT_STATE_TIMELINE, &state_timelines),
        "monitorsInGroup": monitors_in_group_json(&groups),
    });

    if let Some(inc_uuid) = target_incident_uuid {
        let mut part_of_episodes: Vec<Value> = Vec::new();
        if !incidents.is_empty() && links_incidents_and_episodes(mode) {
            let memberships = state
                .store
                .read_content(&ContentRead::of(
                    &EPISODE_MEMBER_SELECT,
                    vec![
                        Filter::Is("incidentId", inc_uuid),
                        Filter::Is("projectId", project_id),
                    ],
                    NEWEST_FIRST,
                ))
                .await?;
            let ep_ids: Vec<Uuid> = memberships
                .iter()
                .filter_map(|m| id(m, "incidentEpisodeId"))
                .collect();
            if !ep_ids.is_empty() {
                let eps = state
                    .store
                    .read_content(&ContentRead::of(
                        &EPISODE_SUMMARY_TITLE,
                        vec![
                            Filter::IsAnyOf("_id", ep_ids),
                            Filter::Is("projectId", project_id),
                            Filter::Flag("isVisibleOnStatusPage", true),
                            Filter::IsNotTrue("isPrivate"),
                        ],
                        NEWEST_FIRST,
                    ))
                    .await?;
                for ep in eps {
                    part_of_episodes.push(json!({
                        "_id": text(&ep, "_id"),
                        "title": text(&ep, "title"),
                    }));
                }
            }
        }
        if let Some(obj) = response.as_object_mut() {
            obj.insert("partOfEpisodes".to_string(), Value::Array(part_of_episodes));
        }
    }

    Ok(response)
}

// ============================================================================
// Episodes (readShownEpisodes)
// ============================================================================

/// `readShownEpisodes`: full `StatusPageAPI` response for `/episodes/:idOrDomain`
/// and `/episodes/:idOrDomain/:episodeId`.
pub(crate) async fn shown_episodes(
    state: &PlatformDomainState,
    page_id: Uuid,
    episode_id: Option<&str>,
) -> Result<Value, PlatformError> {
    let page = page_row(state, page_id, &PAGE_EPISODE_SETTINGS).await?;
    if !flag(&page, "showEpisodesOnStatusPage") {
        return Err(PlatformError::BadData(EPISODES_NOT_ENABLED.to_string()));
    }
    let project_id = id(&page, "projectId").unwrap_or_default();
    let mode = incident_list_mode(&page);
    let only_show_scoped = flag(&page, "onlyShowScopedIncidents");
    let show_ep_labels = flag(&page, "showEpisodeLabelsOnStatusPage");
    let episode_selection = if show_ep_labels {
        &SHOWN_EPISODE_WITH_LABELS
    } else {
        &SHOWN_EPISODE
    };

    let resources = without_archived_monitors(
        state
            .store
            .read_content(&ContentRead::of(
                &LISTED_RESOURCE,
                vec![Filter::Is("statusPageId", page_id)],
                NEWEST_FIRST,
            ))
            .await?,
    );
    let groups = group_members(state, &monitor_group_ids(&resources)).await?;
    let page_monitors = monitors_on_page(&resources, &groups);
    let now = state.config.now();
    let hist_days = history_in_days(page.get("showEpisodeHistoryInDays"));

    let incident_states = state
        .store
        .read_content(&ContentRead::of(
            &INCIDENT_STATE_FULL,
            vec![Filter::Is("projectId", project_id)],
            ORDER_ASC,
        ))
        .await?;

    let target_episode_uuid = match episode_id {
        Some(raw) => Some(item_id("_id", raw)?),
        None => None,
    };

    let mut episodes: Vec<NodeRow> = Vec::new();
    if let Some(ep_uuid) = target_episode_uuid {
        // Verify this episode belongs to this status page through at least one
        // non-private in-scope incident on the page's monitors.
        let members = state
            .store
            .read_content(&ContentRead::of(
                &EPISODE_MEMBER_SELECT,
                vec![
                    Filter::Is("incidentEpisodeId", ep_uuid),
                    Filter::Is("projectId", project_id),
                ],
                NEWEST_FIRST,
            ))
            .await?;
        let member_inc_ids: Vec<Uuid> =
            members.iter().filter_map(|m| id(m, "incidentId")).collect();
        let has_matching_incident = if !page_monitors.is_empty() && !member_inc_ids.is_empty() {
            let mut read = ContentRead::of(
                &ID_ONLY_INCIDENT,
                vec![
                    Filter::IsAnyOf("_id", member_inc_ids),
                    Filter::Is("projectId", project_id),
                    Filter::IsNotTrue("isPrivate"),
                    Filter::IncidentScope {
                        status_page_id: page_id,
                        only_show_scoped,
                    },
                    Filter::Pairs {
                        join_table: "IncidentMonitor",
                        owner: "incidentId",
                        other: "monitorId",
                        ids: page_monitors.clone(),
                    },
                ],
                NEWEST_FIRST,
            );
            read.limit = Some(1);
            !state.store.read_content(&read).await?.is_empty()
        } else {
            false
        };
        if !has_matching_incident {
            return Err(PlatformError::NotFound("Episode not found".to_string()));
        }
        episodes = state
            .store
            .read_content(&ContentRead::of(
                episode_selection,
                vec![
                    Filter::Is("_id", ep_uuid),
                    Filter::Is("projectId", project_id),
                    Filter::Flag("isVisibleOnStatusPage", true),
                    Filter::IsNotTrue("isPrivate"),
                ],
                DECLARED_DESC,
            ))
            .await?;
    } else if !page_monitors.is_empty() {
        let in_window_incidents = state
            .store
            .read_content(&ContentRead::of(
                &ID_ONLY_INCIDENT,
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
                        ids: page_monitors.clone(),
                    },
                    Filter::Within("createdAt", now - Duration::days(hist_days), now),
                ],
                NEWEST_FIRST,
            ))
            .await?;
        let inc_ids: Vec<Uuid> = in_window_incidents
            .iter()
            .filter_map(|row| id(row, "_id"))
            .collect();
        if !inc_ids.is_empty() {
            let members = state
                .store
                .read_content(&ContentRead::of(
                    &EPISODE_MEMBER_SELECT,
                    vec![
                        Filter::IsAnyOf("incidentId", inc_ids),
                        Filter::Is("projectId", project_id),
                    ],
                    NEWEST_FIRST,
                ))
                .await?;
            let mut ep_ids: Vec<Uuid> = Vec::new();
            let mut seen = HashSet::new();
            for m in &members {
                if let Some(eid) = id(m, "incidentEpisodeId") {
                    if seen.insert(eid) {
                        ep_ids.push(eid);
                    }
                }
            }
            if !ep_ids.is_empty() {
                episodes = state
                    .store
                    .read_content(&ContentRead::of(
                        episode_selection,
                        vec![
                            Filter::IsAnyOf("_id", ep_ids.clone()),
                            Filter::Is("projectId", project_id),
                            Filter::Flag("isVisibleOnStatusPage", true),
                            Filter::IsNotTrue("isPrivate"),
                        ],
                        DECLARED_DESC,
                    ))
                    .await?;
                let unresolved = unresolved_incident_state_ids(&incident_states);
                if !unresolved.is_empty() {
                    let active = state
                        .store
                        .read_content(&ContentRead::of(
                            episode_selection,
                            vec![
                                Filter::IsAnyOf("_id", ep_ids),
                                Filter::Is("projectId", project_id),
                                Filter::Flag("isVisibleOnStatusPage", true),
                                Filter::IsNotTrue("isPrivate"),
                                Filter::IsAnyOf("currentIncidentStateId", unresolved),
                            ],
                            DECLARED_DESC,
                        ))
                        .await?;
                    dedup_rows_by_id(&mut episodes, active);
                }
            }
        }
    }

    let ep_uuids: Vec<Uuid> = episodes.iter().filter_map(|e| id(e, "_id")).collect();
    let incidents_by_ep = shown_incidents_by_episode(
        state,
        page_id,
        project_id,
        only_show_scoped,
        &SHOWN_INCIDENT,
        &ep_uuids,
        &page_monitors,
    )
    .await?;

    // List omits episodes none of whose incidents the page shows; item link keeps it.
    if target_episode_uuid.is_none() {
        episodes.retain(|ep| {
            id(ep, "_id")
                .and_then(|eid| incidents_by_ep.get(&eid))
                .is_some_and(|list| !list.is_empty())
        });
    }

    let final_ep_ids: Vec<Uuid> = episodes.iter().filter_map(|e| id(e, "_id")).collect();
    let ep_notes = if final_ep_ids.is_empty() {
        Vec::new()
    } else {
        state
            .store
            .read_content(&ContentRead::of(
                &EPISODE_PUBLIC_NOTE,
                vec![
                    Filter::IsAnyOf("incidentEpisodeId", final_ep_ids.clone()),
                    Filter::Is("projectId", project_id),
                    Filter::Flag("isPublished", true),
                ],
                POSTED_AT_DESC,
            ))
            .await?
    };

    let ep_timelines = if final_ep_ids.is_empty() {
        Vec::new()
    } else {
        state
            .store
            .read_content(&ContentRead::of(
                &EPISODE_STATE_TIMELINE,
                vec![
                    Filter::IsAnyOf("incidentEpisodeId", final_ep_ids),
                    Filter::Is("projectId", project_id),
                ],
                STARTS_AT_DESC,
            ))
            .await?
    };

    let episodes_json = serialize_episodes(
        episode_selection,
        &SHOWN_INCIDENT,
        &episodes,
        &incidents_by_ep,
        mode,
        shows_related_incidents_on_episodes(&page),
        &page_monitors,
    );

    Ok(json!({
        "historyInDays": hist_days,
        "incidentListMode": mode,
        "episodePublicNotes": rows_json(&EPISODE_PUBLIC_NOTE, &ep_notes),
        "incidentStates": rows_json(&INCIDENT_STATE_FULL, &incident_states),
        "episodes": episodes_json,
        "statusPageResources": rows_json(&LISTED_RESOURCE, &resources),
        "episodeStateTimelines": rows_json(&EPISODE_STATE_TIMELINE, &ep_timelines),
        "monitorsInGroup": monitors_in_group_json(&groups),
    }))
}

// ============================================================================
// Scheduled Maintenance Events (readShownScheduledMaintenanceEvents)
// ============================================================================

/// `readShownScheduledMaintenanceEvents`: full `StatusPageAPI` response for
/// `/scheduled-maintenance-events/:idOrDomain` and `/:scheduledMaintenanceId`.
pub(crate) async fn shown_scheduled_maintenance_events(
    state: &PlatformDomainState,
    page_id: Uuid,
    maintenance_id: Option<&str>,
) -> Result<Value, PlatformError> {
    let page = page_row(state, page_id, &PAGE_MAINTENANCE_SETTINGS).await?;
    if !flag(&page, "showScheduledMaintenanceEventsOnStatusPage") {
        return Err(PlatformError::BadData(MAINTENANCE_NOT_ENABLED.to_string()));
    }
    let project_id = id(&page, "projectId").unwrap_or_default();
    let show_labels = flag(&page, "showScheduledEventLabelsOnStatusPage");
    let maint_selection = if show_labels {
        &SHOWN_MAINTENANCE_WITH_LABELS
    } else {
        &SHOWN_MAINTENANCE
    };
    let now = state.config.now();
    let hist_days = history_in_days(page.get("showScheduledEventHistoryInDays"));

    let resources = without_archived_monitors(
        state
            .store
            .read_content(&ContentRead::of(
                &LISTED_RESOURCE,
                vec![Filter::Is("statusPageId", page_id)],
                NEWEST_FIRST,
            ))
            .await?,
    );
    let groups = group_members(state, &monitor_group_ids(&resources)).await?;

    let states = state
        .store
        .read_content(&ContentRead::of(
            &MAINTENANCE_STATE_SELECT,
            vec![Filter::Is("projectId", project_id)],
            ORDER_ASC,
        ))
        .await?;
    let state_groups = classify_maintenance_states(&states);

    let base_filters = vec![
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

    let mut events = match maintenance_id {
        Some(raw) => {
            let mut f = base_filters;
            f.push(Filter::Is("_id", item_id("_id", raw)?));
            state
                .store
                .read_content(&ContentRead::of(maint_selection, f, STARTS_AT_DESC))
                .await?
        }
        None => {
            let mut f = base_filters.clone();
            f.push(Filter::Within(
                "startsAt",
                now - Duration::days(hist_days),
                now,
            ));
            let mut listed = state
                .store
                .read_content(&ContentRead::of(maint_selection, f, STARTS_AT_DESC))
                .await?;
            // Include every waiting-to-start (upcoming) and in-progress event.
            if !state_groups.waiting_ids.is_empty() {
                let mut wf = base_filters.clone();
                wf.push(Filter::IsAnyOf(
                    "currentScheduledMaintenanceStateId",
                    state_groups.waiting_ids.clone(),
                ));
                let upcoming = state
                    .store
                    .read_content(&ContentRead::of(maint_selection, wf, STARTS_AT_ASC))
                    .await?;
                dedup_rows_by_id(&mut listed, upcoming);
            }
            if !state_groups.in_progress_ids.is_empty() {
                let mut pf = base_filters;
                pf.push(Filter::IsAnyOf(
                    "currentScheduledMaintenanceStateId",
                    state_groups.in_progress_ids.clone(),
                ));
                let ongoing = state
                    .store
                    .read_content(&ContentRead::of(maint_selection, pf, STARTS_AT_ASC))
                    .await?;
                dedup_rows_by_id(&mut listed, ongoing);
            }
            listed
        }
    };

    let event_ids: Vec<Uuid> = events.iter().filter_map(|e| id(e, "_id")).collect();
    let public_notes = if event_ids.is_empty() {
        Vec::new()
    } else {
        state
            .store
            .read_content(&ContentRead::of(
                &MAINTENANCE_PUBLIC_NOTE,
                vec![
                    Filter::IsAnyOf("scheduledMaintenanceId", event_ids.clone()),
                    Filter::Is("projectId", project_id),
                    Filter::Flag("isPublished", true),
                ],
                POSTED_AT_ASC,
            ))
            .await?
    };

    let state_timelines = if event_ids.is_empty() {
        Vec::new()
    } else {
        state
            .store
            .read_content(&ContentRead::of(
                &MAINTENANCE_STATE_TIMELINE,
                vec![
                    Filter::IsAnyOf("scheduledMaintenanceId", event_ids),
                    Filter::Is("projectId", project_id),
                ],
                STARTS_AT_DESC,
            ))
            .await?
    };

    // Keep events list untouched; serialize using Node's exact keys.
    let _ = &mut events;
    Ok(json!({
        "historyInDays": hist_days,
        "scheduledMaintenanceEventsPublicNotes": rows_json(&MAINTENANCE_PUBLIC_NOTE, &public_notes),
        "scheduledMaintenanceStates": rows_json(&MAINTENANCE_STATE_SELECT, &states),
        "scheduledMaintenanceEvents": rows_json(maint_selection, &events),
        "statusPageResources": rows_json(&LISTED_RESOURCE, &resources),
        "scheduledMaintenanceStateTimelines": rows_json(&MAINTENANCE_STATE_TIMELINE, &state_timelines),
        "monitorsInGroup": monitors_in_group_json(&groups),
    }))
}
