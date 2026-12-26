//! What a question to product analytics asks, read from its request's body. What a read cannot
//! answer is refused in the words Node refused it in (`readEventRefFromBody` and its neighbours
//! in `TelemetryAPI.ts`): figures about something else would look like the answer.

use super::*;
use ou_config::js;
use ou_model_hooks::rum_questions::{self, FUNNEL_STEPS, MAX_SEGMENT_FILTERS};
use ou_model_hooks::rum_saved_views::problems;

const EVENT_KINDS: &[&str] = &["session", "page", "custom"];
/// What a page's sessions are counted by (`PRODUCT_ANALYTICS_DIMENSIONS`).
const DIMENSIONS: &[&str] = &[
    "deviceType",
    "browser",
    "operatingSystem",
    "country",
    "appVersion",
    "entryPage",
    "page",
];
const PEOPLE_FILTERS: &[&str] = &[
    "active",
    "new",
    "returning",
    "signed-in",
    "anonymous",
    "dormant",
    "all",
];
/// After how many days without a visit a person may count as dormant.
const DORMANT_AFTER_DAYS: [i64; 5] = [7, 14, 30, 60, 90];
const USUAL_DORMANT_AFTER_DAYS: i64 = 30;
/// The longest search text, in the UTF-16 code units its page counts.
const MAX_SEARCH_LENGTH: usize = 200;
/// How many rows a list may skip.
const MAX_OFFSET: u32 = 10_000;

fn refusal(message: impl Into<String>) -> AnalyticsApiError {
    AnalyticsApiError::BadData(message.into())
}

/// The value under `key`; `None` when the question leaves it out.
fn given<'a>(body: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    body.get(key).filter(|value| !value.is_null())
}

/// Which of `offered` the question names under `key`; `usual` when it leaves it out.
fn one_of(
    body: &Map<String, Value>,
    key: &str,
    offered: &'static [&'static str],
    usual: Option<&'static str>,
) -> Result<&'static str, AnalyticsApiError> {
    let named = match given(body, key) {
        None => usual,
        Some(asked) => offered
            .iter()
            .copied()
            .find(|offered| asked.as_str() == Some(*offered)),
    };
    named.ok_or_else(|| refusal(format!("{key} must be one of {}.", offered.join(", "))))
}

/// An event under `value`, called `name` where it is none.
fn event_called(value: Option<&Value>, name: &str) -> Result<EventRef, AnalyticsApiError> {
    EventRef::read(value).ok_or_else(|| {
        refusal(format!(
            "{name} must be an event: a kind ({}) and, for a page or a custom event, its name.",
            EVENT_KINDS.join(", ")
        ))
    })
}

/// The event the question names under `key`.
pub(super) fn event(body: &Map<String, Value>, key: &str) -> Result<EventRef, AnalyticsApiError> {
    event_called(body.get(key), key)
}

/// The kind of event asked for; every kind when none is named.
pub(super) fn event_kind(
    body: &Map<String, Value>,
) -> Result<Option<&'static str>, AnalyticsApiError> {
    given(body, "kind")
        .map(|_| one_of(body, "kind", EVENT_KINDS, None))
        .transpose()
}

/// The steps of a funnel.
pub(super) fn funnel_steps(body: &Map<String, Value>) -> Result<Vec<EventRef>, AnalyticsApiError> {
    let steps = body
        .get("steps")
        .and_then(Value::as_array)
        .filter(|steps| FUNNEL_STEPS.contains(&steps.len()))
        .ok_or_else(|| {
            refusal(format!(
                "steps must be a list of {} to {} events.",
                FUNNEL_STEPS.start(),
                FUNNEL_STEPS.end()
            ))
        })?;
    (1..)
        .zip(steps)
        .map(|(number, step)| event_called(Some(step), &format!("Step {number}")))
        .collect()
}

/// How long after its first step a person has to finish the funnel, in milliseconds.
pub(super) fn funnel_window(body: &Map<String, Value>) -> Result<i64, AnalyticsApiError> {
    rum_questions::funnel_window(body.get("windowMs")).ok_or_else(|| refusal(problems::WINDOW))
}

/// The period a retention table counts in.
pub(super) fn retention_period(
    body: &Map<String, Value>,
) -> Result<&'static str, AnalyticsApiError> {
    rum_questions::retention_period(body.get("period")).ok_or_else(|| refusal(problems::PERIOD))
}

/// What an event is broken down by.
pub(super) fn breakdown(body: &Map<String, Value>) -> Result<EventField, AnalyticsApiError> {
    EventField::read(body.get("breakdown")).ok_or_else(|| {
        refusal("breakdown must name a field, and a key for a property or a user property.")
    })
}

/// The filters of the segment asked about.
pub(super) fn segment(body: &Map<String, Value>) -> Result<Vec<SegmentFilter>, AnalyticsApiError> {
    let filters = match given(body, "filters") {
        None => return Ok(Vec::new()),
        Some(Value::Array(filters)) if filters.len() <= MAX_SEGMENT_FILTERS => filters,
        Some(_) => {
            return Err(refusal(format!(
                "filters must be a list of at most {MAX_SEGMENT_FILTERS} filters."
            )))
        }
    };
    filters
        .iter()
        .map(|filter| SegmentFilter::read(filter).ok_or_else(|| refusal(problems::FILTER)))
        .collect()
}

/// The time zone the days are counted in; UTC when none is named.
pub(super) fn time_zone(body: &Map<String, Value>) -> Result<String, AnalyticsApiError> {
    let Some(zone) = given(body, "timeZone") else {
        return Ok("UTC".to_string());
    };
    zone.as_str()
        .and_then(|zone| validate_and_canonicalize_timezone(zone).ok())
        .ok_or_else(|| refusal("timeZone must be an IANA time zone, such as Europe/Berlin."))
}

/// What the sessions are counted by.
pub(super) fn dimension(body: &Map<String, Value>) -> Result<&'static str, AnalyticsApiError> {
    one_of(body, "dimension", DIMENSIONS, None)
}

/// Whom a list of people holds: who came in the range when nothing is named.
pub(super) fn people_filter(body: &Map<String, Value>) -> Result<&'static str, AnalyticsApiError> {
    one_of(body, "filter", PEOPLE_FILTERS, Some("active"))
}

/// After how many days without a visit a person counts as dormant.
pub(super) fn dormant_after_days(body: &Map<String, Value>) -> Result<i64, AnalyticsApiError> {
    let days = match given(body, "dormantAfterDays") {
        None => Some(USUAL_DORMANT_AFTER_DAYS),
        Some(asked) => DORMANT_AFTER_DAYS
            .into_iter()
            .find(|offered| asked.as_f64() == Some(*offered as f64)),
    };
    days.ok_or_else(|| {
        let offered = DORMANT_AFTER_DAYS.map(|days| days.to_string());
        refusal(format!(
            "dormantAfterDays must be one of {}.",
            offered.join(", ")
        ))
    })
}

/// How many rows the list skips.
pub(super) fn offset(body: &Map<String, Value>) -> Result<u32, AnalyticsApiError> {
    let Some(offset) = given(body, "offset") else {
        return Ok(0);
    };
    offset
        .as_f64()
        .filter(|offset| offset.fract() == 0.0 && (0.0..=f64::from(MAX_OFFSET)).contains(offset))
        .map(|offset| offset as u32)
        .ok_or_else(|| {
            refusal(format!(
                "offset must be a whole number between 0 and {MAX_OFFSET}"
            ))
        })
}

/// What the people are searched for; empty when they are not.
pub(super) fn people_search(body: &Map<String, Value>) -> Result<String, AnalyticsApiError> {
    match given(body, "search") {
        None => Ok(String::new()),
        Some(Value::String(text)) if js::utf16_len(text) <= MAX_SEARCH_LENGTH => {
            Ok(text.trim().to_string())
        }
        Some(_) => Err(refusal(format!(
            "search must be text of at most {MAX_SEARCH_LENGTH} characters."
        ))),
    }
}

/// The person a question is about.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Person {
    /// `u:` and a signed-in user's key, or `v:` and a visitor's id.
    pub(super) key: String,
    /// What stands behind the prefix.
    pub(super) id: String,
    /// Whether it is a signed-in user.
    pub(super) is_identified: bool,
}

/// The person under `personKey` (`isProductAnalyticsPersonKey`): any other shape can name nobody
/// the sessions hold.
pub(super) fn person(body: &Map<String, Value>) -> Result<Person, AnalyticsApiError> {
    let is_hex = |id: &str, length: usize| {
        id.len() == length && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    body.get("personKey")
        .and_then(Value::as_str)
        .and_then(|key| {
            let (is_identified, id, length) = match key.split_once(':')? {
                ("u", id) => (true, id, 64),
                ("v", id) => (false, id, 32),
                _ => return None,
            };
            is_hex(id, length).then(|| Person {
                key: key.to_string(),
                id: id.to_string(),
                is_identified,
            })
        })
        .ok_or_else(|| {
            refusal(
                "personKey must be u: and a 64-character user key, or v: and a 32-character visitor id.",
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    /// What a read says to `value`: its refusal, or what it read, as text.
    fn said<T: std::fmt::Debug>(read: Result<T, AnalyticsApiError>) -> String {
        match read {
            Ok(read) => format!("{read:?}"),
            Err(error) => error.to_string(),
        }
    }

    fn is_an_event(name: &str) -> String {
        format!("{name} must be an event: a kind (session, page, custom) and, for a page or a custom event, its name.")
    }

    #[test]
    fn a_question_without_a_proper_event_is_refused() {
        let read = |value: Value| said(event(&asked(json!({ "event": value })), "event"));
        let named = |kind: &'static str, name: &str| {
            format!(
                "{:?}",
                EventRef {
                    kind,
                    name: name.to_string()
                }
            )
        };
        assert_eq!(
            read(json!({ "kind": "session", "name": "x" })),
            named("session", "")
        );
        assert_eq!(
            read(json!({ "kind": "page", "name": "https://shop.example.com/cart?x=1" })),
            named("page", "/cart")
        );
        assert_eq!(
            read(json!({ "kind": "custom", "name": " checkout " })),
            named("custom", "checkout")
        );
        for wrong in [
            json!(null),
            json!("checkout"),
            json!({ "name": "checkout" }),
            json!({ "kind": "event", "name": "checkout" }),
            json!({ "kind": "custom" }),
            json!({ "kind": "custom", "name": "  " }),
            json!({ "kind": "page", "name": "" }),
        ] {
            assert_eq!(read(wrong.clone()), is_an_event("event"), "{wrong}");
        }
        assert_eq!(
            said(event(&asked(json!({})), "startEvent")),
            is_an_event("startEvent")
        );
    }

    #[test]
    fn a_funnel_needs_its_steps_and_a_window_the_page_offers() {
        let steps = |value: Value| said(funnel_steps(&asked(json!({ "steps": value }))));
        let start = json!({ "kind": "session" });
        for wrong in [
            json!(null),
            json!("a,b"),
            json!([start]),
            json!([start, start, start, start, start, start, start]),
        ] {
            assert_eq!(
                steps(wrong.clone()),
                "steps must be a list of 2 to 6 events.",
                "{wrong}"
            );
        }
        assert_eq!(steps(json!([start, "checkout"])), is_an_event("Step 2"));
        assert!(steps(json!([start, start])).starts_with('['));

        let window = |value: Value| said(funnel_window(&asked(json!({ "windowMs": value }))));
        assert_eq!(window(json!(null)), "86400000");
        assert_eq!(window(json!(3_600_000.0)), "3600000");
        for wrong in [json!(5), json!("86400000"), json!(true)] {
            assert_eq!(
                window(wrong),
                "windowMs must be one of 3600000, 86400000, 604800000, 1209600000, 2592000000."
            );
        }
    }

    #[test]
    fn what_a_question_may_choose_from_is_named_when_it_chooses_something_else() {
        let ask = |key: &str, value: Value| Map::from_iter([(key.to_string(), value)]);
        let nothing = Map::new();

        assert_eq!(said(retention_period(&nothing)), "\"week\"");
        assert_eq!(
            said(retention_period(&ask("period", json!("day")))),
            "\"day\""
        );
        assert_eq!(
            said(retention_period(&ask("period", json!("year")))),
            "period must be one of day, week, month."
        );

        assert_eq!(said(event_kind(&nothing)), "None");
        assert_eq!(
            said(event_kind(&ask("kind", json!("page")))),
            "Some(\"page\")"
        );
        assert_eq!(
            said(event_kind(&ask("kind", json!("event")))),
            "kind must be one of session, page, custom."
        );

        assert_eq!(said(people_filter(&nothing)), "\"active\"");
        assert_eq!(
            said(people_filter(&ask("filter", json!("dormant")))),
            "\"dormant\""
        );
        assert_eq!(
            said(people_filter(&ask("filter", json!("gone")))),
            "filter must be one of active, new, returning, signed-in, anonymous, dormant, all."
        );

        let dimensions = "dimension must be one of deviceType, browser, operatingSystem, country, appVersion, entryPage, page.";
        assert_eq!(said(dimension(&nothing)), dimensions);
        assert_eq!(
            said(dimension(&ask("dimension", json!("browserName")))),
            dimensions
        );
        assert_eq!(
            said(dimension(&ask("dimension", json!("entryPage")))),
            "\"entryPage\""
        );

        assert_eq!(said(dormant_after_days(&nothing)), "30");
        assert_eq!(
            said(dormant_after_days(&ask("dormantAfterDays", json!(90)))),
            "90"
        );
        for wrong in [json!(10), json!("30")] {
            assert_eq!(
                said(dormant_after_days(&ask("dormantAfterDays", wrong))),
                "dormantAfterDays must be one of 7, 14, 30, 60, 90."
            );
        }

        assert_eq!(said(offset(&nothing)), "0");
        assert_eq!(said(offset(&ask("offset", json!(10_000)))), "10000");
        for wrong in [json!(-1), json!(1.5), json!(10_001), json!("5")] {
            assert_eq!(
                said(offset(&ask("offset", wrong))),
                "offset must be a whole number between 0 and 10000"
            );
        }

        assert_eq!(said(time_zone(&nothing)), "\"UTC\"");
        assert_eq!(
            said(time_zone(&ask("timeZone", json!("Europe/Berlin")))),
            "\"Europe/Berlin\""
        );
        for wrong in [json!(""), json!("Mars/Base"), json!(2)] {
            assert_eq!(
                said(time_zone(&ask("timeZone", wrong))),
                "timeZone must be an IANA time zone, such as Europe/Berlin."
            );
        }
    }

    #[test]
    fn a_breakdown_and_a_segment_name_fields_the_events_have() {
        let by = |value: Value| said(breakdown(&asked(json!({ "breakdown": value }))));
        assert_eq!(by(json!({ "field": "country", "key": "x" })), "Country");
        assert_eq!(
            by(json!({ "field": "property", "key": " plan " })),
            "Property(\"plan\")"
        );
        for wrong in [
            json!(null),
            json!("page"),
            json!({ "field": "entryPage" }),
            json!({ "field": "property" }),
            json!({ "field": "userProperty", "key": " " }),
        ] {
            assert_eq!(
                by(wrong.clone()),
                "breakdown must name a field, and a key for a property or a user property.",
                "{wrong}"
            );
        }

        let filters = |value: Value| said(segment(&asked(json!({ "filters": value }))));
        let german = json!({ "field": "country", "value": "DE" });
        assert_eq!(filters(json!(null)), "[]");
        assert!(filters(json!([german])).contains("Country"));
        for wrong in [
            json!({ "field": "country", "value": "DE" }),
            json!([german, german, german, german, german, german]),
        ] {
            assert_eq!(
                filters(wrong),
                "filters must be a list of at most 5 filters."
            );
        }
        for wrong in [
            json!("DE"),
            json!({ "field": "country" }),
            json!({ "field": "planet", "value": "x" }),
            json!({ "field": "property", "value": "x" }),
        ] {
            assert_eq!(
                filters(json!([german, wrong])),
                "Each filter needs a field, a key for a property or a user property, and a value."
            );
        }
    }

    #[test]
    fn a_person_is_a_users_key_or_a_visitors_id() {
        let read = |key: Value| person(&asked(json!({ "personKey": key })));
        let (user, visitor) = ("ab".repeat(32), "0f".repeat(16));
        assert_eq!(
            read(json!(format!("u:{user}"))).ok(),
            Some(Person {
                key: format!("u:{user}"),
                id: user.clone(),
                is_identified: true
            })
        );
        assert_eq!(
            read(json!(format!("v:{visitor}")))
                .ok()
                .map(|person| (person.id, person.is_identified)),
            Some((visitor.clone(), false))
        );
        for wrong in [
            json!(null),
            json!(""),
            json!("user-1"),
            json!(user),
            json!(format!("u:{visitor}")),
            json!(format!("v:{user}")),
            json!(format!("u:{}", user.to_uppercase())),
            json!(format!(" u:{user}")),
        ] {
            assert_eq!(
                said(read(wrong.clone())),
                "personKey must be u: and a 64-character user key, or v: and a 32-character visitor id.",
                "{wrong}"
            );
        }
    }

    /// Issue #18799: the search box of the page takes 200 characters of any script, counted as
    /// JavaScript counts them.
    #[test]
    fn people_are_searched_for_with_what_the_box_lets_in() {
        let search = |text: Value| {
            let body = Map::from_iter([("search".to_string(), text)]);
            people_search(&body).ok()
        };
        for character in ["a", "\u{0436}", "\u{3042}"] {
            let longest = character.repeat(200);
            assert_eq!(search(json!(longest)), Some(longest));
            assert_eq!(search(json!(character.repeat(201))), None);
        }
        assert!(search(json!("\u{1f600}".repeat(100))).is_some());
        assert_eq!(search(json!("\u{1f600}".repeat(101))), None);
        assert_eq!(search(json!(" kim ")).as_deref(), Some("kim"));
        assert_eq!(search(Value::Null).as_deref(), Some(""));
        assert_eq!(search(json!(7)), None);
    }
}
