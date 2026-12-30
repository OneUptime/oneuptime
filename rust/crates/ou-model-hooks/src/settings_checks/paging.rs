//! How often an on-call policy starts again when nobody answers, and how long an acknowledged
//! page is left alone.

use super::{bad, number, whole, SettingsChecks, Together};
use ou_db_pg::{DbError, PgRow};
use serde_json::Value;

pub(super) const CHECKS: &[SettingsChecks] =
    &[SettingsChecks::of("OnCallDutyPolicy", on_call_policy)
        .and_together(&[ON_CALL_POLICY_REPEAT])];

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
