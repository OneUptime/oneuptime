//! Criteria active hours (`CriteriaActiveHours.ts` & `WorkingHours.ts`).
//!
//! Evaluates whether a moment `at` falls inside a criteria's configured
//! `activeHours` (a `RestrictionTimes` JSON structure: `Daily` or `Weekly`,
//! accepting both `restrictionType` and legacy `restictionType` spellings)
//! on the wall-clock of `activeHoursTimezone` (an IANA time zone name such as
//! `"Europe/Oslo"` or `"America/New_York"`, read via `chrono-tz`).
//!
//! Matching Node's `CriteriaActiveHours.isActive`:
//! - Unset or `"None"` restriction -> active (`true`).
//! - Malformed hours (unknown timezone, empty windows, or end == start) -> fail open (`true`).
//! - Overnight windows (end minute < start minute) span into the next morning/day.

use chrono::{DateTime, Datelike, Timelike, Utc};
use chrono_tz::Tz;
use serde_json::{Map, Value};

const MINUTES_IN_A_DAY: u32 = 24 * 60;
const MINUTES_IN_A_WEEK: u32 = 7 * MINUTES_IN_A_DAY;

/// One active window expressed on the timezone's wall clock: Monday 00:00 = 0 .. Sunday 23:59 = 10079.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActiveWindow {
    pub start_minute_of_week: u32,
    pub length_in_minutes: u32,
}

impl ActiveWindow {
    fn contains(&self, minute_of_week: u32) -> bool {
        let delta =
            (minute_of_week + MINUTES_IN_A_WEEK - self.start_minute_of_week) % MINUTES_IN_A_WEEK;
        delta < self.length_in_minutes
    }
}

/// Returns `true` if `criteria` has an active-hours restriction configured
/// (`MonitorCriteriaInstance.hasActiveHours`).
pub fn has_active_hours(criteria: &Map<String, Value>) -> bool {
    let Some(hours) = criteria.get("activeHours") else {
        return false;
    };
    let Some(inner) = unwrap_restriction_times(hours) else {
        return false;
    };
    match restriction_type(inner) {
        Some("Daily") | Some("Weekly") => true,
        Some("None") => false,
        _ => {
            // Simple `{ days, from, to }` or raw non-empty restriction object.
            inner.get("days").is_some()
                || inner
                    .get("dayRestrictionTimes")
                    .is_some_and(|v| !v.is_null())
                || inner
                    .get("weeklyRestrictionTimes")
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty())
        }
    }
}

/// Evaluates whether `criteria` is active at `at` (`CriteriaActiveHours.isActive`).
///
/// Unset or unreadable active hours fail open (`true`) so a monitor is never
/// silently muted by a malformed schedule.
pub fn is_criteria_active(criteria: &Map<String, Value>, at: DateTime<Utc>) -> bool {
    if !has_active_hours(criteria) {
        return true;
    }
    let Some(hours) = criteria
        .get("activeHours")
        .and_then(unwrap_restriction_times)
    else {
        return true;
    };
    let tz: Tz = match criteria
        .get("activeHoursTimezone")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(name) => match name.parse::<Tz>() {
            Ok(parsed) => parsed,
            Err(_) => {
                tracing::debug!(
                    timezone = name,
                    "Criteria active hours has unknown timezone; judging at every check."
                );
                return true;
            }
        },
        None => chrono_tz::UTC,
    };

    let windows = parse_windows(hours, tz);
    if windows.is_empty() {
        tracing::debug!("Criteria active hours has no readable windows; judging at every check.");
        return true;
    }

    let local = at.with_timezone(&tz);
    // Monday = 0 .. Sunday = 6 (matches moment.isoWeekday() - 1).
    let weekday_idx = local.weekday().num_days_from_monday();
    let minute_of_day = local.hour() * 60 + local.minute();
    let minute_of_week = weekday_idx * MINUTES_IN_A_DAY + minute_of_day;

    windows.iter().any(|w| w.contains(minute_of_week))
}

fn unwrap_restriction_times(val: &Value) -> Option<&Map<String, Value>> {
    let obj = val.as_object()?;
    if obj.get("_type").and_then(Value::as_str) == Some("RestrictionTimes") {
        obj.get("value").and_then(Value::as_object)
    } else {
        Some(obj)
    }
}

fn restriction_type(obj: &Map<String, Value>) -> Option<&str> {
    obj.get("restrictionType")
        .or_else(|| obj.get("restictionType"))
        .and_then(Value::as_str)
}

fn parse_windows(hours: &Map<String, Value>, tz: Tz) -> Vec<ActiveWindow> {
    match restriction_type(hours) {
        Some("Daily") => parse_daily_windows(hours, tz),
        Some("Weekly") => parse_weekly_windows(hours, tz),
        Some("None") => Vec::new(),
        _ => {
            if hours.get("days").is_some() {
                parse_simple_windows(hours)
            } else if hours.get("weeklyRestrictionTimes").is_some() {
                parse_weekly_windows(hours, tz)
            } else if hours.get("dayRestrictionTimes").is_some() {
                parse_daily_windows(hours, tz)
            } else {
                Vec::new()
            }
        }
    }
}

fn parse_daily_windows(hours: &Map<String, Value>, tz: Tz) -> Vec<ActiveWindow> {
    let Some(day) = hours.get("dayRestrictionTimes").and_then(Value::as_object) else {
        return Vec::new();
    };
    let (Some(start_min), Some(end_min)) = (
        read_minute_of_day(day.get("startTime"), tz),
        read_minute_of_day(day.get("endTime"), tz),
    ) else {
        return Vec::new();
    };
    let len = daily_span_length(start_min, end_min);
    if len == 0 {
        return Vec::new();
    }
    (0..7)
        .map(|day_idx| ActiveWindow {
            start_minute_of_week: day_idx * MINUTES_IN_A_DAY + start_min,
            length_in_minutes: len,
        })
        .collect()
}

fn parse_weekly_windows(hours: &Map<String, Value>, tz: Tz) -> Vec<ActiveWindow> {
    let Some(list) = hours
        .get("weeklyRestrictionTimes")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut windows = Vec::new();
    for item in list {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let start_day = obj
            .get("startDay")
            .and_then(parse_day_of_week)
            .or_else(|| read_weekday_from_moment(obj.get("startTime"), tz));
        let end_day = obj
            .get("endDay")
            .and_then(parse_day_of_week)
            .or_else(|| read_weekday_from_moment(obj.get("endTime"), tz));
        let start_min = read_minute_of_day(obj.get("startTime"), tz);
        let end_min = read_minute_of_day(obj.get("endTime"), tz);

        let (Some(sd), Some(ed), Some(sm), Some(em)) = (start_day, end_day, start_min, end_min)
        else {
            continue;
        };
        let start_week = sd * MINUTES_IN_A_DAY + sm;
        let end_week = ed * MINUTES_IN_A_DAY + em;
        let len = if end_week > start_week {
            end_week - start_week
        } else if end_week < start_week {
            MINUTES_IN_A_WEEK - start_week + end_week
        } else {
            0
        };
        if len > 0 {
            windows.push(ActiveWindow {
                start_minute_of_week: start_week,
                length_in_minutes: len,
            });
        }
    }
    windows
}

fn parse_simple_windows(hours: &Map<String, Value>) -> Vec<ActiveWindow> {
    let Some(days) = hours.get("days").and_then(Value::as_array) else {
        return Vec::new();
    };
    let (Some(start_min), Some(end_min)) = (
        hours
            .get("from")
            .and_then(Value::as_str)
            .and_then(parse_hh_mm),
        hours
            .get("to")
            .and_then(Value::as_str)
            .and_then(parse_hh_mm),
    ) else {
        return Vec::new();
    };
    let len = daily_span_length(start_min, end_min);
    if len == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for d in days {
        if let Some(day_idx) = parse_day_of_week(d) {
            out.push(ActiveWindow {
                start_minute_of_week: day_idx * MINUTES_IN_A_DAY + start_min,
                length_in_minutes: len,
            });
        }
    }
    out
}

fn daily_span_length(start_min: u32, end_min: u32) -> u32 {
    if end_min > start_min {
        end_min - start_min
    } else if end_min < start_min {
        // Overnight window: e.g., 22:00 to 06:00 -> 8 hours (480 minutes).
        MINUTES_IN_A_DAY - start_min + end_min
    } else {
        0
    }
}

/// Reads minute-of-day (0..1439) from `"HH:mm"`, an ISO timestamp string, or a
/// `{"_type": "DateTime", "value": "..."}` envelope on `tz`'s wall clock.
fn read_minute_of_day(value: Option<&Value>, tz: Tz) -> Option<u32> {
    let raw = value?;
    let text = raw
        .as_str()
        .or_else(|| raw.get("value").and_then(Value::as_str))?;
    if let Some(m) = parse_hh_mm(text) {
        return Some(m);
    }
    let dt = DateTime::parse_from_rfc3339(text).ok()?.with_timezone(&tz);
    Some(dt.hour() * 60 + dt.minute())
}

fn read_weekday_from_moment(value: Option<&Value>, tz: Tz) -> Option<u32> {
    let raw = value?;
    let text = raw
        .as_str()
        .or_else(|| raw.get("value").and_then(Value::as_str))?;
    let dt = DateTime::parse_from_rfc3339(text).ok()?.with_timezone(&tz);
    Some(dt.weekday().num_days_from_monday())
}

fn parse_hh_mm(text: &str) -> Option<u32> {
    let trimmed = text.trim();
    let (h, m) = trimmed.split_once(':')?;
    if h.len() > 2 || m.len() > 2 {
        return None;
    }
    let hour: u32 = h.parse().ok()?;
    let min: u32 = m.parse().ok()?;
    (hour < 24 && min < 60).then_some(hour * 60 + min)
}

/// Parses a `DayOfWeek` name (`"Monday"`..`"Sunday"`) or 0-based Monday index (`0..=6`).
fn parse_day_of_week(val: &Value) -> Option<u32> {
    if let Some(n) = val.as_u64() {
        return (n <= 6).then_some(n as u32);
    }
    let s = val.as_str()?.trim().to_ascii_lowercase();
    match s.as_str() {
        "monday" | "mon" => Some(0),
        "tuesday" | "tue" => Some(1),
        "wednesday" | "wed" => Some(2),
        "thursday" | "thu" => Some(3),
        "friday" | "fri" => Some(4),
        "saturday" | "sat" => Some(5),
        "sunday" | "sun" => Some(6),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    #[test]
    fn evaluates_daily_weekly_overnight_and_timezone_active_hours() {
        // Wednesday 2026-06-10 10:00 UTC = 12:00 Europe/Oslo (CEST, UTC+2).
        let wed_10_utc = Utc.with_ymd_and_hms(2026, 6, 10, 10, 0, 0).single();
        let Some(wed_10_utc) = wed_10_utc else {
            return;
        };
        // Wednesday 2026-06-10 17:00 UTC = 19:00 Europe/Oslo (outside 08:00-18:00).
        let wed_17_utc = Utc.with_ymd_and_hms(2026, 6, 10, 17, 0, 0).single();
        let Some(wed_17_utc) = wed_17_utc else {
            return;
        };

        // Continuous weekly span: Monday 08:00 -> Friday 18:00 Europe/Oslo.
        let continuous_week = json!({
            "activeHoursTimezone": "Europe/Oslo",
            "activeHours": {
                "_type": "RestrictionTimes",
                "value": {
                    "restrictionType": "Weekly",
                    "weeklyRestrictionTimes": [
                        {
                            "startDay": "Monday",
                            "endDay": "Friday",
                            "startTime": "08:00",
                            "endTime": "18:00"
                        }
                    ]
                }
            }
        });
        let cw_map = continuous_week.as_object().cloned().unwrap_or_default();
        assert!(has_active_hours(&cw_map));
        assert!(is_criteria_active(&cw_map, wed_10_utc));
        assert!(is_criteria_active(&cw_map, wed_17_utc));
        if let Some(sat_12_utc) = Utc.with_ymd_and_hms(2026, 6, 13, 12, 0, 0).single() {
            assert!(!is_criteria_active(&cw_map, sat_12_utc));
        }

        // Per-day business hours: Wednesday 08:00 -> Wednesday 18:00 Europe/Oslo.
        let business = json!({
            "activeHoursTimezone": "Europe/Oslo",
            "activeHours": {
                "_type": "RestrictionTimes",
                "value": {
                    "restrictionType": "Weekly",
                    "weeklyRestrictionTimes": [
                        {
                            "startDay": "Wednesday",
                            "endDay": "Wednesday",
                            "startTime": "08:00",
                            "endTime": "18:00"
                        }
                    ]
                }
            }
        });
        let map = business.as_object().cloned().unwrap_or_default();
        assert!(has_active_hours(&map));
        assert!(is_criteria_active(&map, wed_10_utc));
        assert!(!is_criteria_active(&map, wed_17_utc));

        // SimpleWorkingHours format: Mon-Fri 08:00-18:00 Europe/Oslo.
        let simple = json!({
            "activeHoursTimezone": "Europe/Oslo",
            "activeHours": {
                "days": [0, 1, 2, 3, 4],
                "from": "08:00",
                "to": "18:00"
            }
        });
        let simple_map = simple.as_object().cloned().unwrap_or_default();
        assert!(has_active_hours(&simple_map));
        assert!(is_criteria_active(&simple_map, wed_10_utc));
        assert!(!is_criteria_active(&simple_map, wed_17_utc));

        // Overnight daily window: 22:00 to 06:00 UTC.
        let overnight = json!({
            "activeHoursTimezone": "UTC",
            "activeHours": {
                "restictionType": "Daily",
                "dayRestrictionTimes": {
                    "startTime": "22:00",
                    "endTime": "06:00"
                }
            }
        });
        let ov_map = overnight.as_object().cloned().unwrap_or_default();
        let at_23 = Utc.with_ymd_and_hms(2026, 6, 10, 23, 30, 0).single();
        let at_03 = Utc.with_ymd_and_hms(2026, 6, 11, 3, 0, 0).single();
        let at_12 = Utc.with_ymd_and_hms(2026, 6, 11, 12, 0, 0).single();
        if let (Some(t1), Some(t2), Some(t3)) = (at_23, at_03, at_12) {
            assert!(is_criteria_active(&ov_map, t1));
            assert!(is_criteria_active(&ov_map, t2));
            assert!(!is_criteria_active(&ov_map, t3));
        }

        // Unknown timezone fails open (active = true).
        let bad_tz = json!({
            "activeHoursTimezone": "Mars/Olympus_Mons",
            "activeHours": { "restrictionType": "Daily", "dayRestrictionTimes": { "startTime": "09:00", "endTime": "17:00" } }
        });
        assert!(is_criteria_active(
            bad_tz.as_object().unwrap_or(&Map::new()),
            wed_17_utc
        ));
    }
}
