//! How often an on-call policy starts again when nobody answers, how long an acknowledged page
//! is left alone, and the time zone a schedule hands over in.

use super::{bad, number, whole, SettingsChecks, Together};
use crate::js;
use crate::report_schedule::{no_such_timezone, to_timezone};
use ou_db_pg::{DbError, PgRow};
use serde_json::Value;

pub(super) const CHECKS: &[SettingsChecks] = &[
    SettingsChecks::of("OnCallDutyPolicy", on_call_policy).and_together(&[ON_CALL_POLICY_REPEAT]),
    SettingsChecks::of("OnCallDutyPolicySchedule", schedule).and_together(&[SCHEDULE_TIME_ZONE]),
];

/// Whether `times` is a whole number of 1 or more (`isRepeatCountOfAtLeastOne`).
fn is_at_least_once(times: Option<&Value>) -> bool {
    times
        .and_then(number)
        .is_some_and(|times| whole(times, &(1..=i64::MAX)).is_some())
}

const ON_CALL_POLICY_REPEAT: Together = Together {
    columns: &[
        "repeatPolicyIfNoOneAcknowledges",
        "repeatPolicyIfNoOneAcknowledgesNoOfTimes",
    ],
    refusal: |policy| {
        let repeats = policy.get("repeatPolicyIfNoOneAcknowledges") == Some(&Value::Bool(true));
        let times = policy.get("repeatPolicyIfNoOneAcknowledgesNoOfTimes");
        (repeats && !is_at_least_once(times)).then(|| "An on-call policy that repeats must start again at least once: set Repeat Policy Times If No One Acknowledges to a whole number of 1 or more, or turn off Repeat Policy If No One Acknowledges.".to_string())
    },
    keeps_stored: true,
};

/// How long after an acknowledgement an unresolved record pages again
/// (`getOnCallAcknowledgementTimeoutRefusal`).
fn on_call_policy(data: &mut PgRow) -> Result<(), DbError> {
    let timeout = data
        .get("acknowledgementTimeoutInMinutes")
        .filter(|timeout| !timeout.is_null());
    let is_one = |timeout: &Value| {
        number(timeout).is_some_and(|minutes| whole(minutes, &(5..=1_440)).is_some())
    };
    match timeout {
        Some(timeout) if !is_one(timeout) => Err(bad("The acknowledgement timeout is a whole number of minutes from 5 to 1440 (24 hours), or null to turn it off.")),
        _ => Ok(()),
    }
}

/// The time zone a schedule hands over in, UTC when it names none. One there is not would be read
/// as UTC too: the wrong person is paged for some hours of the day, and nothing says so.
const SCHEDULE_TIME_ZONE: Together = Together {
    columns: &["timezone"],
    refusal: |schedule| {
        let zone = schedule.get("timezone").filter(|zone| !zone.is_null())?;
        let names_none = zone.as_str() == Some("");
        (!names_none && to_timezone(Some(zone)).is_none()).then(|| no_such_timezone(zone))
    },
    keeps_stored: true,
};

/// Takes off the spaces around the name of a schedule's time zone, as not every reader does.
fn schedule(data: &mut PgRow) -> Result<(), DbError> {
    if let Some(Value::String(zone)) = data.get_mut("timezone") {
        *zone = js::trim(zone).to_string();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::saved;
    use super::*;
    use serde_json::json;

    fn refusal(written: Value) -> String {
        saved(CHECKS, "OnCallDutyPolicy", written)
            .err()
            .unwrap_or_default()
    }

    #[test]
    fn a_policy_that_repeats_starts_again_at_least_once() {
        for times in [json!(1), json!("3")] {
            let repeats = json!({
                "repeatPolicyIfNoOneAcknowledges": true,
                "repeatPolicyIfNoOneAcknowledgesNoOfTimes": times,
            });
            assert_eq!(refusal(repeats), "");
        }
        for times in [json!(0), json!(-1), json!(1.5), json!(""), Value::Null] {
            let repeats = json!({
                "repeatPolicyIfNoOneAcknowledges": true,
                "repeatPolicyIfNoOneAcknowledgesNoOfTimes": times,
            });
            assert!(refusal(repeats).starts_with("An on-call policy that repeats"));
        }
        // How often is none by default.
        let repeats = json!({ "repeatPolicyIfNoOneAcknowledges": true });
        assert!(refusal(repeats).starts_with("An on-call policy that repeats"));
        let off = json!({ "repeatPolicyIfNoOneAcknowledgesNoOfTimes": 0 });
        assert_eq!(refusal(off), "");
    }

    #[test]
    fn a_schedule_hands_over_in_a_time_zone_there_is() {
        let schedule = |zone: Value| {
            let written = json!({ "timezone": zone });
            saved(CHECKS, "OnCallDutyPolicySchedule", written)
                .map(|schedule| schedule["timezone"].clone())
        };
        for (sent, stored) in [
            (json!("Europe/Berlin"), json!("Europe/Berlin")),
            (json!(" Europe/Berlin\n"), json!("Europe/Berlin")),
            // Another case is another spelling of the same zone.
            (json!("america/new_york"), json!("america/new_york")),
            (json!("US/Eastern"), json!("US/Eastern")),
            (json!("UTC"), json!("UTC")),
            (json!("  "), json!("")),
            (Value::Null, Value::Null),
        ] {
            assert_eq!(schedule(sent.clone()), Ok(stored), "{sent}");
        }
        for (sent, typed) in [
            (json!("Berlin"), "Berlin"),
            (json!("CET+1"), "CET+1"),
            (json!("Nope/Zone"), "Nope/Zone"),
            (json!(1), "1"),
        ] {
            let refusal = format!("\"{typed}\" is not a time zone. Use an IANA time zone, such as Europe/London or America/New_York.");
            assert_eq!(schedule(sent), Err(refusal));
        }
    }

    #[test]
    fn an_acknowledged_page_comes_again_after_five_minutes_to_a_day() {
        let after = |minutes: Value| refusal(json!({ "acknowledgementTimeoutInMinutes": minutes }));
        for minutes in [json!(5), json!("30"), json!(1_440), Value::Null] {
            assert_eq!(after(minutes.clone()), "", "{minutes}");
        }
        for minutes in [
            json!(0),
            json!(4),
            json!(1_441),
            json!(7.5),
            json!(""),
            json!(true),
        ] {
            assert_eq!(
                after(minutes.clone()),
                "The acknowledgement timeout is a whole number of minutes from 5 to 1440 (24 hours), or null to turn it off.",
                "{minutes}"
            );
        }
    }
}
