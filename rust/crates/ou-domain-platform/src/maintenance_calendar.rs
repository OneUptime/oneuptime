//! Team scheduled maintenance calendar renderer (`TeamMaintenanceCalendar` +
//! `MaintenanceCalendar` + `MaintenanceCalendarPlainText`).
//!
//! Direct port of Node's:
//! - `packages/Common/Types/ScheduledMaintenance/MaintenanceCalendar.ts`
//! - `packages/Common/Server/Utils/ScheduledMaintenance/TeamMaintenanceCalendar.ts`
//! - `packages/Common/Server/Utils/ScheduledMaintenance/MaintenanceCalendarPlainText.ts`
//! - `packages/Common/Utils/ScheduledMaintenanceStart.ts` (phase + called-off rules)
//! - `packages/Common/Utils/NaturalOrder.ts` + `KeyFromName.ts` (natural label order)
//!
//! Every constant, property order, truncation cap, called-off check, and empty-calendar
//! reason matches Node byte-for-byte so subscribed calendar apps render the exact calendar
//! Node served.

use crate::ical_shortlink_import_ops::{serialize_icalendar, ICalendarEvent, ICalendarMeta};
use crate::PlatformError;
use chrono::{DateTime, Duration, NaiveTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

/// The file name every maintenance calendar is served and downloaded as
/// (`MAINTENANCE_CALENDAR_FILE_NAME`).
pub const MAINTENANCE_CALENDAR_FILE_NAME: &str = "maintenance.ics";

/// Domain used in scheduled maintenance `UID`s (`MAINTENANCE_CALENDAR_UID_DOMAIN`).
pub const MAINTENANCE_CALENDAR_UID_DOMAIN: &str = "oneuptime";

/// How often a calendar app is asked to refresh (`MAINTENANCE_CALENDAR_REFRESH_INTERVAL`).
pub const MAINTENANCE_CALENDAR_REFRESH_INTERVAL: &str = "PT1H";

/// Maximum length of an event's own description in Unicode scalar values
/// (`MAINTENANCE_CALENDAR_MAX_DESCRIPTION_LENGTH`).
pub const MAINTENANCE_CALENDAR_MAX_DESCRIPTION_LENGTH: usize = 2000;

/// Maximum length of an event's summary in Unicode scalar values
/// (`MAINTENANCE_CALENDAR_MAX_SUMMARY_LENGTH`).
pub const MAINTENANCE_CALENDAR_MAX_SUMMARY_LENGTH: usize = 200;

/// Maximum number of resources or status pages named before counting the rest
/// (`MAINTENANCE_CALENDAR_MAX_LISTED_NAMES`).
pub const MAINTENANCE_CALENDAR_MAX_LISTED_NAMES: usize = 20;

/// Fallback duration when an event has no `endsAt` strictly after `startsAt`
/// (`MAINTENANCE_CALENDAR_FALLBACK_DURATION_MS`, 1 hour).
pub const MAINTENANCE_CALENDAR_FALLBACK_DURATION_SECS: i64 = 60 * 60;

/// Maximum number of events in one maintenance calendar (`MAINTENANCE_CALENDAR_MAX_EVENTS`).
pub const MAINTENANCE_CALENDAR_MAX_EVENTS: usize = 1000;

/// Maximum Markdown characters (UTF-16 code units, matching Node's string slice) read
/// before converting to plain text (`MAINTENANCE_CALENDAR_MAX_MARKDOWN_READ`).
pub const MAINTENANCE_CALENDAR_MAX_MARKDOWN_READ: usize = 20_000;

/// Days in the past included in the team's maintenance calendar window
/// (`TEAM_CALENDAR_PAST_DAYS`).
pub const TEAM_CALENDAR_PAST_DAYS: i64 = 90;

/// Days in the future included in the team's maintenance calendar window
/// (`TEAM_CALENDAR_FUTURE_DAYS`); the window ends at `today + (365 + 1)` days so the
/// entire 365th day ahead is included.
pub const TEAM_CALENDAR_FUTURE_DAYS: i64 = 365;

/// Summary used when an event's title is empty after whitespace normalization
/// (`MAINTENANCE_CALENDAR_FALLBACK_TITLE`).
pub const MAINTENANCE_CALENDAR_FALLBACK_TITLE: &str = "Scheduled maintenance";

/// Refresh cadence note included in every maintenance calendar's description
/// (`MAINTENANCE_CALENDAR_REFRESH_CAVEAT`).
pub const MAINTENANCE_CALENDAR_REFRESH_CAVEAT: &str = "Calendar apps refresh subscribed calendars on their own schedule (Google Calendar every 12 to 24 hours), so a change can take a while to appear.";

/// Leading description line for an event closed before it ever started
/// (`MAINTENANCE_CALENDAR_CALLED_OFF_LINE`).
pub const MAINTENANCE_CALENDAR_CALLED_OFF_LINE: &str = "This maintenance was called off.";

/// Calendar description note appended when more than 1,000 events fall in the window
/// (`MAINTENANCE_CALENDAR_TRUNCATED_NOTE`).
pub const MAINTENANCE_CALENDAR_TRUNCATED_NOTE: &str = "There are more events than one calendar can hold, so the ones furthest ahead are left out until they come closer.";

/// Empty-calendar reason when a project's team calendar link is turned off
/// (`TEAM_CALENDAR_TURNED_OFF_REASON`).
pub const TEAM_CALENDAR_TURNED_OFF_REASON: &str = "This calendar link is turned off, so it shows no events. Turn it on again from Scheduled Maintenance > Events > Subscribe to calendar.";

/// Empty-calendar reason when a rotated-out team calendar link is fetched within its grace window
/// (`TEAM_CALENDAR_REPLACED_REASON`).
pub const TEAM_CALENDAR_REPLACED_REASON: &str = "This calendar link was replaced by a new one, so it shows no events. Subscribe again with the new link from Scheduled Maintenance > Events > Subscribe to calendar.";

const ELLIPSIS: char = '…';
const NATURAL_SORT_KEY_MAX_UTF16: usize = 500;
const NATURAL_SORT_MAX_NUMBER_DIGITS: usize = 99;
const NATURAL_SORT_NUMBERED_TIER: char = '0';
const NATURAL_SORT_UNNUMBERED_TIER: char = '1';
const NATURAL_SORT_SEPARATOR: char = '\u{0001}';

/// Calendar audience (`MaintenanceCalendarAudience`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaintenanceCalendarAudience {
    /// The project's team link: every event, linked to the Dashboard, with status pages.
    Team,
    /// A status page's calendar: only the events that page shows, linked to the status page.
    StatusPage,
}

/// Inclusive UTC window of the team maintenance calendar (`TeamCalendarWindow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TeamCalendarWindow {
    /// `00:00:00Z` 90 days before `now`'s UTC date.
    pub from: DateTime<Utc>,
    /// `00:00:00Z` 366 days after `now`'s UTC date (end of the 365th day ahead).
    pub to: DateTime<Utc>,
}

/// One `ScheduledMaintenanceState` row's ordering and built-in role flags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MaintenanceStateMeta {
    /// State UUID.
    pub id: String,
    /// Display name (e.g., `"Scheduled"`, `"Ongoing"`, `"Ended"`, `"Completed"`).
    pub name: String,
    /// Project state order (`ScheduledMaintenanceState.order`).
    pub order: Option<i32>,
    /// `isScheduledState` flag.
    pub is_scheduled_state: bool,
    /// `isOngoingState` flag.
    pub is_ongoing_state: bool,
    /// `isEndedState` flag.
    pub is_ended_state: bool,
    /// `isResolvedState` flag (Completed).
    pub is_resolved_state: bool,
}

/// One row of a maintenance event's `ScheduledMaintenanceStateTimeline`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MaintenanceTimelineRow {
    /// State entered (`scheduledMaintenanceStateId`).
    pub state_id: String,
    /// When the state started (`startsAt`); rows with `None` are ignored by `getStartRows`.
    pub starts_at: Option<DateTime<Utc>>,
}

/// One scheduled maintenance event loaded for the team calendar (`MaintenanceCalendarEventInput`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamMaintenanceCalendarEvent {
    /// Event UUID.
    pub id: String,
    /// Event title.
    pub title: String,
    /// Raw Markdown description (converted to plain text before rendering).
    pub description: Option<String>,
    /// Scheduled start instant (UTC).
    pub starts_at: DateTime<Utc>,
    /// Scheduled end instant (UTC); falls back to `starts_at + 1h` when absent or `<= starts_at`.
    pub ends_at: Option<DateTime<Utc>>,
    /// Current state's display name (`currentScheduledMaintenanceState.name`).
    pub state_name: Option<String>,
    /// Whether the event is over without ever having been in progress (`findCalledOffEvents`).
    pub is_called_off: bool,
    /// Row creation timestamp.
    pub created_at: Option<DateTime<Utc>>,
    /// Row last-update timestamp.
    pub updated_at: Option<DateTime<Utc>>,
    /// Row version (1-based; emitted as `SEQUENCE: max(0, version - 1)`).
    pub version: Option<i64>,
    /// Affected monitor names (`monitors[].name`).
    pub monitors: Vec<String>,
    /// Status page names (`statusPages[].name`).
    pub status_pages: Vec<String>,
    /// Label names (`labels[].name`).
    pub labels: Vec<String>,
}

/// Store read result for a project's team maintenance calendar (`TeamMaintenanceCalendar.render`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamMaintenanceCalendarData {
    /// Project name (empty when project is missing or unnamed).
    pub project_name: String,
    /// At most [`MAINTENANCE_CALENDAR_MAX_EVENTS`] overlapping events, earliest first.
    pub events: Vec<TeamMaintenanceCalendarEvent>,
    /// `true` when more than [`MAINTENANCE_CALENDAR_MAX_EVENTS`] events overlapped the window.
    pub is_truncated: bool,
}

/// Direct input to [`render_maintenance_calendar`] (`MaintenanceCalendarEventInput`), where
/// `description` is already plain text (as `TeamMaintenanceCalendar.readEvents` converts it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceCalendarEventInput {
    /// Event UUID.
    pub id: String,
    /// Event title.
    pub title: Option<String>,
    /// Plain-text description (Markdown already stripped).
    pub description: Option<String>,
    /// Scheduled start instant (UTC).
    pub starts_at: DateTime<Utc>,
    /// Scheduled end instant (UTC).
    pub ends_at: Option<DateTime<Utc>>,
    /// Current state's display name.
    pub state_name: Option<String>,
    /// Over without ever having been in progress.
    pub is_called_off: bool,
    /// Row creation timestamp.
    pub created_at: Option<DateTime<Utc>>,
    /// Row last-update timestamp.
    pub updated_at: Option<DateTime<Utc>>,
    /// Row version (1-based).
    pub version: Option<i64>,
    /// Affected resource/monitor names.
    pub affects: Vec<String>,
    /// Status page names (rendered for [`MaintenanceCalendarAudience::Team`] only).
    pub status_pages: Vec<String>,
    /// Label names (sorted in natural order into `CATEGORIES`).
    pub labels: Vec<String>,
    /// Link back to the event (Dashboard or Status Page).
    pub url: Option<String>,
}

/// Input to [`render_maintenance_calendar`] (`MaintenanceCalendarInput`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceCalendarInput<'a> {
    /// Team or status page audience.
    pub audience: MaintenanceCalendarAudience,
    /// Project name (Team) or status page title (StatusPage).
    pub name: Option<&'a str>,
    /// `PRODID` (e.g., from [`product_id`]).
    pub product_id: &'a str,
    /// Events to render (ignored when `empty_reason` is `Some`).
    pub events: &'a [MaintenanceCalendarEventInput],
    /// Non-empty reason when the calendar is empty on purpose.
    pub empty_reason: Option<&'a str>,
    /// Whether more events fell in the window than one calendar holds.
    pub is_truncated: bool,
}

/// Phase of a scheduled maintenance state (`ScheduledMaintenancePhaseOfState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaintenanceStatePhase {
    /// Scheduled, or a custom state placed before Ongoing.
    NotStarted,
    /// Ongoing, or a custom state placed between Ongoing and Ended.
    InProgress,
    /// Ended, Completed, or a custom state placed after Ended.
    Over,
}

/// Computes Node's `TeamMaintenanceCalendar.getWindow(now)`:
/// `00:00:00Z` 90 days ago through `00:00:00Z` 366 days ahead (end of the 365th day ahead).
pub fn team_calendar_window(now: DateTime<Utc>) -> TeamCalendarWindow {
    let today = now.date_naive().and_time(NaiveTime::MIN).and_utc();
    TeamCalendarWindow {
        from: today - Duration::days(TEAM_CALENDAR_PAST_DAYS),
        to: today + Duration::days(TEAM_CALENDAR_FUTURE_DAYS + 1),
    }
}

/// Builds the Dashboard URL of one scheduled maintenance event
/// (`TeamMaintenanceCalendar.getEventUrl`).
pub fn event_dashboard_url(dashboard_url: &str, project_id: &str, event_id: &str) -> String {
    let trimmed = dashboard_url.trim_end_matches('/');
    format!("{trimmed}/{project_id}/scheduled-maintenance-events/{event_id}")
}

/// Builds the stable RFC 5545 `UID` (`MaintenanceCalendar.getUid`).
pub fn event_uid(event_id: &str) -> String {
    format!(
        "scheduled-maintenance-{}@{MAINTENANCE_CALENDAR_UID_DOMAIN}",
        event_id.trim().to_ascii_lowercase()
    )
}

/// Builds the calendar `PRODID` (`MaintenanceCalendar.getProductId`):
/// `"-//<name>//Scheduled Maintenance//EN"`, collapsing `//` runs and defaulting to `"OneUptime"`.
pub fn product_id(product_name: &str) -> String {
    let cleaned = clean_line(product_name);
    let collapsed = collapse_slashes(&cleaned);
    let name = if collapsed.is_empty() {
        "OneUptime"
    } else {
        collapsed.as_str()
    };
    format!("-//{name}//Scheduled Maintenance//EN")
}

/// Builds the calendar display name (`MaintenanceCalendar.getCalendarName`):
/// `"<name> · Maintenance"` or `"Scheduled maintenance"` when empty.
pub fn calendar_name(name: Option<&str>) -> String {
    let cleaned = name.map(clean_line).unwrap_or_default();
    if cleaned.is_empty() {
        MAINTENANCE_CALENDAR_FALLBACK_TITLE.to_string()
    } else {
        format!("{cleaned} · Maintenance")
    }
}

/// Builds `X-WR-CALDESC` (`MaintenanceCalendar.getCalendarDescription`).
pub fn calendar_description(
    audience: MaintenanceCalendarAudience,
    name: Option<&str>,
    notes: &[&str],
) -> String {
    let cleaned_name = name.map(clean_line).unwrap_or_default();
    let intro = match audience {
        MaintenanceCalendarAudience::Team => {
            let subject = if cleaned_name.is_empty() {
                "this project"
            } else {
                cleaned_name.as_str()
            };
            format!("Every maintenance event in {subject}.")
        }
        MaintenanceCalendarAudience::StatusPage => {
            let subject = if cleaned_name.is_empty() {
                "this status page"
            } else {
                cleaned_name.as_str()
            };
            format!("Scheduled maintenance on {subject}.")
        }
    };
    let mut parts = Vec::with_capacity(2 + notes.len());
    parts.push(intro);
    parts.push(MAINTENANCE_CALENDAR_REFRESH_CAVEAT.to_string());
    for note in notes {
        let cleaned = clean_line(note);
        if !cleaned.is_empty() {
            parts.push(cleaned);
        }
    }
    parts.join(" ")
}

/// Converts a scheduled maintenance event's Markdown description to bounded plain text
/// (`MaintenanceCalendarPlainText.maintenanceDescriptionToPlainText`).
///
/// Caps input at [`MAINTENANCE_CALENDAR_MAX_MARKDOWN_READ`] UTF-16 code units without
/// splitting a surrogate pair, then runs [`ou_markdown::convert_to_plain_text`].
pub fn maintenance_description_to_plain_text(markdown: Option<&str>) -> String {
    let Some(raw) = markdown else {
        return String::new();
    };
    if raw.is_empty() {
        return String::new();
    }
    let bounded = read_up_to_utf16(raw, MAINTENANCE_CALENDAR_MAX_MARKDOWN_READ);
    ou_markdown::convert_to_plain_text(bounded)
}

/// Renders the project's team maintenance calendar (`TeamMaintenanceCalendar.render`).
pub fn render_team_calendar(
    data: &TeamMaintenanceCalendarData,
    project_id: &str,
    dashboard_url: &str,
    product_name: &str,
) -> Result<String, PlatformError> {
    let prod = product_id(product_name);
    let events: Vec<MaintenanceCalendarEventInput> = data
        .events
        .iter()
        .filter(|ev| !ev.id.trim().is_empty())
        .map(|ev| MaintenanceCalendarEventInput {
            id: ev.id.clone(),
            title: Some(ev.title.clone()),
            description: Some(maintenance_description_to_plain_text(
                ev.description.as_deref(),
            )),
            starts_at: ev.starts_at,
            ends_at: ev.ends_at,
            state_name: ev.state_name.clone(),
            is_called_off: ev.is_called_off,
            created_at: ev.created_at,
            updated_at: ev.updated_at,
            version: ev.version,
            affects: ev.monitors.clone(),
            status_pages: ev.status_pages.clone(),
            labels: ev.labels.clone(),
            url: Some(event_dashboard_url(dashboard_url, project_id, &ev.id)),
        })
        .collect();
    render_maintenance_calendar(&MaintenanceCalendarInput {
        audience: MaintenanceCalendarAudience::Team,
        name: Some(&data.project_name),
        product_id: &prod,
        events: &events,
        empty_reason: None,
        is_truncated: data.is_truncated,
    })
}

/// Renders an intentionally empty team maintenance calendar (`TeamMaintenanceCalendar.renderEmpty`).
pub fn render_empty_team_calendar(
    project_name: &str,
    product_name: &str,
    reason: &str,
) -> Result<String, PlatformError> {
    let prod = product_id(product_name);
    render_maintenance_calendar(&MaintenanceCalendarInput {
        audience: MaintenanceCalendarAudience::Team,
        name: Some(project_name),
        product_id: &prod,
        events: &[],
        empty_reason: Some(reason),
        is_truncated: false,
    })
}

/// Renders a complete iCalendar body (`MaintenanceCalendar.render`).
pub fn render_maintenance_calendar(
    input: &MaintenanceCalendarInput<'_>,
) -> Result<String, PlatformError> {
    let mut notes: Vec<&str> = Vec::new();
    let has_empty_reason = input.empty_reason.is_some_and(|r| !r.is_empty());
    if let Some(reason) = input.empty_reason.filter(|r| !r.is_empty()) {
        notes.push(reason);
    } else if input.is_truncated {
        notes.push(MAINTENANCE_CALENDAR_TRUNCATED_NOTE);
    }

    let mut filtered: Vec<&MaintenanceCalendarEventInput> = if has_empty_reason {
        Vec::new()
    } else {
        input.events.iter().filter(|ev| !ev.id.is_empty()).collect()
    };

    filtered.sort_by(|a, b| {
        a.starts_at
            .cmp(&b.starts_at)
            .then_with(|| event_uid(&a.id).cmp(&event_uid(&b.id)))
    });

    let cal_name = calendar_name(input.name);
    let last_modified = filtered
        .iter()
        .filter_map(|ev| ev.updated_at.or(ev.created_at))
        .max();

    let meta = ICalendarMeta {
        product_id: input.product_id.to_string(),
        name: Some(cal_name.clone()),
        display_name: Some(cal_name),
        description: Some(calendar_description(input.audience, input.name, &notes)),
        timezone: Some("UTC".to_string()),
        refresh_interval: Some(MAINTENANCE_CALENDAR_REFRESH_INTERVAL.to_string()),
        last_modified,
    };

    let events: Vec<ICalendarEvent> = filtered
        .into_iter()
        .map(|ev| to_icalendar_event(ev, input.audience))
        .collect();

    serialize_icalendar(&meta, &events)
}

/// Determines whether a scheduled maintenance event was called off
/// (`MaintenanceCalendar.isCalledOff` + `ScheduledMaintenanceStartUtil`):
/// its current state is in phase [`MaintenanceStatePhase::Over`] AND no timeline row with
/// a `starts_at` ever put it in phase [`MaintenanceStatePhase::InProgress`].
pub fn is_called_off(
    states: &[MaintenanceStateMeta],
    current_state: Option<&MaintenanceStateMeta>,
    timeline: &[MaintenanceTimelineRow],
) -> bool {
    let Some(state) = current_state else {
        return false;
    };
    if state_phase(states, state) != MaintenanceStatePhase::Over {
        return false;
    }
    let mut rows: Vec<&MaintenanceTimelineRow> = timeline
        .iter()
        .filter(|row| row.starts_at.is_some())
        .collect();
    rows.sort_by_key(|row| row.starts_at);
    !rows.into_iter().any(|row| {
        let target = normalize_id(&row.state_id);
        !target.is_empty()
            && states
                .iter()
                .find(|s| normalize_id(&s.id) == target)
                .is_some_and(|s| is_state_in_progress(states, s))
    })
}

/// Phase of `state` in `states` (`ScheduledMaintenanceStartUtil.getPhase`).
pub fn state_phase(
    states: &[MaintenanceStateMeta],
    state: &MaintenanceStateMeta,
) -> MaintenanceStatePhase {
    if is_state_in_progress(states, state) {
        MaintenanceStatePhase::InProgress
    } else if has_state_started(states, state) {
        MaintenanceStatePhase::Over
    } else {
        MaintenanceStatePhase::NotStarted
    }
}

/// Whether an event in `state` has started (`ScheduledMaintenanceStartUtil.hasStarted`).
pub fn has_state_started(states: &[MaintenanceStateMeta], state: &MaintenanceStateMeta) -> bool {
    if let Some(by_flags) = has_started_by_flags(state) {
        return by_flags;
    }
    let Some(placed) = place_state(states, state) else {
        return false;
    };
    if let Some(by_flags) = has_started_by_flags(placed) {
        return by_flags;
    }
    matches!(
        reached_built_in(states, placed),
        Some(BuiltInRole::Ongoing | BuiltInRole::Ended | BuiltInRole::Completed)
    )
}

/// Whether an event in `state` is in progress (`ScheduledMaintenanceStartUtil.isInProgress`).
pub fn is_state_in_progress(states: &[MaintenanceStateMeta], state: &MaintenanceStateMeta) -> bool {
    if let Some(by_flags) = is_in_progress_by_flags(state) {
        return by_flags;
    }
    let Some(placed) = place_state(states, state) else {
        return false;
    };
    if let Some(by_flags) = is_in_progress_by_flags(placed) {
        return by_flags;
    }
    reached_built_in(states, placed) == Some(BuiltInRole::Ongoing)
}

/// Natural sort key matching `Common/Utils/NaturalOrder.ts` + `KeyFromName.ts`:
/// numbered names first by numeric value, then unnumbered names alphabetically with
/// case, accents, and compatibility forms folded, embedded numbers compared numerically,
/// tie-breaking by the whitespace-normalized written name.
pub fn natural_sort_key(text: &str) -> String {
    let written = clean_line(text);
    let folded = encode_numbers(&fold_name(&written));
    let tier = if folded.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        NATURAL_SORT_NUMBERED_TIER
    } else {
        NATURAL_SORT_UNNUMBERED_TIER
    };
    let full = format!("{tier}{folded}{NATURAL_SORT_SEPARATOR}{written}");
    read_up_to_utf16(&full, NATURAL_SORT_KEY_MAX_UTF16).to_string()
}

/// Sorts label names in natural order (`Common/Utils/LabelOrder.sortLabelNames`),
/// after trimming and deduplicating.
pub fn sort_label_names(names: &[String]) -> Vec<String> {
    let mut cleaned = clean_names(names);
    cleaned.sort_by_cached_key(|name| natural_sort_key(name));
    cleaned
}

// ============================================================================
// Internals
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BuiltInRole {
    Scheduled,
    Ongoing,
    Ended,
    Completed,
}

fn has_started_by_flags(state: &MaintenanceStateMeta) -> Option<bool> {
    if state.is_ongoing_state || state.is_ended_state || state.is_resolved_state {
        Some(true)
    } else if state.is_scheduled_state {
        Some(false)
    } else {
        None
    }
}

fn is_in_progress_by_flags(state: &MaintenanceStateMeta) -> Option<bool> {
    if state.is_ongoing_state {
        Some(true)
    } else if state.is_scheduled_state || state.is_ended_state || state.is_resolved_state {
        Some(false)
    } else {
        None
    }
}

fn place_state<'a>(
    states: &'a [MaintenanceStateMeta],
    state: &'a MaintenanceStateMeta,
) -> Option<&'a MaintenanceStateMeta> {
    let target = normalize_id(&state.id);
    if !target.is_empty() {
        if let Some(found) = states.iter().find(|s| normalize_id(&s.id) == target) {
            return Some(found);
        }
    }
    state.order.map(|_| state)
}

fn first_order_for_flag(
    states: &[MaintenanceStateMeta],
    pred: impl Fn(&MaintenanceStateMeta) -> bool,
) -> Option<i32> {
    states
        .iter()
        .filter(|s| pred(s))
        .filter_map(|s| s.order)
        .min()
}

fn reached_built_in(
    states: &[MaintenanceStateMeta],
    row: &MaintenanceStateMeta,
) -> Option<BuiltInRole> {
    let order = row.order?;
    let checks: [(BuiltInRole, Option<i32>); 4] = [
        (
            BuiltInRole::Completed,
            first_order_for_flag(states, |s| s.is_resolved_state),
        ),
        (
            BuiltInRole::Ended,
            first_order_for_flag(states, |s| s.is_ended_state),
        ),
        (
            BuiltInRole::Ongoing,
            first_order_for_flag(states, |s| s.is_ongoing_state),
        ),
        (
            BuiltInRole::Scheduled,
            first_order_for_flag(states, |s| s.is_scheduled_state),
        ),
    ];
    for (role, built_in_order) in checks {
        if let Some(bo) = built_in_order {
            if order >= bo {
                return Some(role);
            }
        }
    }
    None
}

fn normalize_id(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

fn to_icalendar_event(
    event: &MaintenanceCalendarEventInput,
    audience: MaintenanceCalendarAudience,
) -> ICalendarEvent {
    let last_written_at = event
        .updated_at
        .or(event.created_at)
        .unwrap_or(event.starts_at);
    let end = match event.ends_at {
        Some(ends_at) if ends_at > event.starts_at => ends_at,
        _ => event.starts_at + Duration::seconds(MAINTENANCE_CALENDAR_FALLBACK_DURATION_SECS),
    };
    let sequence = event
        .version
        .map(|v| u32::try_from((v - 1).max(0)).unwrap_or(u32::MAX))
        .unwrap_or(0);
    let summary = build_summary(event.title.as_deref());
    let description = build_description(event, audience);
    let url = event
        .url
        .as_deref()
        .map(clean_line)
        .filter(|u| !u.is_empty());
    let categories = sort_label_names(&event.labels);

    ICalendarEvent {
        uid: event_uid(&event.id),
        dt_stamp: last_written_at,
        start: event.starts_at,
        end,
        summary,
        description: (!description.is_empty()).then_some(description),
        location: None,
        url,
        last_modified: Some(last_written_at),
        sequence: Some(sequence),
        status: Some(if event.is_called_off {
            "CANCELLED"
        } else {
            "CONFIRMED"
        }),
        transparency: Some("TRANSPARENT"),
        categories,
    }
}

fn build_summary(title: Option<&str>) -> String {
    let cleaned = title.map(clean_line).unwrap_or_default();
    if cleaned.is_empty() {
        MAINTENANCE_CALENDAR_FALLBACK_TITLE.to_string()
    } else {
        cut_chars(&cleaned, MAINTENANCE_CALENDAR_MAX_SUMMARY_LENGTH)
    }
}

fn build_description(
    event: &MaintenanceCalendarEventInput,
    audience: MaintenanceCalendarAudience,
) -> String {
    let mut sections: Vec<String> = Vec::new();
    if event.is_called_off {
        sections.push(MAINTENANCE_CALENDAR_CALLED_OFF_LINE.to_string());
    }
    let text = event
        .description
        .as_deref()
        .map(clean_paragraphs)
        .unwrap_or_default();
    if !text.is_empty() {
        sections.push(cut_chars(
            &text,
            MAINTENANCE_CALENDAR_MAX_DESCRIPTION_LENGTH,
        ));
    }

    let mut facts: Vec<String> = Vec::new();
    if let Some(state_name) = event
        .state_name
        .as_deref()
        .map(clean_line)
        .filter(|s| !s.is_empty())
    {
        facts.push(format!("Status: {state_name}"));
    }
    let affects = list_names(&event.affects);
    if !affects.is_empty() {
        facts.push(format!("Affects: {affects}"));
    }
    if audience == MaintenanceCalendarAudience::Team {
        let status_pages = list_names(&event.status_pages);
        if !status_pages.is_empty() {
            facts.push(format!("Status pages: {status_pages}"));
        }
    }
    if let Some(url) = event
        .url
        .as_deref()
        .map(clean_line)
        .filter(|u| !u.is_empty())
    {
        facts.push(format!("Details: {url}"));
    }
    if !facts.is_empty() {
        sections.push(facts.join("\n"));
    }
    sections.join("\n\n")
}

fn list_names(names: &[String]) -> String {
    let cleaned = clean_names(names);
    if cleaned.len() <= MAINTENANCE_CALENDAR_MAX_LISTED_NAMES {
        return cleaned.join(", ");
    }
    let shown = &cleaned[..MAINTENANCE_CALENDAR_MAX_LISTED_NAMES];
    let rest = cleaned.len() - shown.len();
    format!("{} and {rest} more", shown.join(", "))
}

fn clean_names(names: &[String]) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    for raw in names {
        let cleaned = clean_line(raw);
        if !cleaned.is_empty() && seen.insert(cleaned.clone()) {
            out.push(cleaned);
        }
    }
    out
}

fn clean_line(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clean_paragraphs(value: &str) -> String {
    let without_cr = value.replace('\r', "");
    let joined = without_cr
        .split('\n')
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n");
    let mut out = String::with_capacity(joined.len());
    let mut newlines = 0usize;
    for ch in joined.chars() {
        if ch == '\n' {
            newlines += 1;
            if newlines <= 2 {
                out.push('\n');
            }
        } else {
            newlines = 0;
            out.push(ch);
        }
    }
    out.trim().to_string()
}

fn cut_chars(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let prefix: String = value.chars().take(keep).collect();
    format!("{}{ELLIPSIS}", prefix.trim_end())
}

fn collapse_slashes(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut prev_slash = false;
    for ch in value.chars() {
        if ch == '/' {
            if !prev_slash {
                out.push('/');
            }
            prev_slash = true;
        } else {
            out.push(ch);
            prev_slash = false;
        }
    }
    out
}

fn read_up_to_utf16(value: &str, max_utf16: usize) -> &str {
    let mut units = 0usize;
    let mut end_byte = 0usize;
    for (idx, ch) in value.char_indices() {
        let len16 = ch.len_utf16();
        if units + len16 > max_utf16 {
            return &value[..idx];
        }
        units += len16;
        end_byte = idx + ch.len_utf8();
    }
    &value[..end_byte]
}

fn transliterate_to_ascii(text: &str) -> String {
    let mut replaced = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            'ß' | 'ẞ' => replaced.push_str("ss"),
            'æ' | 'Æ' => replaced.push_str("ae"),
            'œ' | 'Œ' => replaced.push_str("oe"),
            'ø' | 'Ø' => replaced.push('o'),
            'đ' | 'Đ' | 'ð' | 'Ð' => replaced.push('d'),
            'þ' | 'Þ' => replaced.push_str("th"),
            'ł' | 'Ł' => replaced.push('l'),
            'ı' => replaced.push('i'),
            'ħ' | 'Ħ' => replaced.push('h'),
            'ŧ' | 'Ŧ' => replaced.push('t'),
            'ŋ' | 'Ŋ' => replaced.push_str("ng"),
            'ĸ' => replaced.push('k'),
            other => replaced.push(other),
        }
    }
    replaced
        .nfkd()
        .filter(|ch| !is_combining_mark(*ch))
        .collect()
}

fn fold_name(written_name: &str) -> String {
    let lowered = transliterate_to_ascii(&written_name.to_lowercase()).to_lowercase();
    let mut out = String::with_capacity(lowered.len());
    let mut in_space = false;
    for ch in lowered.chars() {
        if ch.is_whitespace() {
            if !in_space && !out.is_empty() {
                out.push(' ');
                in_space = true;
            }
        } else if !ch.is_control() {
            out.push(ch);
            in_space = false;
        }
    }
    out.trim_end().to_string()
}

fn encode_numbers(folded: &str) -> String {
    let mut out = String::with_capacity(folded.len() + 16);
    let mut chars = folded.chars().peekable();
    while let Some(ch) = chars.next() {
        if !ch.is_ascii_digit() {
            out.push(ch);
            continue;
        }
        let mut digits = String::new();
        digits.push(ch);
        while let Some(next) = chars.next_if(char::is_ascii_digit) {
            digits.push(next);
        }
        let trimmed = digits.trim_start_matches('0');
        let significant = if trimmed.is_empty() { "0" } else { trimmed };
        let capped = &significant[..significant.len().min(NATURAL_SORT_MAX_NUMBER_DIGITS)];
        out.push_str(&format!("{:02}{capped}", capped.len()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ical_shortlink_import_ops::ics_unfold;
    use chrono::TimeZone;

    fn utc(y: i32, m: u32, d: u32, h: u32, min: u32, s: u32) -> Result<DateTime<Utc>, String> {
        Utc.with_ymd_and_hms(y, m, d, h, min, s)
            .single()
            .ok_or_else(|| format!("invalid UTC date {y}-{m}-{d}T{h}:{min}:{s}"))
    }

    fn built_in_states() -> Vec<MaintenanceStateMeta> {
        vec![
            MaintenanceStateMeta {
                id: "st-sched".into(),
                name: "Scheduled".into(),
                order: Some(1),
                is_scheduled_state: true,
                is_ongoing_state: false,
                is_ended_state: false,
                is_resolved_state: false,
            },
            MaintenanceStateMeta {
                id: "st-ongoing".into(),
                name: "Ongoing".into(),
                order: Some(2),
                is_scheduled_state: false,
                is_ongoing_state: true,
                is_ended_state: false,
                is_resolved_state: false,
            },
            MaintenanceStateMeta {
                id: "st-ended".into(),
                name: "Ended".into(),
                order: Some(3),
                is_scheduled_state: false,
                is_ongoing_state: false,
                is_ended_state: true,
                is_resolved_state: false,
            },
            MaintenanceStateMeta {
                id: "st-completed".into(),
                name: "Completed".into(),
                order: Some(4),
                is_scheduled_state: false,
                is_ongoing_state: false,
                is_ended_state: false,
                is_resolved_state: true,
            },
        ]
    }

    /// Exact golden test from Node's `MaintenanceCalendar.test.ts` ("the team's calendar with
    /// one event is exactly this").
    #[test]
    fn team_calendar_golden_matches_node_byte_for_byte() -> Result<(), Box<dyn std::error::Error>> {
        let event = MaintenanceCalendarEventInput {
            id: "6c1f8e2a-4b3d-4e5f-8a9b-0c1d2e3f4a5b".into(),
            title: Some("Database upgrade".into()),
            description: Some("We move the primary database to new hardware.".into()),
            starts_at: utc(2026, 10, 20, 22, 0, 0)?,
            ends_at: Some(utc(2026, 10, 21, 1, 0, 0)?),
            state_name: Some("Scheduled".into()),
            is_called_off: false,
            created_at: Some(utc(2026, 10, 10, 12, 0, 0)?),
            updated_at: Some(utc(2026, 10, 12, 9, 30, 0)?),
            version: Some(3),
            affects: vec!["API".into(), "Website".into()],
            status_pages: vec!["Public status".into()],
            labels: Vec::new(),
            url: Some("https://oneuptime.example.com/dashboard/p/scheduled-maintenance-events/6c1f8e2a-4b3d-4e5f-8a9b-0c1d2e3f4a5b".into()),
        };

        let prod = product_id("OneUptime");
        let body = render_maintenance_calendar(&MaintenanceCalendarInput {
            audience: MaintenanceCalendarAudience::Team,
            name: Some("Acme Production"),
            product_id: &prod,
            events: &[event],
            empty_reason: None,
            is_truncated: false,
        })?;

        let expected = [
            "BEGIN:VCALENDAR",
            "VERSION:2.0",
            "PRODID:-//OneUptime//Scheduled Maintenance//EN",
            "CALSCALE:GREGORIAN",
            "NAME:Acme Production · Maintenance",
            "X-WR-CALNAME:Acme Production · Maintenance",
            "X-WR-CALDESC:Every maintenance event in Acme Production. Calendar apps refr",
            " esh subscribed calendars on their own schedule (Google Calendar every 12 t",
            " o 24 hours)\\, so a change can take a while to appear.",
            "X-WR-TIMEZONE:UTC",
            "REFRESH-INTERVAL;VALUE=DURATION:PT1H",
            "X-PUBLISHED-TTL:PT1H",
            "LAST-MODIFIED:20261012T093000Z",
            "BEGIN:VEVENT",
            "UID:scheduled-maintenance-6c1f8e2a-4b3d-4e5f-8a9b-0c1d2e3f4a5b@oneuptime",
            "DTSTAMP:20261012T093000Z",
            "LAST-MODIFIED:20261012T093000Z",
            "SEQUENCE:2",
            "DTSTART:20261020T220000Z",
            "DTEND:20261021T010000Z",
            "SUMMARY:Database upgrade",
            "DESCRIPTION:We move the primary database to new hardware.\\n\\nStatus: Schedu",
            " led\\nAffects: API\\, Website\\nStatus pages: Public status\\nDetails: https:/",
            " /oneuptime.example.com/dashboard/p/scheduled-maintenance-events/6c1f8e2a-4",
            " b3d-4e5f-8a9b-0c1d2e3f4a5b",
            "URL:https://oneuptime.example.com/dashboard/p/scheduled-maintenance-events/",
            " 6c1f8e2a-4b3d-4e5f-8a9b-0c1d2e3f4a5b",
            "STATUS:CONFIRMED",
            "TRANSP:TRANSPARENT",
            "END:VEVENT",
            "END:VCALENDAR",
            "",
        ]
        .join("\r\n");

        assert_eq!(body, expected);
        Ok(())
    }

    #[test]
    fn window_runs_from_90_days_back_to_end_of_365th_day_ahead(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let win = team_calendar_window(utc(2026, 10, 15, 14, 30, 45)?);
        assert_eq!(win.from, utc(2026, 7, 17, 0, 0, 0)?);
        assert_eq!(win.to, utc(2027, 10, 16, 0, 0, 0)?);
        assert_eq!((win.to - win.from).num_days(), 90 + 365 + 1);
        Ok(())
    }

    #[test]
    fn called_off_distinguishes_cancelled_from_completed_and_handles_custom_states(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut states = built_in_states();
        states.push(MaintenanceStateMeta {
            id: "st-verifying".into(),
            name: "Verifying".into(),
            order: Some(2),
            is_scheduled_state: false,
            is_ongoing_state: false,
            is_ended_state: false,
            is_resolved_state: false,
        });
        states.push(MaintenanceStateMeta {
            id: "st-reviewing".into(),
            name: "Reviewing".into(),
            order: Some(3),
            is_scheduled_state: false,
            is_ongoing_state: false,
            is_ended_state: false,
            is_resolved_state: false,
        });
        // Re-order built-ins so custom states sit strictly between them:
        // Scheduled(1) -> Ongoing(2) -> Verifying(3) -> Ended(4) -> Reviewing(5) -> Completed(6)
        states[0].order = Some(1);
        states[1].order = Some(2);
        states[4].order = Some(3);
        states[2].order = Some(4);
        states[5].order = Some(5);
        states[3].order = Some(6);

        let t0 = utc(2026, 10, 1, 10, 0, 0)?;
        let t1 = utc(2026, 10, 1, 11, 0, 0)?;

        // Scheduled -> Completed (never in progress): called off.
        assert!(is_called_off(
            &states,
            Some(&states[3]),
            &[
                MaintenanceTimelineRow {
                    state_id: "st-sched".into(),
                    starts_at: Some(t0),
                },
                MaintenanceTimelineRow {
                    state_id: "st-completed".into(),
                    starts_at: Some(t1),
                },
            ],
        ));

        // Scheduled -> Reviewing (custom state after Ended, never in progress): called off.
        assert!(is_called_off(
            &states,
            Some(&states[5]),
            &[MaintenanceTimelineRow {
                state_id: "st-sched".into(),
                starts_at: Some(t0),
            }],
        ));

        // Scheduled -> Verifying (custom state between Ongoing and Ended) -> Completed: NOT called off.
        assert!(!is_called_off(
            &states,
            Some(&states[3]),
            &[
                MaintenanceTimelineRow {
                    state_id: "st-sched".into(),
                    starts_at: Some(t0),
                },
                MaintenanceTimelineRow {
                    state_id: "st-verifying".into(),
                    starts_at: Some(t1),
                },
            ],
        ));

        // Timeline row with starts_at = None does not count as having entered Ongoing.
        assert!(is_called_off(
            &states,
            Some(&states[3]),
            &[MaintenanceTimelineRow {
                state_id: "st-ongoing".into(),
                starts_at: None,
            }],
        ));

        // Still Scheduled: not called off.
        assert!(!is_called_off(&states, Some(&states[0]), &[]));
        Ok(())
    }

    #[test]
    fn natural_label_sorting_and_markdown_plain_text_match_node(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let sorted = sort_label_names(&[
            "Production".into(),
            "10. Owner".into(),
            "2. SubCategory".into(),
            "1. Category".into(),
            "Église".into(),
            "eu-west".into(),
            "2. SubCategory".into(),
        ]);
        assert_eq!(
            sorted,
            vec![
                "1. Category",
                "2. SubCategory",
                "10. Owner",
                "Église",
                "eu-west",
                "Production",
            ]
        );

        let plain = maintenance_description_to_plain_text(Some(
            "## Database upgrade\n\nWe move to **Postgres 18**. See [the runbook](https://example.com/runbook) and ![the plan](https://example.com/plan.png).",
        ));
        assert!(plain.contains("Database upgrade"));
        assert!(plain.contains("Postgres 18"));
        assert!(plain.contains("the runbook"));
        assert!(plain.contains("the plan"));
        assert!(!plain.contains("**"));
        assert!(!plain.contains("]("));
        assert!(!plain.contains("##"));

        // Never splits a surrogate pair at the UTF-16 read limit (19,999 'a' + 2-unit emoji).
        let boundary = format!(
            "{}😀 and more",
            "a".repeat(MAINTENANCE_CALENDAR_MAX_MARKDOWN_READ - 1)
        );
        let clipped = maintenance_description_to_plain_text(Some(&boundary));
        assert_eq!(clipped.len(), MAINTENANCE_CALENDAR_MAX_MARKDOWN_READ - 1);
        assert!(clipped.ends_with('a'));

        // Empty calendar omits LAST-MODIFIED and carries Node's exact wording + project name.
        let empty = render_empty_team_calendar(
            "Acme Production",
            "StatusOps // Cloud",
            TEAM_CALENDAR_TURNED_OFF_REASON,
        )?;
        let unfolded = ics_unfold(&empty);
        assert!(unfolded.contains("PRODID:-//StatusOps / Cloud//Scheduled Maintenance//EN\r\n"));
        assert!(unfolded.contains("NAME:Acme Production · Maintenance\r\n"));
        assert!(unfolded.contains("X-WR-CALNAME:Acme Production · Maintenance\r\n"));
        assert!(unfolded.contains("X-WR-TIMEZONE:UTC\r\n"));
        assert!(!unfolded.contains("LAST-MODIFIED:"));
        assert!(!unfolded.contains("BEGIN:VEVENT"));
        assert!(unfolded.contains(
            "Every maintenance event in Acme Production. Calendar apps refresh subscribed calendars on their own schedule (Google Calendar every 12 to 24 hours)\\, so a change can take a while to appear. This calendar link is turned off\\, so it shows no events. Turn it on again from Scheduled Maintenance > Events > Subscribe to calendar."
        ));

        // Truncated calendar appends Node's truncation note and falls back to 1-hour end.
        let truncated_body = render_team_calendar(
            &TeamMaintenanceCalendarData {
                project_name: "Acme".into(),
                events: vec![TeamMaintenanceCalendarEvent {
                    id: "ev-1".into(),
                    title: "   ".into(),
                    description: None,
                    starts_at: utc(2026, 10, 20, 22, 0, 0)?,
                    ends_at: Some(utc(2026, 10, 20, 21, 0, 0)?),
                    state_name: Some("Completed".into()),
                    is_called_off: true,
                    created_at: Some(utc(2026, 10, 10, 12, 0, 0)?),
                    updated_at: None,
                    version: Some(1),
                    monitors: (1..=22).map(|i| format!("M{i}")).collect(),
                    status_pages: vec!["Public".into()],
                    labels: vec!["10. Ten".into(), "2. Two".into()],
                }],
                is_truncated: true,
            },
            "proj-1",
            "https://oneuptime.example.com/dashboard/",
            "OneUptime",
        )?;
        let u = ics_unfold(&truncated_body);
        assert!(u.contains(
            MAINTENANCE_CALENDAR_TRUNCATED_NOTE
                .replace(',', "\\,")
                .as_str()
        ));
        assert!(u.contains("SUMMARY:Scheduled maintenance\r\n"));
        assert!(u.contains("DTSTART:20261020T220000Z\r\n"));
        assert!(u.contains("DTEND:20261020T230000Z\r\n"));
        assert!(u.contains("STATUS:CANCELLED\r\n"));
        assert!(u.contains("SEQUENCE:0\r\n"));
        assert!(u.contains("CATEGORIES:2. Two,10. Ten\r\n"));
        assert!(u.contains(
            "This maintenance was called off.\\n\\nStatus: Completed\\nAffects: M1\\, M2\\,"
        ));
        assert!(u.contains("M20 and 2 more\\nStatus pages: Public\\nDetails: https://oneuptime.example.com/dashboard/proj-1/scheduled-maintenance-events/ev-1"));
        Ok(())
    }
}
