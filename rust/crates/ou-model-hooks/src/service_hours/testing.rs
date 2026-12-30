//! Service hours for the tests of whoever measures in them.

use super::ServiceHours;
use chrono::{NaiveDate, NaiveTime, SecondsFormat, TimeDelta, Weekday};
use ou_tz::Tz;
use serde_json::{json, Value};

/// What a test that has no service hours to go by fails with.
pub type Problem = Box<dyn std::error::Error + Send + Sync>;

/// The day and the time that a window opens, and those it closes.
pub type Window<'a> = (&'a str, &'a str, &'a str, &'a str);

/// An office, open Monday to Friday from 09:00 to 17:00.
pub const OFFICE: [Window<'static>; 5] = [
    ("Monday", "09:00", "Monday", "17:00"),
    ("Tuesday", "09:00", "Tuesday", "17:00"),
    ("Wednesday", "09:00", "Wednesday", "17:00"),
    ("Thursday", "09:00", "Thursday", "17:00"),
    ("Friday", "09:00", "Friday", "17:00"),
];

/// The Monday of the week that stored times are in.
const MONDAY: &str = "2026-01-05";

pub(super) fn zone(name: &str) -> Result<Tz, String> {
    name.parse()
        .map_err(|_| format!("{name} is no time zone of the database"))
}

/// `time` on the clock of `zone` as a window keeps it, on a `day` of the week.
pub(super) fn stored_time(zone: Tz, day: &str, time: &str) -> Result<Value, Problem> {
    let weekday: Weekday = day.parse().map_err(|_| format!("{day} is no day"))?;
    let monday: NaiveDate = MONDAY.parse()?;
    let date = monday + TimeDelta::days(i64::from(weekday.num_days_from_monday()));
    let at = zone.moment_of(date.and_time(NaiveTime::parse_from_str(time, "%H:%M")?));
    let at = at.to_rfc3339_opts(SecondsFormat::Millis, true);
    Ok(json!({ "_type": "DateTime", "value": at }))
}

/// Hours of the week as the form writes them and a record keeps them, on the clock of `timezone`.
pub fn stored(timezone: &str, windows: &[Window<'_>]) -> Result<Value, Problem> {
    let zone = zone(timezone)?;
    let windows = windows
        .iter()
        .map(|(opens_on, opens, closes_on, closes)| {
            Ok(json!({
                "startDay": opens_on,
                "startTime": stored_time(zone, opens_on, opens)?,
                "endDay": closes_on,
                "endTime": stored_time(zone, closes_on, closes)?,
            }))
        })
        .collect::<Result<Vec<Value>, Problem>>()?;
    Ok(json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": "Weekly",
            "dayRestrictionTimes": null,
            "weeklyRestrictionTimes": windows,
        },
    }))
}

/// The hours that [`stored`] keeps, to measure in.
pub fn hours(timezone: &str, windows: &[Window<'_>]) -> Result<ServiceHours, Problem> {
    ServiceHours::read(Some(&stored(timezone, windows)?), Some(timezone))
        .ok_or_else(|| "The hours never open.".into())
}
