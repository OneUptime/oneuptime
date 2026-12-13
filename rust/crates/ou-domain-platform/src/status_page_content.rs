//! What a status page shows, read from Node's tables as Node's
//! `StatusPageAPI` reads it (#14031): each list a page's tabs read, and
//! each item of them, after the reader's access is checked.
//!
//! A GET of a page open to everyone carries Node's public Cache-Control
//! and an ETag of what it answers, and a reader holding that ETag is
//! answered 304; any other answer, and every POST, is not kept.

use crate::node_rows::{
    flag, id, object_id, related, rows_json, text, ContentRead, Filter, NodeRow, Related,
    Selection, NEWEST_FIRST,
};
use crate::state::PlatformDomainState;
use crate::status_pages_forms::resolve_readable_status_page;
use crate::PlatformError;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{Duration, Utc};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use uuid::Uuid;

/// `PUBLIC_STATUS_PAGE_CACHE_CONTROL`.
pub const PUBLIC_STATUS_PAGE_CACHE_CONTROL: &str =
    "public, max-age=10, s-maxage=15, stale-while-revalidate=15";

/// `DEFAULT_STATUS_PAGE_HISTORY_IN_DAYS`.
pub const DEFAULT_HISTORY_IN_DAYS: i64 = 14;

/// What a page's tab of announcements is told when the page shows none.
pub const ANNOUNCEMENTS_NOT_ENABLED: &str = "Announcements are not enabled for this status page.";

/// Node's `EXAMPLE_UUID`, what its refusal of an ID that is none shows.
const EXAMPLE_UUID: &str = "550e8400-e29b-41d4-a716-446655440000";

static PAGE_ANNOUNCEMENT_SETTINGS: Selection = Selection {
    table: "StatusPage",
    columns: &[
        "projectId",
        "showAnnouncementHistoryInDays",
        "showAnnouncementsOnStatusPage",
    ],
    related: &[],
};

static ID_ONLY_MONITOR: Selection = Selection {
    table: "Monitor",
    columns: &[],
    related: &[],
};

static ATTACHMENT: Selection = Selection {
    table: "File",
    columns: &["name"],
    related: &[],
};

static SHOWN_ANNOUNCEMENT: Selection = Selection {
    table: "StatusPageAnnouncement",
    columns: &[
        "createdAt",
        "title",
        "description",
        "showAnnouncementAt",
        "endAnnouncementAt",
    ],
    related: &[
        Related::Many {
            name: "monitors",
            join_table: "AnnouncementMonitor",
            owner: "announcementId",
            other: "monitorId",
            selection: &ID_ONLY_MONITOR,
        },
        Related::Many {
            name: "attachments",
            join_table: "StatusPageAnnouncementFile",
            owner: "statusPageAnnouncementId",
            other: "fileId",
            selection: &ATTACHMENT,
        },
    ],
};

static RESOURCE_GROUP: Selection = Selection {
    table: "StatusPageGroup",
    columns: &["name", "viewMode", "rowAxisLabel", "columnAxisLabel"],
    related: &[],
};

static LISTED_RESOURCE_MONITOR: Selection = Selection {
    table: "Monitor",
    columns: &[
        "currentMonitorStatusId",
        "isArchived",
        "disableActiveMonitoring",
    ],
    related: &[],
};

/// A page's resources as its lists read them, to name what an item affects.
static LISTED_RESOURCE: Selection = Selection {
    table: "StatusPageResource",
    columns: &[
        "statusPageGroupId",
        "monitorId",
        "displayTooltip",
        "displayDescription",
        "displayName",
        "rowAxisValue",
        "columnAxisValue",
        "monitorGroupId",
    ],
    related: &[
        Related::One {
            name: "statusPageGroup",
            key: "statusPageGroupId",
            selection: &RESOURCE_GROUP,
        },
        Related::One {
            name: "monitor",
            key: "monitorId",
            selection: &LISTED_RESOURCE_MONITOR,
        },
    ],
};

static GROUP_MEMBER_MONITOR: Selection = Selection {
    table: "Monitor",
    columns: &[
        "currentMonitorStatusId",
        "isArchived",
        "disableActiveMonitoring",
        "firstMeasuredAt",
        "monitorType",
    ],
    related: &[],
};

static GROUP_MEMBER: Selection = Selection {
    table: "MonitorGroupResource",
    columns: &["monitorGroupId", "monitorId"],
    related: &[Related::One {
        name: "monitor",
        key: "monitorId",
        selection: &GROUP_MEMBER_MONITOR,
    }],
};

/// The page a list is read for, once its reader may read it.
pub(crate) struct ReadablePage {
    pub id: Uuid,
    /// Whether anybody may read it (`StatusPageAccessRulesUtil.isOpenToEveryone`).
    pub is_open_to_everyone: bool,
}

/// `resolveStatusPageIdOrThrow`, then `checkHasReadAccess`.
pub(crate) async fn readable_page(
    state: &PlatformDomainState,
    headers: &HeaderMap,
    id_or_domain: &str,
) -> Result<ReadablePage, PlatformError> {
    let record = resolve_readable_status_page(state, headers, id_or_domain).await?;
    // Every page Node keeps has a UUID; one kept in memory need not, and its
    // contents are read from nowhere.
    let id = Uuid::parse_str(&record.id).unwrap_or_default();
    Ok(ReadablePage {
        is_open_to_everyone: record.is_public,
        id,
    })
}

/// `sendPreEncodedStatusPageJson`: `body`, kept by a cache in front of
/// OneUptime when it is a GET's of a page open to everyone, with an ETag of
/// it; otherwise not kept.
pub(crate) fn status_page_json(
    method: &Method,
    request_headers: &HeaderMap,
    is_open_to_everyone: bool,
    body: &Value,
) -> Response {
    let raw = body.to_string().into_bytes();
    let mut headers = HeaderMap::new();
    if *method == Method::GET && is_open_to_everyone {
        let etag = format!("\"{}\"", &hex::encode(Sha256::digest(&raw))[..32]);
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(PUBLIC_STATUS_PAGE_CACHE_CONTROL),
        );
        if let Ok(value) = HeaderValue::from_str(&etag) {
            headers.insert(header::ETAG, value);
        }
        if is_etag_matched(request_headers, &etag) {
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
    (StatusCode::OK, headers, raw).into_response()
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
fn described(value: &str) -> String {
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
async fn page_row(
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

/// `getStatusPageHistoryInDays`.
fn history_in_days(configured: Option<&Value>) -> i64 {
    match configured.and_then(Value::as_f64) {
        Some(days) if days.is_finite() && days >= 1.0 => days.floor() as i64,
        _ => DEFAULT_HISTORY_IN_DAYS,
    }
}

/// A page's resources whose monitor is not archived
/// (`FrozenMonitorResources.withoutArchivedMonitors`).
fn without_archived_monitors(rows: Vec<NodeRow>) -> Vec<NodeRow> {
    rows.into_iter()
        .filter(|row| !related(row, "monitor").is_some_and(|monitor| flag(monitor, "isArchived")))
        .collect()
}

/// `MonitorGroupService.getMonitorGroupResourcesByGroupIds`: each group's
/// members whose monitor is not archived, newest first, by group.
async fn group_members(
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
fn monitor_group_ids(resources: &[NodeRow]) -> Vec<Uuid> {
    resources
        .iter()
        .filter_map(|resource| id(resource, "monitorGroupId"))
        .collect()
}

/// `monitorsInGroup`, as Node writes it: each group's monitors by the
/// group's ID.
fn monitors_in_group_json(groups: &[(Uuid, Vec<NodeRow>)]) -> Value {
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

/// `readShownAnnouncements`: the announcements the page shows, as its
/// Announcements tab reads them, or the one asked for.
async fn shown_announcements(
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
    let now = Utc::now();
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
    headers: HeaderMap,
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
    headers: HeaderMap,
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
