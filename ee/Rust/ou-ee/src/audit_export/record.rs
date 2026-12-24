//! One entry of the audit log as it is exported (Node's `AuditLogExportRecord`): the JSON object
//! every destination receives, a line of a file, an element of a webhook's batch, the message of a
//! syslog record.
//!
//! What reads an export (a SIEM, a table over a bucket) goes by this shape, so it has versions,
//! and an export goes on sending the one it was set up with. Every key is always there, `null`
//! where the entry has no value, in the same order:
//!
//! 1. what was done, by whom and when, and each change as `{ field, oldValue?, newValue? }`;
//! 2. each change also carries `summary`, the lines that say what changed, or `null`;
//! 3. five keys more say what the workflow that made the change ran as.

use crate::pg_governance::parse_ch_datetime;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_security::log_parsers::js::js_trim;
use ou_security::log_parsers::json::{self, js_to_string, JsObject, JsValue};
use serde_json::Value;
use uuid::Uuid;

/// The version an export sends that never chose one.
const FIRST_VERSION: u8 = 1;
/// The first version whose changes carry their lines.
const SUMMARY_VERSION: u8 = 2;
/// The version a new export sends, the first that says what a workflow ran as.
pub(crate) const AUDIT_LOG_EXPORT_SCHEMA_VERSION: u8 = 3;

/// The columns of an entry that every record carries under their own names, in its order.
const COLUMNS: [&str; 17] = [
    "projectId",
    "action",
    "resourceType",
    "resourceId",
    "resourceName",
    "rootResourceType",
    "rootResourceId",
    "userId",
    "userName",
    "userEmail",
    "userType",
    "apiKeyId",
    "apiKeyName",
    "mcpOAuthGrantId",
    "mcpClientName",
    "workflowId",
    "workflowName",
];

/// The columns that version 3 adds after them.
const RUN_AS_COLUMNS: [&str; 5] = [
    "workflowRunAs",
    "workflowRunAsCustomRoleName",
    "workflowRunAsGiverUserId",
    "workflowRunAsGiverApiKeyId",
    "workflowRunAsGiverName",
];

/// The version an export sends: the first where its row names none, or one this release does not
/// know, so that a reader is never sent a shape nobody chose.
pub(crate) fn audit_export_version(asked: i64) -> u8 {
    u8::try_from(asked)
        .ok()
        .filter(|version| (FIRST_VERSION..=AUDIT_LOG_EXPORT_SCHEMA_VERSION).contains(version))
        .unwrap_or(FIRST_VERSION)
}

/// One entry as it is exported.
#[derive(Debug, Clone, PartialEq)]
pub struct AuditExportRecord {
    version: u8,
    id: String,
    created_at: DateTime<Utc>,
    /// Everything it holds but its changes, which come last.
    object: JsObject,
    changes: Vec<JsValue>,
}

impl AuditExportRecord {
    /// `entry`, an entry as it leaves OneUptime, of the row `stored`; nothing for one without an
    /// id or a time, which an export cannot place.
    pub(crate) fn of_entry(entry: &Value, stored: &Value, version: u8) -> Option<Self> {
        let id = text(entry.get("_id"))?;
        let created_at = parse_ch_datetime(entry["createdAt"].as_str()?)?;
        let written = match &stored["changes"] {
            Value::String(changes) => json::parse(changes),
            _ => None,
        };
        let changes = entry["changes"].as_array().into_iter().flatten();
        let changes = changes
            .enumerate()
            .filter_map(|(at, change)| sent_change(change, item_of(written.as_ref(), at), version));
        let column = |name: &str| text(entry.get(name));
        Some(Self::new(
            id,
            created_at,
            version,
            column,
            changes.collect(),
        ))
    }

    /// The entry a test sends, which says in its action that it is one and holds nothing of the
    /// project's.
    pub(crate) fn of_test(project_id: Option<Uuid>, version: u8, now: DateTime<Utc>) -> Self {
        let column = |name: &str| match name {
            "projectId" => project_id.map(|id| id.to_string()),
            "action" => Some("Test".to_string()),
            "resourceType" => Some("Audit Log Export".to_string()),
            "resourceName" => Some("Audit log export test".to_string()),
            "userType" => Some("System".to_string()),
            _ => None,
        };
        Self::new(Uuid::new_v4().to_string(), now, version, column, Vec::new())
    }

    fn new(
        id: String,
        created_at: DateTime<Utc>,
        version: u8,
        column: impl Fn(&str) -> Option<String>,
        changes: Vec<JsValue>,
    ) -> Self {
        let mut object = JsObject::new();
        let mut set = |key: &str, value: JsValue| object.insert(key.to_string(), value);
        set("schemaVersion", JsValue::Number(f64::from(version)));
        set("id", JsValue::String(id.clone()));
        let time = created_at.to_rfc3339_opts(SecondsFormat::Millis, true);
        set("createdAt", JsValue::String(time));
        let run_as = RUN_AS_COLUMNS.iter();
        let run_as = run_as.filter(|_| version >= AUDIT_LOG_EXPORT_SCHEMA_VERSION);
        for name in COLUMNS.iter().chain(run_as) {
            set(name, column(name).map_or(JsValue::Null, JsValue::String));
        }
        Self {
            version,
            id,
            created_at,
            object,
            changes,
        }
    }

    /// The entry's own id: one that is exported twice has the same both times.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// When the entry was recorded.
    pub fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    /// Whether its changes carry their lines.
    pub(super) fn has_summaries(&self) -> bool {
        self.version >= SUMMARY_VERSION
    }

    /// What it holds under `key`.
    pub(super) fn get(&self, key: &str) -> Option<&JsValue> {
        self.object.get(key)
    }

    /// The same record with `value` under a `key` it has.
    pub(super) fn with(mut self, key: &str, value: JsValue) -> Self {
        self.object.insert(key.to_string(), value);
        self
    }

    /// What was changed.
    pub(super) fn changes(&self) -> &[JsValue] {
        &self.changes
    }

    /// The same record with `changes` for its own.
    pub(super) fn with_changes(self, changes: Vec<JsValue>) -> Self {
        Self { changes, ..self }
    }

    /// The record on one line. JSON escapes every line break but the two of Unicode's own, at
    /// which some readers split a file too (Python's `splitlines`).
    pub fn line(&self) -> String {
        let mut object = self.object.clone();
        let changes = JsValue::Array(self.changes.clone());
        object.insert("changes".to_string(), changes);
        json::stringify(&JsValue::Object(object))
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029")
    }
}

/// A column's text; nothing where it is empty.
fn text(value: Option<&Value>) -> Option<String> {
    let value = value.filter(|value| !value.is_null())?;
    Some(js_to_string(&in_order_of(None, value))).filter(|text| !text.is_empty())
}

/// The item at `at` of a list.
fn item_of(list: Option<&JsValue>, at: usize) -> Option<&JsValue> {
    match list? {
        JsValue::Array(items) => items.get(at),
        _ => None,
    }
}

/// `value` as JavaScript writes it, the keys of its objects in the order they have in `written`,
/// the text it was read from: a value is worked on with its keys sorted.
fn in_order_of(written: Option<&JsValue>, value: &Value) -> JsValue {
    match value {
        Value::Null => JsValue::Null,
        Value::Bool(flag) => JsValue::Bool(*flag),
        Value::Number(number) => JsValue::Number(number.as_f64().unwrap_or(f64::NAN)),
        Value::String(text) => JsValue::String(text.clone()),
        Value::Array(items) => {
            let items = items.iter().enumerate();
            let items = items.map(|(at, item)| in_order_of(item_of(written, at), item));
            JsValue::Array(items.collect())
        }
        Value::Object(object) => {
            let written = written.and_then(JsValue::as_object);
            let keys = written.map(JsObject::keys).unwrap_or_default();
            let keys = keys.iter().chain(object.keys());
            let mut ordered = JsObject::new();
            for (key, item) in keys.filter_map(|key| Some((key, object.get(key)?))) {
                if !ordered.contains_key(key) {
                    let written = written.and_then(|written| written.get(key));
                    ordered.insert(key.clone(), in_order_of(written, item));
                }
            }
            JsValue::Object(ordered)
        }
    }
}

/// One change of an entry as it is sent: its field, what this held before and after where the
/// entry says so, and the lines that say what changed. Nothing for one that names no field.
fn sent_change(change: &Value, written: Option<&JsValue>, version: u8) -> Option<JsValue> {
    let mut sent = JsObject::new();
    let field = text(change.get("field"))?;
    sent.insert("field".to_string(), JsValue::String(field));
    for side in ["oldValue", "newValue"] {
        if let Some(value) = change.get(side) {
            let written = written.and_then(|written| written.as_object()?.get(side));
            sent.insert(side.to_string(), in_order_of(written, value));
        }
    }
    if version >= SUMMARY_VERSION {
        let lines = change["summary"].as_array().into_iter().flatten();
        let lines = lines.filter_map(|line| line.as_str().filter(|line| !js_trim(line).is_empty()));
        let lines: Vec<JsValue> = lines
            .map(|line| JsValue::String(line.to_string()))
            .collect();
        let lines = Some(lines).filter(|lines| !lines.is_empty());
        sent.insert(
            "summary".to_string(),
            lines.map_or(JsValue::Null, JsValue::Array),
        );
    }
    Some(JsValue::Object(sent))
}

#[cfg(test)]
mod tests {
    use super::super::testing::{items, node, records_of, text, TestResult};
    use super::*;
    use serde_json::json;

    /// The line of an entry is the one Node wrote for it, byte for byte, in each version: the
    /// order of the keys, its own and those of the values in it, times, typed values, what is
    /// missing or empty, and the characters at which a reader could split it.
    #[test]
    fn the_line_of_an_entry_is_the_one_node_wrote() -> TestResult {
        let node = node()?;
        for version in 1..=AUDIT_LOG_EXPORT_SCHEMA_VERSION {
            let sent = records_of(&node["rows"], version);
            let sent: Vec<String> = sent.iter().map(AuditExportRecord::line).collect();
            let wrote = items(&node["lines"][version.to_string()]);
            assert_eq!(sent.len(), wrote.len());
            for (sent, wrote) in sent.iter().zip(wrote) {
                assert_eq!(sent, text(wrote));
                assert_eq!(sent.lines().count(), 1);
            }
        }
        Ok(())
    }

    /// A test is an entry like any other, but for its id and its time.
    #[test]
    fn a_test_is_the_entry_node_sent() -> TestResult {
        let node = node()?;
        let project = Uuid::parse_str(text(&node["rows"][0]["projectId"]))?;
        let now = DateTime::parse_from_rfc3339("2026-12-23T16:50:42.007Z")?;
        for version in 1..=AUDIT_LOG_EXPORT_SCHEMA_VERSION {
            let wrote = items(&node["tests"][version.to_string()]);
            for (project, wrote) in [Some(project), None].into_iter().zip(wrote) {
                let sent = AuditExportRecord::of_test(project, version, now.into());
                let known: Value = serde_json::from_str(text(wrote))?;
                assert_eq!(
                    sent.line().replace(sent.id(), text(&known["id"])),
                    text(wrote)
                );
            }
        }
        Ok(())
    }

    /// An entry that has no id or no time cannot be placed, and one is not made up.
    #[test]
    fn an_entry_that_cannot_be_placed_is_left_out() {
        let row = json!({ "_id": "a", "createdAt": "2026-12-23 16:50:42", "changes": "[]" });
        let record_of = |row: &Value| AuditExportRecord::of_entry(row, row, 1);
        assert!(record_of(&row).is_some());
        for (key, value) in [
            ("_id", Value::Null),
            ("_id", json!("")),
            ("createdAt", Value::Null),
            ("createdAt", json!("yesterday")),
        ] {
            let mut row = row.clone();
            row[key] = value;
            assert_eq!(record_of(&row), None, "{row}");
        }
        // Changes that ClickHouse answers as a list, or whose text is of none, have the order they
        // come in.
        let mut row = row;
        row["changes"] = json!([{ "field": "a", "newValue": { "x": 1 } }]);
        for stored in [&row, &json!({ "changes": "{}" })] {
            let record = AuditExportRecord::of_entry(&row, stored, 1);
            let line = record.map(|record| record.line()).unwrap_or_default();
            let ends = r#""changes":[{"field":"a","newValue":{"x":1}}]}"#;
            assert!(line.ends_with(ends), "{line}");
        }
    }

    /// Nobody chose the shape of a version this release does not know.
    #[test]
    fn an_unknown_version_is_sent_as_the_first() {
        for (asked, sent) in [(1, 1), (2, 2), (3, 3), (0, 1), (4, 1), (-1, 1), (300, 1)] {
            assert_eq!(audit_export_version(asked), sent);
        }
    }
}
