//! What session replay says about an account (`RumSignals.ts`): one signed-in user whose sessions
//! come from two countries less than an hour apart. No name or email is stored, only the key the
//! project's app identified the user by.

use super::flow::iso;
use super::{
    build_telemetry_security_event, SecurityTelemetrySignal, SecurityTelemetrySourceKind,
    TelemetrySecurityEventInput,
};
use crate::log_parsers::js::js_trim;
use crate::log_parsers::ocsf::OcsfSeverity;
use crate::normalized_event::NormalizedEvent;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

/// OCSF Authentication, the event's class.
pub const AUTHENTICATION_CLASS_UID: i32 = 3002;
/// Two countries further apart in time than this are a trip.
pub const RUM_COUNTRY_WINDOW_IN_MINUTES: i64 = 60;
/// The most sessions an event lists.
pub const MAX_RUM_SESSIONS_LISTED: usize = 10;

/// The attributes of the event (`RUM_ATTRIBUTES`).
pub mod rum_attributes {
    /// The key the app identified the user by.
    pub const USER_KEY: &str = "rum.identified_user_key";
    /// The countries.
    pub const COUNTRIES: &str = "rum.countries";
    /// The sessions.
    pub const SESSION_IDS: &str = "rum.session_ids";
    /// The RUM application.
    pub const APPLICATION_ID: &str = "rum.application_id";
    /// The browsers.
    pub const BROWSERS: &str = "rum.browsers";
}

/// A session, as the scan reads it (`RumScanSession`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RumScanSession {
    /// Its id.
    pub session_id: String,
    /// The application.
    pub rum_application_id: String,
    /// The country it came from, two letters.
    pub country_code: String,
    /// When it started.
    pub start_time: DateTime<Utc>,
    /// The browser.
    pub browser_name: String,
    /// The operating system.
    pub os_name: String,
}

/// One user's sessions (`RumUserCountriesRow`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RumUserCountriesRow {
    /// The key the app identified the user by.
    pub user_key: String,
    /// Their latest sessions.
    pub sessions: Vec<RumScanSession>,
}

fn country_of(session: &RumScanSession) -> Option<String> {
    let code = js_trim(&session.country_code).to_uppercase();

    (code.chars().count() == 2).then_some(code)
}

/// `readCountries`: the countries of the sessions, each once, in order.
pub fn read_countries(sessions: &[RumScanSession]) -> Vec<String> {
    let mut countries: Vec<String> = sessions.iter().filter_map(country_of).collect();
    countries.sort_unstable();
    countries.dedup();
    countries
}

/// Two sessions next to each other in time from different countries (`findClosestCountryChange`).
#[derive(Debug, Clone, PartialEq)]
pub struct CountryChange {
    /// The earlier.
    pub from: RumScanSession,
    /// The later.
    pub to: RumScanSession,
    /// The minutes between their starts.
    pub minutes: f64,
}

/// The closest two sessions from different countries, within the window.
pub fn find_closest_country_change(sessions: &[RumScanSession]) -> Option<CountryChange> {
    let mut ordered: Vec<(&RumScanSession, String)> = sessions
        .iter()
        .filter_map(|session| country_of(session).map(|code| (session, code)))
        .collect();
    ordered.sort_by_key(|(session, _)| session.start_time);
    let mut closest: Option<CountryChange> = None;

    for pair in ordered.windows(2) {
        let [(previous, from), (current, to)] = pair else {
            continue;
        };

        if from == to {
            continue;
        }

        let minutes =
            (current.start_time - previous.start_time).num_milliseconds() as f64 / 60_000.0;

        if minutes <= RUM_COUNTRY_WINDOW_IN_MINUTES as f64
            && closest
                .as_ref()
                .is_none_or(|closest| minutes < closest.minutes)
        {
            closest = Some(CountryChange {
                from: (*previous).clone(),
                to: (*current).clone(),
                minutes,
            });
        }
    }

    closest
}

/// `buildUserInTwoCountriesEvent`: once a user a day for the same countries.
pub fn build_user_in_two_countries_event(row: &RumUserCountriesRow) -> Option<NormalizedEvent> {
    let user_key = js_trim(&row.user_key);

    if user_key.is_empty() {
        return None;
    }

    let change = find_closest_country_change(&row.sessions)?;
    let countries = read_countries(&row.sessions);
    // The latest session, the first of those that started together.
    let latest = row.sessions.iter().reduce(|latest, session| {
        if session.start_time > latest.start_time {
            session
        } else {
            latest
        }
    })?;
    let minutes = change.minutes.round().max(1.0) as i64;
    let mut browsers: Vec<String> = Vec::new();

    for session in &row.sessions {
        let browser = [session.browser_name.as_str(), session.os_name.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" on ");

        if !browser.is_empty() && !browsers.contains(&browser) {
            browsers.push(browser);
        }
    }

    browsers.truncate(5);
    let session_ids: Vec<&str> = row
        .sessions
        .iter()
        .map(|session| session.session_id.as_str())
        .filter(|id| !id.is_empty())
        .take(MAX_RUM_SESSIONS_LISTED)
        .collect();
    let attributes: Map<String, Value> = [
        (rum_attributes::USER_KEY, user_key.to_owned()),
        (rum_attributes::COUNTRIES, countries.join(",")),
        (rum_attributes::SESSION_IDS, session_ids.join(",")),
        (
            rum_attributes::APPLICATION_ID,
            latest.rum_application_id.clone(),
        ),
        (rum_attributes::BROWSERS, browsers.join(", ")),
    ]
    .into_iter()
    .map(|(key, text)| (key.to_owned(), Value::String(text)))
    .collect();
    let day: String = iso(change.to.start_time).chars().take(10).collect();
    let signal = SecurityTelemetrySignal::UserInTwoCountries;
    let code = |session: &RumScanSession| js_trim(&session.country_code).to_uppercase();

    Some(build_telemetry_security_event(
        TelemetrySecurityEventInput {
            activity_name: "Logon".to_owned(),
            status_name: "Success".to_owned(),
            attributes,
            extra_observables: vec![user_key.to_owned()],
            session_id: latest.session_id.clone(),
            ..TelemetrySecurityEventInput::new(
                SecurityTelemetrySourceKind::RumSessions,
                signal,
                change.to.start_time,
                format!(
                    "rum:{}:{user_key}:{}:{day}",
                    signal.as_str(),
                    countries.join("-")
                ),
                AUTHENTICATION_CLASS_UID,
                OcsfSeverity::Medium,
                format!(
                    "One signed-in user used the app from {} and then {}, {minutes} {} apart",
                    code(&change.from),
                    code(&change.to),
                    if minutes == 1 { "minute" } else { "minutes" }
                ),
            )
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER_KEY: &str = "b1946ac92492d2347c6235b4d2611184";

    fn session(id: &str, country: &str, start: &str, browser: &str, os: &str) -> RumScanSession {
        RumScanSession {
            session_id: id.to_owned(),
            rum_application_id: "0192f1a0-0000-7000-8000-00000000b001".to_owned(),
            country_code: country.to_owned(),
            start_time: DateTime::parse_from_rfc3339(start)
                .map(|at| at.with_timezone(&Utc))
                .unwrap_or_default(),
            browser_name: browser.to_owned(),
            os_name: os.to_owned(),
        }
    }

    fn event_of(sessions: Vec<RumScanSession>) -> Option<NormalizedEvent> {
        build_user_in_two_countries_event(&RumUserCountriesRow {
            user_key: USER_KEY.to_owned(),
            sessions,
        })
    }

    #[test]
    fn two_sessions_in_different_countries_less_than_an_hour_apart_are_one_event() {
        let Some(event) = event_of(vec![
            session("s1", "us", "2026-10-27T10:00:00Z", "Chrome", "macOS"),
            session("s2", "RU", "2026-10-27T10:20:00Z", "Firefox", "Linux"),
        ]) else {
            unreachable!("no event");
        };
        assert_eq!(
            event.message,
            "One signed-in user used the app from US and then RU, 20 minutes apart"
        );
        assert_eq!(event.class_name, "Authentication");
        assert_eq!(event.severity_name, "Medium");
        assert_eq!(event.product_name, "OneUptime Session Replay");
        for (key, text) in [
            (rum_attributes::COUNTRIES, "RU,US"),
            (rum_attributes::SESSION_IDS, "s1,s2"),
            (rum_attributes::USER_KEY, USER_KEY),
            (
                rum_attributes::BROWSERS,
                "Chrome on macOS, Firefox on Linux",
            ),
        ] {
            assert_eq!(
                event.attributes.get(key).and_then(Value::as_str),
                Some(text)
            );
        }
        assert_eq!(event.session_id.as_deref(), Some("s2"));
        assert_eq!(
            event.event_uid,
            format!("rum:user-in-two-countries:{USER_KEY}:RU-US:2026-10-27")
        );
        // The key alone: no name is ever stored.
        assert_eq!(event.principal_user, "");
        assert!(event.observables.contains(&USER_KEY.to_owned()));
    }

    #[test]
    fn a_trip_one_country_or_no_key_is_no_event() {
        assert!(event_of(vec![
            session("s1", "US", "2026-10-27T08:00:00Z", "", ""),
            session("s2", "GB", "2026-10-27T09:01:00Z", "", ""),
        ])
        .is_none());
        assert!(event_of(vec![
            session("s1", "US", "2026-10-27T08:00:00Z", "", ""),
            session("s2", "us", "2026-10-27T08:05:00Z", "", ""),
        ])
        .is_none());
        assert!(build_user_in_two_countries_event(&RumUserCountriesRow {
            user_key: " ".to_owned(),
            sessions: vec![
                session("s1", "US", "2026-10-27T08:00:00Z", "", ""),
                session("s2", "RU", "2026-10-27T08:05:00Z", "", ""),
            ],
        })
        .is_none());
    }

    #[test]
    fn the_closest_change_of_country_is_the_one_said() {
        let change = find_closest_country_change(&[
            session("a", "US", "2026-10-27T08:00:00Z", "", ""),
            session("b", "DE", "2026-10-27T08:50:00Z", "", ""),
            session("c", "US", "2026-10-27T08:55:00Z", "", ""),
            session("d", "unknown", "2026-10-27T08:56:00Z", "", ""),
        ]);
        assert_eq!(
            change.map(|c| (c.from.session_id, c.to.session_id, c.minutes)),
            Some(("b".to_owned(), "c".to_owned(), 5.0))
        );
    }
}
