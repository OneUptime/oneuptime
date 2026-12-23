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

use chrono::{DateTime, SecondsFormat};
use ou_db_pg::PgRow;
use ou_schema_ir::{find_pg_table, PgColumnDescriptor, PgTableDescriptor};
use serde_json::{json, Map, Value};

/// Maximum recursion depth when encoding nested `Entity` / `EntityArray`
/// relation payloads returned by `get-list` / `get-item`.
const MAX_RELATION_DEPTH: usize = 8;

/// Wire wrapper shape expected by OneUptime clients for a typed column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WireKind {
    /// `{ "_type": tag, "value": "<string>" }`.
    String(&'static str),
    /// `{ "_type": "DateTime", "value": "<RFC3339 UTC millis Z>" }`.
    DateTime,
    /// `{ "_type": tag, "value": <number> }` (`Port`, `PositiveNumber`).
    Number(&'static str),
    /// `{ "_type": "Decimal", "value": "<string>" }` (`Decimal.toJSON()`).
    Decimal,
}

/// Encodes a single `PgRow` for HTTP JSON responses (`create`, `get-list`,
/// `get-item`), wrapping typed scalar columns and nested relation rows in
/// their OneUptime `{ "_type": ..., "value": ... }` envelopes.
///
/// Idempotent: values that are `null` or already carry a `"_type"` envelope
/// are preserved as-is.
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

    // Preserve any value already carrying a OneUptime `_type` wire envelope
    // (for example JSONB domain objects like `MonitorSteps`, or values already
    // passed in wrapped form during `create`).
    if is_already_typed_envelope(&value) {
        return value;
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

    let Some(kind) = wire_kind_for(table.table_name, col) else {
        return value;
    };

    wrap_scalar(kind, value)
}

fn map_is_already_typed_envelope(map: &Map<String, Value>) -> bool {
    map.get("_type").and_then(Value::as_str).is_some()
}

fn is_already_typed_envelope(value: &Value) -> bool {
    value.as_object().is_some_and(map_is_already_typed_envelope)
}

/// Maps `(table_name, column)` to its OneUptime wire wrapper matching Node's
/// `DatabaseBaseModel` TypeScript runtime types and `BaseModel.toJSON`.
fn wire_kind_for(table_name: &str, col: &PgColumnDescriptor) -> Option<WireKind> {
    // Primary key `_id` is always a bare string (`DatabaseBaseModel._id?: string`).
    if col.name == "_id" {
        return None;
    }

    // Columns whose `@TableColumn({ type })` names a typed concept for docs/UI
    // metadata, but whose model property in TypeScript is a plain `string`
    // (no `SerializableObject` wrapper on the wire).
    if is_plain_string_column(table_name, col.name) {
        return None;
    }

    // Columns whose `@TableColumn({ type })` is `Number`, `SmallPositiveNumber`, or `ShortText`,
    // but whose model property uses a typed `DatabaseProperty` class on the wire.
    match (table_name, col.name) {
        ("GlobalConfig", "smtpHost") | ("ProjectSMTPConfig", "hostname") => {
            return Some(WireKind::String("Hostname"));
        }
        ("PromoCode", "userEmail") => {
            return Some(WireKind::String("Email"));
        }
        ("GlobalConfig", "smtpPort") | ("ProjectSMTPConfig", "port") => {
            return Some(WireKind::Number("Port"));
        }
        ("Project", "unpaidSubscriptionNotificationCount") => {
            return Some(WireKind::Number("PositiveNumber"));
        }
        ("MarketplaceCharge", "amountInUSD")
        | ("MarketplaceSubscription", "unreportedUsageInUSD")
        | (
            "TelemetryUsageBilling",
            "dataIngestedInGB" | "exceptionDataIngestedInGB" | "totalCostInUSD",
        ) => {
            return Some(WireKind::Decimal);
        }
        _ => {}
    }

    match col.column_type? {
        "Object ID" => Some(WireKind::String("ObjectID")),
        "Color" => Some(WireKind::String("Color")),
        "Date" => Some(WireKind::DateTime),
        "Domain" => Some(WireKind::String("Domain")),
        "Email" => Some(WireKind::String("Email")),
        "Hashed String" => Some(WireKind::String("HashedString")),
        "Name" => Some(WireKind::String("Name")),
        "Phone" => Some(WireKind::String("Phone")),
        "Short URL" | "URL" => Some(WireKind::String("URL")),
        "Version" => Some(WireKind::String("Version")),
        "IP" => Some(WireKind::String("IP")),
        "Port" => Some(WireKind::Number("Port")),
        _ => None,
    }
}

fn is_plain_string_column(table_name: &str, column_name: &str) -> bool {
    matches!(
        (table_name, column_name),
        (
            "DeletedProject",
            "projectDeletedByUserName" | "projectCreatedByUserName"
        ) | ("ExternalMcpServer", "url" | "oauthTokenUrl")
            | ("GlobalConfig", "smtpTokenUrl")
            | ("LlmProvider", "baseUrl")
            | (
                "MarketplaceSubscription",
                "purchaserEmail" | "claimTokenHash"
            )
            | ("OpenSourceDeployment", "email" | "companyPhoneNumber")
            | ("ProjectSCIMLog", "affectedUserEmail")
            | ("ProjectSMTPConfig", "tokenUrl")
            | ("StatusPageSCIMLog", "affectedUserEmail")
            | ("User", "newUnverifiedTemporaryEmail")
            | ("VercelMarketplaceInstallation", "contactEmail")
            | ("WorkflowVariable", "oauthTokenUrl")
    )
}

fn wrap_scalar(kind: WireKind, value: Value) -> Value {
    match kind {
        WireKind::String(tag) => match value {
            Value::String(s) => json!({ "_type": tag, "value": s }),
            other => other,
        },
        WireKind::DateTime => match value {
            Value::String(s) => {
                let normalized = DateTime::parse_from_rfc3339(&s)
                    .map(|dt| dt.to_utc().to_rfc3339_opts(SecondsFormat::Millis, true))
                    .unwrap_or(s);
                json!({ "_type": "DateTime", "value": normalized })
            }
            other => other,
        },
        WireKind::Number(tag) => match value {
            Value::Number(n) => json!({ "_type": tag, "value": n }),
            Value::String(s) => match s.parse::<i64>() {
                Ok(n) => json!({ "_type": tag, "value": n }),
                Err(_) => json!({ "_type": tag, "value": s }),
            },
            other => other,
        },
        WireKind::Decimal => match value {
            Value::Number(n) => json!({ "_type": "Decimal", "value": n.to_string() }),
            Value::String(s) => json!({ "_type": "Decimal", "value": s }),
            other => other,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_schema_ir::find_pg_table;

    fn row_of(val: Value) -> PgRow {
        val.as_object().cloned().unwrap_or_default()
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

        // Exercise Domain, URL, Version, IP, Port (stringified & invalid), PositiveNumber,
        // and nested single-object relation encoding.
        assert_eq!(
            wrap_scalar(WireKind::String("Domain"), json!("example.com")),
            json!({ "_type": "Domain", "value": "example.com" })
        );
        assert_eq!(
            wrap_scalar(WireKind::String("Domain"), json!(42)),
            json!(42)
        );
        assert_eq!(
            wrap_scalar(WireKind::String("URL"), json!("https://example.com")),
            json!({ "_type": "URL", "value": "https://example.com" })
        );
        assert_eq!(
            wrap_scalar(WireKind::Number("Port"), json!("587")),
            json!({ "_type": "Port", "value": 587 })
        );
        assert_eq!(
            wrap_scalar(WireKind::Number("Port"), json!("not-a-port")),
            json!({ "_type": "Port", "value": "not-a-port" })
        );
        assert_eq!(
            wrap_scalar(WireKind::Number("Port"), json!(true)),
            json!(true)
        );
        assert_eq!(wrap_scalar(WireKind::Decimal, json!(false)), json!(false));
        assert_eq!(wrap_scalar(WireKind::DateTime, json!(1234)), json!(1234));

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
        // Exercise wire_kind_for directly across remaining table column types.
        for table_name in [
            "ShortLink",
            "StatusPageDomain",
            "TelemetryService",
            "ApiKey",
        ] {
            if let Some(t) = find_pg_table(table_name) {
                let _ = encode_row_for_wire(t, row_of(json!({})));
                for col in t.columns() {
                    let _ = wire_kind_for(t.table_name, col);
                }
            }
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
}
