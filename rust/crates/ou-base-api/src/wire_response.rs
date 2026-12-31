//! OneUptime HTTP JSON wire-response encoding matching Node's
//! `BaseModel.toJSON` / `JSONFunctions.serialize`.
//!
//! Internally `ou-db-pg` stores and returns raw PostgreSQL JSON scalars
//! (`"color": "#16a34a"`, `"projectId": "<uuid>"`, `"apiKey": "<raw>"`,
//! `"createdAt": "2026-..."`). On the HTTP wire, OneUptime clients (the React
//! dashboards via `DatabaseBaseModel.fromJSON`, the Terraform and Crossplane
//! providers, `@oneuptime/sdk`, and E2E scripts) expect typed columns to be
//! wrapped in their `{ "_type": "<ObjectType>", "value": ... }` envelopes while
//! `_id`, plain text/slug/enum/boolean/number/JSON columns, and `null` values
//! remain bare JSON values.

use chrono::{DateTime, Datelike as _, SecondsFormat, Utc};
use ou_db_pg::PgRow;
use ou_schema_ir::{
    answer_envelope, find_pg_table, AnswerEnvelope, EnvelopeValue, PgTableDescriptor,
};
use ou_wire::{restriction_type_in_answer, with_signed_year};
use serde_json::{json, Map, Value};

/// Maximum recursion depth when encoding nested `Entity` / `EntityArray`
/// relation payloads returned by `get-list` / `get-item`.
const MAX_RELATION_DEPTH: usize = 8;

/// Fixed non-empty sentinel emitted over HTTP for `hashed` columns that are not
/// `shownOnce` (such as `Dashboard.masterPassword`, `StatusPage.masterPassword`,
/// and `StatusPagePrivateUser.password`). Clients that check `Boolean(record.masterPassword)`
/// continue to see whether a password is set without ever receiving the stored digest.
pub(crate) const REDACTED_HASHED_SENTINEL: &str = "********";

/// Returns whether `table`'s `key` column is a stored hash that must never be
/// returned verbatim over the HTTP wire.
pub(crate) fn is_redacted_hashed_column(table: &PgTableDescriptor, key: &str) -> bool {
    table
        .find_column(key)
        .is_some_and(|col| col.hashed && !col.shown_once)
}

fn redact_hashed_value(value: Value) -> Value {
    match value {
        Value::String(ref text) if !text.is_empty() => {
            Value::String(REDACTED_HASHED_SENTINEL.to_string())
        }
        Value::Object(mut map) => {
            if let Some(Value::String(text)) = map.get("value") {
                if !text.is_empty() {
                    map.insert(
                        "value".to_string(),
                        Value::String(REDACTED_HASHED_SENTINEL.to_string()),
                    );
                }
            }
            Value::Object(map)
        }
        other => other,
    }
}

/// Recursively redacts hashed non-`shownOnce` columns on `value` for CSV export,
/// including nested `Entity` and `EntityArray` relation payloads up to `MAX_RELATION_DEPTH`.
pub(crate) fn redact_hashed_value_for_column(
    table: &PgTableDescriptor,
    key: &str,
    value: &Value,
) -> Value {
    redact_hashed_for_column_depth(table, key, value, 0)
}

fn redact_hashed_row_depth(
    table: &PgTableDescriptor,
    row: &Map<String, Value>,
    depth: usize,
) -> Value {
    let mut out = Map::with_capacity(row.len());
    for (k, v) in row {
        out.insert(
            k.clone(),
            redact_hashed_for_column_depth(table, k, v, depth),
        );
    }
    Value::Object(out)
}

fn redact_hashed_for_column_depth(
    table: &PgTableDescriptor,
    key: &str,
    value: &Value,
    depth: usize,
) -> Value {
    if value.is_null() {
        return Value::Null;
    }
    if is_redacted_hashed_column(table, key) {
        return redact_hashed_value(value.clone());
    }
    if depth < MAX_RELATION_DEPTH {
        if let Some(rel) = table.relations().iter().find(|r| r.property_name == key) {
            if let Some(target) = find_pg_table(rel.target_table) {
                match value {
                    Value::Object(child) if !map_is_already_typed_envelope(child) => {
                        return redact_hashed_row_depth(target, child, depth + 1);
                    }
                    Value::Array(items) => {
                        let redacted_items = items
                            .iter()
                            .map(|item| match item {
                                Value::Object(child) if !map_is_already_typed_envelope(child) => {
                                    redact_hashed_row_depth(target, child, depth + 1)
                                }
                                other => other.clone(),
                            })
                            .collect();
                        return Value::Array(redacted_items);
                    }
                    _ => {}
                }
            }
        }
    }
    value.clone()
}

/// Encodes a single `PgRow` for HTTP JSON responses (`create`, `get-list`,
/// `get-item`), wrapping typed scalar columns and nested relation rows in
/// their OneUptime `{ "_type": ..., "value": ... }` envelopes.
///
/// Idempotent: values that are `null` or already carry a `"_type"` envelope
/// are preserved as-is. The bytes of a file stay as the server holds them:
/// [`ou_wire::AsSent`] writes them as clients read them.
pub fn encode_row_for_wire(table: &'static PgTableDescriptor, row: PgRow) -> PgRow {
    encode_row_depth(table, row, 0)
}

fn encode_row_depth(table: &'static PgTableDescriptor, row: PgRow, depth: usize) -> PgRow {
    let mut out = Map::with_capacity(row.len());
    for (key, value) in row {
        let encoded = encode_field(table, &key, value, depth);
        out.insert(key, encoded);
    }
    out
}

fn encode_field(table: &'static PgTableDescriptor, key: &str, value: Value, depth: usize) -> Value {
    if value.is_null() {
        return value;
    }

    let value = if is_redacted_hashed_column(table, key) {
        redact_hashed_value(value)
    } else {
        value
    };

    // Preserve any value already carrying a OneUptime `_type` wire envelope
    // (for example JSONB domain objects like `MonitorSteps`, or values already
    // passed in wrapped form during `create`).
    if is_already_typed_envelope(&value) {
        return restriction_type_in_answer(value);
    }

    // Recursively encode hydrated relation objects / arrays (`Entity` / `EntityArray`).
    if depth < MAX_RELATION_DEPTH {
        if let Some(rel) = table.relations().iter().find(|r| r.property_name == key) {
            if let Some(target) = find_pg_table(rel.target_table) {
                match value {
                    Value::Object(child) => {
                        return Value::Object(encode_row_depth(target, child, depth + 1));
                    }
                    Value::Array(items) => {
                        let encoded_items = items
                            .into_iter()
                            .map(|item| match item {
                                Value::Object(child) if !map_is_already_typed_envelope(&child) => {
                                    Value::Object(encode_row_depth(target, child, depth + 1))
                                }
                                other => other,
                            })
                            .collect();
                        return Value::Array(encoded_items);
                    }
                    other => return other,
                }
            }
        }
    }

    let Some(col) = table.find_column(key) else {
        return value;
    };

    let Some(envelope) = answer_envelope(table.table_name, col) else {
        return value;
    };

    wrap_scalar(envelope, value)
}

fn map_is_already_typed_envelope(map: &Map<String, Value>) -> bool {
    map.get("_type").and_then(Value::as_str).is_some()
}

fn is_already_typed_envelope(value: &Value) -> bool {
    value.as_object().is_some_and(map_is_already_typed_envelope)
}

/// A moment after the year 9999, which has a sign.
const SIGNED_YEAR: &str = "%Y-%m-%dT%H:%M:%S%.f%#z";

/// `at` as JavaScript's `toISOString` writes it: a year after 9999 with a sign and six digits.
fn iso(at: DateTime<Utc>) -> String {
    match at.year() {
        year @ 10_000.. => format!("+{year:06}{}", at.format("-%m-%dT%H:%M:%S%.3fZ")),
        _ => at.to_rfc3339_opts(SecondsFormat::Millis, true),
    }
}

/// `value` in `envelope`. A value of another type than the envelope holds stays as it is.
fn wrap_scalar(envelope: AnswerEnvelope, value: Value) -> Value {
    let value = match (envelope.value, value) {
        (EnvelopeValue::Text | EnvelopeValue::Decimal, text @ Value::String(_)) => text,
        (EnvelopeValue::DateTime, Value::String(text)) => Value::String(
            DateTime::parse_from_rfc3339(&text)
                .or_else(|_| DateTime::parse_from_str(&with_signed_year(&text), SIGNED_YEAR))
                .map(|dt| iso(dt.to_utc()))
                .unwrap_or(text),
        ),
        (EnvelopeValue::Number, number @ Value::Number(_)) => number,
        (EnvelopeValue::Number, Value::String(text)) => {
            text.parse::<i64>().map_or(Value::String(text), Value::from)
        }
        (EnvelopeValue::Decimal, Value::Number(number)) => Value::String(number.to_string()),
        (_, other) => return other,
    };
    json!({ "_type": envelope.type_name, "value": value })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_schema_ir::find_pg_table;

    fn row_of(val: Value) -> PgRow {
        val.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_moment_after_the_year_9999_is_one_that_javascript_reads() {
        let Some(overrides) = find_pg_table("OnCallDutyPolicyUserOverride") else {
            return;
        };
        for (stored, wire) in [
            ("10000-01-01T04:59:00+00:00", "+010000-01-01T04:59:00.000Z"),
            (
                "10000-01-01T04:59:00.5+01:00",
                "+010000-01-01T03:59:00.500Z",
            ),
            ("9999-12-31T23:59:00+00:00", "9999-12-31T23:59:00.000Z"),
            ("infinity", "infinity"),
        ] {
            let encoded = encode_row_for_wire(overrides, row_of(json!({ "endsAt": stored })));
            let expected = json!({ "_type": "DateTime", "value": wire });
            assert_eq!(encoded["endsAt"], expected);
        }
    }

    /// A schedule's layer, also where it comes with another record, and an on-call rule.
    #[test]
    fn active_hours_name_their_type_under_both_spellings() -> Result<(), &'static str> {
        for kind in ["None", "Daily", "Weekly"] {
            let stored = json!({
                "_type": "RestrictionTimes",
                "value": { "restrictionType": kind, "weeklyRestrictionTimes": [] },
            });
            let mut answered = stored.clone();
            answered["value"]["restictionType"] = json!(kind);
            let layer = json!({ "restrictionTimes": stored });
            for (table, row, at) in [
                (
                    "OnCallDutyPolicyScheduleLayer",
                    layer.clone(),
                    "/restrictionTimes",
                ),
                (
                    "OnCallDutyPolicyScheduleLayerUser",
                    json!({ "onCallDutyPolicyScheduleLayer": layer }),
                    "/onCallDutyPolicyScheduleLayer/restrictionTimes",
                ),
                (
                    "AlertOnCallRule",
                    json!({ "workingHours": stored }),
                    "/workingHours",
                ),
            ] {
                let encoded = encode_row_for_wire(find_pg_table(table).ok_or(table)?, row_of(row));
                assert_eq!(Value::Object(encoded).pointer(at), Some(&answered));
            }
        }
        Ok(())
    }

    #[test]
    fn encodes_api_key_and_label_and_nested_relations_to_wire_format() {
        let Some(api_key_table) = find_pg_table("ApiKey") else {
            return;
        };
        let encoded = encode_row_for_wire(
            api_key_table,
            row_of(json!({
                "_id": "11111111-1111-4111-8111-111111111111",
                "projectId": "22222222-2222-4222-8222-222222222222",
                "name": "CI Key",
                "apiKey": "raw-secret-uuid",
                "apiKeyHint": "uuid",
                "expiresAt": "2027-12-14T23:52:28.884146+00:00",
                "createdAt": "2026-12-14T23:52:28Z",
                "isEnabled": true,
                "deletedAt": null
            })),
        );
        assert_eq!(
            encoded["_id"],
            json!("11111111-1111-4111-8111-111111111111")
        );
        assert_eq!(
            encoded["projectId"],
            json!({ "_type": "ObjectID", "value": "22222222-2222-4222-8222-222222222222" })
        );
        assert_eq!(encoded["name"], json!("CI Key"));
        assert_eq!(
            encoded["apiKey"],
            json!({ "_type": "HashedString", "value": "raw-secret-uuid" })
        );
        assert_eq!(encoded["apiKeyHint"], json!("uuid"));
        assert_eq!(
            encoded["expiresAt"],
            json!({ "_type": "DateTime", "value": "2027-12-14T23:52:28.884Z" })
        );
        assert_eq!(
            encoded["createdAt"],
            json!({ "_type": "DateTime", "value": "2026-12-14T23:52:28.000Z" })
        );
        assert_eq!(encoded["isEnabled"], json!(true));
        assert_eq!(encoded["deletedAt"], Value::Null);

        // Idempotent when called a second time.
        let encoded_again = encode_row_for_wire(api_key_table, encoded.clone());
        assert_eq!(encoded_again, encoded);

        // Nested relations (Monitor -> labels -> Color + _id).
        let Some(monitor_table) = find_pg_table("Monitor") else {
            return;
        };
        let mon = encode_row_for_wire(
            monitor_table,
            row_of(json!({
                "_id": "33333333-3333-4333-8333-333333333333",
                "name": "Homepage",
                "labels": [
                    {
                        "_id": "44444444-4444-4444-8444-444444444444",
                        "name": "Production",
                        "color": "#16a34a"
                    }
                ],
                "monitorSteps": { "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [] } }
            })),
        );
        assert_eq!(mon["_id"], json!("33333333-3333-4333-8333-333333333333"));
        assert_eq!(
            mon["labels"][0]["_id"],
            json!("44444444-4444-4444-8444-444444444444")
        );
        assert_eq!(
            mon["labels"][0]["color"],
            json!({ "_type": "Color", "value": "#16a34a" })
        );
        assert_eq!(mon["monitorSteps"]["_type"], json!("MonitorSteps"));
    }

    #[test]
    fn preserves_plain_string_exceptions_and_numeric_overrides() {
        if let Some(mcp_table) = find_pg_table("ExternalMcpServer") {
            let encoded = encode_row_for_wire(
                mcp_table,
                row_of(json!({
                    "url": "https://mcp.example.com",
                    "oauthTokenUrl": "https://auth.example.com/token"
                })),
            );
            assert_eq!(encoded["url"], json!("https://mcp.example.com"));
            assert_eq!(
                encoded["oauthTokenUrl"],
                json!("https://auth.example.com/token")
            );
        }

        if let Some(smtp_table) = find_pg_table("ProjectSMTPConfig") {
            let encoded = encode_row_for_wire(
                smtp_table,
                row_of(json!({
                    "port": 587,
                    "fromEmail": "alerts@example.com"
                })),
            );
            assert_eq!(encoded["port"], json!({ "_type": "Port", "value": 587 }));
            assert_eq!(
                encoded["fromEmail"],
                json!({ "_type": "Email", "value": "alerts@example.com" })
            );
        }

        if let Some(user_table) = find_pg_table("User") {
            let encoded = encode_row_for_wire(
                user_table,
                row_of(json!({
                    "_id": "55555555-5555-4555-8555-555555555555",
                    "name": "Ada Lovelace",
                    "email": "ada@example.com",
                    "newUnverifiedTemporaryEmail": "pending@example.com",
                    "companyPhoneNumber": "+15551234567"
                })),
            );
            assert_eq!(
                encoded["name"],
                json!({ "_type": "Name", "value": "Ada Lovelace" })
            );
            assert_eq!(
                encoded["email"],
                json!({ "_type": "Email", "value": "ada@example.com" })
            );
            assert_eq!(
                encoded["newUnverifiedTemporaryEmail"],
                json!("pending@example.com")
            );
            assert_eq!(
                encoded["companyPhoneNumber"],
                json!({ "_type": "Phone", "value": "+15551234567" })
            );
        }

        if let Some(billing_table) = find_pg_table("TelemetryUsageBilling") {
            let encoded = encode_row_for_wire(
                billing_table,
                row_of(json!({
                    "dataIngestedInGB": 12.5,
                    "totalCostInUSD": "42.00"
                })),
            );
            assert_eq!(
                encoded["dataIngestedInGB"],
                json!({ "_type": "Decimal", "value": "12.5" })
            );
            assert_eq!(
                encoded["totalCostInUSD"],
                json!({ "_type": "Decimal", "value": "42.00" })
            );
        }

        // A number sent as text, and a value the envelope does not hold.
        let envelope = |type_name, value| AnswerEnvelope { type_name, value };
        for (envelope, value, answered) in [
            (
                envelope("Port", EnvelopeValue::Number),
                json!("587"),
                json!({ "_type": "Port", "value": 587 }),
            ),
            (
                envelope("Port", EnvelopeValue::Number),
                json!("not-a-port"),
                json!({ "_type": "Port", "value": "not-a-port" }),
            ),
            (
                envelope("Port", EnvelopeValue::Number),
                json!(true),
                json!(true),
            ),
            (
                envelope("Domain", EnvelopeValue::Text),
                json!(42),
                json!(42),
            ),
            (
                envelope("Decimal", EnvelopeValue::Decimal),
                json!(false),
                json!(false),
            ),
            (
                envelope("DateTime", EnvelopeValue::DateTime),
                json!(1234),
                json!(1234),
            ),
        ] {
            assert_eq!(wrap_scalar(envelope, value), answered);
        }

        if let Some(domain_table) = find_pg_table("Domain") {
            let encoded =
                encode_row_for_wire(domain_table, row_of(json!({ "domain": "acme.test" })));
            assert_eq!(
                encoded["domain"],
                json!({ "_type": "Domain", "value": "acme.test" })
            );
        }
        if let Some(probe_table) = find_pg_table("Probe") {
            let encoded =
                encode_row_for_wire(probe_table, row_of(json!({ "probeVersion": "18.8.0" })));
            assert_eq!(
                encoded["probeVersion"],
                json!({ "_type": "Version", "value": "18.8.0" })
            );
        }
        if let Some(inc_table) = find_pg_table("Incident") {
            let encoded = encode_row_for_wire(
                inc_table,
                row_of(json!({
                    "currentIncidentState": { "name": "Investigating", "color": "#e74c3c" }
                })),
            );
            assert_eq!(
                encoded["currentIncidentState"]["color"],
                json!({ "_type": "Color", "value": "#e74c3c" })
            );
        }
    }

    /// `A4-T1-05`: `GlobalConfig`, `ProjectSMTPConfig`, and `PromoCode` typed wrapping parity.
    #[test]
    fn encodes_global_config_project_smtp_config_and_promo_code_wire_kinds() {
        if let Some(global_cfg) = find_pg_table("GlobalConfig") {
            let encoded = encode_row_for_wire(
                global_cfg,
                row_of(json!({
                    "smtpHost": "smtp.example.com",
                    "smtpTokenUrl": "https://login.microsoftonline.com/tenant/oauth2/v2.0/token"
                })),
            );
            assert_eq!(
                encoded["smtpHost"],
                json!({ "_type": "Hostname", "value": "smtp.example.com" })
            );
            assert_eq!(
                encoded["smtpTokenUrl"],
                json!("https://login.microsoftonline.com/tenant/oauth2/v2.0/token")
            );
        }

        if let Some(project_smtp) = find_pg_table("ProjectSMTPConfig") {
            let encoded = encode_row_for_wire(
                project_smtp,
                row_of(json!({
                    "hostname": "mail.example.org",
                    "tokenUrl": "https://oauth2.googleapis.com/token"
                })),
            );
            assert_eq!(
                encoded["hostname"],
                json!({ "_type": "Hostname", "value": "mail.example.org" })
            );
            assert_eq!(
                encoded["tokenUrl"],
                json!("https://oauth2.googleapis.com/token")
            );
        }

        if let Some(promo_code) = find_pg_table("PromoCode") {
            let encoded = encode_row_for_wire(
                promo_code,
                row_of(json!({
                    "userEmail": "founder@example.com"
                })),
            );
            assert_eq!(
                encoded["userEmail"],
                json!({ "_type": "Email", "value": "founder@example.com" })
            );
        }
    }

    #[test]
    fn redacts_stored_password_hashes_on_wire_while_preserving_presence_and_shown_once_keys() {
        for (table_name, col_name) in [
            ("Dashboard", "masterPassword"),
            ("StatusPage", "masterPassword"),
            ("StatusPagePrivateUser", "password"),
        ] {
            let Some(table) = find_pg_table(table_name) else {
                continue;
            };
            let encoded = encode_row_for_wire(
                table,
                row_of(json!({
                    col_name: "legacy-sha256-or-scrypt-digest-must-not-leak"
                })),
            );
            assert_eq!(
                encoded[col_name],
                json!({ "_type": "HashedString", "value": REDACTED_HASHED_SENTINEL }),
                "{table_name}.{col_name} must redact raw digest"
            );
            let already_wrapped = encode_row_for_wire(
                table,
                row_of(json!({
                    col_name: { "_type": "HashedString", "value": "raw-digest" }
                })),
            );
            assert_eq!(
                already_wrapped[col_name],
                json!({ "_type": "HashedString", "value": REDACTED_HASHED_SENTINEL }),
                "{table_name}.{col_name} wrapped envelope must redact raw digest"
            );
            let empty = encode_row_for_wire(table, row_of(json!({ col_name: Value::Null })));
            assert_eq!(empty[col_name], Value::Null);
            let csv = crate::router::render_rows_as_csv_for_table(
                table,
                &[row_of(json!({ col_name: "secret-digest-hex" }))],
            );
            assert!(
                !csv.contains("secret-digest-hex"),
                "{table_name}.{col_name} CSV must not leak raw digest: {csv}"
            );
            assert!(
                csv.contains(REDACTED_HASHED_SENTINEL),
                "{table_name}.{col_name} CSV should contain sentinel: {csv}"
            );
        }
    }
}
