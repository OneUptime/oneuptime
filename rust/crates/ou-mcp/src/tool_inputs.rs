//! What an agent writes into a tool's arguments, as the API takes it: a filter the API would not
//! read as one is refused (`Tools/FilterCheck`), and a date or a color written as plain text is
//! written as the API takes it (`Utils/InputNormalizer`).

use chrono::{FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, SecondsFormat, TimeZone, Utc};
use serde_json::{json, Map, Value};

/// How a refusal of a `query` that is not an object of fields starts (`getFilterProblem`).
const QUERY_NOT_AN_OBJECT_PREFIX: &str = "query is an object of field names";

/// How a refusal of a field's value that is no value and no operator starts.
const NOT_A_FILTER_PREFIX: &str = "Not a value or an operator OneUptime reads: ";

/// How much of a refused value a refusal quotes (`MAX_QUOTED_LENGTH`).
const MAX_QUOTED_LENGTH: usize = 120;

/// The types of field a plain object is a filter on (`OBJECT_FILTER_TYPES`): a related record,
/// filtered by its own fields, and a field that holds an object.
const OBJECT_FILTER_TYPES: [&str; 6] = [
    "Entity",
    "Entity Array",
    "JSON",
    "JSON Array",
    "Map(String, String)",
    "Monitor Steps",
];

/// The operators and values the API reads from an object with a `_type`
/// (`SerializableObjectDictionary`'s keys): any other such object is no filter.
const FILTER_OBJECT_TYPES: [&str; 49] = [
    "Color",
    "DateTime",
    "Domain",
    "Email",
    "EndsWith",
    "EqualTo",
    "EqualToOrNull",
    "FilterGroups",
    "GreaterThan",
    "GreaterThanOrEqual",
    "GreaterThanOrNull",
    "HashedString",
    "Hostname",
    "IP",
    "InBetween",
    "Includes",
    "IncludesAll",
    "IncludesAnyOfGroups",
    "IncludesNone",
    "IncludesNoneOrNull",
    "IsNull",
    "LessThan",
    "LessThanOrEqual",
    "LessThanOrNull",
    "LinkedTo",
    "MonitorCriteria",
    "MonitorCriteriaInstance",
    "MonitorStep",
    "MonitorSteps",
    "MultiSearch",
    "Name",
    "NotContains",
    "NotEqual",
    "NotEqualOrNull",
    "NotNull",
    "NotOnWatchlist",
    "NotWildcard",
    "ObjectID",
    "OnWatchlist",
    "OwnedBy",
    "Phone",
    "Port",
    "Recurring",
    "Route",
    "Search",
    "StartsWith",
    "URL",
    "Version",
    "Wildcard",
];

/// The fields a call's `select` names, as a list or as an object, or `None` when it names none
/// (`resolveSelect`).
pub(crate) fn asked_select(select: Option<&Value>) -> Option<Map<String, Value>> {
    let named: Map<String, Value> = match select? {
        Value::Array(fields) => fields
            .iter()
            .filter_map(Value::as_str)
            .filter(|field| !field.is_empty())
            .map(|field| (field.to_owned(), Value::Bool(true)))
            .collect(),
        Value::Object(fields) => fields.clone(),
        _ => return None,
    };
    (!named.is_empty()).then_some(named)
}

/// Whether `message` refuses a filter the API would not read.
pub(crate) fn is_filter_problem(message: &str) -> bool {
    message.starts_with(QUERY_NOT_AN_OBJECT_PREFIX) || message.starts_with(NOT_A_FILTER_PREFIX)
}

/// Why the API would not read a tool's `query` as a filter, or `None` when it would
/// (`getFilterProblem`). `type_of` is the type of a field; one that does not exist is left for
/// the API to refuse, as it does, by name.
pub(crate) fn filter_problem(
    query: Option<&Value>,
    type_of: impl Fn(&str) -> Option<&'static str>,
) -> Option<String> {
    let query = match query {
        None | Some(Value::Null) => return None,
        Some(Value::Object(query)) => query,
        Some(other) => {
            return Some(format!(
            "{QUERY_NOT_AN_OBJECT_PREFIX}, such as {{\"title\": \"Checkout is down\"}}, not {}.",
            quote(other)
        ))
        }
    };
    let unread: Vec<String> = query
        .iter()
        .filter(|(field, value)| {
            value.as_object().is_some_and(|value| {
                type_of(field).is_some_and(|kind| !OBJECT_FILTER_TYPES.contains(&kind))
                    && !is_read_as_filter(value)
            })
        })
        .map(|(field, value)| format!("{field} {}", quote(value)))
        .collect();
    if unread.is_empty() {
        return None;
    }
    Some(format!(
        "{NOT_A_FILTER_PREFIX}{}. A filter is a value, for an exact match, or an operator, such as {{\"_type\":\"Search\",\"value\":\"checkout\"}} or {{\"_type\":\"GreaterThan\",\"value\":\"2026-01-01T00:00:00Z\"}}.",
        unread.join(", ")
    ))
}

/// Whether the API reads an object as something other than a plain object
/// (`JSONFunctions.deserializeValue`): an operator or a typed value, by its `_type`, or a
/// buffer.
fn is_read_as_filter(value: &Map<String, Value>) -> bool {
    let Some(kind) = value.get("_type").and_then(Value::as_str) else {
        return false;
    };
    if kind == "Buffer" {
        let inner = value.get("value");
        return inner
            .and_then(|v| v.get("type"))
            .and_then(Value::as_str)
            .is_some_and(|t| t == "Buffer")
            && inner.and_then(|v| v.get("data")).is_some_and(is_truthy);
    }
    FILTER_OBJECT_TYPES.contains(&kind)
}

/// Whether JavaScript reads `value` as true.
pub(crate) fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// A refused value as a refusal quotes it (`quote`): its JSON, cut at 120 characters.
fn quote(value: &impl serde::Serialize) -> String {
    let text = serde_json::to_string(value).unwrap_or_default();
    if text.chars().count() > MAX_QUOTED_LENGTH {
        let cut: String = text.chars().take(MAX_QUOTED_LENGTH).collect();
        format!("{cut}...")
    } else {
        text
    }
}

/// The values of a query, or of a record to write, as the API takes them (`normalizeQueryValues`,
/// `normalizeRecordWriteData`): a date written as plain ISO-8601 text and a color written as
/// plain hex digits in the API's envelope. Anything else is sent as it was written.
pub(crate) fn normalize_values(
    mut values: Map<String, Value>,
    type_of: impl Fn(&str) -> Option<&'static str>,
) -> Result<Map<String, Value>, String> {
    for (field, value) in &mut values {
        let Value::String(raw) = value else {
            continue;
        };
        match type_of(field) {
            Some("Date") => *value = normalize_iso_date_string(field, raw)?,
            Some("Color") => *value = normalize_hex_color(field, raw)?,
            _ => {}
        }
    }
    Ok(values)
}

/// A color written as three or six hex digits, as the API takes a color
/// (`normalizeHexColorString`): `{"_type":"Color","value":"#ff0000"}`.
fn normalize_hex_color(field: &str, raw: &str) -> Result<Value, String> {
    let digits = raw
        .trim()
        .strip_prefix('#')
        .filter(|digits| matches!(digits.len(), 3 | 6))
        .filter(|digits| digits.bytes().all(|digit| digit.is_ascii_hexdigit()))
        .ok_or_else(|| {
            format!("Invalid color for '{field}': expected a hex color such as \"#ff0000\" or {{\"_type\":\"Color\",\"value\":\"#ff0000\"}}.")
        })?;
    let each = if digits.len() == 3 { 2 } else { 1 };
    let color: String = digits
        .to_ascii_lowercase()
        .chars()
        .flat_map(|digit| std::iter::repeat_n(digit, each))
        .collect();
    Ok(json!({ "_type": "Color", "value": format!("#{color}") }))
}

/// A plain ISO-8601 date or date-time, as the API takes a date (`normalizeIsoDateString`):
/// `{"_type":"DateTime","value":"2026-07-04T00:00:00.000Z"}`. Anything else is refused, rather
/// than read as some other date.
fn normalize_iso_date_string(field: &str, raw: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    let Some(parts) = read_iso_date(trimmed) else {
        return Err(format!(
            "Invalid date for '{field}': expected an ISO-8601 timestamp such as \"2026-07-04T00:00:00Z\" or {{\"_type\":\"DateTime\",\"value\":\"2026-07-04T00:00:00Z\"}}."
        ));
    };
    let not_a_date =
        || format!("Invalid date for '{field}': \"{raw}\" is not a valid calendar date.");
    let date =
        NaiveDate::from_ymd_opt(parts.year, parts.month, parts.day).ok_or_else(not_a_date)?;
    let time = NaiveTime::from_hms_nano_opt(parts.hour, parts.minute, parts.second, parts.nanos)
        .ok_or_else(not_a_date)?;
    let offset = FixedOffset::east_opt(parts.offset_seconds).ok_or_else(not_a_date)?;
    let at = offset
        .from_local_datetime(&NaiveDateTime::new(date, time))
        .single()
        .ok_or_else(not_a_date)?
        .with_timezone(&Utc);
    Ok(json!({
        "_type": "DateTime",
        "value": at.to_rfc3339_opts(SecondsFormat::Millis, true),
    }))
}

/// The parts of a date written as `ISO_DATE_PATTERN` takes one.
#[derive(Debug, PartialEq, Eq)]
struct IsoDateParts {
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    nanos: u32,
    offset_seconds: i32,
}

/// Reads `text` as `/^\d{4}-\d{2}-\d{2}(?:[T ]\d{2}:\d{2}(?::\d{2}(?:\.\d{1,9})?)?(?:Z|[+-]\d{2}:?\d{2})?)?$/`
/// (`ISO_DATE_PATTERN`) reads it, or `None` when it does not match. A date-time without an
/// offset is read in the server's time, which is UTC.
fn read_iso_date(text: &str) -> Option<IsoDateParts> {
    let b = text.as_bytes();
    let number = |from: usize, len: usize| -> Option<u32> {
        let digits = b.get(from..from + len)?;
        digits.iter().all(u8::is_ascii_digit).then(|| {
            digits
                .iter()
                .fold(0u32, |n, d| n * 10 + u32::from(d - b'0'))
        })
    };
    let mut parts = IsoDateParts {
        year: i32::try_from(number(0, 4)?).ok()?,
        month: number(5, 2)?,
        day: number(8, 2)?,
        hour: 0,
        minute: 0,
        second: 0,
        nanos: 0,
        offset_seconds: 0,
    };
    if b.get(4) != Some(&b'-') || b.get(7) != Some(&b'-') {
        return None;
    }
    let mut at = 10;
    if at == b.len() {
        return Some(parts);
    }
    if !matches!(b.get(at), Some(b'T' | b' ')) {
        return None;
    }
    parts.hour = number(at + 1, 2)?;
    if b.get(at + 3) != Some(&b':') {
        return None;
    }
    parts.minute = number(at + 4, 2)?;
    at += 6;
    if b.get(at) == Some(&b':') {
        parts.second = number(at + 1, 2)?;
        at += 3;
        if b.get(at) == Some(&b'.') {
            let start = at + 1;
            let end = b[start..]
                .iter()
                .position(|c| !c.is_ascii_digit())
                .map_or(b.len(), |p| start + p);
            let digits = end - start;
            if digits == 0 || digits > 9 {
                return None;
            }
            let fraction = number(start, digits)?;
            parts.nanos = fraction * 10u32.pow(u32::try_from(9 - digits).ok()?);
            at = end;
        }
    }
    match b.get(at) {
        None => Some(parts),
        Some(b'Z') => (at + 1 == b.len()).then_some(parts),
        Some(sign @ (b'+' | b'-')) => {
            let hours = number(at + 1, 2)?;
            at += 3;
            if b.get(at) == Some(&b':') {
                at += 1;
            }
            let minutes = number(at, 2)?;
            if at + 2 != b.len() {
                return None;
            }
            let seconds = i32::try_from(hours * 3600 + minutes * 60).ok()?;
            parts.offset_seconds = if *sign == b'-' { -seconds } else { seconds };
            Some(parts)
        }
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A few fields of a log, of an incident and of a label.
    fn type_of(field: &str) -> Option<&'static str> {
        match field {
            "severityText" | "body" => Some("Text"),
            "time" => Some("DateTime64"),
            "createdAt" | "declaredAt" => Some("Date"),
            "attributes" => Some("Map(String, String)"),
            "currentIncidentState" => Some("Entity"),
            "labels" => Some("Entity Array"),
            "color" => Some("Color"),
            _ => None,
        }
    }

    #[test]
    fn a_filter_the_api_would_not_read_is_refused() -> Result<(), String> {
        assert_eq!(filter_problem(None, type_of), None);
        assert_eq!(filter_problem(Some(&Value::Null), type_of), None);
        assert_eq!(
            filter_problem(Some(&json!("severityText = ERROR")), type_of),
            Some("query is an object of field names, such as {\"title\": \"Checkout is down\"}, not \"severityText = ERROR\".".to_owned())
        );
        // Values, operators, a map filtered by its keys and a related record by its fields.
        let read = json!({
            "severityText": "ERROR",
            "time": { "_type": "GreaterThan", "value": "2026-01-01T00:00:00Z" },
            "body": { "_type": "Search", "value": "checkout" },
            "attributes": { "http.method": "GET" },
            "currentIncidentState": { "isResolvedState": false },
            "labels": ["550e8400-e29b-41d4-a716-446655440000"],
            "notAColumn": { "$gt": 1 }
        });
        assert_eq!(filter_problem(Some(&read), type_of), None);
        // MongoDB's operators, and operators OneUptime does not have, are not.
        let unread = json!({
            "time": { "$gt": "2026-01-01" },
            "body": { "_type": "Contains", "value": "checkout" }
        });
        let problem = filter_problem(Some(&unread), type_of).ok_or("refused")?;
        assert_eq!(
            problem,
            "Not a value or an operator OneUptime reads: body {\"_type\":\"Contains\",\"value\":\"checkout\"}, time {\"$gt\":\"2026-01-01\"}. A filter is a value, for an exact match, or an operator, such as {\"_type\":\"Search\",\"value\":\"checkout\"} or {\"_type\":\"GreaterThan\",\"value\":\"2026-01-01T00:00:00Z\"}."
        );
        assert!(is_filter_problem(&problem));
        assert!(!is_filter_problem("Invalid date for 'createdAt'"));
        // A long value is quoted in part: its first 120 characters.
        let long = json!({ "body": { "x": "y".repeat(300) } });
        let problem = filter_problem(Some(&long), type_of).ok_or("refused")?;
        let quoted = format!("body {{\"x\":\"{}.... A filter", "y".repeat(114));
        assert!(problem.contains(&quoted), "{problem}");
        Ok(())
    }

    fn normalized(values: Value) -> Result<Value, String> {
        let values = values.as_object().cloned().ok_or("an object")?;
        normalize_values(values, type_of).map(Value::Object)
    }

    #[test]
    fn a_date_written_plainly_is_sent_as_the_api_takes_a_date() -> Result<(), String> {
        let written = json!({
            "createdAt": "2026-07-04",
            "declaredAt": "2026-07-04 10:30:15.123456+02:00",
            "time": "2026-07-04T00:00:00Z",
            "severityText": "2026-07-04"
        });
        assert_eq!(
            normalized(written)?,
            json!({
                "createdAt": { "_type": "DateTime", "value": "2026-07-04T00:00:00.000Z" },
                "declaredAt": { "_type": "DateTime", "value": "2026-07-04T08:30:15.123Z" },
                // A DateTime64 column's text, and a text's, are left as they were written.
                "time": "2026-07-04T00:00:00Z",
                "severityText": "2026-07-04"
            })
        );
        let typed = json!({ "createdAt": { "_type": "IsNull", "value": null } });
        assert_eq!(normalized(typed.clone())?, typed);

        assert_eq!(
            normalized(json!({ "createdAt": "tomorrow" })),
            Err("Invalid date for 'createdAt': expected an ISO-8601 timestamp such as \"2026-07-04T00:00:00Z\" or {\"_type\":\"DateTime\",\"value\":\"2026-07-04T00:00:00Z\"}.".to_owned())
        );
        assert_eq!(
            normalized(json!({ "createdAt": "2026-02-30" })),
            Err(
                "Invalid date for 'createdAt': \"2026-02-30\" is not a valid calendar date."
                    .to_owned()
            )
        );
        for refused in [
            "2026-7-04",
            "2026-07-04T10",
            "2026-07-04T10:00:00.1234567891Z",
            "2026-07-04T10:00Zx",
            "2026-07-04T10:00+5",
        ] {
            assert!(read_iso_date(refused).is_none(), "{refused}");
        }
        assert_eq!(
            read_iso_date("2026-07-04T10:00-0330").map(|p| p.offset_seconds),
            Some(-(3 * 3600 + 30 * 60))
        );
        Ok(())
    }

    #[test]
    fn a_color_written_plainly_is_sent_as_the_api_takes_a_color() -> Result<(), String> {
        let red = json!({ "color": { "_type": "Color", "value": "#ff0000" } });
        for plain in ["#ff0000", "#F00", " #FF0000 "] {
            assert_eq!(normalized(json!({ "color": plain }))?, red, "{plain}");
        }
        assert_eq!(normalized(red.clone())?, red);
        for refused in ["red", "ff0000", "#ff00", "#gg0000"] {
            assert_eq!(
                normalized(json!({ "color": refused })),
                Err("Invalid color for 'color': expected a hex color such as \"#ff0000\" or {\"_type\":\"Color\",\"value\":\"#ff0000\"}.".to_owned()),
                "{refused}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_select_is_a_list_of_names_or_an_object() {
        let named = json!({ "title": true, "labels": true });
        let list = json!(["title", "", 5, "labels"]);
        assert_eq!(asked_select(Some(&list)).map(Value::Object), Some(named));
        let nested = json!({ "currentIncidentState": { "name": true } });
        assert_eq!(asked_select(Some(&nested)).map(Value::Object), Some(nested));
        for nothing in [json!(null), json!([]), json!({}), json!("title"), json!(7)] {
            assert_eq!(asked_select(Some(&nothing)), None, "{nothing}");
        }
        assert_eq!(asked_select(None), None);
    }
}
