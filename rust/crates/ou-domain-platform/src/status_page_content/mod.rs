//! What a status page shows, read from Node's tables as Node's
//! `StatusPageAPI` reads it (#14031): overview, every list a page's tabs read,
//! each item of them, and the three incident attachment routes, after the
//! reader's access is checked.
//!
//! A GET of a page open to everyone carries Node's public Cache-Control
//! and an ETag of what it answers, and a reader holding that ETag is
//! answered 304; any other answer, and every POST, is not kept.

mod handlers;
mod helpers;
mod hiding_writes;
mod lists;
mod overview;
mod shared_reads;
mod uptime;

pub use handlers::*;
pub(crate) use helpers::*;
pub use hiding_writes::announce_writes;
pub(crate) use lists::*;
pub(crate) use overview::*;
use shared_reads::{shared_answer, shared_overview};
pub use shared_reads::{StatusPageGenerations, StatusPageReads};
pub(crate) use uptime::uptime;

use crate::node_rows::{Order, Related, Selection};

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
pub(super) const EXAMPLE_UUID: &str = "550e8400-e29b-41d4-a716-446655440000";

pub(super) const STARTS_AT_DESC: &[(&str, Order)] = &[("startsAt", Order::Descending)];
pub(super) const STARTS_AT_ASC: &[(&str, Order)] = &[("startsAt", Order::Ascending)];
pub(super) const POSTED_AT_ASC: &[(&str, Order)] = &[("postedAt", Order::Ascending)];
pub(super) const POSTED_AT_DESC: &[(&str, Order)] = &[("postedAt", Order::Descending)];
pub(super) const DECLARED_DESC: &[(&str, Order)] = &[
    ("declaredAt", Order::Descending),
    ("createdAt", Order::Descending),
];

// ============================================================================
// Selections mirroring Node's StatusPageAPI findBy selects
// ============================================================================

pub(super) static PAGE_ANNOUNCEMENT_SETTINGS: Selection = Selection {
    table: "StatusPage",
    columns: &[
        "projectId",
        "showAnnouncementHistoryInDays",
        "showAnnouncementsOnStatusPage",
    ],
    related: &[],
};

pub(super) static PAGE_INCIDENT_SETTINGS: Selection = Selection {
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

pub(super) static PAGE_EPISODE_SETTINGS: Selection = Selection {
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

pub(super) static PAGE_MAINTENANCE_SETTINGS: Selection = Selection {
    table: "StatusPage",
    columns: &[
        "projectId",
        "showScheduledEventHistoryInDays",
        "showScheduledEventLabelsOnStatusPage",
        "showScheduledMaintenanceEventsOnStatusPage",
    ],
    related: &[],
};

pub(super) static ID_ONLY_MONITOR_STATUS: Selection = Selection {
    table: "MonitorStatus",
    columns: &[],
    related: &[],
};

pub(super) static PAGE_OVERVIEW_SETTINGS: Selection = Selection {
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
        "serviceHours",
        "serviceHoursTimezone",
        "serviceHoursHolidayCalendarId",
    ],
    related: &[Related::Many {
        name: "downtimeMonitorStatuses",
        join_table: "StatusPageDownMonitorStatus",
        owner: "statusPageId",
        other: "monitorStatusId",
        selection: &ID_ONLY_MONITOR_STATUS,
    }],
};

pub(super) static PAGE_ATTACHMENT_SETTINGS: Selection = Selection {
    table: "StatusPage",
    columns: &[
        "projectId",
        "showIncidentsOnStatusPage",
        "showEpisodesOnStatusPage",
        "onlyShowScopedIncidents",
    ],
    related: &[],
};

pub(super) static ID_ONLY_MONITOR: Selection = Selection {
    table: "Monitor",
    columns: &[],
    related: &[],
};

pub(super) static ID_ONLY_INCIDENT: Selection = Selection {
    table: "Incident",
    columns: &[],
    related: &[],
};

pub(super) static ID_ONLY_EPISODE: Selection = Selection {
    table: "IncidentEpisode",
    columns: &[],
    related: &[],
};

pub(super) static ATTACHMENT: Selection = Selection {
    table: "File",
    columns: &["name"],
    related: &[],
};

pub(super) static LABEL_SELECT: Selection = Selection {
    table: "Label",
    columns: &["name", "color"],
    related: &[],
};

pub(super) static SHOWN_ANNOUNCEMENT: Selection = Selection {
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

pub(super) static RESOURCE_GROUP: Selection = Selection {
    table: "StatusPageGroup",
    columns: &["name", "viewMode", "rowAxisLabel", "columnAxisLabel"],
    related: &[],
};

pub(super) static OVERVIEW_RESOURCE_GROUP: Selection = Selection {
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

pub(super) static MONITOR_STATUS_SELECT: Selection = Selection {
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

pub(super) static LISTED_RESOURCE_MONITOR: Selection = Selection {
    table: "Monitor",
    columns: &[
        "currentMonitorStatusId",
        "isArchived",
        "disableActiveMonitoring",
    ],
    related: &[],
};

pub(super) static OVERVIEW_RESOURCE_MONITOR: Selection = Selection {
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

/// What a page's lists read of the group and the monitor of a resource.
static LISTED_RESOURCE_PARTS: [Related; 2] = [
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
];

/// A page's resources as its list of announcements reads them.
pub(super) static LISTED_RESOURCE: Selection = Selection {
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
    related: &LISTED_RESOURCE_PARTS,
};

/// A page's resources as its other lists read them, to name what an item affects.
pub(super) static AFFECTED_RESOURCE: Selection = Selection {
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
        "order",
        "uptimePercentPrecision",
    ],
    related: &LISTED_RESOURCE_PARTS,
};

/// A page's resources as the overview reads them.
pub(super) static OVERVIEW_RESOURCE: Selection = Selection {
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

pub(super) static GROUP_MEMBER_MONITOR: Selection = Selection {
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

pub(super) static GROUP_MEMBER: Selection = Selection {
    table: "MonitorGroupResource",
    columns: &["monitorGroupId", "monitorId"],
    related: &[Related::One {
        name: "monitor",
        key: "monitorId",
        selection: &GROUP_MEMBER_MONITOR,
    }],
};

pub(super) static BAR_COLOR_RULE: Selection = Selection {
    table: "StatusPageHistoryChartBarColorRule",
    columns: &[
        "barColor",
        "order",
        "statusPageId",
        "uptimePercentGreaterThanOrEqualTo",
    ],
    related: &[],
};

pub(super) static INCIDENT_SEVERITY_SELECT: Selection = Selection {
    table: "IncidentSeverity",
    columns: &["name", "color"],
    related: &[],
};

pub(super) static INCIDENT_STATE_FULL: Selection = Selection {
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

pub(super) static INCIDENT_STATE_TIMELINE_STATE: Selection = Selection {
    table: "IncidentState",
    columns: &["name", "color", "isCreatedState", "isAcknowledgedState"],
    related: &[],
};

pub(super) static INCIDENT_STATE_CURRENT: Selection = Selection {
    table: "IncidentState",
    columns: &["name", "color", "order"],
    related: &[],
};

pub(super) static INCIDENT_STATE_TIMELINE_BASIC: Selection = Selection {
    table: "IncidentState",
    columns: &["name", "color"],
    related: &[],
};

pub(super) static SHOWN_INCIDENT: Selection = Selection {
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

pub(super) static SHOWN_INCIDENT_WITH_LABELS: Selection = Selection {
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

pub(super) static TIMELINE_INCIDENT: Selection = Selection {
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
pub(super) static TIMELINE_EPISODE: Selection = Selection {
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

pub(super) static INCIDENT_PUBLIC_NOTE: Selection = Selection {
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

pub(super) static MONITOR_STATUS_TIMELINE_STATUS: Selection = Selection {
    table: "MonitorStatus",
    columns: &["name", "color", "priority"],
    related: &[],
};

pub(super) static MONITOR_STATUS_TIMELINE_OVERVIEW: Selection = Selection {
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

pub(super) static INCIDENT_STATE_TIMELINE: Selection = Selection {
    table: "IncidentStateTimeline",
    columns: &["createdAt", "startsAt", "incidentId", "incidentStateId"],
    related: &[Related::One {
        name: "incidentState",
        key: "incidentStateId",
        selection: &INCIDENT_STATE_TIMELINE_STATE,
    }],
};

pub(super) static EPISODE_MEMBER_SELECT: Selection = Selection {
    table: "IncidentEpisodeMember",
    columns: &["incidentEpisodeId", "incidentId"],
    related: &[],
};

pub(super) static SHOWN_EPISODE: Selection = Selection {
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

pub(super) static SHOWN_EPISODE_WITH_LABELS: Selection = Selection {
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

pub(super) static EPISODE_SUMMARY_TITLE: Selection = Selection {
    table: "IncidentEpisode",
    columns: &["title"],
    related: &[],
};

pub(super) static EPISODE_PUBLIC_NOTE: Selection = Selection {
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

pub(super) static EPISODE_STATE_TIMELINE: Selection = Selection {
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

pub(super) static MAINTENANCE_STATE_SELECT: Selection = Selection {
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

pub(super) static SHOWN_MAINTENANCE: Selection = Selection {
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

/// Minimal six-field selection for `timelineScheduledMaintenanceEvents` in the overview
/// (`_id`, `title`, `startsAt`, `endsAt`, `currentScheduledMaintenanceState`, `monitors`),
/// matching Node's `StatusPageAPI.getTimelineScheduledMaintenanceEvents`.
pub(super) static TIMELINE_MAINTENANCE: Selection = Selection {
    table: "ScheduledMaintenance",
    columns: &["title", "endsAt", "startsAt"],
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

pub(super) static SHOWN_MAINTENANCE_WITH_LABELS: Selection = Selection {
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

pub(super) static MAINTENANCE_PUBLIC_NOTE: Selection = Selection {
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

pub(super) static MAINTENANCE_STATE_TIMELINE: Selection = Selection {
    table: "ScheduledMaintenanceStateTimeline",
    columns: &["createdAt", "startsAt", "scheduledMaintenanceId"],
    related: &[Related::One {
        name: "scheduledMaintenanceState",
        key: "scheduledMaintenanceStateId",
        selection: &MAINTENANCE_STATE_SELECT,
    }],
};

#[cfg(test)]
mod group_aggregation_tests {
    use super::*;
    use crate::node_rows::{id, NodeRow};
    use serde_json::{json, Map, Value};
    use std::collections::{HashMap, HashSet};
    use uuid::Uuid;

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
