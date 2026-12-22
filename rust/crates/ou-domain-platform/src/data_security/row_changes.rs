//! Whether a write would change a row (Node's `Server/Utils/DataSecurity/RowChanges.ts` at
//! `9d77202ce4e`).
//!
//! Discovery and the cloud reads find the same stores, and the same grants on them, over and
//! over: writing each one back whether or not anything changed rewrote every row on every pass.
//! So what a source says of a row is compared with what the row holds, and only the columns that
//! differ are written - compared as the database keeps them: a time to the millisecond, a JSON
//! value by its content, a number by its value. Never "the same" when in doubt.

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

fn moment(text: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.timestamp_millis())
}

/// `isSameStoredValue`: whether a column holding `stored` already holds what `wanted` would
/// write.
pub fn is_same_stored_value(wanted: &Value, stored: &Value) -> bool {
    match (wanted, stored) {
        (Value::Number(a), Value::Number(b)) => a == b || a.as_f64() == b.as_f64(),
        // A bigint column can read back as text.
        (Value::Number(number), Value::String(text)) => {
            !text.trim().is_empty() && text.trim().parse::<f64>().ok() == number.as_f64()
        }
        (Value::String(a), Value::String(b)) => {
            a == b || moment(a).is_some_and(|at| Some(at) == moment(b))
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|(wanted, stored)| is_same_stored_value(wanted, stored))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter().all(|(key, wanted)| {
                    b.get(key)
                        .is_some_and(|stored| is_same_stored_value(wanted, stored))
                })
        }
        _ => wanted == stored,
    }
}

/// `isSamePostureFacts`: whether two postures say the same facts, whenever each was read.
pub fn is_same_posture_facts(wanted: &Value, stored: &Value) -> bool {
    let without_read_at = |posture: &Value| match posture {
        Value::Object(facts) => {
            let mut facts = facts.clone();
            facts.remove("readAt");
            Value::Object(facts)
        }
        other => other.clone(),
    };
    is_same_stored_value(&without_read_at(wanted), &without_read_at(stored))
}

/// `getChangedColumns`: the columns of `wanted` whose value `row` does not hold already. A
/// posture is compared by its facts.
pub fn changed_columns(
    wanted: &Map<String, Value>,
    row: &Map<String, Value>,
) -> Map<String, Value> {
    wanted
        .iter()
        .filter(|(column, value)| {
            let stored = row.get(*column).unwrap_or(&Value::Null);
            if column.as_str() == "posture" {
                !is_same_posture_facts(value, stored)
            } else {
                !is_same_stored_value(value, stored)
            }
        })
        .map(|(column, value)| (column.clone(), value.clone()))
        .collect()
}

/// `isSeenSince`: whether a row was marked seen at `since` or later.
pub fn is_seen_since(last_seen_at: Option<DateTime<Utc>>, since: DateTime<Utc>) -> bool {
    last_seen_at.is_some_and(|at| at >= since)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_what_differs_is_a_change() {
        assert!(is_same_stored_value(&json!(12), &json!("12")));
        assert!(is_same_stored_value(&json!(1), &json!(1.0)));
        assert!(!is_same_stored_value(&json!(12), &json!("")));
        assert!(is_same_stored_value(
            &json!("2026-01-01T00:00:00.000Z"),
            &json!("2026-01-01T01:00:00+01:00")
        ));
        assert!(!is_same_stored_value(
            &json!("eu-west-1"),
            &json!("eu-west-2")
        ));
        assert!(is_same_stored_value(
            &json!({ "a": [1, { "b": null }], "c": "x" }),
            &json!({ "c": "x", "a": [1.0, { "b": null }] })
        ));
        assert!(!is_same_stored_value(&json!({ "a": null }), &json!({})));
        assert!(is_same_stored_value(&Value::Null, &Value::Null));
    }

    #[test]
    fn a_posture_read_again_with_the_same_facts_is_no_change() {
        let row = json!({
            "posture": { "readAt": "2026-01-01T00:00:00.000Z", "encryptedAtRest": true },
            "name": "orders",
        });
        let wanted = json!({
            "posture": { "readAt": "2026-01-02T00:00:00.000Z", "encryptedAtRest": true },
            "name": "orders-2",
            "region": "eu-west-1",
        });
        let empty = Map::new();
        let changed = changed_columns(
            wanted.as_object().unwrap_or(&empty),
            row.as_object().unwrap_or(&empty),
        );
        assert_eq!(
            Value::Object(changed),
            json!({ "name": "orders-2", "region": "eu-west-1" })
        );
    }
}
