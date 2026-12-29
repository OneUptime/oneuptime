//! What an on-call calendar feed says (`OnCallCalendarFeedUtil`): each schedule's shifts over
//! the feed's window, worked out from its layers and overrides by the shift materializer
//! (`OnCallShiftMaterializer.materializeForSchedules`), as events with Node's words, the
//! "No coverage" events of a schedule or project feed, and the calendar's own name and
//! description, or the empty calendar that says why it shows nothing.
//!
//! Everything here is worked out from its inputs alone, with no clock and no I/O, so the same
//! shifts always make the same bytes: what the body cache and the `ETag` depend on.
//!
//! - An event's UID is its schedule and its start, never its person, so an override that swaps
//!   who is on call changes the event in place; a policy's variant adds the policy, and a gap
//!   has its own.
//! - `DTSTAMP` and `LAST-MODIFIED` are the schedule's last edit and `SEQUENCE` its
//!   `shiftConfigVersion`, so a schedule nobody touched renders byte for byte the same.
//! - Every `DTSTART`/`DTEND` is UTC; the description gives the wall clock in the schedule's zone,
//!   in UTC and in the subscriber's own, on the 12-hour clock for a subscriber who chose it and
//!   on the 24-hour one for everybody else.

use crate::ical_shortlink_import_ops::{serialize_icalendar, ICalendarEvent, ICalendarMeta};
use crate::PlatformError;
use chrono::{DateTime, Duration, NaiveTime, Utc};
use ou_domain_incidents::policy_runs::shift_materializer::{
    Materialized, MaterializedShift, ShiftPolicy, FALLBACK_USER_NAME,
};
use ou_domain_incidents::schedule_math::{LayerConfig, LayerInput, LayerUtil, SimulationCaps};
use ou_domain_incidents::setup_health::schedule::{
    coverage_gaps, Shift, CONTIGUITY_TOLERANCE_SECONDS,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

// ============================================================================
// Constants (`CalendarFeedWindow`, `OnCallCalendarFeedUtil`, `OnCallCalendarFeedRenderer`)
// ============================================================================

/// At most how many "No coverage" events a feed holds, the earliest first (`MAX_GAP_EVENTS`).
pub const MAX_GAP_EVENTS: usize = 100;
/// How long one schedule's shifts over a window are kept (`SCHEDULE_CACHE_TTL_SECONDS`).
pub const SCHEDULE_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(3600);
/// What a feed waits before asking again when nothing can be served
/// (`RENDER_CAP_RETRY_AFTER_SECONDS`).
pub const RENDER_CAP_RETRY_AFTER_SECONDS: u64 = 60;
/// How often a feed's fetches are written down (`BOOKKEEPING_INTERVAL_MS`).
pub const BOOKKEEPING_INTERVAL: Duration = Duration::minutes(5);
/// `PRODID` of every on-call feed.
pub const PRODUCT_ID: &str = "-//OneUptime//On-Call Calendar Feed//EN";
/// How often a calendar app is asked to refresh (`REFRESH_INTERVAL`).
pub const REFRESH_INTERVAL: &str = "PT1H";
/// Each event's category (`CATEGORY`).
pub const CATEGORY: &str = "On-Call";
/// The name of a personal feed (`PERSONAL_CALENDAR_NAME`).
pub const PERSONAL_CALENDAR_NAME: &str = "OneUptime On-Call";
/// The longest name a schedule feed is shown by: Confluence Team Calendars refuses longer
/// (`MAX_SCHEDULE_CALENDAR_NAME_LENGTH`).
pub const MAX_SCHEDULE_CALENDAR_NAME_LENGTH: usize = 28;
/// What every calendar's description says of refreshing (`REFRESH_CAVEAT`).
pub const REFRESH_CAVEAT: &str = "Calendar apps refresh subscribed feeds on their own schedule (Google Calendar every 12-24 h, Outlook on the web about every 3 h, Apple Calendar per its fetch setting), so recent changes can lag.";
/// The last line of every event (`REFRESH_LINE`).
pub const REFRESH_LINE: &str =
    "Changes appear after your calendar app next refreshes (Google Calendar: up to 24 h).";
/// What a shift that has started says (`PAST_SHIFT_LINE`).
pub const PAST_SHIFT_LINE: &str = "Past shifts reflect the current rotation, not who was actually paged — see the On-Call Time Log report.";
/// What a shift no policy pages through says (`NO_POLICY_LINE`).
pub const NO_POLICY_LINE: &str =
    "Not attached to any escalation policy, so it will not page anyone.";
/// The zone of a schedule set in none (`LEGACY_TIMEZONE_NOTE`).
pub const LEGACY_TIMEZONE_NOTE: &str =
    "schedule has no timezone set (expanded in UTC, as paging does)";

/// The feed is turned off (`FEED_DISABLED_REASON`).
pub const FEED_DISABLED_REASON: &str = "This calendar feed is turned off in OneUptime. Turn it back on from the Calendar Feed settings to see shifts here again.";
/// The link was replaced, and is in its 30 days (`TOKEN_ROTATED_REASON`).
pub const TOKEN_ROTATED_REASON: &str = "This calendar link was regenerated in OneUptime. Subscribe to the new link from the Calendar Feed settings; this one will stop working soon.";
/// The project's plan has no calendar feeds (`PLAN_REASON`).
pub const PLAN_REASON: &str = "Calendar feeds need the Growth plan or higher. Upgrade the project's plan in OneUptime to see shifts here.";
/// The personal feed's owner is gone (`USER_MISSING_REASON`).
pub const USER_MISSING_REASON: &str = "The user this calendar link belongs to no longer exists.";
/// The personal feed's owner left the project (`NOT_A_PROJECT_MEMBER_REASON`).
pub const NOT_A_PROJECT_MEMBER_REASON: &str = "You are no longer a member of the project this calendar link belongs to, so it shows no shifts.";
/// The personal feed's owner is on no schedule (`NO_SCHEDULES_REASON`).
pub const NO_SCHEDULES_REASON: &str = "You are not on any on-call schedule in this project right now. Shifts appear here once you are added to a schedule.";
/// The personal feed's owner is not on the schedule its `?schedule=` names
/// (`FILTERED_SCHEDULE_REASON`).
pub const FILTERED_SCHEDULE_REASON: &str =
    "You are not on the on-call schedule this calendar link is filtered to.";
/// The schedule feed's schedule is gone (`SCHEDULE_MISSING_REASON`).
pub const SCHEDULE_MISSING_REASON: &str =
    "The on-call schedule this calendar link belongs to no longer exists.";
/// The project feed's project is gone (`PROJECT_MISSING_REASON`).
pub const PROJECT_MISSING_REASON: &str =
    "The project this calendar link belongs to no longer exists.";
/// The project feed's project has no schedule (`NO_PROJECT_SCHEDULES_REASON`).
pub const NO_PROJECT_SCHEDULES_REASON: &str =
    "This project has no on-call schedules yet. Shifts appear here once a schedule is created.";

/// The one person a layer is expanded with to find the hours it means to cover.
const ENVELOPE_USER_ID: &str = "00000000-0000-4000-8000-000000000000";
/// The engine's one-second seams, merged away in the envelope (`ENVELOPE_MERGE_TOLERANCE_MILLISECONDS`).
const ENVELOPE_MERGE_TOLERANCE_MS: i64 = 1000;
/// Segments this close are made to touch (`SEAM_TOLERANCE_MILLISECONDS`).
const SEAM_TOLERANCE_MS: i64 = 1000;
/// The hole after the last shift is held to the gaps' own threshold
/// (`TRAILING_GAP_TOLERANCE_MILLISECONDS`).
const TRAILING_GAP_TOLERANCE_MS: i64 = CONTIGUITY_TOLERANCE_SECONDS * 1000;
const MILLISECONDS_PER_DAY: i64 = 24 * 60 * 60 * 1000;

// ============================================================================
// Inputs
// ============================================================================

/// Which on-call feed (`OnCallCalendarFeedKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnCallFeedKind {
    /// A person's own shifts.
    Personal,
    /// Everyone's shifts on one schedule.
    Schedule,
    /// Everyone's shifts across a project.
    Project,
}

/// A stretch of time, from `start` until `end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeSpan {
    /// From.
    pub start: DateTime<Utc>,
    /// Until (exclusive).
    pub end: DateTime<Utc>,
}

/// One schedule's shifts over one window, as every feed that reads it shares them for an
/// hour (`CachedScheduleSegments`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleSegments {
    /// The schedule.
    pub schedule_id: String,
    /// Its name.
    pub schedule_name: String,
    /// Its zone, when it has one.
    pub schedule_timezone: Option<String>,
    /// Its project.
    pub project_id: String,
    /// Its `shiftConfigVersion`.
    pub shift_config_version: i64,
    /// Its last edit (`lastModifiedAt`).
    pub last_modified_at: DateTime<Utc>,
    /// Working it out hit the engine's cap: shifts may be missing.
    pub truncated: bool,
    /// Everyone's shifts on it, its policies' variants among them.
    pub shifts: Vec<MaterializedShift>,
    /// Where its layers mean to cover (`envelope`), for the gaps.
    pub envelope: Vec<TimeSpan>,
    /// Working the envelope out hit the engine's cap.
    pub envelope_truncated: bool,
}

/// A schedule a feed is rendered from, as its render names it when its shifts cannot be
/// worked out (`ScheduleInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentsFallback<'a> {
    /// The schedule.
    pub id: &'a str,
    /// Its name.
    pub name: &'a str,
    /// Its zone.
    pub timezone: Option<&'a str>,
    /// Its project.
    pub project_id: &'a str,
    /// Its `shiftConfigVersion`.
    pub shift_config_version: i64,
}

/// Each of `schedules` as the materializer worked it out over `[window_start, window_end)`,
/// with where its layers mean to cover (`renderScheduleSegments`): one that no longer exists
/// has no shifts, and the time it was asked at, `now`, as its last edit.
pub fn segments_from_materialized(
    materialized: &Materialized,
    schedules: &[SegmentsFallback<'_>],
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Vec<ScheduleSegments> {
    let any_truncated = materialized.schedules.iter().any(|info| info.truncated);
    schedules
        .iter()
        .map(|schedule| {
            let info = materialized
                .schedules
                .iter()
                .find(|info| info.schedule_id.to_string() == schedule.id);
            let (envelope, envelope_truncated) =
                match info.and_then(|info| materialized.layers.get(&info.schedule_id)) {
                    Some(layers) => coverage_envelope(layers, window_start, window_end),
                    None => (Vec::new(), false),
                };
            ScheduleSegments {
                schedule_id: schedule.id.to_string(),
                schedule_name: info
                    .map(|info| info.schedule_name.clone())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| schedule.name.to_string()),
                schedule_timezone: info
                    .map(|info| info.schedule_timezone.clone())
                    .unwrap_or_else(|| schedule.timezone.map(str::to_string)),
                project_id: info
                    .map(|info| info.project_id.to_string())
                    .unwrap_or_else(|| schedule.project_id.to_string()),
                shift_config_version: info
                    .map(|info| info.shift_config_version)
                    .unwrap_or(schedule.shift_config_version),
                last_modified_at: info.map(|info| info.last_modified_at).unwrap_or(now),
                truncated: info.map(|info| info.truncated).unwrap_or(any_truncated),
                shifts: materialized
                    .shifts
                    .iter()
                    .filter(|shift| shift.schedule_id.to_string() == schedule.id)
                    .cloned()
                    .collect(),
                envelope,
                envelope_truncated,
            }
        })
        .collect()
}

// ============================================================================
// Identity and links
// ============================================================================

fn epoch_seconds(at: DateTime<Utc>) -> i64 {
    at.timestamp()
}

/// `oncall-<schedule>-<start in seconds>[-<policy>]@oneuptime` (`getShiftUid`).
pub fn shift_uid(shift: &MaterializedShift) -> String {
    let variant = shift
        .policy_variant_of
        .as_ref()
        .map(|variant| format!("-{}", variant.policy_id))
        .unwrap_or_default();
    format!(
        "oncall-{}-{}{variant}@oneuptime",
        shift.schedule_id,
        epoch_seconds(shift.start)
    )
}

/// `oncall-gap-<schedule>-<start in seconds>@oneuptime` (`getGapUid`).
pub fn gap_uid(schedule_id: &str, start: DateTime<Utc>) -> String {
    format!(
        "oncall-gap-{schedule_id}-{}@oneuptime",
        epoch_seconds(start)
    )
}

fn trim_trailing_slash(url: &str) -> &str {
    url.trim_end_matches('/')
}

/// The schedule's page in the dashboard (`getScheduleUrl`).
pub fn schedule_url(dashboard_url: &str, project_id: &str, schedule_id: &str) -> String {
    format!(
        "{}/{project_id}/on-call-duty/schedules/{schedule_id}",
        trim_trailing_slash(dashboard_url)
    )
}

/// The schedule's overrides in the dashboard (`getScheduleOverridesUrl`): where a shift on it is
/// covered, whichever policies page through it.
pub fn schedule_overrides_url(dashboard_url: &str, project_id: &str, schedule_id: &str) -> String {
    let schedule = schedule_url(dashboard_url, project_id, schedule_id);
    format!("{schedule}/overrides")
}

/// The project's On-Call Time Log report (`getTimeLogUrl`).
pub fn time_log_url(dashboard_url: &str, project_id: &str) -> String {
    format!(
        "{}/{project_id}/on-call-duty/user-time-logs",
        trim_trailing_slash(dashboard_url)
    )
}

// ============================================================================
// Names
// ============================================================================

/// Runs of whitespace as one space, trimmed (`cleanName`).
fn clean_name(name: Option<&str>) -> String {
    name.unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// `name` cut to `max` characters, the last an ellipsis (`truncateName`).
fn truncate_name(name: &str, max: usize) -> String {
    if name.chars().count() <= max {
        return name.to_string();
    }
    let kept: String = name.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", kept.trim_end())
}

/// Whether a name reads as an email address (`EMAIL_LIKE_REGEX`,
/// `^[^\s@]{1,64}@[^\s@]{1,253}\.[^\s@]{1,63}$`, its lengths in UTF-16 code units).
fn is_email_like(name: &str) -> bool {
    if name.chars().any(char::is_whitespace) {
        return false;
    }
    let Some((local, domain)) = name.split_once('@') else {
        return false;
    };
    let units = |text: &str| text.encode_utf16().count();
    if domain.contains('@') || !(1..=64).contains(&units(local)) {
        return false;
    }
    domain.char_indices().any(|(at, c)| {
        c == '.'
            && (1..=253).contains(&units(&domain[..at]))
            && (1..=63).contains(&units(&domain[at + 1..]))
    })
}

/// How a person is named in a feed (`getDisplayName`): a personal feed shows whatever the
/// materializer named them, an address included, since it is the subscriber's own; a shared
/// feed never shows an address.
pub fn display_name(name: &str, kind: OnCallFeedKind) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() || (kind != OnCallFeedKind::Personal && is_email_like(trimmed)) {
        return FALLBACK_USER_NAME.to_string();
    }
    trimmed.to_string()
}

/// What names a calendar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CalendarNames {
    /// The schedule feed's schedule.
    pub schedule_name: Option<String>,
    /// The project feed's project.
    pub project_name: Option<String>,
    /// The schedule a personal feed's `?schedule=` names.
    pub filter_schedule_name: Option<String>,
}

/// The calendar's `NAME` and what clients show (`X-WR-CALNAME`) (`buildCalendarName`).
pub fn calendar_name(kind: OnCallFeedKind, names: &CalendarNames) -> (String, String) {
    match kind {
        OnCallFeedKind::Schedule => {
            let name = Some(clean_name(names.schedule_name.as_deref()))
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "On-Call Schedule".to_string());
            let shown = truncate_name(&name, MAX_SCHEDULE_CALENDAR_NAME_LENGTH);
            (name, shown)
        }
        OnCallFeedKind::Project => {
            let project = Some(clean_name(names.project_name.as_deref()))
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "Project".to_string());
            let name = format!("{PERSONAL_CALENDAR_NAME} · {project}");
            (name.clone(), name)
        }
        OnCallFeedKind::Personal => {
            let filter = clean_name(names.filter_schedule_name.as_deref());
            let name = if filter.is_empty() {
                PERSONAL_CALENDAR_NAME.to_string()
            } else {
                format!("{PERSONAL_CALENDAR_NAME} · {filter}")
            };
            (name.clone(), name)
        }
    }
}

/// The calendar's description (`buildCalendarDescription`): what it shows, how calendar apps
/// refresh, and `notes`.
pub fn calendar_description(
    kind: OnCallFeedKind,
    names: &CalendarNames,
    notes: &[String],
) -> String {
    let or = |name: Option<&str>, fallback: &str| {
        Some(clean_name(name))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| fallback.to_string())
    };
    let intro = match kind {
        OnCallFeedKind::Schedule => format!(
            "Everyone's on-call shifts on {} from OneUptime.",
            or(names.schedule_name.as_deref(), "this schedule")
        ),
        OnCallFeedKind::Project => format!(
            "Everyone's on-call shifts across {} from OneUptime.",
            or(names.project_name.as_deref(), "this project")
        ),
        OnCallFeedKind::Personal => {
            let filter = clean_name(names.filter_schedule_name.as_deref());
            if filter.is_empty() {
                "Your on-call shifts from OneUptime.".to_string()
            } else {
                format!("Your on-call shifts on {filter} from OneUptime.")
            }
        }
    };
    let mut parts = vec![intro, REFRESH_CAVEAT.to_string()];
    parts.extend(
        notes
            .iter()
            .map(|note| note.trim().to_string())
            .filter(|note| !note.is_empty()),
    );
    parts.join(" ")
}

/// The name of `zone` as the time zone database spells it, the only spelling a calendar app takes;
/// none for a zone the database does not know (`isValidTimezone`).
fn zone_name(zone: Option<&str>) -> Option<&'static str> {
    zone?.parse::<ou_tz::Tz>().ok().map(ou_tz::Tz::name)
}

/// The calendar's header (`buildCalendarHeader`): its zone, when the database knows it, else
/// UTC.
pub fn calendar_header(
    kind: OnCallFeedKind,
    names: &CalendarNames,
    timezone: Option<&str>,
    last_modified: Option<DateTime<Utc>>,
    notes: &[String],
) -> ICalendarMeta {
    let (name, shown) = calendar_name(kind, names);
    ICalendarMeta {
        product_id: PRODUCT_ID.to_string(),
        name: Some(name),
        display_name: Some(shown),
        description: Some(calendar_description(kind, names, notes)),
        timezone: Some(zone_name(timezone).unwrap_or("UTC").to_string()),
        refresh_interval: Some(REFRESH_INTERVAL.to_string()),
        last_modified,
    }
}

/// The empty calendar every "nothing to show" answer is (`renderEmpty`): `reason` in its
/// description, so a subscriber who looks can tell why their calendar went blank.
pub fn render_empty(
    kind: OnCallFeedKind,
    names: &CalendarNames,
    timezone: Option<&str>,
    reason: &str,
) -> Result<String, PlatformError> {
    let header = calendar_header(kind, names, timezone, None, &[reason.to_string()]);
    serialize_icalendar(&header, &[])
}

// ============================================================================
// Shift -> event
// ============================================================================

/// Each policy once, by name (`getDistinctPolicies`).
fn distinct_policies(policies: &[ShiftPolicy]) -> Vec<&ShiftPolicy> {
    let mut seen = HashSet::new();
    let mut distinct: Vec<&ShiftPolicy> = policies
        .iter()
        .filter(|policy| seen.insert(policy.policy_id))
        .collect();
    distinct.sort_by(|a, b| a.policy_name.cmp(&b.policy_name));
    distinct
}

/// "Payments › Primary (step 1); Billing › Backup (step 2)" (`describePolicies`).
fn describe_policies(policies: &[&ShiftPolicy]) -> String {
    let mut sorted = policies.to_vec();
    sorted.sort_by(|a, b| {
        a.policy_name
            .cmp(&b.policy_name)
            .then(a.rule_order.cmp(&b.rule_order))
            .then_with(|| a.rule_name.cmp(&b.rule_name))
    });
    sorted
        .iter()
        .map(|policy| {
            format!(
                "{} › {} (step {})",
                policy.policy_name, policy.rule_name, policy.rule_order
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// The policies a shift pages through (`getPagingPolicies`): a variant's own policy alone,
/// unless it is somehow not among them.
fn paging_policies(shift: &MaterializedShift) -> Vec<&ShiftPolicy> {
    let Some(variant) = &shift.policy_variant_of else {
        return shift.policies.iter().collect();
    };
    let scoped: Vec<&ShiftPolicy> = shift
        .policies
        .iter()
        .filter(|policy| policy.policy_id == variant.policy_id)
        .collect();
    if scoped.is_empty() {
        shift.policies.iter().collect()
    } else {
        scoped
    }
}

/// The name of the policy `policy_id`, among `policies` (`findPolicyName`).
fn policy_name_of(policies: &[&ShiftPolicy], policy_id: &str) -> String {
    policies
        .iter()
        .find(|policy| policy.policy_id.to_string().eq_ignore_ascii_case(policy_id))
        .map(|policy| policy.policy_name.clone())
        .unwrap_or_else(|| "an escalation policy".to_string())
}

/// The zone a shift's wall clock is written in: the schedule's, or UTC for one set in none
/// (`getScheduleZone`).
fn schedule_zone(shift: &MaterializedShift) -> &'static str {
    zone_name(shift.schedule_timezone.as_deref()).unwrap_or("UTC")
}

/// The shift in the schedule's zone, in UTC and in the subscriber's (`buildShiftTimeLines`).
fn shift_time_lines(
    shift: &MaterializedShift,
    zone: &str,
    is_legacy_zone: bool,
    context: &EventContext<'_>,
) -> Vec<String> {
    let mut zones: Vec<&str> = vec![zone];
    if zone != "UTC" {
        zones.push("UTC");
    }
    let viewer_timezone = zone_name(context.viewer_timezone);
    if let Some(viewer) = viewer_timezone {
        if !zones.contains(&viewer) {
            zones.push(viewer);
        }
    }
    let starts = context.in_zones(shift.start, &zones);
    let ends = context.in_zones(shift.end, &zones);
    zones
        .iter()
        .enumerate()
        .map(|(index, zone)| {
            let range = format!(
                "{} → {}",
                starts.get(index).map(String::as_str).unwrap_or_default(),
                ends.get(index).map(String::as_str).unwrap_or_default()
            );
            if index == 0 {
                let note = if is_legacy_zone {
                    format!("UTC — {LEGACY_TIMEZONE_NOTE}")
                } else {
                    format!("{zone} — schedule zone")
                };
                return format!("Shift: {range} ({note})");
            }
            let label = if *zone == "UTC" && Some(*zone) != viewer_timezone {
                "UTC".to_string()
            } else {
                format!("{zone} (your zone)")
            };
            format!("Shift in {label}: {range}")
        })
        .collect()
}

/// A feed's policy-variant shifts by schedule, each schedule's in a fixed order
/// (`buildVariantIndex`); none when it has none.
type VariantIndex<'a> = HashMap<uuid::Uuid, Vec<&'a MaterializedShift>>;

fn variant_index(shifts: &[MaterializedShift]) -> Option<VariantIndex<'_>> {
    let mut index: VariantIndex<'_> = HashMap::new();
    for shift in shifts
        .iter()
        .filter(|shift| shift.policy_variant_of.is_some())
    {
        index.entry(shift.schedule_id).or_default().push(shift);
    }
    if index.is_empty() {
        return None;
    }
    for bucket in index.values_mut() {
        bucket.sort_by(|a, b| {
            let policy = |shift: &MaterializedShift| {
                shift
                    .policy_variant_of
                    .as_ref()
                    .map(|variant| variant.policy_id.to_string())
                    .unwrap_or_default()
            };
            a.start
                .cmp(&b.start)
                .then(a.end.cmp(&b.end))
                .then_with(|| policy(a).cmp(&policy(b)))
                .then_with(|| a.user_id.cmp(&b.user_id))
        });
    }
    Some(index)
}

/// What a shift says of every policy variant that takes part of it over
/// (`buildVariantMirrorLines`): the same schedule, overlapping, somebody else; the window
/// quoted is the part of this shift taken over.
fn variant_mirror_lines(
    shift: &MaterializedShift,
    index: &VariantIndex<'_>,
    zone: &str,
    context: &EventContext<'_>,
) -> Vec<String> {
    let Some(candidates) = index.get(&shift.schedule_id) else {
        return Vec::new();
    };
    candidates
        .iter()
        .filter_map(|other| {
            let variant = other.policy_variant_of.as_ref()?;
            if other.user_id == shift.user_id {
                return None;
            }
            let from = other.start.max(shift.start);
            let until = other.end.min(shift.end);
            if from >= until {
                return None;
            }
            Some(format!(
                "For {}, {} is paged instead from {} to {}.",
                variant.policy_name,
                display_name(&other.user_name, context.kind),
                context.in_zone(from, zone),
                context.in_zone(until, zone)
            ))
        })
        .collect()
}

/// An event's summary (`buildSummary`).
pub fn shift_summary(shift: &MaterializedShift, kind: OnCallFeedKind) -> String {
    let schedule = Some(clean_name(Some(&shift.schedule_name)))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Schedule".to_string());
    let mut summary = format!("On-call · {schedule}");
    let distinct = distinct_policies(&shift.policies);
    if let Some(variant) = &shift.policy_variant_of {
        summary.push_str(&format!(" · {}", variant.policy_name));
    } else if let (OnCallFeedKind::Personal, [only]) = (kind, distinct.as_slice()) {
        summary.push_str(&format!(" · {}", only.policy_name));
    }
    if let Some(cover) = &shift.override_of {
        summary.push_str(&format!(
            " (covering for {})",
            display_name(&cover.original_user_name, kind)
        ));
    }
    if kind == OnCallFeedKind::Personal {
        return summary;
    }
    format!("{} · {summary}", display_name(&shift.user_name, kind))
}

/// What an event's description is written with besides its shift.
struct EventContext<'a> {
    kind: OnCallFeedKind,
    dashboard_url: &'a str,
    viewer_timezone: Option<&'a str>,
    is_twelve_hour: bool,
    variants: Option<VariantIndex<'a>>,
    now: DateTime<Utc>,
}

impl EventContext<'_> {
    /// `at` in each of `zones`, on the feed's clock (`formatInZones`).
    fn in_zones(&self, at: DateTime<Utc>, zones: &[&str]) -> Vec<String> {
        ou_workers::node_dates::dates_in_timezones(at, zones, self.is_twelve_hour)
    }

    /// `at` in `zone`, as the shift's lines write it (`formatInZone`).
    fn in_zone(&self, at: DateTime<Utc>, zone: &str) -> String {
        self.in_zones(at, &[zone])
            .into_iter()
            .next()
            .unwrap_or_default()
    }
}

/// An event's description (`buildDescription`).
fn shift_description(shift: &MaterializedShift, context: &EventContext<'_>) -> String {
    let kind = context.kind;
    let project_id = shift.project_id.to_string();
    let user_name = display_name(&shift.user_name, kind);
    let original = shift
        .override_of
        .as_ref()
        .map(|cover| display_name(&cover.original_user_name, kind));
    let mut lines = vec![format!(
        "Who: {user_name}{}",
        original
            .as_deref()
            .map(|name| format!(", covering for {name}"))
            .unwrap_or_default()
    )];

    let zone = schedule_zone(shift);
    let is_legacy_zone = zone_name(shift.schedule_timezone.as_deref()).is_none();
    let schedule = Some(clean_name(Some(&shift.schedule_name)))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Schedule".to_string());
    lines.push(format!(
        "Schedule: {schedule} ({})",
        if is_legacy_zone {
            LEGACY_TIMEZONE_NOTE
        } else {
            zone
        }
    ));
    if let Some(layer) = shift.layer_name.as_deref().filter(|name| !name.is_empty()) {
        lines.push(format!("Layer: {layer}"));
    }
    lines.extend(shift_time_lines(shift, zone, is_legacy_zone, context));

    let distinct = distinct_policies(&shift.policies);
    let paging = paging_policies(shift);
    if paging.is_empty() {
        lines.push(NO_POLICY_LINE.to_string());
    } else {
        let label = if kind == OnCallFeedKind::Personal {
            "Pages you via"
        } else {
            "Pages via"
        };
        lines.push(format!("{label}: {}", describe_policies(&paging)));
    }

    if let Some(cover) = &shift.override_of {
        let named = |id: &Option<String>| id.clone().filter(|id| !id.is_empty());
        let on_schedule = named(&cover.on_call_duty_policy_schedule_id);
        let scope = match (on_schedule, named(&cover.on_call_duty_policy_id)) {
            (Some(_), _) => "scoped to this schedule".to_string(),
            (None, Some(policy)) => format!("scoped to {}", policy_name_of(&distinct, &policy)),
            (None, None) => "global override".to_string(),
        };
        let from = context.in_zone(cover.override_starts_at, zone);
        let until = context.in_zone(cover.override_ends_at, zone);
        let original = original.as_deref().unwrap_or_default();
        lines.push(if cover.is_skip {
            format!("Skipped: {original} is away from {from} to {until}, so the next person in the rotation has this turn ({scope})")
        } else {
            format!("Override: {original} → {user_name} from {from} to {until} ({scope})")
        });
    }

    if let Some(variant) = &shift.policy_variant_of {
        let instead_of = original.as_deref().unwrap_or("the rostered user");
        lines.push(if kind == OnCallFeedKind::Personal {
            format!(
                "For {} you are paged instead of {instead_of} because of a policy-specific override.",
                variant.policy_name
            )
        } else {
            format!(
                "For {}, {user_name} is paged instead of {instead_of} because of a policy-specific override.",
                variant.policy_name
            )
        });
    } else if let Some(index) = &context.variants {
        lines.extend(variant_mirror_lines(shift, index, zone, context));
    }

    if shift.start < context.now {
        lines.push(format!(
            "{PAST_SHIFT_LINE} {}",
            time_log_url(context.dashboard_url, &project_id)
        ));
    }
    let schedule_id = shift.schedule_id.to_string();
    lines.push(format!(
        "Need cover? {}",
        schedule_overrides_url(context.dashboard_url, &project_id, &schedule_id)
    ));
    lines.push(REFRESH_LINE.to_string());
    lines.join("\n")
}

/// A shift as an event (`shiftToEvent`).
fn shift_event(shift: &MaterializedShift, context: &EventContext<'_>) -> ICalendarEvent {
    ICalendarEvent {
        uid: shift_uid(shift),
        dt_stamp: shift.last_modified_at,
        start: shift.start,
        end: shift.end,
        summary: shift_summary(shift, context.kind),
        description: Some(shift_description(shift, context)),
        location: None,
        url: Some(schedule_url(
            context.dashboard_url,
            &shift.project_id.to_string(),
            &shift.schedule_id.to_string(),
        )),
        last_modified: Some(shift.last_modified_at),
        sequence: Some(sequence_of(shift.shift_config_version)),
        status: Some("CONFIRMED"),
        transparency: Some("TRANSPARENT"),
        categories: vec![CATEGORY.to_string()],
    }
}

fn sequence_of(version: i64) -> u32 {
    u32::try_from(version.max(0)).unwrap_or(u32::MAX)
}

/// By start, then schedule, then shift key (`MaterializedShiftUtil.sortByStart`).
pub fn sort_by_start(shifts: &mut [MaterializedShift]) {
    let key = |shift: &MaterializedShift| {
        let base = format!("{}:{}", shift.schedule_id, epoch_seconds(shift.start));
        match &shift.policy_variant_of {
            Some(variant) => format!("{base}:{}", variant.policy_id),
            None => base,
        }
    };
    shifts.sort_by(|a, b| {
        a.start
            .cmp(&b.start)
            .then_with(|| a.schedule_id.to_string().cmp(&b.schedule_id.to_string()))
            .then_with(|| key(a).cmp(&key(b)))
    });
}

// ============================================================================
// Window
// ============================================================================

/// What fits a feed under its maximum (`WindowShrinkResult`).
#[derive(Debug, Clone)]
pub struct WindowFit {
    /// The shifts that overlap the window, by start, at most the maximum.
    pub shifts: Vec<MaterializedShift>,
    /// Where the window ends now.
    pub feed_end: DateTime<Utc>,
    /// Whether anything was cut.
    pub truncated: bool,
    /// How many whole days were cut off its end.
    pub days_dropped: i64,
}

/// The shifts that overlap `[feed_start, feed_end)`, kept under `max_events` by cutting whole
/// UTC days off the end of the window, the nearest future mattering most; when the first day
/// alone holds more, the cut falls at the first shift left out (`shrinkWindowToFit`).
pub fn shrink_window_to_fit(
    shifts: &[MaterializedShift],
    feed_start: DateTime<Utc>,
    feed_end: DateTime<Utc>,
    max_events: usize,
) -> WindowFit {
    let mut in_window: Vec<MaterializedShift> = shifts
        .iter()
        .filter(|shift| shift.start < feed_end && shift.end > feed_start)
        .cloned()
        .collect();
    sort_by_start(&mut in_window);
    let Some(first_excluded) = in_window.get(max_events).map(|shift| shift.start) else {
        return WindowFit {
            shifts: in_window,
            feed_end,
            truncated: false,
            days_dropped: 0,
        };
    };
    let day_start = first_excluded
        .date_naive()
        .and_time(NaiveTime::MIN)
        .and_utc();
    let new_end = if day_start <= feed_start {
        first_excluded
    } else {
        day_start
    };
    in_window.retain(|shift| shift.start < new_end);
    // Past the maximum even so, only shifts under way at the start are left: cut there.
    in_window.truncate(max_events);
    let dropped_ms = (feed_end - new_end).num_milliseconds();
    WindowFit {
        shifts: in_window,
        feed_end: new_end,
        truncated: true,
        days_dropped: ((dropped_ms + MILLISECONDS_PER_DAY - 1).div_euclid(MILLISECONDS_PER_DAY))
            .max(0),
    }
}

// ============================================================================
// Coverage gaps
// ============================================================================

/// `segments` sorted by start, and merged where they overlap or lie within `tolerance_ms`
/// (`mergeSegments`).
fn merge_segments(segments: &[TimeSpan], tolerance_ms: i64) -> Vec<TimeSpan> {
    let mut sorted: Vec<TimeSpan> = segments
        .iter()
        .filter(|segment| segment.end > segment.start)
        .copied()
        .collect();
    sorted.sort_by_key(|segment| segment.start);
    let mut merged: Vec<TimeSpan> = Vec::new();
    for segment in sorted {
        if let Some(last) = merged.last_mut() {
            if segment.start <= last.end + Duration::milliseconds(tolerance_ms) {
                if segment.end > last.end {
                    last.end = segment.end;
                }
                continue;
            }
        }
        merged.push(segment);
    }
    merged
}

fn floor_to_minute(at: DateTime<Utc>) -> DateTime<Utc> {
    let ms = at.timestamp_millis().div_euclid(60_000) * 60_000;
    DateTime::from_timestamp_millis(ms).unwrap_or(at)
}

/// The engine's `:01` starts and `:59` ends on the minute, and segments a second apart made to
/// touch (`ShiftSeamUtil.normalizeSeams`).
fn normalize_seams(segments: &[TimeSpan]) -> Vec<TimeSpan> {
    use chrono::Timelike as _;
    let mut normalized: Vec<TimeSpan> = segments
        .iter()
        .map(|segment| {
            let start = if segment.start.second() == 1 {
                floor_to_minute(segment.start)
            } else {
                segment.start
            };
            let end = if segment.end.second() == 59 {
                floor_to_minute(segment.end) + Duration::minutes(1)
            } else {
                segment.end
            };
            if segment.end > segment.start && end > start {
                TimeSpan { start, end }
            } else {
                *segment
            }
        })
        .collect();
    normalized.sort_by(|a, b| a.start.cmp(&b.start).then(a.end.cmp(&b.end)));
    for index in 1..normalized.len() {
        let next_start = normalized[index].start;
        let segment = &mut normalized[index - 1];
        let delta = (next_start - segment.end).num_milliseconds();
        if (0..=SEAM_TOLERANCE_MS).contains(&delta) {
            segment.end = next_start;
        }
    }
    normalized
}

/// Where a schedule's layers mean to cover, whoever is in them and whenever each starts
/// (`computeCoverageEnvelope`): each layer worked out with one person from the window's start,
/// which is its restricted hours, off its holidays, merged.
pub fn coverage_envelope(
    layers: &[LayerInput],
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
) -> (Vec<TimeSpan>, bool) {
    let mut segments = Vec::new();
    let mut truncated = false;
    for layer in layers {
        let synthetic = LayerInput {
            layer_id: layer.layer_id.clone(),
            priority: layer.priority,
            users: vec![ENVELOPE_USER_ID.to_string()],
            config: LayerConfig {
                start_date_time_of_layer: window_start,
                ..layer.config.clone()
            },
            holidays: layer.holidays.clone(),
        };
        let (events, capped, _) = LayerUtil::get_layer_events_with_meta(
            &synthetic,
            window_start,
            window_end,
            SimulationCaps::calendar_feed(),
        );
        truncated = truncated || capped;
        segments.extend(events.iter().map(|event| TimeSpan {
            start: event.starts_at,
            end: event.ends_at,
        }));
    }
    (
        merge_segments(&normalize_seams(&segments), ENVELOPE_MERGE_TOLERANCE_MS),
        truncated,
    )
}

/// A gap as an event (`gapToEvent`).
fn gap_event(gap: TimeSpan, segments: &ScheduleSegments, dashboard_url: &str) -> ICalendarEvent {
    let schedule = Some(clean_name(Some(&segments.schedule_name)))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Schedule".to_string());
    let url = schedule_url(dashboard_url, &segments.project_id, &segments.schedule_id);
    ICalendarEvent {
        uid: gap_uid(&segments.schedule_id, gap.start),
        dt_stamp: segments.last_modified_at,
        start: gap.start,
        end: gap.end,
        summary: format!("No coverage · {schedule}"),
        description: Some(
            [
                format!("Nobody is on call for {schedule} during this time, although a layer is meant to cover it."),
                format!("Fix the rotation: {url}"),
                REFRESH_LINE.to_string(),
            ]
            .join("\n"),
        ),
        location: None,
        url: Some(url),
        last_modified: Some(segments.last_modified_at),
        sequence: Some(sequence_of(segments.shift_config_version)),
        status: Some("CONFIRMED"),
        transparency: Some("TRANSPARENT"),
        categories: vec![CATEGORY.to_string()],
    }
}

/// One schedule's "No coverage" events (`buildCoverageGapEvents`): every hole before, between
/// and after its shifts within `[feed_start, feed_end)` where a layer means to cover, clipped
/// to those hours, at least `minimum_gap_seconds` long, the earliest `max_gap_events` of them;
/// and whether there were more.
pub fn coverage_gap_events(
    segments: &ScheduleSegments,
    feed_start: DateTime<Utc>,
    feed_end: DateTime<Utc>,
    minimum_gap_seconds: i64,
    dashboard_url: &str,
    max_gap_events: usize,
) -> (Vec<ICalendarEvent>, bool) {
    let mut shifts: Vec<Shift> = segments
        .shifts
        .iter()
        .map(|shift| Shift {
            user_id: String::new(),
            start: shift.start,
            end: shift.end,
        })
        .collect();
    shifts.sort_by_key(|shift| shift.start);
    let mut raw: Vec<TimeSpan> =
        coverage_gaps(&shifts, feed_start, feed_end, CONTIGUITY_TOLERANCE_SECONDS)
            .into_iter()
            .map(|(start, end)| TimeSpan { start, end })
            .collect();
    // The feed's end is the horizon its envelope was worked out to, so a rotation that stops
    // inside the window shows the rest of it as a gap too.
    if let Some(covered_until) = shifts.iter().map(|shift| shift.end).max() {
        if (feed_end - covered_until).num_milliseconds() > TRAILING_GAP_TOLERANCE_MS {
            raw.push(TimeSpan {
                start: covered_until,
                end: feed_end,
            });
        }
    }
    let clipped: Vec<TimeSpan> = segments
        .envelope
        .iter()
        .map(|segment| TimeSpan {
            start: segment.start.max(feed_start),
            end: segment.end.min(feed_end),
        })
        .filter(|segment| segment.end > segment.start)
        .collect();
    let envelope = merge_segments(&clipped, ENVELOPE_MERGE_TOLERANCE_MS);
    let mut pieces = Vec::new();
    for gap in &raw {
        for meant in &envelope {
            let start = gap.start.max(meant.start);
            let end = gap.end.min(meant.end);
            if end > start {
                pieces.push(TimeSpan { start, end });
            }
        }
    }
    let minimum = Duration::seconds(minimum_gap_seconds.max(0));
    let gaps: Vec<TimeSpan> = merge_segments(&pieces, 0)
        .into_iter()
        .filter(|gap| gap.end - gap.start >= minimum)
        .collect();
    let truncated = gaps.len() > max_gap_events;
    let events = gaps
        .into_iter()
        .take(max_gap_events)
        .map(|gap| gap_event(gap, segments, dashboard_url))
        .collect();
    (events, truncated)
}

/// Every schedule's "No coverage" events, the earliest [`MAX_GAP_EVENTS`] of them, and whether
/// there were more (`OnCallCalendarFeedRenderer.buildGapEvents`).
pub fn feed_gap_events(
    all: &[ScheduleSegments],
    feed_start: DateTime<Utc>,
    feed_end: DateTime<Utc>,
    minimum_gap_minutes: i64,
    dashboard_url: &str,
) -> (Vec<ICalendarEvent>, bool) {
    let minimum_gap_seconds = minimum_gap_minutes.max(0).saturating_mul(60);
    let mut collected = Vec::new();
    let mut truncated = false;
    for segments in all {
        let (events, more) = coverage_gap_events(
            segments,
            feed_start,
            feed_end,
            minimum_gap_seconds,
            dashboard_url,
            MAX_GAP_EVENTS,
        );
        truncated = truncated || more;
        collected.extend(events);
    }
    collected.sort_by_key(|event| event.start);
    if collected.len() > MAX_GAP_EVENTS {
        collected.truncate(MAX_GAP_EVENTS);
        return (collected, true);
    }
    (collected, truncated)
}

// ============================================================================
// Whole calendars
// ============================================================================

/// What a feed is written from (`FeedRenderInput`).
#[derive(Debug)]
pub struct FeedRender<'a> {
    /// Which feed.
    pub kind: OnCallFeedKind,
    /// The shifts that become events.
    pub shifts: &'a [MaterializedShift],
    /// Every shift of the feed's schedules before a personal feed keeps its owner's: what an
    /// event's description may need to say of the others (`contextShifts`).
    pub context_shifts: &'a [MaterializedShift],
    /// The dashboard's address.
    pub dashboard_url: &'a str,
    /// The subscriber's zone.
    pub viewer_timezone: Option<&'a str>,
    /// Whether the subscriber chose the 12-hour clock. Else times are on the 24-hour one, as in a
    /// feed that others read.
    pub is_twelve_hour: bool,
    /// The calendar's zone.
    pub calendar_timezone: Option<&'a str>,
    /// What names the calendar.
    pub names: &'a CalendarNames,
    /// What the description says besides (a window cut short, a schedule too complex).
    pub notes: &'a [String],
    /// The "No coverage" events.
    pub gap_events: Vec<ICalendarEvent>,
    /// When the feed is rendered: a shift that has started says so.
    pub now: DateTime<Utc>,
}

/// A rendered feed (`FeedRenderResult`).
#[derive(Debug, Clone)]
pub struct RenderedFeed {
    /// The calendar.
    pub body: String,
    /// How many events it holds.
    pub event_count: usize,
}

/// The feed as a calendar (`OnCallCalendarFeedUtil.render`): an event per shift, then the gaps,
/// by start and UID, under a header whose `LAST-MODIFIED` is the latest of their edits.
pub fn render(input: FeedRender<'_>) -> Result<RenderedFeed, PlatformError> {
    let mut shifts = input.shifts.to_vec();
    sort_by_start(&mut shifts);
    let context = EventContext {
        kind: input.kind,
        dashboard_url: input.dashboard_url,
        viewer_timezone: input.viewer_timezone,
        is_twelve_hour: input.is_twelve_hour,
        variants: variant_index(input.context_shifts),
        now: input.now,
    };
    let mut events: Vec<ICalendarEvent> = shifts
        .iter()
        .map(|shift| shift_event(shift, &context))
        .collect();
    let last_modified = shifts
        .iter()
        .map(|shift| shift.last_modified_at)
        .chain(input.gap_events.iter().map(|event| event.dt_stamp))
        .max();
    events.extend(input.gap_events);
    events.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.uid.cmp(&b.uid)));
    let header = calendar_header(
        input.kind,
        input.names,
        input.calendar_timezone.or(input.viewer_timezone),
        last_modified,
        input.notes,
    );
    Ok(RenderedFeed {
        event_count: events.len(),
        body: serialize_icalendar(&header, &events)?,
    })
}

// ============================================================================
// Fetch bookkeeping (`OnCallCalendarAPI`)
// ============================================================================

/// The kind of calendar app a fetch came from, from its `User-Agent` (`classifyCalendarClient`):
/// the raw string is never kept, as it can carry device identifiers.
pub fn classify_calendar_client(user_agent: Option<&str>) -> Option<&'static str> {
    let raw = user_agent.unwrap_or_default().trim();
    if raw.is_empty() {
        return None;
    }
    let value = raw.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|needle| value.contains(needle));
    Some(if has(&["google-calendar", "googlecalendar"]) {
        "Google Calendar"
    } else if has(&[
        "outlook",
        "microsoft office",
        "exchange",
        "microsoft-cryptoapi",
    ]) {
        "Microsoft Outlook"
    } else if has(&[
        "calendaragent",
        "dataaccessd",
        "ios/",
        "macos/",
        "darwin",
        "ical",
    ]) {
        "Apple Calendar"
    } else if has(&["thunderbird", "lightning"]) {
        "Thunderbird"
    } else if has(&["okhttp", "android"]) {
        "Android app"
    } else if has(&["mozilla", "chrome", "safari", "firefox", "edge"]) {
        "Browser"
    } else if has(&["curl", "wget"]) {
        "Command line"
    } else {
        "Other"
    })
}

/// Whether a fetch is written down (`shouldRecordFetch`): a `GET` (a `HEAD` asks whether
/// anything changed, and reads nothing), and at most once in [`BOOKKEEPING_INTERVAL`].
pub fn should_record_fetch(
    is_get: bool,
    last_fetched_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> bool {
    is_get && last_fetched_at.is_none_or(|last| now - last >= BOOKKEEPING_INTERVAL)
}

// ============================================================================
// /my-shifts (`readMyShiftsWindow`, `materializeUserShifts`, `MaterializedShiftUtil.toJSON`)
// ============================================================================

/// How many days `/my-shifts` answers from `from` when no `to` is given
/// (`MY_SHIFTS_DEFAULT_DAYS`).
pub const MY_SHIFTS_DEFAULT_DAYS: i64 = 30;

/// The most days it answers at once (`MY_SHIFTS_MAX_DAYS`).
pub const MY_SHIFTS_MAX_DAYS: i64 = 120;

/// The window `/my-shifts` answers (`readMyShiftsWindow`): `from` (now when absent) to `to`
/// ([`MY_SHIFTS_DEFAULT_DAYS`] after `from` when absent), each read as `OneUptimeDate`
/// reads a date, then moved into the range a feed can reach, `max_past_days` before `now`
/// to `max_future_days` after it, and cut to [`MY_SHIFTS_MAX_DAYS`]: never refused for
/// being too wide or too far. A `to` no later than the `from` moved in is the default span
/// from it. Refused in Node's words for a date it cannot read, or a `to` not after `from`.
pub fn my_shifts_window(
    from: Option<&str>,
    to: Option<&str>,
    now: DateTime<Utc>,
    max_past_days: i64,
    max_future_days: i64,
) -> Result<(DateTime<Utc>, DateTime<Utc>), &'static str> {
    let from = from.filter(|text| !text.trim().is_empty());
    let to = to.filter(|text| !text.trim().is_empty());
    let mut start = match from {
        Some(text) => {
            crate::service_map_details::read_moment(text).ok_or("from must be an ISO 8601 date.")?
        }
        None => now,
    };
    let mut end = match to {
        Some(text) => {
            crate::service_map_details::read_moment(text).ok_or("to must be an ISO 8601 date.")?
        }
        None => start + Duration::days(MY_SHIFTS_DEFAULT_DAYS),
    };
    if end <= start {
        return Err("to must be after from.");
    }
    // The range a feed can reach: 240 days wide, so a window always fits in it.
    let earliest_start = now - Duration::days(max_past_days);
    let latest_end = now + Duration::days(max_future_days);
    let latest_start = latest_end - Duration::days(1);
    start = start.clamp(earliest_start, latest_start);
    if end <= start {
        end = start + Duration::days(MY_SHIFTS_DEFAULT_DAYS);
    }
    end = end
        .min(start + Duration::days(MY_SHIFTS_MAX_DAYS))
        .min(latest_end);
    Ok((start, end))
}

/// The whole UTC days around `[from, to)` whose schedules' shifts `/my-shifts` reads
/// (`materializeUserShifts`): a client asking from now every few minutes reads the same
/// worked-out schedules as the feeds do.
pub fn my_shifts_days(from: DateTime<Utc>, to: DateTime<Utc>) -> (DateTime<Utc>, DateTime<Utc>) {
    let midnight = |at: DateTime<Utc>| at.date_naive().and_time(NaiveTime::MIN).and_utc();
    let end_day = midnight(to);
    let end = if to > end_day {
        end_day + Duration::days(1)
    } else {
        end_day
    };
    (midnight(from), end)
}

/// A moment as JavaScript's `toISOString` writes it.
pub fn iso_millis(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// A rule that pages a shift, as Node's JSON gives it (`MaterializedShiftPolicy`): a policy
/// with no rule has the rule as `""`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ShiftPolicyJson<'a> {
    policy_id: String,
    policy_name: &'a str,
    rule_id: String,
    rule_name: &'a str,
    rule_order: i64,
}

impl<'a> ShiftPolicyJson<'a> {
    fn of(policy: &'a ShiftPolicy) -> Self {
        Self {
            policy_id: policy.policy_id.to_string(),
            policy_name: &policy.policy_name,
            rule_id: policy
                .rule_id
                .map(|rule| rule.to_string())
                .unwrap_or_default(),
            rule_name: &policy.rule_name,
            rule_order: policy.rule_order,
        }
    }
}

/// The policy a shift is a shift of only (`MaterializedShiftPolicyVariant`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ShiftVariantJson<'a> {
    policy_id: String,
    policy_name: &'a str,
    global_user_id: &'a str,
}

/// Whom a shift's person covers for, as its content hash reads it: the policy as `null`
/// when it is global, and `isSkip` only for a skip.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct HashedOverride<'a> {
    original_user_id: &'a str,
    original_user_name: &'a str,
    override_starts_at: String,
    override_ends_at: String,
    on_call_duty_policy_id: Option<&'a str>,
    #[serde(skip_serializing_if = "is_false")]
    is_skip: bool,
}

/// What a shift's content hash is taken over, key by key in Node's order
/// (`computeContentHash`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct HashedShift<'a> {
    schedule_id: String,
    schedule_name: &'a str,
    schedule_timezone: Option<&'a str>,
    project_name: Option<&'a str>,
    user_id: &'a str,
    user_name: &'a str,
    start: String,
    end: String,
    coverage_seconds: i64,
    layer_id: Option<&'a str>,
    layer_name: Option<&'a str>,
    #[serde(rename = "override")]
    override_of: Option<HashedOverride<'a>>,
    policy_variant_of: Option<ShiftVariantJson<'a>>,
    policies: Vec<ShiftPolicyJson<'a>>,
}

/// Whom a shift's person covers for, as `/my-shifts` gives it
/// (`MaterializedShiftOverrideJson`): the policy only when the override is for one, and
/// `isSkip` only for a skip.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ShiftOverrideJson<'a> {
    original_user_id: &'a str,
    original_user_name: &'a str,
    override_starts_at: String,
    override_ends_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    on_call_duty_policy_id: Option<&'a str>,
    #[serde(skip_serializing_if = "is_false")]
    is_skip: bool,
}

/// One shift as `/my-shifts` answers it (`MaterializedShiftJson`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ShiftJson<'a> {
    shift_key: String,
    content_hash: String,
    project_id: String,
    schedule_id: String,
    schedule_name: &'a str,
    schedule_timezone: Option<&'a str>,
    user_id: &'a str,
    user_name: &'a str,
    start: String,
    end: String,
    coverage_seconds: i64,
    policies: Vec<ShiftPolicyJson<'a>>,
    is_past: bool,
    last_modified_at: String,
    shift_config_version: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    project_name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    layer_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    layer_name: Option<&'a str>,
    #[serde(rename = "override", skip_serializing_if = "Option::is_none")]
    override_of: Option<ShiftOverrideJson<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    policy_variant_of: Option<ShiftVariantJson<'a>>,
}

/// `${scheduleId}:${start in seconds}`, and `:${policy}` for a policy's own shift
/// (`MaterializedShiftUtil.buildShiftKey`).
pub fn shift_key(shift: &MaterializedShift) -> String {
    let base = format!("{}:{}", shift.schedule_id, epoch_seconds(shift.start));
    match &shift.policy_variant_of {
        Some(variant) => format!("{base}:{}", variant.policy_id),
        None => base,
    }
}

/// How long a shift is on call, in whole seconds (`coverageSeconds`): its span, since a shift
/// is one unbroken stretch once its seams are normalised.
pub fn coverage_seconds(shift: &MaterializedShift) -> i64 {
    let millis = (shift.end - shift.start).num_milliseconds();
    // `Math.round`: halves up.
    (millis + 500).div_euclid(1000)
}

fn variant_json(shift: &MaterializedShift) -> Option<ShiftVariantJson<'_>> {
    shift
        .policy_variant_of
        .as_ref()
        .map(|variant| ShiftVariantJson {
            policy_id: variant.policy_id.to_string(),
            policy_name: &variant.policy_name,
            global_user_id: &variant.global_user_id,
        })
}

/// The sha256 of what a subscriber sees of `shift`, as hex (`computeContentHash`): any change
/// of its person, its end, its layer, its policies or whom it covers for changes it; its
/// identity, version and last edit do not.
pub fn content_hash(shift: &MaterializedShift, project_name: Option<&str>) -> String {
    let hashed = HashedShift {
        schedule_id: shift.schedule_id.to_string(),
        schedule_name: &shift.schedule_name,
        schedule_timezone: shift.schedule_timezone.as_deref(),
        project_name,
        user_id: &shift.user_id,
        user_name: &shift.user_name,
        start: iso_millis(shift.start),
        end: iso_millis(shift.end),
        coverage_seconds: coverage_seconds(shift),
        layer_id: shift.layer_id.as_deref(),
        layer_name: shift.layer_name.as_deref(),
        override_of: shift.override_of.as_ref().map(|cover| HashedOverride {
            original_user_id: &cover.original_user_id,
            original_user_name: &cover.original_user_name,
            override_starts_at: iso_millis(cover.override_starts_at),
            override_ends_at: iso_millis(cover.override_ends_at),
            on_call_duty_policy_id: cover.on_call_duty_policy_id.as_deref(),
            is_skip: cover.is_skip,
        }),
        policy_variant_of: variant_json(shift),
        policies: shift.policies.iter().map(ShiftPolicyJson::of).collect(),
    };
    let text = serde_json::to_string(&hashed).unwrap_or_default();
    hex::encode(<sha2::Sha256 as sha2::Digest>::digest(text.as_bytes()))
}

/// `shift` as `/my-shifts` answers it (`MaterializedShiftUtil.toJSON`), named in its
/// project's name when it has one, and past when it started before `now`.
pub fn my_shift_json(
    shift: &MaterializedShift,
    project_name: Option<&str>,
    now: DateTime<Utc>,
) -> serde_json::Value {
    let json = ShiftJson {
        shift_key: shift_key(shift),
        content_hash: content_hash(shift, project_name),
        project_id: shift.project_id.to_string(),
        schedule_id: shift.schedule_id.to_string(),
        schedule_name: &shift.schedule_name,
        schedule_timezone: shift.schedule_timezone.as_deref(),
        user_id: &shift.user_id,
        user_name: &shift.user_name,
        start: iso_millis(shift.start),
        end: iso_millis(shift.end),
        coverage_seconds: coverage_seconds(shift),
        policies: shift.policies.iter().map(ShiftPolicyJson::of).collect(),
        is_past: shift.start < now,
        last_modified_at: iso_millis(shift.last_modified_at),
        shift_config_version: shift.shift_config_version,
        project_name,
        layer_id: shift.layer_id.as_deref(),
        layer_name: shift.layer_name.as_deref(),
        override_of: shift.override_of.as_ref().map(|cover| ShiftOverrideJson {
            original_user_id: &cover.original_user_id,
            original_user_name: &cover.original_user_name,
            override_starts_at: iso_millis(cover.override_starts_at),
            override_ends_at: iso_millis(cover.override_ends_at),
            on_call_duty_policy_id: cover.on_call_duty_policy_id.as_deref(),
            is_skip: cover.is_skip,
        }),
        policy_variant_of: variant_json(shift),
    };
    serde_json::to_value(&json).unwrap_or(serde_json::Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;
    use ou_domain_incidents::policy_runs::shift_materializer::{ShiftOverride, ShiftPolicyVariant};
    use uuid::Uuid;

    fn utc(year: i32, month: u32, day: u32, hour: u32, min: u32, sec: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(year, month, day, hour, min, sec)
            .single()
            .unwrap_or_else(Utc::now)
    }

    fn sample_shift(
        project_id: Uuid,
        schedule_id: Uuid,
        user_id: &str,
        user_name: &str,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> MaterializedShift {
        MaterializedShift {
            project_id,
            schedule_id,
            schedule_name: "Primary Payments Rotation".to_string(),
            schedule_timezone: Some("America/New_York".to_string()),
            user_id: user_id.to_string(),
            user_name: user_name.to_string(),
            start,
            end,
            layer_id: Some(Uuid::new_v4().to_string()),
            layer_name: Some("Layer 1".to_string()),
            override_of: None,
            policy_variant_of: None,
            policies: Vec::new(),
            last_modified_at: utc(2026, 7, 1, 0, 0, 0),
            shift_config_version: 3,
        }
    }

    /// Every time of an event is on one clock: when the shift is, when somebody covers it and
    /// when somebody else is paged instead.
    #[test]
    fn every_time_of_an_event_is_on_the_clock_its_subscriber_chose() {
        let (project_id, schedule_id) = (Uuid::new_v4(), Uuid::new_v4());
        let start = utc(2026, 7, 10, 20, 0, 0);
        let end = start + Duration::hours(10);
        let mut shift = sample_shift(project_id, schedule_id, "u-alice", "Alice", start, end);
        shift.override_of = Some(ShiftOverride {
            original_user_id: "u-dave".to_string(),
            original_user_name: "Dave".to_string(),
            override_starts_at: start,
            override_ends_at: end,
            on_call_duty_policy_id: None,
            on_call_duty_policy_schedule_id: None,
            is_skip: false,
        });
        let (from, until) = (start + Duration::hours(1), start + Duration::hours(3));
        let mut variant = sample_shift(project_id, schedule_id, "u-bob", "Bob", from, until);
        variant.policy_variant_of = Some(ShiftPolicyVariant {
            policy_id: Uuid::new_v4(),
            policy_name: "Checkout".to_string(),
            global_user_id: "u-alice".to_string(),
        });
        let shifts = [shift.clone(), variant];
        for (is_twelve_hour, times) in [
            (
                false,
                [
                    "Shift: Jul 10, 2026, 16:00 EDT → Jul 11, 2026, 02:00 EDT (America/New_York — schedule zone)",
                    "Shift in UTC: Jul 10, 2026, 20:00 UTC → Jul 11, 2026, 06:00 UTC",
                    "Shift in Asia/Tokyo (your zone): Jul 11, 2026, 05:00 JST → Jul 11, 2026, 15:00 JST",
                    "Override: Dave → Alice from Jul 10, 2026, 16:00 EDT to Jul 11, 2026, 02:00 EDT (global override)",
                    "For Checkout, Bob is paged instead from Jul 10, 2026, 17:00 EDT to Jul 10, 2026, 19:00 EDT.",
                ],
            ),
            (
                true,
                [
                    "Shift: Jul 10, 2026, 4:00 PM EDT → Jul 11, 2026, 2:00 AM EDT (America/New_York — schedule zone)",
                    "Shift in UTC: Jul 10, 2026, 8:00 PM UTC → Jul 11, 2026, 6:00 AM UTC",
                    "Shift in Asia/Tokyo (your zone): Jul 11, 2026, 5:00 AM JST → Jul 11, 2026, 3:00 PM JST",
                    "Override: Dave → Alice from Jul 10, 2026, 4:00 PM EDT to Jul 11, 2026, 2:00 AM EDT (global override)",
                    "For Checkout, Bob is paged instead from Jul 10, 2026, 5:00 PM EDT to Jul 10, 2026, 7:00 PM EDT.",
                ],
            ),
        ] {
            let context = EventContext {
                kind: OnCallFeedKind::Personal,
                dashboard_url: "https://oneuptime.com/dashboard",
                viewer_timezone: Some("Asia/Tokyo"),
                is_twelve_hour,
                variants: variant_index(&shifts),
                now: start,
            };
            let description = shift_description(&shift, &context);
            let told: Vec<&str> = description
                .lines()
                .filter(|line| line.contains(", 2026, "))
                .collect();
            assert_eq!(told, times);
        }
    }

    #[test]
    fn segments_names_email_masking_and_client_classification_paths() -> Result<(), PlatformError> {
        let now = utc(2026, 7, 10, 12, 0, 0);
        let project_id = Uuid::new_v4();
        let sched_id = Uuid::new_v4();

        // Fallback when schedule is absent from `materialized.schedules` and `layers`.
        let empty_mat = Materialized::default();
        let fallback_id = sched_id.to_string();
        let fallback_proj = project_id.to_string();
        let segs = segments_from_materialized(
            &empty_mat,
            &[SegmentsFallback {
                id: &fallback_id,
                name: "Fallback Schedule",
                timezone: Some("Europe/Berlin"),
                project_id: &fallback_proj,
                shift_config_version: 5,
            }],
            now,
            now + Duration::days(7),
            now,
        );
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].schedule_name, "Fallback Schedule");
        assert_eq!(segs[0].schedule_timezone.as_deref(), Some("Europe/Berlin"));
        assert_eq!(segs[0].shift_config_version, 5);
        assert!(segs[0].envelope.is_empty());

        // Email masking: Personal keeps email; Schedule/Project hides email and blank names.
        assert_eq!(
            display_name("alice@example.com", OnCallFeedKind::Personal),
            "alice@example.com"
        );
        assert_eq!(
            display_name("alice@example.com", OnCallFeedKind::Schedule),
            FALLBACK_USER_NAME
        );
        assert_eq!(
            display_name("   ", OnCallFeedKind::Personal),
            FALLBACK_USER_NAME
        );
        assert_eq!(
            display_name("not an@email.com", OnCallFeedKind::Schedule),
            "not an@email.com"
        );
        assert_eq!(
            display_name("a@b@c.com", OnCallFeedKind::Project),
            "a@b@c.com"
        );
        assert_eq!(
            display_name("plain-name", OnCallFeedKind::Project),
            "plain-name"
        );

        // Calendar name truncation & blank fallbacks across all 3 feed kinds.
        let long_name = "Very Long Production Payments Primary On-Call Schedule Name";
        let (full, shown) = calendar_name(
            OnCallFeedKind::Schedule,
            &CalendarNames {
                schedule_name: Some(long_name.to_string()),
                ..CalendarNames::default()
            },
        );
        assert_eq!(full, long_name);
        assert!(shown.ends_with('…'));
        assert!(shown.chars().count() <= MAX_SCHEDULE_CALENDAR_NAME_LENGTH);
        assert_eq!(
            calendar_name(OnCallFeedKind::Schedule, &CalendarNames::default()).0,
            "On-Call Schedule"
        );
        assert_eq!(
            calendar_name(OnCallFeedKind::Project, &CalendarNames::default()).0,
            format!("{PERSONAL_CALENDAR_NAME} · Project")
        );
        assert_eq!(
            calendar_name(
                OnCallFeedKind::Personal,
                &CalendarNames {
                    filter_schedule_name: Some("Billing".to_string()),
                    ..CalendarNames::default()
                }
            )
            .0,
            format!("{PERSONAL_CALENDAR_NAME} · Billing")
        );

        // render_empty with invalid timezone falls back to UTC.
        let empty_ics = render_empty(
            OnCallFeedKind::Personal,
            &CalendarNames::default(),
            Some("Not/A_Zone"),
            FEED_DISABLED_REASON,
        )?;
        assert!(empty_ics.contains("X-WR-TIMEZONE:UTC"));
        // One in another case is written as calendar apps know it.
        let empty_ics = render_empty(
            OnCallFeedKind::Personal,
            &CalendarNames::default(),
            Some(" america/new_york"),
            FEED_DISABLED_REASON,
        )?;
        assert!(empty_ics.contains("X-WR-TIMEZONE:America/New_York"));

        // User-Agent classification across all 8 client families + blank/None.
        assert_eq!(classify_calendar_client(None), None);
        assert_eq!(classify_calendar_client(Some("   ")), None);
        assert_eq!(
            classify_calendar_client(Some("Google-Calendar-Importer")),
            Some("Google Calendar")
        );
        assert_eq!(
            classify_calendar_client(Some("Microsoft Office/16.0")),
            Some("Microsoft Outlook")
        );
        assert_eq!(
            classify_calendar_client(Some("macOS/14.0 CalendarAgent")),
            Some("Apple Calendar")
        );
        assert_eq!(
            classify_calendar_client(Some("Mozilla/5.0 Thunderbird/115")),
            Some("Thunderbird")
        );
        assert_eq!(
            classify_calendar_client(Some("okhttp/4.12")),
            Some("Android app")
        );
        assert_eq!(
            classify_calendar_client(Some("Mozilla/5.0 Chrome/120")),
            Some("Browser")
        );
        assert_eq!(
            classify_calendar_client(Some("curl/8.5.0")),
            Some("Command line")
        );
        assert_eq!(
            classify_calendar_client(Some("CustomBot/1.0")),
            Some("Other")
        );

        // should_record_fetch bookkeeping.
        assert!(!should_record_fetch(false, None, now));
        assert!(should_record_fetch(true, None, now));
        assert!(!should_record_fetch(
            true,
            Some(now - Duration::minutes(1)),
            now
        ));
        assert!(should_record_fetch(
            true,
            Some(now - Duration::minutes(10)),
            now
        ));
        Ok(())
    }

    #[test]
    fn render_variants_overrides_skips_gaps_window_shrink_and_my_shifts(
    ) -> Result<(), PlatformError> {
        let now = utc(2026, 7, 10, 12, 0, 0);
        let project_id = Uuid::new_v4();
        let sched_id = Uuid::new_v4();
        let pol_a = Uuid::new_v4();
        let pol_b = Uuid::new_v4();
        let pol_missing = Uuid::new_v4();

        let policies = vec![
            ShiftPolicy {
                policy_id: pol_a,
                policy_name: "Payments".to_string(),
                rule_id: Some(Uuid::new_v4()),
                rule_name: "Primary".to_string(),
                rule_order: 1,
            },
            ShiftPolicy {
                policy_id: pol_b,
                policy_name: "Billing".to_string(),
                rule_id: None,
                rule_name: "Backup".to_string(),
                rule_order: 2,
            },
        ];

        // Roster shift (past start, legacy/missing timezone, global skip override).
        let mut roster = sample_shift(
            project_id,
            sched_id,
            "u-alice",
            "Alice",
            now - Duration::hours(2),
            now + Duration::hours(6),
        );
        roster.schedule_timezone = None;
        roster.policies = policies.clone();
        roster.override_of = Some(ShiftOverride {
            original_user_id: "u-dave".to_string(),
            original_user_name: "Dave".to_string(),
            override_starts_at: now - Duration::hours(2),
            override_ends_at: now + Duration::hours(6),
            on_call_duty_policy_id: Some(pol_a.to_string()),
            on_call_duty_policy_schedule_id: None,
            is_skip: true,
        });

        // Overlapping policy-variant shift (non-UTC zone + scoped override referencing unknown policy).
        let mut variant = sample_shift(
            project_id,
            sched_id,
            "u-bob",
            "Bob",
            now + Duration::hours(1),
            now + Duration::hours(4),
        );
        variant.policies = policies;
        variant.policy_variant_of = Some(ShiftPolicyVariant {
            policy_id: pol_missing,
            policy_name: "Checkout".to_string(),
            global_user_id: "u-alice".to_string(),
        });
        variant.override_of = Some(ShiftOverride {
            original_user_id: "u-alice".to_string(),
            original_user_name: "Alice".to_string(),
            override_starts_at: now + Duration::hours(1),
            override_ends_at: now + Duration::hours(4),
            on_call_duty_policy_id: Some(pol_missing.to_string()),
            on_call_duty_policy_schedule_id: None,
            is_skip: false,
        });

        assert!(shift_uid(&variant).contains(&pol_missing.to_string()));
        assert!(shift_key(&variant).contains(&pol_missing.to_string()));

        // Render both Personal and Schedule feeds with viewer timezone and policy variant mirror lines.
        let shifts = vec![roster.clone(), variant.clone()];
        for kind in [OnCallFeedKind::Personal, OnCallFeedKind::Schedule] {
            let rendered = render(FeedRender {
                kind,
                shifts: &shifts,
                context_shifts: &shifts,
                dashboard_url: "https://oneuptime.com/dashboard/",
                viewer_timezone: Some("Asia/Tokyo"),
                is_twelve_hour: false,
                calendar_timezone: Some("America/New_York"),
                names: &CalendarNames {
                    schedule_name: Some("Primary".to_string()),
                    ..CalendarNames::default()
                },
                notes: &["Extra note".to_string()],
                gap_events: Vec::new(),
                now,
            })?;
            assert_eq!(rendered.event_count, 2);
            assert!(rendered.body.contains("Asia/Tokyo"));
            assert!(rendered.body.contains("Checkout"));
        }

        // Personal feed with exactly 1 policy appends policy name to summary.
        let mut single_pol = roster.clone();
        single_pol.policies.truncate(1);
        single_pol.override_of = None;
        assert!(shift_summary(&single_pol, OnCallFeedKind::Personal).contains("Payments"));

        // my_shift_json + content_hash with override, skip, policy variant, and policies.
        let j1 = my_shift_json(&roster, Some("Core"), now);
        let j2 = my_shift_json(&variant, None, now);
        assert_eq!(j1["isPast"], serde_json::json!(true));
        assert_eq!(j2["isPast"], serde_json::json!(false));
        assert_ne!(j1["contentHash"], j2["contentHash"]);

        // normalize_seams (:01 start, :59 end, adjacent within 1s) + trailing gap + truncation.
        let seam_in = vec![
            TimeSpan {
                start: utc(2026, 7, 10, 0, 0, 1),
                end: utc(2026, 7, 10, 1, 59, 59),
            },
            TimeSpan {
                start: utc(2026, 7, 10, 2, 0, 1),
                end: utc(2026, 7, 10, 4, 0, 0),
            },
        ];
        let normed = normalize_seams(&seam_in);
        assert_eq!(normed[0].start, utc(2026, 7, 10, 0, 0, 0));
        assert_eq!(normed[0].end, normed[1].start);

        let gap_seg = ScheduleSegments {
            schedule_id: sched_id.to_string(),
            schedule_name: "Primary".to_string(),
            schedule_timezone: Some("UTC".to_string()),
            project_id: project_id.to_string(),
            shift_config_version: 1,
            last_modified_at: now,
            truncated: false,
            shifts: vec![sample_shift(
                project_id,
                sched_id,
                "u1",
                "Alice",
                now,
                now + Duration::hours(1),
            )],
            envelope: vec![TimeSpan {
                start: now,
                end: now + Duration::hours(10),
            }],
            envelope_truncated: false,
        };
        let (gaps, truncated) = coverage_gap_events(
            &gap_seg,
            now,
            now + Duration::hours(10),
            60,
            "https://oneuptime.com/dashboard",
            1,
        );
        assert_eq!(gaps.len(), 1);
        assert!(!truncated);
        let (all_gaps, _) = feed_gap_events(
            &[gap_seg],
            now,
            now + Duration::hours(10),
            1,
            "https://oneuptime.com/dashboard",
        );
        assert_eq!(all_gaps.len(), 1);

        // shrink_window_to_fit both same-day (day_start <= feed_start) and multi-day cuts.
        let feed_start = utc(2026, 7, 10, 12, 0, 0);
        let same_day_shifts: Vec<MaterializedShift> = (0..4)
            .map(|h| {
                sample_shift(
                    project_id,
                    sched_id,
                    "u1",
                    "A",
                    feed_start + Duration::hours(h),
                    feed_start + Duration::hours(h + 1),
                )
            })
            .collect();
        let fit_same = shrink_window_to_fit(
            &same_day_shifts,
            feed_start,
            feed_start + Duration::days(5),
            2,
        );
        assert!(fit_same.truncated);
        assert_eq!(fit_same.shifts.len(), 2);

        let multi_day_shifts: Vec<MaterializedShift> = (0..4)
            .map(|d| {
                sample_shift(
                    project_id,
                    sched_id,
                    "u1",
                    "A",
                    feed_start + Duration::days(d),
                    feed_start + Duration::days(d) + Duration::hours(2),
                )
            })
            .collect();
        let fit_multi = shrink_window_to_fit(
            &multi_day_shifts,
            feed_start,
            feed_start + Duration::days(10),
            2,
        );
        assert!(fit_multi.truncated);
        assert!(fit_multi.days_dropped > 0);

        // my_shifts_window errors & clamping + my_shifts_days midnight vs mid-day.
        assert_eq!(
            my_shifts_window(Some("not-a-date"), None, now, 30, 90),
            Err("from must be an ISO 8601 date.")
        );
        assert_eq!(
            my_shifts_window(None, Some("not-a-date"), now, 30, 90),
            Err("to must be an ISO 8601 date.")
        );
        assert_eq!(
            my_shifts_window(
                Some("2026-07-12T00:00:00Z"),
                Some("2026-07-11T00:00:00Z"),
                now,
                30,
                90
            ),
            Err("to must be after from.")
        );
        let (clamped_s, clamped_e) = my_shifts_window(
            Some("2020-01-01T00:00:00Z"),
            Some("2020-01-05T00:00:00Z"),
            now,
            30,
            90,
        )
        .map_err(|e| PlatformError::BadData(e.to_string()))?;
        assert_eq!(clamped_s, now - Duration::days(30));
        assert_eq!(
            clamped_e,
            clamped_s + Duration::days(MY_SHIFTS_DEFAULT_DAYS)
        );

        let (d1, d2) = my_shifts_days(utc(2026, 7, 10, 6, 0, 0), utc(2026, 7, 12, 0, 0, 0));
        assert_eq!(d1, utc(2026, 7, 10, 0, 0, 0));
        assert_eq!(d2, utc(2026, 7, 12, 0, 0, 0));
        let (_, d3) = my_shifts_days(utc(2026, 7, 10, 6, 0, 0), utc(2026, 7, 12, 3, 0, 0));
        assert_eq!(d3, utc(2026, 7, 13, 0, 0, 0));
        Ok(())
    }
}
