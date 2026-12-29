//! What a rotation of another tool becomes in an on-call schedule of
//! OneUptime (`ToolImportScheduleRules`): times of day, the weekly windows a
//! rotation is on call in, how rotations that overlap are split into
//! schedules, and the layer each rotation is made as.

use super::timezones::{canonical_timezone, is_listed_timezone};
use super::types::{
    ImportedRestriction, ImportedRotation, ImportedSchedule, ImportedWeeklyWindow,
    TOOL_IMPORT_MAX_LAYERS_PER_SCHEDULE, TOOL_IMPORT_MAX_NAME_LENGTH,
};
use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, Offset, TimeZone, Utc};
use ou_tz::Tz;
use serde_json::{json, Value};
use std::cmp::Reverse;

/// Minutes in a day.
pub const MINUTES_PER_DAY: i64 = 24 * 60;
/// Minutes in a week.
pub const MINUTES_PER_WEEK: i64 = 7 * MINUTES_PER_DAY;
/// Seconds in an hour.
pub const SECONDS_PER_HOUR: i64 = 60 * 60;
/// Seconds in a day.
pub const SECONDS_PER_DAY: i64 = 24 * SECONDS_PER_HOUR;
/// Seconds in a week.
pub const SECONDS_PER_WEEK: i64 = 7 * SECONDS_PER_DAY;

/// The days of the week from Sunday, as `DayOfWeek` spells them.
pub const ALL_DAYS_OF_WEEK: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// `DayOfWeekUtil.getNumberOfDayOfWeek`: Sunday is 0.
pub fn day_number(day: &str) -> Option<i64> {
    ALL_DAYS_OF_WEEK
        .iter()
        .position(|candidate| *candidate == day)
        .and_then(|index| i64::try_from(index).ok())
}

fn day_at(index: i64) -> &'static str {
    let index = usize::try_from(index.rem_euclid(7)).unwrap_or_default();
    ALL_DAYS_OF_WEEK.get(index).copied().unwrap_or("Sunday")
}

/// `parseTimeOfDay`: "HH:mm" (or "HH:mm:ss") as minutes after midnight;
/// "24:00" is the end of the day.
pub fn parse_time_of_day(text: &str) -> Option<i64> {
    let text = text.trim();
    let mut parts = text.split(':');
    let hours = parts.next()?;
    let minutes = parts.next()?;
    let seconds = parts.next();
    if parts.next().is_some()
        || hours.is_empty()
        || hours.len() > 2
        || minutes.len() != 2
        || !hours.bytes().all(|b| b.is_ascii_digit())
        || !minutes.bytes().all(|b| b.is_ascii_digit())
        || seconds.is_some_and(|s| s.len() != 2 || !s.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let hours: i64 = hours.parse().ok()?;
    let minutes: i64 = minutes.parse().ok()?;
    if hours == 24 && minutes == 0 {
        return Some(MINUTES_PER_DAY);
    }
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(hours * 60 + minutes)
}

/// `formatTimeOfDay`: minutes after midnight as "HH:mm".
pub fn format_time_of_day(minutes_of_day: i64) -> String {
    let clamped = minutes_of_day.clamp(0, MINUTES_PER_DAY);
    format!("{:02}:{:02}", clamped / 60, clamped % 60)
}

/// `toTimeOfDay`: an hour and a minute as "HH:mm", or none when they are not a time.
pub fn to_time_of_day(hours: &Value, minutes: &Value) -> Option<String> {
    let hour = whole_number(hours)?;
    let minute = if minutes.is_null() {
        0
    } else {
        whole_number(minutes)?
    };
    if !(0..=24).contains(&hour) || !(0..=59).contains(&minute) || (hour == 24 && minute != 0) {
        return None;
    }
    Some(format_time_of_day(hour * 60 + minute))
}

fn whole_number(value: &Value) -> Option<i64> {
    let number = match value {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => {
            let text = text.trim();
            if text.is_empty() {
                0.0
            } else {
                text.parse::<f64>().ok()?
            }
        }
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::Null => 0.0,
        _ => return None,
    };
    if !number.is_finite() || number.fract() != 0.0 {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    Some(number as i64)
}

/// `toDayOfWeek`: a day's name in any case.
pub fn to_day_of_week(name: &Value) -> Option<&'static str> {
    let lower = name.as_str()?.trim().to_lowercase();
    ALL_DAYS_OF_WEEK
        .iter()
        .find(|day| day.to_lowercase() == lower)
        .copied()
}

/// `getNextDayOfWeek`.
pub fn next_day_of_week(day: &str) -> &'static str {
    day_at(day_number(day).unwrap_or_default() + 1)
}

/// `resolveImportedTimezone`: the listed zone a tool's zone is, or none.
pub fn resolve_imported_timezone(name: &str) -> Option<String> {
    if name.trim().is_empty() {
        return None;
    }
    let canonical = canonical_timezone(name.trim());
    is_listed_timezone(&canonical).then_some(canonical)
}

/// The zone a schedule's times are worked out in.
pub fn tz_of(name: &str) -> Tz {
    name.parse::<Tz>().unwrap_or(Tz::UTC)
}

/// `getRestrictionCoverage`: the minutes of the week a restriction is on call.
pub fn restriction_coverage(restriction: Option<&ImportedRestriction>) -> Vec<bool> {
    let week = usize::try_from(MINUTES_PER_WEEK).unwrap_or_default();
    let mut coverage = vec![false; week];
    let mut cover = |from: i64, to: i64| {
        for minute in from..to {
            let index = usize::try_from(minute.rem_euclid(MINUTES_PER_WEEK)).unwrap_or_default();
            if let Some(slot) = coverage.get_mut(index) {
                *slot = true;
            }
        }
    };
    match restriction {
        None => cover(0, MINUTES_PER_WEEK),
        Some(ImportedRestriction::Daily {
            start_time,
            end_time,
        }) => {
            let (Some(start), Some(end)) =
                (parse_time_of_day(start_time), parse_time_of_day(end_time))
            else {
                cover(0, MINUTES_PER_WEEK);
                return coverage;
            };
            if start == end % MINUTES_PER_DAY {
                cover(0, MINUTES_PER_WEEK);
                return coverage;
            }
            for day in 0..7 {
                let day_start = day * MINUTES_PER_DAY;
                if start < end {
                    cover(day_start + start, day_start + end);
                } else {
                    cover(day_start + start, day_start + MINUTES_PER_DAY);
                    cover(day_start, day_start + end);
                }
            }
        }
        Some(ImportedRestriction::Weekly { windows }) => {
            for window in windows {
                let (Some(start), Some(end)) = (
                    minute_of_week(&window.start_day, &window.start_time),
                    minute_of_week(&window.end_day, &window.end_time),
                ) else {
                    continue;
                };
                if end > start {
                    cover(start, end);
                } else if end < start {
                    cover(start, MINUTES_PER_WEEK);
                    cover(0, end);
                } else {
                    cover(0, MINUTES_PER_WEEK);
                }
            }
        }
    }
    coverage
}

fn minute_of_week(day: &str, time: &str) -> Option<i64> {
    Some(day_number(day)? * MINUTES_PER_DAY + parse_time_of_day(time)?)
}

/// `doCoveragesOverlap`.
pub fn coverages_overlap(first: &[bool], second: &[bool]) -> bool {
    first.iter().zip(second).any(|(a, b)| *a && *b)
}

/// `getRotationPrecedence`.
pub fn rotation_precedence(rotation: &ImportedRotation) -> f64 {
    rotation.precedence.filter(|p| p.is_finite()).unwrap_or(0.0)
}

/// `groupRotationsIntoSchedules`: rotations that may share a schedule's
/// layers (OneUptime's layers stack, and the last one on call wins) grouped
/// into one schedule each; rotations of the same precedence that are on call
/// at the same time are split into schedules of their own.
pub fn group_rotations_into_schedules(
    rotations: &[ImportedRotation],
) -> Vec<Vec<ImportedRotation>> {
    let mut precedences: Vec<f64> = Vec::new();
    for rotation in rotations {
        let precedence = rotation_precedence(rotation);
        if !precedences.contains(&precedence) {
            precedences.push(precedence);
        }
    }
    precedences.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
    if precedences.len() <= 1 {
        return split_concurrent_rotations(rotations.to_vec(), TOOL_IMPORT_MAX_LAYERS_PER_SCHEDULE);
    }
    let tiers: Vec<Vec<Vec<ImportedRotation>>> = precedences
        .iter()
        .map(|precedence| {
            split_concurrent_rotations(
                rotations
                    .iter()
                    .filter(|rotation| rotation_precedence(rotation) == *precedence)
                    .cloned()
                    .collect(),
                usize::MAX,
            )
        })
        .collect();
    let schedule_count = tiers.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let mut schedules = Vec::new();
    for index in 0..schedule_count {
        let mut layers: Vec<ImportedRotation> = Vec::new();
        for tier in &tiers {
            if tier.len() == 1 {
                if let Some(first) = tier.first() {
                    layers.extend(first.iter().cloned());
                }
            } else if let Some(group) = tier.get(index) {
                layers.extend(group.iter().cloned());
            }
        }
        for chunk in layers.chunks(TOOL_IMPORT_MAX_LAYERS_PER_SCHEDULE) {
            schedules.push(chunk.to_vec());
        }
    }
    schedules
}

fn split_concurrent_rotations(
    rotations: Vec<ImportedRotation>,
    max_per_group: usize,
) -> Vec<Vec<ImportedRotation>> {
    let mut groups: Vec<(Vec<ImportedRotation>, Vec<bool>)> = Vec::new();
    for rotation in rotations {
        let coverage = restriction_coverage(rotation.restriction.as_ref());
        let found = groups.iter_mut().find(|(members, covered)| {
            members.len() < max_per_group && !coverages_overlap(covered, &coverage)
        });
        match found {
            Some((members, covered)) => {
                members.push(rotation);
                for (slot, minute) in covered.iter_mut().zip(&coverage) {
                    if *minute {
                        *slot = true;
                    }
                }
            }
            None => groups.push((vec![rotation], coverage)),
        }
    }
    groups.into_iter().map(|(members, _)| members).collect()
}

/// A text cut to `max` characters.
pub fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// `getGroupScheduleName`: the first schedule keeps the tool's name; each
/// other is named for a rotation of its own.
pub fn group_schedule_name(
    schedule_name: &str,
    group_index: usize,
    group: &[ImportedRotation],
    groups: &[Vec<ImportedRotation>],
    max_length: usize,
) -> String {
    if group_index == 0 {
        return truncate_chars(schedule_name, max_length);
    }
    let own = group
        .iter()
        .find(|rotation| {
            !groups
                .iter()
                .all(|candidate| candidate.iter().any(|other| other == *rotation))
        })
        .or_else(|| group.first());
    let rotation_name = own
        .map(|rotation| rotation.name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| (group_index + 1).to_string());
    let suffix = format!(" ({rotation_name})");
    let suffix_length = suffix.chars().count();
    let room = max_length
        .saturating_sub(suffix_length.min(max_length.saturating_sub(1)))
        .max(1);
    truncate_chars(
        &format!("{}{suffix}", truncate_chars(schedule_name, room)),
        max_length,
    )
}

/// `getGroupSourceId`: the id the n-th schedule a schedule became is remembered by.
pub fn group_source_id(schedule_source_id: &str, group_index: usize) -> String {
    if group_index == 0 {
        schedule_source_id.to_string()
    } else {
        format!("{schedule_source_id}#{}", group_index + 1)
    }
}

/// `isGroupSourceIdOf`.
pub fn is_group_source_id_of(source_id: &str, schedule_source_id: &str) -> bool {
    source_id == schedule_source_id || source_id.starts_with(&format!("{schedule_source_id}#"))
}

/// `getGroupSourceIdKey`.
pub fn group_source_id_key(source_id: &str) -> &str {
    source_id.split('#').next().unwrap_or(source_id)
}

/// Which of the schedules a schedule became [`group_source_id`] named, from 0.
pub fn group_index(source_id: &str) -> usize {
    source_id
        .split_once('#')
        .and_then(|(_, number)| number.parse::<usize>().ok())
        .map_or(0, |number| number.saturating_sub(1))
}

/// One of the OneUptime schedules a schedule of the tool is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchedulePart {
    /// What the caller knows it by: its name in the preview, its id in the import.
    pub known_by: String,
    /// The keys of the tool's rotations on it.
    pub rotation_keys: Vec<String>,
    /// How many layers it has in all.
    pub layer_count: usize,
}

/// The OneUptime schedules a schedule becomes, by the names they are made with.
pub fn planned_parts(schedule: &ImportedSchedule) -> Vec<SchedulePart> {
    let groups = group_rotations_into_schedules(&schedule.rotations);
    groups
        .iter()
        .enumerate()
        .map(|(index, group)| SchedulePart {
            known_by: group_schedule_name(
                &schedule.name,
                index,
                group,
                &groups,
                TOOL_IMPORT_MAX_NAME_LENGTH,
            ),
            rotation_keys: group.iter().map(|rotation| rotation.key.clone()).collect(),
            layer_count: group.len(),
        })
        .collect()
}

/// A schedule the project has, as one that a schedule of the tool is: a layer
/// named as one of the tool's rotations, and as no other, is that rotation.
pub fn existing_part(
    schedule: &ImportedSchedule,
    known_by: String,
    layer_names: &[String],
) -> SchedulePart {
    let has_name_of = |rotation: &ImportedRotation, name: &str| rotation.name.trim() == name.trim();
    let is_on_it = |rotation: &&ImportedRotation| {
        layer_names.iter().any(|name| has_name_of(rotation, name))
            && schedule
                .rotations
                .iter()
                .all(|other| other.key == rotation.key || !has_name_of(other, &rotation.name))
    };
    SchedulePart {
        known_by,
        rotation_keys: schedule
            .rotations
            .iter()
            .filter(is_on_it)
            .map(|rotation| rotation.key.clone())
            .collect(),
        layer_count: layer_names.len(),
    }
}

/// The schedules that are paged for the rotations `keys` alone, each with
/// whether other rotations are on it too: those the rotations are on. When
/// one of them is on none that is known, it is all of `parts`: a page that
/// goes to too many is better than one that goes to nobody.
pub fn parts_with_rotations<'p>(
    parts: &'p [SchedulePart],
    keys: &[String],
) -> Vec<(&'p SchedulePart, bool)> {
    let is_known = |key: &String| parts.iter().any(|part| part.rotation_keys.contains(key));
    if keys.is_empty() || !keys.iter().all(is_known) {
        return parts.iter().map(|part| (part, true)).collect();
    }
    parts
        .iter()
        .filter_map(|part| {
            let meant = part
                .rotation_keys
                .iter()
                .filter(|key| keys.contains(key))
                .count();
            (meant > 0).then_some((part, part.layer_count > meant))
        })
        .collect()
}

/// Which of the schedules that earlier imports made of a schedule each of its
/// groups of rotations is now: the one that has the most of them, else the one
/// of its number. `made`: the number each has in its record, and what is on it.
pub fn made_for_groups(
    groups: &[Vec<ImportedRotation>],
    made: &[(usize, SchedulePart)],
) -> Vec<Option<usize>> {
    let mut pairs = Vec::new();
    for (group_index, group) in groups.iter().enumerate() {
        for (made_index, (number, part)) in made.iter().enumerate() {
            let is_on_it =
                |rotation: &&ImportedRotation| part.rotation_keys.contains(&rotation.key);
            let shared = group.iter().filter(is_on_it).count();
            let has_its_number = *number == group_index;
            if shared > 0 || has_its_number {
                pairs.push((Reverse(shared), !has_its_number, group_index, made_index));
            }
        }
    }
    pairs.sort_unstable();
    let mut of_groups: Vec<Option<usize>> = vec![None; groups.len()];
    for (_, _, group_index, made_index) in pairs {
        if of_groups.contains(&Some(made_index)) {
            continue;
        }
        if let Some(of_group) = of_groups.get_mut(group_index) {
            of_group.get_or_insert(made_index);
        }
    }
    of_groups
}

/// A local time in `tz`, moved past a gap the clocks jump over, as moment does (`Tz::moment_of`).
pub fn local_to_utc(tz: Tz, local: NaiveDateTime) -> DateTime<Utc> {
    tz.moment_of(local)
}

fn local_midnight(tz: Tz, date: NaiveDate) -> DateTime<Utc> {
    local_to_utc(tz, date.and_hms_opt(0, 0, 0).unwrap_or_default())
}

/// `atWallClock`: midnight of the reference's day in `tz` (or of a day of its
/// week), and `minutes_of_day` after it.
pub fn at_wall_clock(
    reference: DateTime<Utc>,
    tz: Tz,
    day: Option<&str>,
    minutes_of_day: i64,
) -> DateTime<Utc> {
    let mut date = reference.with_timezone(&tz).date_naive();
    if let Some(day) = day.and_then(day_number) {
        let today = i64::from(date.weekday().num_days_from_sunday());
        date += Duration::days(day - today);
    }
    local_midnight(tz, date) + Duration::minutes(minutes_of_day)
}

/// A time as Node writes it in JSON: `{"_type": "DateTime", "value": ISO}`.
pub fn date_time_json(at: DateTime<Utc>) -> Value {
    json!({"_type": "DateTime", "value": iso(at)})
}

/// An ISO time with milliseconds, as `Date.toISOString` writes it.
pub fn iso(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// `buildRestrictionTimes`: the layer's restriction, as `RestrictionTimes`
/// stores it.
pub fn build_restriction_times(
    restriction: Option<&ImportedRestriction>,
    timezone: &str,
    reference: DateTime<Utc>,
) -> Value {
    let none = json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": "None",
            "dayRestrictionTimes": null,
            "weeklyRestrictionTimes": [],
        }
    });
    let tz = tz_of(timezone);
    match restriction {
        None => none,
        Some(ImportedRestriction::Daily {
            start_time,
            end_time,
        }) => {
            let (Some(start), Some(end)) =
                (parse_time_of_day(start_time), parse_time_of_day(end_time))
            else {
                return none;
            };
            if start == end % MINUTES_PER_DAY {
                return none;
            }
            json!({
                "_type": "RestrictionTimes",
                "value": {
                    "restrictionType": "Daily",
                    "dayRestrictionTimes": {
                        "startTime": date_time_json(at_wall_clock(reference, tz, None, start)),
                        "endTime": date_time_json(at_wall_clock(reference, tz, None, end % MINUTES_PER_DAY)),
                    },
                    "weeklyRestrictionTimes": [],
                }
            })
        }
        Some(ImportedRestriction::Weekly { windows }) => {
            let built: Vec<Value> = windows
                .iter()
                .filter_map(|window| build_weekly_window(window, tz, reference))
                .collect();
            if built.is_empty() {
                return none;
            }
            json!({
                "_type": "RestrictionTimes",
                "value": {
                    "restrictionType": "Weekly",
                    "dayRestrictionTimes": null,
                    "weeklyRestrictionTimes": built,
                }
            })
        }
    }
}

fn build_weekly_window(
    window: &ImportedWeeklyWindow,
    tz: Tz,
    reference: DateTime<Utc>,
) -> Option<Value> {
    let start = parse_time_of_day(&window.start_time)?;
    let end = parse_time_of_day(&window.end_time)?;
    day_number(&window.start_day)?;
    day_number(&window.end_day)?;
    let end_day = if end == MINUTES_PER_DAY {
        next_day_of_week(&window.end_day).to_string()
    } else {
        window.end_day.clone()
    };
    Some(json!({
        "startDay": window.start_day,
        "endDay": end_day,
        "startTime": date_time_json(at_wall_clock(reference, tz, Some(&window.start_day), start)),
        "endTime": date_time_json(at_wall_clock(reference, tz, Some(&end_day), end % MINUTES_PER_DAY)),
    }))
}

/// `buildImportedRotationRecurring`: the layer's rotation, as `Recurring` writes it.
pub fn rotation_json(interval_type: &str, interval_count: i64) -> Value {
    json!({
        "_type": "Recurring",
        "value": {
            "intervalType": interval_type,
            "intervalCount": {"_type": "PositiveNumber", "value": interval_count.max(1)},
        }
    })
}

/// `OneUptimeDate.addRemoveCalendarUnits` for a rotation's unit: hours as
/// time, days, weeks, months and years on the calendar of `tz`.
pub fn add_calendar_units(
    at: DateTime<Utc>,
    interval_type: &str,
    count: i64,
    tz: Tz,
) -> DateTime<Utc> {
    let local = at.with_timezone(&tz).naive_local();
    let moved = match interval_type {
        "Hour" => return at + Duration::hours(count),
        "Day" => Some(local + Duration::days(count)),
        "Week" => Some(local + Duration::weeks(count)),
        "Month" => add_months(local, count),
        "Year" => add_months(local, count.saturating_mul(12)),
        _ => None,
    };
    moved.map_or(at, |local| local_to_utc(tz, local))
}

fn add_months(local: NaiveDateTime, months: i64) -> Option<NaiveDateTime> {
    if months <= 0 {
        return Some(local);
    }
    let months = u32::try_from(months).ok()?;
    Some(
        local
            .date()
            .checked_add_months(chrono::Months::new(months))?
            .and_time(local.time()),
    )
}

/// The columns of a layer made from a rotation (`buildLayerFromImportedRotation`):
/// its name and place, when turns start and hand off, how long a turn is,
/// and when it is on call.
pub fn layer_columns(
    rotation: &ImportedRotation,
    name: &str,
    order: i64,
    timezone: &str,
    reference: DateTime<Utc>,
) -> serde_json::Map<String, Value> {
    let tz = tz_of(timezone);
    let starts_at = DateTime::parse_from_rfc3339(&rotation.starts_at)
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or(reference);
    let count = rotation.interval_count.max(1);
    let hand_off = rotation
        .first_hand_off_at
        .as_deref()
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.with_timezone(&Utc))
        .filter(|at| *at > starts_at)
        .unwrap_or_else(|| add_calendar_units(starts_at, &rotation.interval_type, count, tz));
    let mut columns = serde_json::Map::new();
    columns.insert("name".into(), json!(name));
    columns.insert("order".into(), json!(order));
    columns.insert("startsAt".into(), json!(iso(starts_at)));
    columns.insert("handOffTime".into(), json!(iso(hand_off)));
    columns.insert(
        "rotation".into(),
        rotation_json(&rotation.interval_type, count),
    );
    columns.insert(
        "restrictionTimes".into(),
        build_restriction_times(rotation.restriction.as_ref(), timezone, reference),
    );
    columns
}

/// `getConcurrentLayerOrder`: who of `people` the n-th of `layer_count` layers
/// (that take turns at once) holds, in their turns.
pub fn concurrent_layer_order(
    people: &[String],
    layer_count: usize,
    layer_index: usize,
) -> Vec<String> {
    let count = layer_count.max(1);
    if people.is_empty() || layer_index >= people.len() {
        return Vec::new();
    }
    let turns = people.len() / gcd(people.len(), count);
    (0..turns)
        .filter_map(|turn| {
            people
                .get((turn * count + layer_index) % people.len())
                .cloned()
        })
        .collect()
}

fn gcd(first: usize, second: usize) -> usize {
    let (mut a, mut b) = (first, second);
    while b != 0 {
        let remainder = a % b;
        a = b;
        b = remainder;
    }
    if a == 0 {
        1
    } else {
        a
    }
}

/// `toEventInterval`: a tool's word for a turn's unit.
pub fn to_event_interval(value: &Value) -> Option<&'static str> {
    match value
        .as_str()
        .map(|text| text.trim().to_lowercase())
        .as_deref()
    {
        Some("hourly" | "hour") => Some("Hour"),
        Some("daily" | "day") => Some("Day"),
        Some("weekly" | "week") => Some("Week"),
        Some("monthly" | "month") => Some("Month"),
        _ => None,
    }
}

/// A turn's length as a rotation of OneUptime says it (`toTurnInterval`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnInterval {
    /// "Hour", "Day" or "Week".
    pub interval_type: &'static str,
    /// How many.
    pub interval_count: i64,
    /// False when the turn's length was rounded to whole hours.
    pub is_exact: bool,
}

/// `toTurnInterval`: a turn of `seconds` as weeks, days, or (rounded) hours.
pub fn to_turn_interval(seconds: f64) -> TurnInterval {
    let length = if seconds.is_finite() {
        seconds.max(0.0)
    } else {
        0.0
    };
    #[allow(clippy::cast_possible_truncation)]
    let whole = length as i64;
    let is_whole = length.fract() == 0.0;
    if is_whole && whole >= SECONDS_PER_WEEK && whole % SECONDS_PER_WEEK == 0 {
        return TurnInterval {
            interval_type: "Week",
            interval_count: whole / SECONDS_PER_WEEK,
            is_exact: true,
        };
    }
    if is_whole && whole >= SECONDS_PER_DAY && whole % SECONDS_PER_DAY == 0 {
        return TurnInterval {
            interval_type: "Day",
            interval_count: whole / SECONDS_PER_DAY,
            is_exact: true,
        };
    }
    #[allow(clippy::cast_precision_loss)]
    let hours_f = (length / SECONDS_PER_HOUR as f64).round();
    #[allow(clippy::cast_possible_truncation)]
    let hours = (hours_f as i64).max(1);
    TurnInterval {
        interval_type: "Hour",
        interval_count: hours,
        is_exact: length > 0.0 && is_whole && whole % SECONDS_PER_HOUR == 0,
    }
}

/// A window a rotation is on call in: a day, when in it, and for how long.
#[derive(Debug, Clone, PartialEq)]
pub struct DayWindow {
    /// The day it starts.
    pub day: &'static str,
    /// Minutes after midnight it starts.
    pub start_minute_of_day: f64,
    /// How long it lasts.
    pub duration_minutes: f64,
}

/// `buildRestrictionFromDayWindows`: windows of days as a restriction, none
/// when they cover the whole week, daily when every day has the same one.
pub fn restriction_from_day_windows(windows: &[DayWindow]) -> Option<ImportedRestriction> {
    let usable: Vec<&DayWindow> = windows
        .iter()
        .filter(|window| {
            window.start_minute_of_day.is_finite()
                && window.duration_minutes.is_finite()
                && window.duration_minutes > 0.0
                && window.start_minute_of_day >= 0.0
                && window.start_minute_of_day < MINUTES_PER_DAY as f64
        })
        .collect();
    let first = usable.first()?;
    #[allow(clippy::cast_possible_truncation)]
    let weekly: Vec<ImportedWeeklyWindow> = usable
        .iter()
        .map(|window| {
            let duration = (window.duration_minutes.round() as i64).min(MINUTES_PER_WEEK);
            let start = window.start_minute_of_day.round() as i64;
            let end_minute_of_week =
                day_number(window.day).unwrap_or_default() * MINUTES_PER_DAY + start + duration;
            ImportedWeeklyWindow {
                start_day: window.day.to_string(),
                start_time: format_time_of_day(start),
                end_day: day_at((end_minute_of_week / MINUTES_PER_DAY) % 7).to_string(),
                end_time: format_time_of_day(end_minute_of_week % MINUTES_PER_DAY),
            }
        })
        .collect();
    let restriction = ImportedRestriction::Weekly { windows: weekly };
    if restriction_coverage(Some(&restriction))
        .iter()
        .all(|minute| *minute)
    {
        return None;
    }
    let mut days: Vec<&str> = usable.iter().map(|window| window.day).collect();
    days.sort_unstable();
    days.dedup();
    if usable.len() == 7
        && days.len() == 7
        && first.duration_minutes < MINUTES_PER_DAY as f64
        && usable.iter().all(|window| {
            window.start_minute_of_day == first.start_minute_of_day
                && window.duration_minutes == first.duration_minutes
        })
    {
        #[allow(clippy::cast_possible_truncation)]
        let start = first.start_minute_of_day.round() as i64;
        #[allow(clippy::cast_possible_truncation)]
        let end = (first.start_minute_of_day + first.duration_minutes).round() as i64;
        return Some(ImportedRestriction::Daily {
            start_time: format_time_of_day(start),
            end_time: format_time_of_day(end % MINUTES_PER_DAY),
        });
    }
    Some(restriction)
}

/// `getTimezoneDifference`: how many minutes `timezone` is ahead of
/// `other_timezone` at `at`, and whether it is so all year.
pub fn timezone_difference(timezone: &str, other_timezone: &str, at: DateTime<Utc>) -> (i64, bool) {
    let first = tz_of(timezone);
    let second = tz_of(other_timezone);
    let difference = |when: DateTime<Utc>| {
        let a = i64::from(
            first
                .offset_from_utc_datetime(&when.naive_utc())
                .fix()
                .local_minus_utc(),
        );
        let b = i64::from(
            second
                .offset_from_utc_datetime(&when.naive_utc())
                .fix()
                .local_minus_utc(),
        );
        (a - b) / 60
    };
    let now = difference(at);
    let year = at.year();
    let is_constant = [1_u32, 3, 5, 7, 9, 11].iter().all(|month| {
        Utc.with_ymd_and_hms(year, *month, 15, 0, 0, 0)
            .single()
            .is_none_or(|when| difference(when) == now)
    });
    (now, is_constant)
}

/// `shiftRestriction`: a restriction moved by `minutes`.
pub fn shift_restriction(
    restriction: Option<ImportedRestriction>,
    minutes: i64,
) -> Option<ImportedRestriction> {
    let restriction = restriction?;
    if minutes == 0 {
        return Some(restriction);
    }
    match restriction {
        ImportedRestriction::Daily {
            start_time,
            end_time,
        } => {
            let shift = |time: &str| {
                parse_time_of_day(time).map(|parsed| (parsed + minutes).rem_euclid(MINUTES_PER_DAY))
            };
            match (shift(&start_time), shift(&end_time)) {
                (Some(start), Some(end)) => Some(ImportedRestriction::Daily {
                    start_time: format_time_of_day(start),
                    end_time: format_time_of_day(end),
                }),
                _ => Some(ImportedRestriction::Daily {
                    start_time,
                    end_time,
                }),
            }
        }
        ImportedRestriction::Weekly { windows } => {
            let mut moved = Vec::new();
            for window in &windows {
                let (Some(start), Some(end)) = (
                    minute_of_week(&window.start_day, &window.start_time),
                    minute_of_week(&window.end_day, &window.end_time),
                ) else {
                    continue;
                };
                let moved_start = (start + minutes).rem_euclid(MINUTES_PER_WEEK);
                let moved_end = (end + minutes).rem_euclid(MINUTES_PER_WEEK);
                moved.push(ImportedWeeklyWindow {
                    start_day: day_at(moved_start / MINUTES_PER_DAY).to_string(),
                    start_time: format_time_of_day(moved_start % MINUTES_PER_DAY),
                    end_day: day_at(moved_end / MINUTES_PER_DAY).to_string(),
                    end_time: format_time_of_day(moved_end % MINUTES_PER_DAY),
                });
            }
            (!moved.is_empty()).then_some(ImportedRestriction::Weekly { windows: moved })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rotation(
        key: &str,
        restriction: Option<ImportedRestriction>,
        precedence: Option<f64>,
    ) -> ImportedRotation {
        ImportedRotation {
            key: key.to_string(),
            name: key.to_string(),
            starts_at: "2026-01-05T09:00:00.000Z".to_string(),
            first_hand_off_at: None,
            interval_type: "Week".to_string(),
            interval_count: 1,
            restriction,
            participant_source_ids: vec!["p1".to_string()],
            precedence,
            notes: Vec::new(),
        }
    }

    #[test]
    fn times_of_day_read_as_node_reads_them() {
        assert_eq!(parse_time_of_day("09:30"), Some(570));
        assert_eq!(parse_time_of_day("9:05:00"), Some(545));
        assert_eq!(parse_time_of_day("24:00"), Some(MINUTES_PER_DAY));
        assert_eq!(parse_time_of_day("24:01"), None);
        assert_eq!(parse_time_of_day("x"), None);
        assert_eq!(format_time_of_day(570), "09:30");
        assert_eq!(
            to_time_of_day(&json!(24), &json!(0)),
            Some("24:00".to_string())
        );
        assert_eq!(to_time_of_day(&json!(25), &json!(0)), None);
    }

    #[test]
    fn rotations_on_call_at_once_are_split() {
        let day = Some(ImportedRestriction::Daily {
            start_time: "09:00".into(),
            end_time: "17:00".into(),
        });
        let night = Some(ImportedRestriction::Daily {
            start_time: "17:00".into(),
            end_time: "09:00".into(),
        });
        let groups = group_rotations_into_schedules(&[
            rotation("day", day.clone(), None),
            rotation("night", night, None),
            rotation("all", None, None),
        ]);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].len(), 2);
        assert_eq!(groups[1][0].key, "all");
        let name = group_schedule_name("Primary", 1, &groups[1], &groups, 100);
        assert_eq!(name, "Primary (all)");
    }

    #[test]
    fn a_rotation_is_found_on_the_schedule_it_was_made_on() {
        let day = Some(ImportedRestriction::Daily {
            start_time: "09:00".into(),
            end_time: "17:00".into(),
        });
        let night = Some(ImportedRestriction::Daily {
            start_time: "17:00".into(),
            end_time: "09:00".into(),
        });
        let mut schedule = ImportedSchedule {
            source_id: "s1".into(),
            name: "Platform".into(),
            description: None,
            timezone: "UTC".into(),
            is_enabled: true,
            owner_team_source_ids: Vec::new(),
            rotations: vec![
                rotation("always", None, None),
                rotation("day", day, None),
                rotation("night", night, None),
            ],
            notes: Vec::new(),
        };
        let paged = |parts: &[SchedulePart], keys: &[&str]| -> Vec<(String, bool)> {
            let keys: Vec<String> = keys.iter().map(|key| (*key).to_string()).collect();
            parts_with_rotations(parts, &keys)
                .into_iter()
                .map(|(part, is_shared)| (part.known_by.clone(), is_shared))
                .collect()
        };
        let named = |name: &str, is_shared: bool| (name.to_string(), is_shared);

        let planned = planned_parts(&schedule);
        assert_eq!(paged(&planned, &["always"]), vec![named("Platform", false)]);
        assert_eq!(
            paged(&planned, &["day"]),
            vec![named("Platform (day)", true)]
        );
        assert_eq!(
            paged(&planned, &["day", "night"]),
            vec![named("Platform (day)", false)]
        );
        // One the schedule does not have: everybody rather than nobody.
        assert_eq!(
            paged(&planned, &["gone"]),
            vec![named("Platform", true), named("Platform (day)", true)]
        );

        // Schedules the project has are told apart by the names of their layers.
        let layers = |names: &[&str]| -> Vec<String> {
            names.iter().map(|name| (*name).to_string()).collect()
        };
        let existing = [
            existing_part(&schedule, "first".into(), &layers(&["always"])),
            existing_part(&schedule, "second".into(), &layers(&["day", "night "])),
        ];
        assert_eq!(paged(&existing, &["always"]), vec![named("first", false)]);
        assert_eq!(paged(&existing, &["night"]), vec![named("second", true)]);
        let renamed = [
            existing_part(&schedule, "first".into(), &layers(&["always"])),
            existing_part(&schedule, "second".into(), &layers(&["Office hours"])),
        ];
        assert_eq!(
            paged(&renamed, &["night"]),
            vec![named("first", true), named("second", true)]
        );
        // Two rotations of one name cannot be told apart by it.
        if let Some(rotation) = schedule.rotations.last_mut() {
            rotation.name = "always".into();
        }
        let part = existing_part(&schedule, "first".into(), &layers(&["always"]));
        assert_eq!(part.rotation_keys, Vec::<String>::new());
        assert_eq!(part.layer_count, 1);

        assert_eq!(group_index(&group_source_id("s1", 0)), 0);
        assert_eq!(group_index(&group_source_id("s1", 2)), 2);
    }

    #[test]
    fn a_group_is_the_schedule_that_has_the_most_of_its_rotations() {
        let named = |keys: &[&str]| -> Vec<ImportedRotation> {
            keys.iter().map(|key| rotation(key, None, None)).collect()
        };
        let made = |number: usize, keys: &[&str]| {
            let part = SchedulePart {
                known_by: number.to_string(),
                rotation_keys: keys.iter().map(|key| (*key).to_string()).collect(),
                layer_count: keys.len(),
            };
            (number, part)
        };
        let groups = [named(&["override", "day"]), named(&["override", "night"])];
        // Nothing was made, or the first alone, or the second without its own rotation.
        assert_eq!(made_for_groups(&groups, &[]), vec![None, None]);
        assert_eq!(
            made_for_groups(&groups, &[made(0, &["override", "day"])]),
            vec![Some(0), None]
        );
        assert_eq!(
            made_for_groups(&groups, &[made(0, &["override", "day"]), made(1, &[])]),
            vec![Some(0), Some(1)]
        );
        // The tool has had another rotation since, which comes first now.
        assert_eq!(
            made_for_groups(
                &[named(&["early"]), named(&["day"]), named(&["night"])],
                &[made(0, &["day"]), made(1, &["night"])]
            ),
            vec![None, Some(0), Some(1)]
        );
    }

    #[test]
    fn layers_carry_handoff_rotation_and_restriction() {
        let reference = Utc
            .with_ymd_and_hms(2026, 3, 4, 12, 0, 0)
            .single()
            .unwrap_or_default();
        let columns = layer_columns(
            &rotation(
                "r",
                Some(ImportedRestriction::Daily {
                    start_time: "09:00".into(),
                    end_time: "17:00".into(),
                }),
                None,
            ),
            "Layer",
            1,
            "Europe/Berlin",
            reference,
        );
        assert_eq!(columns["handOffTime"], json!("2026-01-12T09:00:00.000Z"));
        assert_eq!(columns["rotation"]["value"]["intervalType"], json!("Week"));
        let restriction = &columns["restrictionTimes"]["value"];
        assert_eq!(restriction["restrictionType"], json!("Daily"));
        assert_eq!(
            restriction["dayRestrictionTimes"]["startTime"]["value"],
            json!("2026-03-04T08:00:00.000Z")
        );
    }

    #[test]
    fn a_first_turn_that_is_not_a_whole_one_hands_off_when_the_rotation_says() {
        let mut given = rotation("r", None, None);
        let hand_off = |rotation: &ImportedRotation| {
            layer_columns(rotation, "Layer", 1, "UTC", DateTime::<Utc>::default())["handOffTime"]
                .clone()
        };
        given.first_hand_off_at = Some("2026-01-08T09:00:00.000Z".to_string());
        assert_eq!(hand_off(&given), json!("2026-01-08T09:00:00.000Z"));
        // One that is no later than its start is none.
        given.first_hand_off_at = Some(given.starts_at.clone());
        assert_eq!(hand_off(&given), json!("2026-01-12T09:00:00.000Z"));
    }

    #[test]
    fn day_windows_that_repeat_daily_are_daily() {
        let windows: Vec<DayWindow> = ALL_DAYS_OF_WEEK
            .iter()
            .map(|day| DayWindow {
                day,
                start_minute_of_day: 540.0,
                duration_minutes: 480.0,
            })
            .collect();
        assert_eq!(
            restriction_from_day_windows(&windows),
            Some(ImportedRestriction::Daily {
                start_time: "09:00".into(),
                end_time: "17:00".into(),
            })
        );
        assert_eq!(to_turn_interval(7.0 * 86400.0).interval_type, "Week");
        assert_eq!(to_turn_interval(5400.0).interval_count, 2);
        assert_eq!(
            resolve_imported_timezone("asia/calcutta"),
            Some("Asia/Kolkata".into())
        );
        assert_eq!(resolve_imported_timezone("Mars/Base"), None);
    }

    #[test]
    fn weekly_restrictions_midnight_rollover_and_calendar_unit_math_work() {
        let reference = Utc
            .with_ymd_and_hms(2026, 3, 4, 12, 0, 0)
            .single()
            .unwrap_or_default();

        // Weekly restriction with 24:00 rollover to next day + invalid window ignored.
        let weekly = ImportedRestriction::Weekly {
            windows: vec![
                ImportedWeeklyWindow {
                    start_day: "Friday".into(),
                    start_time: "09:00".into(),
                    end_day: "Friday".into(),
                    end_time: "24:00".into(),
                },
                ImportedWeeklyWindow {
                    start_day: "NotADay".into(),
                    start_time: "09:00".into(),
                    end_day: "Monday".into(),
                    end_time: "17:00".into(),
                },
            ],
        };
        let cols = layer_columns(
            &rotation("weekly", Some(weekly), None),
            "Weekly Layer",
            2,
            "UTC",
            reference,
        );
        let r = &cols["restrictionTimes"]["value"];
        assert_eq!(r["restrictionType"], json!("Weekly"));
        let wlist = r["weeklyRestrictionTimes"].as_array();
        assert_eq!(wlist.map(Vec::len), Some(1));
        assert_eq!(r["weeklyRestrictionTimes"][0]["endDay"], json!("Saturday"));

        // Empty/all-invalid weekly restriction falls back to None.
        let empty_weekly = ImportedRestriction::Weekly {
            windows: vec![ImportedWeeklyWindow {
                start_day: "BadDay".into(),
                start_time: "xx:yy".into(),
                end_day: "Monday".into(),
                end_time: "12:00".into(),
            }],
        };
        let cols_none = layer_columns(
            &rotation("empty", Some(empty_weekly), None),
            "None Layer",
            1,
            "UTC",
            reference,
        );
        assert_eq!(
            cols_none["restrictionTimes"]["value"]["restrictionType"],
            json!("None")
        );

        // rotation_json clamps interval_count >= 1
        assert_eq!(
            rotation_json("Month", 0)["value"]["intervalCount"]["value"],
            json!(1)
        );

        // add_calendar_units across Hour, Day, Week, Month, Year, unknown, and zero count.
        let tz = tz_of("UTC");
        assert_eq!(
            add_calendar_units(reference, "Hour", 3, tz),
            reference + Duration::hours(3)
        );
        assert_eq!(
            add_calendar_units(reference, "Day", 2, tz),
            reference + Duration::days(2)
        );
        assert_eq!(
            add_calendar_units(reference, "Week", 1, tz),
            reference + Duration::weeks(1)
        );
        let plus_month = add_calendar_units(reference, "Month", 1, tz);
        assert_eq!(
            plus_month,
            Utc.with_ymd_and_hms(2026, 4, 4, 12, 0, 0)
                .single()
                .unwrap_or_default()
        );
        let plus_year = add_calendar_units(reference, "Year", 1, tz);
        assert_eq!(
            plus_year,
            Utc.with_ymd_and_hms(2027, 3, 4, 12, 0, 0)
                .single()
                .unwrap_or_default()
        );
        assert_eq!(add_calendar_units(reference, "Month", 0, tz), reference);
        assert_eq!(add_calendar_units(reference, "Decade", 1, tz), reference);
    }

    #[test]
    fn local_to_utc_uses_exact_gap_jump_for_lord_howe_and_troll(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let lord_howe: Tz = "Australia/Lord_Howe".parse()?;
        let lh_wall = NaiveDate::from_ymd_opt(2027, 10, 3)
            .ok_or("date")?
            .and_hms_opt(2, 15, 0)
            .ok_or("time")?;
        assert_eq!(
            local_to_utc(lord_howe, lh_wall).to_rfc3339(),
            "2027-10-02T15:45:00+00:00"
        );

        let troll: Tz = "Antarctica/Troll".parse()?;
        let troll_wall = NaiveDate::from_ymd_opt(2026, 3, 29)
            .ok_or("date")?
            .and_hms_opt(1, 30, 0)
            .ok_or("time")?;
        assert_eq!(
            local_to_utc(troll, troll_wall).to_rfc3339(),
            "2026-03-29T01:30:00+00:00"
        );
        Ok(())
    }
}
