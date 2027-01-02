//! Wave 4 On-Call Schedule Rotation, Restriction, Holiday, and Override Math.
//!
//! Implements the exact 4-step resolution pipeline (`ScheduleResolution::resolve`):
//! 1. Expand each layer independently (`LayerUtil::get_layer_events_with_meta`) with
//!    `rotation_turn_index` and un-clamped `rotation_period_starts_at` epoch ms.
//! 2. Apply skip overrides (`route_alerts_to_user_id == None`) per layer *before* merge,
//!    handing the skipped slice to the next non-away user in that layer without shifting
//!    the base rotation index (dropping the slice if everyone in the layer is away).
//! 3. Priority-merge all layers by ascending `priority` (lower wins) with a 1-second seam
//!    and active-set pruning.
//! 4. Apply named cover overrides *after* merge, splitting matching `original_user_id`
//!    segments and attaching override metadata.

pub(super) use chrono::{
    DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, Offset, TimeZone, Timelike,
    Utc,
};
pub(super) use ou_tz::Tz;
use ou_wire::RESTRICTION_TYPE_KEYS_IN_ANSWERS;
use serde::ser::SerializeMap as _;
pub(super) use serde::{Deserialize, Deserializer, Serialize, Serializer};
pub(super) use std::collections::BTreeMap;

mod on_call_time;
mod resolution;
mod turn_in_force;

pub use on_call_time::OnCallTimeTally;
pub use resolution::*;

/// Default pre-window simulation cap (5,000,000 periods).
pub const DEFAULT_PRE_WINDOW_CAP: usize = 5_000_000;
/// Default in-window simulation cap (1,000,000 periods).
pub const DEFAULT_IN_WINDOW_CAP: usize = 1_000_000;
/// Calendar feed simulation cap (200,000 periods).
pub const CALENDAR_FEED_SIMULATION_CAP: usize = 200_000;
/// Seconds across which adjacent on-call hours windows are joined
/// (`ScheduleOnCallHours.ON_CALL_HOURS_SETTLE_SECONDS`).
pub const ON_CALL_HOURS_SETTLE_SECONDS: i64 = 5;
/// How far ahead a schedule's on-call hours are looked for: with none in this time nobody is ever
/// on call, which is a gap and no off hours (`ScheduleOnCallHours.ON_CALL_HOURS_LOOKAHEAD_DAYS`).
const ON_CALL_HOURS_LOOKAHEAD_DAYS: i64 = 62;
/// Maximum gap (in milliseconds) between two segments of the same turn/override that are folded
/// into one contiguous timeline shift (`ScheduleShiftUtil.CONTIGUITY_TOLERANCE_SECONDS`).
const TIMELINE_CONTIGUITY_TOLERANCE_MS: i64 = 5_000;
/// Maximum gap (in milliseconds) closed between adjacent timeline shifts during seam normalization
/// (`ShiftSeamUtil.SEAM_TOLERANCE_MILLISECONDS`).
const SHIFT_SEAM_TOLERANCE_MS: i64 = 1_000;

/// UTC half-open interval `(starts_at, ends_at)`.
pub type UtcInterval = (DateTime<Utc>, DateTime<Utc>);
/// Single on-call time-log stint `(user_id, starts_at, ends_at)`.
pub type TimeLogStint = (String, DateTime<Utc>, Option<DateTime<Utc>>);

/// Rotation period unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RotationUnit {
    /// Absolute hour stepping (ignores DST clock shifts).
    Hour,
    /// Wall-clock day stepping in `layer.timezone`.
    Day,
    /// Wall-clock week stepping in `layer.timezone`.
    Week,
    /// Wall-clock month stepping in `layer.timezone` (1 month at a time for end-of-month clamping).
    Month,
    /// Wall-clock year stepping in `layer.timezone` (1 year at a time).
    Year,
}

/// Rotation cadence definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RotationInterval {
    /// Unit of rotation.
    pub unit: RotationUnit,
    /// Positive count of units per turn (values `< 1` clamp to `1`).
    pub count: u32,
}

impl RotationInterval {
    /// Creates a new rotation interval, clamping `count` to at least `1`.
    pub fn new(unit: RotationUnit, count: u32) -> Self {
        Self {
            unit,
            count: count.max(1),
        }
    }

    /// How long each turn lasts while the clocks do not change: whole hours. `None` for months and
    /// years, which are not all as long.
    fn length(self) -> Option<Duration> {
        let hours = match self.unit {
            RotationUnit::Hour => 1,
            RotationUnit::Day => 24,
            RotationUnit::Week => 7 * 24,
            RotationUnit::Month | RotationUnit::Year => return None,
        };
        Duration::try_hours(hours * i64::from(self.count.max(1)))
    }
}

/// Restriction kind for a layer or working-hours window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RestrictionType {
    /// No restriction (24x7).
    #[default]
    None,
    /// Daily wall-clock window (supports overnight wrap `end < start`).
    Daily,
    /// Weekly wall-clock windows (supports wrap-around `start > end`).
    Weekly,
}

/// ISO day of week (Monday = 1 .. Sunday = 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum DayOfWeek {
    /// Monday.
    Monday,
    /// Tuesday.
    Tuesday,
    /// Wednesday.
    Wednesday,
    /// Thursday.
    Thursday,
    /// Friday.
    Friday,
    /// Saturday.
    Saturday,
    /// Sunday.
    Sunday,
}

impl DayOfWeek {
    /// Zero-based offset from Monday (`0..=6`).
    pub fn days_from_monday(self) -> i64 {
        match self {
            Self::Monday => 0,
            Self::Tuesday => 1,
            Self::Wednesday => 2,
            Self::Thursday => 3,
            Self::Friday => 4,
            Self::Saturday => 5,
            Self::Sunday => 6,
        }
    }
}

/// Wall-clock time of day (`HH:MM[:SS]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WallClockTime {
    /// Hour `0..=23`.
    pub hour: u32,
    /// Minute `0..=59`.
    pub minute: u32,
    /// Second `0..=59`.
    #[serde(default)]
    pub second: u32,
}

impl WallClockTime {
    /// Constructs a validated wall-clock time (clamping out-of-range fields safely).
    pub fn new(hour: u32, minute: u32, second: u32) -> Self {
        Self {
            hour: hour.min(23),
            minute: minute.min(59),
            second: second.min(59),
        }
    }

    /// Converts to `chrono::NaiveTime`.
    pub fn to_naive_time(self) -> NaiveTime {
        NaiveTime::from_hms_opt(self.hour.min(23), self.minute.min(59), self.second.min(59))
            .unwrap_or(NaiveTime::MIN)
    }

    /// Seconds since midnight.
    pub fn seconds_from_midnight(self) -> i64 {
        i64::from(self.hour.min(23)) * 3600
            + i64::from(self.minute.min(59)) * 60
            + i64::from(self.second.min(59))
    }
}

/// Daily restriction start/end wall-clock window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyRestriction {
    /// Local start time.
    pub start_time: WallClockTime,
    /// Local end time (if `< start_time`, wraps overnight into next day).
    pub end_time: WallClockTime,
}

/// Weekly restriction window anchored to ISO week in `layer.timezone`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeeklyRestriction {
    /// Start weekday.
    pub start_day: DayOfWeek,
    /// Start wall-clock time.
    pub start_time: WallClockTime,
    /// End weekday.
    pub end_day: DayOfWeek,
    /// End wall-clock time.
    pub end_time: WallClockTime,
}

impl WeeklyRestriction {
    /// Offset in seconds from Monday 00:00:00 for the start boundary.
    pub fn start_offset_secs(self) -> i64 {
        self.start_day.days_from_monday() * 86_400 + self.start_time.seconds_from_midnight()
    }

    /// Offset in seconds from Monday 00:00:00 for the end boundary.
    pub fn end_offset_secs(self) -> i64 {
        self.end_day.days_from_monday() * 86_400 + self.end_time.seconds_from_midnight()
    }

    /// Whether this weekly restriction wraps across the Sunday -> Monday boundary.
    pub fn wraps_week(self) -> bool {
        self.start_offset_secs() > self.end_offset_secs()
    }
}

/// Restriction configuration supporting both `restrictionType` and legacy misspelled
/// `restictionType` on deserialize, and emitting its type under each of
/// [`RESTRICTION_TYPE_KEYS_IN_ANSWERS`] in JSON.
///
/// Its JSON is this crate's own, not the column Node stores: Node wraps it as
/// `{"_type":"RestrictionTimes","value":{...}}` and holds each time of day as a
/// `{"_type":"DateTime"}` whose time is read on the layer's clock, which needs the layer's
/// timezone to read - one this type cannot know when it is read. Reading Node's column is
/// left to the store that holds the layer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RestrictionTimes {
    /// Restriction type (`None`, `Daily`, `Weekly`).
    pub restriction_type: RestrictionType,
    /// Daily restriction window (when `Daily`).
    pub day_restriction_times: Option<DailyRestriction>,
    /// Weekly restriction windows (when `Weekly`).
    pub weekly_restriction_times: Vec<WeeklyRestriction>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RestrictionTimesWireIn {
    #[serde(default)]
    restriction_type: Option<RestrictionType>,
    #[serde(default, rename = "restictionType")]
    legacy_restiction_type: Option<RestrictionType>,
    #[serde(default)]
    day_restriction_times: Option<DailyRestriction>,
    #[serde(default)]
    weekly_restriction_times: Vec<WeeklyRestriction>,
}

impl Serialize for RestrictionTimes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut wire = serializer.serialize_map(None)?;
        for key in RESTRICTION_TYPE_KEYS_IN_ANSWERS {
            wire.serialize_entry(key, &self.restriction_type)?;
        }
        wire.serialize_entry("dayRestrictionTimes", &self.day_restriction_times)?;
        wire.serialize_entry("weeklyRestrictionTimes", &self.weekly_restriction_times)?;
        wire.end()
    }
}

impl<'de> Deserialize<'de> for RestrictionTimes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = RestrictionTimesWireIn::deserialize(deserializer)?;
        let restriction_type = wire
            .restriction_type
            .or(wire.legacy_restiction_type)
            .unwrap_or(RestrictionType::None);
        Ok(Self {
            restriction_type,
            day_restriction_times: wire.day_restriction_times,
            weekly_restriction_times: wire.weekly_restriction_times,
        })
    }
}

/// Holiday date range (inclusive `YYYY-MM-DD` calendar days) excluded after restriction
/// trimming (still advances rotation).
///
/// Matches Node's `Holiday` / `HolidayDates` (`startsOn`, `endsOn`): a holiday is whole calendar
/// days evaluated on the layer/schedule or working-hours timezone clock (midnight to midnight in
/// that timezone, including DST transition days).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HolidayDates {
    /// Optional holiday display name.
    pub name: Option<String>,
    /// Inclusive first calendar day (`YYYY-MM-DD`).
    pub starts_on: String,
    /// Inclusive last calendar day (`YYYY-MM-DD`).
    pub ends_on: String,
}

impl HolidayDates {
    /// Constructs a holiday covering `starts_on..=ends_on` (`YYYY-MM-DD`, inclusive).
    pub fn new(
        name: Option<String>,
        starts_on: impl Into<String>,
        ends_on: impl Into<String>,
    ) -> Self {
        Self {
            name,
            starts_on: starts_on.into(),
            ends_on: ends_on.into(),
        }
    }

    /// Resolves this calendar-day holiday to `[starts_at, ends_at)` in `tz` (from midnight on
    /// `starts_on` up to midnight on `ends_on + 1 day` on `tz`'s clock), matching Node's
    /// `HolidayCalendarUtil.getPeriods`. Returns `None` if `starts_on` is invalid or
    /// `ends_on < starts_on`.
    pub fn to_period(&self, tz: Tz) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
        let start_day = NaiveDate::parse_from_str(self.starts_on.trim(), "%Y-%m-%d").ok()?;
        let end_day = if self.ends_on.trim().is_empty() {
            start_day
        } else {
            NaiveDate::parse_from_str(self.ends_on.trim(), "%Y-%m-%d").ok()?
        };
        if end_day < start_day {
            return None;
        }
        let next_day = end_day.succ_opt()?;
        let starts_at = resolve_local_in_tz(tz, NaiveDateTime::new(start_day, NaiveTime::MIN));
        let ends_at = resolve_local_in_tz(tz, NaiveDateTime::new(next_day, NaiveTime::MIN));
        (ends_at > starts_at).then_some((starts_at, ends_at))
    }
}

/// Rotation & restriction configuration for one schedule layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayerConfig {
    /// Timestamp when this layer begins taking effect.
    pub start_date_time_of_layer: DateTime<Utc>,
    /// Anchor timestamp defining rotation handoff boundaries (`handOffTime + k * rotation`).
    pub hand_off_time: DateTime<Utc>,
    /// Rotation interval (unit + count).
    pub rotation: RotationInterval,
    /// Optional restriction windows.
    #[serde(default)]
    pub restriction_times: RestrictionTimes,
    /// Optional IANA timezone (defaults to `"UTC"`).
    pub timezone: Option<String>,
}

/// Input descriptor for expanding a single layer.
#[derive(Debug, Clone)]
pub struct LayerInput {
    /// Layer UUID.
    pub layer_id: String,
    /// Priority (ascending: lower number wins, e.g. `1` beats `2`).
    ///
    /// Given by the caller, where Node numbers a schedule's layers by their place in its
    /// list (1, 2, ...): a caller that passes the layers in their order with their order
    /// as priority gets Node's answer.
    pub priority: i32,
    /// Ordered user IDs participating in this layer's rotation.
    pub users: Vec<String>,
    /// Layer rotation & restriction config.
    pub config: LayerConfig,
    /// Holiday date ranges applied *after* restriction trimming.
    pub holidays: Vec<HolidayDates>,
}

/// What a turn is asked about for: the on-call schedule it is in, and the on-call policy that
/// pages it. An override meant for one of the two counts only where that one is asked about
/// ([`UserOverrideRecord::applies_in`]), so whoever resolves a schedule says which one it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OverrideContext<'a> {
    /// The on-call schedule; `None` for a person whom a policy names itself, or through a team.
    pub schedule_id: Option<&'a str>,
    /// The on-call policy; `None` when it is asked for no policy in particular.
    pub policy_id: Option<&'a str>,
}

impl<'a> OverrideContext<'a> {
    /// A turn in the schedule `schedule_id`, for no policy in particular.
    pub fn in_schedule(schedule_id: &'a str) -> Self {
        Self {
            schedule_id: Some(schedule_id),
            policy_id: None,
        }
    }

    /// A person whom the policy `policy_id` names itself, or through a team: no schedule.
    pub fn of_policy(policy_id: Option<&'a str>) -> Self {
        Self {
            schedule_id: None,
            policy_id,
        }
    }

    /// The same turn, for the policy `policy_id`.
    pub fn for_policy(self, policy_id: Option<&'a str>) -> Self {
        Self { policy_id, ..self }
    }
}

/// One user override (either named cover or skip when `route_alerts_to_user_id` is `None`).
///
/// It is for one on-call schedule, for one on-call policy, or - naming neither, a global
/// override - for every policy. Never for both: the server and the database refuse one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserOverrideRecord {
    /// User being overridden/away.
    pub override_user_id: String,
    /// Replacement user (`None` or empty means **skip** override).
    pub route_alerts_to_user_id: Option<String>,
    /// The one on-call policy it is for, if any.
    pub on_call_duty_policy_id: Option<String>,
    /// The one on-call schedule it is for, if any: the person's turns in it, whichever policies
    /// page it (#16273).
    #[serde(default)]
    pub on_call_duty_policy_schedule_id: Option<String>,
    /// Override start (UTC).
    pub starts_at: DateTime<Utc>,
    /// Override end (UTC).
    pub ends_at: DateTime<Utc>,
    /// Whoever it names to cover has not joined the project, or has left it: nothing pages them, so
    /// whoever is away keeps their turns, unless another override names somebody who can be paged
    /// (#22214). The store says so as it reads the override.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cover_is_no_member: bool,
}

/// The id that an override names, when it names one: an empty id is none, as Node reads it.
fn named(id: Option<&String>) -> Option<&str> {
    id.map(String::as_str).filter(|id| !id.is_empty())
}

impl UserOverrideRecord {
    /// Returns `true` when this override is a skip (no replacement user): no id, or an
    /// empty one, as Node's `UserOverrideUtil.isSkip` (`!routeAlertsToUserId`) reads it.
    pub fn is_skip(&self) -> bool {
        named(self.route_alerts_to_user_id.as_ref()).is_none()
    }

    /// The on-call policy it is for, when it is for one.
    pub fn policy_id(&self) -> Option<&str> {
        named(self.on_call_duty_policy_id.as_ref())
    }

    /// The on-call schedule it is for, when it is for one.
    pub fn schedule_id(&self) -> Option<&str> {
        named(self.on_call_duty_policy_schedule_id.as_ref())
    }

    /// Precedence rank (`UserOverrideUtil.getPrecedence`, lower wins), the narrowest first:
    /// - `0`: Cover on the schedule
    /// - `1`: Skip on the schedule
    /// - `2`: Cover on the policy
    /// - `3`: Skip on the policy
    /// - `4`: Global cover
    /// - `5`: Global skip
    ///
    /// The schedule's own comes before the policy's: it is about this very turn, while the
    /// policy's is about whatever pages of the policy would reach the person. So who has a turn
    /// that a schedule override is on is the same whichever policy pages it, and the schedule's
    /// roster, calendar, feeds, reminders and hand-offs all say what paging does.
    pub fn precedence(&self) -> u8 {
        let scope = match (self.schedule_id(), self.policy_id()) {
            (Some(_), _) => 0,
            (None, Some(_)) => 2,
            (None, None) => 4,
        };
        scope + u8::from(self.is_skip())
    }

    /// Whether this override counts in `context`: a global one always does, and one on a
    /// schedule or on a policy only where that very schedule or policy is asked about. So one on
    /// a schedule never stands in for its person where a policy names them outright.
    ///
    /// Ids - of policies and schedules here, of people wherever overrides are matched to turns -
    /// are compared ignoring ASCII case, where Node compares them as they are: they are UUIDs,
    /// which Postgres always hands Node in lower case, so this gives Node's answer for every
    /// id Node sees, and the same answer for one a caller holds in upper case.
    pub fn applies_in(&self, context: OverrideContext<'_>) -> bool {
        let is_for = |named: Option<&str>, asked: Option<&str>| {
            named.is_none_or(|id| asked.is_some_and(|asked| id.eq_ignore_ascii_case(asked)))
        };
        is_for(self.schedule_id(), context.schedule_id)
            && is_for(self.policy_id(), context.policy_id)
    }
}

/// Metadata attached when a cover or skip override rewrites a segment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverrideMeta {
    /// Originally scheduled user UUID.
    pub original_user_id: String,
    /// Whether this rewrite came from a skip (`true`) or named cover (`false`).
    pub is_skip: bool,
    /// Precedence rank (`0..=5`) of the winning override.
    pub precedence: u8,
    /// The override's own start timestamp (UTC), not the split segment's (`overrideStartsAt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub override_starts_at: Option<DateTime<Utc>>,
    /// The override's own end timestamp (UTC), not the split segment's (`overrideEndsAt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub override_ends_at: Option<DateTime<Utc>>,
    /// The policy the winning override is for (`None` when it is global, or for a schedule).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_call_duty_policy_id: Option<String>,
    /// The schedule the winning override is for (`None` when it is global, or for a policy).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_call_duty_policy_schedule_id: Option<String>,
}

/// One resolved on-call schedule event slice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleEvent {
    /// Active on-call user UUID for this slice.
    pub user_id: String,
    /// Slice start (UTC).
    pub starts_at: DateTime<Utc>,
    /// Slice end (UTC).
    pub ends_at: DateTime<Utc>,
    /// Priority of the layer that produced this slice.
    pub priority: i32,
    /// Originating layer UUID.
    pub layer_id: String,
    /// Base turn index in the originating layer (`0..users.len()`).
    pub rotation_turn_index: usize,
    /// Un-clamped start timestamp (epoch ms) of the rotation period containing this slice.
    pub rotation_period_starts_at_ms: i64,
    /// Optional override annotation (`_override`).
    #[serde(rename = "_override", skip_serializing_if = "Option::is_none")]
    pub override_meta: Option<OverrideMeta>,
}

/// Result of expanding a single layer or full schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleResolutionResult {
    /// Resolved, merged, override-applied events sorted by `starts_at`.
    pub events: Vec<ScheduleEvent>,
    /// `true` if the simulation cap was exhausted before/during the query window.
    pub truncated: bool,
}

/// Simulation cap configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimulationCaps {
    /// Maximum periods simulated before `window_start`.
    pub pre_window_cap: usize,
    /// Maximum periods simulated within `[window_start, window_end)`.
    pub in_window_cap: usize,
}

impl Default for SimulationCaps {
    fn default() -> Self {
        Self {
            pre_window_cap: DEFAULT_PRE_WINDOW_CAP,
            in_window_cap: DEFAULT_IN_WINDOW_CAP,
        }
    }
}

impl SimulationCaps {
    /// Caps used for `.ics` calendar feed materialization.
    pub fn calendar_feed() -> Self {
        Self {
            pre_window_cap: CALENDAR_FEED_SIMULATION_CAP,
            in_window_cap: CALENDAR_FEED_SIMULATION_CAP,
        }
    }
}

/// Canonical layer reference used for optimistic concurrency version hashing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleLayersStateLayer {
    /// Lowercased layer UUID.
    pub id: String,
    /// Priority order.
    pub order: i32,
}

/// Canonical layer-user reference used for optimistic concurrency version hashing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleLayersStateLayerUser {
    /// Lowercased `layerUser` UUID.
    pub id: String,
    /// Lowercased parent layer UUID.
    pub layer_id: String,
    /// Lowercased user UUID.
    pub user_id: String,
    /// Turn order.
    pub order: i32,
}

/// Canonical snapshot of schedule layer ordering & assignments for version hashing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleLayersState {
    /// Layers snapshot.
    pub layers: Vec<ScheduleLayersStateLayer>,
    /// Layer-user assignments snapshot.
    pub layer_users: Vec<ScheduleLayersStateLayerUser>,
}

/// Deterministic optimistic-concurrency version helper for `save-layers`.
#[derive(Debug, Clone, Copy)]
pub struct ScheduleLayersSaveUtil;

impl ScheduleLayersSaveUtil {
    /// The version of a schedule's layers and the people in them, exactly as Node's
    /// `ScheduleLayersSaveUtil.getVersion` (Types/OnCallDutyPolicy/ScheduleLayersSave.ts)
    /// writes it: the dashboard and Terraform send back the version Node gave them, and
    /// a save is refused unless it is this string.
    ///
    /// `1-<layers>-<rows>-<cyrb53(text, 0)>-<cyrb53(text, 7919)>`, the hashes in base 36,
    /// over the text `id:order` of each layer (by order, then id), `|`, then
    /// `layerId:order:id:userId` of each row (the order padded to ten places with `0`),
    /// sorted as text. Every id is read trimmed and lower-cased, as JavaScript does.
    pub fn get_version(state: &ScheduleLayersState) -> String {
        let mut layers: Vec<(i32, String)> = state
            .layers
            .iter()
            .map(|layer| (layer.order, normalize_id(&layer.id)))
            .collect();
        layers.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| compare_text(&a.1, &b.1)));
        let layers: Vec<String> = layers
            .into_iter()
            .map(|(order, id)| format!("{id}:{order}"))
            .collect();

        let mut rows: Vec<String> = state
            .layer_users
            .iter()
            .map(|row| {
                format!(
                    "{}:{:0>10}:{}:{}",
                    normalize_id(&row.layer_id),
                    row.order,
                    normalize_id(&row.id),
                    normalize_id(&row.user_id)
                )
            })
            .collect();
        rows.sort_by(|a, b| compare_text(a, b));

        let text = format!("{}|{}", layers.join(","), rows.join(","));
        format!(
            "1-{}-{}-{}-{}",
            state.layers.len(),
            state.layer_users.len(),
            to_base36(cyrb53(&text, 0)),
            to_base36(cyrb53(&text, 7919))
        )
    }
}

/// An id as `normalizeId` reads it: `String.prototype.trim` (which trims a byte-order
/// mark but not U+0085, unlike `str::trim`), then lower-cased.
pub(crate) fn normalize_id(id: &str) -> String {
    id.trim_matches(|c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}'))
        .to_lowercase()
}

/// Two texts compared as JavaScript's `<` compares them: by UTF-16 code unit.
pub(crate) fn compare_text(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// cyrb53 (public domain, bryc) over the UTF-16 code units of `text`, as `hash53` in
/// ScheduleLayersSave.ts works it out with `Math.imul` and `>>>`.
fn cyrb53(text: &str, seed: u32) -> u64 {
    let mut h1: u32 = 0xdead_beef ^ seed;
    let mut h2: u32 = 0x41c6_ce57 ^ seed;
    for code in text.encode_utf16() {
        let code = u32::from(code);
        h1 = (h1 ^ code).wrapping_mul(2_654_435_761);
        h2 = (h2 ^ code).wrapping_mul(1_597_334_677);
    }
    h1 = (h1 ^ (h1 >> 16)).wrapping_mul(2_246_822_507);
    h1 ^= (h2 ^ (h2 >> 13)).wrapping_mul(3_266_489_909);
    h2 = (h2 ^ (h2 >> 16)).wrapping_mul(2_246_822_507);
    h2 ^= (h1 ^ (h1 >> 13)).wrapping_mul(3_266_489_909);
    4_294_967_296 * u64::from(2_097_151 & h2) + u64::from(h1)
}

/// A whole number in base 36, as `Number.prototype.toString(36)` writes it.
fn to_base36(mut value: u64) -> String {
    let mut digits = Vec::new();
    loop {
        digits.push(std::char::from_digit((value % 36) as u32, 36).unwrap_or('0'));
        value /= 36;
        if value == 0 {
            break;
        }
    }
    digits.iter().rev().collect()
}

/// Parses an optional IANA timezone name, defaulting to `Tz::UTC`.
///
/// Node reads a layer with no timezone on the server's own clock; OneUptime's servers
/// run on UTC, so reading it as UTC gives the same times without depending on the host.
pub fn parse_timezone(tz: Option<&str>) -> Tz {
    tz.and_then(|name| name.trim().parse::<Tz>().ok())
        .unwrap_or(Tz::UTC)
}

/// Resolves a local `NaiveDateTime` in `tz` as moment-timezone does (`Tz::moment_of`).
fn resolve_local_in_tz(tz: Tz, naive: NaiveDateTime) -> DateTime<Utc> {
    tz.moment_of(naive)
}

/// [`resolve_local_in_tz`], or `None` when the time, read in `tz`, is a moment chrono cannot
/// hold (`Tz::try_moment_of`).
fn try_resolve_local_in_tz(tz: Tz, naive: NaiveDateTime) -> Option<DateTime<Utc>> {
    tz.try_moment_of(naive)
}

/// `at` on the wall clock of `tz`, or `None` when that is past what chrono holds.
pub(crate) fn local_time_in(tz: Tz, at: DateTime<Utc>) -> Option<NaiveDateTime> {
    let utc = at.naive_utc();
    utc.checked_add_offset(tz.offset_from_utc_datetime(&utc).fix())
}

/// Moves `moment` from `from_tz` to `to_tz` preserving its wall-clock reading
/// (`WeeklyWindowDays.moveMomentToTimezone`, #11455 / #14417): a 09:00 hand-off in
/// `Europe/London` stays 09:00 in `America/New_York`.
pub fn move_moment_to_timezone(moment: DateTime<Utc>, from_tz: Tz, to_tz: Tz) -> DateTime<Utc> {
    if from_tz == to_tz {
        return moment;
    }
    let Some(local) = local_time_in(from_tz, moment) else {
        return moment;
    };
    resolve_local_in_tz(to_tz, local)
}

/// Moves every `DateTime` value inside a serialized `RestrictionTimes` JSON payload from
/// `from_tz` to `to_tz` so each daily/weekly active-hours boundary keeps its wall-clock reading
/// (`WeeklyWindowDays.moveWindowsToTimezone`, #11455 / #14417).
pub fn move_restriction_times_json_to_timezone(
    value: &serde_json::Value,
    from_tz: Tz,
    to_tz: Tz,
) -> serde_json::Value {
    if from_tz == to_tz {
        return value.clone();
    }
    fn parse_moment(v: &serde_json::Value) -> Option<(DateTime<Utc>, bool)> {
        match v {
            serde_json::Value::String(s) => DateTime::parse_from_rfc3339(s.trim())
                .ok()
                .map(|dt| (dt.with_timezone(&Utc), false)),
            serde_json::Value::Object(map)
                if matches!(
                    map.get("_type").and_then(serde_json::Value::as_str),
                    Some("Date" | "DateTime")
                ) =>
            {
                let raw = map.get("value")?.as_str()?;
                DateTime::parse_from_rfc3339(raw.trim())
                    .ok()
                    .map(|dt| (dt.with_timezone(&Utc), true))
            }
            _ => None,
        }
    }
    fn rewrite_time_field(
        obj: &mut serde_json::Map<String, serde_json::Value>,
        key: &str,
        from_tz: Tz,
        to_tz: Tz,
    ) {
        if let Some(existing) = obj.get(key) {
            if let Some((dt, wrapped)) = parse_moment(existing) {
                let moved = move_moment_to_timezone(dt, from_tz, to_tz);
                let iso = moved.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                let next_val = if wrapped {
                    serde_json::json!({ "_type": "DateTime", "value": iso })
                } else {
                    serde_json::Value::String(iso)
                };
                obj.insert(key.to_string(), next_val);
            }
        }
    }
    fn rewrite_inner(obj: &mut serde_json::Map<String, serde_json::Value>, from_tz: Tz, to_tz: Tz) {
        if let Some(serde_json::Value::Object(day)) = obj.get_mut("dayRestrictionTimes") {
            rewrite_time_field(day, "startTime", from_tz, to_tz);
            rewrite_time_field(day, "endTime", from_tz, to_tz);
        }
        if let Some(serde_json::Value::Array(weekly)) = obj.get_mut("weeklyRestrictionTimes") {
            for entry in weekly.iter_mut() {
                if let serde_json::Value::Object(w) = entry {
                    rewrite_time_field(w, "startTime", from_tz, to_tz);
                    rewrite_time_field(w, "endTime", from_tz, to_tz);
                }
            }
        }
    }

    let mut cloned = value.clone();
    if let serde_json::Value::Object(ref mut root) = cloned {
        if root.get("_type").and_then(serde_json::Value::as_str) == Some("RestrictionTimes") {
            if let Some(serde_json::Value::Object(inner)) = root.get_mut("value") {
                rewrite_inner(inner, from_tz, to_tz);
            }
        } else {
            rewrite_inner(root, from_tz, to_tz);
        }
    }
    cloned
}

/// Adds `months` calendar months to `date`, clamping day to the last day of target month
/// (e.g., Jan 31 + 1 month -> Feb 28 / Feb 29). `None` past the dates chrono holds.
fn add_calendar_months(date: NaiveDate, months: i64) -> Option<NaiveDate> {
    let total_months = i64::from(date.year()) * 12 + i64::from(date.month0()) + months;
    let new_year = i32::try_from(total_months.div_euclid(12)).ok()?;
    let new_month = total_months.rem_euclid(12) as u32 + 1;
    let max_day = days_in_month(new_year, new_month);
    NaiveDate::from_ymd_opt(new_year, new_month, date.day().min(max_day))
}

/// Returns the number of days in `(year, month)` of the Gregorian calendar.
fn days_in_month(year: i32, month: u32) -> u32 {
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Advances a timestamp by `step_sign * count` rotation units (`step_sign` is `+1` or `-1`).
///
/// - `Hour`: absolute UTC hours (`Duration::hours`).
/// - `Day` / `Week`: wall-clock days in `tz` (preserves local handoff hour across DST!).
/// - `Month` / `Year`: iterated ONE period at a time for consistent end-of-month clamping
///   (e.g., Jan 31 -> Feb 28 -> Mar 28).
pub fn step_rotation(
    from: DateTime<Utc>,
    interval: RotationInterval,
    tz: Tz,
    step_sign: i32,
) -> DateTime<Utc> {
    let count = i64::from(interval.count.max(1));
    let sign = i64::from(step_sign.signum());
    if sign == 0 {
        return from;
    }
    // A turn that would end past the last moment a date can hold - a rotation of a million
    // years, say - ends there: the walk never panics, and never stands still.
    let beyond = if sign > 0 {
        DateTime::<Utc>::MAX_UTC
    } else {
        DateTime::<Utc>::MIN_UTC
    };
    if from == beyond {
        return beyond;
    }
    let stepped = match interval.unit {
        RotationUnit::Hour => {
            Duration::try_hours(sign * count).and_then(|step| from.checked_add_signed(step))
        }
        RotationUnit::Day | RotationUnit::Week => {
            let days_per_unit = if interval.unit == RotationUnit::Week {
                7
            } else {
                1
            };
            local_time_in(tz, from).and_then(|local| {
                Duration::try_days(sign * count * days_per_unit)
                    .and_then(|step| local.date().checked_add_signed(step))
                    .and_then(|date| {
                        try_resolve_local_in_tz(tz, NaiveDateTime::new(date, local.time()))
                    })
            })
        }
        RotationUnit::Month | RotationUnit::Year => {
            // One period at a time (each `count` months or years), clamping per period.
            let months_per_unit = if interval.unit == RotationUnit::Year {
                12
            } else {
                1
            };
            local_time_in(tz, from).and_then(|local| {
                add_calendar_months(local.date(), sign * count * months_per_unit).and_then(|date| {
                    try_resolve_local_in_tz(tz, NaiveDateTime::new(date, local.time()))
                })
            })
        }
    };
    stepped.unwrap_or(beyond)
}

/// Walks a layer's hand-off grid anchored on the wall-clock time of `hand_off_time` in `tz`,
/// so a spring-forward skipped hand-off moves on that day only and returns to its written wall
/// clock on the next period instead of staying an hour late forever.
#[derive(Debug, Clone, Copy)]
pub(super) struct RotationCursor {
    hand_off_time: DateTime<Utc>,
    anchor_local: Option<NaiveDateTime>,
    interval: RotationInterval,
    tz: Tz,
    step: i64,
    /// For `Month`/`Year`, the stepped calendar date (preserving end-of-month clamping such as
    /// Jan 31 -> Feb 28 -> Mar 28) while keeping `anchor_local.time()` fixed.
    current_date: Option<NaiveDate>,
}

impl RotationCursor {
    fn new(hand_off_time: DateTime<Utc>, interval: RotationInterval, tz: Tz) -> Self {
        let anchor_local = local_time_in(tz, hand_off_time);
        Self {
            hand_off_time,
            anchor_local,
            interval,
            tz,
            step: 0,
            current_date: anchor_local.map(|local| local.date()),
        }
    }

    fn at_step(&self, k: i64) -> Option<DateTime<Utc>> {
        let count = i64::from(self.interval.count.max(1));
        match self.interval.unit {
            RotationUnit::Hour => k
                .checked_mul(count)
                .and_then(Duration::try_hours)
                .and_then(|step| self.hand_off_time.checked_add_signed(step)),
            RotationUnit::Day | RotationUnit::Week => {
                let days = if self.interval.unit == RotationUnit::Week {
                    7
                } else {
                    1
                };
                let local = self.anchor_local?;
                let total_days = k.checked_mul(count)?.checked_mul(days)?;
                let step = Duration::try_days(total_days)?;
                let date = local.date().checked_add_signed(step)?;
                try_resolve_local_in_tz(self.tz, NaiveDateTime::new(date, local.time()))
            }
            RotationUnit::Month | RotationUnit::Year => None,
        }
    }

    fn current(&self) -> DateTime<Utc> {
        let beyond = if self.step >= 0 {
            DateTime::<Utc>::MAX_UTC
        } else {
            DateTime::<Utc>::MIN_UTC
        };
        match self.interval.unit {
            RotationUnit::Hour | RotationUnit::Day | RotationUnit::Week => {
                self.at_step(self.step).unwrap_or(beyond)
            }
            RotationUnit::Month | RotationUnit::Year => self
                .current_date
                .zip(self.anchor_local)
                .and_then(|(date, local)| {
                    try_resolve_local_in_tz(self.tz, NaiveDateTime::new(date, local.time()))
                })
                .unwrap_or(beyond),
        }
    }

    /// The hand-off `turns` after this one, of a rotation of hours, days or weeks.
    fn skip(&mut self, turns: i64) -> DateTime<Utc> {
        self.step = self.step.saturating_add(turns);
        self.current()
    }

    pub(super) fn step_by(&mut self, sign: i32) -> DateTime<Utc> {
        let s = i64::from(sign.signum());
        if s == 0 {
            return self.current();
        }
        let beyond = if s > 0 {
            DateTime::<Utc>::MAX_UTC
        } else {
            DateTime::<Utc>::MIN_UTC
        };
        match self.interval.unit {
            RotationUnit::Hour | RotationUnit::Day | RotationUnit::Week => {
                let Some(next) = self.step.checked_add(s) else {
                    return beyond;
                };
                self.step = next;
                self.at_step(next).unwrap_or(beyond)
            }
            RotationUnit::Month | RotationUnit::Year => {
                let count = i64::from(self.interval.count.max(1));
                let months_per_unit = if self.interval.unit == RotationUnit::Year {
                    12
                } else {
                    1
                };
                let delta = s
                    .checked_mul(count)
                    .and_then(|v| v.checked_mul(months_per_unit));
                self.current_date = self
                    .current_date
                    .zip(delta)
                    .and_then(|(date, months)| add_calendar_months(date, months));
                self.step = self.step.saturating_add(s);
                self.current_date
                    .zip(self.anchor_local)
                    .and_then(|(date, local)| {
                        try_resolve_local_in_tz(self.tz, NaiveDateTime::new(date, local.time()))
                    })
                    .unwrap_or(beyond)
            }
        }
    }
}

/// Aligns `current_start` onto the hand-off grid anchored at `hand_off_time`, returning
/// `(period_start, period_end, k, cursor)` where `cursor` sits at `period_end` (`k + 1`).
fn align_cursor(
    hand_off_time: DateTime<Utc>,
    interval: RotationInterval,
    tz: Tz,
    current_start: DateTime<Utc>,
) -> (DateTime<Utc>, DateTime<Utc>, i64, RotationCursor) {
    let mut cursor = RotationCursor::new(hand_off_time, interval, tz);
    let count = i64::from(interval.count.max(1));
    let elapsed = current_start - hand_off_time;
    // Fast jump estimate for Hour/Day/Week to avoid millions of iterations on distant dates;
    // none where a date cannot hold it.
    let jump_k = match interval.unit {
        RotationUnit::Hour => Some(elapsed.num_seconds().div_euclid(count * 3600)),
        RotationUnit::Day | RotationUnit::Week => {
            let days = if interval.unit == RotationUnit::Week {
                count * 7
            } else {
                count
            };
            Some(elapsed.num_days().div_euclid(days))
        }
        RotationUnit::Month | RotationUnit::Year => None,
    };
    if let Some(k) = jump_k {
        if cursor.at_step(k).is_some() {
            cursor.step = k;
        }
    }

    let mut period_start = cursor.current();
    // Walk backward if estimate overshot.
    while period_start > current_start {
        let prev = cursor.step_by(-1);
        if prev == period_start {
            break;
        }
        period_start = prev;
    }

    // Walk forward so `period_start <= current_start < period_end`.
    loop {
        let k = cursor.step;
        let period_end = cursor.step_by(1);
        // A turn that ends at the last moment a date can hold is the last there is.
        if period_end > current_start || period_end == period_start {
            return (period_start, period_end, k, cursor);
        }
        period_start = period_end;
    }
}

/// Finds the smallest rotation grid boundary `hand_off_time + k * interval` that is
/// strictly greater than `current_start`, AND returns `(period_start, period_end, k)`
/// where `period_start <= current_start < period_end`.
pub fn align_to_rotation_grid(
    hand_off_time: DateTime<Utc>,
    interval: RotationInterval,
    tz: Tz,
    current_start: DateTime<Utc>,
) -> (DateTime<Utc>, DateTime<Utc>, i64) {
    let (period_start, period_end, k, _) = align_cursor(hand_off_time, interval, tz, current_start);
    (period_start, period_end, k)
}

/// Counts the hand-offs of a layer that starts at `layer_start` on or before `target`: the
/// turns that have passed by then. Used by O(1) analytical turn formula for
/// `RestrictionType::None`.
///
/// As Node's `countElapsedRotationPeriods` (Layer.ts) counts them, from the first hand-off
/// after the layer starts (`moveHandsOffTimeAfterCurrentEventStartTime`): `hand_off_time`
/// itself when it is later than `layer_start` - the first turn runs from the layer's start
/// to it, however long that is - else the first boundary of its grid after `layer_start`.
pub fn count_elapsed_rotation_periods(
    hand_off_time: DateTime<Utc>,
    interval: RotationInterval,
    tz: Tz,
    layer_start: DateTime<Utc>,
    target: DateTime<Utc>,
) -> i64 {
    if hand_off_time > layer_start {
        if hand_off_time > target {
            return 0;
        }
        let (_, _, passed) = align_to_rotation_grid(hand_off_time, interval, tz, target);
        return passed + 1;
    }
    let (_, first, layer_step) = align_to_rotation_grid(hand_off_time, interval, tz, layer_start);
    if first > target {
        return 0;
    }
    let (_, _, target_step) = align_to_rotation_grid(hand_off_time, interval, tz, target);
    target_step - layer_step
}

/// The turn of a layer `at` falls in, `[start, end)`: before the layer's hand-off, the
/// first turn, from the layer's start to the hand-off; after it, the turn of the hand-off
/// grid that holds `at`.
fn turn_period_at(config: &LayerConfig, tz: Tz, at: DateTime<Utc>) -> UtcInterval {
    let (start, end, _) = turn_cursor_at(config, tz, at);
    (start, end)
}

/// [`turn_period_at`] together with a [`RotationCursor`] positioned at `end` so later turns
/// step from `config.hand_off_time`'s wall clock instead of drifting on a skipped DST hour.
fn turn_cursor_at(
    config: &LayerConfig,
    tz: Tz,
    at: DateTime<Utc>,
) -> (DateTime<Utc>, DateTime<Utc>, RotationCursor) {
    if config.hand_off_time > at {
        return (
            config.start_date_time_of_layer,
            config.hand_off_time,
            RotationCursor::new(config.hand_off_time, config.rotation, tz),
        );
    }
    let (start, end, _, cursor) = align_cursor(config.hand_off_time, config.rotation, tz, at);
    (start, end, cursor)
}

/// Merges overlapping or abutting `[start, end)` UTC intervals.
pub fn merge_intervals(
    mut intervals: Vec<(DateTime<Utc>, DateTime<Utc>)>,
) -> Vec<(DateTime<Utc>, DateTime<Utc>)> {
    intervals.retain(|(s, e)| e > s);
    intervals.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut merged: Vec<(DateTime<Utc>, DateTime<Utc>)> = Vec::with_capacity(intervals.len());
    for (s, e) in intervals {
        if let Some(last) = merged.last_mut() {
            if s <= last.1 {
                if e > last.1 {
                    last.1 = e;
                }
                continue;
            }
        }
        merged.push((s, e));
    }
    merged
}

/// Intersects `[start, end)` against `restrictions` in `tz`.
///
/// - `RestrictionType::None`: returns `[(start, end)]`.
/// - `RestrictionType::Daily`: supports normal `[s, e]` and overnight wrap (`e < s`,
///   iterating from `startOfDay(start) - 1 day` in `tz` so morning tails are kept).
/// - `RestrictionType::Weekly`: anchors to ISO week start (Monday 00:00 in `tz`);
///   supports wrap-around (`start > end`, e.g. Fri 20:00 -> Mon 08:00), emitting head
///   tail `[weekStart, endTime]` + main `[startTime, endTime + 7 wall-clock days]`,
///   tiled weekly and merged.
///
/// This is the hours a restriction holds, as working hours read them: a Daily
/// restriction with no window of the day reads as no restriction, so a policy whose
/// hours never open pages straight away, as Node's `WorkingHours.getNextStart` has it.
/// A layer's turns are cut by [`trim_turn`], as Layer.ts cuts them.
pub fn apply_restrictions(
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    restrictions: &RestrictionTimes,
    tz: Tz,
) -> Vec<(DateTime<Utc>, DateTime<Utc>)> {
    if end <= start {
        return Vec::new();
    }
    match restrictions.restriction_type {
        RestrictionType::None => vec![(start, end)],
        RestrictionType::Daily => {
            let Some(day_r) = restrictions.day_restriction_times else {
                return vec![(start, end)];
            };
            let local_start = start.with_timezone(&tz).naive_local();
            let local_end = end.with_timezone(&tz).naive_local();
            let mut cursor_date = local_start.date() - Duration::days(1);
            let stop_date = local_end.date() + Duration::days(1);
            let mut raw = Vec::new();

            let s_time = day_r.start_time.to_naive_time();
            let e_time = day_r.end_time.to_naive_time();
            let overnight = day_r.end_time < day_r.start_time;

            while cursor_date <= stop_date {
                if overnight {
                    let seg_start =
                        resolve_local_in_tz(tz, NaiveDateTime::new(cursor_date, s_time));
                    let next_day = cursor_date + Duration::days(1);
                    let seg_end = resolve_local_in_tz(tz, NaiveDateTime::new(next_day, e_time));
                    let clamped_s = seg_start.max(start);
                    let clamped_e = seg_end.min(end);
                    if clamped_e > clamped_s {
                        raw.push((clamped_s, clamped_e));
                    }
                } else {
                    let seg_start =
                        resolve_local_in_tz(tz, NaiveDateTime::new(cursor_date, s_time));
                    let seg_end = resolve_local_in_tz(tz, NaiveDateTime::new(cursor_date, e_time));
                    let clamped_s = seg_start.max(start);
                    let clamped_e = seg_end.min(end);
                    if clamped_e > clamped_s {
                        raw.push((clamped_s, clamped_e));
                    }
                }
                cursor_date += Duration::days(1);
            }
            merge_intervals(raw)
        }
        RestrictionType::Weekly => {
            if restrictions.weekly_restriction_times.is_empty() {
                return vec![(start, end)];
            }
            let local_start = start.with_timezone(&tz).naive_local();
            let local_end = end.with_timezone(&tz).naive_local();
            let start_dow = i64::from(local_start.date().weekday().num_days_from_monday());
            let mut week_monday =
                local_start.date() - Duration::days(start_dow) - Duration::days(7);
            let stop_date = local_end.date() + Duration::days(7);
            let mut raw = Vec::new();

            while week_monday <= stop_date {
                for w in &restrictions.weekly_restriction_times {
                    let s_date = week_monday + Duration::days(w.start_day.days_from_monday());
                    let e_date = week_monday + Duration::days(w.end_day.days_from_monday());
                    if w.wraps_week() {
                        // Head tail: [Monday 00:00, endDay endTime]
                        let head_s = resolve_local_in_tz(
                            tz,
                            NaiveDateTime::new(week_monday, NaiveTime::MIN),
                        );
                        let head_e = resolve_local_in_tz(
                            tz,
                            NaiveDateTime::new(e_date, w.end_time.to_naive_time()),
                        );
                        let cs = head_s.max(start);
                        let ce = head_e.min(end);
                        if ce > cs {
                            raw.push((cs, ce));
                        }
                        // Main: [startDay startTime, endDay + 7 wall-clock days endTime]
                        let main_s = resolve_local_in_tz(
                            tz,
                            NaiveDateTime::new(s_date, w.start_time.to_naive_time()),
                        );
                        let main_e = resolve_local_in_tz(
                            tz,
                            NaiveDateTime::new(
                                e_date + Duration::days(7),
                                w.end_time.to_naive_time(),
                            ),
                        );
                        let ms = main_s.max(start);
                        let me = main_e.min(end);
                        if me > ms {
                            raw.push((ms, me));
                        }
                    } else {
                        let seg_s = resolve_local_in_tz(
                            tz,
                            NaiveDateTime::new(s_date, w.start_time.to_naive_time()),
                        );
                        let seg_e = resolve_local_in_tz(
                            tz,
                            NaiveDateTime::new(e_date, w.end_time.to_naive_time()),
                        );
                        let cs = seg_s.max(start);
                        let ce = seg_e.min(end);
                        if ce > cs {
                            raw.push((cs, ce));
                        }
                    }
                }
                week_monday += Duration::days(7);
            }
            merge_intervals(raw)
        }
    }
}

/// A layer's turn `[start, end)` cut to its restriction times, as Node's
/// `LayerUtil.trimStartAndEndTimesBasedOnRestrictionTimes` (Layer.ts) cuts it, where
/// working hours read the same restriction otherwise (`apply_restrictions`):
///
/// - a Daily restriction with no window of the day leaves nothing: the layer is on call
///   at no time, and the layers below it take its time;
/// - an overnight Daily window (it ends before it starts, 23:00 to 11:00) is two shifts
///   a night: from its start to 1 ms before the next day starts (23:59:59.999 on a normal
///   day, and the end of the repeated hour when clocks fall back at midnight), and from
///   the start of the next day to its end (`getEventsByDailyRestriction`).
fn trim_turn(
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    restrictions: &RestrictionTimes,
    tz: Tz,
) -> Vec<UtcInterval> {
    match (
        restrictions.restriction_type,
        restrictions.day_restriction_times,
    ) {
        (RestrictionType::Daily, None) => Vec::new(),
        (RestrictionType::Daily, Some(window)) if window.end_time < window.start_time => {
            overnight_turn(start, end, window, tz)
        }
        _ => apply_restrictions(start, end, restrictions, tz),
    }
}

/// An overnight Daily window cut out of `[start, end)` night by night, from the night
/// before the day `start` falls on, on `tz`'s clock.
fn overnight_turn(
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    window: DailyRestriction,
    tz: Tz,
) -> Vec<UtcInterval> {
    let mut pieces = Vec::new();
    let mut day = start.with_timezone(&tz).date_naive() - Duration::days(1);
    let last_day = end.with_timezone(&tz).date_naive();
    while day <= last_day {
        let next_day = day + Duration::days(1);
        let morning_start = resolve_local_in_tz(tz, next_day.and_time(NaiveTime::MIN));
        let night_end = morning_start
            .checked_sub_signed(Duration::milliseconds(1))
            .unwrap_or(morning_start);
        let night = (
            resolve_local_in_tz(tz, day.and_time(window.start_time.to_naive_time())),
            night_end,
        );
        let morning = (
            morning_start,
            resolve_local_in_tz(tz, next_day.and_time(window.end_time.to_naive_time())),
        );
        for (piece_start, piece_end) in [night, morning] {
            let piece_start = piece_start.max(start);
            let piece_end = piece_end.min(end);
            if piece_end > piece_start {
                pieces.push((piece_start, piece_end));
            }
        }
        day = next_day;
    }
    pieces
}

/// Subtracts `holidays` (evaluated as whole calendar days midnight-to-midnight in `tz`) from
/// `intervals`. Holidays are cut *after* restriction trimming and do NOT suppress rotation
/// advancement.
pub fn subtract_holidays(
    intervals: Vec<(DateTime<Utc>, DateTime<Utc>)>,
    holidays: &[HolidayDates],
    tz: Tz,
) -> Vec<(DateTime<Utc>, DateTime<Utc>)> {
    subtract_periods(intervals, &holiday_periods(holidays, tz))
}

/// The time `holidays` take on `tz`'s clock, in order and merged.
fn holiday_periods(holidays: &[HolidayDates], tz: Tz) -> Vec<UtcInterval> {
    merge_intervals(holidays.iter().filter_map(|h| h.to_period(tz)).collect())
}

/// `intervals` without `periods`, which are in order.
fn subtract_periods(intervals: Vec<UtcInterval>, periods: &[UtcInterval]) -> Vec<UtcInterval> {
    if periods.is_empty() {
        return intervals;
    }
    let mut out = Vec::new();
    for (mut cur_s, cur_e) in intervals {
        for &(hs, he) in periods {
            if he <= cur_s {
                continue;
            }
            if hs >= cur_e {
                break;
            }
            if hs > cur_s {
                out.push((cur_s, hs.min(cur_e)));
            }
            cur_s = cur_s.max(he);
            if cur_s >= cur_e {
                break;
            }
        }
        if cur_s < cur_e {
            out.push((cur_s, cur_e));
        }
    }
    out
}

/// Returns whether `hours` defines at least one non-empty working-hours window
/// (matching Node's `WorkingHours.getWindows` non-empty check).
fn has_valid_working_hours_windows(hours: &RestrictionTimes) -> bool {
    match hours.restriction_type {
        RestrictionType::None => false,
        RestrictionType::Daily => {
            let Some(ref d) = hours.day_restriction_times else {
                return false;
            };
            (d.start_time.hour, d.start_time.minute) != (d.end_time.hour, d.end_time.minute)
        }
        RestrictionType::Weekly => hours.weekly_restriction_times.iter().any(|w| {
            let same_day = w.start_day == w.end_day;
            !(same_day
                && (w.start_time.hour, w.start_time.minute) == (w.end_time.hour, w.end_time.minute))
        }),
    }
}

/// The first moment from `at` onwards that is inside `hours` on `timezone`'s clock and NOT on
/// any of `holidays` (`WorkingHours.getNextStart`).
///
/// Returns `Some(at)` when `at` is already inside working hours and not on a holiday.
/// Returns `None` when the timezone is missing/unknown or `hours` never open (caller pages right
/// away rather than holding forever).
pub fn working_hours_next_start(
    hours: &RestrictionTimes,
    timezone: Option<&str>,
    holidays: &[HolidayDates],
    at: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let tz: Tz = timezone?.trim().parse::<Tz>().ok()?;
    if !has_valid_working_hours_windows(hours) {
        return None;
    }

    let holiday_periods = merge_intervals(
        holidays
            .iter()
            .filter_map(|h| h.to_period(tz))
            .filter(|&(_, end)| end > at)
            .collect(),
    );

    let mut from = at;
    for _ in 0..=holiday_periods.len() {
        let windows = apply_restrictions(from, from + Duration::days(8), hours, tz);
        let start = windows.first().map(|(s, _)| *s)?;
        if let Some(&(_, holiday_end)) = holiday_periods
            .iter()
            .find(|&&(hs, he)| start >= hs && start < he)
        {
            from = holiday_end;
            continue;
        }
        return Some(start);
    }
    None
}
