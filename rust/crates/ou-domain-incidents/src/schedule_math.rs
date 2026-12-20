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

use chrono::{
    DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, Offset, SubsecRound,
    TimeZone, Timelike, Utc,
};
use ou_tz::Tz;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Default pre-window simulation cap (5,000,000 periods).
pub const DEFAULT_PRE_WINDOW_CAP: usize = 5_000_000;
/// Default in-window simulation cap (1,000,000 periods).
pub const DEFAULT_IN_WINDOW_CAP: usize = 1_000_000;
/// Calendar feed simulation cap (200,000 periods).
pub const CALENDAR_FEED_SIMULATION_CAP: usize = 200_000;
/// Checkpoint stride during restricted rotation simulation.
pub const CHECKPOINT_EVERY_TURNS: usize = 256;
/// Seconds across which adjacent on-call hours windows are joined
/// (`ScheduleOnCallHours.ON_CALL_HOURS_SETTLE_SECONDS`).
pub const ON_CALL_HOURS_SETTLE_SECONDS: i64 = 5;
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
/// `restictionType` on deserialize, and emitting **both** in JSON until June 2027 deprecation.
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RestrictionTimesWireOut<'a> {
    restriction_type: RestrictionType,
    #[serde(rename = "restictionType")]
    legacy_restiction_type: RestrictionType,
    day_restriction_times: &'a Option<DailyRestriction>,
    weekly_restriction_times: &'a [WeeklyRestriction],
}

impl Serialize for RestrictionTimes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let wire = RestrictionTimesWireOut {
            restriction_type: self.restriction_type,
            legacy_restiction_type: self.restriction_type,
            day_restriction_times: &self.day_restriction_times,
            weekly_restriction_times: &self.weekly_restriction_times,
        };
        wire.serialize(serializer)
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

/// One user override (either named cover or skip when `route_alerts_to_user_id` is `None`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserOverrideRecord {
    /// User being overridden/away.
    pub override_user_id: String,
    /// Replacement user (`None` or empty means **skip** override).
    pub route_alerts_to_user_id: Option<String>,
    /// Optional policy scope (`None` means global override).
    pub on_call_duty_policy_id: Option<String>,
    /// Override start (UTC).
    pub starts_at: DateTime<Utc>,
    /// Override end (UTC).
    pub ends_at: DateTime<Utc>,
}

impl UserOverrideRecord {
    /// Returns `true` when this override is a skip (no replacement user): no id, or an
    /// empty one, as Node's `UserOverrideUtil.isSkip` (`!routeAlertsToUserId`) reads it.
    pub fn is_skip(&self) -> bool {
        self.route_alerts_to_user_id
            .as_deref()
            .is_none_or(str::is_empty)
    }

    /// Precedence rank (`UserOverrideUtil.getPrecedence`, lower wins):
    /// - `0`: Policy-scoped cover
    /// - `1`: Policy-scoped skip
    /// - `2`: Global cover
    /// - `3`: Global skip
    ///
    /// Policy-scoped when it has a policy id that is not empty, as Node reads it.
    pub fn precedence(&self) -> u8 {
        let is_policy = self
            .on_call_duty_policy_id
            .as_deref()
            .is_some_and(|s| !s.is_empty());
        let is_skip = self.is_skip();
        match (is_policy, is_skip) {
            (true, false) => 0,
            (true, true) => 1,
            (false, false) => 2,
            (false, true) => 3,
        }
    }

    /// Checks whether this override applies for `policy_id`:
    /// - Policy-blind callers (`policy_id == None`) apply ONLY global overrides.
    /// - Policy-scoped callers apply matching policy overrides AND global overrides.
    ///
    /// Ids - of policies here, of people wherever overrides are matched to turns - are
    /// compared ignoring ASCII case, where Node compares them as they are: they are UUIDs,
    /// which Postgres always hands Node in lower case, so this gives Node's answer for every
    /// id Node sees, and the same answer for one a caller holds in upper case.
    pub fn applies_to_policy(&self, policy_id: Option<&str>) -> bool {
        match (self.on_call_duty_policy_id.as_deref(), policy_id) {
            (None | Some(""), _) => true,
            (Some(ov_pid), Some(caller_pid)) => ov_pid.eq_ignore_ascii_case(caller_pid),
            (Some(_), None) => false,
        }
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
    /// Precedence rank (`0..=3`) of the winning override.
    pub precedence: u8,
    /// The override's own start timestamp (UTC), not the split segment's (`overrideStartsAt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub override_starts_at: Option<DateTime<Utc>>,
    /// The override's own end timestamp (UTC), not the split segment's (`overrideEndsAt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub override_ends_at: Option<DateTime<Utc>>,
    /// Policy scope of the winning override (`None` when global).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_call_duty_policy_id: Option<String>,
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

/// Checkpoint saved during restricted rotation simulation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RotationCheckpoint {
    /// Period boundary timestamp.
    pub period_start: DateTime<Utc>,
    /// User turn index at `period_start`.
    pub user_index: usize,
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

/// Resolves a local `NaiveDateTime` in `tz` as moment-timezone does: a time the clocks
/// repeat (fall back) is its first occurrence, and a time they skip (spring forward) is
/// read with the offset in force before the skip, so it lands as much later as the skip
/// is long - 02:30 on the night New York goes from 02:00 to 03:00 is 03:30.
///
/// A time that, read in `tz`, is past the last moment chrono holds is that last moment.
fn resolve_local_in_tz(tz: Tz, naive: NaiveDateTime) -> DateTime<Utc> {
    try_resolve_local_in_tz(tz, naive).unwrap_or(DateTime::<Utc>::MAX_UTC)
}

/// [`resolve_local_in_tz`], or `None` when the time, read in `tz`, is a moment chrono cannot
/// hold.
fn try_resolve_local_in_tz(tz: Tz, naive: NaiveDateTime) -> Option<DateTime<Utc>> {
    match tz.from_local_datetime(&naive) {
        chrono::LocalResult::Single(dt) => Some(dt.with_timezone(&Utc)),
        chrono::LocalResult::Ambiguous(earliest, _) => Some(earliest.with_timezone(&Utc)),
        chrono::LocalResult::None => {
            // No zone skips twice within a day: a day earlier is before the skip.
            let day_before = naive.checked_sub_signed(Duration::days(1)).unwrap_or(naive);
            let before = tz.offset_from_utc_datetime(&day_before).fix();
            naive
                .checked_sub_offset(before)
                .map(|utc| DateTime::<Utc>::from_naive_utc_and_offset(utc, Utc))
        }
    }
}

/// `at` on the wall clock of `tz`, or `None` when that is past what chrono holds.
fn local_time_in(tz: Tz, at: DateTime<Utc>) -> Option<NaiveDateTime> {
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

/// Finds the smallest rotation grid boundary `hand_off_time + k * interval` that is
/// strictly greater than `current_start`, AND returns `(period_start, period_end, k)`
/// where `period_start <= current_start < period_end`.
pub fn align_to_rotation_grid(
    hand_off_time: DateTime<Utc>,
    interval: RotationInterval,
    tz: Tz,
    current_start: DateTime<Utc>,
) -> (DateTime<Utc>, DateTime<Utc>, i64) {
    // Fast jump estimate for Hour/Day/Week to avoid millions of iterations on distant dates.
    let mut k: i64 = match interval.unit {
        RotationUnit::Hour => {
            let secs = i64::from(interval.count.max(1)) * 3600;
            (current_start - hand_off_time)
                .num_seconds()
                .div_euclid(secs)
        }
        RotationUnit::Day => {
            let days = i64::from(interval.count.max(1));
            (current_start - hand_off_time).num_days().div_euclid(days)
        }
        RotationUnit::Week => {
            let days = i64::from(interval.count.max(1)) * 7;
            (current_start - hand_off_time).num_days().div_euclid(days)
        }
        RotationUnit::Month | RotationUnit::Year => 0,
    };

    let mut period_start = match interval.unit {
        RotationUnit::Hour => hand_off_time + Duration::hours(k * i64::from(interval.count.max(1))),
        RotationUnit::Day => {
            let local = hand_off_time.with_timezone(&tz).naive_local();
            let date = local.date() + Duration::days(k * i64::from(interval.count.max(1)));
            resolve_local_in_tz(tz, NaiveDateTime::new(date, local.time()))
        }
        RotationUnit::Week => {
            let local = hand_off_time.with_timezone(&tz).naive_local();
            let date = local.date() + Duration::days(k * i64::from(interval.count.max(1)) * 7);
            resolve_local_in_tz(tz, NaiveDateTime::new(date, local.time()))
        }
        RotationUnit::Month | RotationUnit::Year => hand_off_time,
    };

    // Walk backward if estimate overshot.
    while period_start > current_start {
        period_start = step_rotation(period_start, interval, tz, -1);
        k -= 1;
    }

    // Walk forward so `period_start <= current_start < period_end`.
    loop {
        let period_end = step_rotation(period_start, interval, tz, 1);
        if period_end > current_start {
            return (period_start, period_end, k);
        }
        period_start = period_end;
        k += 1;
    }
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
    let first = next_hand_off(hand_off_time, interval, tz, layer_start);
    if first > target {
        return 0;
    }
    let (_, _, passed) = align_to_rotation_grid(first, interval, tz, target);
    passed + 1
}

/// The first hand-off strictly after `at`: `hand_off_time` when it is later, else the
/// smallest `hand_off_time + k * interval` after `at` (Node's
/// `moveHandsOffTimeAfterCurrentEventStartTime`, which never steps back).
fn next_hand_off(
    hand_off_time: DateTime<Utc>,
    interval: RotationInterval,
    tz: Tz,
    at: DateTime<Utc>,
) -> DateTime<Utc> {
    if hand_off_time > at {
        return hand_off_time;
    }
    align_to_rotation_grid(hand_off_time, interval, tz, at).1
}

/// The turn of a layer `at` falls in, `[start, end)`: before the layer's hand-off, the
/// first turn, from the layer's start to the hand-off; after it, the turn of the hand-off
/// grid that holds `at`.
fn turn_period_at(config: &LayerConfig, tz: Tz, at: DateTime<Utc>) -> UtcInterval {
    if config.hand_off_time > at {
        return (config.start_date_time_of_layer, config.hand_off_time);
    }
    let (start, end, _) = align_to_rotation_grid(config.hand_off_time, config.rotation, tz, at);
    (start, end)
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

/// The last moment of a day, as moment's `endOf("day")` gives it.
const END_OF_DAY: NaiveTime = match NaiveTime::from_hms_milli_opt(23, 59, 59, 999) {
    Some(time) => time,
    None => NaiveTime::MIN,
};

/// A layer's turn `[start, end)` cut to its restriction times, as Node's
/// `LayerUtil.trimStartAndEndTimesBasedOnRestrictionTimes` (Layer.ts) cuts it, where
/// working hours read the same restriction otherwise (`apply_restrictions`):
///
/// - a Daily restriction with no window of the day leaves nothing: the layer is on call
///   at no time, and the layers below it take its time;
/// - an overnight Daily window (it ends before it starts, 23:00 to 11:00) is two shifts
///   a night: from its start to the end of the day (23:59:59.999), and from the start of
///   the next day to its end (`getEventsByDailyRestriction`).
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
        let night = (
            resolve_local_in_tz(tz, day.and_time(window.start_time.to_naive_time())),
            resolve_local_in_tz(tz, day.and_time(END_OF_DAY)),
        );
        let morning = (
            resolve_local_in_tz(tz, next_day.and_time(NaiveTime::MIN)),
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
    if holidays.is_empty() || intervals.is_empty() {
        return intervals;
    }
    let merged_holidays =
        merge_intervals(holidays.iter().filter_map(|h| h.to_period(tz)).collect());
    if merged_holidays.is_empty() {
        return intervals;
    }
    let mut out = Vec::new();
    for (mut cur_s, cur_e) in intervals {
        for &(hs, he) in &merged_holidays {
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

/// Whether `at` is inside `hours` on `timezone`'s clock and not on any holiday
/// (`WorkingHours.isWithin`).
pub fn is_within_working_hours(
    hours: &RestrictionTimes,
    timezone: Option<&str>,
    holidays: &[HolidayDates],
    at: DateTime<Utc>,
) -> bool {
    working_hours_next_start(hours, timezone, holidays, at) == Some(at)
}

/// Layer expansion and priority-merging utilities (`LayerUtil`).
#[derive(Debug, Clone, Copy)]
pub struct LayerUtil;

impl LayerUtil {
    /// Expands a single layer over `[window_start, window_end)`, recording
    /// `rotation_turn_index` and un-clamped `rotation_period_starts_at_ms`.
    ///
    /// - For `RestrictionType::None`, uses the **O(1)** analytical turn formula.
    /// - For `Daily`/`Weekly`, simulates period-by-period from `start_date_time_of_layer`
    ///   with checkpoints every `CHECKPOINT_EVERY_TURNS` turns. Fully-restricted periods
    ///   do NOT advance `current_user_index`, whereas holidays cut afterwards DO advance it.
    /// - On pre-window cap exhaustion, returns `([], truncated: true)` (never emits wrong user).
    ///
    /// Turns meet at the hand-off: one ends at it, the next starts at it. Node's listing
    /// starts every turn after the first a second after the hand-off (Layer.ts) and stamps
    /// it with that second, but its own lookups of who is on call never see that second as
    /// a gap - a lookup's window starts at the moment asked about, where the turn in force
    /// starts at once - so here the turns meet, and a timeline agrees with the lookups.
    /// `rotation_period_starts_at_ms` is the turn's own start (the layer's start for its
    /// first turn), where Node stamps a turn a second after its hand-off and the first turn
    /// of a layer with no restriction with the start of the listing.
    pub fn get_layer_events_with_meta(
        layer: &LayerInput,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        caps: SimulationCaps,
    ) -> (Vec<ScheduleEvent>, bool, Vec<RotationCheckpoint>) {
        if layer.users.is_empty() || window_end <= window_start {
            return (Vec::new(), false, Vec::new());
        }
        let effective_start = window_start.max(layer.config.start_date_time_of_layer);
        if effective_start >= window_end {
            return (Vec::new(), false, Vec::new());
        }

        let tz = parse_timezone(layer.config.timezone.as_deref());
        let user_count = layer.users.len();
        let mut checkpoints = Vec::new();

        // Fast path: RestrictionType::None -> O(1) analytical turn index.
        if layer.config.restriction_times.restriction_type == RestrictionType::None {
            let elapsed = count_elapsed_rotation_periods(
                layer.config.hand_off_time,
                layer.config.rotation,
                tz,
                layer.config.start_date_time_of_layer,
                effective_start,
            );
            let mut turn_idx = elapsed.rem_euclid(user_count as i64) as usize;
            let (mut period_start, mut period_end) =
                turn_period_at(&layer.config, tz, effective_start);
            let mut events = Vec::new();
            let mut iterations = 0_usize;

            while period_start < window_end {
                if iterations >= caps.in_window_cap {
                    return (events, true, checkpoints);
                }
                iterations += 1;

                let seg_s = period_start.max(effective_start);
                let seg_e = period_end.min(window_end);
                let slices = subtract_holidays(vec![(seg_s, seg_e)], &layer.holidays, tz);
                for (s, e) in slices.into_iter().filter(|(s, e)| e > s) {
                    events.push(ScheduleEvent {
                        user_id: layer.users[turn_idx].clone(),
                        starts_at: s,
                        ends_at: e,
                        priority: layer.priority,
                        layer_id: layer.layer_id.clone(),
                        rotation_turn_index: turn_idx,
                        rotation_period_starts_at_ms: period_start.timestamp_millis(),
                        override_meta: None,
                    });
                }

                turn_idx = (turn_idx + 1) % user_count;
                period_start = period_end;
                period_end = step_rotation(period_start, layer.config.rotation, tz, 1);
            }
            return (events, false, checkpoints);
        }

        // Restricted path (Daily / Weekly): simulate from `start_date_time_of_layer`.
        let (mut period_start, mut period_end) =
            turn_period_at(&layer.config, tz, layer.config.start_date_time_of_layer);
        let mut turn_idx: usize = 0;
        let mut pre_iterations: usize = 0;
        let mut in_iterations: usize = 0;
        let mut events = Vec::new();
        let mut turns_advanced: usize = 0;

        while period_start < window_end {
            let active_in_period_start = period_start.max(layer.config.start_date_time_of_layer);
            let restricted_slices = trim_turn(
                active_in_period_start,
                period_end,
                &layer.config.restriction_times,
                tz,
            );

            let has_active_time = !restricted_slices.is_empty();
            let period_before_window = period_end <= effective_start;

            if period_before_window {
                if pre_iterations >= caps.pre_window_cap {
                    // Never emit wrong user when pre-window cap exhausts.
                    return (Vec::new(), true, checkpoints);
                }
                pre_iterations += 1;
            } else {
                if in_iterations >= caps.in_window_cap {
                    return (events, true, checkpoints);
                }
                in_iterations += 1;

                if has_active_time {
                    // Clamp to query window, then cut holidays.
                    let clamped: Vec<_> = restricted_slices
                        .into_iter()
                        .filter_map(|(s, e)| {
                            let cs = s.max(effective_start);
                            let ce = e.min(window_end);
                            (ce > cs).then_some((cs, ce))
                        })
                        .collect();
                    let after_holidays = subtract_holidays(clamped, &layer.holidays, tz);
                    for (s, e) in after_holidays {
                        events.push(ScheduleEvent {
                            user_id: layer.users[turn_idx].clone(),
                            starts_at: s,
                            ends_at: e,
                            priority: layer.priority,
                            layer_id: layer.layer_id.clone(),
                            rotation_turn_index: turn_idx,
                            rotation_period_starts_at_ms: period_start.timestamp_millis(),
                            override_meta: None,
                        });
                    }
                }
            }

            if has_active_time {
                turn_idx = (turn_idx + 1) % user_count;
                turns_advanced += 1;
                if turns_advanced.is_multiple_of(CHECKPOINT_EVERY_TURNS) {
                    checkpoints.push(RotationCheckpoint {
                        period_start: period_end,
                        user_index: turn_idx,
                    });
                }
            }

            period_start = period_end;
            period_end = step_rotation(period_start, layer.config.rotation, tz, 1);
        }

        (events, false, checkpoints)
    }

    /// Priority-merges events from multiple layers (`removeOverlappingEvents`).
    ///
    /// Ascending `priority` wins (e.g., priority 1 carves priority 2 with a 1-second seam).
    /// Active-set pruning keeps complexity near-linear instead of $O(n^2)$.
    pub fn merge_layer_events(layers_events: Vec<Vec<ScheduleEvent>>) -> Vec<ScheduleEvent> {
        let mut by_priority: BTreeMap<i32, Vec<ScheduleEvent>> = BTreeMap::new();
        for evs in layers_events {
            for ev in evs {
                if ev.ends_at > ev.starts_at {
                    by_priority.entry(ev.priority).or_default().push(ev);
                }
            }
        }

        // Higher-priority claimed intervals (sorted & merged).
        let mut claimed: Vec<(DateTime<Utc>, DateTime<Utc>)> = Vec::new();
        let mut merged_events: Vec<ScheduleEvent> = Vec::new();

        for (_priority, mut evs) in by_priority {
            evs.sort_by(|a, b| {
                a.starts_at
                    .cmp(&b.starts_at)
                    .then(a.ends_at.cmp(&b.ends_at))
            });
            let mut layer_claimed: Vec<(DateTime<Utc>, DateTime<Utc>)> = Vec::new();
            let mut claimed_idx: usize = 0;

            for ev in evs {
                // Advance active-set pointer past claimed intervals ending at/before ev.starts_at.
                while claimed_idx < claimed.len() && claimed[claimed_idx].1 <= ev.starts_at {
                    claimed_idx += 1;
                }

                let mut current_start = ev.starts_at;
                let event_end = ev.ends_at;
                let mut scan = claimed_idx;

                while scan < claimed.len() && current_start < event_end {
                    let (cs, ce) = claimed[scan];
                    if cs >= event_end {
                        break;
                    }
                    if cs > current_start {
                        // Emit segment before higher-priority carve, with 1-second seam.
                        let seg_end = (cs - Duration::seconds(1)).min(event_end);
                        if seg_end > current_start {
                            let mut piece = ev.clone();
                            piece.starts_at = current_start;
                            piece.ends_at = seg_end;
                            merged_events.push(piece);
                            layer_claimed.push((current_start, seg_end));
                        }
                    }
                    // Resume 1 second after higher-priority interval ends.
                    current_start = current_start.max(ce + Duration::seconds(1));
                    scan += 1;
                }

                if current_start < event_end {
                    let mut piece = ev.clone();
                    piece.starts_at = current_start;
                    piece.ends_at = event_end;
                    merged_events.push(piece);
                    layer_claimed.push((current_start, event_end));
                }
            }

            claimed.extend(layer_claimed);
            claimed = merge_intervals(claimed);
        }

        merged_events.sort_by(|a, b| {
            a.starts_at
                .cmp(&b.starts_at)
                .then(a.priority.cmp(&b.priority))
                .then(a.ends_at.cmp(&b.ends_at))
        });
        merged_events
    }
}

/// User override application utilities (`UserOverrideUtil`).
#[derive(Debug, Clone, Copy)]
pub struct UserOverrideUtil;

impl UserOverrideUtil {
    /// The overrides that apply for `policy_id` - with somebody away, for a stretch of
    /// time - in the order Node weighs them: by `UserOverrideRecord::precedence`, then in
    /// the order given (`getApplicableOverrides`, which puts a policy's own first, and
    /// `buildAwayIndex`, which takes skips by precedence). The first to claim a stretch of
    /// a person's turn keeps it, as `applyOverridesToEvents` applies them one by one.
    fn applicable_overrides(
        overrides: &[UserOverrideRecord],
        policy_id: Option<&str>,
    ) -> Vec<UserOverrideRecord> {
        let mut applicable: Vec<UserOverrideRecord> = overrides
            .iter()
            .filter(|ov| {
                !ov.override_user_id.is_empty()
                    && ov.ends_at > ov.starts_at
                    && ov.applies_to_policy(policy_id)
            })
            .cloned()
            .collect();
        applicable.sort_by_key(UserOverrideRecord::precedence);
        applicable
    }

    /// The stretches each skip in `applicable` has a person's turn handed on, in the order
    /// Node weighs them: a skip less the stretches an override of higher precedence for the
    /// same person names a cover for (`buildAwayIndex`).
    fn effective_skips(
        applicable: &[UserOverrideRecord],
    ) -> Vec<(UtcInterval, &UserOverrideRecord)> {
        let mut skips = Vec::new();
        for skip in applicable.iter().filter(|ov| ov.is_skip()) {
            let mut remaining = vec![(skip.starts_at, skip.ends_at)];
            for cover in applicable.iter().filter(|ov| {
                !ov.is_skip()
                    && ov.precedence() < skip.precedence()
                    && ov
                        .override_user_id
                        .eq_ignore_ascii_case(&skip.override_user_id)
            }) {
                remaining = remaining
                    .into_iter()
                    .flat_map(|(s, e)| {
                        [(s, e.min(cover.starts_at)), (s.max(cover.ends_at), e)]
                            .into_iter()
                            .filter(|(piece_s, piece_e)| piece_e > piece_s)
                    })
                    .collect();
            }
            skips.extend(remaining.into_iter().map(|range| (range, skip)));
        }
        skips
    }

    /// Who has a turn handed on, `[start, end)`: the first after `turn_index` in the
    /// layer's turn order, wrapping round, who is away at no moment of it - with a cover
    /// or skipped - and is none of `exclude` (`getNextAvailable`).
    fn next_available(
        layer_users: &[String],
        turn_index: usize,
        (start, end): UtcInterval,
        applicable: &[UserOverrideRecord],
        exclude: &[&str],
    ) -> Option<String> {
        let n = layer_users.len();
        (1..n)
            .map(|step| &layer_users[(turn_index + step) % n])
            .find(|candidate| {
                !exclude
                    .iter()
                    .any(|user| user.eq_ignore_ascii_case(candidate))
                    && !applicable.iter().any(|ov| {
                        ov.override_user_id.eq_ignore_ascii_case(candidate)
                            && ov.starts_at < end
                            && ov.ends_at > start
                    })
            })
            .cloned()
    }

    /// One turn through the skip pass (`skipEvent`): itself, or - while its person is
    /// skipped - the stretches it splits into where the skip, or somebody else in the
    /// layer's time away, starts or ends, joined again where they touch and say the same
    /// (`joinTouchingPieces`): the same person, for the same skip.
    fn skip_event(
        event: ScheduleEvent,
        layer_users: &[String],
        applicable: &[UserOverrideRecord],
        skips: &[(UtcInterval, &UserOverrideRecord)],
    ) -> Vec<ScheduleEvent> {
        let mine: Vec<(UtcInterval, &UserOverrideRecord)> = skips
            .iter()
            .filter(|((s, e), skip)| {
                skip.override_user_id.eq_ignore_ascii_case(&event.user_id)
                    && *s < event.ends_at
                    && *e > event.starts_at
            })
            .copied()
            .collect();
        if mine.is_empty() {
            return vec![event];
        }

        let mut cuts = vec![event.starts_at, event.ends_at];
        let layer_away = applicable.iter().filter(|ov| {
            layer_users
                .iter()
                .any(|user| user.eq_ignore_ascii_case(&ov.override_user_id))
        });
        let ranges = mine
            .iter()
            .map(|(range, _)| *range)
            .chain(layer_away.map(|ov| (ov.starts_at, ov.ends_at)));
        for (s, e) in ranges {
            cuts.extend(
                [s, e]
                    .into_iter()
                    .filter(|at| event.starts_at < *at && *at < event.ends_at),
            );
        }
        cuts.sort();
        cuts.dedup();

        let mut pieces: Vec<(ScheduleEvent, Option<&UserOverrideRecord>)> = Vec::new();
        for pair in cuts.windows(2) {
            let (s, e) = (pair[0], pair[1]);
            let mut piece = event.clone();
            piece.starts_at = s;
            piece.ends_at = e;
            let skip = mine
                .iter()
                .find(|((skip_s, skip_e), _)| *skip_s < e && *skip_e > s)
                .map(|(_, skip)| *skip);
            if let Some(skip) = skip {
                let Some(taker) = Self::next_available(
                    layer_users,
                    event.rotation_turn_index,
                    (s, e),
                    applicable,
                    &[],
                ) else {
                    // Nobody left in the layer: it has nobody on call for this stretch.
                    continue;
                };
                piece.user_id = taker;
                piece.override_meta = Some(OverrideMeta {
                    original_user_id: event.user_id.clone(),
                    is_skip: true,
                    precedence: skip.precedence(),
                    override_starts_at: Some(skip.starts_at),
                    override_ends_at: Some(skip.ends_at),
                    on_call_duty_policy_id: skip
                        .on_call_duty_policy_id
                        .clone()
                        .filter(|s| !s.is_empty()),
                });
            }
            let same_as_last = pieces.last_mut().filter(|(last, last_skip)| {
                last.ends_at == s
                    && last.user_id == piece.user_id
                    && last_skip.map(skip_identity) == skip.map(skip_identity)
            });
            match same_as_last {
                Some((last, _)) => last.ends_at = e,
                None => pieces.push((piece, skip)),
            }
        }
        pieces.into_iter().map(|(piece, _)| piece).collect()
    }

    /// Step 2 of 4: Applies skip overrides *per layer before merge*.
    ///
    /// A skip override (`route_alerts_to_user_id == None`) hands the skipped stretch of a
    /// turn to the next user in `layer_users` after `event.rotation_turn_index` who is NOT
    /// away (neither covered nor skipped) then. If everyone in the layer is away, the
    /// stretch is dropped so lower-priority layers can cover it. The base rotation index
    /// never shifts. Only the skipped person's turns are split, as Node's
    /// `applySkipsToLayerEvents` splits them.
    pub fn apply_skips_to_layer_events(
        events: Vec<ScheduleEvent>,
        layer_users: &[String],
        overrides: &[UserOverrideRecord],
        policy_id: Option<&str>,
    ) -> Vec<ScheduleEvent> {
        let applicable = Self::applicable_overrides(overrides, policy_id);
        let skips = Self::effective_skips(&applicable);
        events
            .into_iter()
            .flat_map(|event| Self::skip_event(event, layer_users, &applicable, &skips))
            .collect()
    }

    /// Step 4 of 4: Applies named cover overrides *after* priority merge, as Node's
    /// `applyOverridesToEvents` does: each cover in turn, in the order
    /// [`Self::applicable_overrides`] gives them, cuts the turns of the person it covers
    /// (`splitEventByOverride`). The first cover to claim a stretch of a person's turn keeps
    /// it, and a stretch an override already changed - a turn handed on by a skip, or taken
    /// by an earlier cover - is left whole (overrides are not transitive).
    pub fn apply_overrides_to_events(
        events: Vec<ScheduleEvent>,
        overrides: &[UserOverrideRecord],
        policy_id: Option<&str>,
    ) -> Vec<ScheduleEvent> {
        let applicable = Self::applicable_overrides(overrides, policy_id);
        // A skip names nobody to hand a turn to (`isSkip`): it was applied before the merge.
        let covers = applicable.iter().filter_map(|ov| {
            ov.route_alerts_to_user_id
                .as_deref()
                .filter(|cover_user| !cover_user.is_empty())
                .map(|cover_user| (ov, cover_user))
        });
        let mut working = events;
        for (ov, cover_user) in covers {
            working = working
                .into_iter()
                .flat_map(|event| Self::split_event_by_override(event, ov, cover_user))
                .collect();
        }
        working
    }

    /// One turn cut by one cover, as Node's `splitEventByOverride` cuts it: a turn of
    /// somebody else, or one an override already changed, is left whole; otherwise the
    /// stretch the cover overlaps goes to `cover_user`, and the turn's person keeps what is
    /// before and after it. The bounds are compared by the second, as `OneUptimeDate`'s
    /// `isAfter`, `isBefore`, `isOnOrAfter` and `isOnOrBefore` compare them, so a cover
    /// within the second a turn starts takes the turn from its start, and one that ends
    /// within that second does not reach it.
    fn split_event_by_override(
        event: ScheduleEvent,
        ov: &UserOverrideRecord,
        cover_user: &str,
    ) -> Vec<ScheduleEvent> {
        let second = |at: DateTime<Utc>| at.timestamp();
        if event.override_meta.is_some()
            || !event.user_id.eq_ignore_ascii_case(&ov.override_user_id)
            || second(ov.starts_at) >= second(event.ends_at)
            || second(ov.ends_at) <= second(event.starts_at)
        {
            return vec![event];
        }
        let cover_start = if second(ov.starts_at) > second(event.starts_at) {
            ov.starts_at
        } else {
            event.starts_at
        };
        let cover_end = if second(ov.ends_at) < second(event.ends_at) {
            ov.ends_at
        } else {
            event.ends_at
        };
        let mut pieces = Vec::with_capacity(3);
        if second(event.starts_at) < second(cover_start) {
            pieces.push(ScheduleEvent {
                ends_at: cover_start,
                ..event.clone()
            });
        }
        pieces.push(ScheduleEvent {
            user_id: cover_user.to_string(),
            starts_at: cover_start,
            ends_at: cover_end,
            override_meta: Some(OverrideMeta {
                original_user_id: event.user_id.clone(),
                is_skip: false,
                precedence: ov.precedence(),
                override_starts_at: Some(ov.starts_at),
                override_ends_at: Some(ov.ends_at),
                on_call_duty_policy_id: ov.on_call_duty_policy_id.clone().filter(|s| !s.is_empty()),
            }),
            ..event.clone()
        });
        if second(event.ends_at) > second(cover_end) {
            pieces.push(ScheduleEvent {
                starts_at: cover_end,
                ..event
            });
        }
        pieces
    }
}

/// What makes two stretches handed on the same skip, as Node's `getSkipIdentity` tells
/// them apart: whose skip, from when to when, for which policy.
fn skip_identity(skip: &UserOverrideRecord) -> (&str, DateTime<Utc>, DateTime<Utc>, &str) {
    (
        skip.override_user_id.as_str(),
        skip.starts_at,
        skip.ends_at,
        skip.on_call_duty_policy_id.as_deref().unwrap_or_default(),
    )
}

/// Complete computed roster snapshot for an on-call schedule at a point in time
/// (`OnCallDutyPolicyScheduleService.refreshCurrentUserIdAndHandoffTimeInSchedule`, #14417).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleRosterSnapshot {
    /// Currently on-call user ID at `now` (if any).
    pub current_user_id: Option<String>,
    /// Next on-call user ID after the current shift (or next upcoming shift if off-hours/gap).
    pub next_user_id: Option<String>,
    /// Start timestamp of the current shift (if any).
    pub roster_start_at: Option<DateTime<Utc>>,
    /// End / handoff timestamp of the current shift (if any).
    pub roster_handoff_at: Option<DateTime<Utc>>,
    /// Start timestamp of the next upcoming shift (if any).
    pub roster_next_start_at: Option<DateTime<Utc>>,
    /// End / handoff timestamp of the next upcoming shift (if any).
    pub roster_next_handoff_at: Option<DateTime<Utc>>,
    /// The rotation turn of the shift on call now ([`TimelineShift::turn_key`]), if anyone is.
    /// The roster stores the turn it is in through the hours between a turn's windows
    /// ([`roster_turn_key`]), which a refresh works out from this and the turn it stored.
    pub roster_turn_key: Option<String>,
    /// When `covers_only_active_hours` is true and nobody is on call now, when active hours next resume.
    pub roster_off_hours_until: Option<DateTime<Utc>>,
    /// The rotation turn of the next shift, if there is one.
    pub next_turn_key: Option<String>,
    /// When the turn of the shift on call now ends, when more windows of it follow that
    /// shift ([`RosterShift::turn_ends_at`]).
    pub current_turn_ends_at: Option<DateTime<Utc>>,
    /// When the turn of the next shift ends, when more windows of it follow that shift.
    pub next_turn_ends_at: Option<DateTime<Utc>>,
}

/// One shift of a schedule's roster, as Node's `ScheduleRoster.RosterShift` states it: who,
/// since and until when, the rotation turn it is part of, and when that turn's last window
/// ends when more windows of it follow this one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterShift {
    /// Who is on call in the shift.
    pub user_id: String,
    /// When the shift starts.
    pub start: DateTime<Utc>,
    /// When the shift ends: its hand-off.
    pub end: DateTime<Utc>,
    /// The rotation turn the shift is part of ([`TimelineShift::turn_key`]).
    pub turn_key: String,
    /// When the turn's last window ends, when more windows of it follow this shift with
    /// nobody else on call between them; `None` when this shift is the turn's last, or the
    /// windows run past what was resolved.
    pub turn_ends_at: Option<DateTime<Utc>>,
}

/// Who is on call now and next in a schedule (Node's `ScheduleRosterState`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RosterState {
    /// The shift on call at `now`, if anyone is.
    pub current: Option<RosterShift>,
    /// The next shift after it, or after `now` when nobody is on call.
    pub next: Option<RosterShift>,
}

/// The roster at `now`, from the shifts of a window that holds it (Node's
/// `ScheduleRoster.getRoster`): the shift on call at `now`, and the first after it that
/// starts at or after its end - or, with nobody on call, the first that starts after `now`.
/// A shift that reaches `window_end` may go on past it: the turn it is part of is not said
/// to end.
pub fn roster_state(
    shifts: &[TimelineShift],
    now: DateTime<Utc>,
    window_end: Option<DateTime<Utc>>,
) -> RosterState {
    let current_index = shifts
        .iter()
        .position(|shift| shift.start <= now && shift.end > now);
    let from = current_index
        .and_then(|index| shifts.get(index))
        .map_or(now, |shift| shift.end);
    let next_index = shifts
        .iter()
        .enumerate()
        .position(|(index, shift)| match current_index {
            Some(current) => index > current && shift.start >= from,
            None => shift.start > from,
        });
    RosterState {
        current: current_index.map(|index| to_roster_shift(shifts, index, window_end)),
        next: next_index.map(|index| to_roster_shift(shifts, index, window_end)),
    }
}

/// `shifts[index]` as the roster states it, with when its turn ends (Node's
/// `ScheduleRoster.toRosterShift`).
fn to_roster_shift(
    shifts: &[TimelineShift],
    index: usize,
    window_end: Option<DateTime<Utc>>,
) -> RosterShift {
    let shift = &shifts[index];
    // The shifts after it of the same turn, with nobody else's between.
    let mut last = index;
    while shifts
        .get(last + 1)
        .is_some_and(|following| following.turn_key == shift.turn_key)
    {
        last += 1;
    }
    let turn_end = shifts[last].end;
    let runs_past_window = window_end.is_some_and(|end| turn_end >= end);
    RosterShift {
        user_id: shift.user_id.clone(),
        start: shift.start,
        end: shift.end,
        turn_key: shift.turn_key.clone(),
        turn_ends_at: (last > index && !runs_past_window).then_some(turn_end),
    }
}

/// The turn the roster is in, as it stores it (Node's `ScheduleRoster.getRosterTurnKey`):
/// somebody on call - the turn of their shift; nobody on call between two windows of the
/// turn it was in - the next shift is of that turn - still that turn; nobody on call
/// otherwise - none. A turn never stored is none: everyone is told as at any start of a turn.
pub fn roster_turn_key(
    previous_turn_key: Option<&str>,
    current_turn_key: Option<&str>,
    next_turn_key: Option<&str>,
) -> Option<String> {
    if let Some(current) = current_turn_key {
        return (!current.is_empty()).then(|| current.to_string());
    }
    match (previous_turn_key, next_turn_key) {
        (Some(previous), Some(next)) if !previous.is_empty() && next == previous => {
            Some(previous.to_string())
        }
        _ => None,
    }
}

/// Whether the person on call now is resuming the turn they were on call for before a
/// window of its active hours closed (Node's `ScheduleRoster.isTurnResuming`): nobody was on
/// call since, and the turn kept between its windows is theirs. Then they are not told
/// "You are now on-call" again.
pub fn is_turn_resuming(
    previous_user_id: Option<&str>,
    previous_turn_key: Option<&str>,
    current_turn_key: Option<&str>,
) -> bool {
    previous_user_id.is_none_or(str::is_empty)
        && previous_turn_key
            .is_some_and(|previous| !previous.is_empty() && current_turn_key == Some(previous))
}

/// Whether the person who was on call is only between two windows of their turn (Node's
/// `ScheduleRoster.isTurnPausing`): nobody is on call now, and the next shift is of the turn
/// theirs was. Then they are not told "You are no longer on-call".
pub fn is_turn_pausing(
    previous_user_id: Option<&str>,
    previous_turn_key: Option<&str>,
    current_turn_key: Option<&str>,
    next_turn_key: Option<&str>,
) -> bool {
    previous_user_id.is_some_and(|user| !user.is_empty())
        && current_turn_key.is_none()
        && previous_turn_key
            .is_some_and(|previous| !previous.is_empty() && next_turn_key == Some(previous))
}

/// Complete 4-step on-call schedule resolution pipeline (`ScheduleResolution`).
#[derive(Debug, Clone, Copy)]
pub struct ScheduleResolution;

impl ScheduleResolution {
    /// Resolves the single user currently on call in `layers` at `now` (honoring `overrides`).
    pub fn resolve_current_user(
        layers: &[LayerInput],
        overrides: &[UserOverrideRecord],
        policy_id: Option<&str>,
        now: DateTime<Utc>,
        caps: SimulationCaps,
    ) -> Option<String> {
        let resolved = Self::resolve(
            layers,
            overrides,
            policy_id,
            now,
            now + Duration::minutes(1),
            caps,
        );
        resolved
            .events
            .into_iter()
            .find(|ev| ev.starts_at <= now && now < ev.ends_at)
            .map(|ev| ev.user_id)
    }

    /// Computes the full roster snapshot (current user, next user, start/handoff timestamps,
    /// turn key, and off-hours resume time) over a lookahead window from `now` (`#14417`).
    pub fn roster_snapshot(
        layers: &[LayerInput],
        overrides: &[UserOverrideRecord],
        policy_id: Option<&str>,
        covers_only_active_hours: bool,
        now: DateTime<Utc>,
    ) -> ScheduleRosterSnapshot {
        // Look back 30 days (to find full shift start of current turn) and ahead 90 days
        // (to find handoff and next shift for monthly/quarterly rotations).
        let window_start = now - Duration::days(30);
        let window_end = now + Duration::days(90);
        let resolved = Self::resolve(
            layers,
            overrides,
            policy_id,
            window_start,
            window_end,
            SimulationCaps::calendar_feed(),
        );
        let shifts = group_events_into_timeline_shifts(&resolved.events);
        // Who is on call now and next, read from the shifts the timeline shows (Node's
        // `ScheduleRoster.getRoster`), each with the rotation turn it is part of.
        let roster = roster_state(&shifts, now, Some(window_end));
        let current_shift = roster.current.as_ref();
        let next_shift = roster.next.as_ref();
        let roster_off_hours_until = if current_shift.is_none() && covers_only_active_hours {
            next_shift
                .map(|s| s.start)
                .or_else(|| {
                    Self::next_active_start_after(
                        layers,
                        overrides,
                        policy_id,
                        now,
                        Duration::days(90),
                    )
                })
                .filter(|t| *t > now)
        } else {
            None
        };
        ScheduleRosterSnapshot {
            current_user_id: current_shift.map(|s| s.user_id.clone()),
            next_user_id: next_shift.map(|s| s.user_id.clone()),
            roster_start_at: current_shift.map(|s| s.start),
            roster_handoff_at: current_shift.map(|s| s.end),
            roster_next_start_at: next_shift.map(|s| s.start),
            roster_next_handoff_at: next_shift.map(|s| s.end),
            roster_turn_key: current_shift.map(|s| s.turn_key.clone()),
            roster_off_hours_until,
            next_turn_key: next_shift.map(|s| s.turn_key.clone()),
            current_turn_ends_at: current_shift.and_then(|s| s.turn_ends_at),
            next_turn_ends_at: next_shift.and_then(|s| s.turn_ends_at),
        }
    }
    /// Resolves `layers` + `overrides` over `[window_start, window_end)`.
    pub fn resolve(
        layers: &[LayerInput],
        overrides: &[UserOverrideRecord],
        policy_id: Option<&str>,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        caps: SimulationCaps,
    ) -> ScheduleResolutionResult {
        let mut any_truncated = false;
        let mut per_layer_events = Vec::with_capacity(layers.len());

        // Step 1 & Step 2: Expand each layer + apply per-layer skip overrides before merge.
        for layer in layers {
            let (expanded, truncated, _checkpoints) =
                LayerUtil::get_layer_events_with_meta(layer, window_start, window_end, caps);
            if truncated {
                any_truncated = true;
            }
            let after_skips = UserOverrideUtil::apply_skips_to_layer_events(
                expanded,
                &layer.users,
                overrides,
                policy_id,
            );
            per_layer_events.push(after_skips);
        }

        // Step 3: Priority merge (lower priority number wins, 1s seam).
        let merged = LayerUtil::merge_layer_events(per_layer_events);

        // Step 4: Named cover overrides after merge.
        let final_events =
            UserOverrideUtil::apply_overrides_to_events(merged, overrides, policy_id);

        ScheduleResolutionResult {
            events: final_events,
            truncated: any_truncated,
        }
    }

    /// Resolves the currently on-call user ID at exact timestamp `at` (if any).
    pub fn current_on_call_user(
        layers: &[LayerInput],
        overrides: &[UserOverrideRecord],
        policy_id: Option<&str>,
        at: DateTime<Utc>,
    ) -> Option<String> {
        Self::current_on_call(layers, overrides, policy_id, at).map(|ev| ev.user_id)
    }

    /// The slice on call at exact timestamp `at` (if any): who is on call, and - where an
    /// override put them there - whom they stand in for (`getCurrentOnCallInSchedule`).
    pub fn current_on_call(
        layers: &[LayerInput],
        overrides: &[UserOverrideRecord],
        policy_id: Option<&str>,
        at: DateTime<Utc>,
    ) -> Option<ScheduleEvent> {
        let res = Self::resolve(
            layers,
            overrides,
            policy_id,
            at,
            at + Duration::seconds(1),
            SimulationCaps::default(),
        );
        res.events
            .into_iter()
            .find(|ev| ev.starts_at <= at && at < ev.ends_at)
    }

    /// Resolves the "next in rotation" backup user at timestamp `at` for a schedule, as
    /// Node's `ScheduleResolution.resolveNextInRotation` finds them: whoever is on call at
    /// `at`, from the layer that has them, then the first after that layer's turn in its
    /// turn order, wrapping round, who is away at no moment of `[at, at + 1s)` - with a
    /// cover or skipped - and is neither on call already nor the one whose turn it is
    /// (`UserOverrideUtil.getNextInRotation`). `None` when nobody is on call, or nobody else
    /// in the layer can be paged.
    pub fn next_in_rotation_user(
        layers: &[LayerInput],
        overrides: &[UserOverrideRecord],
        policy_id: Option<&str>,
        at: DateTime<Utc>,
    ) -> Option<String> {
        let moment = (at, at + Duration::seconds(1));
        let res = Self::resolve(
            layers,
            overrides,
            policy_id,
            moment.0,
            moment.1,
            SimulationCaps::default(),
        );
        let covers_at = |ev: &ScheduleEvent| ev.starts_at <= at && at < ev.ends_at;
        let on_call = res.events.into_iter().find(covers_at)?;
        let layer = layers.iter().find(|l| l.layer_id == on_call.layer_id)?;
        // The turn in the rotation at the moment, before anybody was skipped or covered.
        let (turns, _, _) = LayerUtil::get_layer_events_with_meta(
            layer,
            moment.0,
            moment.1,
            SimulationCaps::default(),
        );
        let turn = turns.into_iter().find(covers_at)?;
        let applicable = UserOverrideUtil::applicable_overrides(overrides, policy_id);
        UserOverrideUtil::next_available(
            &layer.users,
            turn.rotation_turn_index,
            moment,
            &applicable,
            &[&on_call.user_id, &turn.user_id],
        )
    }

    /// Computes the next active start timestamp after `at` (used for off-hours hold).
    pub fn next_active_start_after(
        layers: &[LayerInput],
        overrides: &[UserOverrideRecord],
        policy_id: Option<&str>,
        at: DateTime<Utc>,
        lookahead: Duration,
    ) -> Option<DateTime<Utc>> {
        let res = Self::resolve(
            layers,
            overrides,
            policy_id,
            at,
            at + lookahead,
            SimulationCaps::calendar_feed(),
        );
        res.events
            .into_iter()
            .filter(|ev| ev.ends_at > at)
            .map(|ev| ev.starts_at.max(at))
            .min()
    }

    /// Aggregates total on-call minutes per user across `stints` clipped to `[starts_at, ends_at]`.
    ///
    /// Whole minutes as Node's `getMinutesOnCallInRange` (OnCallTimeInRange.ts) counts
    /// them: each stint cut to the range - one still going on counted up to `now`, one that
    /// ended counted to its end - a person's stretches merged where they overlap or touch,
    /// each rounded down to the minute, then added up. Times are read to the millisecond, as
    /// the JavaScript dates Node reads them into hold them.
    ///
    /// The stints counted are the logs Node's `OnCallTimeByUserQuery` reads: started before
    /// the range ends, and ended after it starts or still going on. Everyone with one is in
    /// the answer, with no whole minute or none yet too; a stint with no person counts for
    /// nothing (`OnCallTimeByUserTally.add`).
    ///
    /// A person is keyed by their id lower-cased, where Node keys by the id as read: Postgres
    /// writes uuids lower-cased, so the two agree on every id Node can read, and a Rust store
    /// that keeps the case a caller sent still counts one person's stints together.
    pub fn minutes_by_user(
        stints: &[TimeLogStint],
        starts_at: DateTime<Utc>,
        ends_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> HashMap<String, i64> {
        let mut totals: HashMap<String, i64> = HashMap::new();
        let mut by_user: HashMap<String, Vec<UtcInterval>> = HashMap::new();
        for (uid, s, e) in stints {
            if uid.is_empty() || *s >= ends_at || e.is_some_and(|e| e <= starts_at) {
                continue;
            }
            let stretches = by_user.entry(uid.to_lowercase()).or_default();
            let eff_e = e.unwrap_or(now).min(ends_at).trunc_subsecs(3);
            let eff_s = (*s).max(starts_at).trunc_subsecs(3);
            if eff_e > eff_s {
                stretches.push((eff_s, eff_e));
            }
        }
        for (uid, ivals) in by_user {
            let minutes: i64 = merge_intervals(ivals)
                .into_iter()
                .map(|(s, e)| (e - s).num_milliseconds() / 60_000)
                .sum();
            totals.insert(uid, minutes);
        }
        totals
    }

    /// Collects distinct active user IDs across `[window_start, window_end)`.
    pub fn distinct_users_in_window(
        layers: &[LayerInput],
        overrides: &[UserOverrideRecord],
        policy_id: Option<&str>,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> HashSet<String> {
        Self::resolve(
            layers,
            overrides,
            policy_id,
            window_start,
            window_end,
            SimulationCaps::default(),
        )
        .events
        .into_iter()
        .map(|ev| ev.user_id)
        .collect()
    }
}

/// One grouped and seam-normalized shift emitted for the schedule timeline
/// (`ScheduleShiftUtil.getTimelineShifts` + `ShiftSeamUtil.normalizeSeams`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineShift {
    /// Active on-call user UUID.
    pub user_id: String,
    /// Seam-normalized shift start (UTC).
    pub start: DateTime<Utc>,
    /// Seam-normalized exclusive shift end (UTC).
    pub end: DateTime<Utc>,
    /// Originating layer UUID (`None` if empty).
    pub layer_id: Option<String>,
    /// Override provenance inherited from the shift's segments, if any.
    pub override_meta: Option<OverrideMeta>,
    /// The rotation turn the shift is part of: its group key (the person, the override that
    /// put them there, the layer and the rotation period), as Node's
    /// `ScheduleShiftUtil.getTimelineShifts` keeps it as `turnKey`. Two shifts of one turn
    /// are one person's windows of active hours in it.
    pub turn_key: String,
}

/// Snaps a start timestamp on second `:01` down to the start of its minute
/// (`ShiftSeamUtil.snapStart`).
fn snap_shift_start(at: DateTime<Utc>) -> DateTime<Utc> {
    if at.second() == 1 {
        let floored_ms = at.timestamp_millis().div_euclid(60_000) * 60_000;
        DateTime::from_timestamp_millis(floored_ms).unwrap_or(at)
    } else {
        at
    }
}

/// Snaps an end timestamp on second `:59` up to the start of the next minute
/// (`ShiftSeamUtil.snapEnd`).
fn snap_shift_end(at: DateTime<Utc>) -> DateTime<Utc> {
    if at.second() == 59 {
        let ceiled_ms = (at.timestamp_millis().div_euclid(60_000) + 1) * 60_000;
        DateTime::from_timestamp_millis(ceiled_ms).unwrap_or(at)
    } else {
        at
    }
}

/// Group key matching `ScheduleShiftUtil.groupKeyByUserOverrideAndLayer`: keeps a shift inside
/// one user, one override window (ignoring rotation period so an override spanning a handoff
/// stays one shift), one layer, and (for non-override turns) one rotation period.
fn timeline_shift_group_key(event: &ScheduleEvent) -> String {
    let user = event.user_id.to_lowercase();
    let layer = event.layer_id.to_lowercase();
    let (override_part, period_part) = match event.override_meta.as_ref() {
        Some(meta) => {
            let ov_start = meta.override_starts_at.unwrap_or(event.starts_at);
            let ov_end = meta.override_ends_at.unwrap_or(event.ends_at);
            (
                format!(
                    "{}@{}-{}",
                    meta.original_user_id.to_lowercase(),
                    ov_start.timestamp_millis(),
                    ov_end.timestamp_millis()
                ),
                String::new(),
            )
        }
        None => (
            String::new(),
            event.rotation_period_starts_at_ms.to_string(),
        ),
    };
    format!("{user}|{override_part}|{layer}|{period_part}")
}

/// Normalizes 1-second engine seams on a list of [`TimelineShift`]s (`ShiftSeamUtil.normalizeSeams`):
/// 1. Starts on second `:01` snap down to `:00`; ends on second `:59` snap up to the next minute.
/// 2. Shifts are sorted by `(start, end)`.
/// 3. Adjacent shifts within `0..=1000ms` are made to touch (`shift.end = next.start`).
pub fn normalize_shift_seams(shifts: Vec<TimelineShift>) -> Vec<TimelineShift> {
    let mut normalized: Vec<TimelineShift> = shifts
        .into_iter()
        .map(|mut shift| {
            let snapped_start = snap_shift_start(shift.start);
            let snapped_end = snap_shift_end(shift.end);
            if shift.end > shift.start && snapped_end > snapped_start {
                shift.start = snapped_start;
                shift.end = snapped_end;
            }
            shift
        })
        .collect();

    normalized.sort_by(|a, b| a.start.cmp(&b.start).then(a.end.cmp(&b.end)));

    for idx in 0..normalized.len().saturating_sub(1) {
        let next_start = normalized[idx + 1].start;
        let delta_ms = (next_start - normalized[idx].end).num_milliseconds();
        if (0..=SHIFT_SEAM_TOLERANCE_MS).contains(&delta_ms) {
            normalized[idx].end = next_start;
        }
    }

    normalized.retain(|shift| shift.end > shift.start);
    normalized
}

/// Collapses resolved [`ScheduleEvent`] segments into contiguous, seam-normalized
/// [`TimelineShift`]s (`ScheduleShiftUtil.getTimelineShifts`).
pub fn group_events_into_timeline_shifts(events: &[ScheduleEvent]) -> Vec<TimelineShift> {
    let mut sorted: Vec<&ScheduleEvent> = events
        .iter()
        .filter(|ev| !ev.user_id.is_empty() && ev.ends_at > ev.starts_at)
        .collect();
    sorted.sort_by_key(|a| a.starts_at);

    let mut grouped: Vec<TimelineShift> = Vec::new();
    let mut last_key: Option<String> = None;

    for ev in sorted {
        let key = timeline_shift_group_key(ev);
        let merged_with_last =
            if let (Some(last), Some(prev_key)) = (grouped.last_mut(), last_key.as_deref()) {
                let gap_ms = (ev.starts_at - last.end).num_milliseconds().abs();
                if prev_key == key
                    && gap_ms <= TIMELINE_CONTIGUITY_TOLERANCE_MS
                    && last.end <= ev.ends_at
                {
                    if ev.ends_at > last.end {
                        last.end = ev.ends_at;
                    }
                    true
                } else {
                    false
                }
            } else {
                false
            };

        if merged_with_last {
            continue;
        }

        grouped.push(TimelineShift {
            user_id: ev.user_id.clone(),
            start: ev.starts_at,
            end: ev.ends_at,
            layer_id: (!ev.layer_id.is_empty()).then(|| ev.layer_id.clone()),
            override_meta: ev.override_meta.clone(),
            turn_key: key.clone(),
        });
        last_key = Some(key);
    }

    normalize_shift_seams(grouped)
}

/// Active hours of a single layer over `[from, until)` (`LayerUtil.getActiveWindows`):
/// starting no earlier than `layer.config.start_date_time_of_layer`, trimmed to its
/// restriction times, and minus its holidays - regardless of whether anyone is assigned.
pub fn layer_active_windows(
    layer: &LayerInput,
    from: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Vec<UtcInterval> {
    let effective_from = from.max(layer.config.start_date_time_of_layer);
    if effective_from >= until {
        return Vec::new();
    }
    let tz = parse_timezone(layer.config.timezone.as_deref());
    let trimmed = merge_intervals(trim_turn(
        effective_from,
        until,
        &layer.config.restriction_times,
        tz,
    ));
    merge_intervals(subtract_holidays(trimmed, &layer.holidays, tz))
}

/// Joins intervals that overlap, touch, or are separated by at most `across_seconds`
/// (`ScheduleOnCallHours.join`).
pub fn join_intervals_across(
    mut intervals: Vec<UtcInterval>,
    across_seconds: i64,
) -> Vec<UtcInterval> {
    intervals.retain(|(s, e)| e > s);
    intervals.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let slack = Duration::seconds(across_seconds.max(0));
    let mut joined: Vec<UtcInterval> = Vec::with_capacity(intervals.len());
    for (s, e) in intervals {
        if let Some(last) = joined.last_mut() {
            let limit = last
                .1
                .checked_add_signed(slack)
                .unwrap_or(DateTime::<Utc>::MAX_UTC);
            if s <= limit {
                if e > last.1 {
                    last.1 = e;
                }
                continue;
            }
        }
        joined.push((s, e));
    }
    joined
}

/// The schedule's on-call hours over `[from, until)` (`ScheduleOnCallHours.getWindows`):
/// every layer's active windows joined across [`ON_CALL_HOURS_SETTLE_SECONDS`].
pub fn schedule_on_call_hours(
    layers: &[LayerInput],
    from: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Vec<UtcInterval> {
    if until <= from {
        return Vec::new();
    }
    let mut all = Vec::new();
    for layer in layers {
        all.extend(layer_active_windows(layer, from, until));
    }
    join_intervals_across(all, ON_CALL_HOURS_SETTLE_SECONDS)
}
