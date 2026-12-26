//! An incident's custom fields as its subscribers read them, written as the job that sends the
//! emails writes them (`ou-workers`, `executors/incident_custom_fields.rs` and `node_dates.rs`).
//!
//! OneUptime's own email carries the fields that are marked to be in it, in the order the
//! project lists them; a page's own template places any field by its Template Variable. A date
//! and time is written in each of the page's time zones, and in six when it chose none.
//!
//! A Date - a day with no time - is stored as the midnight of the day that was picked, on the
//! clock of whoever picked it, as a UTC instant. Whose clock that was is not stored, so it is
//! read as the nearest midnight it can have been: the day picked anywhere from UTC-10:59 to
//! UTC+13.

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use ou_db_pg::DbError;
use ou_i18n::dates::{write_date, write_digits, Clock, DateShape};
use ou_i18n::ServerTranslator;
use ou_markdown::escape::{escape_markdown_value, safe_html_escape};
use ou_tz::Tz;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::database;
use crate::subscriber_messages::{MessageValue, TemplateValues};

/// What a Date's instant is moved by before its UTC day is read.
const PICKED_DAY_SHIFT_HOURS: i64 = 13;

/// The time zones a date is written in for a page that chose none.
const DEFAULT_TIMEZONES: [&str; 6] = [
    "UTC",
    "Europe/London",
    "America/New_York",
    "America/Los_Angeles",
    "Asia/Kolkata",
    "Australia/Sydney",
];

const DEFINITIONS: &str = r#"SELECT "name", "variableKey", "customFieldType",
           COALESCE("includeInSubscriberNotifications", FALSE)
    FROM "IncidentCustomField"
    WHERE "projectId" = $1 AND "deletedAt" IS NULL
    ORDER BY "sortOrder" ASC NULLS LAST, "createdAt" ASC, "_id" ASC"#;

/// A row of [`DEFINITIONS`]: a field's name, its Template Variable, its type, and whether
/// OneUptime's own emails carry it.
type Definition = (Option<String>, Option<String>, Option<String>, bool);

/// One custom field of an incident.
#[derive(Debug, Clone, Default)]
struct CustomField {
    name: String,
    /// Its Template Variable: what a template places it by.
    variable_key: Option<String>,
    /// Its type, when the project still has the field ("DateTime").
    field_type: Option<String>,
    /// 'Include in Subscriber Notifications' is on.
    is_included: bool,
    /// What the incident holds for it, as stored.
    value: Option<Value>,
}

/// An incident's custom fields, in the order its project lists them.
#[derive(Debug, Clone, Default)]
pub(super) struct CustomFields(Vec<CustomField>);

impl CustomFields {
    /// What the incident holds (`stored`, its `customFields`), in the fields of its project.
    pub(super) async fn read(
        pool: &PgPool,
        project_id: Uuid,
        stored: &Map<String, Value>,
    ) -> Result<Self, DbError> {
        let definitions: Vec<Definition> = sqlx::query_as(DEFINITIONS)
            .bind(project_id)
            .fetch_all(pool)
            .await
            .map_err(database)?;
        Ok(Self::of(definitions, stored))
    }

    /// The fields of the project, each with what the incident holds for it, and by its name alone
    /// what it holds for a field the project no longer has. One that a template places by a second
    /// key is there under each of the two.
    fn of(definitions: Vec<Definition>, stored: &Map<String, Value>) -> Self {
        let by_name = stored.iter().map(|(name, value)| CustomField {
            name: name.clone(),
            value: Some(value.clone()),
            ..CustomField::default()
        });
        let defined: Vec<CustomField> = definitions
            .into_iter()
            .map(|(name, key, field_type, is_included)| {
                let name = name.unwrap_or_default();
                let key = key.map(|key| key.trim().to_owned());
                let key = key.filter(|key| !key.is_empty());
                let by_key = || key.as_ref().and_then(|key| stored.get(key));
                CustomField {
                    value: stored.get(&name).or_else(by_key).cloned(),
                    variable_key: key,
                    field_type,
                    is_included,
                    name,
                }
            })
            .collect();
        let by_second_key = under_second_keys(&defined);
        Self(by_name.chain(by_second_key).chain(defined).collect())
    }

    /// The rows of OneUptime's own email (`Partials/IncidentCustomFieldRows.hbs`): the included
    /// fields that hold a value, in English whatever the reader's language.
    pub(super) fn rows(&self, timezones: &[String]) -> Vec<Value> {
        let english = ServerTranslator::for_reader(Some("en"));
        self.0
            .iter()
            .filter(|field| field.is_included)
            .filter_map(|field| Some((field, field.written(timezones, &english)?)))
            .map(|(field, Written { value, is_rich })| {
                if is_rich {
                    json!({ "title": field.name, "renderedHtml": value.html })
                } else {
                    json!({ "title": field.name, "plainText": value.text })
                }
            })
            .collect()
    }

    /// Sets every field in the values of a page's own template, its words and dates in
    /// `translator`'s language; empty for one that holds no value. A field the project has takes
    /// the place of what is stored under its name alone.
    pub(super) fn set_in(
        &self,
        values: &mut TemplateValues,
        timezones: &[String],
        translator: &ServerTranslator,
    ) {
        for field in &self.0 {
            let key = field.variable_key.as_ref().unwrap_or(&field.name);
            if !key.is_empty() {
                let written = field.written(timezones, translator).unwrap_or_default();
                values.set_custom_field(key, written.value);
            }
        }
    }
}

/// Those of `fields` that a template places by a second key as well (`second_custom_field_keys`),
/// under that key: no message of OneUptime's own carries them so.
fn under_second_keys(fields: &[CustomField]) -> Vec<CustomField> {
    let second_keys = ou_db_pg::key_from_name::second_custom_field_keys(
        fields
            .iter()
            .filter_map(|field| Some((field.name.as_str(), field.variable_key.as_deref()?))),
    );
    fields
        .iter()
        .filter_map(|field| {
            let second_key = second_keys.get(field.variable_key.as_ref()?)?;
            Some(CustomField {
                variable_key: Some(second_key.clone()),
                is_included: false,
                ..field.clone()
            })
        })
        .collect()
}

/// A field's value in words.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Written {
    value: MessageValue,
    /// Its HTML is more than its text escaped.
    is_rich: bool,
}

impl Written {
    fn plain(text: &str) -> Self {
        Self {
            value: MessageValue::of_words(text),
            is_rich: false,
        }
    }

    fn rich(value: MessageValue) -> Self {
        Self {
            value,
            is_rich: true,
        }
    }
}

impl CustomField {
    /// The field's value, its Yes or No and its dates in `translator`'s language. None for a
    /// field that holds none.
    fn written(&self, timezones: &[String], translator: &ServerTranslator) -> Option<Written> {
        let value = self.value.as_ref().filter(|value| !is_empty(value))?;
        let plain = text(value);
        Some(match self.field_type.as_deref().unwrap_or_default() {
            "Markdown" => Written::rich(MessageValue::of_markdown(&plain)),
            "LongText" => {
                let escaped = safe_html_escape(&plain).replace("\r\n", "\n");
                Written::rich(MessageValue {
                    html: escaped.replace(['\r', '\n'], "<br/>"),
                    markdown: escape_markdown_value(&plain, true),
                    text: plain,
                })
            }
            "Boolean" => match yes_or_no(value) {
                Some(answer) => Written::plain(&translator.translate_text(answer)),
                None => Written::plain(&plain),
            },
            "Date" => Written::plain(&calendar_date(value)),
            "DateTime" => match instant(value) {
                Some(at) => {
                    let dates = dates_on_page(at, timezones, translator.language());
                    let lines: Vec<String> =
                        dates.iter().map(|date| safe_html_escape(date)).collect();
                    Written::rich(MessageValue {
                        html: lines.join("<br/>"),
                        ..MessageValue::of_words(&dates.join(", "))
                    })
                }
                None => Written::plain(&plain),
            },
            _ => Written::plain(&plain),
        })
    }
}

/// `at` in each of a page's `timezones`, in `language`: "Dec 20, 2026, 2:00 AM UTC".
fn dates_on_page(at: DateTime<Utc>, timezones: &[String], language: &str) -> Vec<String> {
    let chosen = timezones.iter().map(String::as_str);
    let zones: Vec<&str> = if timezones.is_empty() {
        DEFAULT_TIMEZONES.to_vec()
    } else {
        chosen.collect()
    };
    zones
        .into_iter()
        .map(|zone| date_in(at, zone.parse().unwrap_or(ou_tz::UTC), language))
        .collect()
}

/// `at` on the server's own clock, which is in UTC: "Nov 5, 2025, 5:14 AM UTC".
pub(super) fn server_date(at: DateTime<Utc>, language: &str) -> String {
    date_in(at, ou_tz::UTC, language)
}

/// `at` on the 12-hour clock of `zone`, in `language`, with the zone's name: its abbreviation
/// ("EST"), or its offset where it has none ("GMT+08").
fn date_in(at: DateTime<Utc>, zone: Tz, language: &str) -> String {
    let there = at.with_timezone(&zone);
    let shape = DateShape::day_and_time(Clock::TwelveHour);
    let date = write_date(there.naive_local(), shape, language);
    let abbreviation = there.format("%Z").to_string();
    let zone = if abbreviation.starts_with(['+', '-']) {
        write_digits(&format!("GMT{abbreviation}"), language)
    } else {
        write_digits(&abbreviation, language)
    };
    format!("{date} {zone}")
}

/// Whether a field holds nothing: `false` and `0` are answers.
fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Array(entries) => entries.is_empty(),
        _ => false,
    }
}

/// A value as plain text: a list joined with commas, its empty entries left out; a file by its
/// name; a number as JavaScript writes one.
fn text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(answer) => answer.to_string(),
        Value::String(text) => text.clone(),
        Value::Number(number) => match number.as_f64() {
            Some(float) if number.is_f64() && float.fract() == 0.0 => format!("{float:.0}"),
            _ => number.to_string(),
        },
        Value::Array(entries) => {
            let entries = entries.iter().filter(|entry| !is_empty(entry)).map(text);
            entries.collect::<Vec<_>>().join(", ")
        }
        Value::Object(_) => file_name(value).unwrap_or_else(|| value.to_string()),
    }
}

/// The name of a file that a field holds, by its id when it has none.
fn file_name(value: &Value) -> Option<String> {
    let id = value.get("fileId")?.as_str().filter(|id| !id.is_empty())?;
    let name = value.get("name")?.as_str()?.trim();
    Some(if name.is_empty() { id } else { name }.to_owned())
}

/// Yes or No for a Boolean field's value, stored as `true` or `false` or as that text.
fn yes_or_no(value: &Value) -> Option<&'static str> {
    match value {
        Value::Bool(answer) => Some(if *answer { "Yes" } else { "No" }),
        Value::String(text) if text == "true" => Some("Yes"),
        Value::String(text) if text == "false" => Some("No"),
        _ => None,
    }
}

/// The instant a Date or DateTime value holds; a time with no zone is the server's, in UTC.
fn instant(value: &Value) -> Option<DateTime<Utc>> {
    let text = value.as_str()?.trim();
    match DateTime::parse_from_rfc3339(text) {
        Ok(at) => Some(at.with_timezone(&Utc)),
        Err(_) => wall_clock(text).map(|at| at.and_utc()),
    }
}

/// A day, or a time on it, that names no time zone: "2026-09-27", "2026-09-27T23:30".
fn wall_clock(text: &str) -> Option<NaiveDateTime> {
    if let Ok(day) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        return Some(day.and_time(NaiveTime::MIN));
    }
    let text = text.replacen(' ', "T", 1);
    ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M"]
        .iter()
        .find_map(|format| NaiveDateTime::parse_from_str(&text, format).ok())
}

/// A Date value as the day that was picked, "2026-09-27". One that is no date reads as it is.
fn calendar_date(value: &Value) -> String {
    let named = value.as_str().map(str::trim).and_then(wall_clock);
    let picked = named.or_else(|| {
        instant(value)?
            .checked_add_signed(Duration::hours(PICKED_DAY_SHIFT_HOURS))
            .map(|day| day.naive_utc())
    });
    picked.map_or_else(|| text(value), |day| day.format("%Y-%m-%d").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The field was saved with a gap for every letter with an accent (#18683).
    #[test]
    fn a_template_places_a_field_by_its_key_and_by_the_one_its_name_gives() {
        let definition = |name: &str, key: &str| -> Definition {
            let kind = Some("Number".to_owned());
            (Some(name.to_owned()), Some(key.to_owned()), kind, true)
        };
        let definitions = vec![definition("Größe", "gr_e"), definition("Seats", "seats")];
        let stored = Map::from_iter([("Größe".to_owned(), json!(4))]);
        let fields = CustomFields::of(definitions, &stored);
        let zones = ["UTC".to_owned()];
        let mut values = TemplateValues::default();
        let english = ServerTranslator::for_reader(Some("en"));
        fields.set_in(&mut values, &zones, &english);
        let template = "{{incident.customFields.gr_e}} {{customFields.grosse}}";
        assert_eq!(values.in_text(template, ""), "4 4");
        // OneUptime's own email holds it once.
        assert_eq!(
            fields.rows(&zones),
            [json!({ "title": "Größe", "plainText": "4" })]
        );
    }

    #[test]
    fn a_value_is_put_in_words() {
        for (value, said) in [
            (json!(null), ""),
            (json!(""), ""),
            (json!("Site 03"), "Site 03"),
            (json!(0), "0"),
            (json!(12.5), "12.5"),
            (json!(3.0), "3"),
            (json!(false), "false"),
            (json!(["Site 03", "", null, "Site 07"]), "Site 03, Site 07"),
            (json!([]), ""),
            (json!({ "a": 1 }), r#"{"a":1}"#),
            (
                json!([{ "fileId": "5f8b", "name": "plan.pdf" }, { "fileId": "6a1c", "name": " " }]),
                "plan.pdf, 6a1c",
            ),
        ] {
            assert_eq!(text(&value), said, "{value}");
        }
        for (value, said) in [
            (json!(true), Some("Yes")),
            (json!("false"), Some("No")),
            (json!("maybe"), None),
            (json!(1), None),
        ] {
            assert_eq!(yes_or_no(&value), said, "{value}");
        }
    }

    #[test]
    fn a_date_is_the_day_that_was_picked() {
        for (stored, day) in [
            // Stored as the day, or as its midnight in UTC, by an API client.
            ("2026-09-27", "2026-09-27"),
            (" 2026-09-27 ", "2026-09-27"),
            ("2026-09-27T00:00:00.000Z", "2026-09-27"),
            ("2026-09-27 23:30", "2026-09-27"),
            ("2026-09-27T00:00:00-04:00", "2026-09-27"),
            // As the form stores the day picked in Berlin, New York, Kolkata, Auckland in summer
            // and Honolulu.
            ("2026-09-26T22:00:00.000Z", "2026-09-27"),
            ("2026-09-27T04:00:00.000Z", "2026-09-27"),
            ("2026-09-26T18:30:00.000Z", "2026-09-27"),
            ("2026-09-26T11:00:00.000Z", "2026-09-27"),
            ("2026-09-27T10:00:00.000Z", "2026-09-27"),
            ("next week", "next week"),
        ] {
            assert_eq!(calendar_date(&json!(stored)), day, "{stored:?}");
        }
    }

    #[test]
    fn a_moment_is_written_in_the_zones_and_the_language_of_a_page() {
        let at = instant(&json!("2025-11-05T13:04:00Z")).unwrap_or_default();
        let zones = ["Asia/Singapore", "Europe/Berlin"].map(str::to_owned);
        assert_eq!(
            dates_on_page(at, &zones, "en"),
            ["Nov 5, 2025, 9:04 PM GMT+08", "Nov 5, 2025, 2:04 PM CET"]
        );
        assert_eq!(
            dates_on_page(at, &[], "en"),
            [
                "Nov 5, 2025, 1:04 PM UTC",
                "Nov 5, 2025, 1:04 PM GMT",
                "Nov 5, 2025, 8:04 AM EST",
                "Nov 5, 2025, 5:04 AM PST",
                "Nov 5, 2025, 6:34 PM IST",
                "Nov 6, 2025, 12:04 AM AEDT",
            ]
        );
        assert_eq!(server_date(at, "de"), "5. Nov. 2025, 1:04 PM UTC");
    }

    #[test]
    fn each_email_carries_the_fields_in_its_own_shape() {
        let field =
            |name: &str, key: Option<&str>, field_type: &str, value: Option<Value>| CustomField {
                name: name.to_owned(),
                variable_key: key.map(str::to_owned),
                field_type: Some(field_type.to_owned()),
                is_included: true,
                value,
            };
        let fields = CustomFields(vec![
            // What the incident holds for a field the project no longer has.
            CustomField {
                name: "Old".to_owned(),
                value: Some(json!("<kept>")),
                ..CustomField::default()
            },
            field(
                "Next update",
                Some("nextUpdate"),
                "DateTime",
                Some(json!("2026-12-20T02:00:00.000Z")),
            ),
            field(
                "Found on",
                Some("foundOn"),
                "Date",
                Some(json!("2026-12-18T23:00:00.000Z")),
            ),
            field(
                "Data at risk",
                Some("dataAtRisk"),
                "Boolean",
                Some(json!(false)),
            ),
            field(
                "Impact",
                Some("impact"),
                "LongText",
                Some(json!("Checkout <EU>\r\nand search")),
            ),
            field("Cause", Some("cause"), "Text", None),
            CustomField {
                is_included: false,
                ..field("Ticket", None, "Number", Some(json!(4711)))
            },
        ]);
        let zones = ["Asia/Tokyo", "UTC"].map(str::to_owned);
        assert_eq!(
            fields.rows(&zones),
            [
                json!({ "title": "Next update", "renderedHtml": "Dec 20, 2026, 11:00 AM JST<br/>Dec 20, 2026, 2:00 AM UTC" }),
                json!({ "title": "Found on", "plainText": "2026-12-19" }),
                json!({ "title": "Data at risk", "plainText": "No" }),
                json!({ "title": "Impact", "renderedHtml": "Checkout &lt;EU&gt;<br/>and search" }),
            ]
        );

        let german = ServerTranslator::for_reader(Some("de"));
        let mut values = TemplateValues::default();
        fields.set_in(&mut values, &zones, &german);
        let next = "20. Dez. 2026, 11:00 AM JST, 20. Dez. 2026, 2:00 AM UTC";
        let next_in_lines = next.replacen("JST, ", "JST<br/>", 1);
        for (key, text, html) in [
            ("nextUpdate", next, next_in_lines.as_str()),
            ("foundOn", "2026-12-19", "2026-12-19"),
            ("dataAtRisk", "Nein", "Nein"),
            (
                "impact",
                "Checkout <EU>\r\nand search",
                "Checkout &lt;EU&gt;<br/>and search",
            ),
            ("cause", "", ""),
            ("Ticket", "4711", "4711"),
            ("Old", "<kept>", "&lt;kept&gt;"),
        ] {
            for template in [
                format!("{{{{customFields.{key}}}}}"),
                format!("{{{{incident.customFields.{key}}}}}"),
            ] {
                assert_eq!(values.in_text(&template, ""), text, "{key}");
                assert_eq!(values.in_email(&template, ""), html, "{key}");
            }
        }
    }
}
