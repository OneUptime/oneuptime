//! What an entry of the audit log holds once it leaves OneUptime in an export (Node's
//! `AuditLogExportRedaction`). An entry that an older version wrote may hold in clear what is a
//! secret now, and what has left cannot be taken back: so every entry is redacted again, by the
//! kind of its record. A field is still named, so that the entry says it changed.

use super::audited_fields::{is_never_told, is_personal};
use super::columns_in_words::InWords;
use super::entry_values::{is_json, is_typed, marked, told_again};
use super::AUDIT_LOG_REDACTED_VALUE;
use ou_analytics_api::audit_log_access::get_audit_log_resource_types_of_model;
use ou_schema_ir::{pg_tables, PgTableDescriptor};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::LazyLock;

/// The sides of a change.
const SIDES: [&str; 2] = ["oldValue", "newValue"];

/// The sides of `change` it has, for something to be done to each.
fn sides_of(change: &mut Map<String, Value>) -> impl Iterator<Item = &mut Value> {
    let sides = change.iter_mut();
    sides.filter_map(|(key, value)| SIDES.contains(&key.as_str()).then_some(value))
}

/// The tables whose records' entries are stored under a name of a kind: the one the audit log
/// keeps for it, the one on the screens, and the one it had before it was renamed. A name can be
/// of two tables, and an entry of it about a record of either. A way to page a member has entries
/// too, of what an administrator does to it.
static TABLES_OF_A_KIND: LazyLock<HashMap<String, Vec<&'static PgTableDescriptor>>> =
    LazyLock::new(|| {
        let mut tables: HashMap<String, Vec<&'static PgTableDescriptor>> = HashMap::new();
        let has_entries = |table: &&PgTableDescriptor| {
            table.enable_audit_log || (is_personal(table) && table.tenant_column.is_some())
        };
        for table in pg_tables().iter().filter(has_entries) {
            for kind in get_audit_log_resource_types_of_model(table) {
                tables.entry(kind).or_default().push(table);
            }
        }
        tables
    });

/// `row`, an entry as it is stored, with its changes as they leave.
pub(super) fn leaving(row: &Value) -> Value {
    let kind = row["resourceType"].as_str().unwrap_or_default();
    let tables = TABLES_OF_A_KIND.get(kind);
    let tables = tables.map_or(&[][..], Vec::as_slice);
    let changes: Vec<Value> = match &row["changes"] {
        Value::String(text) => serde_json::from_str(text).unwrap_or_default(),
        Value::Array(changes) => changes.clone(),
        _ => Vec::new(),
    };
    let changes = changes.into_iter().map(|change| match change {
        Value::Object(change) => Value::Object(leaving_change(tables, change)),
        other => other,
    });
    let columns = row.as_object().into_iter().flatten();
    let columns = columns.filter(|(column, _)| *column != "changes");
    let mut row: Map<String, Value> = columns
        .map(|(column, value)| (column.clone(), value.clone()))
        .collect();
    row.insert("changes".to_string(), changes.collect());
    Value::Object(row)
}

/// A field of an entry about a record of one of `tables`, as it leaves.
fn leaving_change(
    tables: &[&'static PgTableDescriptor],
    mut change: Map<String, Value>,
) -> Map<String, Value> {
    let field = change.get("field").and_then(Value::as_str);
    let field = field.unwrap_or_default().to_string();
    let is_secret = match tables {
        // No record of the project: a session, say, or a kind this version does not know.
        [] => is_never_told(None, &field),
        tables => (tables.iter()).any(|table| is_never_told(Some(table), &field)),
    };
    if is_secret {
        sides_of(&mut change).for_each(|side| *side = marked(side));
        return change;
    }
    let mut words = tables
        .iter()
        .filter_map(|table| InWords::of(table.table_name, &field));
    if let Some(words) = words.next() {
        tell_in_words(words, &mut change);
    }
    let was_typed = sides_of(&mut change).any(|side| is_typed(side));
    sides_of(&mut change).for_each(|side| *side = told_again(side));
    // The lines of a phone number that was stored as JSON say where that JSON changed.
    if was_typed && !sides_of(&mut change).any(|side| is_json(side)) {
        if let Some(lines) = change.get_mut("summary") {
            *lines = Value::Null;
        }
    }
    change
}

/// A document that an older server wrote into an entry as it was, told in words as it is today.
/// One that was cut short is told as set: what it held cannot be read any more.
fn tell_in_words(words: InWords, change: &mut Map<String, Value>) {
    for side in sides_of(change) {
        // No words hold a brace, and no document is without one.
        if let Some(text) = side.as_str().filter(|text| text.contains('{')) {
            let document = serde_json::from_str(text).ok().filter(is_json);
            *side = document.unwrap_or_else(|| json!(AUDIT_LOG_REDACTED_VALUE));
        }
    }
    let [before, after] = SIDES.map(|side| change.get(side));
    if ![before, after].into_iter().flatten().any(is_json) {
        return;
    }
    let is_readable = |side: &Value| side.is_null() || is_json(side);
    let lines = match (before, after) {
        (Some(before), Some(after)) if is_readable(before) && is_readable(after) => {
            words.changes(before, after)
        }
        (Some(only), None) | (None, Some(only)) => words.steps(only),
        _ => Vec::new(),
    };
    for side in sides_of(change).filter(|side| is_readable(side)) {
        *side = json!(words.size(side));
    }
    if !lines.is_empty() {
        change.insert("summary".to_string(), json!(lines));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MARKER: &str = AUDIT_LOG_REDACTED_VALUE;

    /// The changes of an entry of this kind, as they leave.
    fn changes(kind: &str, changes: &Value) -> Value {
        let row = json!({
            "_id": "e1",
            "resourceType": kind,
            "resourceName": "Checkout",
            "changes": changes.to_string(),
        });
        let left = leaving(&row);
        assert_eq!(left["_id"], row["_id"]);
        assert_eq!(left["resourceName"], row["resourceName"]);
        left["changes"].clone()
    }

    fn graph(value: &str) -> Value {
        json!({
            "nodes": [
                { "id": "a", "data": { "id": "manual-1", "metadataId": "manual" } },
                { "id": "b", "data": {
                    "id": "api-1",
                    "metadataId": "api-post",
                    "arguments": { "request-headers": value },
                } },
            ],
            "edges": [{ "source": "a", "sourceHandle": "out", "target": "b" }],
        })
    }

    /// The secrets of the kinds the audit log once held in clear, by whichever name of the kind
    /// the entry was stored under.
    #[test]
    fn a_secret_that_was_stored_in_clear_leaves_as_the_marker() {
        for (kind, field) in [
            ("Probe", "key"),
            ("SMTP Config", "password"),
            ("Telemetry Ingestion Key", "secretKey"),
            ("Ingestion Key", "secretKey"),
            ("Monitor", "incomingRequestSecretKey"),
            ("Workflow", "webhookSecretKey"),
        ] {
            let clear = json!([
                { "field": field, "oldValue": "sk_live_1", "newValue": "sk_live_2" },
                { "field": field, "oldValue": null, "newValue": { "token": "sk_live_3" } },
                { "field": field, "newValue": "sk_live_4", "summary": ["Changed the value"] },
                { "field": "name", "oldValue": "Shop", "newValue": "Checkout" },
            ]);
            assert_eq!(
                changes(kind, &clear),
                json!([
                    { "field": field, "oldValue": MARKER, "newValue": MARKER },
                    { "field": field, "oldValue": null, "newValue": MARKER },
                    { "field": field, "newValue": MARKER, "summary": ["Changed the value"] },
                    { "field": "name", "oldValue": "Shop", "newValue": "Checkout" },
                ]),
                "{kind}"
            );
        }
        // How a member is paged is told by whose it is alone, whatever else was written.
        assert_eq!(
            changes(
                "Phone Number for SMS Notifications",
                &json!([
                    { "field": "phone", "newValue": "+14155550100" },
                    { "field": "isVerified", "newValue": true },
                ])
            ),
            json!([
                { "field": "phone", "newValue": MARKER },
                { "field": "isVerified", "newValue": true },
            ])
        );
        // Of a kind nobody knows any more, by what the field is called.
        assert_eq!(
            changes(
                "A Kind Of Old",
                &json!([
                    { "field": "accessToken", "newValue": "sk_live_1" },
                    { "field": "reason", "newValue": "Signed out" },
                ])
            ),
            json!([
                { "field": "accessToken", "newValue": MARKER },
                { "field": "reason", "newValue": "Signed out" },
            ])
        );
    }

    /// The graphs that servers wrote into entries as they were leave in words, and so does one
    /// written as text; one that was cut short is not told at all.
    #[test]
    fn a_graph_that_was_stored_in_clear_leaves_in_words() {
        let (before, after) = (graph("Bearer old"), graph("Bearer new"));
        let size = "2 steps and 1 connection";
        let steps = ["\"API Post (JSON)\" (api-1)", "\"Manual\" (manual-1)"];
        for (stored, left) in [
            (
                json!({ "oldValue": before, "newValue": after }),
                json!({
                    "oldValue": size,
                    "newValue": size,
                    "summary": ["Changed \"Request Headers\" in \"API Post (JSON)\" (api-1)"],
                }),
            ),
            (
                json!({ "newValue": after.to_string() }),
                json!({ "newValue": size, "summary": steps }),
            ),
            (
                json!({ "oldValue": before, "newValue": null }),
                json!({
                    "oldValue": size,
                    "newValue": "No steps and no connections",
                    "summary": [
                        "Removed \"API Post (JSON)\" (api-1)",
                        "Removed \"Manual\" (manual-1)",
                    ],
                }),
            ),
            // A card that was moved, which entries told of once.
            (
                json!({ "oldValue": before, "newValue": before }),
                json!({ "oldValue": size, "newValue": size }),
            ),
            (
                json!({ "oldValue": before.to_string().split_off(4), "newValue": after }),
                json!({ "oldValue": MARKER, "newValue": size }),
            ),
            (
                json!({ "newValue": json!(after.to_string()).to_string() }),
                json!({ "newValue": MARKER }),
            ),
            // Told in words already, or by its size.
            (
                json!({ "oldValue": size, "newValue": size, "summary": steps }),
                json!({ "oldValue": size, "newValue": size, "summary": steps }),
            ),
            (
                json!({ "newValue": "[JSON object: 2 keys, 48213 bytes]" }),
                json!({ "newValue": "[JSON object: 2 keys, 48213 bytes]" }),
            ),
        ] {
            let of_graph = |mut change: Value| {
                change["field"] = json!("graph");
                json!([change])
            };
            assert_eq!(changes("Workflow", &of_graph(stored)), of_graph(left));
        }
    }

    /// What the steps of a runbook's run printed does not leave either.
    #[test]
    fn a_runs_steps_leave_without_what_they_printed() {
        let run = |status: &str| {
            json!([{
                "step": { "id": "a", "title": "Rotate the key", "type": "Bash" },
                "status": status,
                "output": "the new key is sk_live_1",
            }])
        };
        assert_eq!(
            changes(
                "Runbook Execution",
                &json!([{
                    "field": "stepExecutions",
                    "oldValue": run("Running"),
                    "newValue": run("Completed"),
                }])
            ),
            json!([{
                "field": "stepExecutions",
                "oldValue": "1 step: 1 running",
                "newValue": "1 step: 1 done",
                "summary": ["\"Rotate the key\" (step 1) went from running to done"],
            }])
        );
    }

    /// Values that were stored as JSON leave as people read them, and JSON leaves without the
    /// secrets in it. What is no secret leaves as it was recorded.
    #[test]
    fn a_value_leaves_as_an_entry_written_today_holds_it() {
        let phone = |number: &str| json!({ "_type": "Phone", "value": number });
        let long = "x".repeat(20_000);
        assert_eq!(
            changes(
                "Label",
                &json!([
                    {
                        "field": "phone",
                        "oldValue": phone("+14155550100"),
                        "newValue": phone("+14155550101"),
                        "summary": ["Changed value"],
                    },
                    { "field": "color", "newValue": { "_type": "Color", "value": "#ff0000" } },
                    {
                        "field": "settings",
                        "newValue": [{ "key": "Authorization", "value": "Bearer x" }],
                        "summary": ["Added 1"],
                    },
                    { "field": "description", "newValue": long },
                    "no change",
                ])
            ),
            json!([
                {
                    "field": "phone",
                    "oldValue": "+14155550100",
                    "newValue": "+14155550101",
                    "summary": null,
                },
                { "field": "color", "newValue": "#ff0000" },
                {
                    "field": "settings",
                    "newValue": [{ "key": "Authorization", "value": MARKER }],
                    "summary": ["Added 1"],
                },
                { "field": "description", "newValue": long },
                "no change",
            ])
        );
        let renamed = json!([{ "field": "name", "newValue": "Shop" }]);
        for (stored, left) in [
            (renamed.clone(), renamed),
            (json!("no list"), json!([])),
            (Value::Null, json!([])),
        ] {
            let left = json!({ "_id": "e1", "changes": left });
            assert_eq!(leaving(&json!({ "_id": "e1", "changes": stored })), left);
        }
    }
}
