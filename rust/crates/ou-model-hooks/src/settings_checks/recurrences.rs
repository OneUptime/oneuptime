//! How often something comes again, and the hours it is about: a value the jobs cannot read as
//! either never comes, so it is refused as it is saved (`Recurring.fromJSON`,
//! `RestrictionTimes.fromJSON`).

use super::periods::{EVENT, FIRST_EVENT};
use super::{bad, SettingsChecks};
use crate::js;
use crate::report_schedule::{read_stored_recurring, IntervalType};
use crate::weekly_windows::RestrictionTimes;
use ou_db_pg::{DbError, PgRow};
use serde_json::Value;

pub(super) const CHECKS: &[SettingsChecks] = &[
    SettingsChecks::of("ScheduledMaintenance", |event| {
        check_rotations(event, &[REMINDERS_BEFORE_THE_EVENT])
    })
    .and_together(&[EVENT]),
    SettingsChecks::of("ScheduledMaintenanceTemplate", |template| {
        check_rotations(template, &["recurringInterval", REMINDERS_BEFORE_THE_EVENT])
    })
    .and_together(&[FIRST_EVENT]),
    SettingsChecks::of("AlertOnCallRule", check_working_hours),
    SettingsChecks::of("AlertEpisodeOnCallRule", check_working_hours),
    SettingsChecks::of("IncidentOnCallRule", check_working_hours),
    SettingsChecks::of("IncidentEpisodeOnCallRule", check_working_hours),
];

const REMINDERS_BEFORE_THE_EVENT: &str = "sendSubscriberNotificationsOnBeforeTheEvent";

/// Holds each of `columns` that is written to a rotation, or a list of them.
fn check_rotations(data: &PgRow, columns: &[&str]) -> Result<(), DbError> {
    for column in columns {
        match data.get(*column) {
            None | Some(Value::Null) => {}
            Some(Value::Array(rotations)) => rotations.iter().try_for_each(check_rotation)?,
            Some(rotation) => check_rotation(rotation)?,
        }
    }
    Ok(())
}

fn check_rotation(rotation: &Value) -> Result<(), DbError> {
    if read_stored_recurring(Some(rotation)).is_some() {
        return Ok(());
    }
    let interval = rotation
        .pointer("/value/intervalType")
        .filter(|interval| !js::is_falsy(Some(interval)));
    match interval {
        Some(interval)
            if interval
                .as_str()
                .and_then(IntervalType::from_name)
                .is_none() =>
        {
            let interval = js::refused_value(&js::to_string(interval));
            Err(bad(format!("Invalid Interval Type: {interval}")))
        }
        _ => Err(bad("Invalid Rotation")),
    }
}

fn check_working_hours(rule: &mut PgRow) -> Result<(), DbError> {
    let hours = rule.get("workingHours").filter(|hours| !hours.is_null());
    if hours.is_some() && RestrictionTimes::read(hours).is_none() {
        return Err(bad("Invalid Restriction Times"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::saved;
    use super::*;
    use serde_json::json;

    #[test]
    fn a_rotation_is_one_the_jobs_can_read() {
        let template = |interval: Value| {
            saved(
                CHECKS,
                "ScheduledMaintenanceTemplate",
                json!({ "recurringInterval": interval }),
            )
            .err()
        };
        for good in [
            Value::Null,
            json!({ "_type": "Recurring", "value": {} }),
            json!({ "_type": "Recurring", "value": { "intervalType": "Week", "intervalCount": 2 } }),
        ] {
            assert_eq!(template(good.clone()), None, "{good}");
        }
        for (interval, refusal) in [
            (json!(5), "Invalid Rotation"),
            (json!("text"), "Invalid Rotation"),
            (json!({ "intervalType": "Day" }), "Invalid Rotation"),
            (json!({ "_type": "Recurring" }), "Invalid Rotation"),
            (
                json!({ "_type": "Recurring", "value": { "intervalCount": "some" } }),
                "Invalid Rotation",
            ),
            (
                json!({ "_type": "Recurring", "value": { "intervalType": "Fortnight" } }),
                "Invalid Interval Type: Fortnight",
            ),
        ] {
            let refused = template(interval.clone());
            assert_eq!(refused.as_deref(), Some(refusal), "{interval}");
        }
        let day = json!({ "_type": "Recurring", "value": { "intervalType": "Day" } });
        let event = |reminders: Value| {
            let event = json!({ REMINDERS_BEFORE_THE_EVENT: reminders });
            saved(CHECKS, "ScheduledMaintenance", event).err()
        };
        assert_eq!(event(json!([day, day])), None);
        assert_eq!(
            event(json!([day, { "a": 1 }])).as_deref(),
            Some("Invalid Rotation")
        );
    }

    #[test]
    fn working_hours_are_hours() {
        let hours = |hours: Value| {
            saved(
                CHECKS,
                "IncidentOnCallRule",
                json!({ "workingHours": hours }),
            )
            .err()
        };
        assert_eq!(hours(Value::Null), None);
        let always = json!({ "_type": "RestrictionTimes", "value": { "restrictionType": "None" } });
        assert_eq!(hours(always), None);
        for none in [
            json!(5),
            json!("9 to 5"),
            json!({ "restrictionType": "None" }),
        ] {
            let refused = hours(none.clone());
            assert_eq!(
                refused.as_deref(),
                Some("Invalid Restriction Times"),
                "{none}"
            );
        }
    }
}
