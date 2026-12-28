//! The time zone somebody picked a date and a time in, on a card of Microsoft Teams (Node's
//! `MicrosoftTeamsTimezone`).
//!
//! A card sends a bare "2026-10-01" and "14:00". It named the zone of whoever asked for it, and
//! that is the zone they are read in: in a channel somebody elsewhere may fill it in. A card that
//! named none is read in the zone of whoever sent it, else at the offset of their clock, else in
//! UTC. Not every Teams tells the zone.

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveTime, TimeDelta, TimeZone, Utc};
use ou_tz::Tz;
use serde_json::Value;

/// The zone the times of a card are in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CardZone {
    Named(Tz),
    /// Only today's distance from UTC is known: after a change to or from summer time it is an
    /// hour out.
    Offset(FixedOffset),
}

fn zone_named(name: Option<&Value>) -> Option<Tz> {
    name?.as_str()?.trim().parse().ok()
}

/// The zone Teams says the sender of an activity is in.
pub(crate) fn zone_of_sender(activity: &Value) -> Option<Tz> {
    let entities = activity.get("entities").and_then(Value::as_array);
    zone_named(activity.get("localTimezone")).or_else(|| {
        entities
            .into_iter()
            .flatten()
            .filter(|entity| entity.get("type").and_then(Value::as_str) == Some("clientInfo"))
            .find_map(|client| zone_named(client.get("timezone")))
    })
}

impl CardZone {
    /// Of a card that was sent with `activity`, and named the zone in `on_card`.
    pub(crate) fn of(activity: &Value, on_card: Option<&Value>) -> Self {
        if let Some(zone) = zone_named(on_card).or_else(|| zone_of_sender(activity)) {
            return Self::Named(zone);
        }
        let clock = activity.get("localTimestamp").and_then(Value::as_str);
        clock
            .and_then(|clock| DateTime::parse_from_rfc3339(clock.trim()).ok())
            .map_or(Self::Named(ou_tz::UTC), |clock| {
                Self::Offset(*clock.offset())
            })
    }

    /// "America/New_York", or "UTC+05:30".
    pub(crate) fn name(self) -> String {
        match self {
            Self::Named(zone) => zone.name().to_owned(),
            Self::Offset(offset) if offset.local_minus_utc() == 0 => "UTC".to_owned(),
            Self::Offset(offset) => format!("UTC{offset}"),
        }
    }

    /// The moment a date and a time mean, as a card sends them; none when either is no such.
    pub(crate) fn moment(self, date: &str, time: &str) -> Option<DateTime<Utc>> {
        let date = NaiveDate::parse_from_str(date.trim(), "%Y-%m-%d").ok()?;
        let time = time.trim();
        let time = NaiveTime::parse_from_str(time, "%H:%M")
            .or_else(|_| NaiveTime::parse_from_str(time, "%H:%M:%S"))
            .ok()?;
        let clock = date.and_time(time);
        match self {
            // A time the clocks jump over is as long after the jump as it was meant to be.
            Self::Named(zone) => zone
                .from_local_datetime(&clock)
                .earliest()
                .or_else(|| {
                    let after = clock.checked_add_signed(TimeDelta::hours(1))?;
                    zone.from_local_datetime(&after).earliest()
                })
                .map(|at| at.to_utc()),
            Self::Offset(offset) => offset
                .from_local_datetime(&clock)
                .single()
                .map(|at| at.to_utc()),
        }
    }

    /// A moment on the zone's clocks.
    fn written(self, at: DateTime<Utc>, format: &str) -> String {
        match self {
            Self::Named(zone) => at.with_timezone(&zone).format(format).to_string(),
            Self::Offset(offset) => at.with_timezone(&offset).format(format).to_string(),
        }
    }

    /// "Oct 1, 2026, 14:00 (America/New_York)"
    pub(crate) fn show(self, at: DateTime<Utc>) -> String {
        let clock = self.written(at, "%b %-d, %Y, %H:%M");
        format!("{clock} ({})", self.name())
    }

    /// The day and the time as the fields of a card hold them: "2026-10-01" and "14:00".
    pub(crate) fn day_and_time(self, at: DateTime<Utc>) -> (String, String) {
        (self.written(at, "%Y-%m-%d"), self.written(at, "%H:%M"))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_zone_is_the_cards_then_the_senders_then_their_clocks() {
        let new_york = json!("America/New_York");
        let told = json!({ "localTimezone": "Europe/Berlin" });
        let in_client = json!({
            "localTimezone": "Nowhere/At_All",
            "entities": [
                { "type": "mention", "timezone": "Asia/Tokyo" },
                { "type": "clientInfo", "timezone": "Asia/Kolkata" },
            ],
        });
        let by_clock = json!({ "localTimestamp": "2026-10-01T14:00:00.000+05:30" });
        for (activity, on_card, name) in [
            (&told, Some(&new_york), "America/New_York"),
            (&told, Some(&json!("x")), "Europe/Berlin"),
            (&told, None, "Europe/Berlin"),
            (&in_client, None, "Asia/Kolkata"),
            (&by_clock, None, "UTC+05:30"),
            (
                &json!({ "localTimestamp": "2026-10-01T14:00:00Z" }),
                None,
                "UTC",
            ),
            (
                &json!({ "localTimestamp": "2026-10-01T14:00:00" }),
                None,
                "UTC",
            ),
            (&json!({}), None, "UTC"),
        ] {
            assert_eq!(CardZone::of(activity, on_card).name(), name, "{activity}");
        }
    }

    #[test]
    fn a_time_is_read_and_shown_on_the_clocks_of_its_zone() {
        let new_york = CardZone::of(&json!({}), Some(&json!("America/New_York")));
        let half_past = CardZone::of(
            &json!({ "localTimestamp": "2026-10-01T14:00:00-03:30" }),
            None,
        );
        for (zone, date, time, utc) in [
            (new_york, "2026-10-01", "14:00", "2026-10-01T18:00:00Z"),
            (new_york, " 2026-12-01 ", "14:00:30", "2026-12-01T19:00:30Z"),
            // The clocks go from 02:00 to 03:00 that night, and back over 01:30 in November.
            (new_york, "2026-03-08", "02:30", "2026-03-08T07:30:00Z"),
            (new_york, "2026-11-01", "01:30", "2026-11-01T05:30:00Z"),
            (half_past, "2026-10-01", "14:00", "2026-10-01T17:30:00Z"),
        ] {
            let moment = zone.moment(date, time);
            assert_eq!(moment, utc.parse().ok(), "{date} {time}");
        }
        for (date, time) in [("2026-13-01", "14:00"), ("2026-10-01", "2 pm"), ("", "")] {
            assert_eq!(new_york.moment(date, time), None);
        }
        let shown = new_york.moment("2026-10-01", "14:00").map(|at| {
            (
                new_york.show(at),
                half_past.show(at),
                half_past.day_and_time(at),
            )
        });
        assert_eq!(
            shown,
            Some((
                "Oct 1, 2026, 14:00 (America/New_York)".to_owned(),
                "Oct 1, 2026, 14:30 (UTC-03:30)".to_owned(),
                ("2026-10-01".to_owned(), "14:30".to_owned())
            ))
        );
    }
}
