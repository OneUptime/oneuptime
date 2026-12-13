//! How long a sign-in may last, asked on every request as Node's `UserMiddleware` asks it
//! (`getSessionLengthEndReason`): by `ou-auth`'s rules (`ou_auth::session_length`), from what the
//! access token says of its session, against the lengths the server's `SessionLengthSource`
//! gives (the source the identity routes read too).

use chrono::{DateTime, Utc};
use ou_auth::session_length::{session_end, SessionEndReason, SessionFacts, SessionLengths};

/// The furthest a JavaScript `Date` reaches either side of the epoch, in milliseconds.
const MAX_JS_DATE_MS: f64 = 8.64e15;

/// `new Date(ms)`: whole milliseconds, toward zero; `None` for an Invalid Date (not a number, or
/// past what a `Date` holds). A time a `Date` holds but `chrono` does not is `chrono`'s first or
/// last: no session end falls between it and now either way.
fn js_date(ms: f64) -> Option<DateTime<Utc>> {
    if ms.is_nan() || ms.abs() > MAX_JS_DATE_MS {
        return None;
    }
    let whole = ms.trunc() as i64;
    Some(
        DateTime::from_timestamp_millis(whole).unwrap_or(if whole < 0 {
            DateTime::<Utc>::MIN_UTC
        } else {
            DateTime::<Utc>::MAX_UTC
        }),
    )
}

/// `getSessionEndReachedBy`, from what an access token says of its session: when it signed in,
/// when its person was last active (when it signed in, if the token does not say), and whether
/// it is an SSO sign-in (one that is not a global login). Why the session has ended by `now_ms`,
/// or `None` while it has not.
///
/// As in Node, a time that is an Invalid Date ends nothing: a last activity that is one never
/// ends the session, and a sign-in that is one ends it by no length (`NaN <= idleEndsAtMs` is
/// false), only by its idle timeout.
pub fn session_end_reached_by(
    signed_in_at_ms: f64,
    last_active_at_ms: Option<f64>,
    is_global_login: bool,
    lengths: Option<&SessionLengths>,
    now_ms: i64,
) -> Option<SessionEndReason> {
    let last_active_at = js_date(last_active_at_ms.unwrap_or(signed_in_at_ms))?;
    let signed_in_at = js_date(signed_in_at_ms).unwrap_or(DateTime::<Utc>::MAX_UTC);
    let facts = SessionFacts {
        signed_in_at,
        last_active_at,
        is_sso_sign_in: !is_global_login,
    };
    let (ends_at, reason) = session_end(&facts, lengths);
    (ends_at.timestamp_millis() <= now_ms).then_some(reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_auth::session_length::SessionLengthRule;
    use serde_json::Value;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const MINUTE_MS: f64 = 60_000.0;

    fn rule_of(rule: &Value) -> SessionLengthRule {
        SessionLengthRule {
            length_in_minutes: rule["lengthInMinutes"].as_i64(),
            idle_timeout_in_minutes: rule["idleTimeoutInMinutes"].as_i64(),
        }
    }

    /// Node's own name for a reason (`SessionEndReason`).
    fn node_name(reason: Option<SessionEndReason>) -> Value {
        match reason {
            Some(SessionEndReason::LengthReached) => Value::from("length-reached"),
            Some(SessionEndReason::Inactive) => Value::from("inactive"),
            None => Value::Null,
        }
    }

    /// `getSessionEndReachedBy` over the times and lengths Node's run asked it of.
    #[test]
    fn sessions_end_when_and_why_node_ends_them() -> TestResult {
        let answers: Value = serde_json::from_str(&std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/node_answers.json"
        ))?)?;
        let now_ms = answers["now"].as_i64().ok_or("no time")?;
        let cases = answers["sessionEnds"].as_array().ok_or("no cases")?;
        assert_eq!(cases.len(), 96);
        for case in cases {
            let lengths = SessionLengths {
                standard: rule_of(&case["lengths"]["standard"]),
                sso: rule_of(&case["lengths"]["sso"]),
            };
            let reason = session_end_reached_by(
                case["signedInAtMs"].as_f64().ok_or("signed in")?,
                case["lastActiveAtMs"].as_f64(),
                case["isGlobalLogin"].as_bool().ok_or("kind")?,
                Some(&lengths),
                now_ms,
            );
            assert_eq!(node_name(reason), case["node"], "{case}");
        }
        Ok(())
    }

    /// Times JavaScript holds as an Invalid Date, or `chrono` cannot hold, end what Node ends.
    #[test]
    fn times_past_what_a_date_holds_end_what_they_end_in_node() {
        let now_ms = 1_796_083_200_000_i64;
        let now = now_ms as f64;
        let lengths = SessionLengths {
            standard: SessionLengthRule {
                length_in_minutes: Some(60),
                idle_timeout_in_minutes: Some(30),
            },
            sso: SessionLengthRule::default(),
        };
        let ended = |signed_in: f64, last_active: Option<f64>| {
            session_end_reached_by(signed_in, last_active, true, Some(&lengths), now_ms)
        };
        // A last activity that is an Invalid Date never ends the session.
        for invalid in [f64::NAN, f64::INFINITY, 8.7e15, -8.7e15] {
            assert_eq!(ended(now - 120.0 * MINUTE_MS, Some(invalid)), None);
            assert_eq!(ended(invalid, None), None);
        }
        // A sign-in that is one ends it by no length, only by its idle timeout.
        assert_eq!(
            ended(f64::NAN, Some(now - 31.0 * MINUTE_MS)),
            Some(SessionEndReason::Inactive)
        );
        assert_eq!(ended(f64::NAN, Some(now - 29.0 * MINUTE_MS)), None);
        // A time a Date holds but chrono does not: far ahead, it ends nothing; far behind, it
        // has ended the session.
        assert_eq!(
            ended(8.5e15, Some(now - 31.0 * MINUTE_MS)),
            Some(SessionEndReason::Inactive)
        );
        assert_eq!(ended(now - 59.0 * MINUTE_MS, Some(8.5e15)), None);
        assert_eq!(
            ended(now - 61.0 * MINUTE_MS, Some(8.5e15)),
            Some(SessionEndReason::LengthReached)
        );
        assert_eq!(
            ended(-8.5e15, Some(now)),
            Some(SessionEndReason::LengthReached)
        );
        assert_eq!(ended(now, Some(-8.5e15)), Some(SessionEndReason::Inactive));
        // Milliseconds are whole, toward zero, as a Date keeps them.
        assert_eq!(
            ended(now - 60.0 * MINUTE_MS + 0.6, Some(now)),
            Some(SessionEndReason::LengthReached)
        );
        assert_eq!(ended(now - 60.0 * MINUTE_MS + 1.0, Some(now)), None);
    }
}
