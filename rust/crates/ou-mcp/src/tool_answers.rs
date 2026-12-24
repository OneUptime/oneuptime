//! What a tool that reads or writes records or telemetry answers (Node's `formatToolResponse`):
//! whether it was done, what it was done to, and what the API answered.

use crate::catalog::LIST_DEFAULT_LIMIT;
use ou_wire::fields_left_out_note;
use serde_json::{json, Map, Value};

/// A kind of record, as an answer names one and several of it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Kind {
    pub(crate) one: &'static str,
    pub(crate) many: &'static str,
}

/// A create's answer (`formatCreateResponse`): the record, and - when fields were `left_out` of
/// it because only OneUptime writes them - which, so an agent that copied a record knows the
/// new one has OneUptime's values of them (#10136).
pub(crate) fn create_answer(kind: Kind, record: Value, left_out: &[String]) -> Value {
    let mut answer = json!({
        "success": true,
        "operation": "create",
        "resourceType": kind.one,
        "message": format!("Successfully created {}", kind.one),
        "data": with_plain_dates(record),
    });
    if let Some(note) = fields_left_out_note(&left_out.join(", ")) {
        answer["message"] = json!(format!("Successfully created {}. {note}", kind.one));
        answer["fieldsLeftOut"] = json!(left_out);
    }
    answer
}

/// `answer`, a save's, with the `warning` its route gave: what was not done beside the record, or
/// what the save takes from others. An agent passes it on to whoever asked for the save.
pub(crate) fn warned(mut answer: Value, warning: Option<&str>) -> Value {
    if let Some(warning) = warning {
        let message = answer["message"].as_str().unwrap_or_default();
        let message = message.trim_end_matches('.');
        answer["message"] = json!(format!("{message}. {warning}"));
        answer["warning"] = json!(warning);
    }
    answer
}

/// The number a list's `skip` or `limit` was asked for with, when it is one.
fn asked(value: Option<&Value>, otherwise: u64) -> Value {
    value
        .filter(|value| value.is_number())
        .cloned()
        .unwrap_or_else(|| json!(otherwise))
}

/// A list's answer (`formatListResponse`): the rows, how many match, and how to read the next
/// page. `skip` and `limit` are the call's own.
pub(crate) fn list_answer(
    kind: Kind,
    answer: Value,
    skip: Option<&Value>,
    limit: Option<&Value>,
) -> Value {
    let (skip, limit) = (asked(skip, 0), asked(limit, LIST_DEFAULT_LIMIT as u64));
    let total = answer.get("count").filter(|c| c.is_number()).cloned();
    let items = match answer {
        Value::Array(rows) => rows,
        Value::Object(mut answer) => match answer.remove("data") {
            Some(Value::Array(rows)) => rows,
            _ => Vec::new(),
        },
        _ => Vec::new(),
    };
    let returned = items.len();
    let read_to = json!(skip.as_f64().unwrap_or_default() + returned as f64);
    let has_more = match total.as_ref().and_then(Value::as_f64) {
        Some(total) => read_to.as_f64() < Some(total),
        None => Some(returned as f64) >= limit.as_f64(),
    };
    let message = match returned {
        0 => format!("No {} found matching the criteria", kind.many),
        _ => format!(
            "Returning {returned} of {} matching {}",
            total
                .as_ref()
                .map_or_else(|| "unknown".to_owned(), js_number),
            if returned == 1 { kind.one } else { kind.many }
        ),
    };
    let mut response = json!({
        "success": true,
        "operation": "list",
        "resourceType": kind.many,
        "returnedCount": returned,
        "totalCount": total,
        "skip": skip,
        "limit": limit,
        "hasMore": has_more,
        "message": message,
        "data": with_plain_dates(Value::Array(items)),
    });
    if has_more {
        response["note"] = json!(format!(
            "More results available. Repeat the call with skip={} to get the next page.",
            js_number(&read_to)
        ));
    }
    response
}

/// A count's answer (`formatCountResponse`).
pub(crate) fn count_answer(kind: Kind, answer: &Value) -> Value {
    let count = match answer {
        Value::Number(_) => answer.clone(),
        _ => answer
            .get("count")
            .and_then(|count| match count {
                Value::Number(_) => Some(count.clone()),
                Value::Object(wrapped) => wrapped.get("value").filter(|v| v.is_number()).cloned(),
                _ => None,
            })
            .or_else(|| {
                answer
                    .get("data")
                    .and_then(|data| data.get("count"))
                    .filter(|v| v.is_number())
                    .cloned()
            })
            .unwrap_or_else(|| json!(0)),
    };
    let many = kind.many;
    json!({
        "success": true,
        "operation": "count",
        "resourceType": many,
        "message": format!("Total count of {many}: {}", js_number(&count)),
        "count": count,
    })
}

/// A number as JavaScript writes it into a string: `5`, not `5.0`.
fn js_number(value: &Value) -> String {
    match (value.as_u64(), value.as_i64(), value.as_f64()) {
        (Some(n), _, _) => n.to_string(),
        (None, Some(n), _) => n.to_string(),
        (None, None, Some(n)) if n.fract() == 0.0 && n.abs() < 1e21 => format!("{n:.0}"),
        (None, None, Some(n)) => n.to_string(),
        _ => value.to_string(),
    }
}

/// What the API answered, with each time as plain text (`2026-07-04T00:00:00.000Z`), as Node's
/// client of the API read it, instead of in the API's envelope.
pub(crate) fn with_plain_dates(value: Value) -> Value {
    match value {
        Value::Array(items) => items.into_iter().map(with_plain_dates).collect(),
        Value::Object(mut fields) if is_date(&fields) => {
            fields.remove("value").unwrap_or(Value::Null)
        }
        Value::Object(fields) => Value::Object(
            fields
                .into_iter()
                .map(|(field, value)| (field, with_plain_dates(value)))
                .collect(),
        ),
        plain => plain,
    }
}

fn is_date(fields: &Map<String, Value>) -> bool {
    fields.get("_type").and_then(Value::as_str) == Some("DateTime")
        && fields.get("value").is_some_and(Value::is_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOGS: Kind = Kind {
        one: "Log",
        many: "Logs",
    };

    #[test]
    fn a_list_says_how_many_match_and_how_to_read_on() {
        let page = json!({ "data": [{ "body": "a" }, { "body": "b" }], "count": 13, "skip": 0, "limit": 10 });
        let listed = list_answer(LOGS, page, Some(&json!(10)), Some(&json!(2)));
        assert_eq!(
            listed,
            json!({
                "success": true,
                "operation": "list",
                "resourceType": "Logs",
                "returnedCount": 2,
                "totalCount": 13,
                "skip": 10,
                "limit": 2,
                "hasMore": true,
                "message": "Returning 2 of 13 matching Logs",
                "note": "More results available. Repeat the call with skip=12 to get the next page.",
                "data": [{ "body": "a" }, { "body": "b" }]
            })
        );
        let one = json!({ "data": [{ "body": "a" }], "count": 1 });
        let one = list_answer(LOGS, one, None, None);
        assert_eq!(one["message"], json!("Returning 1 of 1 matching Log"));
        assert_eq!(one["hasMore"], json!(false));
        assert_eq!((&one["skip"], &one["limit"]), (&json!(0), &json!(10)));
        assert!(one.get("note").is_none());
        let none = list_answer(LOGS, json!({ "data": [], "count": 0 }), None, None);
        assert_eq!(
            none["message"],
            json!("No Logs found matching the criteria")
        );
    }

    #[test]
    fn a_create_says_what_it_left_out() {
        let label = Kind {
            one: "Label",
            many: "Labels",
        };
        let record = json!({ "name": "Production", "createdAt": { "_type": "DateTime", "value": "2026-07-04T00:00:00.000Z" } });
        assert_eq!(
            create_answer(label, record.clone(), &[]),
            json!({
                "success": true,
                "operation": "create",
                "resourceType": "Label",
                "message": "Successfully created Label",
                "data": { "name": "Production", "createdAt": "2026-07-04T00:00:00.000Z" }
            })
        );
        let left_out = ["slug".to_owned(), "createdAt".to_owned()];
        let told = create_answer(label, record, &left_out);
        assert_eq!(told["fieldsLeftOut"], json!(left_out));
        assert_eq!(
            told["message"],
            json!("Successfully created Label. OneUptime left out slug and createdAt: only OneUptime writes them, so the new record has OneUptime's values.")
        );
    }

    #[test]
    fn a_save_says_what_its_route_warns_of() {
        let answer = json!({ "success": true, "message": "Successfully created Data Check" });
        assert_eq!(warned(answer.clone(), None), answer);
        assert_eq!(
            warned(answer, Some("Its monitor could not be made.")),
            json!({
                "success": true,
                "message": "Successfully created Data Check. Its monitor could not be made.",
                "warning": "Its monitor could not be made.",
            })
        );
    }

    #[test]
    fn a_count_is_read_from_each_shape_the_api_answers_one_in() {
        assert_eq!(
            count_answer(LOGS, &json!({ "count": 7 })),
            json!({
                "success": true,
                "operation": "count",
                "resourceType": "Logs",
                "count": 7,
                "message": "Total count of Logs: 7"
            })
        );
        for (answer, count) in [
            (json!(7), 7),
            (
                json!({ "count": { "_type": "PositiveNumber", "value": 3 } }),
                3,
            ),
            (json!({ "data": { "count": 4 } }), 4),
            (json!({}), 0),
        ] {
            assert_eq!(count_answer(LOGS, &answer)["count"], json!(count));
        }
    }

    #[test]
    fn a_time_is_answered_as_plain_text() {
        let at = json!({ "_type": "DateTime", "value": "2026-07-04T00:00:00.000Z" });
        let id = json!({ "_type": "ObjectID", "value": "550e8400-e29b-41d4-a716-446655440000" });
        assert_eq!(
            with_plain_dates(json!([{ "createdAt": at, "projectId": id, "log": [{ "at": at }] }])),
            json!([{
                "createdAt": "2026-07-04T00:00:00.000Z",
                "projectId": id,
                "log": [{ "at": "2026-07-04T00:00:00.000Z" }]
            }])
        );
    }
}
