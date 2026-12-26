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
use ou_markdown::escape::{
    escape_markdown_value, safe_html_escape, FeedMarkdown, MarkdownArg, MarkdownText,
};
use ou_notifications::subscriber_messages::{MessageValue, TemplateValues};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeSet;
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

impl IncidentCustomFields {
    /// The incident's fields: each of its project's, and what it holds (`stored`, its
    /// `customFields`) for a field the project no longer has, by its name. One that a template
    /// places by a second key is there under each of the two.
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
        let defined = rows.iter().map(|row| {
            let name: String = row.try_get("name").unwrap_or_default();
            let key: Option<String> = row.try_get("variableKey").ok().flatten();
            let key = key.map(|key| key.trim().to_string());
            let key = key.filter(|key| !key.is_empty());
            let value = stored.and_then(|stored| {
                let by_key = || key.as_ref().and_then(|key| stored.get(key));
                stored.get(&name).or_else(by_key)
            });
            IncidentCustomField {
                variable_key: key,
                field_type: row.try_get("customFieldType").ok().flatten(),
                is_included: row.try_get("includeInSub").unwrap_or(false),
                value: value.cloned(),
                name,
            }
        });
        let defined: Vec<IncidentCustomField> = defined.collect();
        fields.extend(under_second_keys(&defined));
        fields.extend(defined);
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
            .map(|(field, WrittenValue { value, is_rich })| {
                if is_rich {
                    json!({ "title": field.name, "renderedHtml": value.html })
                } else {
                    json!({ "title": field.name, "plainText": value.text })
                }
            })
            .collect()
    }

    /// The lines of OneUptime's own Slack and Teams messages, in Markdown
    /// (`customFieldsMarkdownLines`): a text of several lines starts on a line of its own. What
    /// is no Markdown reads as it was typed.
    pub(crate) fn markdown_lines(&self, timezones: &[String]) -> Vec<MarkdownText> {
        self.included(timezones)
            .into_iter()
            .map(|(field, WrittenValue { value, .. })| {
                match field.field_type.as_deref().unwrap_or_default() {
                    "Markdown" => named(
                        &field.name,
                        ":**\n",
                        &FeedMarkdown::as_markdown(&value.markdown),
                    ),
                    "LongText" => {
                        let text = value.text.replace("\r\n", "\n");
                        let lines: Vec<MarkdownArg<'_>> =
                            text.split(['\r', '\n']).map(MarkdownArg::from).collect();
                        named(&field.name, ":**\n", &FeedMarkdown::join(&lines, "\n"))
                    }
                    _ => {
                        let line = ["**", ":** ", ""];
                        FeedMarkdown::template(&line, &[(&field.name).into(), (&value.text).into()])
                    }
                }
            })
            .collect()
    }

    /// The values that went out, for the record's feed (`getSentCustomFieldsMarkdown`): of the
    /// fields OneUptime's own messages carry when one was sent, and of those the templates that
    /// were sent place, `placed`. Empty when no message said any.
    pub(crate) fn sent_markdown(
        &self,
        is_own_message_sent: bool,
        placed: &BTreeSet<String>,
    ) -> MarkdownText {
        let utc = ["UTC".to_owned()];
        let english = ServerTranslator::for_reader(Some("en"));
        let mut lines = Vec::new();
        let mut blocks = Vec::new();
        let mut told = BTreeSet::new();
        for field in &self.0 {
            let key = field.variable_key.as_ref();
            let is_sent = (is_own_message_sent && field.is_included)
                || key.is_some_and(|key| placed.contains(key));
            let Some(written) = field.written(&utc, &english).filter(|_| is_sent) else {
                continue;
            };
            if !told.insert(&field.name) {
                continue;
            }
            if field.field_type.as_deref() == Some("Markdown") {
                let text = FeedMarkdown::as_markdown(&written.value.markdown);
                blocks.push(named(&field.name, ":**\n\n", &text));
            } else {
                let line = ["**", ":** ", ""];
                let values = [field.name.as_str().into(), (&written.value.text).into()];
                lines.push(FeedMarkdown::template(&line, &values));
            }
        }
        if lines.is_empty() && blocks.is_empty() {
            return FeedMarkdown::as_markdown("");
        }
        let mut parts = vec![FeedMarkdown::as_markdown("**Custom fields sent:**")];
        if !lines.is_empty() {
            let lines: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::from).collect();
            parts.push(FeedMarkdown::bullet_list(&lines, None));
        }
        parts.extend(blocks);
        let parts: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::from).collect();
        FeedMarkdown::join(&parts, "\n\n")
    }

    /// Sets every field in the values of a page's own templates, its words and dates in
    /// `translator`'s language; empty for one that holds no value. A field the project has takes
    /// the place of what is stored under its name alone.
    pub(crate) fn set_in(
        &self,
        values: &mut TemplateValues,
        timezones: &[String],
        translator: &ServerTranslator,
    ) {
        for field in &self.0 {
            let key = field.key();
            if !key.is_empty() {
                let written = field.written(timezones, translator).unwrap_or_default();
                values.set_custom_field(key, written.value);
            }
        }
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

/// Those of `fields` that a template places by a second key as well (`second_custom_field_keys`),
/// under that key: no message of OneUptime's own and no webhook carries them so.
fn under_second_keys(fields: &[IncidentCustomField]) -> Vec<IncidentCustomField> {
    let second_keys = ou_db_pg::key_from_name::second_custom_field_keys(
        fields
            .iter()
            .filter_map(|field| Some((field.name.as_str(), field.variable_key.as_deref()?))),
    );
    fields
        .iter()
        .filter_map(|field| {
            let second_key = second_keys.get(field.variable_key.as_ref()?)?;
            Some(IncidentCustomField {
                variable_key: Some(second_key.clone()),
                is_included: false,
                ..field.clone()
            })
        })
        .collect()
}

/// "**name:** value": the field's name, which is plain text, before its value in Markdown.
fn named(name: &str, gap: &str, value: &MarkdownText) -> MarkdownText {
    FeedMarkdown::template(&["**", gap, ""], &[name.into(), value.into()])
}

/// A field's value in words (`FormattedCustomFieldValue`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct WrittenValue {
    value: MessageValue,
    /// Its HTML is more than its text escaped.
    is_rich: bool,
}

impl WrittenValue {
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

impl IncidentCustomField {
    /// What a page's own template places the field by.
    pub(crate) fn key(&self) -> &str {
        self.variable_key.as_ref().unwrap_or(&self.name)
    }

    /// The Markdown a Rich text field holds: the only values that can show a picture.
    pub(crate) fn rich_text(&self) -> Option<&str> {
        let is_rich = self.field_type.as_deref() == Some("Markdown");
        let text = self.value.as_ref()?.as_str()?;
        (is_rich && !text.is_empty()).then_some(text)
    }

    /// The field's value (`formatValue`): its Yes or No and its dates in `translator`'s
    /// language, a date and time in each of the page's `timezones`. `None` for no value.
    fn written(&self, timezones: &[String], translator: &ServerTranslator) -> Option<WrittenValue> {
        let value = self.value.as_ref().filter(|value| !is_empty(value))?;
        let plain = text(value);
        Some(match self.field_type.as_deref().unwrap_or_default() {
            "Markdown" => WrittenValue::rich(MessageValue::of_markdown(&plain)),
            "LongText" => {
                let escaped = safe_html_escape(&plain).replace("\r\n", "\n");
                WrittenValue::rich(MessageValue {
                    html: escaped.replace(['\r', '\n'], "<br/>"),
                    markdown: escape_markdown_value(&plain, true),
                    text: plain,
                })
            }
            "Boolean" => match yes_or_no(value) {
                Some(answer) => WrittenValue::plain(&translator.translate_text(answer)),
                None => WrittenValue::plain(&plain),
            },
            "Date" => WrittenValue::plain(&calendar_date(value)),
            "DateTime" => match instant(value) {
                Some(at) => {
                    let dates = dates_on_page(at, timezones, translator.language());
                    WrittenValue::rich(in_lines(&dates))
                }
                None => WrittenValue::plain(&plain),
            },
            _ => WrittenValue::plain(&plain),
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

/// A date in several time zones: one under the other in an email's HTML, else one after the
/// other.
pub(crate) fn in_lines(dates: &[String]) -> MessageValue {
    let lines: Vec<String> = dates.iter().map(|date| safe_html_escape(date)).collect();
    MessageValue {
        html: lines.join("<br/>"),
        ..MessageValue::of_words(&dates.join(", "))
    }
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
            field(
                "Region",
                None,
                "Text",
                Some(json!("[eu](https://a.example)")),
            ),
            field(
                "Root <cause>",
                Some("rootCause"),
                "Markdown",
                Some(json!("**Disk** full")),
            ),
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
                json!({ "title": "Region", "plainText": "[eu](https://a.example)" }),
                json!({ "title": "Root <cause>", "renderedHtml": "<p><strong>Disk</strong> full</p>\n" }),
            ]
        );
        let lines = fields.markdown_lines(&zones);
        let lines: Vec<&str> = lines.iter().map(MarkdownText::as_str).collect();
        assert_eq!(
            lines,
            [
                "**Next update:** Dec 20, 2026, 11:00 AM JST, Dec 20, 2026, 2:00 AM UTC",
                "**Found on:** 2026-12-19",
                "**Data at risk:** No",
                "**Impact:**\nCheckout \\<EU>\nand search",
                r"**Region:** \[eu\](https://a.example)",
                "**Root \\<cause>:**\n**Disk** full",
            ]
        );

        // A page's own template, in German: every field, and nothing for one with no value.
        let german = ServerTranslator::for_reader(Some("de"));
        let mut values = TemplateValues::default();
        fields.set_in(&mut values, &zones, &german);
        let next = "20. Dez. 2026, 11:00 AM JST, 20. Dez. 2026, 2:00 AM UTC";
        for (key, plain, html, markdown) in [
            (
                "nextUpdate",
                next,
                "20. Dez. 2026, 11:00 AM JST<br/>20. Dez. 2026, 2:00 AM UTC",
                next,
            ),
            ("dataAtRisk", "Nein", "Nein", "Nein"),
            ("cause", "", "", ""),
            ("ticket", "4711", "4711", "4711"),
            (
                "Region",
                "[eu](https://a.example)",
                "[eu](https://a.example)",
                r"\[eu\](https://a.example)",
            ),
            (
                "rootCause",
                "Disk full",
                "<p><strong>Disk</strong> full</p>\n",
                "**Disk** full",
            ),
        ] {
            let template = format!("{{{{incident.customFields.{key}}}}}");
            assert_eq!(values.in_text(&template, ""), plain, "{key}");
            assert_eq!(values.in_email(&template, ""), html, "{key}");
            assert_eq!(values.in_chat(&template, ""), markdown, "{key}");
        }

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
        assert_eq!(webhook.as_object().map(Map::len), Some(6));

        // What went out, for the feed: the included ones, those a template placed, or neither.
        let sent = |is_own: bool, placed: &[&str]| {
            let placed = placed.iter().map(|key| (*key).to_owned()).collect();
            fields.sent_markdown(is_own, &placed).into_string()
        };
        assert_eq!(sent(false, &["cause"]), "");
        assert_eq!(
            sent(false, &["ticket", "nextUpdate"]),
            "**Custom fields sent:**\n\n- **Next update:** Dec 20, 2026, 2:00 AM UTC\n- **Ticket:** 4711"
        );
        let own = sent(true, &[]);
        assert!(!own.contains("4711"), "{own}");
        assert!(own.contains("- **Data at risk:** No\n"), "{own}");
        let rich = "\n\n**Root \\<cause>:**\n\n**Disk** full";
        assert!(own.ends_with(rich), "{own}");
    }

    /// The field was saved with a gap for every letter with an accent (#18683).
    #[tokio::test]
    async fn a_template_places_a_field_by_its_key_and_by_the_one_its_name_gives(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project = Uuid::new_v4();
        let project_text = project.to_string();
        let row = json!({ "_id": project, "name": "Shop", "slug": "shop" });
        crate::test_helpers::seed_row(&pool, &project_text, "Project", row).await?;
        let field = json!({
            "name": "Größe",
            "variableKey": "gr_e",
            "customFieldType": "Number",
            "includeInSubscriberNotifications": true
        });
        crate::test_helpers::seed_row(&pool, &project_text, "IncidentCustomField", field).await?;

        let stored = json!({ "Größe": 4 });
        let fields = IncidentCustomFields::load(&pool, project, Some(&stored)).await?;
        let zones = ["UTC".to_string()];
        let mut values = TemplateValues::default();
        let english = ServerTranslator::for_reader(Some("en"));
        fields.set_in(&mut values, &zones, &english);
        let template = "{{incident.customFields.gr_e}} {{customFields.grosse}}";
        assert_eq!(values.in_text(template, ""), "4 4");

        // OneUptime's own messages, a webhook and the feed hold it once.
        assert_eq!(
            fields.email_rows(&zones),
            [json!({ "title": "Größe", "plainText": "4" })]
        );
        let webhook = fields.webhook_fields();
        assert_eq!(webhook.keys().collect::<Vec<_>>(), ["gr_e"]);
        let placed = BTreeSet::from(["grosse".to_string()]);
        for is_own_message_sent in [true, false] {
            let sent = fields.sent_markdown(is_own_message_sent, &placed);
            assert_eq!(
                sent.into_string(),
                "**Custom fields sent:**\n\n- **Größe:** 4"
            );
        }
        Ok(())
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
