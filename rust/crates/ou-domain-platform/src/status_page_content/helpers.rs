use super::*;
use crate::node_rows::{
    flag, id, number, object_id, related, row_json, text, ContentRead, Filter, NodeRow, Selection,
    NEWEST_FIRST,
};
use crate::state::PlatformDomainState;
use crate::status_pages_forms::{
    is_status_page_record_open_to_everyone, resolve_readable_status_page,
};
use crate::{PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use ou_markdown::description_for_visitors;
use ou_wire::AsSent;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use uuid::Uuid;

// ============================================================================
// Common Helpers
// ============================================================================

/// The page a list is read for, once its reader may read it.
pub(crate) struct ReadablePage {
    pub id: Uuid,
    pub project_id: String,
    /// Whether anybody may read it (`StatusPageAccessRulesUtil.isOpenToEveryone`).
    pub is_open_to_everyone: bool,
}

/// `resolveStatusPageIdOrThrow`, then `checkHasReadAccess`.
pub(crate) async fn readable_page(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    id_or_domain: &str,
) -> Result<ReadablePage, PlatformError> {
    let record = resolve_readable_status_page(state, headers, id_or_domain).await?;
    // Every page Node keeps has a UUID; one kept in memory need not, and its
    // contents are read from nowhere.
    let id = Uuid::parse_str(&record.id).unwrap_or_default();
    Ok(ReadablePage {
        is_open_to_everyone: is_status_page_record_open_to_everyone(&record),
        id,
        project_id: record.project_id,
    })
}

/// JSON as it is sent, with the ETag a reader is answered 304 by, worked out once it is needed.
pub(crate) struct EncodedJson {
    body: Bytes,
    etag: OnceLock<String>,
}

impl EncodedJson {
    pub(super) fn of(value: &Value) -> Self {
        Self::written(AsSent(value).to_json())
    }

    pub(super) fn written(json: String) -> Self {
        Self {
            body: Bytes::from(json),
            etag: OnceLock::new(),
        }
    }

    pub(super) fn len(&self) -> usize {
        self.body.len()
    }

    fn etag(&self) -> &str {
        self.etag.get_or_init(|| {
            let digest = hex::encode(Sha256::digest(&self.body));
            format!("\"{}\"", &digest[..32])
        })
    }
}

/// [`status_page_answer`] of `body`, written out for this one reader.
pub(crate) fn status_page_json(
    method: &Method,
    request_headers: &HeaderMap,
    is_open_to_everyone: bool,
    body: &Value,
) -> Response {
    status_page_answer(
        method,
        request_headers,
        is_open_to_everyone,
        &EncodedJson::of(body),
    )
}

/// `sendPreEncodedStatusPageJson`: `json`, kept by a cache in front of
/// OneUptime when it is a GET's of a page open to everyone, with an ETag of
/// it; otherwise not kept.
pub(super) fn status_page_answer(
    method: &Method,
    request_headers: &HeaderMap,
    is_open_to_everyone: bool,
    json: &EncodedJson,
) -> Response {
    let mut headers = HeaderMap::new();
    if *method == Method::GET && is_open_to_everyone {
        let etag = json.etag();
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(PUBLIC_STATUS_PAGE_CACHE_CONTROL),
        );
        if let Ok(value) = HeaderValue::from_str(etag) {
            headers.insert(header::ETAG, value);
        }
        if is_etag_matched(request_headers, etag) {
            return (StatusCode::NOT_MODIFIED, headers).into_response();
        }
    } else {
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store, no-cache, must-revalidate"),
        );
        headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
        headers.insert(header::EXPIRES, HeaderValue::from_static("0"));
    }
    headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    (StatusCode::OK, headers, json.body.clone()).into_response()
}

/// `Response.isETagMatched`: whether the reader's `If-None-Match` names
/// `etag`, a weak tag naming it too, or is `*`.
pub(crate) fn is_etag_matched(headers: &HeaderMap, etag: &str) -> bool {
    let value = headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect::<Vec<_>>()
        .join(",");
    let value = value.trim();
    if value.is_empty() {
        return false;
    }
    if value == "*" {
        return true;
    }
    let opaque = |tag: &str| -> String {
        let trimmed = tag.trim();
        trimmed
            .strip_prefix("W/")
            .map_or(trimmed, str::trim)
            .to_string()
    };
    let wanted = opaque(etag);
    value.split(',').any(|tag| opaque(tag) == wanted)
}

/// An item's ID as Node's `UUIDColumnFilter` takes one in a query: text
/// PostgreSQL reads as a UUID - 32 hex digits in any case, a hyphen after
/// any group of four but the last, braces around it or not - or a 400 in
/// its words.
pub(crate) fn item_id(column: &str, value: &str) -> Result<Uuid, PlatformError> {
    let unbraced = value
        .strip_prefix('{')
        .and_then(|inner| inner.strip_suffix('}'))
        .unwrap_or(value);
    let mut digits = String::with_capacity(32);
    let mut after_hyphen = false;
    let mut readable = value.len() <= 32 + 7 + 2;
    for character in unbraced.chars() {
        if character == '-' && !after_hyphen && digits.len().is_multiple_of(4) && !digits.is_empty()
        {
            after_hyphen = true;
        } else if character.is_ascii_hexdigit() {
            digits.push(character);
            after_hyphen = false;
        } else {
            readable = false;
        }
    }
    let readable = readable && digits.len() == 32 && !after_hyphen;
    readable
        .then(|| Uuid::parse_str(&digits).ok())
        .flatten()
        .ok_or_else(|| {
            PlatformError::BadData(format!(
                "Invalid ID for \"{column}\" in the query: {}. An ID is a UUID, such as \"{EXAMPLE_UUID}\".",
                described(value)
            ))
        })
}

/// `JSON.stringify` of the first 80 UTF-16 units of `value`, `…` after
/// what was cut.
pub(super) fn described(value: &str) -> String {
    let mut units = 0usize;
    let mut kept = String::new();
    let mut cut = false;
    for character in value.chars() {
        units += character.len_utf16();
        if units > 80 {
            cut = true;
            break;
        }
        kept.push(character);
    }
    if cut {
        kept.push('…');
    }
    Value::String(kept).to_string()
}

/// A page's row, with what `selection` names of it (`StatusPageService.findOneBy`).
pub(super) async fn page_row(
    state: &PlatformDomainState,
    page_id: Uuid,
    selection: &'static Selection,
) -> Result<NodeRow, PlatformError> {
    let mut read = ContentRead::of(selection, vec![Filter::Is("_id", page_id)], NEWEST_FIRST);
    read.limit = Some(1);
    state
        .store
        .read_content(&read)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| PlatformError::BadData("Status Page not found".to_string()))
}

/// The longest history a status page reads, in days: a hundred years, so a number typed for "all of
/// it" stays a date.
pub(crate) const MAX_HISTORY_IN_DAYS: i32 = 36_500;

/// `getStatusPageHistoryInDays`.
pub(super) fn history_in_days(configured: Option<&Value>) -> i64 {
    match configured.and_then(Value::as_f64) {
        Some(days) if days.is_finite() && days >= 1.0 => {
            (days.floor() as i64).min(i64::from(MAX_HISTORY_IN_DAYS))
        }
        _ => DEFAULT_HISTORY_IN_DAYS,
    }
}

/// `StatusPageIncidentGrouping.getMode`.
pub(super) fn incident_list_mode(page: &NodeRow) -> &'static str {
    let show_inc = flag(page, "showIncidentsOnStatusPage");
    let show_ep = flag(page, "showEpisodesOnStatusPage");
    let grouped = flag(page, "groupIncidentsByEpisode");
    match (show_inc, show_ep, grouped) {
        (true, true, true) => "GroupedByEpisode",
        (true, true, false) => "Separate",
        (true, false, _) => "IncidentsOnly",
        (false, true, _) => "EpisodesOnly",
        (false, false, _) => "None",
    }
}

pub(super) fn links_incidents_and_episodes(mode: &str) -> bool {
    matches!(mode, "Separate" | "GroupedByEpisode")
}

pub(super) fn shows_related_incidents_on_episodes(page: &NodeRow) -> bool {
    let mode = incident_list_mode(page);
    links_incidents_and_episodes(mode)
        && page
            .get("showRelatedIncidentsOnEpisodes")
            .and_then(Value::as_bool)
            != Some(false)
}

/// A page's resources whose monitor is not archived
/// (`FrozenMonitorResources.withoutArchivedMonitors`).
pub(super) fn without_archived_monitors(rows: Vec<NodeRow>) -> Vec<NodeRow> {
    rows.into_iter()
        .filter(|row| !related(row, "monitor").is_some_and(|monitor| flag(monitor, "isArchived")))
        .collect()
}

/// The resources a page shows, in its own order (`StatusPageService.getStatusPageResources`).
pub(super) async fn resources_of_page(
    state: &PlatformDomainState,
    page_id: Uuid,
) -> Result<Vec<NodeRow>, PlatformError> {
    let of_the_page = vec![Filter::Is("statusPageId", page_id)];
    let read = ContentRead::of_list(&AFFECTED_RESOURCE, of_the_page);
    Ok(without_archived_monitors(
        state.store.read_content(&read).await?,
    ))
}

/// `MonitorGroupService.getMonitorGroupResourcesByGroupIds`: each group's
/// members whose monitor is not archived, newest first, by group.
pub(super) async fn group_members(
    state: &PlatformDomainState,
    group_ids: &[Uuid],
) -> Result<Vec<(Uuid, Vec<NodeRow>)>, PlatformError> {
    let mut groups: Vec<(Uuid, Vec<NodeRow>)> = Vec::new();
    for group_id in group_ids {
        if !groups.iter().any(|(known, _)| known == group_id) {
            groups.push((*group_id, Vec::new()));
        }
    }
    if groups.is_empty() {
        return Ok(groups);
    }
    let mut read = ContentRead::of(
        &GROUP_MEMBER,
        vec![Filter::IsAnyOf(
            "monitorGroupId",
            groups.iter().map(|(group_id, _)| *group_id).collect(),
        )],
        NEWEST_FIRST,
    );
    read.limit = None;
    for member in without_archived_monitors(state.store.read_content(&read).await?) {
        let group_id = id(&member, "monitorGroupId");
        if let Some((_, members)) = groups
            .iter_mut()
            .find(|(known, _)| Some(*known) == group_id)
        {
            members.push(member);
        }
    }
    Ok(groups)
}

/// The IDs of the monitor groups `resources` show, in their order.
pub(super) fn monitor_group_ids(resources: &[NodeRow]) -> Vec<Uuid> {
    resources
        .iter()
        .filter_map(|resource| id(resource, "monitorGroupId"))
        .collect()
}

/// Collects every distinct monitor ID listed directly or via a monitor group.
pub(super) fn monitors_on_page(
    resources: &[NodeRow],
    groups: &[(Uuid, Vec<NodeRow>)],
) -> Vec<Uuid> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for resource in resources {
        if let Some(mid) = id(resource, "monitorId") {
            if seen.insert(mid) {
                out.push(mid);
            }
        }
    }
    for (_, members) in groups {
        for member in members {
            if let Some(mid) = id(member, "monitorId") {
                if seen.insert(mid) {
                    out.push(mid);
                }
            }
        }
    }
    out
}

/// `monitorsInGroup`, as Node writes it: each group's monitors by the
/// group's ID.
pub(super) fn monitors_in_group_json(groups: &[(Uuid, Vec<NodeRow>)]) -> Value {
    let mut written = Map::new();
    for (group_id, members) in groups {
        written.insert(
            group_id.to_string(),
            Value::Array(
                members
                    .iter()
                    .map(|member| text(member, "monitorId"))
                    .filter(|monitor_id| !monitor_id.is_empty())
                    .map(object_id)
                    .collect(),
            ),
        );
    }
    Value::Object(written)
}

/// `serializeIncidentsForStatusPage`: enforces `showPostmortemOnStatusPage`,
/// strips any scope columns, and filters `monitors` to `monitors_on_page`.
pub(super) fn serialize_incidents(
    selection: &Selection,
    incidents: &[NodeRow],
    monitors_on_page: &[Uuid],
) -> Value {
    let page_monitor_set: HashSet<String> = monitors_on_page
        .iter()
        .map(|m| m.to_string().to_ascii_lowercase())
        .collect();
    let serialized: Vec<Value> = incidents
        .iter()
        .map(|row| {
            let mut val = row_json(selection, row);
            if let Some(obj) = val.as_object_mut() {
                if !flag(row, "showPostmortemOnStatusPage") {
                    obj.remove("postmortemNote");
                    obj.remove("postmortemPostedAt");
                    obj.remove("postmortemAttachments");
                }
                obj.remove("statusPages");
                obj.remove("isScopedToStatusPages");
                obj.remove("statusPagesNotifiedOnCreation");
                if let Some(desc) = obj.get("description").and_then(Value::as_str) {
                    let stripped = description_for_visitors(Some(desc));
                    obj.insert("description".to_string(), Value::String(stripped));
                }
                if let Some(Value::Array(monitors)) = obj.get("monitors") {
                    let kept: Vec<Value> = monitors
                        .iter()
                        .filter_map(|m| m.get("_id").and_then(Value::as_str))
                        .map(|s| s.to_ascii_lowercase())
                        .filter(|s| page_monitor_set.contains(s))
                        .map(|s| json!({ "_id": s }))
                        .collect();
                    obj.insert("monitors".to_string(), Value::Array(kept));
                }
            }
            val
        })
        .collect();
    Value::Array(serialized)
}

/// Serializes scheduled maintenance events for a status page, filtering each event's `monitors`
/// list to monitors present on this page so other monitors of the project are never disclosed.
/// When `drop_without_monitors` is true (for `timelineScheduledMaintenanceEvents`), events left
/// with no monitor on the page are omitted.
pub(super) fn serialize_maintenances(
    selection: &Selection,
    events: &[NodeRow],
    monitors_on_page: &[Uuid],
    drop_without_monitors: bool,
) -> Value {
    let page_monitor_set: HashSet<String> = monitors_on_page
        .iter()
        .map(|m| m.to_string().to_ascii_lowercase())
        .collect();
    let mut serialized = Vec::with_capacity(events.len());
    for row in events {
        let mut val = row_json(selection, row);
        let mut kept_monitors_count = 0usize;
        if let Some(obj) = val.as_object_mut() {
            if let Some(Value::Array(monitors)) = obj.get("monitors") {
                let kept: Vec<Value> = monitors
                    .iter()
                    .filter_map(|m| m.get("_id").and_then(Value::as_str))
                    .map(|s| s.to_ascii_lowercase())
                    .filter(|s| page_monitor_set.contains(s))
                    .map(|s| json!({ "_id": s }))
                    .collect();
                kept_monitors_count = kept.len();
                obj.insert("monitors".to_string(), Value::Array(kept));
            }
        }
        if drop_without_monitors && kept_monitors_count == 0 {
            continue;
        }
        serialized.push(val);
    }
    Value::Array(serialized)
}

/// `serializeEpisodesForStatusPage`: attaches `monitors` (only the page's own
/// monitors that shown member incidents affect) and `incidents` / `incidentIds`
/// according to `incidentListMode` and `showRelatedIncidentsOnEpisodes`.
pub(super) fn serialize_episodes(
    episode_selection: &Selection,
    incident_selection: &Selection,
    episodes: &[NodeRow],
    incidents_by_episode: &HashMap<Uuid, Vec<NodeRow>>,
    incident_list_mode: &str,
    show_related_incidents: bool,
    monitors_on_page: &[Uuid],
) -> Value {
    let page_monitor_set: HashSet<String> = monitors_on_page
        .iter()
        .map(|m| m.to_string().to_ascii_lowercase())
        .collect();
    let include_full_incidents =
        links_incidents_and_episodes(incident_list_mode) && show_related_incidents;
    let include_ids_only = incident_list_mode == "GroupedByEpisode" && !show_related_incidents;

    let mut out = Vec::with_capacity(episodes.len());
    for episode in episodes {
        let ep_id = id(episode, "_id").unwrap_or_default();
        let member_incidents = incidents_by_episode
            .get(&ep_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut monitor_ids = Vec::new();
        let mut seen_monitors = HashSet::new();
        for inc in member_incidents {
            if let Some(Value::Array(monitors)) = inc.get("monitors") {
                for m in monitors {
                    if let Some(mid) = m.get("_id").and_then(Value::as_str) {
                        let lower = mid.to_ascii_lowercase();
                        if page_monitor_set.contains(&lower) && seen_monitors.insert(lower.clone())
                        {
                            monitor_ids.push(json!({ "_id": lower }));
                        }
                    }
                }
            }
        }
        let mut val = row_json(episode_selection, episode);
        if let Some(obj) = val.as_object_mut() {
            if let Some(desc) = obj.get("description").and_then(Value::as_str) {
                let stripped = description_for_visitors(Some(desc));
                obj.insert("description".to_string(), Value::String(stripped));
            }
            obj.insert("monitors".to_string(), Value::Array(monitor_ids));
            if include_full_incidents {
                obj.insert(
                    "incidents".to_string(),
                    serialize_incidents(incident_selection, member_incidents, monitors_on_page),
                );
            } else if include_ids_only {
                let ids: Vec<Value> = member_incidents
                    .iter()
                    .map(|inc| text(inc, "_id"))
                    .filter(|s| !s.is_empty())
                    .map(|s| json!(s))
                    .collect();
                obj.insert("incidentIds".to_string(), Value::Array(ids));
            }
        }
        out.push(val);
    }
    Value::Array(out)
}

/// Unresolved incident state IDs for a project (`IncidentStateService.getUnresolvedIncidentStates`).
pub(super) fn unresolved_incident_state_ids(states: &[NodeRow]) -> Vec<Uuid> {
    let resolved_order = states
        .iter()
        .filter(|s| flag(s, "isResolvedState"))
        .filter_map(|s| number(s, "order"))
        .fold(None::<f64>, |acc, ord| {
            Some(acc.map_or(ord, |cur| cur.min(ord)))
        });
    states
        .iter()
        .filter(|s| {
            if flag(s, "isResolvedState") {
                return false;
            }
            match (resolved_order, number(s, "order")) {
                (Some(res_ord), Some(ord)) => ord < res_ord,
                _ => true,
            }
        })
        .filter_map(|s| id(s, "_id"))
        .collect()
}

/// Classifies `ScheduledMaintenanceState` rows into waiting-to-start, in-progress,
/// and started state IDs (`ScheduledMaintenanceStartUtil`).
pub(super) struct MaintenanceStateGroups {
    pub(super) waiting_ids: Vec<Uuid>,
    pub(super) in_progress_ids: Vec<Uuid>,
    pub(super) started_ids: Vec<Uuid>,
}

pub(super) fn classify_maintenance_state_flags(
    is_sched: bool,
    is_ongoing: bool,
    is_ended: bool,
    ord: Option<f64>,
    scheduled_order: Option<f64>,
    ongoing_order: Option<f64>,
    ended_order: Option<f64>,
) -> (bool, bool, bool) {
    // A4-T3-05 (`ScheduledMaintenanceStart.ts:39-44,375-408`): custom states before `Scheduled`
    // (draft / approval) are NOT waiting-to-start; only `Scheduled` itself and custom states
    // placed strictly after `Scheduled` and before `Ongoing` wait for the clock.
    let is_waiting = is_sched
        || (!is_ongoing
            && !is_ended
            && match (ord, scheduled_order, ongoing_order) {
                (Some(o), Some(sc), Some(og)) => o > sc && o < og,
                (Some(o), Some(sc), None) => o > sc,
                _ => false,
            });
    let is_in_prog = is_ongoing
        || (!is_sched
            && !is_ended
            && match (ord, ongoing_order, ended_order) {
                (Some(o), Some(og), Some(en)) => o >= og && o < en,
                (Some(o), Some(og), None) => o >= og,
                _ => false,
            });
    let is_started = is_ongoing
        || is_ended
        || match (ord, ongoing_order) {
            (Some(o), Some(og)) => o >= og,
            _ => false,
        };
    (is_waiting, is_in_prog, is_started)
}

pub(super) fn classify_maintenance_states(states: &[NodeRow]) -> MaintenanceStateGroups {
    let scheduled_order = states
        .iter()
        .filter(|s| flag(s, "isScheduledState"))
        .filter_map(|s| number(s, "order"))
        .fold(None::<f64>, |acc, o| Some(acc.map_or(o, |c| c.min(o))));
    let ongoing_order = states
        .iter()
        .filter(|s| flag(s, "isOngoingState"))
        .filter_map(|s| number(s, "order"))
        .fold(None::<f64>, |acc, o| Some(acc.map_or(o, |c| c.min(o))));
    let ended_order = states
        .iter()
        .filter(|s| {
            flag(s, "isEndedState") || flag(s, "isResolvedState") || flag(s, "isCompletedState")
        })
        .filter_map(|s| number(s, "order"))
        .fold(None::<f64>, |acc, o| Some(acc.map_or(o, |c| c.min(o))));

    let mut waiting_ids = Vec::new();
    let mut in_progress_ids = Vec::new();
    let mut started_ids = Vec::new();

    for state in states {
        let Some(sid) = id(state, "_id") else {
            continue;
        };
        let is_sched = flag(state, "isScheduledState");
        let is_ongoing = flag(state, "isOngoingState");
        let is_ended = flag(state, "isEndedState")
            || flag(state, "isResolvedState")
            || flag(state, "isCompletedState");
        let ord = number(state, "order");

        let (is_waiting, is_in_prog, is_started) = classify_maintenance_state_flags(
            is_sched,
            is_ongoing,
            is_ended,
            ord,
            scheduled_order,
            ongoing_order,
            ended_order,
        );

        if is_waiting {
            waiting_ids.push(sid);
        }
        if is_in_prog {
            in_progress_ids.push(sid);
        }
        if is_started {
            started_ids.push(sid);
        }
    }

    MaintenanceStateGroups {
        waiting_ids,
        in_progress_ids,
        started_ids,
    }
}

pub(super) fn dedup_rows_by_id(primary: &mut Vec<NodeRow>, extra: Vec<NodeRow>) {
    let mut seen: HashSet<String> = primary
        .iter()
        .map(|row| text(row, "_id").to_ascii_lowercase())
        .collect();
    for row in extra {
        let key = text(&row, "_id").to_ascii_lowercase();
        if !key.is_empty() && seen.insert(key) {
            primary.push(row);
        }
    }
}

pub(super) fn is_monitor_not_monitored_yet(
    monitor: &NodeRow,
    starting_status_ids: &HashSet<Uuid>,
) -> bool {
    if flag(monitor, "isArchived") || flag(monitor, "disableActiveMonitoring") {
        return false;
    }
    if text(monitor, "monitorType").eq_ignore_ascii_case("Manual") {
        return false;
    }
    let has_first_measured = monitor
        .get("firstMeasuredAt")
        .is_some_and(|v| !v.is_null() && v.as_str().is_none_or(|s| !s.is_empty()));
    if has_first_measured {
        return false;
    }
    id(monitor, "currentMonitorStatusId").is_some_and(|sid| starting_status_ids.contains(&sid))
}

pub(super) fn is_monitor_nothing_live(
    monitor: &NodeRow,
    starting_status_ids: &HashSet<Uuid>,
) -> bool {
    flag(monitor, "disableActiveMonitoring")
        || is_monitor_not_monitored_yet(monitor, starting_status_ids)
}

/// The project's episodes that are not resolved yet and not kept from its status pages, the latest
/// first. A page shows each of them that holds an incident it shows
/// ([`shown_incidents_by_episode`]).
pub(super) async fn open_episodes(
    state: &PlatformDomainState,
    project_id: Uuid,
    episode_selection: &'static Selection,
    incident_states: &[NodeRow],
) -> Result<Vec<NodeRow>, PlatformError> {
    let episodes = state
        .store
        .read_content(&ContentRead::of(
            episode_selection,
            vec![
                Filter::Is("projectId", project_id),
                Filter::Flag("isVisibleOnStatusPage", true),
                Filter::IsNotTrue("isPrivate"),
                Filter::IsAnyOf(
                    "currentIncidentStateId",
                    unresolved_incident_state_ids(incident_states),
                ),
            ],
            DECLARED_DESC,
        ))
        .await?;
    Ok(episodes)
}

/// Fetches shown member incidents grouped by episode ID (`StatusPageEpisodeIncidents.getShownIncidentsByEpisode`).
pub(super) async fn shown_incidents_by_episode(
    state: &PlatformDomainState,
    page_id: Uuid,
    project_id: Uuid,
    only_show_scoped: bool,
    incident_selection: &'static Selection,
    episode_ids: &[Uuid],
    monitors_on_page: &[Uuid],
) -> Result<HashMap<Uuid, Vec<NodeRow>>, PlatformError> {
    let mut map: HashMap<Uuid, Vec<NodeRow>> = HashMap::new();
    if episode_ids.is_empty() || monitors_on_page.is_empty() {
        return Ok(map);
    }
    let members = state
        .store
        .read_content(&ContentRead::of(
            &EPISODE_MEMBER_SELECT,
            vec![
                Filter::IsAnyOf("incidentEpisodeId", episode_ids.to_vec()),
                Filter::Is("projectId", project_id),
            ],
            NEWEST_FIRST,
        ))
        .await?;
    let mut inc_ids: Vec<Uuid> = Vec::new();
    let mut seen_inc = HashSet::new();
    let mut ep_to_inc_ids: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for m in &members {
        if let (Some(ep_id), Some(inc_id)) = (id(m, "incidentEpisodeId"), id(m, "incidentId")) {
            ep_to_inc_ids.entry(ep_id).or_default().push(inc_id);
            if seen_inc.insert(inc_id) {
                inc_ids.push(inc_id);
            }
        }
    }
    if inc_ids.is_empty() {
        return Ok(map);
    }
    let shown_incidents = state
        .store
        .read_content(&ContentRead::of(
            incident_selection,
            vec![
                Filter::IsAnyOf("_id", inc_ids),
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
                    ids: monitors_on_page.to_vec(),
                },
            ],
            DECLARED_DESC,
        ))
        .await?;
    let by_id: HashMap<Uuid, NodeRow> = shown_incidents
        .into_iter()
        .filter_map(|row| id(&row, "_id").map(|rid| (rid, row)))
        .collect();
    for (ep_id, member_inc_ids) in ep_to_inc_ids {
        let mut list = Vec::new();
        let mut seen = HashSet::new();
        for inc_id in member_inc_ids {
            if seen.insert(inc_id) {
                if let Some(row) = by_id.get(&inc_id) {
                    list.push(row.clone());
                }
            }
        }
        map.insert(ep_id, list);
    }
    Ok(map)
}

/// The episodes the uptime history's day details name in place of `incidents`
/// (`getTimelineEpisodesFromIncidents`), and which of the incidents they stand for. Each
/// episode the page shows comes once, with its title, severity and state; and of each of its
/// incidents only when it was declared and which of the page's monitors it is on, never its ID
/// or its title.
pub(super) async fn timeline_episodes(
    state: &PlatformDomainState,
    project_id: Uuid,
    incidents: &[NodeRow],
    monitors_on_page: &[Uuid],
) -> Result<(Value, HashSet<Uuid>), PlatformError> {
    let incident_ids: Vec<Uuid> = incidents.iter().filter_map(|row| id(row, "_id")).collect();
    if incident_ids.is_empty() {
        return Ok((json!([]), HashSet::new()));
    }
    let members = state
        .store
        .read_content(&ContentRead::of(
            &EPISODE_MEMBER_SELECT,
            vec![
                Filter::IsAnyOf("incidentId", incident_ids),
                Filter::Is("projectId", project_id),
            ],
            NEWEST_FIRST,
        ))
        .await?;
    let mut incidents_of: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    for member in &members {
        if let (Some(episode), Some(incident)) =
            (id(member, "incidentEpisodeId"), id(member, "incidentId"))
        {
            incidents_of.entry(episode).or_default().insert(incident);
        }
    }
    if incidents_of.is_empty() {
        return Ok((json!([]), HashSet::new()));
    }
    let shown = state
        .store
        .read_content(&ContentRead::of(
            &TIMELINE_EPISODE,
            vec![
                Filter::IsAnyOf("_id", incidents_of.keys().copied().collect()),
                Filter::Is("projectId", project_id),
                Filter::Flag("isVisibleOnStatusPage", true),
                Filter::IsNotTrue("isPrivate"),
            ],
            DECLARED_DESC,
        ))
        .await?;
    let mut grouped = HashSet::new();
    let mut episodes = Vec::with_capacity(shown.len());
    for episode in &shown {
        let members = id(episode, "_id").and_then(|episode| incidents_of.remove(&episode));
        let members = members.unwrap_or_default();
        let of_episode: Vec<NodeRow> = incidents
            .iter()
            .filter(|row| id(row, "_id").is_some_and(|incident| members.contains(&incident)))
            .cloned()
            .collect();
        grouped.extend(of_episode.iter().filter_map(|row| id(row, "_id")));
        let when_and_where: Vec<Value> =
            serialize_incidents(&TIMELINE_INCIDENT, &of_episode, monitors_on_page)
                .as_array()
                .into_iter()
                .flatten()
                .map(|incident| {
                    json!({
                        "declaredAt": incident["declaredAt"],
                        "monitors": incident["monitors"],
                    })
                })
                .collect();
        let mut episode = row_json(&TIMELINE_EPISODE, episode);
        if let Some(fields) = episode.as_object_mut() {
            fields.insert("incidents".to_string(), Value::Array(when_and_where));
        }
        episodes.push(episode);
    }
    Ok((Value::Array(episodes), grouped))
}

// ============================================================================
// StatusPageGroupStatusAggregationUtil (Node parity for overallStatus)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GroupStatusAggregation {
    WorstStatus,
    PartialOutage,
    Threshold,
    BestStatus,
}

pub(super) fn parse_group_status_aggregation(raw: Option<&Value>) -> GroupStatusAggregation {
    let unwrapped = match raw {
        Some(Value::Object(obj)) => obj.get("value"),
        other => other,
    };
    match unwrapped.and_then(Value::as_str).map(str::trim) {
        Some("Partial Outage") => GroupStatusAggregation::PartialOutage,
        Some("Threshold") => GroupStatusAggregation::Threshold,
        Some("Best Status") => GroupStatusAggregation::BestStatus,
        _ => GroupStatusAggregation::WorstStatus,
    }
}

pub(super) fn resolve_offline_threshold_percent(raw: Option<&Value>) -> usize {
    let unwrapped = match raw {
        Some(Value::Object(obj)) => obj.get("value"),
        other => other,
    };
    let parsed = match unwrapped {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                trimmed.parse::<f64>().ok()
            }
        }
        _ => None,
    };
    match parsed.filter(|v| v.is_finite()) {
        Some(v) => (v.round() as i64).clamp(1, 100) as usize,
        None => 50,
    }
}

pub(super) fn status_priority(status: &NodeRow) -> f64 {
    number(status, "priority")
        .filter(|p| p.is_finite())
        .unwrap_or(0.0)
}

pub(super) fn compare_status_severity(
    a: &NodeRow,
    b: &NodeRow,
    index_by_id: &HashMap<Uuid, usize>,
) -> std::cmp::Ordering {
    let pa = status_priority(a);
    let pb = status_priority(b);
    match pa.total_cmp(&pb) {
        std::cmp::Ordering::Equal => {
            let ia = id(a, "_id").and_then(|u| index_by_id.get(&u).copied());
            let ib = id(b, "_id").and_then(|u| index_by_id.get(&u).copied());
            ia.cmp(&ib)
        }
        ord => ord,
    }
}

pub(super) fn min_offline_priority(monitor_statuses: &[NodeRow]) -> Option<f64> {
    let marked: Vec<f64> = monitor_statuses
        .iter()
        .filter(|s| flag(s, "isOfflineState") && !flag(s, "isOperationalState"))
        .map(status_priority)
        .collect();
    if let Some(min_p) = marked.into_iter().reduce(f64::min) {
        return Some(min_p);
    }

    let named: Vec<f64> = monitor_statuses
        .iter()
        .filter(|s| {
            !flag(s, "isOperationalState") && text(s, "name").trim().eq_ignore_ascii_case("offline")
        })
        .map(status_priority)
        .collect();
    if let Some(min_p) = named.into_iter().reduce(f64::min) {
        return Some(min_p);
    }

    monitor_statuses
        .iter()
        .filter(|s| !flag(s, "isOperationalState"))
        .map(status_priority)
        .reduce(f64::max)
}

pub(super) fn is_offline_status(status: &NodeRow, monitor_statuses: &[NodeRow]) -> bool {
    if flag(status, "isOperationalState") {
        return false;
    }
    if flag(status, "isOfflineState") {
        return true;
    }
    let Some(min_offline) = min_offline_priority(monitor_statuses) else {
        return false;
    };
    status_priority(status) >= min_offline
}

pub(super) fn resolve_partial_outage_status<'a>(
    monitor_statuses: &'a [NodeRow],
    index_by_id: &HashMap<Uuid, usize>,
) -> Option<&'a NodeRow> {
    let min_offline = min_offline_priority(monitor_statuses)?;
    let candidates: Vec<&'a NodeRow> = monitor_statuses
        .iter()
        .filter(|s| {
            !flag(s, "isArchived")
                && !flag(s, "isOperationalState")
                && !flag(s, "isOfflineState")
                && status_priority(s) < min_offline
        })
        .collect();

    if candidates.is_empty() {
        return None;
    }
    if candidates.len() == 1 {
        return Some(candidates[0]);
    }
    if let Some(found) = candidates.iter().copied().find(|s| {
        text(s, "name")
            .trim()
            .eq_ignore_ascii_case("partial outage")
    }) {
        return Some(found);
    }
    if let Some(found) = candidates
        .iter()
        .copied()
        .find(|s| text(s, "name").trim().eq_ignore_ascii_case("degraded"))
    {
        return Some(found);
    }
    let non_maintenance: Vec<&'a NodeRow> = candidates
        .iter()
        .copied()
        .filter(|s| !text(s, "name").to_ascii_lowercase().contains("maintenance"))
        .collect();
    let pool = if non_maintenance.is_empty() {
        &candidates
    } else {
        &non_maintenance
    };
    pool.iter()
        .copied()
        .max_by(|a, b| compare_status_severity(a, b, index_by_id))
}

pub(super) fn aggregate_monitor_statuses<'a>(
    statuses: &[&'a NodeRow],
    monitor_statuses: &'a [NodeRow],
    index_by_id: &HashMap<Uuid, usize>,
    method: GroupStatusAggregation,
    offline_threshold_percent: usize,
) -> Option<&'a NodeRow> {
    let first = *statuses.first()?;
    let mut worst = first;
    let mut best = first;
    for &candidate in &statuses[1..] {
        if compare_status_severity(candidate, worst, index_by_id).is_gt() {
            worst = candidate;
        }
        if compare_status_severity(candidate, best, index_by_id).is_lt() {
            best = candidate;
        }
    }

    match method {
        GroupStatusAggregation::WorstStatus => return Some(worst),
        GroupStatusAggregation::BestStatus => return Some(best),
        GroupStatusAggregation::PartialOutage | GroupStatusAggregation::Threshold => {}
    }

    let mut non_offline: Vec<&'a NodeRow> = Vec::new();
    let mut offline_count: usize = 0;
    for &status in statuses {
        if is_offline_status(status, monitor_statuses) {
            offline_count += 1;
        } else {
            non_offline.push(status);
        }
    }
    if offline_count == 0 {
        return Some(worst);
    }

    let threshold = match method {
        GroupStatusAggregation::PartialOutage => 100,
        GroupStatusAggregation::Threshold => offline_threshold_percent,
        _ => 100,
    };
    if offline_count.saturating_mul(100) >= threshold.saturating_mul(statuses.len()) {
        return Some(worst);
    }

    let Some(partial) = resolve_partial_outage_status(monitor_statuses, index_by_id) else {
        return Some(worst);
    };

    let mut downgraded = partial;
    for candidate in non_offline {
        if compare_status_severity(candidate, downgraded, index_by_id).is_gt() {
            downgraded = candidate;
        }
    }
    Some(downgraded)
}

/// Computes the aggregated `MonitorStatus` for every `StatusPageGroup` on a page
/// (`StatusPageGroupStatusAggregationUtil.computeGroupStatuses`, `A4-T3-03`). A monitor without
/// one of the project's statuses counts as `missing_status`, or not at all without it.
pub(super) fn compute_group_statuses_for_page<'a>(
    resource_groups: &'a [NodeRow],
    resources: &'a [NodeRow],
    monitor_statuses: &'a [NodeRow],
    status_by_id: &HashMap<Uuid, &'a NodeRow>,
    group_current_status_uuid: &HashMap<Uuid, Uuid>,
    not_monitored_set: &HashSet<&str>,
    missing_status: Option<&'a NodeRow>,
) -> HashMap<Uuid, Option<&'a NodeRow>> {
    let mut memo: HashMap<Uuid, Option<&'a NodeRow>> = HashMap::new();
    if monitor_statuses.is_empty() || resource_groups.is_empty() {
        return memo;
    }

    let index_by_id: HashMap<Uuid, usize> = monitor_statuses
        .iter()
        .enumerate()
        .filter_map(|(idx, s)| id(s, "_id").map(|sid| (sid, idx)))
        .collect();

    let group_by_id: HashMap<Uuid, &'a NodeRow> = resource_groups
        .iter()
        .filter_map(|g| id(g, "_id").map(|gid| (gid, g)))
        .collect();

    let mut children_by_parent: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    let mut all_group_ids: Vec<Uuid> = Vec::with_capacity(resource_groups.len());
    for g in resource_groups {
        let Some(gid) = id(g, "_id") else {
            continue;
        };
        all_group_ids.push(gid);
        if let Some(pid) = id(g, "parentStatusPageGroupId") {
            if pid != gid && group_by_id.contains_key(&pid) {
                children_by_parent.entry(pid).or_default().push(gid);
            }
        }
    }

    let resolve_res_status = |res: &NodeRow| -> Option<&'a NodeRow> {
        let status_of = |sid: Uuid| status_by_id.get(&sid).copied();
        match related(res, "monitor") {
            Some(monitor) => id(monitor, "currentMonitorStatusId")
                .and_then(status_of)
                .or(missing_status),
            None => id(res, "monitorGroupId")
                .and_then(|gid| group_current_status_uuid.get(&gid).copied())
                .and_then(status_of),
        }
    };

    let mut direct_by_group: HashMap<Uuid, Vec<&'a NodeRow>> = HashMap::new();
    for res in resources {
        if not_monitored_set.contains(text(res, "_id")) {
            continue;
        }
        let Some(status) = resolve_res_status(res) else {
            continue;
        };
        if let Some(gid) = id(res, "statusPageGroupId") {
            if group_by_id.contains_key(&gid) {
                direct_by_group.entry(gid).or_default().push(status);
            }
        }
    }

    struct GroupEvalCtx<'a, 'b> {
        group_by_id: &'b HashMap<Uuid, &'a NodeRow>,
        children_by_parent: &'b HashMap<Uuid, Vec<Uuid>>,
        direct_by_group: &'b HashMap<Uuid, Vec<&'a NodeRow>>,
        monitor_statuses: &'a [NodeRow],
        index_by_id: &'b HashMap<Uuid, usize>,
    }

    fn compute_group<'a>(
        gid: Uuid,
        ctx: &GroupEvalCtx<'a, '_>,
        memo: &mut HashMap<Uuid, Option<&'a NodeRow>>,
        visiting: &mut HashSet<Uuid>,
    ) -> Option<&'a NodeRow> {
        if let Some(cached) = memo.get(&gid) {
            return *cached;
        }
        let group = *ctx.group_by_id.get(&gid)?;
        if !visiting.insert(gid) {
            return None;
        }

        let mut member_statuses: Vec<&'a NodeRow> =
            ctx.direct_by_group.get(&gid).cloned().unwrap_or_default();
        if let Some(children) = ctx.children_by_parent.get(&gid) {
            for &child_id in children {
                if let Some(child_status) = compute_group(child_id, ctx, memo, visiting) {
                    member_statuses.push(child_status);
                }
            }
        }
        visiting.remove(&gid);

        let result = if member_statuses.is_empty() {
            None
        } else {
            let method = parse_group_status_aggregation(group.get("statusAggregation"));
            let threshold = resolve_offline_threshold_percent(group.get("offlineThresholdPercent"));
            aggregate_monitor_statuses(
                &member_statuses,
                ctx.monitor_statuses,
                ctx.index_by_id,
                method,
                threshold,
            )
        };
        memo.insert(gid, result);
        result
    }

    let eval_ctx = GroupEvalCtx {
        group_by_id: &group_by_id,
        children_by_parent: &children_by_parent,
        direct_by_group: &direct_by_group,
        monitor_statuses,
        index_by_id: &index_by_id,
    };
    let mut visiting: HashSet<Uuid> = HashSet::new();
    for gid in all_group_ids {
        let _ = compute_group(gid, &eval_ctx, &mut memo, &mut visiting);
    }
    memo
}

pub(super) fn compute_overall_status_for_page<'a>(
    resource_groups: &'a [NodeRow],
    resources: &'a [NodeRow],
    monitor_statuses: &'a [NodeRow],
    status_by_id: &HashMap<Uuid, &'a NodeRow>,
    group_current_status_uuid: &HashMap<Uuid, Uuid>,
    not_monitored_set: &HashSet<&str>,
) -> Option<&'a NodeRow> {
    // When every resource on the page is unmonitored, overall status is null (not Operational).
    if !resources.is_empty()
        && resources
            .iter()
            .all(|res| not_monitored_set.contains(text(res, "_id")))
    {
        return None;
    }
    if monitor_statuses.is_empty() {
        return None;
    }

    let index_by_id: HashMap<Uuid, usize> = monitor_statuses
        .iter()
        .enumerate()
        .filter_map(|(idx, s)| id(s, "_id").map(|sid| (sid, idx)))
        .collect();

    let group_by_id: HashSet<Uuid> = resource_groups
        .iter()
        .filter_map(|g| id(g, "_id"))
        .collect();

    let mut root_group_ids: Vec<Uuid> = Vec::new();
    for g in resource_groups {
        let Some(gid) = id(g, "_id") else {
            continue;
        };
        match id(g, "parentStatusPageGroupId") {
            Some(pid) if pid != gid && group_by_id.contains(&pid) => {}
            _ => root_group_ids.push(gid),
        }
    }

    let resolve_res_status = |res: &NodeRow| -> Option<&'a NodeRow> {
        let sid = related(res, "monitor")
            .and_then(|mon| id(mon, "currentMonitorStatusId"))
            .or_else(|| {
                id(res, "monitorGroupId")
                    .and_then(|gid| group_current_status_uuid.get(&gid).copied())
            })?;
        status_by_id.get(&sid).copied()
    };

    let mut top_level_statuses: Vec<&'a NodeRow> = Vec::new();
    for res in resources {
        if not_monitored_set.contains(text(res, "_id")) {
            continue;
        }
        let Some(status) = resolve_res_status(res) else {
            continue;
        };
        match id(res, "statusPageGroupId") {
            Some(gid) if group_by_id.contains(&gid) => {}
            _ => top_level_statuses.push(status),
        }
    }

    let group_statuses = compute_group_statuses_for_page(
        resource_groups,
        resources,
        monitor_statuses,
        status_by_id,
        group_current_status_uuid,
        not_monitored_set,
        None,
    );
    for root_gid in root_group_ids {
        if let Some(Some(group_status)) = group_statuses.get(&root_gid) {
            top_level_statuses.push(group_status);
        }
    }

    if top_level_statuses.is_empty() {
        return monitor_statuses
            .iter()
            .find(|s| flag(s, "isOperationalState"))
            .or_else(|| monitor_statuses.first());
    }

    aggregate_monitor_statuses(
        &top_level_statuses,
        monitor_statuses,
        &index_by_id,
        GroupStatusAggregation::WorstStatus,
        50,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Map};

    fn status_row(id: Uuid, name: &str, priority: f64, is_op: bool, is_off: bool) -> NodeRow {
        let mut m = Map::new();
        m.insert("_id".into(), json!(id.to_string()));
        m.insert("name".into(), json!(name));
        m.insert("priority".into(), json!(priority));
        m.insert("isOperationalState".into(), json!(is_op));
        m.insert("isOfflineState".into(), json!(is_off));
        m.insert("isArchived".into(), json!(false));
        m
    }

    #[test]
    fn offline_threshold_severity_partial_outage_and_aggregation_work() {
        assert_eq!(resolve_offline_threshold_percent(None), 50);
        assert_eq!(resolve_offline_threshold_percent(Some(&json!(0))), 1);
        assert_eq!(resolve_offline_threshold_percent(Some(&json!(150))), 100);
        assert_eq!(resolve_offline_threshold_percent(Some(&json!(" 75 "))), 75);
        assert_eq!(resolve_offline_threshold_percent(Some(&json!("  "))), 50);
        assert_eq!(
            resolve_offline_threshold_percent(Some(&json!({"value": 25.4}))),
            25
        );

        let id_op = Uuid::new_v4();
        let id_deg = Uuid::new_v4();
        let id_part = Uuid::new_v4();
        let id_maint = Uuid::new_v4();
        let id_off = Uuid::new_v4();

        let op = status_row(id_op, "Operational", 1.0, true, false);
        let maint = status_row(id_maint, "Under Maintenance", 2.0, false, false);
        let deg = status_row(id_deg, "Degraded", 3.0, false, false);
        let part = status_row(id_part, "Partial Outage", 4.0, false, false);
        let off = status_row(id_off, "Offline", 5.0, false, true);

        let statuses = vec![
            op.clone(),
            maint.clone(),
            deg.clone(),
            part.clone(),
            off.clone(),
        ];
        let idx: HashMap<Uuid, usize> = statuses
            .iter()
            .enumerate()
            .filter_map(|(i, s)| id(s, "_id").map(|u| (u, i)))
            .collect();

        assert_eq!(min_offline_priority(&statuses), Some(5.0));
        assert!(!is_offline_status(&op, &statuses));
        assert!(is_offline_status(&off, &statuses));

        // Partial outage resolution: prefers "Partial Outage", then "Degraded", then non-maintenance max
        let p_out = resolve_partial_outage_status(&statuses, &idx);
        assert_eq!(p_out.and_then(|s| id(s, "_id")), Some(id_part));

        let without_part = vec![op.clone(), maint.clone(), deg.clone(), off.clone()];
        let idx2: HashMap<Uuid, usize> = without_part
            .iter()
            .enumerate()
            .filter_map(|(i, s)| id(s, "_id").map(|u| (u, i)))
            .collect();
        assert_eq!(
            resolve_partial_outage_status(&without_part, &idx2).and_then(|s| id(s, "_id")),
            Some(id_deg)
        );

        let single_cand = vec![op.clone(), maint.clone(), off.clone()];
        let idx3: HashMap<Uuid, usize> = single_cand
            .iter()
            .enumerate()
            .filter_map(|(i, s)| id(s, "_id").map(|u| (u, i)))
            .collect();
        assert_eq!(
            resolve_partial_outage_status(&single_cand, &idx3).and_then(|s| id(s, "_id")),
            Some(id_maint)
        );

        // Named "Offline" without isOfflineState flag still yields min_offline_priority
        let named_off = status_row(Uuid::new_v4(), "Offline", 6.0, false, false);
        assert_eq!(min_offline_priority(&[op.clone(), named_off]), Some(6.0));
        // Fallback to max non-operational priority when neither flag nor name matches
        let custom_bad = status_row(Uuid::new_v4(), "Down", 7.0, false, false);
        assert_eq!(
            min_offline_priority(&[op.clone(), custom_bad.clone()]),
            Some(7.0)
        );

        // Aggregation methods
        let members = [&op, &off];
        assert_eq!(
            aggregate_monitor_statuses(
                &members,
                &statuses,
                &idx,
                GroupStatusAggregation::WorstStatus,
                50
            )
            .and_then(|s| id(s, "_id")),
            Some(id_off)
        );
        assert_eq!(
            aggregate_monitor_statuses(
                &members,
                &statuses,
                &idx,
                GroupStatusAggregation::BestStatus,
                50
            )
            .and_then(|s| id(s, "_id")),
            Some(id_op)
        );
        // 1 of 2 offline = 50% < threshold 80% -> partial outage status!
        assert_eq!(
            aggregate_monitor_statuses(
                &members,
                &statuses,
                &idx,
                GroupStatusAggregation::Threshold,
                80
            )
            .and_then(|s| id(s, "_id")),
            Some(id_part)
        );
        assert_eq!(
            aggregate_monitor_statuses(
                &members,
                &statuses,
                &idx,
                GroupStatusAggregation::PartialOutage,
                50
            )
            .and_then(|s| id(s, "_id")),
            Some(id_part)
        );
        // No offline statuses -> is_offline_status returns false
        assert!(!is_offline_status(&custom_bad, std::slice::from_ref(&op)));
        // parse_group_status_aggregation wrapped & Partial Outage
        assert_eq!(
            parse_group_status_aggregation(Some(&json!({"value": "Partial Outage"}))),
            GroupStatusAggregation::PartialOutage
        );
        assert_eq!(
            parse_group_status_aggregation(Some(&json!("Threshold"))),
            GroupStatusAggregation::Threshold
        );
        assert_eq!(
            parse_group_status_aggregation(Some(&json!("Best Status"))),
            GroupStatusAggregation::BestStatus
        );
        assert_eq!(history_in_days(None), DEFAULT_HISTORY_IN_DAYS);
        assert_eq!(history_in_days(Some(&json!(0))), DEFAULT_HISTORY_IN_DAYS);
        assert_eq!(history_in_days(Some(&json!(30))), 30);

        // All 5 incident_list_mode variants + shows_related_incidents_on_episodes
        for (inc, ep, grp, expected) in [
            (true, true, true, "GroupedByEpisode"),
            (true, true, false, "Separate"),
            (true, false, false, "IncidentsOnly"),
            (false, true, false, "EpisodesOnly"),
            (false, false, false, "None"),
        ] {
            let mut row = NodeRow::new();
            row.insert("showIncidentsOnStatusPage".into(), json!(inc));
            row.insert("showEpisodesOnStatusPage".into(), json!(ep));
            row.insert("groupIncidentsByEpisode".into(), json!(grp));
            assert_eq!(incident_list_mode(&row), expected);
            let _ = shows_related_incidents_on_episodes(&row);
        }

        // classify_maintenance_states with pre-Scheduled draft exclusion (A4-T3-05),
        // Scheduled + post-Scheduled waiting, in-progress (with & without ended), and invalid ID
        let mut s_bad = NodeRow::new();
        s_bad.insert("order".into(), json!(1));
        let mut s_draft = NodeRow::new();
        s_draft.insert("_id".into(), json!(Uuid::new_v4().to_string()));
        s_draft.insert("order".into(), json!(0));
        let mut s_sched = NodeRow::new();
        s_sched.insert("_id".into(), json!(Uuid::new_v4().to_string()));
        s_sched.insert("order".into(), json!(1));
        s_sched.insert("isScheduledState".into(), json!(true));
        let mut s_confirmed = NodeRow::new();
        s_confirmed.insert("_id".into(), json!(Uuid::new_v4().to_string()));
        s_confirmed.insert("order".into(), json!(2));
        let mut s_ong = NodeRow::new();
        s_ong.insert("_id".into(), json!(Uuid::new_v4().to_string()));
        s_ong.insert("order".into(), json!(3));
        s_ong.insert("isOngoingState".into(), json!(true));
        let mut s_mid = NodeRow::new();
        s_mid.insert("_id".into(), json!(Uuid::new_v4().to_string()));
        s_mid.insert("order".into(), json!(4));
        let mut s_end = NodeRow::new();
        s_end.insert("_id".into(), json!(Uuid::new_v4().to_string()));
        s_end.insert("order".into(), json!(5));
        s_end.insert("isEndedState".into(), json!(true));

        let with_end = classify_maintenance_states(&[
            s_bad.clone(),
            s_draft.clone(),
            s_sched.clone(),
            s_confirmed.clone(),
            s_ong.clone(),
            s_mid.clone(),
            s_end,
        ]);
        // Only Scheduled + Confirmed wait; pre-Scheduled draft is excluded (A4-T3-05).
        assert_eq!(with_end.waiting_ids.len(), 2);
        assert_eq!(with_end.in_progress_ids.len(), 2);
        let without_sched = classify_maintenance_states(&[s_draft, s_ong.clone(), s_mid.clone()]);
        assert_eq!(without_sched.waiting_ids.len(), 0);
        assert_eq!(without_sched.in_progress_ids.len(), 2);
        let without_end = classify_maintenance_states(&[s_sched, s_confirmed, s_ong, s_mid]);
        assert_eq!(without_end.waiting_ids.len(), 2);
        assert_eq!(without_end.in_progress_ids.len(), 2);

        // is_monitor_not_monitored_yet archived / disabled early return
        let mut archived_mon = NodeRow::new();
        archived_mon.insert("isArchived".into(), json!(true));
        assert!(!is_monitor_not_monitored_yet(
            &archived_mon,
            &HashSet::new()
        ));

        // resolve_partial_outage_status: excludes Maintenance and picks highest severity when
        // neither "Partial Outage" nor "Degraded" is present.
        let mk_status = |name: &str, prio: i64, op: bool, off: bool| -> (Uuid, NodeRow) {
            let id = Uuid::new_v4();
            let mut row = NodeRow::new();
            row.insert("_id".into(), json!(id.to_string()));
            row.insert("name".into(), json!(name));
            row.insert("priority".into(), json!(prio));
            row.insert("isOperationalState".into(), json!(op));
            row.insert("isOfflineState".into(), json!(off));
            row.insert("isArchived".into(), json!(false));
            (id, row)
        };
        let (id_op, r_op) = mk_status("Operational", 1, true, false);
        let (id_maint, r_maint) = mk_status("Scheduled Maintenance", 2, false, false);
        let (id_slow, r_slow) = mk_status("Slow Response", 3, false, false);
        let (id_major, r_major) = mk_status("Major Issues", 4, false, false);
        let (id_off, r_off) = mk_status("Offline", 5, false, true);
        let rows = vec![r_op, r_maint, r_slow, r_major, r_off];
        let index_by_id = HashMap::from([
            (id_op, 0),
            (id_maint, 1),
            (id_slow, 2),
            (id_major, 3),
            (id_off, 4),
        ]);
        let picked = resolve_partial_outage_status(&rows, &index_by_id);
        assert_eq!(
            picked.and_then(|r| r.get("name")).and_then(Value::as_str),
            Some("Major Issues")
        );

        // When only Maintenance candidates exist between Operational and Offline, falls back to them.
        let (m_op_id, m_op) = mk_status("Operational", 1, true, false);
        let (m_m1_id, m_m1) = mk_status("Planned Maintenance", 2, false, false);
        let (m_m2_id, m_m2) = mk_status("Emergency Maintenance", 3, false, false);
        let (m_off_id, m_off) = mk_status("Offline", 4, false, true);
        let maint_rows = vec![m_op, m_m1, m_m2, m_off];
        let maint_idx = HashMap::from([(m_op_id, 0), (m_m1_id, 1), (m_m2_id, 2), (m_off_id, 3)]);
        let picked_maint = resolve_partial_outage_status(&maint_rows, &maint_idx);
        assert_eq!(
            picked_maint
                .and_then(|r| r.get("name"))
                .and_then(Value::as_str),
            Some("Emergency Maintenance")
        );
    }
}
