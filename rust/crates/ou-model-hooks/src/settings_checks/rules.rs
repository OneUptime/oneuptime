//! The numbers and answers of rules: how many records open an episode, how long an alert waits
//! before it becomes an incident, how often a reminder is sent and when it stops.

use super::{bad, number, whole, SettingsChecks, Together};
use crate::js;
use ou_db_pg::{DbError, PgRow};
use serde_json::Value;

pub(super) const CHECKS: &[SettingsChecks] = &[
    SettingsChecks::of("AlertGroupingRule", alert_grouping_rule),
    SettingsChecks::of("IncidentGroupingRule", incident_grouping_rule),
    SettingsChecks::of("AlertIncidentRule", alert_incident_rule),
    SettingsChecks::of("CloudResourceLabelRule", cloud_rule),
    SettingsChecks::of("CloudResourceOwnerRule", cloud_rule),
    SettingsChecks::of("AlertReminderRule", reminder_rule),
    SettingsChecks::of("IncidentReminderRule", reminder_rule),
    SettingsChecks::of("ScheduledMaintenanceReminderRule", reminder_rule)
        .and_together(&[MAINTENANCE_REMINDER_TIMING]),
];

const A_WEEK_IN_MINUTES: i64 = 7 * 24 * 60;
const A_YEAR_IN_MINUTES: i64 = 365 * 24 * 60;

/// Holds `column`, where it is written, to a whole number from `least` to `most`. The text of a
/// number is none.
fn check_count(
    data: &PgRow,
    column: &str,
    title: &str,
    (least, most): (i64, i64),
) -> Result<(), DbError> {
    let is_one = |value: &Value| {
        value
            .as_f64()
            .is_some_and(|number| whole(number, &(least..=most)).is_some())
    };
    match data.get(column) {
        Some(value) if !is_one(value) => Err(bad(format!(
            "{title} must be a whole number from {least} to {most}."
        ))),
        _ => Ok(()),
    }
}

/// `GroupingRuleCountCheck` and `GroupingRuleFlappingCheck`.
fn alert_grouping_rule(data: &mut PgRow) -> Result<(), DbError> {
    let minutes = (1, A_WEEK_IN_MINUTES);
    for (column, title, range) in [
        ("minimumAlertCount", "Minimum Alert Count", (1, 100)),
        (
            "flappingAlertCountThreshold",
            "Flapping Alert Count Threshold",
            (2, 100),
        ),
        (
            "flappingWindowMinutes",
            "Flapping Window (Minutes)",
            minutes,
        ),
        (
            "flappingCooldownMinutes",
            "Flapping Cooldown (Minutes)",
            minutes,
        ),
    ] {
        check_count(data, column, title, range)?;
    }
    Ok(())
}

fn incident_grouping_rule(data: &mut PgRow) -> Result<(), DbError> {
    check_count(
        data,
        "minimumIncidentCount",
        "Minimum Incident Count",
        (1, 100),
    )
}

/// How long an alert stays unresolved before the rule declares an incident, and how long after
/// it other alerts join that incident (`settleWait`, `settleGroupingTimeWindow`). Both are kept
/// as the numbers they spell; no wait is a wait of 0.
fn alert_incident_rule(data: &mut PgRow) -> Result<(), DbError> {
    if let Some(wait) = data.get("declareAfterInMinutes") {
        let is_none = wait.is_null() || wait.as_str().is_some_and(|text| js::trim(text).is_empty());
        let minutes = if is_none {
            0
        } else {
            let minutes = number(wait).and_then(|minutes| whole(minutes, &(0..=i64::MAX)));
            minutes.ok_or_else(|| bad("Declare After (Minutes) must be a whole number of minutes: 0 to declare the incident as soon as the alert is created, or how long the alert must stay unresolved first."))?
        };
        if minutes > A_WEEK_IN_MINUTES {
            return Err(bad(format!(
                "Declare After (Minutes) can be at most {A_WEEK_IN_MINUTES} minutes (a week)."
            )));
        }
        data.insert("declareAfterInMinutes".to_string(), Value::from(minutes));
    }
    let window = data.get("groupingTimeWindowMinutes");
    if let Some(window) = window.filter(|window| !window.is_null() && *window != "") {
        let minutes = js::string_to_number(js::trim(&js::to_string(window)));
        let Some(minutes) = whole(minutes, &(1..=A_WEEK_IN_MINUTES)) else {
            return Err(bad(format!(
                "Grouping Time Window (Minutes) must be a whole number between 1 and {A_WEEK_IN_MINUTES}."
            )));
        };
        data.insert(
            "groupingTimeWindowMinutes".to_string(),
            Value::from(minutes),
        );
    }
    Ok(())
}

/// Which of the cloud's resources a rule is about (`assertCloudRuleKind`).
fn cloud_rule(data: &mut PgRow) -> Result<(), DbError> {
    let kind = data.get("cloudResourceKind").filter(|kind| !kind.is_null());
    match kind.map(Value::as_str) {
        None | Some(Some("" | "environment" | "resource")) => Ok(()),
        Some(_) => Err(bad("A cloud rule applies to \"environment\" (App Platforms' environments), \"resource\" (Cloud's resources) or, left empty, both.")),
    }
}

/// How often a reminder is sent (`ReminderIntervalCheck`), kept as the number it spells.
fn reminder_rule(data: &mut PgRow) -> Result<(), DbError> {
    let Some(interval) = data.get("reminderIntervalInMinutes") else {
        return Ok(());
    };
    let minutes = number(interval).and_then(|minutes| whole(minutes, &(1..=A_YEAR_IN_MINUTES)));
    let Some(minutes) = minutes else {
        return Err(bad(format!(
            "Reminder Interval (Minutes) must be a whole number of minutes from 1 to {A_YEAR_IN_MINUTES} (a year)."
        )));
    };
    data.insert(
        "reminderIntervalInMinutes".to_string(),
        Value::from(minutes),
    );
    Ok(())
}

/// A reminder that starts as the event starts and stops then too.
const MAINTENANCE_REMINDER_TIMING: Together = Together {
    columns: &["remindWhileScheduled", "stopRemindersOnState"],
    refusal: |rule| {
        let reminds_before = rule.get("remindWhileScheduled") == Some(&Value::Bool(true));
        let stops_at_start =
            rule.get("stopRemindersOnState").and_then(Value::as_str) == Some("Ongoing");
        (!reminds_before && stops_at_start).then(|| "This reminder rule would never send a reminder: Remind While Event is Scheduled is off, so it waits for the event to start, and Stop Reminders When is Ongoing, so it stops when the event starts. Turn on Remind While Event is Scheduled, or set Stop Reminders When to Completed.".to_string())
    },
    keeps_stored: true,
};

#[cfg(test)]
mod tests {
    use super::super::tests::saved;
    use super::*;
    use serde_json::json;

    fn refusal(table: &str, written: Value) -> String {
        saved(CHECKS, table, written).err().unwrap_or_default()
    }

    #[test]
    fn a_grouping_rule_counts_to_a_number_it_can_reach() {
        for (table, column, range) in [
            ("AlertGroupingRule", "minimumAlertCount", (1, 100)),
            ("IncidentGroupingRule", "minimumIncidentCount", (1, 100)),
            ("AlertGroupingRule", "flappingAlertCountThreshold", (2, 100)),
            ("AlertGroupingRule", "flappingWindowMinutes", (1, 10_080)),
            ("AlertGroupingRule", "flappingCooldownMinutes", (1, 10_080)),
        ] {
            let (least, most) = range;
            for good in [json!(least), json!(most), json!(3.0)] {
                assert_eq!(refusal(table, json!({ column: good })), "", "{column}");
            }
            for bad in [
                json!(least - 1),
                json!(most + 1),
                json!(2.5),
                json!("3"),
                Value::Null,
            ] {
                let said = refusal(table, json!({ column: bad }));
                let range = format!("must be a whole number from {least} to {most}.");
                assert!(said.ends_with(&range), "{column} {bad}: {said}");
            }
        }
        assert_eq!(refusal("AlertGroupingRule", json!({ "name": "Disks" })), "");
    }

    #[test]
    fn an_alert_waits_a_week_at_most_before_it_is_an_incident() {
        let saves = |column: &str, value: Value| {
            saved(CHECKS, "AlertIncidentRule", json!({ column: value }))
                .map(|rule| rule[column].clone())
        };
        let wait = "declareAfterInMinutes";
        for (written, stored) in [
            (json!(0), 0),
            (Value::Null, 0),
            (json!("  "), 0),
            (json!(" 15 "), 15),
            (json!(10_080), 10_080),
        ] {
            assert_eq!(saves(wait, written.clone()), Ok(json!(stored)), "{written}");
        }
        for written in [json!(-1), json!(1.5), json!("soon"), json!(true)] {
            let refused = saves(wait, written.clone()).err().unwrap_or_default();
            assert!(
                refused.starts_with("Declare After (Minutes) must be a whole number"),
                "{written}: {refused}"
            );
        }
        assert_eq!(
            saves(wait, json!(10_081)).err().as_deref(),
            Some("Declare After (Minutes) can be at most 10080 minutes (a week).")
        );
        let window = "groupingTimeWindowMinutes";
        assert_eq!(saves(window, json!("30")), Ok(json!(30)));
        assert_eq!(saves(window, json!("")), Ok(json!("")));
        assert_eq!(saves(window, Value::Null), Ok(Value::Null));
        for written in [json!(0), json!(-1), json!(10_081), json!(1.5), json!("  ")] {
            assert_eq!(
                saves(window, written.clone()).err().as_deref(),
                Some("Grouping Time Window (Minutes) must be a whole number between 1 and 10080."),
                "{written}"
            );
        }
    }

    #[test]
    fn a_cloud_rule_is_about_environments_resources_or_both() {
        let of_kind = |kind: Value| {
            refusal(
                "CloudResourceOwnerRule",
                json!({ "cloudResourceKind": kind }),
            )
        };
        for kind in [
            json!("environment"),
            json!("resource"),
            json!(""),
            Value::Null,
        ] {
            assert_eq!(of_kind(kind.clone()), "", "{kind}");
        }
        for kind in [json!("   "), json!("Resource"), json!(1)] {
            assert!(
                of_kind(kind.clone()).starts_with("A cloud rule applies to"),
                "{kind}"
            );
        }
    }

    #[test]
    fn a_reminder_is_sent_at_some_time() {
        let of_every = |minutes: Value| {
            saved(
                CHECKS,
                "IncidentReminderRule",
                json!({ "reminderIntervalInMinutes": minutes }),
            )
        };
        assert_eq!(
            of_every(json!("30")),
            Ok(json!({ "reminderIntervalInMinutes": 30 }))
        );
        for minutes in [json!(0), json!(0.5), json!(525_601), Value::Null, json!("")] {
            assert_eq!(
                of_every(minutes.clone()).err().as_deref(),
                Some("Reminder Interval (Minutes) must be a whole number of minutes from 1 to 525600 (a year)."),
                "{minutes}"
            );
        }
        let of_maintenance = |rule: Value| refusal("ScheduledMaintenanceReminderRule", rule);
        assert!(of_maintenance(json!({ "stopRemindersOnState": "Ongoing" }))
            .starts_with("This reminder rule would never send a reminder"));
        for rule in [
            json!({ "stopRemindersOnState": "Ongoing", "remindWhileScheduled": true }),
            json!({ "stopRemindersOnState": "Completed" }),
            json!({}),
        ] {
            assert_eq!(of_maintenance(rule.clone()), "", "{rule}");
        }
    }
}
