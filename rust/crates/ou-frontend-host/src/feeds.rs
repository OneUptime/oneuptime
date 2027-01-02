//! Status Page RSS feeds, RFC 5545 scheduled-maintenance `.ics` calendars,
//! and machine-readable `llms.txt` renderers for status pages and public dashboards.
//!
//! Pure, deterministic renderers matching Node's `StatusPageRssFeed`,
//! `StatusPageIncidentGrouping`, `MaintenanceCalendar`, `ICalendar`,
//! `StatusPageMaintenanceCalendarFeed`, `StatusPageAffectedResources`,
//! and `llms.txt` handlers.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use ou_config::escape::escape_xml;
use ou_domain_platform::maintenance_calendar::{
    event_uid,
    maintenance_description_to_plain_text as platform_maintenance_description_to_plain_text,
    product_id, render_maintenance_calendar, MaintenanceCalendarAudience,
    MaintenanceCalendarEventInput, MaintenanceCalendarInput,
};
use sha2::{Digest, Sha256};

use crate::public_pages::{DEFAULT_STATUS_PAGE_DESCRIPTION, DEFAULT_STATUS_PAGE_TITLE};
use crate::spa::DEFAULT_PRODUCT_NAME;

// ============================================================================
// Constants
// ============================================================================

/// Public `Cache-Control` for an open status page's RSS feed (`PUBLIC_STATUS_PAGE_RSS_CACHE_CONTROL`).
pub const PUBLIC_STATUS_PAGE_RSS_CACHE_CONTROL: &str =
    "public, max-age=15, s-maxage=30, stale-while-revalidate=60";

/// `Cache-Control` for a private status page's RSS feed.
pub const PRIVATE_FEED_CACHE_CONTROL: &str = "no-store, no-cache, must-revalidate";

/// `Cache-Control` for status page and public dashboard `llms.txt` documents.
pub const LLMS_TXT_CACHE_CONTROL: &str = "public, max-age=600";

pub use ou_domain_platform::ical_shortlink_import_ops::ICALENDAR_MAX_LINE_OCTETS;
pub use ou_domain_platform::maintenance_calendar::{
    MAINTENANCE_CALENDAR_CALLED_OFF_LINE, MAINTENANCE_CALENDAR_FALLBACK_TITLE,
    MAINTENANCE_CALENDAR_MAX_DESCRIPTION_LENGTH, MAINTENANCE_CALENDAR_MAX_EVENTS,
    MAINTENANCE_CALENDAR_MAX_LISTED_NAMES, MAINTENANCE_CALENDAR_MAX_MARKDOWN_READ,
    MAINTENANCE_CALENDAR_MAX_SUMMARY_LENGTH, MAINTENANCE_CALENDAR_REFRESH_CAVEAT,
    MAINTENANCE_CALENDAR_REFRESH_INTERVAL, MAINTENANCE_CALENDAR_TRUNCATED_NOTE,
};

/// Default filename for a subscribed maintenance calendar (`MAINTENANCE_CALENDAR_FILE_NAME`).
pub const MAINTENANCE_CALENDAR_FILE_NAME: &str = "maintenance.ics";

/// `Cache-Control` max-age in seconds for calendar responses (`CALENDAR_RESPONSE_MAX_AGE_SECONDS`).
pub const MAINTENANCE_CALENDAR_RESPONSE_MAX_AGE_SECONDS: i64 = 300;

/// `Cache-Control` header value for calendar responses.
pub const MAINTENANCE_CALENDAR_CACHE_CONTROL: &str = "private, max-age=300";

/// Default history window in days (`DEFAULT_STATUS_PAGE_HISTORY_IN_DAYS`).
pub const DEFAULT_STATUS_PAGE_HISTORY_IN_DAYS: i64 = 14;

/// Calendar description reason when a status page is private (`STATUS_PAGE_CALENDAR_PRIVATE_REASON`).
pub const STATUS_PAGE_CALENDAR_PRIVATE_REASON: &str =
    "This status page is private, so a calendar app cannot read its events. Sign in to the status page to see them.";

/// Calendar description reason when scheduled maintenance is disabled (`STATUS_PAGE_CALENDAR_NO_MAINTENANCE_REASON`).
pub const STATUS_PAGE_CALENDAR_NO_MAINTENANCE_REASON: &str =
    "This status page does not show scheduled maintenance.";

/// 404 body when a status page does not exist for calendar routes.
pub const STATUS_PAGE_CALENDAR_NOT_FOUND_MESSAGE: &str = "Status Page not found";

/// 404 body when `?event=` is missing, invalid, or not shown on the status page.
pub const STATUS_PAGE_CALENDAR_EVENT_NOT_FOUND_MESSAGE: &str =
    "This maintenance event is not on this status page.";

/// 401 body when `?event=` is requested for a private status page without sign-in.
pub const STATUS_PAGE_CALENDAR_SIGN_IN_MESSAGE: &str =
    "Sign in to this status page to add its events to your calendar.";

// ============================================================================
// Shared ETag, Conditional Request & Date Helpers
// ============================================================================

/// Computes a strong quoted 32-hex-character SHA-256 ETag for an RSS XML document.
pub fn rss_etag(xml: &str) -> String {
    strong_sha256_etag(xml)
}

/// Computes a strong quoted 32-hex-character SHA-256 ETag for an iCalendar body.
pub fn calendar_etag(body: &str) -> String {
    strong_sha256_etag(body)
}

fn strong_sha256_etag(body: &str) -> String {
    let digest: [u8; 32] = Sha256::digest(body.as_bytes()).into();
    let hex_prefix = hex::encode(&digest[..16]);
    format!("\"{hex_prefix}\"")
}

/// Returns `true` if `headers`'s `If-None-Match` matches `etag` under RFC 9110 §13.1.2
/// weak comparison (shared via `ou_http_kit::content_negotiation`).
pub use ou_http_kit::content_negotiation::if_none_match_matches;

/// Formats `date` in RFC 2822 / HTTP-date UTC format (`"Sun, 25 Oct 2026 02:00:00 GMT"`),
/// matching JavaScript's `Date.prototype.toUTCString()`.
pub fn format_rfc2822_utc(date: DateTime<Utc>) -> String {
    date.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

/// The longest history a status page reads, in days: a hundred years, so a number typed for "all of
/// it" stays a date.
pub const MAX_STATUS_PAGE_HISTORY_IN_DAYS: i64 = 36_500;

/// Normalizes a configured history window in days (`getStatusPageHistoryInDays`).
pub fn status_page_history_in_days(configured: Option<i32>) -> i64 {
    match configured {
        Some(days) if days >= 1 => i64::from(days).min(MAX_STATUS_PAGE_HISTORY_IN_DAYS),
        _ => DEFAULT_STATUS_PAGE_HISTORY_IN_DAYS,
    }
}

// ============================================================================
// XML 1.0 Escaping & Status Page RSS Renderer
// ============================================================================

/// How a status page lays out its incidents and episodes (`StatusPageIncidentListMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IncidentDisplayMode {
    /// Neither incidents nor episodes are shown.
    None,
    /// Only individual incidents are shown.
    IncidentsOnly,
    /// Only episodes are shown (without naming individual member incidents).
    EpisodesOnly,
    /// Both incidents and episodes are shown as separate items.
    #[default]
    Separate,
    /// Episodes with shown member incidents replace those incidents with one episode item.
    GroupedByEpisode,
}

impl IncidentDisplayMode {
    /// Derives the display mode from the three `StatusPage` switches (`StatusPageIncidentGrouping.getMode`).
    pub fn from_switches(
        show_incidents: bool,
        show_episodes: bool,
        group_incidents_by_episode: bool,
    ) -> Self {
        match (show_incidents, show_episodes) {
            (true, true) if group_incidents_by_episode => Self::GroupedByEpisode,
            (true, true) => Self::Separate,
            (true, false) => Self::IncidentsOnly,
            (false, true) => Self::EpisodesOnly,
            (false, false) => Self::None,
        }
    }

    /// Whether the page shows incidents (either standalone or folded into episodes).
    pub fn shows_incidents(self) -> bool {
        matches!(
            self,
            Self::IncidentsOnly | Self::Separate | Self::GroupedByEpisode
        )
    }

    /// Whether the page shows episodes.
    pub fn shows_episodes(self) -> bool {
        matches!(
            self,
            Self::EpisodesOnly | Self::Separate | Self::GroupedByEpisode
        )
    }

    /// Whether both incidents and episodes are shown, allowing episodes to name related incidents.
    pub fn links_incidents_and_episodes(self) -> bool {
        self.shows_incidents() && self.shows_episodes()
    }
}

/// An incident item in a status page RSS feed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusPageRssIncident {
    /// Incident identifier.
    pub id: String,
    /// Incident title.
    pub title: String,
    /// Incident description.
    pub description: String,
    /// When the incident was declared (preferred `pubDate`).
    pub declared_at: Option<DateTime<Utc>>,
    /// Creation timestamp (fallback `pubDate`).
    pub created_at: Option<DateTime<Utc>>,
}

/// An incident episode item in a status page RSS feed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusPageRssEpisode {
    /// Episode identifier.
    pub id: String,
    /// Episode title.
    pub title: String,
    /// Episode description.
    pub description: String,
    /// When the episode was declared (preferred `pubDate`).
    pub declared_at: Option<DateTime<Utc>>,
    /// Creation timestamp (fallback `pubDate`).
    pub created_at: Option<DateTime<Utc>>,
    /// Shown member incident IDs belonging to this episode (drives `GroupedByEpisode` folding).
    pub member_incident_ids: Vec<String>,
    /// Titles of shown member incidents to list under `"Related incidents: ..."` when enabled.
    pub related_incident_titles: Vec<String>,
}

/// An announcement item in a status page RSS feed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusPageRssAnnouncement {
    /// Announcement identifier.
    pub id: String,
    /// Announcement title.
    pub title: String,
    /// Announcement description.
    pub description: String,
    /// When the announcement went live (preferred `pubDate`).
    pub show_announcement_at: Option<DateTime<Utc>>,
    /// Creation timestamp (fallback `pubDate`).
    pub created_at: Option<DateTime<Utc>>,
}

/// A scheduled maintenance item in a status page RSS feed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusPageRssMaintenance {
    /// Scheduled maintenance identifier.
    pub id: String,
    /// Event title.
    pub title: String,
    /// Event description.
    pub description: String,
    /// Scheduled window start (preferred `pubDate`).
    pub starts_at: Option<DateTime<Utc>>,
    /// Scheduled window end.
    pub ends_at: Option<DateTime<Utc>>,
    /// Creation timestamp (fallback `pubDate`).
    pub created_at: Option<DateTime<Utc>>,
}

/// Complete data required to render a status page's RSS 2.0 feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusPageRssFeedData {
    /// Status page identifier.
    pub status_page_id: String,
    /// Public status page title.
    pub title: String,
    /// Public status page description.
    pub description: String,
    /// Whether search engines may index the feed (`false` emits `X-Robots-Tag: noindex, nofollow`).
    pub is_search_engine_indexing_enabled: bool,
    /// Whether anyone may read the page (controls public cache headers and ETag/304).
    pub is_open_to_everyone: bool,
    /// Explicit read-access verdict from `hasReadAccess` (when `None`, falls back to
    /// `is_open_to_everyone`). Distinguishes authorized private/allowlisted callers
    /// (`is_open_to_everyone: false, has_read_access: Some(true)`) from unauthorized ones.
    pub has_read_access: Option<bool>,
    /// How incidents and episodes are combined in the feed.
    pub incident_display_mode: IncidentDisplayMode,
    /// Shown incidents.
    pub incidents: Vec<StatusPageRssIncident>,
    /// Shown episodes.
    pub episodes: Vec<StatusPageRssEpisode>,
    /// Shown announcements.
    pub announcements: Vec<StatusPageRssAnnouncement>,
    /// Shown scheduled maintenance events.
    pub scheduled_maintenances: Vec<StatusPageRssMaintenance>,
    /// Optional deterministic build timestamp (e.g. status page `updatedAt` or latest item date).
    pub last_build_date: Option<DateTime<Utc>>,
}

impl Default for StatusPageRssFeedData {
    fn default() -> Self {
        Self {
            status_page_id: String::new(),
            title: String::new(),
            description: String::new(),
            is_search_engine_indexing_enabled: true,
            is_open_to_everyone: true,
            has_read_access: None,
            incident_display_mode: IncidentDisplayMode::Separate,
            incidents: Vec::new(),
            episodes: Vec::new(),
            announcements: Vec::new(),
            scheduled_maintenances: Vec::new(),
            last_build_date: None,
        }
    }
}

impl StatusPageRssFeedData {
    /// Whether the caller has read access to this status page's feed items.
    pub fn can_read(&self) -> bool {
        self.has_read_access.unwrap_or(self.is_open_to_everyone)
    }

    /// Computes a deterministic `lastBuildDate` from `last_build_date` and all items' timestamps,
    /// ensuring identical data yields identical XML and ETags across requests.
    pub fn deterministic_build_date(&self) -> DateTime<Utc> {
        let mut latest = self.last_build_date;
        let mut consider = |dt: Option<DateTime<Utc>>| {
            if let Some(d) = dt {
                latest = Some(match latest {
                    Some(cur) if cur >= d => cur,
                    _ => d,
                });
            }
        };
        for inc in &self.incidents {
            consider(inc.declared_at.or(inc.created_at));
        }
        for ep in &self.episodes {
            consider(ep.declared_at.or(ep.created_at));
        }
        for ann in &self.announcements {
            consider(ann.show_announcement_at.or(ann.created_at));
        }
        for ev in &self.scheduled_maintenances {
            // When it was announced. Its start is days ahead, and a feed that says it was built
            // then looks unchanged to a reader until that day.
            consider(ev.created_at.or(ev.starts_at));
        }
        latest.unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RenderedRssItem {
    title: String,
    description: String,
    link: String,
    date: Option<DateTime<Utc>>,
}

/// Formats a scheduled maintenance window in UTC matching `StatusPageRssFeed.describeWindow`:
/// - Same UTC day: `"Scheduled from Sun, 25 Oct 2026 02:00 to 04:00 UTC."`
/// - Multi-day: `"Scheduled from Sat, 24 Oct 2026 22:00 UTC to Sun, 25 Oct 2026 02:00 UTC."`
/// - Start only: `"Scheduled for Sun, 25 Oct 2026 02:00 UTC."`
/// - No start: `""`
pub fn describe_maintenance_window(
    starts_at: Option<DateTime<Utc>>,
    ends_at: Option<DateTime<Utc>>,
) -> String {
    let Some(start) = starts_at else {
        return String::new();
    };
    let start_day = format_utc_day(start);
    let start_time = format_utc_time(start);
    let Some(end) = ends_at else {
        return format!("Scheduled for {start_day} {start_time} UTC.");
    };
    let end_day = format_utc_day(end);
    let end_time = format_utc_time(end);
    if start_day == end_day {
        format!("Scheduled from {start_day} {start_time} to {end_time} UTC.")
    } else {
        format!("Scheduled from {start_day} {start_time} UTC to {end_day} {end_time} UTC.")
    }
}

fn format_utc_day(date: DateTime<Utc>) -> String {
    date.format("%a, %d %b %Y").to_string()
}

fn format_utc_time(date: DateTime<Utc>) -> String {
    date.format("%H:%M").to_string()
}

fn normalize_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn build_rss_items(data: &StatusPageRssFeedData, base_url: &str) -> Vec<RenderedRssItem> {
    let base = base_url.trim_end_matches('/');
    let mode = data.incident_display_mode;

    let candidate_incidents: Vec<&StatusPageRssIncident> = if mode.shows_incidents() {
        data.incidents.iter().collect()
    } else {
        Vec::new()
    };
    let candidate_episodes: Vec<&StatusPageRssEpisode> = if mode.shows_episodes() {
        data.episodes.iter().collect()
    } else {
        Vec::new()
    };

    let (shown_incidents, shown_episodes): (
        Vec<&StatusPageRssIncident>,
        Vec<&StatusPageRssEpisode>,
    ) = if mode == IncidentDisplayMode::GroupedByEpisode {
        let mut grouped_incident_ids: HashSet<String> = HashSet::new();
        let mut drawn_episodes: Vec<&StatusPageRssEpisode> = Vec::new();
        for ep in candidate_episodes {
            let mut ep_ids: Vec<String> = Vec::new();
            for id in &ep.member_incident_ids {
                if let Some(norm) = normalize_id(id) {
                    if !ep_ids.contains(&norm) {
                        ep_ids.push(norm);
                    }
                }
            }
            if !ep_ids.is_empty() {
                for id in ep_ids {
                    grouped_incident_ids.insert(id);
                }
                drawn_episodes.push(ep);
            }
        }
        let standalone_incidents = candidate_incidents
            .into_iter()
            .filter(|inc| {
                normalize_id(&inc.id).is_none_or(|norm| !grouped_incident_ids.contains(&norm))
            })
            .collect();
        (standalone_incidents, drawn_episodes)
    } else {
        (candidate_incidents, candidate_episodes)
    };

    let mut items: Vec<RenderedRssItem> = Vec::new();

    for incident in shown_incidents {
        items.push(RenderedRssItem {
            title: format!("Incident: {}", incident.title),
            description: incident.description.clone(),
            link: format!("{base}/incidents/{}", incident.id),
            date: incident.declared_at.or(incident.created_at),
        });
    }

    for episode in shown_episodes {
        let holds = if mode.links_incidents_and_episodes() {
            let titles: Vec<&str> = episode
                .related_incident_titles
                .iter()
                .map(|t| t.trim())
                .filter(|t| !t.is_empty())
                .collect();
            if titles.is_empty() {
                String::new()
            } else {
                format!("Related incidents: {}.", titles.join(", "))
            }
        } else {
            String::new()
        };
        let description = if holds.is_empty() {
            episode.description.clone()
        } else if episode.description.is_empty() {
            holds
        } else {
            format!("{}\n\n{holds}", episode.description)
        };
        items.push(RenderedRssItem {
            title: format!("Incident: {}", episode.title),
            description,
            link: format!("{base}/incidents/{}", episode.id),
            date: episode.declared_at.or(episode.created_at),
        });
    }

    for announcement in &data.announcements {
        items.push(RenderedRssItem {
            title: format!("Announcement: {}", announcement.title),
            description: announcement.description.clone(),
            link: format!("{base}/announcements/{}", announcement.id),
            date: announcement
                .show_announcement_at
                .or(announcement.created_at),
        });
    }

    for event in &data.scheduled_maintenances {
        let window = describe_maintenance_window(event.starts_at, event.ends_at);
        let description = if window.is_empty() {
            event.description.clone()
        } else if event.description.is_empty() {
            window
        } else {
            format!("{window}\n\n{}", event.description)
        };
        items.push(RenderedRssItem {
            title: format!("Scheduled Maintenance: {}", event.title),
            description,
            link: format!("{base}/scheduled-events/{}", event.id),
            date: event.starts_at.or(event.created_at),
        });
    }

    // Newest first; items without a date always sort last; preserve relative order on ties.
    items.sort_by(|a, b| match (a.date, b.date) {
        (Some(da), Some(db)) => db.cmp(&da),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    });

    items
}

/// Renders a complete RSS 2.0 XML document for a status page.
pub fn render_status_page_rss_xml(
    data: &StatusPageRssFeedData,
    base_url: &str,
    feed_url: &str,
    built_at: DateTime<Utc>,
) -> String {
    let title = if data.title.trim().is_empty() {
        DEFAULT_STATUS_PAGE_TITLE
    } else {
        data.title.as_str()
    };
    let description = if data.description.trim().is_empty() {
        DEFAULT_STATUS_PAGE_DESCRIPTION
    } else {
        data.description.as_str()
    };
    let clean_base = base_url.trim_end_matches('/');

    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <rss version=\"2.0\" xmlns:atom=\"http://www.w3.org/2005/Atom\">\n\
         <channel>\n\
         <title>{} Updates</title>\n\
         <link>{}</link>\n\
         <description>{}</description>\n\
         <atom:link href=\"{}\" rel=\"self\" type=\"application/rss+xml\" />\n\
         <lastBuildDate>{}</lastBuildDate>\n",
        escape_xml(title),
        escape_xml(clean_base),
        escape_xml(description),
        escape_xml(feed_url),
        format_rfc2822_utc(built_at),
    );
    for item in build_rss_items(data, clean_base) {
        let link = escape_xml(&item.link);
        xml.push_str(&format!(
            "\n<item>\n\
             <title>{}</title>\n\
             <description>{}</description>\n\
             <link>{link}</link>\n\
             <guid>{link}</guid>",
            escape_xml(&item.title),
            escape_xml(&item.description),
        ));
        if let Some(date) = item.date {
            xml.push_str(&format!(
                "\n<pubDate>{}</pubDate>",
                format_rfc2822_utc(date)
            ));
        }
        xml.push_str("\n</item>");
    }
    xml.push_str("\n</channel>\n</rss>");
    xml
}

// ============================================================================
// Status Page Affected Resource Labels & Maintenance State Phase Rules
// ============================================================================

/// A status page resource's display metadata (never carries raw `Monitor.name`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusPageResourceMeta {
    /// Monitor ID when the resource wraps a single monitor.
    pub monitor_id: Option<String>,
    /// Monitor group ID when the resource wraps a monitor group.
    pub monitor_group_id: Option<String>,
    /// Public display name configured on the status page (`StatusPageResource.displayName`).
    pub display_name: String,
    /// Optional status page group name (`StatusPageGroup.name`).
    pub group_name: Option<String>,
    /// Optional status page group view mode (`"List"` or `"Grid"`).
    pub group_view_mode: Option<String>,
    /// Optional grid row axis label (`StatusPageResource.rowAxisValue`).
    pub row_axis_value: Option<String>,
    /// Optional grid column axis label (`StatusPageResource.columnAxisValue`).
    pub column_axis_value: Option<String>,
}

/// Formats one resource's public label (`StatusPageAffectedResources.getAffectedResourceLabel`).
pub fn affected_resource_label(resource: &StatusPageResourceMeta) -> String {
    let group_name = resource.group_name.as_deref().unwrap_or("");
    let is_grid = resource.group_view_mode.as_deref() == Some("Grid");
    let row_val = resource.row_axis_value.as_deref().unwrap_or("");
    let col_val = resource.column_axis_value.as_deref().unwrap_or("");

    if is_grid && (!row_val.is_empty() || !col_val.is_empty()) {
        let cell = if !row_val.is_empty() && !col_val.is_empty() {
            format!("{row_val} × {col_val}")
        } else if !row_val.is_empty() {
            row_val.to_string()
        } else {
            col_val.to_string()
        };
        return if group_name.is_empty() {
            cell
        } else {
            format!("{group_name} — {cell}")
        };
    }

    if group_name.is_empty() {
        resource.display_name.clone()
    } else {
        format!("{group_name}: {}", resource.display_name)
    }
}

/// Maps an event's monitor IDs to the public labels of status page resources they reach
/// (`StatusPageAffectedResources.getAffectedResourceLabels`). Never returns raw monitor names.
pub fn affected_resource_labels(
    monitor_ids: &[String],
    resources: &[StatusPageResourceMeta],
    monitors_in_group: &HashMap<String, Vec<String>>,
) -> Vec<String> {
    let wanted: HashSet<String> = monitor_ids
        .iter()
        .filter_map(|id| normalize_id(id))
        .collect();
    if wanted.is_empty() {
        return Vec::new();
    }

    let mut labels = Vec::new();
    // Direct monitor resources first, in status page order.
    for resource in resources {
        if let Some(mid) = resource.monitor_id.as_deref().and_then(normalize_id) {
            if wanted.contains(&mid) {
                labels.push(affected_resource_label(resource));
            }
        }
    }
    // Then monitor group resources whose group contains any affected monitor.
    for resource in resources {
        let Some(gid) = resource.monitor_group_id.as_deref().and_then(normalize_id) else {
            continue;
        };
        let group_matches = monitors_in_group
            .iter()
            .find(|(k, _)| normalize_id(k).as_deref() == Some(gid.as_str()))
            .is_some_and(|(_, members)| {
                members
                    .iter()
                    .filter_map(|m| normalize_id(m))
                    .any(|m| wanted.contains(&m))
            });
        if group_matches {
            labels.push(affected_resource_label(resource));
        }
    }
    labels
}

/// One row of a project's `ScheduledMaintenanceState` list, used for phase and called-off logic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledMaintenanceStateMeta {
    /// State identifier.
    pub id: String,
    /// Human-readable state name.
    pub name: String,
    /// 1-based drag-list order.
    pub order: i32,
    /// Built-in Scheduled flag.
    pub is_scheduled_state: bool,
    /// Built-in Ongoing flag.
    pub is_ongoing_state: bool,
    /// Built-in Ended flag.
    pub is_ended_state: bool,
    /// Built-in Completed (`isResolvedState`) flag.
    pub is_resolved_state: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BuiltInMaintenanceState {
    Scheduled,
    Ongoing,
    Ended,
    Resolved,
}

fn reached_built_in_maintenance_state(
    states: &[ScheduledMaintenanceStateMeta],
    target: &ScheduledMaintenanceStateMeta,
) -> Option<BuiltInMaintenanceState> {
    let mut sorted: Vec<&ScheduledMaintenanceStateMeta> = states.iter().collect();
    sorted.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));

    let anchor_order = |pred: fn(&ScheduledMaintenanceStateMeta) -> bool| -> Option<i32> {
        sorted.iter().find(|s| pred(s)).map(|s| s.order)
    };

    let anchors = [
        (
            BuiltInMaintenanceState::Resolved,
            anchor_order(|s| s.is_resolved_state),
        ),
        (
            BuiltInMaintenanceState::Ended,
            anchor_order(|s| s.is_ended_state),
        ),
        (
            BuiltInMaintenanceState::Ongoing,
            anchor_order(|s| s.is_ongoing_state),
        ),
        (
            BuiltInMaintenanceState::Scheduled,
            anchor_order(|s| s.is_scheduled_state),
        ),
    ];

    for (kind, order) in anchors {
        if let Some(anchor) = order {
            if target.order >= anchor {
                return Some(kind);
            }
        }
    }
    None
}

/// Whether a maintenance state represents an event that has started (`ScheduledMaintenanceStartUtil.hasStarted`).
pub fn is_maintenance_state_started(
    states: &[ScheduledMaintenanceStateMeta],
    state: &ScheduledMaintenanceStateMeta,
) -> bool {
    if state.is_ongoing_state || state.is_ended_state || state.is_resolved_state {
        return true;
    }
    if state.is_scheduled_state {
        return false;
    }
    matches!(
        reached_built_in_maintenance_state(states, state),
        Some(
            BuiltInMaintenanceState::Ongoing
                | BuiltInMaintenanceState::Ended
                | BuiltInMaintenanceState::Resolved
        )
    )
}

/// Whether a maintenance state is in progress (`ScheduledMaintenanceStartUtil.isInProgress`).
pub fn is_maintenance_state_in_progress(
    states: &[ScheduledMaintenanceStateMeta],
    state: &ScheduledMaintenanceStateMeta,
) -> bool {
    if state.is_ongoing_state {
        return true;
    }
    if state.is_scheduled_state || state.is_ended_state || state.is_resolved_state {
        return false;
    }
    reached_built_in_maintenance_state(states, state) == Some(BuiltInMaintenanceState::Ongoing)
}

/// Whether a maintenance state is waiting to start (`ScheduledMaintenanceStartUtil.isWaitingToStart`).
pub fn is_maintenance_state_waiting_to_start(
    states: &[ScheduledMaintenanceStateMeta],
    state: &ScheduledMaintenanceStateMeta,
) -> bool {
    if state.is_ongoing_state || state.is_ended_state || state.is_resolved_state {
        return false;
    }
    if state.is_scheduled_state {
        return true;
    }
    reached_built_in_maintenance_state(states, state) == Some(BuiltInMaintenanceState::Scheduled)
}

/// Whether a maintenance state is over (`ScheduledMaintenanceStartUtil.hasEnded`).
pub fn is_maintenance_state_over(
    states: &[ScheduledMaintenanceStateMeta],
    state: &ScheduledMaintenanceStateMeta,
) -> bool {
    is_maintenance_state_started(states, state) && !is_maintenance_state_in_progress(states, state)
}

/// Whether a scheduled maintenance event was called off (`MaintenanceCalendar.isCalledOff`):
/// it is currently over (Ended, Completed, or a custom state after Ended) and no row in its
/// state timeline ever placed it in an in-progress state.
pub fn is_maintenance_called_off(
    states: &[ScheduledMaintenanceStateMeta],
    current_state_id: &str,
    timeline_state_ids: &[String],
) -> bool {
    let Some(target_id) = normalize_id(current_state_id) else {
        return false;
    };
    let Some(current) = states
        .iter()
        .find(|s| normalize_id(&s.id).as_deref() == Some(target_id.as_str()))
    else {
        return false;
    };
    if !is_maintenance_state_over(states, current) {
        return false;
    }
    let ever_in_progress = timeline_state_ids.iter().any(|tid| {
        let Some(norm) = normalize_id(tid) else {
            return false;
        };
        states
            .iter()
            .find(|s| normalize_id(&s.id).as_deref() == Some(norm.as_str()))
            .is_some_and(|s| is_maintenance_state_in_progress(states, s))
    });
    !ever_in_progress
}

// ============================================================================
// RFC 5545 iCalendar Serializer & Status Page Maintenance Calendar Renderer
// ============================================================================

/// A scheduled maintenance event rendered into a `VEVENT`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceCalendarEvent {
    /// Event identifier (`UUID`).
    pub id: String,
    /// Event title.
    pub title: String,
    /// Raw Markdown or plain-text description.
    pub description: Option<String>,
    /// Scheduled window start (UTC).
    pub starts_at: DateTime<Utc>,
    /// Scheduled window end (UTC); clamped to `starts_at + 1h` when absent or `<= starts_at`.
    pub ends_at: Option<DateTime<Utc>>,
    /// Current state's display name (e.g. `"Scheduled"`, `"Ongoing"`, `"Completed"`).
    pub state_name: Option<String>,
    /// `true` when the event was closed without ever entering an in-progress state (`STATUS:CANCELLED`).
    pub is_called_off: bool,
    /// Row creation timestamp.
    pub created_at: Option<DateTime<Utc>>,
    /// Row last-update timestamp.
    pub updated_at: Option<DateTime<Utc>>,
    /// Row version (1-based; emitted as `SEQUENCE: version - 1`).
    pub version: Option<i64>,
    /// Public labels of affected status page resources (`StatusPageResource.displayName`, never raw monitor names).
    pub affects: Vec<String>,
    /// Public labels (only populated when `showScheduledEventLabelsOnStatusPage` is enabled).
    pub labels: Vec<String>,
}

/// Complete data required to render a status page's scheduled maintenance `.ics` calendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusPageMaintenanceFeedData {
    /// Status page identifier.
    pub status_page_id: String,
    /// Status page display title (`pageTitle` or `name`).
    pub page_title: String,
    /// Whether anyone may read the page (controls public caching and ETag/304).
    pub is_open_to_everyone: bool,
    /// Explicit read-access verdict from `hasReadAccess` (when `None`, falls back to
    /// `is_open_to_everyone`). Distinguishes authorized private/allowlisted callers from
    /// unauthorized ones (who receive an empty calendar on full feed or 401 on `?event=`).
    pub has_read_access: Option<bool>,
    /// Whether scheduled maintenance is enabled on this status page (`showScheduledMaintenanceEventsOnStatusPage`).
    pub shows_maintenance: bool,
    /// Shown scheduled maintenance events.
    pub events: Vec<MaintenanceCalendarEvent>,
    /// Optional explicit reason the calendar is empty.
    pub empty_reason: Option<String>,
    /// Whether the event list exceeded `MAINTENANCE_CALENDAR_MAX_EVENTS`.
    pub is_truncated: bool,
    /// Optional deterministic `Last-Modified` instant.
    pub last_modified: Option<DateTime<Utc>>,
}

impl Default for StatusPageMaintenanceFeedData {
    fn default() -> Self {
        Self {
            status_page_id: String::new(),
            page_title: String::new(),
            is_open_to_everyone: true,
            has_read_access: None,
            shows_maintenance: true,
            events: Vec::new(),
            empty_reason: None,
            is_truncated: false,
            last_modified: None,
        }
    }
}

impl StatusPageMaintenanceFeedData {
    /// Whether the caller has read access to this status page's calendar events.
    pub fn can_read(&self) -> bool {
        self.has_read_access.unwrap_or(self.is_open_to_everyone)
    }

    /// Computes a deterministic `Last-Modified` instant from `last_modified` and all events.
    pub fn deterministic_last_modified(&self) -> DateTime<Utc> {
        let mut latest = self.last_modified;
        for ev in &self.events {
            if let Some(written) = ev.updated_at.or(ev.created_at) {
                latest = Some(match latest {
                    Some(cur) if cur >= written => cur,
                    _ => written,
                });
            }
        }
        latest.unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
    }
}

pub use ou_domain_platform::ical_shortlink_import_ops::{
    ics_escape_text as escape_ical_text, ics_fold_line as fold_ical_line,
};

/// Reverses RFC 5545 line folding (`\r\n ` and `\r\n\t`).
#[cfg(any(test, feature = "testing"))]
pub fn unfold_ical(body: &str) -> String {
    body.replace("\r\n ", "").replace("\r\n\t", "")
}

/// Converts a maintenance event's Markdown description to bounded plain text via the shared
/// `ou_domain_platform::maintenance_calendar::maintenance_description_to_plain_text`.
pub fn maintenance_description_to_plain_text(markdown: &str) -> String {
    platform_maintenance_description_to_plain_text(Some(markdown))
}

/// Renders an RFC 5545 iCalendar (`.ics`) document for a status page's scheduled maintenance events
/// via the shared `ou_domain_platform::maintenance_calendar::render_maintenance_calendar` renderer.
///
/// - Uses CRLF (`\r\n`) line endings and 75-octet UTF-8-safe folding (`\r\n `).
/// - Emits an empty `VCALENDAR` (0 `VEVENT`s) when `empty_reason` is set, `!can_read()`,
///   or `!shows_maintenance`.
/// - Sorts events by `(starts_at ASC, uid ASC)` and caps output at `MAINTENANCE_CALENDAR_MAX_EVENTS`.
pub fn render_status_page_maintenance_ics(
    data: &StatusPageMaintenanceFeedData,
    base_url: &str,
    product_name: &str,
    _now: DateTime<Utc>,
) -> String {
    let effective_empty_reason: Option<&str> = if let Some(reason) = data
        .empty_reason
        .as_deref()
        .filter(|reason| !reason.is_empty())
    {
        Some(reason)
    } else if !data.can_read() {
        Some(STATUS_PAGE_CALENDAR_PRIVATE_REASON)
    } else if !data.shows_maintenance {
        Some(STATUS_PAGE_CALENDAR_NO_MAINTENANCE_REASON)
    } else {
        None
    };

    let mut events: Vec<&MaintenanceCalendarEvent> = if effective_empty_reason.is_some() {
        Vec::new()
    } else {
        data.events
            .iter()
            .filter(|ev| !ev.id.trim().is_empty())
            .collect()
    };

    events.sort_by(|a, b| {
        a.starts_at
            .cmp(&b.starts_at)
            .then_with(|| event_uid(&a.id).cmp(&event_uid(&b.id)))
    });

    let is_truncated = data.is_truncated || events.len() > MAINTENANCE_CALENDAR_MAX_EVENTS;
    if events.len() > MAINTENANCE_CALENDAR_MAX_EVENTS {
        events.truncate(MAINTENANCE_CALENDAR_MAX_EVENTS);
    }

    let clean_base = base_url.trim_end_matches('/');
    let calendar_events: Vec<MaintenanceCalendarEventInput> = events
        .into_iter()
        .map(|ev| MaintenanceCalendarEventInput {
            id: ev.id.clone(),
            title: Some(ev.title.clone()),
            description: ev
                .description
                .as_deref()
                .map(maintenance_description_to_plain_text),
            starts_at: ev.starts_at,
            ends_at: ev.ends_at,
            state_name: ev.state_name.clone(),
            is_called_off: ev.is_called_off,
            created_at: ev.created_at,
            updated_at: ev.updated_at,
            version: ev.version,
            affects: ev.affects.clone(),
            status_pages: Vec::new(),
            labels: ev.labels.clone(),
            url: (!clean_base.is_empty())
                .then(|| format!("{clean_base}/scheduled-events/{}", ev.id.trim())),
        })
        .collect();

    let prod = product_id(product_name);
    render_maintenance_calendar(&MaintenanceCalendarInput {
        audience: MaintenanceCalendarAudience::StatusPage,
        name: Some(&data.page_title),
        product_id: &prod,
        events: &calendar_events,
        empty_reason: effective_empty_reason,
        is_truncated,
    })
    .unwrap_or_default()
}

// ============================================================================
// llms.txt Renderers (Verbatim Node Copy)
// ============================================================================

/// What a status page's `llms.txt` says.
pub fn render_status_page_llms_txt(
    title: &str,
    product_name: &str,
    rss_feed_url: &str,
    overview_api_url: &str,
) -> String {
    let product = product_or_default(product_name);
    format!(
        "# {title} Status\n\n\
> This is a service status page powered by {product}. It shows real-time status, incidents, announcements, and maintenance events.\n\n\
- [RSS Feed]({rss_feed_url}): RSS feed of incidents, announcements, and maintenance events.\n\
- [Status Overview JSON]({overview_api_url}): Machine-readable JSON overview of the current status, resources, active incidents, announcements, and maintenance events (HTTP GET).\n"
    )
}

/// What a public dashboard's `llms.txt` says.
pub fn render_public_dashboard_llms_txt(
    title: &str,
    product_name: &str,
    overview_api_url: &str,
) -> String {
    let product = product_or_default(product_name);
    format!(
        "# {title}\n\n\
> This is a public dashboard powered by {product}. It shows real-time charts, metrics, and monitoring data.\n\n\
- [Dashboard Overview JSON]({overview_api_url}): Machine-readable JSON overview of this dashboard — its title, description, widgets, and the metric names it displays (HTTP GET).\n"
    )
}

fn product_or_default(product_name: &str) -> &str {
    Some(product_name.trim())
        .filter(|name| !name.is_empty())
        .unwrap_or(DEFAULT_PRODUCT_NAME)
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn rss_and_maintenance_edge_cases_are_covered() {
        assert_eq!(
            status_page_history_in_days(None),
            DEFAULT_STATUS_PAGE_HISTORY_IN_DAYS
        );
        assert_eq!(
            status_page_history_in_days(Some(0)),
            DEFAULT_STATUS_PAGE_HISTORY_IN_DAYS
        );
        assert_eq!(status_page_history_in_days(Some(7)), 7);
        assert_eq!(
            status_page_history_in_days(Some(i32::MAX)),
            MAX_STATUS_PAGE_HISTORY_IN_DAYS
        );

        assert_eq!(
            IncidentDisplayMode::from_switches(true, true, true),
            IncidentDisplayMode::GroupedByEpisode
        );
        assert_eq!(
            IncidentDisplayMode::from_switches(true, true, false),
            IncidentDisplayMode::Separate
        );
        assert_eq!(
            IncidentDisplayMode::from_switches(true, false, false),
            IncidentDisplayMode::IncidentsOnly
        );
        assert_eq!(
            IncidentDisplayMode::from_switches(false, true, false),
            IncidentDisplayMode::EpisodesOnly
        );
        assert_eq!(
            IncidentDisplayMode::from_switches(false, false, false),
            IncidentDisplayMode::None
        );

        let states = vec![
            ScheduledMaintenanceStateMeta {
                id: "s1".to_string(),
                name: "Scheduled".to_string(),
                order: 1,
                is_scheduled_state: true,
                is_ongoing_state: false,
                is_ended_state: false,
                is_resolved_state: false,
            },
            ScheduledMaintenanceStateMeta {
                id: "s2".to_string(),
                name: "Custom Pre-Start".to_string(),
                order: 2,
                is_scheduled_state: false,
                is_ongoing_state: false,
                is_ended_state: false,
                is_resolved_state: false,
            },
            ScheduledMaintenanceStateMeta {
                id: "s3".to_string(),
                name: "Ongoing".to_string(),
                order: 3,
                is_scheduled_state: false,
                is_ongoing_state: true,
                is_ended_state: false,
                is_resolved_state: false,
            },
        ];
        assert!(is_maintenance_state_waiting_to_start(&states, &states[0]));
        assert!(is_maintenance_state_waiting_to_start(&states, &states[1]));
        assert!(!is_maintenance_state_waiting_to_start(&states, &states[2]));

        let start = Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).single();
        let end = Utc.with_ymd_and_hms(2026, 12, 22, 11, 0, 0).single();
        let data = StatusPageRssFeedData {
            status_page_id: "sp-1".to_string(),
            title: "Status".to_string(),
            description: "Updates".to_string(),
            is_search_engine_indexing_enabled: true,
            is_open_to_everyone: true,
            has_read_access: Some(true),
            incident_display_mode: IncidentDisplayMode::Separate,
            incidents: Vec::new(),
            episodes: Vec::new(),
            announcements: vec![
                StatusPageRssAnnouncement {
                    id: "a1".to_string(),
                    title: "Undated A".to_string(),
                    description: "A".to_string(),
                    show_announcement_at: None,
                    created_at: None,
                },
                StatusPageRssAnnouncement {
                    id: "a2".to_string(),
                    title: "Undated B".to_string(),
                    description: "B".to_string(),
                    show_announcement_at: None,
                    created_at: None,
                },
            ],
            scheduled_maintenances: vec![StatusPageRssMaintenance {
                id: "m1".to_string(),
                title: "Window Only".to_string(),
                description: String::new(),
                starts_at: start,
                ends_at: end,
                created_at: None,
            }],
            last_build_date: start,
        };
        let xml = render_status_page_rss_xml(
            &data,
            "https://status.example.test",
            "https://status.example.test/rss",
            start.unwrap_or_else(Utc::now),
        );
        assert!(xml.contains("Window Only"));
        assert!(xml.contains("Undated A"));
        assert!(xml.contains("Undated B"));
    }
}
