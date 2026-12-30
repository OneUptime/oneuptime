//! The hours an SLO or a status page is measured in ([`crate::service_hours`]). Hours that never
//! open would leave nothing to measure, so they are refused as they are saved; none at all is
//! around the clock.

use super::bad;
use crate::feed::columns;
use crate::hours_columns::HoursColumns;
use crate::weekly_windows::{hours_problem, HoursProblem, RestrictionTimes, RestrictionType};
use async_trait::async_trait;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, UpdateBy};
use serde_json::Value;

/// The tables whose records are measured in service hours.
pub(super) const TABLES: [&str; 2] = ["ServiceLevelObjective", "StatusPage"];

const SERVICE: HoursColumns = HoursColumns {
    hours: "serviceHours",
    timezone: "serviceHoursTimezone",
    timezone_owner: "the service hours'",
    days_rule: "A window of service hours is on the days it names",
    days_differ: "This update writes service hours to records in different time zones, where a day a window leaves out reads otherwise. Name each window's startDay and endDay.",
    hours_differ: "This update gives records with different service hours a new time zone, which keeps the hours of each on its clock. Change the time zone of each on its own, or send serviceHours with it.",
};

/// Why nothing can be measured in these hours, in the words the form shows, or nothing when
/// something can.
fn refusal(hours: Option<&Value>, timezone: Option<&str>) -> Option<&'static str> {
    let is_around_the_clock = hours.is_none_or(Value::is_null)
        || RestrictionTimes::read(hours)
            .is_some_and(|hours| hours.restriction_type == RestrictionType::None);
    if is_around_the_clock {
        return None;
    }
    hours_problem(hours, timezone).map(|problem| match problem {
        HoursProblem::NotSet => {
            "Set the service hours, or leave them empty to measure around the clock."
        }
        HoursProblem::NoTimezone => "Choose the time zone the service hours are in.",
        HoursProblem::EmptyDailyWindow => {
            "Service hours must end at a different time than they start."
        }
        HoursProblem::NoWeeklyWindows => "Choose at least one day for the service hours.",
        HoursProblem::EmptyWeeklyWindow => {
            "Each window of service hours must end at a different time than it starts."
        }
    })
}

fn check(hours: Option<&Value>, timezone: Option<&Value>) -> Result<(), DbError> {
    let timezone = timezone.and_then(Value::as_str);
    refusal(hours, timezone).map_or(Ok(()), |refusal| Err(bad(refusal)))
}

/// Holds the service hours a write gives a record to what can be measured.
#[derive(Debug, Clone, Copy)]
pub(super) struct ServiceHoursHooks;

#[async_trait]
impl ModelHooks for ServiceHoursHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let record = &mut create_by.data;
        check(record.get(SERVICE.hours), record.get(SERVICE.timezone))?;
        if let Some(hours) = SERVICE.hours_of(record) {
            let held = SERVICE.hold(&hours, SERVICE.timezone_of(record), &[])?;
            record.insert(SERVICE.hours.to_string(), held);
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let both = [SERVICE.hours, SERVICE.timezone];
        if !both
            .iter()
            .any(|column| update_by.data.contains_key(*column))
        {
            return Ok(OnUpdate::new(update_by));
        }
        let records = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &columns(&both))
            .await?;
        let written = &mut update_by.data;
        let hours = SERVICE.hours_of(written);
        if let Some(zone) = SERVICE.zone_to_move_to(written) {
            SERVICE.keep_on_the_clock(written, &records, &zone)?;
        }
        for record in &records {
            let of = |column| written.get(column).or_else(|| record.get(column));
            check(of(SERVICE.hours), of(SERVICE.timezone))?;
        }
        if let Some(hours) = &hours {
            SERVICE.hold_written(written, &records, hours)?;
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hours(value: Value) -> Value {
        json!({ "_type": "RestrictionTimes", "value": value })
    }

    fn weekly(windows: Value) -> Value {
        hours(json!({ "restrictionType": "Weekly", "weeklyRestrictionTimes": windows }))
    }

    #[test]
    fn no_hours_are_around_the_clock_and_hours_that_never_open_are_refused() {
        let london = Some("Europe/London");
        let window = |start: &str, end: &str| json!([{ "startDay": "Monday", "startTime": start, "endDay": "Monday", "endTime": end }]);
        let working_day = weekly(window("2026-01-05T09:00:00Z", "2026-01-05T17:00:00Z"));
        for (hours, timezone, refused_with) in [
            (Value::Null, None, None),
            (hours(json!({ "restrictionType": "None" })), None, None),
            (working_day.clone(), london, None),
            (
                working_day.clone(),
                None,
                Some("Choose the time zone the service hours are in."),
            ),
            (
                working_day,
                Some("Mars/Base"),
                Some("Choose the time zone the service hours are in."),
            ),
            (
                weekly(json!([])),
                london,
                Some("Choose at least one day for the service hours."),
            ),
            (
                weekly(window("2026-01-05T09:00:00Z", "2026-01-05T09:00:00Z")),
                london,
                Some("Each window of service hours must end at a different time than it starts."),
            ),
            (
                hours(json!({
                    "restrictionType": "Daily",
                    "dayRestrictionTimes": {
                        "startTime": "2026-01-05T09:00:00Z",
                        "endTime": "2026-01-06T09:00:00Z",
                    },
                })),
                london,
                Some("Service hours must end at a different time than they start."),
            ),
            (
                json!("09:00-17:00"),
                london,
                Some("Set the service hours, or leave them empty to measure around the clock."),
            ),
        ] {
            assert_eq!(refusal(Some(&hours), timezone), refused_with, "{hours}");
        }
        assert_eq!(refusal(None, None), None);
    }
}
