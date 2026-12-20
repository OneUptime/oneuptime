//! What a status page shows, read from Node's tables as Node's
//! `StatusPageAPI` reads it (#14031): overview, every list a page's tabs read,
//! each item of them, and the three incident attachment routes, after the
//! reader's access is checked.
//!
//! A GET of a page open to everyone carries Node's public Cache-Control
//! and an ETag of what it answers, and a reader holding that ETag is
//! answered 304; any other answer, and every POST, is not kept.

use crate::file_response::attachment_response;
use crate::node_rows::{
    flag, id, number, object_id, related, row_json, rows_json, text, ContentRead, Filter, NodeRow,
    Order, Related, Selection, NEWEST_FIRST,
};
use crate::state::PlatformDomainState;
use crate::status_page_uptime::compute_uptime_history;
use crate::status_pages_forms::{
    attachment_not_found, is_status_page_record_open_to_everyone, is_uuid,
    resolve_readable_status_page,
};
use crate::{PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Duration, Utc};
use ou_markdown::remove_openstack_reach_from_description;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// `PUBLIC_STATUS_PAGE_CACHE_CONTROL`.
pub const PUBLIC_STATUS_PAGE_CACHE_CONTROL: &str =
    "public, max-age=10, s-maxage=15, stale-while-revalidate=15";

/// `DEFAULT_STATUS_PAGE_HISTORY_IN_DAYS`.
pub const DEFAULT_HISTORY_IN_DAYS: i64 = 14;

/// What a page's tab of announcements is told when the page shows none.
pub const ANNOUNCEMENTS_NOT_ENABLED: &str = "Announcements are not enabled for this status page.";

/// What a page's tab of incidents is told when the page shows none.
pub const INCIDENTS_NOT_ENABLED: &str = "Incidents are not enabled on this status page.";

/// What a page's tab of episodes is told when the page shows none.
pub const EPISODES_NOT_ENABLED: &str = "Episodes are not enabled on this status page.";

/// What a page's tab of maintenance is told when the page shows none.
pub const MAINTENANCE_NOT_ENABLED: &str = "Maintenance events are not enabled on this status page";

/// Node's `EXAMPLE_UUID`, what its refusal of an ID that is none shows.
const EXAMPLE_UUID: &str = "550e8400-e29b-41d4-a716-446655440000";

const ORDER_ASC: &[(&str, Order)] = &[("order", Order::Ascending)];
const PRIORITY_ASC: &[(&str, Order)] = &[("priority", Order::Ascending)];
const STARTS_AT_DESC: &[(&str, Order)] = &[("startsAt", Order::Descending)];
const STARTS_AT_ASC: &[(&str, Order)] = &[("startsAt", Order::Ascending)];
const POSTED_AT_ASC: &[(&str, Order)] = &[("postedAt", Order::Ascending)];
const POSTED_AT_DESC: &[(&str, Order)] = &[("postedAt", Order::Descending)];
const DECLARED_DESC: &[(&str, Order)] = &[
    ("declaredAt", Order::Descending),
    ("createdAt", Order::Descending),
];

// ============================================================================
// Selections mirroring Node's StatusPageAPI findBy selects
// ============================================================================

static PAGE_ANNOUNCEMENT_SETTINGS: Selection = Selection {
    table: "StatusPage",
    columns: &[
        "projectId",
        "showAnnouncementHistoryInDays",
        "showAnnouncementsOnStatusPage",
    ],
    related: &[],
};

static PAGE_INCIDENT_SETTINGS: Selection = Selection {
    table: "StatusPage",
    columns: &[
        "projectId",
        "showIncidentHistoryInDays",
        "showIncidentLabelsOnStatusPage",
        "showIncidentsOnStatusPage",
        "showEpisodesOnStatusPage",
        "groupIncidentsByEpisode",
        "showRelatedIncidentsOnEpisodes",
        "onlyShowScopedIncidents",
    ],
    related: &[],
};

static PAGE_EPISODE_SETTINGS: Selection = Selection {
    table: "StatusPage",
    columns: &[
        "projectId",
        "showEpisodeHistoryInDays",
        "showEpisodesOnStatusPage",
        "showEpisodeLabelsOnStatusPage",
        "showIncidentsOnStatusPage",
        "groupIncidentsByEpisode",
        "showRelatedIncidentsOnEpisodes",
        "onlyShowScopedIncidents",
    ],
    related: &[],
};

static PAGE_MAINTENANCE_SETTINGS: Selection = Selection {
    table: "StatusPage",
    columns: &[
        "projectId",
        "showScheduledEventHistoryInDays",
        "showScheduledEventLabelsOnStatusPage",
        "showScheduledMaintenanceEventsOnStatusPage",
    ],
    related: &[],
};

static ID_ONLY_MONITOR_STATUS: Selection = Selection {
    table: "MonitorStatus",
    columns: &[],
    related: &[],
};

static PAGE_OVERVIEW_SETTINGS: Selection = Selection {
    table: "StatusPage",
    columns: &[
        "projectId",
        "isPublicStatusPage",
        "overviewPageDescription",
        "showIncidentLabelsOnStatusPage",
        "showScheduledEventLabelsOnStatusPage",
        "showEpisodeLabelsOnStatusPage",
        "defaultBarColor",
        "showOverallUptimePercentOnStatusPage",
        "overallUptimePercentPrecision",
        "showAnnouncementsOnStatusPage",
        "showIncidentsOnStatusPage",
        "showEpisodesOnStatusPage",
        "groupIncidentsByEpisode",
        "showRelatedIncidentsOnEpisodes",
        "showScheduledMaintenanceEventsOnStatusPage",
        "showUptimeHistoryInDays",
        "onlyShowScopedIncidents",
    ],
    related: &[Related::Many {
        name: "downtimeMonitorStatuses",
        join_table: "StatusPageDownMonitorStatus",
        owner: "statusPageId",
        other: "monitorStatusId",
        selection: &ID_ONLY_MONITOR_STATUS,
    }],
};

static PAGE_ATTACHMENT_SETTINGS: Selection = Selection {
    table: "StatusPage",
    columns: &[
        "projectId",
        "showIncidentsOnStatusPage",
        "showEpisodesOnStatusPage",
        "onlyShowScopedIncidents",
    ],
    related: &[],
};

static ID_ONLY_MONITOR: Selection = Selection {
    table: "Monitor",
    columns: &[],
    related: &[],
};

static ID_ONLY_INCIDENT: Selection = Selection {
    table: "Incident",
    columns: &[],
    related: &[],
};

static ID_ONLY_EPISODE: Selection = Selection {
    table: "IncidentEpisode",
    columns: &[],
    related: &[],
};

static ATTACHMENT: Selection = Selection {
    table: "File",
    columns: &["name"],
    related: &[],
};

static LABEL_SELECT: Selection = Selection {
    table: "Label",
    columns: &["name", "color"],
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

static OVERVIEW_RESOURCE_GROUP: Selection = Selection {
    table: "StatusPageGroup",
    columns: &[
        "name",
        "order",
        "description",
        "isExpandedByDefault",
        "showCurrentStatus",
        "showUptimePercent",
        "uptimePercentPrecision",
        "viewMode",
        "rowAxisLabel",
        "columnAxisLabel",
        "rowAxisValues",
        "columnAxisValues",
        "parentStatusPageGroupId",
        "statusAggregation",
        "offlineThresholdPercent",
    ],
    related: &[],
};

static MONITOR_STATUS_SELECT: Selection = Selection {
    table: "MonitorStatus",
    columns: &[
        "name",
        "color",
        "priority",
        "isOperationalState",
        "isOfflineState",
        "isArchived",
    ],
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

static OVERVIEW_RESOURCE_MONITOR: Selection = Selection {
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

/// A page's resources as the overview reads them.
static OVERVIEW_RESOURCE: Selection = Selection {
    table: "StatusPageResource",
    columns: &[
        "statusPageGroupId",
        "monitorId",
        "displayTooltip",
        "displayDescription",
        "displayName",
        "showStatusHistoryChart",
        "showCurrentStatus",
        "order",
        "monitorGroupId",
        "showUptimePercent",
        "uptimePercentPrecision",
        "rowAxisValue",
        "columnAxisValue",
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
            selection: &OVERVIEW_RESOURCE_MONITOR,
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

static BAR_COLOR_RULE: Selection = Selection {
    table: "StatusPageHistoryChartBarColorRule",
    columns: &[
        "barColor",
        "order",
        "statusPageId",
        "uptimePercentGreaterThanOrEqualTo",
    ],
    related: &[],
};

static INCIDENT_SEVERITY_SELECT: Selection = Selection {
    table: "IncidentSeverity",
    columns: &["name", "color"],
    related: &[],
};

static INCIDENT_STATE_FULL: Selection = Selection {
    table: "IncidentState",
    columns: &[
        "name",
        "color",
        "order",
        "isCreatedState",
        "isAcknowledgedState",
        "isResolvedState",
    ],
    related: &[],
};

static INCIDENT_STATE_TIMELINE_STATE: Selection = Selection {
    table: "IncidentState",
    columns: &["name", "color", "isCreatedState", "isAcknowledgedState"],
    related: &[],
};

static INCIDENT_STATE_CURRENT: Selection = Selection {
    table: "IncidentState",
    columns: &["name", "color", "order"],
    related: &[],
};

static INCIDENT_STATE_TIMELINE_BASIC: Selection = Selection {
    table: "IncidentState",
    columns: &["name", "color"],
    related: &[],
};

static SHOWN_INCIDENT: Selection = Selection {
    table: "Incident",
    columns: &[
        "createdAt",
        "declaredAt",
        "updatedAt",
        "title",
        "description",
        "postmortemNote",
        "postmortemPostedAt",
        "showPostmortemOnStatusPage",
    ],
    related: &[
        Related::Many {
            name: "postmortemAttachments",
            join_table: "IncidentPostmortemAttachmentFile",
            owner: "incidentId",
            other: "fileId",
            selection: &ATTACHMENT,
        },
        Related::One {
            name: "incidentSeverity",
            key: "incidentSeverityId",
            selection: &INCIDENT_SEVERITY_SELECT,
        },
        Related::One {
            name: "currentIncidentState",
            key: "currentIncidentStateId",
            selection: &INCIDENT_STATE_CURRENT,
        },
        Related::Many {
            name: "monitors",
            join_table: "IncidentMonitor",
            owner: "incidentId",
            other: "monitorId",
            selection: &ID_ONLY_MONITOR,
        },
    ],
};

static SHOWN_INCIDENT_WITH_LABELS: Selection = Selection {
    table: "Incident",
    columns: SHOWN_INCIDENT.columns,
    related: &[
        Related::Many {
            name: "postmortemAttachments",
            join_table: "IncidentPostmortemAttachmentFile",
            owner: "incidentId",
            other: "fileId",
            selection: &ATTACHMENT,
        },
        Related::One {
            name: "incidentSeverity",
            key: "incidentSeverityId",
            selection: &INCIDENT_SEVERITY_SELECT,
        },
        Related::One {
            name: "currentIncidentState",
            key: "currentIncidentStateId",
            selection: &INCIDENT_STATE_CURRENT,
        },
        Related::Many {
            name: "monitors",
            join_table: "IncidentMonitor",
            owner: "incidentId",
            other: "monitorId",
            selection: &ID_ONLY_MONITOR,
        },
        Related::Many {
            name: "labels",
            join_table: "IncidentLabel",
            owner: "incidentId",
            other: "labelId",
            selection: &LABEL_SELECT,
        },
    ],
};

static TIMELINE_INCIDENT: Selection = Selection {
    table: "Incident",
    columns: &["title", "declaredAt"],
    related: &[
        Related::One {
            name: "incidentSeverity",
            key: "incidentSeverityId",
            selection: &INCIDENT_SEVERITY_SELECT,
        },
        Related::One {
            name: "currentIncidentState",
            key: "currentIncidentStateId",
            selection: &INCIDENT_STATE_TIMELINE_BASIC,
        },
        Related::Many {
            name: "monitors",
            join_table: "IncidentMonitor",
            owner: "incidentId",
            other: "monitorId",
            selection: &ID_ONLY_MONITOR,
        },
    ],
};

/// An episode as the uptime history's day details name it.
static TIMELINE_EPISODE: Selection = Selection {
    table: "IncidentEpisode",
    columns: &["title", "declaredAt"],
    related: &[
        Related::One {
            name: "incidentSeverity",
            key: "incidentSeverityId",
            selection: &INCIDENT_SEVERITY_SELECT,
        },
        Related::One {
            name: "currentIncidentState",
            key: "currentIncidentStateId",
            selection: &INCIDENT_STATE_TIMELINE_BASIC,
        },
    ],
};

static INCIDENT_PUBLIC_NOTE: Selection = Selection {
    table: "IncidentPublicNote",
    columns: &["postedAt", "note", "incidentId"],
    related: &[Related::Many {
        name: "attachments",
        join_table: "IncidentPublicNoteFile",
        owner: "incidentPublicNoteId",
        other: "fileId",
        selection: &ATTACHMENT,
    }],
};

static MONITOR_STATUS_TIMELINE_STATUS: Selection = Selection {
    table: "MonitorStatus",
    columns: &["name", "color", "priority"],
    related: &[],
};

static MONITOR_STATUS_TIMELINE_OVERVIEW: Selection = Selection {
    table: "MonitorStatusTimeline",
    columns: &[
        "monitorId",
        "monitorStatusId",
        "createdAt",
        "startsAt",
        "endsAt",
        "isMonitoringOff",
        "pausedBy",
    ],
    related: &[Related::One {
        name: "monitorStatus",
        key: "monitorStatusId",
        selection: &MONITOR_STATUS_TIMELINE_STATUS,
    }],
};

static INCIDENT_STATE_TIMELINE: Selection = Selection {
    table: "IncidentStateTimeline",
    columns: &["createdAt", "startsAt", "incidentId", "incidentStateId"],
    related: &[Related::One {
        name: "incidentState",
        key: "incidentStateId",
        selection: &INCIDENT_STATE_TIMELINE_STATE,
    }],
};

static EPISODE_MEMBER_SELECT: Selection = Selection {
    table: "IncidentEpisodeMember",
    columns: &["incidentEpisodeId", "incidentId"],
    related: &[],
};

static SHOWN_EPISODE: Selection = Selection {
    table: "IncidentEpisode",
    columns: &[
        "createdAt",
        "declaredAt",
        "updatedAt",
        "title",
        "description",
        "episodeNumber",
    ],
    related: &[
        Related::One {
            name: "incidentSeverity",
            key: "incidentSeverityId",
            selection: &INCIDENT_SEVERITY_SELECT,
        },
        Related::One {
            name: "currentIncidentState",
            key: "currentIncidentStateId",
            selection: &INCIDENT_STATE_FULL,
        },
    ],
};

static SHOWN_EPISODE_WITH_LABELS: Selection = Selection {
    table: "IncidentEpisode",
    columns: SHOWN_EPISODE.columns,
    related: &[
        Related::One {
            name: "incidentSeverity",
            key: "incidentSeverityId",
            selection: &INCIDENT_SEVERITY_SELECT,
        },
        Related::One {
            name: "currentIncidentState",
            key: "currentIncidentStateId",
            selection: &INCIDENT_STATE_FULL,
        },
        Related::Many {
            name: "labels",
            join_table: "IncidentEpisodeLabel",
            owner: "incidentEpisodeId",
            other: "labelId",
            selection: &LABEL_SELECT,
        },
    ],
};

static EPISODE_SUMMARY_TITLE: Selection = Selection {
    table: "IncidentEpisode",
    columns: &["title"],
    related: &[],
};

static EPISODE_PUBLIC_NOTE: Selection = Selection {
    table: "IncidentEpisodePublicNote",
    columns: &["postedAt", "note", "incidentEpisodeId"],
    related: &[Related::Many {
        name: "attachments",
        join_table: "IncidentEpisodePublicNoteFile",
        owner: "incidentEpisodePublicNoteId",
        other: "fileId",
        selection: &ATTACHMENT,
    }],
};

static EPISODE_STATE_TIMELINE: Selection = Selection {
    table: "IncidentEpisodeStateTimeline",
    columns: &[
        "createdAt",
        "startsAt",
        "incidentEpisodeId",
        "incidentStateId",
    ],
    related: &[Related::One {
        name: "incidentState",
        key: "incidentStateId",
        selection: &INCIDENT_STATE_TIMELINE_STATE,
    }],
};

static MAINTENANCE_STATE_SELECT: Selection = Selection {
    table: "ScheduledMaintenanceState",
    columns: &[
        "name",
        "color",
        "order",
        "isScheduledState",
        "isOngoingState",
        "isEndedState",
        "isResolvedState",
    ],
    related: &[],
};

static SHOWN_MAINTENANCE: Selection = Selection {
    table: "ScheduledMaintenance",
    columns: &[
        "createdAt",
        "updatedAt",
        "version",
        "title",
        "description",
        "endsAt",
        "startsAt",
    ],
    related: &[
        Related::One {
            name: "currentScheduledMaintenanceState",
            key: "currentScheduledMaintenanceStateId",
            selection: &MAINTENANCE_STATE_SELECT,
        },
        Related::Many {
            name: "monitors",
            join_table: "ScheduledMaintenanceMonitor",
            owner: "scheduledMaintenanceId",
            other: "monitorId",
            selection: &ID_ONLY_MONITOR,
        },
    ],
};

static SHOWN_MAINTENANCE_WITH_LABELS: Selection = Selection {
    table: "ScheduledMaintenance",
    columns: SHOWN_MAINTENANCE.columns,
    related: &[
        Related::One {
            name: "currentScheduledMaintenanceState",
            key: "currentScheduledMaintenanceStateId",
            selection: &MAINTENANCE_STATE_SELECT,
        },
        Related::Many {
            name: "monitors",
            join_table: "ScheduledMaintenanceMonitor",
            owner: "scheduledMaintenanceId",
            other: "monitorId",
            selection: &ID_ONLY_MONITOR,
        },
        Related::Many {
            name: "labels",
            join_table: "ScheduledMaintenanceLabel",
            owner: "scheduledMaintenanceId",
            other: "labelId",
            selection: &LABEL_SELECT,
        },
    ],
};

static MAINTENANCE_PUBLIC_NOTE: Selection = Selection {
    table: "ScheduledMaintenancePublicNote",
    columns: &["postedAt", "note", "scheduledMaintenanceId"],
    related: &[Related::Many {
        name: "attachments",
        join_table: "ScheduledMaintenancePublicNoteFile",
        owner: "scheduledMaintenancePublicNoteId",
        other: "fileId",
        selection: &ATTACHMENT,
    }],
};

static MAINTENANCE_STATE_TIMELINE: Selection = Selection {
    table: "ScheduledMaintenanceStateTimeline",
    columns: &["createdAt", "startsAt", "scheduledMaintenanceId"],
    related: &[Related::One {
        name: "scheduledMaintenanceState",
        key: "scheduledMaintenanceStateId",
        selection: &MAINTENANCE_STATE_SELECT,
    }],
};

// ============================================================================
// Common Helpers
// ============================================================================

/// The page a list is read for, once its reader may read it.
pub(crate) struct ReadablePage {
    pub id: Uuid,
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

/// The longest history a status page reads, in days: a hundred years, so a number typed for "all of
/// it" stays a date.
pub(crate) const MAX_HISTORY_IN_DAYS: i32 = 36_500;

/// `getStatusPageHistoryInDays`.
fn history_in_days(configured: Option<&Value>) -> i64 {
    match configured.and_then(Value::as_f64) {
        Some(days) if days.is_finite() && days >= 1.0 => {
            (days.floor() as i64).min(i64::from(MAX_HISTORY_IN_DAYS))
        }
        _ => DEFAULT_HISTORY_IN_DAYS,
    }
}

/// `StatusPageIncidentGrouping.getMode`.
fn incident_list_mode(page: &NodeRow) -> &'static str {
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

fn links_incidents_and_episodes(mode: &str) -> bool {
    matches!(mode, "Separate" | "GroupedByEpisode")
}

fn shows_related_incidents_on_episodes(page: &NodeRow) -> bool {
    let mode = incident_list_mode(page);
    links_incidents_and_episodes(mode)
        && page
            .get("showRelatedIncidentsOnEpisodes")
            .and_then(Value::as_bool)
            != Some(false)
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

/// Collects every distinct monitor ID listed directly or via a monitor group.
fn monitors_on_page(resources: &[NodeRow], groups: &[(Uuid, Vec<NodeRow>)]) -> Vec<Uuid> {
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

/// `serializeIncidentsForStatusPage`: enforces `showPostmortemOnStatusPage`,
/// strips any scope columns, and filters `monitors` to `monitors_on_page`.
fn serialize_incidents(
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
                if let Some(labels) = obj.get_mut("labels").and_then(Value::as_array_mut) {
                    for label in labels {
                        if let Some(description) = row
                            .get("labels")
                            .and_then(Value::as_array)
                            .and_then(|raw| {
                                raw.iter().find(|raw| raw.get("_id") == label.get("_id"))
                            })
                            .and_then(|raw| raw.get("description"))
                        {
                            label["description"] = description.clone();
                        }
                    }
                }
                if !flag(row, "showPostmortemOnStatusPage") {
                    obj.remove("postmortemNote");
                    obj.remove("postmortemPostedAt");
                    obj.remove("postmortemAttachments");
                }
                obj.remove("statusPages");
                obj.remove("isScopedToStatusPages");
                obj.remove("statusPagesNotifiedOnCreation");
                // What an OpenStack failure reaches is for the team alone and never leaves
                // through a status page (`OPENSTACK_REACH_HEADING`).
                if let Some(desc) = obj.get("description").and_then(Value::as_str) {
                    let stripped = remove_openstack_reach_from_description(Some(desc));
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

/// `serializeEpisodesForStatusPage`: attaches `monitors` (only the page's own
/// monitors that shown member incidents affect) and `incidents` / `incidentIds`
/// according to `incidentListMode` and `showRelatedIncidentsOnEpisodes`.
fn serialize_episodes(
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
                let stripped = remove_openstack_reach_from_description(Some(desc));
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
fn unresolved_incident_state_ids(states: &[NodeRow]) -> Vec<Uuid> {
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
struct MaintenanceStateGroups {
    waiting_ids: Vec<Uuid>,
    in_progress_ids: Vec<Uuid>,
    started_ids: Vec<Uuid>,
}

fn classify_maintenance_states(states: &[NodeRow]) -> MaintenanceStateGroups {
    let ongoing_order = states
        .iter()
        .filter(|s| flag(s, "isOngoingState"))
        .filter_map(|s| number(s, "order"))
        .fold(None::<f64>, |acc, o| Some(acc.map_or(o, |c| c.min(o))));
    let ended_order = states
        .iter()
        .filter(|s| flag(s, "isEndedState") || flag(s, "isResolvedState"))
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
        let is_ended = flag(state, "isEndedState") || flag(state, "isResolvedState");
        let ord = number(state, "order");

        let is_waiting = is_sched
            || (!is_ongoing
                && !is_ended
                && match (ord, ongoing_order) {
                    (Some(o), Some(og)) => o < og,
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

fn dedup_rows_by_id(primary: &mut Vec<NodeRow>, extra: Vec<NodeRow>) {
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

fn is_monitor_not_monitored_yet(monitor: &NodeRow, starting_status_ids: &HashSet<Uuid>) -> bool {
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

fn is_monitor_nothing_live(monitor: &NodeRow, starting_status_ids: &HashSet<Uuid>) -> bool {
    flag(monitor, "disableActiveMonitoring")
        || is_monitor_not_monitored_yet(monitor, starting_status_ids)
}

/// Fetches shown member incidents grouped by episode ID (`StatusPageEpisodeIncidents.getShownIncidentsByEpisode`).
async fn shown_incidents_by_episode(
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
    let mut shown_incidents = state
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
    if shown_incidents.iter().any(|row| row.contains_key("labels")) {
        let categories = crate::incident_categories::mappings(state, page_id).await?;
        crate::incident_categories::map_labels(&mut shown_incidents, &categories);
    }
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
async fn timeline_episodes(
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
// Announcements (readShownAnnouncements)
// ============================================================================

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

// ============================================================================
// Overview (buildOverviewBase + buildUptimeHistory)
// ============================================================================

#[derive(Debug, Deserialize, Default)]
pub(crate) struct OverviewQuery {
    pub timezone: Option<String>,
}

/// `buildOverviewBase` + `buildUptimeHistory`: full `StatusPageAPI` overview payload.
pub(crate) async fn shown_overview(
    state: &PlatformDomainState,
    page_id: Uuid,
    requested_timezone: Option<&str>,
) -> Result<Value, PlatformError> {
    let page = page_row(state, page_id, &PAGE_OVERVIEW_SETTINGS).await?;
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

    // 1. Monitor statuses, resource groups, and status page resources.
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

    let group_ids = monitor_group_ids(&resources);
    let groups = group_members(state, &group_ids).await?;
    let page_monitors = monitors_on_page(&resources, &groups);

    // Status lookup & starting (operational) status IDs.
    let status_by_id: HashMap<Uuid, &NodeRow> = monitor_statuses
        .iter()
        .filter_map(|s| id(s, "_id").map(|sid| (sid, s)))
        .collect();
    let starting_status_ids: HashSet<Uuid> = monitor_statuses
        .iter()
        .filter(|s| flag(s, "isOperationalState"))
        .filter_map(|s| id(s, "_id"))
        .collect();

    // Downtime status IDs configured on the status page.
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

    // Ranked status IDs (best -> worst; downtime statuses last/worst).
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

    // Compute monitorGroupCurrentStatuses, notMonitoredResourceIds, notMonitoredYetResourceIds.
    let group_members_map: HashMap<Uuid, &[NodeRow]> = groups
        .iter()
        .map(|(gid, rows)| (*gid, rows.as_slice()))
        .collect();

    let mut monitor_group_current_statuses = Map::new();
    let mut group_current_status_uuid: HashMap<Uuid, Uuid> = HashMap::new();
    for (gid, members) in &groups {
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
            monitor_group_current_statuses
                .insert(gid.to_string(), object_id(&status_id.to_string()));
            group_current_status_uuid.insert(*gid, status_id);
        }
    }

    let mut not_monitored_resource_ids: Vec<String> = Vec::new();
    let mut not_monitored_yet_resource_ids: Vec<String> = Vec::new();
    for res in &resources {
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
        &resource_groups,
        &resources,
        &monitor_statuses,
        &status_by_id,
        &group_current_status_uuid,
        &not_monitored_set,
    )
    .map(|s| row_json(&MONITOR_STATUS_SELECT, s))
    .unwrap_or(Value::Null);

    // Strip internal not-monitored-yet fields (`firstMeasuredAt`, `monitorType`) from resource monitors.
    for res in &mut resources {
        if let Some(Value::Object(mon)) = res.get_mut("monitor") {
            mon.remove("firstMeasuredAt");
            mon.remove("monitorType");
        }
    }

    // 2. Uptime daily aggregates + monitor group merged downtime from PostgreSQL MonitorStatusTimeline.
    let mut monitors_for_timeline: Vec<Uuid> = Vec::new();
    let mut seen_tl = HashSet::new();
    let mut groups_for_uptime: Vec<(Uuid, Vec<Uuid>)> = Vec::new();
    let mut seen_uptime_groups = HashSet::new();
    let mut merged_downtime_group_ids: HashSet<Uuid> = HashSet::new();

    for res in &resources {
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
            &monitors_for_timeline,
            &groups_for_uptime,
            &merged_downtime_group_ids,
            &ranked_status_ids,
            &downtime_status_ids,
            start_date,
            uptime_end,
            requested_timezone,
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

    // 3. Active incidents, active episodes, scheduled maintenance, active announcements, bar color rules.
    let all_incident_states = state
        .store
        .read_content(&ContentRead::of(
            &INCIDENT_STATE_FULL,
            vec![Filter::Is("projectId", project_id)],
            ORDER_ASC,
        ))
        .await?;
    let unresolved_ids = unresolved_incident_state_ids(&all_incident_states);

    let inc_selection = if flag(&page, "showIncidentLabelsOnStatusPage") {
        &SHOWN_INCIDENT_WITH_LABELS
    } else {
        &SHOWN_INCIDENT
    };
    let mut active_incidents = if show_incidents && !unresolved_ids.is_empty() {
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
                    Filter::IncidentReach {
                        status_page_id: page_id,
                        monitor_ids: page_monitors.clone(),
                    },
                    Filter::IsAnyOf("currentIncidentStateId", unresolved_ids.clone()),
                ],
                DECLARED_DESC,
            ))
            .await?
    } else {
        Vec::new()
    };
    let category_mappings = crate::incident_categories::mappings(state, page_id).await?;
    crate::incident_categories::map_labels(&mut active_incidents, &category_mappings);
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

    // Active episodes.
    let ep_selection = if flag(&page, "showEpisodeLabelsOnStatusPage") {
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
                &page_monitors,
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
                &page_monitors,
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

    // Scheduled maintenance events (in-progress + upcoming).
    let maint_states = state
        .store
        .read_content(&ContentRead::of(
            &MAINTENANCE_STATE_SELECT,
            vec![Filter::Is("projectId", project_id)],
            ORDER_ASC,
        ))
        .await?;
    let maint_groups = classify_maintenance_states(&maint_states);
    let maint_selection = if flag(&page, "showScheduledEventLabelsOnStatusPage") {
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

    // Active announcements.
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

    // Bar color rules.
    let bar_color_rules = state
        .store
        .read_content(&ContentRead::of(
            &BAR_COLOR_RULE,
            vec![Filter::Is("statusPageId", page_id)],
            ORDER_ASC,
        ))
        .await?;

    // Timeline incidents & timeline scheduled maintenance over [start_date, now].
    // A page that shows episodes but no incidents names no incident: its uptime history lists
    // the episodes of the window's incidents.
    let shows_episodes_only = mode == "EpisodesOnly";
    let mut timeline_incidents = if show_incidents || shows_episodes_only {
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
                    Filter::IncidentReach {
                        status_page_id: page_id,
                        monitor_ids: page_monitors.clone(),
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
        mode == "GroupedByEpisode" && !shows_related_incidents_on_episodes(&page);
    let timeline_episodes_json = if shows_episodes_only || hides_grouped_incidents {
        let (episodes, grouped) =
            timeline_episodes(state, project_id, &timeline_incidents, &page_monitors).await?;
        timeline_incidents.retain(|incident| {
            !shows_episodes_only && id(incident, "_id").is_none_or(|id| !grouped.contains(&id))
        });
        episodes
    } else {
        json!([])
    };

    let timeline_maintenance =
        if show_maintenance && !page_monitors.is_empty() && !maint_groups.started_ids.is_empty() {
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
                        Filter::IsAnyOf(
                            "currentScheduledMaintenanceStateId",
                            maint_groups.started_ids,
                        ),
                        Filter::AtOrBefore("startsAt", now),
                        Filter::AtOrAfter("endsAt", start_date),
                    ],
                    STARTS_AT_DESC,
                ))
                .await?
        } else {
            Vec::new()
        };

    // Incident states only emitted when an active incident or episode is shown (Node line 8432).
    let shown_inc_states = if !active_incidents.is_empty() || !active_episodes.is_empty() {
        rows_json(&INCIDENT_STATE_FULL, &all_incident_states)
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
        "overallStatus": overall_status_json,
        "scheduledMaintenanceEventsPublicNotes": rows_json(&MAINTENANCE_PUBLIC_NOTE, &maint_notes),
        "statusPageHistoryChartBarColorRules": rows_json(&BAR_COLOR_RULE, &bar_color_rules),
        "scheduledMaintenanceEvents": rows_json(maint_selection, &active_maint),
        "activeAnnouncements": rows_json(&SHOWN_ANNOUNCEMENT, &active_announcements),
        "incidentPublicNotes": rows_json(&INCIDENT_PUBLIC_NOTE, &incident_public_notes),
        "activeIncidents": serialize_incidents(inc_selection, &active_incidents, &page_monitors),
        "incidentStates": shown_inc_states,
        "activeEpisodes": active_episodes_json,
        "episodePublicNotes": rows_json(&EPISODE_PUBLIC_NOTE, &episode_public_notes),
        "episodeStateTimelines": rows_json(&EPISODE_STATE_TIMELINE, &episode_state_timelines),
        "monitorGroupMergedDowntime": uptime.monitor_group_merged_downtime,
        "monitorStatusTimelines": rows_json(&MONITOR_STATUS_TIMELINE_OVERVIEW, &monitor_status_timelines),
        "uptimeDailyAggregate": uptime.uptime_daily_aggregate,
        "monitorGroupUptimeDailyAggregate": uptime.monitor_group_uptime_daily_aggregate,
        "resourceGroups": rows_json(&OVERVIEW_RESOURCE_GROUP, &resource_groups),
        "monitorStatuses": rows_json(&MONITOR_STATUS_SELECT, &monitor_statuses),
        "statusPageResources": rows_json(&OVERVIEW_RESOURCE, &resources),
        "incidentStateTimelines": rows_json(&INCIDENT_STATE_TIMELINE, &incident_state_timelines),
        "statusPage": status_page_json_val,
        "scheduledMaintenanceStateTimelines": rows_json(&MAINTENANCE_STATE_TIMELINE, &maint_timelines),
        "scheduledMaintenanceStates": rows_json(&MAINTENANCE_STATE_SELECT, &maint_states),
        "monitorGroupCurrentStatuses": Value::Object(monitor_group_current_statuses),
        "notMonitoredResourceIds": not_monitored_resource_ids,
        "notMonitoredYetResourceIds": not_monitored_yet_resource_ids,
        "monitorsInGroup": monitors_in_group_json(&groups),
        "timelineIncidents": serialize_incidents(&TIMELINE_INCIDENT, &timeline_incidents, &page_monitors),
        "timelineEpisodes": timeline_episodes_json,
        "incidentListMode": mode,
        "timelineScheduledMaintenanceEvents": rows_json(maint_selection, &timeline_maintenance),
    }))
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

// ============================================================================
// HTTP Handlers for Overview / Incidents / Episodes / Maintenances
// ============================================================================

/// Extracts a status color string from either a plain hex string or `{ "_type": "Color", "value": "#..." }`.
fn extract_color_string(val: Option<&Value>) -> Option<String> {
    let v = val?;
    if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(s.to_string());
    }
    v.get("value")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Extracts an entity ID from either a plain string or `{ "_type": "ObjectID", "value": "..." }`.
fn extract_id_string(val: Option<&Value>) -> Option<String> {
    let v = val?;
    if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(s.to_string());
    }
    v.get("value")
        .or_else(|| v.get("_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Extracts an ISO timestamp string from either a plain string or `{ "_type": "DateTime", "value": "..." }`.
fn extract_datetime_string(val: Option<&Value>) -> Option<String> {
    let v = val?;
    if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(s.to_string());
    }
    v.get("value")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn summary_status_json(status: &Value) -> Option<Value> {
    let name = status
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let color = extract_color_string(status.get("color"));
    let is_operational = status
        .get("isOperationalState")
        .or_else(|| status.get("isOperational"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(json!({
        "name": name,
        "color": color,
        "isOperational": is_operational,
    }))
}

fn build_group_paths(groups: &[Value]) -> HashMap<String, String> {
    let by_id: HashMap<String, (&str, Option<String>)> = groups
        .iter()
        .filter_map(|g| {
            let gid = extract_id_string(g.get("_id"))?;
            let name = g.get("name").and_then(Value::as_str).unwrap_or("").trim();
            let parent = extract_id_string(g.get("parentStatusPageGroupId"));
            Some((gid, (name, parent)))
        })
        .collect();
    let mut paths = HashMap::new();
    for gid in by_id.keys() {
        let mut parts: Vec<&str> = Vec::new();
        let mut cursor = Some(gid.as_str());
        let mut visited: HashSet<&str> = HashSet::new();
        while let Some(cur) = cursor {
            if !visited.insert(cur) {
                break;
            }
            if let Some((name, parent)) = by_id.get(cur) {
                if !name.is_empty() {
                    parts.push(*name);
                }
                cursor = parent.as_deref();
            } else {
                break;
            }
        }
        parts.reverse();
        if !parts.is_empty() {
            paths.insert(gid.clone(), parts.join(" / "));
        }
    }
    paths
}

fn affected_resource_ids_for_monitors(
    monitor_ids: &HashSet<String>,
    shown_resources: &[&Value],
    monitors_in_group: &HashMap<String, Vec<String>>,
) -> Vec<String> {
    let mut out = Vec::new();
    for res in shown_resources {
        let Some(res_id) = extract_id_string(res.get("_id")) else {
            continue;
        };
        let matches_direct = extract_id_string(res.get("monitorId"))
            .or_else(|| {
                res.get("monitor")
                    .and_then(|m| extract_id_string(m.get("_id")))
            })
            .is_some_and(|mid| monitor_ids.contains(&mid));
        let matches_group = extract_id_string(res.get("monitorGroupId")).is_some_and(|gid| {
            monitors_in_group
                .get(&gid)
                .is_some_and(|mids| mids.iter().any(|mid| monitor_ids.contains(mid)))
        });
        if matches_direct || matches_group {
            out.push(res_id);
        }
    }
    out
}

/// Cuts down a full `shown_overview` payload into Node's documented `StatusPageSummary`
/// shape (`StatusPageSummaryBuilder.fromOverview` + `StatusPageSummaryUtil.toJSON`).
pub fn build_status_page_summary_from_overview(overview: &Value) -> Value {
    let monitor_statuses = overview
        .get("monitorStatuses")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let status_by_id: HashMap<String, &Value> = monitor_statuses
        .iter()
        .filter_map(|s| extract_id_string(s.get("_id")).map(|sid| (sid, s)))
        .collect();

    let not_monitored: HashSet<String> = overview
        .get("notMonitoredResourceIds")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| extract_id_string(Some(v)))
                .collect()
        })
        .unwrap_or_default();

    let group_current_statuses: HashMap<String, String> = overview
        .get("monitorGroupCurrentStatuses")
        .and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| extract_id_string(Some(v)).map(|sid| (k.clone(), sid)))
                .collect()
        })
        .unwrap_or_default();

    let monitors_in_group: HashMap<String, Vec<String>> = overview
        .get("monitorsInGroup")
        .and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .map(|(k, v)| {
                    let ids = v
                        .as_array()
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|e| extract_id_string(Some(e)))
                                .collect()
                        })
                        .unwrap_or_default();
                    (k.clone(), ids)
                })
                .collect()
        })
        .unwrap_or_default();

    let groups = overview
        .get("resourceGroups")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let group_paths = build_group_paths(groups);

    let all_resources = overview
        .get("statusPageResources")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let shown_resources: Vec<&Value> = all_resources
        .iter()
        .filter(|r| {
            extract_id_string(r.get("_id")).is_some()
                && (extract_id_string(r.get("monitorId")).is_some()
                    || r.get("monitor").is_some_and(|m| !m.is_null())
                    || extract_id_string(r.get("monitorGroupId")).is_some())
        })
        .collect();

    let maint_states_by_id: HashMap<String, &Value> = overview
        .get("scheduledMaintenanceStates")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|s| extract_id_string(s.get("_id")).map(|sid| (sid, s)))
                .collect()
        })
        .unwrap_or_default();

    let mut ongoing_maint = Vec::new();
    let mut upcoming_maint = Vec::new();
    let mut under_maintenance_resource_ids: HashSet<String> = HashSet::new();

    for ev in overview
        .get("scheduledMaintenanceEvents")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(ev_id) = extract_id_string(ev.get("_id")) else {
            continue;
        };
        let state_id =
            extract_id_string(ev.get("currentScheduledMaintenanceStateId")).or_else(|| {
                ev.get("currentScheduledMaintenanceState")
                    .and_then(|s| extract_id_string(s.get("_id")))
            });
        let state_row = state_id
            .as_deref()
            .and_then(|sid| maint_states_by_id.get(sid))
            .copied();
        let is_resolved = state_row
            .and_then(|s| s.get("isResolvedState").and_then(Value::as_bool))
            .unwrap_or(false)
            || state_row
                .and_then(|s| s.get("isEndedState").and_then(Value::as_bool))
                .unwrap_or(false);
        if is_resolved {
            continue;
        }
        let is_ongoing = state_row
            .and_then(|s| s.get("isOngoingState").and_then(Value::as_bool))
            .unwrap_or(false);
        let state_name = state_row
            .and_then(|s| s.get("name").and_then(Value::as_str))
            .or_else(|| {
                ev.get("currentScheduledMaintenanceState")
                    .and_then(|s| s.get("name").and_then(Value::as_str))
            })
            .map(ToString::to_string);
        let ev_monitors: HashSet<String> = ev
            .get("monitors")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| {
                        extract_id_string(m.get("_id")).or_else(|| extract_id_string(Some(m)))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let affected =
            affected_resource_ids_for_monitors(&ev_monitors, &shown_resources, &monitors_in_group);
        if is_ongoing {
            for rid in &affected {
                under_maintenance_resource_ids.insert(rid.clone());
            }
        }
        let entry = json!({
            "id": ev_id,
            "title": ev.get("title").and_then(Value::as_str).unwrap_or(""),
            "startsAt": extract_datetime_string(ev.get("startsAt")),
            "endsAt": extract_datetime_string(ev.get("endsAt")),
            "state": state_name,
            "affectedResourceIds": affected,
        });
        if is_ongoing {
            ongoing_maint.push(entry);
        } else {
            upcoming_maint.push(entry);
        }
    }

    let summary_resources: Vec<Value> = shown_resources
        .iter()
        .filter_map(|res| {
            let rid = extract_id_string(res.get("_id"))?;
            let name = res
                .get("displayName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    res.get("monitor")
                        .and_then(|m| m.get("name").and_then(Value::as_str))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or("")
                .to_string();
            let group_name = extract_id_string(res.get("statusPageGroupId"))
                .and_then(|gid| group_paths.get(&gid).cloned());
            let is_monitored = !not_monitored.contains(&rid);
            let show_current_status = res
                .get("showCurrentStatus")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let current_status = if !is_monitored || !show_current_status {
                Value::Null
            } else {
                let status_id = res
                    .get("monitor")
                    .and_then(|m| extract_id_string(m.get("currentMonitorStatusId")))
                    .or_else(|| {
                        extract_id_string(res.get("monitorGroupId"))
                            .and_then(|gid| group_current_statuses.get(&gid).cloned())
                    });
                status_id
                    .as_deref()
                    .and_then(|sid| status_by_id.get(sid))
                    .and_then(|s| summary_status_json(s))
                    .unwrap_or_else(|| {
                        json!({
                            "name": "Operational",
                            "color": "#2ab57d",
                            "isOperational": true,
                        })
                    })
            };
            Some(json!({
                "id": rid,
                "name": name,
                "groupName": group_name,
                "currentStatus": current_status,
                "isMonitored": is_monitored,
                "isUnderMaintenance": under_maintenance_resource_ids.contains(&rid),
            }))
        })
        .collect();

    let incident_list_mode = overview
        .get("incidentListMode")
        .and_then(Value::as_str)
        .unwrap_or("incidents");
    let source_list = if incident_list_mode == "episodes" {
        overview.get("activeEpisodes").and_then(Value::as_array)
    } else {
        overview.get("activeIncidents").and_then(Value::as_array)
    };
    let active_incidents: Vec<Value> = source_list
        .into_iter()
        .flatten()
        .filter_map(|inc| {
            let iid = extract_id_string(inc.get("_id"))?;
            let state_obj = inc.get("currentIncidentState");
            if state_obj
                .and_then(|s| s.get("isResolvedState").and_then(Value::as_bool))
                .unwrap_or(false)
            {
                return None;
            }
            let state_name = state_obj
                .and_then(|s| s.get("name").and_then(Value::as_str))
                .map(ToString::to_string);
            let severity_name = inc
                .get("incidentSeverity")
                .and_then(|s| s.get("name").and_then(Value::as_str))
                .map(ToString::to_string);
            let inc_monitors: HashSet<String> = inc
                .get("monitors")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| {
                            extract_id_string(m.get("_id")).or_else(|| extract_id_string(Some(m)))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let affected = affected_resource_ids_for_monitors(
                &inc_monitors,
                &shown_resources,
                &monitors_in_group,
            );
            Some(json!({
                "id": iid,
                "title": inc.get("title").and_then(Value::as_str).unwrap_or(""),
                "declaredAt": extract_datetime_string(inc.get("declaredAt"))
                    .or_else(|| extract_datetime_string(inc.get("createdAt"))),
                "state": state_name,
                "severity": severity_name,
                "affectedResourceIds": affected,
            }))
        })
        .collect();

    let overall_status = overview
        .get("overallStatus")
        .filter(|v| !v.is_null())
        .and_then(summary_status_json)
        .unwrap_or(Value::Null);

    json!({
        "overallStatus": overall_status,
        "resources": summary_resources,
        "activeIncidents": active_incidents,
        "ongoingScheduledMaintenance": ongoing_maint,
        "upcomingScheduledMaintenance": upcoming_maint,
    })
}

/// `GET|POST /status-page/summary/:statusPageIdOrDomain` (PostgreSQL full payload).
pub(crate) async fn summary(
    state: &PlatformDomainState,
    method: &Method,
    headers: &RequestHeaders,
    id_or_domain: &str,
) -> Result<Response, PlatformError> {
    let page = readable_page(state, headers, id_or_domain).await?;
    let overview_payload = shown_overview(state, page.id, None).await?;
    let summary_payload = build_status_page_summary_from_overview(&overview_payload);
    Ok(status_page_json(
        method,
        headers,
        page.is_open_to_everyone,
        &summary_payload,
    ))
}

/// Computes `(status_name, status_color)` for the status page SVG badge from the
/// PostgreSQL content engine, applying all group status aggregation rules and
/// `Not monitored` / `Not monitored yet` fallbacks.
pub(crate) async fn badge_status(
    state: &PlatformDomainState,
    page_id: Uuid,
) -> Result<(String, String), PlatformError> {
    let overview_payload = shown_overview(state, page_id, None).await?;
    let resources = overview_payload
        .get("statusPageResources")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let not_monitored = overview_payload
        .get("notMonitoredResourceIds")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let not_monitored_yet = overview_payload
        .get("notMonitoredYetResourceIds")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    if !resources.is_empty() && not_monitored >= resources.len() {
        let label = if not_monitored_yet >= resources.len() {
            "Not monitored yet"
        } else {
            "Not monitored"
        };
        return Ok((label.to_string(), "#6b7280".to_string()));
    }
    if let Some(overall) = overview_payload
        .get("overallStatus")
        .filter(|v| !v.is_null())
    {
        let name = overall
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Unknown")
            .to_string();
        let color =
            extract_color_string(overall.get("color")).unwrap_or_else(|| "#808080".to_string());
        return Ok((name, color));
    }
    Ok(("Unknown".to_string(), "#808080".to_string()))
}

fn round_uptime_precision(pct: f64, precision: Option<&str>) -> f64 {
    let clamped = pct.clamp(0.0, 100.0);
    let factor = match precision.map(str::trim) {
        Some("99%" | "0" | "NO_DECIMAL") => 1.0,
        Some("99.99%" | "2" | "TWO_DECIMAL") => 100.0,
        Some("99.999%" | "3" | "THREE_DECIMAL") => 1000.0,
        _ => 10.0,
    };
    (clamped * factor).round() / factor
}

/// `POST /status-page/uptime/:statusPageId` (PostgreSQL full per-resource and
/// per-group uptime payload over `[start_date, end_date]`).
pub(crate) async fn uptime(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    status_page_id: &str,
    start_date: DateTime<Utc>,
    end_date: DateTime<Utc>,
) -> Result<Value, PlatformError> {
    let page = readable_page(state, headers, status_page_id).await?;
    let overview_payload = shown_overview(state, page.id, None).await?;

    let monitor_statuses = overview_payload
        .get("monitorStatuses")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let status_by_id: HashMap<String, &Value> = monitor_statuses
        .iter()
        .filter_map(|s| extract_id_string(s.get("_id")).map(|sid| (sid, s)))
        .collect();
    let not_monitored: HashSet<String> = overview_payload
        .get("notMonitoredResourceIds")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| extract_id_string(Some(v)))
                .collect()
        })
        .unwrap_or_default();
    let group_current_statuses: HashMap<String, String> = overview_payload
        .get("monitorGroupCurrentStatuses")
        .and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| extract_id_string(Some(v)).map(|sid| (k.clone(), sid)))
                .collect()
        })
        .unwrap_or_default();

    let all_resources = overview_payload
        .get("statusPageResources")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let resource_groups = overview_payload
        .get("resourceGroups")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    // Collect downtime status IDs and compute uptime over the requested window.
    let mut ranked_status_ids: Vec<Uuid> = Vec::new();
    for s in monitor_statuses {
        if let Some(uid) = extract_id_string(s.get("_id")).and_then(|id| Uuid::parse_str(&id).ok())
        {
            ranked_status_ids.push(uid);
        }
    }
    let mut downtime_status_ids: HashSet<Uuid> = overview_payload
        .get("statusPage")
        .and_then(|sp| sp.get("downtimeMonitorStatuses"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|s| {
                    extract_id_string(s.get("_id")).or_else(|| extract_id_string(Some(s)))
                })
                .filter_map(|id| Uuid::parse_str(&id).ok())
                .collect()
        })
        .unwrap_or_default();
    if downtime_status_ids.is_empty() {
        for s in monitor_statuses {
            if s.get("isOperationalState").and_then(Value::as_bool) != Some(true) {
                if let Some(uid) =
                    extract_id_string(s.get("_id")).and_then(|id| Uuid::parse_str(&id).ok())
                {
                    downtime_status_ids.insert(uid);
                }
            }
        }
    }

    let monitors_in_group_raw: HashMap<Uuid, Vec<Uuid>> = overview_payload
        .get("monitorsInGroup")
        .and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| {
                    let gid = Uuid::parse_str(k).ok()?;
                    let mids = v
                        .as_array()
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|e| extract_id_string(Some(e)))
                                .filter_map(|s| Uuid::parse_str(&s).ok())
                                .collect()
                        })
                        .unwrap_or_default();
                    Some((gid, mids))
                })
                .collect()
        })
        .unwrap_or_default();

    let mut monitors_to_measure: Vec<Uuid> = Vec::new();
    let mut seen_monitors = HashSet::new();
    let mut groups_to_measure: Vec<(Uuid, Vec<Uuid>)> = Vec::new();
    let mut merged_group_ids: HashSet<Uuid> = HashSet::new();

    for res in all_resources {
        if let Some(mid) = extract_id_string(res.get("monitorId"))
            .or_else(|| {
                res.get("monitor")
                    .and_then(|m| extract_id_string(m.get("_id")))
            })
            .and_then(|s| Uuid::parse_str(&s).ok())
        {
            if seen_monitors.insert(mid) {
                monitors_to_measure.push(mid);
            }
        }
        if let Some(gid) =
            extract_id_string(res.get("monitorGroupId")).and_then(|s| Uuid::parse_str(&s).ok())
        {
            let members = monitors_in_group_raw.get(&gid).cloned().unwrap_or_default();
            for mid in &members {
                if seen_monitors.insert(*mid) {
                    monitors_to_measure.push(*mid);
                }
            }
            if merged_group_ids.insert(gid) {
                groups_to_measure.push((gid, members));
            }
        }
    }

    let mut monitor_uptime_pct: HashMap<String, f64> = HashMap::new();
    let mut group_uptime_pct: HashMap<String, f64> = HashMap::new();

    if let Some(pool) = state.store.pg_pool() {
        let hist = compute_uptime_history(
            pool,
            &monitors_to_measure,
            &groups_to_measure,
            &merged_group_ids,
            &ranked_status_ids,
            &downtime_status_ids,
            start_date,
            end_date,
            None,
        )
        .await?;

        if let Some(monitors) = hist
            .uptime_daily_aggregate
            .get("monitors")
            .and_then(Value::as_array)
        {
            for m in monitors {
                let Some(mid) = m.get("monitorId").and_then(Value::as_str) else {
                    continue;
                };
                let (mut total_s, mut down_s) = (0.0f64, 0.0f64);
                for day in m
                    .get("days")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    total_s += day
                        .get("totalSeconds")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    down_s += day
                        .get("downtimeSeconds")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                }
                let pct = if total_s > 0.0 {
                    ((total_s - down_s) / total_s) * 100.0
                } else {
                    100.0
                };
                monitor_uptime_pct.insert(mid.to_string(), pct.clamp(0.0, 100.0));
            }
        }
        if let Some(merged) = hist.monitor_group_merged_downtime.as_object() {
            for (gid, totals) in merged {
                let total_s = totals
                    .get("totalSeconds")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let down_s = totals
                    .get("downtimeSeconds")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let pct = if total_s > 0.0 {
                    ((total_s - down_s) / total_s) * 100.0
                } else {
                    100.0
                };
                group_uptime_pct.insert(gid.clone(), pct.clamp(0.0, 100.0));
            }
        }
    }

    let build_resource_uptime = |res: &Value| -> Option<Value> {
        let rid = extract_id_string(res.get("_id"))?;
        let mon_id = extract_id_string(res.get("monitorId")).or_else(|| {
            res.get("monitor")
                .and_then(|m| extract_id_string(m.get("_id")))
        });
        let mg_id = extract_id_string(res.get("monitorGroupId"));
        if mon_id.is_none() && mg_id.is_none() {
            return None;
        }
        let name = res
            .get("displayName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                res.get("monitor")
                    .and_then(|m| m.get("name").and_then(Value::as_str))
            })
            .unwrap_or("")
            .to_string();
        let is_monitored = !not_monitored.contains(&rid);
        let show_current_status = res
            .get("showCurrentStatus")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let current_status = if !is_monitored || !show_current_status {
            Value::Null
        } else {
            let status_id = res
                .get("monitor")
                .and_then(|m| extract_id_string(m.get("currentMonitorStatusId")))
                .or_else(|| {
                    mg_id
                        .as_deref()
                        .and_then(|g| group_current_statuses.get(g).cloned())
                });
            status_id
                .as_deref()
                .and_then(|sid| status_by_id.get(sid))
                .cloned()
                .cloned()
                .unwrap_or_else(|| {
                    json!({
                        "name": "Operational",
                        "color": { "_type": "Color", "value": "#2ab57d" },
                        "isOperationalState": true,
                    })
                })
        };
        let show_uptime = res
            .get("showUptimePercent")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let precision = res.get("uptimePercentPrecision").and_then(Value::as_str);
        let uptime_percent = if show_uptime && is_monitored {
            let raw_pct = mon_id
                .as_deref()
                .and_then(|mid| monitor_uptime_pct.get(mid).copied())
                .or_else(|| {
                    mg_id
                        .as_deref()
                        .and_then(|gid| group_uptime_pct.get(gid).copied())
                })
                .unwrap_or(100.0);
            json!(round_uptime_precision(raw_pct, precision))
        } else {
            Value::Null
        };
        Some(json!({
            "statusPageResourceId": rid,
            "statusPageResourceName": name,
            "uptimePercent": uptime_percent,
            "currentStatus": current_status,
            "isMonitored": is_monitored,
        }))
    };

    let ungrouped: Vec<Value> = all_resources
        .iter()
        .filter(|r| extract_id_string(r.get("statusPageGroupId")).is_none())
        .filter_map(build_resource_uptime)
        .collect();

    let mut group_uptimes = Vec::new();
    for g in resource_groups {
        let Some(gid) = extract_id_string(g.get("_id")) else {
            continue;
        };
        let g_resources: Vec<Value> = all_resources
            .iter()
            .filter(|r| {
                extract_id_string(r.get("statusPageGroupId")).as_deref() == Some(gid.as_str())
            })
            .filter_map(build_resource_uptime)
            .collect();
        let pcts: Vec<f64> = g_resources
            .iter()
            .filter_map(|r| r.get("uptimePercent").and_then(Value::as_f64))
            .collect();
        let show_uptime = g
            .get("showUptimePercent")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let precision = g.get("uptimePercentPrecision").and_then(Value::as_str);
        let g_uptime_pct = if show_uptime && !pcts.is_empty() {
            let avg = pcts.iter().sum::<f64>() / (pcts.len() as f64);
            json!(round_uptime_precision(avg, precision))
        } else {
            Value::Null
        };
        let is_monitored = g_resources.is_empty()
            || g_resources
                .iter()
                .any(|r| r.get("isMonitored").and_then(Value::as_bool) == Some(true));
        group_uptimes.push(json!({
            "statusPageGroupId": gid,
            "parentStatusPageGroupId": extract_id_string(g.get("parentStatusPageGroupId")),
            "statusPageGroupName": g.get("name").and_then(Value::as_str),
            "uptimePercent": g_uptime_pct,
            "statusPageResourceUptimes": g_resources,
            "currentStatus": Value::Null,
            "isMonitored": is_monitored,
        }));
    }

    Ok(json!({
        "statusPageResourceUptimes": ungrouped,
        "groupUptimes": group_uptimes,
        "startDate": start_date.to_rfc3339(),
        "endDate": end_date.to_rfc3339(),
    }))
}

/// `GET|POST /status-page/overview/:statusPageIdOrDomain` (PostgreSQL full payload).
pub(crate) async fn overview(
    state: &PlatformDomainState,
    method: &Method,
    headers: &RequestHeaders,
    id_or_domain: &str,
    query: &OverviewQuery,
    body: &Bytes,
) -> Result<Response, PlatformError> {
    let page = readable_page(state, headers, id_or_domain).await?;
    let tz = extract_overview_timezone(query, body);
    let payload = shown_overview(state, page.id, tz.as_deref()).await?;
    Ok(status_page_json(
        method,
        headers,
        page.is_open_to_everyone,
        &payload,
    ))
}

/// `GET|POST /status-page/incidents/:statusPageIdOrDomain` (PostgreSQL full payload).
pub(crate) async fn incidents(
    state: &PlatformDomainState,
    method: &Method,
    headers: &RequestHeaders,
    id_or_domain: &str,
    incident_id: Option<&str>,
    category: Option<&str>,
) -> Result<Response, PlatformError> {
    let page = readable_page(state, headers, id_or_domain).await?;
    let payload = shown_incidents(state, page.id, incident_id, category).await?;
    Ok(status_page_json(
        method,
        headers,
        page.is_open_to_everyone,
        &payload,
    ))
}

/// `GET|POST /status-page/episodes/:statusPageIdOrDomain` (PostgreSQL full payload).
pub(crate) async fn episodes(
    state: &PlatformDomainState,
    method: &Method,
    headers: &RequestHeaders,
    id_or_domain: &str,
    episode_id: Option<&str>,
) -> Result<Response, PlatformError> {
    let page = readable_page(state, headers, id_or_domain).await?;
    let payload = shown_episodes(state, page.id, episode_id).await?;
    Ok(status_page_json(
        method,
        headers,
        page.is_open_to_everyone,
        &payload,
    ))
}

/// `GET|POST /status-page/scheduled-maintenance-events/:statusPageIdOrDomain` (PostgreSQL full payload).
pub(crate) async fn maintenances(
    state: &PlatformDomainState,
    method: &Method,
    headers: &RequestHeaders,
    id_or_domain: &str,
    maintenance_id: Option<&str>,
) -> Result<Response, PlatformError> {
    let page = readable_page(state, headers, id_or_domain).await?;
    let payload = shown_scheduled_maintenance_events(state, page.id, maintenance_id).await?;
    Ok(status_page_json(
        method,
        headers,
        page.is_open_to_everyone,
        &payload,
    ))
}

// ============================================================================
// Incident Attachment Routes (3 routes replacing INCIDENT_ATTACHMENTS_NOT_SERVED)
// ============================================================================

async fn page_monitor_ids_for_attachment(
    state: &PlatformDomainState,
    page_id: Uuid,
) -> Result<Vec<Uuid>, PlatformError> {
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
    Ok(monitors_on_page(&resources, &groups))
}

async fn load_project_owned_attached_file(
    state: &PlatformDomainState,
    attachments: Option<&Value>,
    file_id: &str,
    project_id: &str,
) -> Result<Option<crate::state::StoredFile>, PlatformError> {
    let target_lower = file_id.to_ascii_lowercase();
    let is_attached = attachments.and_then(Value::as_array).is_some_and(|arr| {
        arr.iter()
            .filter_map(|item| item.get("_id").and_then(Value::as_str))
            .any(|aid| aid.eq_ignore_ascii_case(&target_lower))
    });
    if !is_attached {
        return Ok(None);
    }
    Ok(state.store.get_file(&target_lower).await?.filter(|file| {
        file.project_id
            .as_deref()
            .is_some_and(|owner| owner.eq_ignore_ascii_case(project_id))
    }))
}

/// `GET /status-page/incident-public-note/attachment/{statusPageId}/{incidentId}/{noteId}/{fileId}`.
pub(crate) async fn incident_public_note_attachment(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, incident_id, note_id, file_id)): Path<(String, String, String, String)>,
) -> Result<Response, PlatformError> {
    if ![&status_page_id, &incident_id, &note_id, &file_id]
        .iter()
        .all(|raw| is_uuid(raw))
    {
        return Err(attachment_not_found());
    }
    let page_record = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    if state.store.pg_pool().is_none() {
        return Err(attachment_not_found());
    }
    let (Ok(page_uuid), Ok(inc_uuid), Ok(note_uuid)) = (
        Uuid::parse_str(&page_record.id),
        Uuid::parse_str(&incident_id),
        Uuid::parse_str(&note_id),
    ) else {
        return Err(attachment_not_found());
    };

    let page_row = page_row(&state, page_uuid, &PAGE_ATTACHMENT_SETTINGS)
        .await
        .map_err(|_| attachment_not_found())?;
    let Some(project_uuid) = id(&page_row, "projectId") else {
        return Err(attachment_not_found());
    };
    if !flag(&page_row, "showIncidentsOnStatusPage") {
        return Err(attachment_not_found());
    }
    let page_monitors = page_monitor_ids_for_attachment(&state, page_uuid).await?;
    let only_show_scoped = flag(&page_row, "onlyShowScopedIncidents");
    // Incident must be visible on status page, not private, on page monitors, and in scope.
    let mut inc_read = ContentRead::of(
        &ID_ONLY_INCIDENT,
        vec![
            Filter::Is("_id", inc_uuid),
            Filter::Is("projectId", project_uuid),
            Filter::IsNotTrue("isPrivate"),
            Filter::Flag("isVisibleOnStatusPage", true),
            Filter::IncidentScope {
                status_page_id: page_uuid,
                only_show_scoped,
            },
            Filter::IncidentReach {
                status_page_id: page_uuid,
                monitor_ids: page_monitors,
            },
        ],
        NEWEST_FIRST,
    );
    inc_read.limit = Some(1);
    if state.store.read_content(&inc_read).await?.is_empty() {
        return Err(attachment_not_found());
    }

    // Public note must be published and belong to this incident + project.
    let mut note_read = ContentRead::of(
        &INCIDENT_PUBLIC_NOTE,
        vec![
            Filter::Is("_id", note_uuid),
            Filter::Is("incidentId", inc_uuid),
            Filter::Is("projectId", project_uuid),
            Filter::Flag("isPublished", true),
        ],
        NEWEST_FIRST,
    );
    note_read.limit = Some(1);
    let Some(note_row) = state
        .store
        .read_content(&note_read)
        .await?
        .into_iter()
        .next()
    else {
        return Err(attachment_not_found());
    };

    let file = load_project_owned_attached_file(
        &state,
        note_row.get("attachments"),
        &file_id,
        &project_uuid.to_string(),
    )
    .await?
    .ok_or_else(attachment_not_found)?;
    Ok(attachment_response(&file, &headers))
}

/// `GET /status-page/incident-episode-public-note/attachment/{statusPageId}/{episodeId}/{noteId}/{fileId}`.
pub(crate) async fn incident_episode_public_note_attachment(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, episode_id, note_id, file_id)): Path<(String, String, String, String)>,
) -> Result<Response, PlatformError> {
    if ![&status_page_id, &episode_id, &note_id, &file_id]
        .iter()
        .all(|raw| is_uuid(raw))
    {
        return Err(attachment_not_found());
    }
    let page_record = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    if state.store.pg_pool().is_none() {
        return Err(attachment_not_found());
    }
    let (Ok(page_uuid), Ok(ep_uuid), Ok(note_uuid)) = (
        Uuid::parse_str(&page_record.id),
        Uuid::parse_str(&episode_id),
        Uuid::parse_str(&note_id),
    ) else {
        return Err(attachment_not_found());
    };

    let page_row = page_row(&state, page_uuid, &PAGE_ATTACHMENT_SETTINGS)
        .await
        .map_err(|_| attachment_not_found())?;
    let Some(project_uuid) = id(&page_row, "projectId") else {
        return Err(attachment_not_found());
    };
    if !flag(&page_row, "showEpisodesOnStatusPage") {
        return Err(attachment_not_found());
    }
    let page_monitors = page_monitor_ids_for_attachment(&state, page_uuid).await?;
    if page_monitors.is_empty() {
        return Err(attachment_not_found());
    }
    let only_show_scoped = flag(&page_row, "onlyShowScopedIncidents");

    // Episode must have at least one shown, non-private, in-scope member incident on page monitors.
    let members = state
        .store
        .read_content(&ContentRead::of(
            &EPISODE_MEMBER_SELECT,
            vec![
                Filter::Is("incidentEpisodeId", ep_uuid),
                Filter::Is("projectId", project_uuid),
            ],
            NEWEST_FIRST,
        ))
        .await?;
    let member_inc_ids: Vec<Uuid> = members.iter().filter_map(|m| id(m, "incidentId")).collect();
    if member_inc_ids.is_empty() {
        return Err(attachment_not_found());
    }
    let mut inc_read = ContentRead::of(
        &ID_ONLY_INCIDENT,
        vec![
            Filter::IsAnyOf("_id", member_inc_ids),
            Filter::Is("projectId", project_uuid),
            Filter::IsNotTrue("isPrivate"),
            Filter::Flag("isVisibleOnStatusPage", true),
            Filter::IncidentScope {
                status_page_id: page_uuid,
                only_show_scoped,
            },
            Filter::Pairs {
                join_table: "IncidentMonitor",
                owner: "incidentId",
                other: "monitorId",
                ids: page_monitors,
            },
        ],
        NEWEST_FIRST,
    );
    inc_read.limit = Some(1);
    if state.store.read_content(&inc_read).await?.is_empty() {
        return Err(attachment_not_found());
    }

    // Episode itself must be visible on status page and not private.
    let mut ep_read = ContentRead::of(
        &ID_ONLY_EPISODE,
        vec![
            Filter::Is("_id", ep_uuid),
            Filter::Is("projectId", project_uuid),
            Filter::Flag("isVisibleOnStatusPage", true),
            Filter::IsNotTrue("isPrivate"),
        ],
        NEWEST_FIRST,
    );
    ep_read.limit = Some(1);
    if state.store.read_content(&ep_read).await?.is_empty() {
        return Err(attachment_not_found());
    }

    // Public note must be published and belong to this episode + project.
    let mut note_read = ContentRead::of(
        &EPISODE_PUBLIC_NOTE,
        vec![
            Filter::Is("_id", note_uuid),
            Filter::Is("incidentEpisodeId", ep_uuid),
            Filter::Is("projectId", project_uuid),
            Filter::Flag("isPublished", true),
        ],
        NEWEST_FIRST,
    );
    note_read.limit = Some(1);
    let Some(note_row) = state
        .store
        .read_content(&note_read)
        .await?
        .into_iter()
        .next()
    else {
        return Err(attachment_not_found());
    };

    let file = load_project_owned_attached_file(
        &state,
        note_row.get("attachments"),
        &file_id,
        &project_uuid.to_string(),
    )
    .await?
    .ok_or_else(attachment_not_found)?;
    Ok(attachment_response(&file, &headers))
}

/// `GET /status-page/incident/postmortem/attachment/{statusPageId}/{incidentId}/{fileId}`.
pub(crate) async fn incident_postmortem_attachment(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, incident_id, file_id)): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    if ![&status_page_id, &incident_id, &file_id]
        .iter()
        .all(|raw| is_uuid(raw))
    {
        return Err(attachment_not_found());
    }
    let page_record = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    if state.store.pg_pool().is_none() {
        return Err(attachment_not_found());
    }
    let (Ok(page_uuid), Ok(inc_uuid)) = (
        Uuid::parse_str(&page_record.id),
        Uuid::parse_str(&incident_id),
    ) else {
        return Err(attachment_not_found());
    };

    let page_row = page_row(&state, page_uuid, &PAGE_ATTACHMENT_SETTINGS)
        .await
        .map_err(|_| attachment_not_found())?;
    let Some(project_uuid) = id(&page_row, "projectId") else {
        return Err(attachment_not_found());
    };
    if !flag(&page_row, "showIncidentsOnStatusPage") {
        return Err(attachment_not_found());
    }
    let page_monitors = page_monitor_ids_for_attachment(&state, page_uuid).await?;
    let only_show_scoped = flag(&page_row, "onlyShowScopedIncidents");

    // Incident must be visible, not private, on page monitors, in scope, AND showPostmortemOnStatusPage = true.
    let mut inc_read = ContentRead::of(
        &SHOWN_INCIDENT,
        vec![
            Filter::Is("_id", inc_uuid),
            Filter::Is("projectId", project_uuid),
            Filter::IsNotTrue("isPrivate"),
            Filter::Flag("isVisibleOnStatusPage", true),
            Filter::Flag("showPostmortemOnStatusPage", true),
            Filter::IncidentScope {
                status_page_id: page_uuid,
                only_show_scoped,
            },
            Filter::IncidentReach {
                status_page_id: page_uuid,
                monitor_ids: page_monitors,
            },
        ],
        NEWEST_FIRST,
    );
    inc_read.limit = Some(1);
    let Some(inc_row) = state
        .store
        .read_content(&inc_read)
        .await?
        .into_iter()
        .next()
    else {
        return Err(attachment_not_found());
    };

    let file = load_project_owned_attached_file(
        &state,
        inc_row.get("postmortemAttachments"),
        &file_id,
        &project_uuid.to_string(),
    )
    .await?
    .ok_or_else(attachment_not_found)?;
    Ok(attachment_response(&file, &headers))
}

// ============================================================================
// StatusPageGroupStatusAggregationUtil (Node parity for overallStatus)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GroupStatusAggregation {
    WorstStatus,
    PartialOutage,
    Threshold,
    BestStatus,
}

fn parse_group_status_aggregation(raw: Option<&Value>) -> GroupStatusAggregation {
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

fn resolve_offline_threshold_percent(raw: Option<&Value>) -> usize {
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

fn status_priority(status: &NodeRow) -> f64 {
    number(status, "priority")
        .filter(|p| p.is_finite())
        .unwrap_or(0.0)
}

fn compare_status_severity(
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

fn min_offline_priority(monitor_statuses: &[NodeRow]) -> Option<f64> {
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

fn is_offline_status(status: &NodeRow, monitor_statuses: &[NodeRow]) -> bool {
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

fn resolve_partial_outage_status<'a>(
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

fn aggregate_monitor_statuses<'a>(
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

fn compute_overall_status_for_page<'a>(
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

    let group_by_id: HashMap<Uuid, &'a NodeRow> = resource_groups
        .iter()
        .filter_map(|g| id(g, "_id").map(|gid| (gid, g)))
        .collect();

    let mut children_by_parent: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    let mut root_group_ids: Vec<Uuid> = Vec::new();
    for g in resource_groups {
        let Some(gid) = id(g, "_id") else {
            continue;
        };
        match id(g, "parentStatusPageGroupId") {
            Some(pid) if pid != gid && group_by_id.contains_key(&pid) => {
                children_by_parent.entry(pid).or_default().push(gid);
            }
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

    let mut direct_by_group: HashMap<Uuid, Vec<&'a NodeRow>> = HashMap::new();
    let mut top_level_statuses: Vec<&'a NodeRow> = Vec::new();

    for res in resources {
        if not_monitored_set.contains(text(res, "_id")) {
            continue;
        }
        let Some(status) = resolve_res_status(res) else {
            continue;
        };
        match id(res, "statusPageGroupId") {
            Some(gid) if group_by_id.contains_key(&gid) => {
                direct_by_group.entry(gid).or_default().push(status);
            }
            _ => top_level_statuses.push(status),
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
    let mut memo: HashMap<Uuid, Option<&'a NodeRow>> = HashMap::new();
    let mut visiting: HashSet<Uuid> = HashSet::new();
    for root_gid in root_group_ids {
        if let Some(group_status) = compute_group(root_gid, &eval_ctx, &mut memo, &mut visiting) {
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
mod group_aggregation_tests {
    use super::*;

    fn status_row(id: Uuid, name: &str, priority: i64, op: bool, off: bool) -> NodeRow {
        let mut r = NodeRow::new();
        r.insert("_id".to_string(), Value::String(id.to_string()));
        r.insert("name".to_string(), Value::String(name.to_string()));
        r.insert("priority".to_string(), json!(priority));
        r.insert("isOperationalState".to_string(), Value::Bool(op));
        r.insert("isOfflineState".to_string(), Value::Bool(off));
        r.insert("isArchived".to_string(), Value::Bool(false));
        r
    }

    fn group_row(
        id: Uuid,
        parent: Option<Uuid>,
        aggregation: &str,
        threshold: Option<i64>,
    ) -> NodeRow {
        let mut r = NodeRow::new();
        r.insert("_id".to_string(), Value::String(id.to_string()));
        if let Some(p) = parent {
            r.insert(
                "parentStatusPageGroupId".to_string(),
                Value::String(p.to_string()),
            );
        }
        r.insert(
            "statusAggregation".to_string(),
            Value::String(aggregation.to_string()),
        );
        if let Some(t) = threshold {
            r.insert("offlineThresholdPercent".to_string(), json!(t));
        }
        r
    }

    fn resource_row(res_id: Uuid, group_id: Option<Uuid>, status_id: Uuid) -> NodeRow {
        let mut mon = Map::new();
        mon.insert(
            "currentMonitorStatusId".to_string(),
            Value::String(status_id.to_string()),
        );
        let mut r = NodeRow::new();
        r.insert("_id".to_string(), Value::String(res_id.to_string()));
        if let Some(gid) = group_id {
            r.insert(
                "statusPageGroupId".to_string(),
                Value::String(gid.to_string()),
            );
        }
        r.insert("monitor".to_string(), Value::Object(mon));
        r
    }

    #[test]
    fn honors_best_partial_threshold_and_all_unmonitored_rules() {
        let op_id = Uuid::new_v4();
        let deg_id = Uuid::new_v4();
        let off_id = Uuid::new_v4();
        let statuses = vec![
            status_row(op_id, "Operational", 1, true, false),
            status_row(deg_id, "Degraded", 2, false, false),
            status_row(off_id, "Offline", 3, false, true),
        ];
        let by_id: HashMap<Uuid, &NodeRow> = statuses
            .iter()
            .filter_map(|s| id(s, "_id").map(|sid| (sid, s)))
            .collect();
        let empty_group_map = HashMap::new();

        // 1. Best Status: 1 operational + 1 offline => Operational.
        let best_gid = Uuid::new_v4();
        let best_groups = vec![group_row(best_gid, None, "Best Status", None)];
        let best_res = vec![
            resource_row(Uuid::new_v4(), Some(best_gid), op_id),
            resource_row(Uuid::new_v4(), Some(best_gid), off_id),
        ];
        let res = compute_overall_status_for_page(
            &best_groups,
            &best_res,
            &statuses,
            &by_id,
            &empty_group_map,
            &HashSet::new(),
        );
        assert_eq!(res.and_then(|r| id(r, "_id")), Some(op_id));

        // 2. Threshold 50%: 1 of 3 offline (33%) => Degraded; 2 of 3 offline (66%) => Offline.
        let thresh_gid = Uuid::new_v4();
        let thresh_groups = vec![group_row(thresh_gid, None, "Threshold", Some(50))];
        let below = vec![
            resource_row(Uuid::new_v4(), Some(thresh_gid), op_id),
            resource_row(Uuid::new_v4(), Some(thresh_gid), op_id),
            resource_row(Uuid::new_v4(), Some(thresh_gid), off_id),
        ];
        let res_below = compute_overall_status_for_page(
            &thresh_groups,
            &below,
            &statuses,
            &by_id,
            &empty_group_map,
            &HashSet::new(),
        );
        assert_eq!(res_below.and_then(|r| id(r, "_id")), Some(deg_id));

        let above = vec![
            resource_row(Uuid::new_v4(), Some(thresh_gid), op_id),
            resource_row(Uuid::new_v4(), Some(thresh_gid), off_id),
            resource_row(Uuid::new_v4(), Some(thresh_gid), off_id),
        ];
        let res_above = compute_overall_status_for_page(
            &thresh_groups,
            &above,
            &statuses,
            &by_id,
            &empty_group_map,
            &HashSet::new(),
        );
        assert_eq!(res_above.and_then(|r| id(r, "_id")), Some(off_id));

        // 3. All resources unmonitored => None (null), never Operational.
        let r1 = Uuid::new_v4();
        let unmon_res = vec![resource_row(r1, None, op_id)];
        let r1_s = r1.to_string();
        let mut not_mon = HashSet::new();
        not_mon.insert(r1_s.as_str());
        let res_unmon = compute_overall_status_for_page(
            &[],
            &unmon_res,
            &statuses,
            &by_id,
            &empty_group_map,
            &not_mon,
        );
        assert!(res_unmon.is_none());
    }
}
