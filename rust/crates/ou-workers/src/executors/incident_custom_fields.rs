//! AN INCIDENT'S CUSTOM FIELDS IN WHAT A STATUS PAGE'S SUBSCRIBERS ARE SENT (Node's
//! `IncidentTemplateVariableBuilder` and `CustomFieldValueFormat`).
//!
//! The fields are read once for every page and reader, and written for each page: a date and
//! time reads in the page's time zones, and a page's own template in the page's language.
//! OneUptime's own messages carry the fields marked to be included in them, in the order the
//! project lists them; a page's own template places any field by its Template Variable.
//!
//! A Date - a calendar day with no time of day - is stored as the midnight of the day picked, on
//! its author's own clock, as a UTC instant: 27 Sep picked in Berlin is
//! "2026-09-26T22:00:00.000Z". Whose clock that was is not stored, so it is read as the nearest
//! plausible midnight ([`calendar_date`]): the day picked anywhere from UTC-10:59 to UTC+13, and
//! the same day whoever reads it.

use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use ou_i18n::ServerTranslator;
use ou_markdown::email::render_email_markdown;
use ou_markdown::escape::safe_html_escape;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::node_dates::dates_in_timezones_in_language;

/// What a Date's instant is moved by before its UTC day is read (`PICKED_DAY_SHIFT_MS`).
const PICKED_DAY_SHIFT_HOURS: i64 = 13;

/// One custom field of an incident (`PreparedCustomField`).
#[derive(Debug, Clone, Default)]
pub(crate) struct IncidentCustomField {
    /// The field's name, as the project wrote it.
    pub(crate) name: String,
    /// Its Template Variable: what a template places it by, and a webhook carries it under.
    pub(crate) variable_key: Option<String>,
    /// Its type (`CustomFieldType`: "DateTime"), when the project still has the field.
    pub(crate) field_type: Option<String>,
    /// Marked Include in Subscriber Notifications: OneUptime's own messages carry it.
    pub(crate) is_included: bool,
    /// What the incident holds for it, as stored.
    pub(crate) value: Option<Value>,
}

/// An incident's custom fields, in the order its project lists them.
#[derive(Debug, Clone, Default)]
pub(crate) struct IncidentCustomFields(pub(crate) Vec<IncidentCustomField>);

/// The fields for a page's own templates, by what each is placed by: as plain text, and as HTML.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct CustomFieldTemplateValues {
    pub(crate) plain_by_key: Map<String, Value>,
    pub(crate) html_by_key: Map<String, Value>,
}

impl IncidentCustomFields {
    /// The incident's fields: each of its project's, and what it holds (`stored`, its
    /// `customFields`) for a field the project no longer has, by its name.
    ///
    /// # Errors
    ///
    /// When the project's fields cannot be read.
    pub(crate) async fn load(
        pool: &PgPool,
        project_id: Uuid,
        stored: Option<&Value>,
    ) -> Result<Self, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "name", "variableKey", "customFieldType",
                      COALESCE("includeInSubscriberNotifications", FALSE) AS "includeInSub"
               FROM "IncidentCustomField"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "sortOrder" ASC NULLS LAST, "createdAt" ASC, "_id" ASC"#,
        )
        .bind(project_id)
        .fetch_all(pool)
        .await?;
        let stored = stored.and_then(Value::as_object);
        let mut fields = Vec::with_capacity(rows.len());
        for (name, value) in stored.into_iter().flatten() {
            fields.push(IncidentCustomField {
                name: name.clone(),
                value: Some(value.clone()),
                ..IncidentCustomField::default()
            });
        }
        for row in rows {
            let name: String = row.try_get("name").unwrap_or_default();
            let key: Option<String> = row.try_get("variableKey").ok().flatten();
            let key = key.map(|key| key.trim().to_string());
            let key = key.filter(|key| !key.is_empty());
            let value = stored.and_then(|stored| {
                let by_key = || key.as_ref().and_then(|key| stored.get(key));
                stored.get(&name).or_else(by_key)
            });
            fields.push(IncidentCustomField {
                variable_key: key,
                field_type: row.try_get("customFieldType").ok().flatten(),
                is_included: row.try_get("includeInSub").unwrap_or(false),
                value: value.cloned(),
                name,
            });
        }
        Ok(Self(fields))
    }

    /// The included fields that hold a value, each by its name, in English: Node writes them so
    /// for every reader of OneUptime's own messages.
    fn included(&self, timezones: &[String]) -> Vec<(&IncidentCustomField, WrittenValue)> {
        let english = ServerTranslator::for_reader(Some("en"));
        self.0
            .iter()
            .filter(|field| field.is_included)
            .filter_map(|field| Some((field, field.written(timezones, &english)?)))
            .collect()
    }

    /// The rows of OneUptime's own email (`Partials/IncidentCustomFieldRows.hbs`).
    pub(crate) fn email_rows(&self, timezones: &[String]) -> Vec<Value> {
        self.included(timezones)
            .into_iter()
            .map(|(field, written)| match written.html {
                Some(html) => json!({ "title": field.name, "renderedHtml": html }),
                None => json!({ "title": field.name, "plainText": written.plain }),
            })
            .collect()
    }

    /// The lines of OneUptime's own Slack and Teams messages, in Markdown
    /// (`customFieldsMarkdownLines`): a text of several lines starts on a line of its own.
    pub(crate) fn markdown_lines(&self, timezones: &[String]) -> Vec<String> {
        self.included(timezones)
            .into_iter()
            .map(|(field, written)| {
                let is_block = matches!(field.field_type.as_deref(), Some("Markdown" | "LongText"));
                let gap = if is_block { "\n" } else { " " };
                format!("**{}:**{gap}{}", field.name, written.plain)
            })
            .collect()
    }

    /// Every field for a page's own templates, its words and dates in `translator`'s language;
    /// empty for one that holds no value. A field the project has takes the place of what is
    /// stored under its name alone.
    pub(crate) fn template_values(
        &self,
        timezones: &[String],
        translator: &ServerTranslator,
    ) -> CustomFieldTemplateValues {
        let mut values = CustomFieldTemplateValues::default();
        for field in &self.0 {
            let key = field.variable_key.as_ref().unwrap_or(&field.name);
            if key.is_empty() {
                continue;
            }
            let written = field.written(timezones, translator).unwrap_or_default();
            let html = written
                .html
                .unwrap_or_else(|| safe_html_escape(&written.plain));
            values
                .plain_by_key
                .insert(key.clone(), json!(written.plain));
            values.html_by_key.insert(key.clone(), json!(html));
        }
        values
    }

    /// The included fields for a subscriber's webhook, by Template Variable
    /// (`getWebhookCustomFields`): each one's name, type and value as stored, `null` when it
    /// holds none, so an integration reads typed values under keys that survive a rename.
    pub(crate) fn webhook_fields(&self) -> Map<String, Value> {
        self.0
            .iter()
            .filter(|field| field.is_included)
            .filter_map(|field| {
                let value = field.value.as_ref().filter(|value| !is_empty(value));
                let carried = json!({
                    "name": field.name,
                    "type": field.field_type,
                    "value": value,
                });
                Some((field.variable_key.clone()?, carried))
            })
            .collect()
    }
}

/// A field's value in words: as plain text, and as HTML where that is more than the text
/// escaped (`FormattedCustomFieldValue`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct WrittenValue {
    plain: String,
    html: Option<String>,
}

impl IncidentCustomField {
    /// The field's value (`formatValue`): its Yes or No and its dates in `translator`'s
    /// language, a date and time in each of the page's `timezones`. `None` for no value.
    fn written(&self, timezones: &[String], translator: &ServerTranslator) -> Option<WrittenValue> {
        let value = self.value.as_ref().filter(|value| !is_empty(value))?;
        let plain = text(value);
        Some(match self.field_type.as_deref().unwrap_or_default() {
            "Markdown" => WrittenValue {
                html: Some(render_email_markdown(&plain)),
                plain,
            },
            "LongText" => {
                let escaped = safe_html_escape(&plain).replace("\r\n", "\n");
                WrittenValue {
                    html: Some(escaped.replace(['\r', '\n'], "<br/>")),
                    plain,
                }
            }
            "Boolean" => WrittenValue {
                plain: yes_or_no(value).map_or(plain, |answer| translator.translate_text(answer)),
                html: None,
            },
            "Date" => WrittenValue {
                plain: calendar_date(value),
                html: None,
            },
            "DateTime" => match instant(value) {
                Some(at) => {
                    let dates = dates_on_page(at, timezones, translator.language());
                    WrittenValue {
                        plain: dates.join(", "),
                        html: Some(dates_in_html(&dates)),
                    }
                }
                None => WrittenValue { plain, html: None },
            },
            _ => WrittenValue { plain, html: None },
        })
    }
}

/// `at` in each of a page's `timezones`, or in Node's six when it chose none, as its subscribers
/// read it in `language`: "Dec 20, 2026, 2:00 AM UTC"
/// (`getDateAsFormattedArrayInMultipleTimezones`, always on a 12-hour clock).
pub(crate) fn dates_on_page(
    at: DateTime<Utc>,
    timezones: &[String],
    language: &str,
) -> Vec<String> {
    let zones: Vec<&str> = timezones.iter().map(String::as_str).collect();
    dates_in_timezones_in_language(at, &zones, true, language)
}

/// A date's lines in an email's HTML, one under the other.
pub(crate) fn dates_in_html(dates: &[String]) -> String {
    dates
        .iter()
        .map(|date| safe_html_escape(date))
        .collect::<Vec<_>>()
        .join("<br/>")
}

/// Whether a field holds nothing: `false` and `0` are answers (`isCustomFieldValueEmpty`).
fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Array(entries) => entries.is_empty(),
        _ => false,
    }
}

/// A value of no particular type as plain text (`customFieldValueToText`): a list joined with
/// commas, its empty entries left out; a file by its name, never its id; a number as JavaScript
/// writes one.
fn text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(answer) => answer.to_string(),
        Value::String(text) => text.clone(),
        Value::Number(number) => match number.as_f64() {
            Some(float) if number.is_f64() && float.fract() == 0.0 => format!("{float:.0}"),
            _ => number.to_string(),
        },
        Value::Array(entries) => entries
            .iter()
            .filter(|entry| !is_empty(entry))
            .map(text)
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(_) => file_name(value).unwrap_or_else(|| value.to_string()),
    }
}

/// The name of the file a File or Multiple files field holds, `None` for anything else
/// (`isCustomFieldFile`).
fn file_name(value: &Value) -> Option<String> {
    let id = value.get("fileId")?.as_str().filter(|id| !id.is_empty())?;
    let name = value.get("name")?.as_str()?.trim();
    Some(if name.is_empty() { id } else { name }.to_string())
}

/// Yes or No for a Boolean field's value, stored as `true` or `false`, or as that text by an
/// older form (`formatCustomFieldBoolean`).
fn yes_or_no(value: &Value) -> Option<&'static str> {
    match value {
        Value::Bool(answer) => Some(if *answer { "Yes" } else { "No" }),
        Value::String(text) if text == "true" => Some("Yes"),
        Value::String(text) if text == "false" => Some("No"),
        _ => None,
    }
}

/// The instant a Date or DateTime value holds (`customFieldValueToDate`); a time with no zone is
/// the server's, in UTC.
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

/// A Date value as the day that was picked, "2026-09-27" (`formatCustomFieldCalendarDate`): the
/// day it names, or the nearest plausible local midnight's. One that is no date reads as it is.
fn calendar_date(value: &Value) -> String {
    let named = value.as_str().map(str::trim).and_then(wall_clock);
    let picked = named.or_else(|| {
        instant(value)?
            .checked_add_signed(ChronoDuration::hours(PICKED_DAY_SHIFT_HOURS))
            .map(|day| day.naive_utc())
    });
    picked.map_or_else(|| text(value), |day| day.format("%Y-%m-%d").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_reads_in_words_as_node_reads_it() {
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
            (json!(false), Some("No")),
            (json!("true"), Some("Yes")),
            (json!("false"), Some("No")),
            (json!("maybe"), None),
            (json!(1), None),
        ] {
            assert_eq!(yes_or_no(&value), said, "{value}");
        }
    }

    #[test]
    fn a_date_reads_as_the_day_that_was_picked() {
        for (stored, day) in [
            // Stored as the day, or UTC midnight, by an API client.
            ("2026-09-27", "2026-09-27"),
            (" 2026-09-27 ", "2026-09-27"),
            ("2026-09-27T00:00:00.000Z", "2026-09-27"),
            // A time with no offset names its day wherever it is read.
            ("2026-09-27T00:00:00", "2026-09-27"),
            ("2026-09-27 23:30", "2026-09-27"),
            ("2026-09-27T00:00:00+02:00", "2026-09-27"),
            ("2026-09-27T00:00:00-04:00", "2026-09-27"),
            // As the date input stores the day picked east and west of UTC: in Berlin, New
            // York, Kolkata, Auckland in summer, and Honolulu.
            ("2026-09-26T22:00:00.000Z", "2026-09-27"),
            ("2026-09-27T04:00:00.000Z", "2026-09-27"),
            ("2026-09-26T18:30:00.000Z", "2026-09-27"),
            ("2026-09-26T11:00:00.000Z", "2026-09-27"),
            ("2026-09-27T10:00:00.000Z", "2026-09-27"),
            ("next week", "next week"),
            ("", ""),
        ] {
            assert_eq!(calendar_date(&json!(stored)), day, "{stored:?}");
        }
        assert_eq!(
            instant(&json!("2026-09-27T14:05:00.5Z")).map(|at| at.to_rfc3339()),
            Some("2026-09-27T14:05:00.500+00:00".to_string())
        );
        assert_eq!(instant(&json!("soon")), None);
        assert_eq!(instant(&json!(12)), None);
    }

    fn field(
        name: &str,
        key: Option<&str>,
        field_type: &str,
        value: Option<Value>,
    ) -> IncidentCustomField {
        IncidentCustomField {
            name: name.to_string(),
            variable_key: key.map(str::to_string),
            field_type: Some(field_type.to_string()),
            is_included: true,
            value,
        }
    }

    #[test]
    fn each_message_carries_the_fields_in_its_own_shape() {
        let mut fields = vec![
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
            // The project has no Template Variable for this one.
            field("Region", None, "Text", Some(json!("eu-west-1"))),
        ];
        fields.push(IncidentCustomField {
            is_included: false,
            ..field("Ticket", Some("ticket"), "Number", Some(json!(4711)))
        });
        let fields = IncidentCustomFields(fields);
        let zones = ["Asia/Tokyo".to_string(), "UTC".to_string()];

        // OneUptime's own email: the included ones with a value, in English.
        assert_eq!(
            fields.email_rows(&zones),
            [
                json!({ "title": "Next update", "renderedHtml": "Dec 20, 2026, 11:00 AM JST<br/>Dec 20, 2026, 2:00 AM UTC" }),
                json!({ "title": "Found on", "plainText": "2026-12-19" }),
                json!({ "title": "Data at risk", "plainText": "No" }),
                json!({ "title": "Impact", "renderedHtml": "Checkout &lt;EU&gt;<br/>and search" }),
                json!({ "title": "Region", "plainText": "eu-west-1" }),
            ]
        );
        assert_eq!(
            fields.markdown_lines(&zones),
            [
                "**Next update:** Dec 20, 2026, 11:00 AM JST, Dec 20, 2026, 2:00 AM UTC",
                "**Found on:** 2026-12-19",
                "**Data at risk:** No",
                "**Impact:**\nCheckout <EU>\r\nand search",
                "**Region:** eu-west-1",
            ]
        );

        // A page's own template, in German: every field, and nothing for one with no value.
        let german = ServerTranslator::for_reader(Some("de"));
        let values = fields.template_values(&zones, &german);
        let plain = |key: &str| values.plain_by_key.get(key).and_then(Value::as_str);
        assert_eq!(
            plain("nextUpdate"),
            Some("20. Dez. 2026, 11:00 AM JST, 20. Dez. 2026, 2:00 AM UTC")
        );
        assert_eq!(
            values.html_by_key["nextUpdate"],
            "20. Dez. 2026, 11:00 AM JST<br/>20. Dez. 2026, 2:00 AM UTC"
        );
        assert_eq!(plain("dataAtRisk"), Some("Nein"));
        assert_eq!(plain("cause"), Some(""));
        assert_eq!(plain("ticket"), Some("4711"));
        assert_eq!(plain("Region"), Some("eu-west-1"));

        // A webhook: the included ones by Template Variable, with their values as stored.
        let webhook = Value::Object(fields.webhook_fields());
        assert_eq!(
            webhook["nextUpdate"],
            json!({ "name": "Next update", "type": "DateTime", "value": "2026-12-20T02:00:00.000Z" })
        );
        assert_eq!(
            webhook["dataAtRisk"],
            json!({ "name": "Data at risk", "type": "Boolean", "value": false })
        );
        assert_eq!(
            webhook["cause"],
            json!({ "name": "Cause", "type": "Text", "value": null })
        );
        assert_eq!(webhook.as_object().map(Map::len), Some(5));
    }

    #[tokio::test]
    async fn live_pg_incident_custom_fields_load_reads_project_fields_and_fallbacks(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let pid_str = pid.to_string();
        crate::test_helpers::seed_row(
            &pool,
            &pid_str,
            "Project",
            json!({ "_id": pid, "name": "CF", "slug": "cf" }),
        )
        .await?;
        crate::test_helpers::seed_row(
            &pool,
            &pid_str,
            "IncidentCustomField",
            json!({
                "name": "Customer Impact",
                "variableKey": "customerImpact",
                "customFieldType": "Text",
                "includeInSubscriberNotifications": true
            }),
        )
        .await?;
        crate::test_helpers::seed_row(
            &pool,
            &pid_str,
            "IncidentCustomField",
            json!({
                "name": "Ticket",
                "variableKey": "  ",
                "customFieldType": "Number",
                "includeInSubscriberNotifications": false
            }),
        )
        .await?;
        let stored = json!({
            "customerImpact": "Degraded login",
            "LegacyField": "kept"
        });
        let loaded = IncidentCustomFields::load(&pool, pid, Some(&stored)).await?;
        let rows = loaded.email_rows(&["UTC".to_string()]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["title"], "Customer Impact");
        assert_eq!(rows[0]["plainText"], "Degraded login");
        Ok(())
    }
}
