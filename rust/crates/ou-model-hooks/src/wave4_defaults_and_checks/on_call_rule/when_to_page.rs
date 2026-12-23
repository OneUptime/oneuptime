//! What an alert, incident or episode on-call rule may say about when it pages
//! (`OnCallRuleWhenToPageCheck.ts`).
//!
//! A rule that pages only during working hours needs hours that open, in a time zone OneUptime
//! knows: hours that never open would hold a page for a moment that never comes. The windows of
//! the hours are on the days they name, on the clock of the rule's zone (#11522), as a schedule
//! layer's are, and a rule given another zone keeps its hours on the clock: 09:00 to 17:00 in
//! London is 09:00 to 17:00 in New York.

use crate::js;
use crate::weekly_windows::{
    hold_value_to_its_days, known_zone, minute_of_day, minute_of_week, windows_held_before,
    RestrictionTimes, RestrictionType, WrittenWindowsCheck,
};
use ou_db_pg::{DbError, HookContext, PgRow, UpdateBy};
use serde_json::{Map, Value};

const RIGHT_AWAY: &str = "Right Away";
const WORKING_HOURS: &str = "Working Hours";
/// The rule lets OneUptime AI respond first, for a while.
pub(super) const AFTER_ONEUPTIME_AI: &str = "After OneUptime AI";

/// The columns a rule says when it pages with.
const WHEN_TO_PAGE: &str = "whenToPage";
const HOURS: &str = "workingHours";
const TIMEZONE: &str = "workingHoursTimezone";
const COLUMNS: [&str; 3] = [WHEN_TO_PAGE, HOURS, TIMEZONE];

const HOURS_NOT_SET: &str = "Set the working hours to page in.";
const TIMEZONE_NOT_SET: &str = "Choose the time zone the working hours are in.";
const DAILY_WINDOW_EMPTY: &str = "Working hours must end at a different time than they start.";
const NO_WEEKLY_WINDOWS: &str = "Add at least one window of working hours.";
const WEEKLY_WINDOW_EMPTY: &str =
    "Each window of working hours must end at a different time than it starts.";

fn refused(sentence: &str) -> DbError {
    DbError::BadData(sentence.to_string())
}

/// What a rule says about when it pages: what a write carries, or what is stored. `None` is a
/// column it does not name.
#[derive(Debug, Clone, Copy)]
struct Said<'a> {
    when_to_page: Option<&'a Value>,
    hours: Option<&'a Value>,
    timezone: Option<&'a Value>,
}

impl<'a> Said<'a> {
    fn by(rule: &'a PgRow) -> Self {
        Self {
            when_to_page: rule.get(WHEN_TO_PAGE),
            hours: rule.get(HOURS),
            timezone: rule.get(TIMEZONE),
        }
    }

    /// The same, once written over what a stored rule says.
    fn over(self, stored: Self) -> Self {
        Self {
            when_to_page: self.when_to_page.or(stored.when_to_page),
            hours: self.hours.or(stored.hours),
            timezone: self.timezone.or(stored.timezone),
        }
    }

    fn check(self, allows_oneuptime_ai: bool) -> Result<(), DbError> {
        let when_to_page = self
            .when_to_page
            .filter(|when_to_page| !js::is_falsy(Some(when_to_page)));
        match when_to_page.map_or(Some(RIGHT_AWAY), Value::as_str) {
            Some(RIGHT_AWAY) => Ok(()),
            Some(AFTER_ONEUPTIME_AI) if allows_oneuptime_ai => Ok(()),
            Some(AFTER_ONEUPTIME_AI) => Err(refused(
                "After OneUptime AI is for alert and incident on-call rules: OneUptime AI investigates alerts and incidents, not episodes.",
            )),
            Some(WORKING_HOURS) => {
                hours_problem(self.hours, self.timezone.and_then(Value::as_str))
                    .map_or(Ok(()), |problem| Err(refused(problem)))
            }
            _ => Err(refused(
                "When to Page is \"Right Away\" or \"Working Hours\" or \"After OneUptime AI\".",
            )),
        }
    }
}

/// Why these hours cannot hold a page, in the words the rule's form shows, or nothing when they
/// can (`WorkingHours.getProblem`).
fn hours_problem(hours: Option<&Value>, timezone: Option<&str>) -> Option<&'static str> {
    let hours = RestrictionTimes::read(hours)
        .filter(|hours| hours.restriction_type != RestrictionType::None);
    let Some(hours) = hours else {
        return Some(HOURS_NOT_SET);
    };
    let Some(zone) = known_zone(timezone) else {
        return Some(TIMEZONE_NOT_SET);
    };
    if hours.restriction_type == RestrictionType::Daily {
        let minute = |key| minute_of_day(hours.day.get(key), zone);
        return match (minute("startTime"), minute("endTime")) {
            (Some(start), Some(end)) => (start == end).then_some(DAILY_WINDOW_EMPTY),
            _ => Some(HOURS_NOT_SET),
        };
    }
    if hours.weekly.is_empty() {
        return Some(NO_WEEKLY_WINDOWS);
    }
    let opens = |window: &Value| {
        let minute = |key| minute_of_week(window.get(key), zone);
        minute("startTime")
            .zip(minute("endTime"))
            .is_some_and(|(start, end)| start != end)
    };
    (!hours.weekly.iter().all(opens)).then_some(WEEKLY_WINDOW_EMPTY)
}

/// A hold time a write names is whole minutes within its bounds, or empty for the default. A
/// form's number field may send its digits as text.
fn check_ai_hold_time(rule: &PgRow) -> Result<(), DbError> {
    let minutes = match rule.get("aiHoldTimeInMinutes") {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::String(text)) if js::trim(text).is_empty() => return Ok(()),
        Some(Value::String(text)) => js::string_to_number(text),
        Some(Value::Number(minutes)) => minutes.as_f64().unwrap_or(f64::NAN),
        Some(_) => f64::NAN,
    };
    if minutes.fract() == 0.0 && (1.0..=30.0).contains(&minutes) {
        Ok(())
    } else {
        Err(refused(
            "OneUptime AI Hold Time In Minutes is a whole number from 1 to 30.",
        ))
    }
}

fn timezone_of(rule: &PgRow) -> Option<&str> {
    rule.get(TIMEZONE).and_then(Value::as_str)
}

/// Hours held to the days their windows name on a zone's clock, as they are to be stored. In no
/// zone OneUptime knows they are on no clock to hold them to, and are left as they are: a rule
/// that waits for them is refused for its zone.
fn hold_hours(
    hours: &Value,
    timezone: Option<&str>,
    held_before: &[Value],
) -> Result<Value, DbError> {
    if known_zone(timezone).is_none() {
        return Ok(hours.clone());
    }
    hold_value_to_its_days(
        hours,
        &WrittenWindowsCheck {
            timezone,
            held_before,
            field: HOURS,
            timezone_owner: "the rule's",
            days_rule: "A window of working hours is on the days it names",
        },
    )
}

/// The hours a write names, but for null.
fn written_hours(rule: &PgRow) -> Option<Value> {
    rule.get(HOURS).filter(|hours| !hours.is_null()).cloned()
}

/// A new rule, as its create writes it.
pub(super) fn check_create(rule: &mut PgRow, allows_oneuptime_ai: bool) -> Result<(), DbError> {
    check_ai_hold_time(rule)?;
    Said::by(rule).check(allows_oneuptime_ai)?;
    if let Some(hours) = written_hours(rule) {
        let held = hold_hours(&hours, timezone_of(rule), &[])?;
        rule.insert(HOURS.to_string(), held);
    }
    Ok(())
}

/// An update, as each rule it writes will be. The rules are read, and the update held to them,
/// only when what it writes does not say enough by itself.
pub(super) async fn check_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
    allows_oneuptime_ai: bool,
) -> Result<(), DbError> {
    let written = &mut update_by.data;
    check_ai_hold_time(written)?;
    let writes = COLUMNS
        .iter()
        .filter(|column| written.contains_key(**column))
        .count();
    if writes == 0 {
        return Ok(());
    }
    let hours = written_hours(written);
    // A zone OneUptime knows, written without the hours: they move to it.
    let new_zone = timezone_of(written)
        .filter(|zone| known_zone(Some(zone)).is_some() && !written.contains_key(HOURS))
        .map(str::to_string);
    // Right away, or a value it cannot be - or all of it: judged as written.
    let is_judged_as_written = writes == COLUMNS.len()
        || written
            .get(WHEN_TO_PAGE)
            .is_some_and(|when| !when.is_null() && when != WORKING_HOURS);
    if is_judged_as_written && new_zone.is_none() {
        Said::by(written).check(allows_oneuptime_ai)?;
        let Some(hours) = &hours else {
            return Ok(());
        };
        // A window refused as sent may be one a rule holds already, which its row tells.
        if written.contains_key(TIMEZONE) {
            if let Ok(held) = hold_hours(hours, timezone_of(written), &[]) {
                written.insert(HOURS.to_string(), held);
                return Ok(());
            }
        }
    }

    let select: Map<String, Value> = COLUMNS
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect();
    let rules = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    let written = &mut update_by.data;
    if let Some(zone) = &new_zone {
        keep_hours_on_the_clock(written, &rules, zone)?;
    }
    if !is_judged_as_written {
        for rule in &rules {
            Said::by(written)
                .over(Said::by(rule))
                .check(allows_oneuptime_ai)?;
        }
    } else if new_zone.is_some() {
        // Not judged above: the hours were moved to the zone just now.
        Said::by(written).check(allows_oneuptime_ai)?;
    }
    if let Some(hours) = &hours {
        hold_written_hours(written, &rules, hours)?;
    }
    Ok(())
}

/// The hours an update writes, held to their days in each rule's zone - the one written, else
/// the one it has - but for the windows it holds already. One value is written to every rule,
/// so a day left out that reads otherwise in another of their zones is named, not guessed.
fn hold_written_hours(written: &mut PgRow, rules: &[PgRow], hours: &Value) -> Result<(), DbError> {
    let mut to_store: Option<Value> = None;
    for rule in rules {
        let zone = if written.contains_key(TIMEZONE) {
            timezone_of(written)
        } else {
            timezone_of(rule)
        };
        let held_before = windows_held_before(rule.get(HOURS), timezone_of(rule), zone);
        let held = hold_hours(hours, zone, &held_before)?;
        if to_store.as_ref().is_some_and(|stored| *stored != held) {
            return Err(refused(
                "This update writes working hours to on-call rules in different time zones, where a day a window leaves out reads otherwise. Name each window's startDay and endDay.",
            ));
        }
        to_store = Some(held);
    }
    if let Some(held) = to_store {
        written.insert(HOURS.to_string(), held);
    }
    Ok(())
}

/// A new zone written by itself: each rule's hours keep their days and their times of day on
/// its clock, as the rule's form moves them. A rule with no hours, or in no zone OneUptime
/// knew, keeps what it has. One value is written to every rule, so rules whose hours would
/// move apart are refused, to be changed one at a time.
fn keep_hours_on_the_clock(
    written: &mut PgRow,
    rules: &[PgRow],
    zone: &str,
) -> Result<(), DbError> {
    let moved: Vec<Option<RestrictionTimes>> = rules
        .iter()
        .map(|rule| {
            let hours = RestrictionTimes::read(rule.get(HOURS))?;
            let had = timezone_of(rule).filter(|had| js::trim(had) != js::trim(zone));
            Some(hours.moved_to(known_zone(had)?, known_zone(Some(zone))?))
        })
        .collect();
    let first = moved.first().cloned().flatten();
    if moved.iter().any(|hours| *hours != first) {
        return Err(refused(
            "This update gives on-call rules with different working hours a new time zone, which keeps each rule's hours on its clock. Change each rule's time zone on its own, or send workingHours with it.",
        ));
    }
    if let Some(hours) = first {
        written.insert(HOURS.to_string(), hours.to_json());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const LONDON: Option<&str> = Some("Europe/London");

    fn hours(value: Value) -> Value {
        json!({"_type": "RestrictionTimes", "value": value})
    }

    fn at(text: &str) -> Value {
        json!({"_type": "DateTime", "value": text})
    }

    fn weekly(windows: &[[&str; 4]]) -> Value {
        let windows: Vec<Value> = windows
            .iter()
            .map(|[start_day, start, end_day, end]| {
                json!({"startDay": start_day, "startTime": at(start), "endDay": end_day, "endTime": at(end)})
            })
            .collect();
        hours(json!({"restrictionType": "Weekly", "weeklyRestrictionTimes": windows}))
    }

    fn daily(start: &Value, end: &Value) -> Value {
        hours(json!({
            "restrictionType": "Daily",
            "dayRestrictionTimes": {"startTime": start, "endTime": end},
        }))
    }

    /// What Node's own `WorkingHours.getProblem` answered for these hours.
    #[test]
    fn hours_that_never_open_are_named_in_the_forms_words() {
        let same_clock_in_winter_and_summer =
            daily(&at("2026-01-05T09:00:00Z"), &at("2026-07-06T08:00:00Z"));
        let an_hour_later_in_summer =
            daily(&at("2026-01-05T09:00:00Z"), &at("2026-07-06T09:00:00Z"));
        for (hours, timezone, problem) in [
            (Value::Null, LONDON, Some(HOURS_NOT_SET)),
            (
                hours(json!({"restrictionType": "None"})),
                LONDON,
                Some(HOURS_NOT_SET),
            ),
            (
                json!({"restrictionType": "Weekly", "weeklyRestrictionTimes": []}),
                LONDON,
                Some(HOURS_NOT_SET),
            ),
            (weekly(&[]), Some("Mars/Base"), Some(TIMEZONE_NOT_SET)),
            (weekly(&[]), None, Some(TIMEZONE_NOT_SET)),
            (
                weekly(&[]),
                Some(" Europe/London "),
                Some(NO_WEEKLY_WINDOWS),
            ),
            (
                hours(json!({"restrictionType": "Weekly", "weeklyRestrictionTimes": {"a": 1}})),
                LONDON,
                Some(NO_WEEKLY_WINDOWS),
            ),
            // Two days are named, and both ends are at the same minute of the week.
            (
                weekly(&[[
                    "Monday",
                    "2026-01-05T09:00:00Z",
                    "Tuesday",
                    "2026-01-05T09:00:30Z",
                ]]),
                LONDON,
                Some(WEEKLY_WINDOW_EMPTY),
            ),
            // One day is named, and the ends are a day apart.
            (
                weekly(&[[
                    "Monday",
                    "2026-01-05T09:00:00Z",
                    "Monday",
                    "2026-01-06T09:00:00Z",
                ]]),
                LONDON,
                None,
            ),
            (
                same_clock_in_winter_and_summer,
                LONDON,
                Some(DAILY_WINDOW_EMPTY),
            ),
            (an_hour_later_in_summer, LONDON, None),
            (
                daily(&json!("09:00"), &json!("17:00")),
                LONDON,
                Some(HOURS_NOT_SET),
            ),
            (
                hours(json!({"restrictionType": "Daily"})),
                LONDON,
                Some(HOURS_NOT_SET),
            ),
        ] {
            assert_eq!(hours_problem(Some(&hours), timezone), problem, "{hours}");
        }
    }

    #[test]
    fn a_hold_time_is_whole_minutes_from_1_to_30() {
        let check = |minutes: Value| {
            let rule = Map::from_iter([("aiHoldTimeInMinutes".to_string(), minutes)]);
            check_ai_hold_time(&rule).is_ok()
        };
        for fine in [
            json!(1),
            json!(30),
            json!(10.0),
            json!("10"),
            json!(" 7 "),
            json!(""),
            json!(null),
        ] {
            assert!(check(fine.clone()), "{fine}");
        }
        for refused in [
            json!(0),
            json!(31),
            json!(2.5),
            json!("ten"),
            json!(true),
            json!([5]),
            json!({}),
        ] {
            assert!(!check(refused.clone()), "{refused}");
        }
        assert!(check_ai_hold_time(&Map::new()).is_ok());
    }
}
