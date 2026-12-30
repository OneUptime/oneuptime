//! When a destination was turned off. What arrived then is not for it: it is neither sent nor
//! counted as missed, however long that was.
//!
//! The update that turns a destination off or on notes it in its last result ([`noted_sql`]), so
//! what it still had to send from before goes out once it is on again. A run leaves out each of
//! these times as it comes to it, and keeps in the result those it has not come to.

use crate::security_arrivals::iso;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Map, Value};

/// A time in which a destination was off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
struct OffTime {
    from: DateTime<Utc>,
    to: DateTime<Utc>,
}

/// The times in which a destination was off that its runs have not passed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct TurnedOff(Vec<OffTime>);

impl TurnedOff {
    /// Takes them out of a destination's last result, whose other parts are its runs' own.
    pub(super) fn take(last_send_result: &mut Map<String, Value>) -> Self {
        let noted = last_send_result.remove("turnedOff");
        let times = noted.as_ref().and_then(Value::as_array);
        let times = times.into_iter().flatten();
        Self(
            times
                .filter_map(|time| OffTime::deserialize(time).ok())
                .collect(),
        )
    }

    /// When the destination was turned on again, where it was off at `at`.
    pub(super) fn on_again(&self, at: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let off = self.0.iter().filter(|off| off.from <= at && at < off.to);
        off.map(|off| off.to).max()
    }

    /// When it was turned off next after `at`.
    pub(super) fn next_after(&self, at: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let later = self.0.iter().map(|off| off.from).filter(|from| *from > at);
        later.min()
    }
}

/// What an update that sets `isEnabled` to `is_on` writes into `lastSendResult`: when it turned
/// the destination off, or on again. A row whose switch it does not turn keeps what it has, and
/// so does the rest of the result, which a run may be writing meanwhile. The last hundred times
/// are kept.
pub(crate) fn noted_sql(is_on: bool, now: DateTime<Utc>) -> String {
    let now = iso(now);
    let (stands_so, time) = if is_on {
        // A destination that was turned off without a note was on for its last run.
        let since = r#"COALESCE(
            jsonb_path_query_first("lastSendResult", '$.turnedOff[*] ? (!exists (@.to)).from'),
            to_jsonb(COALESCE("lastAttemptAt", "createdAt")))"#;
        (
            r#""isEnabled""#,
            format!("jsonb_build_object('from', {since}, 'to', '{now}')"),
        )
    } else {
        (
            r#"NOT "isEnabled""#,
            format!("jsonb_build_object('from', '{now}')"),
        )
    };
    format!(
        r#"CASE WHEN {stands_so} THEN "lastSendResult" ELSE
            COALESCE("lastSendResult", '{{}}') || jsonb_build_object('turnedOff',
                jsonb_path_query_array(COALESCE("lastSendResult", '{{}}'),
                    '$.turnedOff[last - 98 to last] ? (exists (@.to))') || {time})
            END"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;
    use serde_json::json;

    fn at(minutes: i64) -> DateTime<Utc> {
        DateTime::<Utc>::UNIX_EPOCH + TimeDelta::days(20_000) + TimeDelta::minutes(minutes)
    }

    #[test]
    fn a_destination_goes_on_from_when_it_was_turned_on_again() {
        let mut result = Map::from_iter([
            ("sent".to_string(), json!(3)),
            (
                "turnedOff".to_string(),
                json!([
                    { "from": iso(at(10)), "to": iso(at(20)) },
                    { "from": iso(at(30)), "to": iso(at(40)) },
                    // On again, as an older version of OneUptime did it.
                    { "from": iso(at(50)) },
                ]),
            ),
        ]);
        let turned_off = TurnedOff::take(&mut result);
        assert_eq!(result, Map::from_iter([("sent".to_string(), json!(3))]));
        for (minute, on_again, next) in [
            (0, None, Some(10)),
            (10, Some(20), Some(30)),
            (19, Some(20), Some(30)),
            (20, None, Some(30)),
            (35, Some(40), None),
            (40, None, None),
            (60, None, None),
        ] {
            assert_eq!(
                (
                    turned_off.on_again(at(minute)),
                    turned_off.next_after(at(minute))
                ),
                (on_again.map(at), next.map(at)),
                "{minute}"
            );
        }
        assert_eq!(TurnedOff::take(&mut result), TurnedOff::default());
    }
}
