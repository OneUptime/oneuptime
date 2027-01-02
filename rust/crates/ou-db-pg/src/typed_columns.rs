//! The columns Node reads through a type of its own (`DatabaseProperty`): an email address, a phone
//! number, a link, a domain, a version, a color and a person's name. And whole numbers, which
//! JavaScript reads as such however they are written, and dates, which an empty text clears.
//!
//! A write sends such a value as text or as `{"_type": "Email", "value": "..."}`. The typed form is
//! read before anything looks at the write ([`read_typed_values`]), as the request that holds it
//! is; the text once the hooks have run ([`store_typed_values`]), for some of them have their own
//! words for a value they cannot use. A filter is compared with what a write of the same text
//! stores ([`compared_as_stored`]).
//!
//! Any other text, number or JSON value may come in such an envelope too, which is taken off where
//! the value is bound. So it is taken off before anything looks at the write as well: a check that
//! finds an object where it reads a text takes it for no text, and lets by what is then stored.
//!
//! A record's custom fields hold plain values: a moment sent typed is stored as its text there.

use crate::id_values::is_blank_id;
use crate::metadata::{find_column, keeps_its_value_when_sent_empty, CUSTOM_FIELDS_COLUMN};
use crate::props::DbError;
use crate::query::unwrap_typed_wire_scalar;
use crate::query::values::out_of_envelope;
use crate::typed_values::{domain, email, phone, refused_value, url_from_string, version};
use ou_config::js;
use ou_schema_ir::{PgColumnDescriptor, PgTableDescriptor};
use ou_wire::{read_whole_numbers, ObjectType};
use serde_json::{Map, Value};
use std::borrow::Cow;

/// How a column reads its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Email,
    Phone,
    Url,
    Domain,
    Version,
    /// A color or a name: any text, and no value when it is empty.
    Text,
}

/// The columns declared as an address, a number or a name that are stored as they are typed. Node
/// checked one of them, `EmailLog.fromEmail`: the sender an email went out with, as the server's
/// settings have it. An email that went is not said to have failed because of it.
const STORED_AS_TYPED: [(&str, &str); 17] = [
    ("DeletedProject", "projectCreatedByUserName"),
    ("DeletedProject", "projectDeletedByUserName"),
    ("EmailLog", "fromEmail"),
    ("ExternalMcpServer", "oauthTokenUrl"),
    ("ExternalMcpServer", "url"),
    ("GlobalConfig", "sendgridFromEmail"),
    ("GlobalConfig", "smtpTokenUrl"),
    ("LlmProvider", "baseUrl"),
    ("MarketplaceSubscription", "purchaserEmail"),
    ("OpenSourceDeployment", "companyPhoneNumber"),
    ("OpenSourceDeployment", "email"),
    ("ProjectSCIMLog", "affectedUserEmail"),
    ("ProjectSMTPConfig", "tokenUrl"),
    ("StatusPageSCIMLog", "affectedUserEmail"),
    ("User", "tempAlertPhoneNumber"),
    ("VercelMarketplaceInstallation", "contactEmail"),
    ("WorkflowVariable", "oauthTokenUrl"),
];

fn kind_of(table_name: &str, column: &PgColumnDescriptor) -> Option<Kind> {
    let named = (table_name, column.name);
    if STORED_AS_TYPED.contains(&named) {
        return None;
    }
    // The one address declared as plain text.
    if named == ("PromoCode", "userEmail") {
        return Some(Kind::Email);
    }
    match column.column_type? {
        "Email" => Some(Kind::Email),
        "Phone" => Some(Kind::Phone),
        "URL" | "Short URL" => Some(Kind::Url),
        "Domain" => Some(Kind::Domain),
        "Version" => Some(Kind::Version),
        "Color" | "Name" => Some(Kind::Text),
        _ => None,
    }
}

impl Kind {
    /// What the column stores of `text`, or the words it is refused with.
    fn read(self, text: &str) -> Result<String, String> {
        match self {
            Kind::Email => email(text),
            Kind::Phone => phone(text),
            Kind::Url => url_from_string(text),
            Kind::Domain => domain(text),
            Kind::Version => version(text),
            Kind::Text => Ok(text.to_string()),
        }
    }

    /// `text` as the column stores it. A text the column would refuse is in none of its rows, but
    /// an address may have been stored before it was refused, in small letters as every other.
    fn compared(self, text: &str) -> String {
        self.read(text).unwrap_or_else(|_| match self {
            Kind::Email => js::trim(text).to_lowercase(),
            _ => text.to_string(),
        })
    }
}

/// The filters that hold a column's whole value, or a list of such values. Every other one looks
/// for a part of it, or for more or less than it.
const HOLD_WHOLE_VALUES: [ObjectType; 13] = [
    ObjectType::Domain,
    ObjectType::Email,
    ObjectType::EqualTo,
    ObjectType::EqualToOrNull,
    ObjectType::Includes,
    ObjectType::IncludesAll,
    ObjectType::IncludesNone,
    ObjectType::IncludesNoneOrNull,
    ObjectType::NotEqual,
    ObjectType::NotEqualOrNull,
    ObjectType::Phone,
    ObjectType::URL,
    ObjectType::Version,
];

/// A filter on `column` with each value it is compared with as a write of the same text stores it,
/// so that somebody is found by the address they were added with, whatever its case.
pub(crate) fn compared_as_stored<'a>(
    table_name: &str,
    column: &PgColumnDescriptor,
    filter: &'a Value,
) -> Cow<'a, Value> {
    fn compared(kind: Kind, filter: &Value) -> Value {
        match filter {
            Value::String(text) => Value::String(kind.compared(text)),
            Value::Array(values) => values.iter().map(|value| compared(kind, value)).collect(),
            Value::Object(operator) => {
                let mut operator = operator.clone();
                let tag = operator.get("_type").and_then(Value::as_str);
                if tag
                    .and_then(ObjectType::parse)
                    .is_some_and(|tag| HOLD_WHOLE_VALUES.contains(&tag))
                {
                    if let Some(value) = operator.get_mut("value") {
                        *value = compared(kind, value);
                    }
                }
                Value::Object(operator)
            }
            _ => filter.clone(),
        }
    }
    match kind_of(table_name, column) {
        None | Some(Kind::Text) => Cow::Borrowed(filter),
        Some(kind) => Cow::Owned(compared(kind, filter)),
    }
}

/// The value inside a typed one (`{"_type": "Phone", "value": ...}`), and `None` for any other. A
/// typed list or object is none: it is refused where it is bound.
fn typed_value_mut(value: &mut Value) -> Option<&mut Value> {
    let inner = unwrap_typed_wire_scalar(value).ok()?;
    if !value.is_object() || inner.is_object() || inner.is_array() {
        return None;
    }
    let typed = value.as_object_mut()?;
    Some(typed.entry("value").or_insert(Value::Null))
}

/// The text of a value inside a typed one. Nothing, `0` and `false` are an empty text.
fn text_of(value: &Value) -> String {
    if js::truthy(value) {
        js::value_to_string(value)
    } else {
        String::new()
    }
}

/// Whether `value`, typed or not, is a text with nothing in it.
fn is_empty_text(value: &Value) -> bool {
    matches!(unwrap_typed_wire_scalar(value), Ok(Value::String(text)) if js::trim(&text).is_empty())
}

/// Whether `column` is a `HashedString` column in the schema (`column.hashed` or
/// `columnType == "Hashed String"` — e.g. `User.password`, `ApiKey.apiKey`,
/// `GlobalConfig.masterApiKey`). Matches Node's `DatabaseBaseModel.isHashedStringColumn`.
pub(crate) fn is_hashed_string_column(column: &PgColumnDescriptor) -> bool {
    column.hashed || column.column_type == Some("Hashed String")
}

/// Unwraps a dashboard `Password` field envelope (`{"_type": "HashedString", "value": ...}`)
/// sent to a non-hashed column (`!is_hashed_string_column(column)`) before hooks, RBAC,
/// encryption, and SQL binding run (Node's `JSONFunctions.deserialize` +
/// `DatabaseService.unwrapHashedStringValue`).
///
/// A missing or `null` `"value"` unwraps to `""` (matching `HashedString.fromJSON`), while
/// non-string values (arrays, nested objects, numbers) stay untouched so SQL binding rejects them.
pub(crate) fn unwrap_hashed_string_for_unhashed_column(
    column: &PgColumnDescriptor,
    value: &mut Value,
) {
    if is_hashed_string_column(column) {
        return;
    }
    let Some(obj) = value.as_object() else {
        return;
    };
    if obj.get("_type").and_then(Value::as_str) != Some(ObjectType::HashedString.as_str()) {
        return;
    }
    match obj.get("value") {
        Some(Value::String(text)) => {
            *value = Value::String(text.clone());
        }
        None | Some(Value::Null) => {
            *value = Value::String(String::new());
        }
        Some(_) => {}
    }
}

/// Takes the value that a write sends in an envelope (`{"_type": "Name", "value": ...}`) out of
/// it, as `column` stores it. It stays in one where that is read:
///
/// - for an ID, a switch and a date, whose checks know both forms;
/// - for a column that reads its text in a way of its own (`kind`), which is read next;
/// - for one that keeps a hash, as the envelope may say that the value is one;
/// - around a list or an object that is no text and no number, and is refused where it is bound.
fn take_out_of_envelope(
    column: &PgColumnDescriptor,
    kind: Option<Kind>,
    value: &mut Value,
) -> Result<(), DbError> {
    let inside = if column.column_type == Some("Object ID") {
        None
    } else {
        out_of_envelope(column, value)?
    };
    unwrap_hashed_string_for_unhashed_column(column, value);
    let Some(inside) = inside.filter(|_| value.is_object()) else {
        return Ok(());
    };
    let is_text = matches!(column.sql_type, "text" | "varchar");
    let says_it_is_hashed = is_hashed_string_column(column)
        && value.get("_type").and_then(Value::as_str) == Some(ObjectType::HashedString.as_str());
    let is_refused = (inside.is_object() || inside.is_array()) && column.sql_type != "jsonb";
    if matches!(column.sql_type, "boolean" | "timestamptz")
        || kind.is_some_and(|kind| kind != Kind::Text)
        || says_it_is_hashed
        || is_refused
    {
        return Ok(());
    }
    *value = match inside {
        // As it is bound. A secret that is no text is refused.
        Value::Number(_) | Value::Bool(_) if is_text && !column.encrypted && !column.hashed => {
            Value::String(inside.to_string())
        }
        inside => inside,
    };
    Ok(())
}

/// Reads the values a write sends typed (Node's `JSONFunctions.deserialize`): each becomes what its
/// column stores, or is refused. An address that is none, of a person or of a page, and a domain
/// without a name stay as they were sent, for a hook that has its own words for one and for
/// [`store_typed_values`]. A whole number written as a decimal one, `10.0`, becomes one, and an
/// empty text for a date is no date.
pub(crate) fn read_typed_values(
    table: &PgTableDescriptor,
    data: &mut Map<String, Value>,
) -> Result<(), DbError> {
    for (name, value) in data.iter_mut() {
        let Some(column) = find_column(table, name) else {
            continue;
        };
        let kind = kind_of(table.table_name, column);
        take_out_of_envelope(column, kind, value)?;
        if matches!(column.sql_type, "integer" | "int4" | "smallint" | "bigint") {
            read_whole_numbers(value);
        }
        if column.sql_type == "timestamptz" && is_empty_text(value) {
            *value = Value::Null;
        }
        if name == CUSTOM_FIELDS_COLUMN {
            read_typed_moments(value);
        }
        let Some(kind) = kind.filter(|kind| *kind != Kind::Text) else {
            continue;
        };
        let Some(typed) = typed_value_mut(value) else {
            continue;
        };
        let text = text_of(typed);
        match kind.read(&text) {
            // No address is completed to one of nothing, and none is stored.
            Ok(_) if kind == Kind::Url && text.is_empty() => *value = Value::String(text),
            Ok(stored) => *value = Value::String(stored),
            Err(_) if kind == Kind::Url => {}
            Err(_) if kind == Kind::Email && !js::trim(&text).is_empty() => {}
            Err(_) if kind == Kind::Domain && text.is_empty() => *typed = Value::String(text),
            Err(refusal) => return Err(DbError::BadData(refusal)),
        }
    }
    Ok(())
}

/// Makes each moment among custom fields that is sent typed (`{"_type": "DateTime", "value": ...}`,
/// as the API answers one) its text.
fn read_typed_moments(custom_fields: &mut Value) {
    for value in custom_fields
        .as_object_mut()
        .into_iter()
        .flat_map(Map::values_mut)
    {
        if value.get("_type").and_then(Value::as_str) == Some(ObjectType::DateTime.as_str()) {
            if let Some(text @ Value::String(_)) = value.get("value").cloned() {
                *value = text;
            }
        }
    }
}

/// Makes every typed column of a write what it stores (Node's `toDatabase`), or refuses the write.
/// An empty text is no value, an ID too, and so is an address of nothing but `https://`, which is
/// what an empty one is completed to. In an update of a secret it stays empty, which leaves the
/// secret as it is.
pub(crate) fn store_typed_values(
    table: &PgTableDescriptor,
    data: &mut Map<String, Value>,
    is_update: bool,
) -> Result<(), DbError> {
    for (name, value) in data.iter_mut() {
        let Some(column) = find_column(table, name) else {
            continue;
        };
        unwrap_hashed_string_for_unhashed_column(column, value);
        let nothing = if is_update && keeps_its_value_when_sent_empty(table, column) {
            Value::String(String::new())
        } else {
            Value::Null
        };
        if column.sql_type == "uuid" && !value.is_null() && is_blank_id(value) {
            *value = nothing;
            continue;
        }
        let Some(kind) = kind_of(table.table_name, column) else {
            continue;
        };
        let stored_value = |stored: String| {
            if kind == Kind::Url && stored == "https://" {
                nothing.clone()
            } else {
                Value::String(stored)
            }
        };
        if let Some(typed) = typed_value_mut(value) {
            if typed.is_null() {
                continue;
            }
            let text = text_of(typed);
            let stored = kind.read(&text).map_err(|refusal| {
                DbError::BadData(match kind {
                    Kind::Url => format!("URL {} is not in valid format.", refused_value(&text)),
                    _ => refusal,
                })
            })?;
            // An address was completed when it was read, and is not completed a second time.
            *typed = stored_value(if kind == Kind::Url { text } else { stored });
            continue;
        }
        if value.is_null() {
            continue;
        }
        if !js::truthy(value) {
            *value = nothing;
            continue;
        }
        // A list, or an object of another kind, is refused where it is bound.
        if value.is_array() || value.is_object() {
            continue;
        }
        let text = js::value_to_string(value);
        *value = stored_value(kind.read(&text).map_err(DbError::BadData)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::find_table;
    use crate::query::{bind_column_value, ParamBinder};
    use serde_json::json;
    use std::collections::HashSet;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The types of an envelope around a plain value.
    const SCALARS: [&str; 17] = [
        "ObjectID",
        "Decimal",
        "Name",
        "Email",
        "Phone",
        "Color",
        "Domain",
        "Version",
        "IP",
        "Route",
        "URL",
        "Permission",
        "Port",
        "Hostname",
        "HashedString",
        "DateTime",
        "PositiveNumber",
    ];

    /// What the last Node server stores of each value or refuses it with: the request's JSON read
    /// as its API reads it (`JSONFunctions.deserialize`), then the column's own transformer.
    const NODE: &str = include_str!("../tests/fixtures/typed_values.json");

    fn written(table: &str, column: &str, value: &Value) -> Result<Value, String> {
        let table = find_table(table).ok_or_else(|| format!("no {table}"))?;
        let mut data = Map::from_iter([(column.to_string(), value.clone())]);
        read_typed_values(table, &mut data).map_err(|error| error.to_string())?;
        store_typed_values(table, &mut data, false).map_err(|error| error.to_string())?;
        let stored = data.remove(column).unwrap_or_default();
        unwrap_typed_wire_scalar(&stored).map_err(|error| error.to_string())
    }

    #[test]
    fn a_custom_field_holds_the_text_of_a_moment_sent_typed() -> TestResult {
        let table = find_table("Incident").ok_or("no Incident")?;
        let file = json!({ "fileId": "00000000-0000-4000-8000-000000000001" });
        let mut data = json!({
            "customFields": {
                "Called": { "_type": "DateTime", "value": "2026-10-01T14:30:00.000Z" },
                "Due": "2026-10-01",
                "Plan": file,
                "Broken": { "_type": "DateTime" },
            }
        });
        read_typed_values(table, data.as_object_mut().ok_or("no write")?)
            .map_err(|error| error.to_string())?;
        assert_eq!(
            data["customFields"],
            json!({
                "Called": "2026-10-01T14:30:00.000Z",
                "Due": "2026-10-01",
                "Plan": file,
                "Broken": { "_type": "DateTime" },
            })
        );
        Ok(())
    }

    #[test]
    fn a_typed_column_stores_what_node_stored() -> TestResult {
        let cases: Vec<Value> = serde_json::from_str(NODE)?;
        let mut differences = Vec::new();
        let mut compared = 0;
        for case in &cases {
            let (table, column) = match case["type"].as_str() {
                Some("Email") => ("ProjectSMTPConfig", "fromEmail"),
                Some("Phone") => ("StatusPageSubscriber", "subscriberPhone"),
                Some("URL") => ("Service", "runbookUrl"),
                Some("Color") => ("Label", "color"),
                Some("Domain") => ("Domain", "domain"),
                Some("Version") => ("Probe", "probeVersion"),
                Some("Name") => ("User", "name"),
                other => return Err(format!("no column of {other:?}").into()),
            };
            // Node stored a number, a list or an object sent to one of these as text nobody typed
            // ("5", "[object Object]"): they are refused, see below.
            if !case["value"].is_string() && !case["value"].is_null() {
                continue;
            }
            compared += 1;
            let is_typed = case["typed"] == json!(true);
            let sent = if is_typed {
                json!({ "_type": case["type"], "value": case["value"] })
            } else {
                case["value"].clone()
            };
            let node = match case["refused"].as_str() {
                Some(refusal) => Err(refusal.to_string()),
                // An address of nothing is none, where Node kept "https://".
                None if case["stored"] == json!("https://") => Ok(Value::Null),
                // A typed color or name of nothing, where Node kept "".
                None if is_typed && !js::truthy(&case["value"]) => Ok(Value::Null),
                // An address whose host is where its path belongs ends in a `/` as every other.
                None if is_typed && case["value"] == json!("/relative") => {
                    Ok(json!("https://relative/"))
                }
                None if is_typed && case["value"] == json!("https:///x") => Ok(json!("https://x/")),
                None => Ok(case["stored"].clone()),
            };
            let rust = written(table, column, &sent);
            // Node names a blank address with its spaces.
            let same = match (&rust, &node) {
                (Err(rust), Err(node)) => rust.split_whitespace().eq(node.split_whitespace()),
                (rust, node) => rust == node,
            };
            if !same {
                differences.push(format!("{sent}\n  rust {rust:?}\n  node {node:?}"));
            }
        }
        assert!(differences.is_empty(), "{}", differences.join("\n"));
        assert!(compared > 380, "{compared}");
        Ok(())
    }

    #[test]
    fn a_value_that_is_no_text_is_read_as_its_text() -> TestResult {
        let number = json!(4155550100_u64);
        assert_eq!(
            written("StatusPageSubscriber", "subscriberPhone", &number)?,
            json!("4155550100")
        );
        for (table, column, value, refusal) in [
            (
                "ProjectSMTPConfig",
                "fromEmail",
                json!(5),
                "Email 5 is not in valid format.",
            ),
            (
                "StatusPageSubscriber",
                "subscriberPhone",
                json!({ "_type": "Phone", "value": 5 }),
                "Phone is not in valid format: 5",
            ),
            (
                "Probe",
                "probeVersion",
                json!(true),
                "Version is not in valid format.",
            ),
        ] {
            assert_eq!(
                written(table, column, &value),
                Err(refusal.to_string()),
                "{value}"
            );
        }
        assert_eq!(written("User", "name", &json!(0))?, Value::Null);
        // A list is left for the binder, which refuses it.
        for list in [
            json!(["a@example.com"]),
            json!({ "_type": "Email", "value": ["a@example.com"] }),
        ] {
            assert!(written("ProjectSMTPConfig", "fromEmail", &list)?.is_array());
        }
        Ok(())
    }

    /// Every link a page prints is one of these columns: none of them, of any table, takes an
    /// address that runs as a script.
    /// The settings may hold one from before addresses were checked, or come from the environment.
    #[test]
    fn the_log_of_an_email_keeps_the_sender_it_went_out_with() -> TestResult {
        let sender = json!("oneuptime@mailhost");
        assert_eq!(written("EmailLog", "fromEmail", &sender)?, sender);
        assert_eq!(
            written("ProjectSMTPConfig", "fromEmail", &sender),
            Err("Email oneuptime@mailhost is not in valid format.".to_string())
        );
        Ok(())
    }

    #[test]
    fn no_link_column_takes_a_script() -> TestResult {
        let mut links = 0;
        for table in ou_schema_ir::pg_tables() {
            for column in table.columns() {
                if kind_of(table.table_name, column) != Some(Kind::Url) {
                    continue;
                }
                links += 1;
                for script in [
                    "javascript:alert(document.domain)",
                    " JavaScript:alert(1)",
                    "data:text/html,<script>alert(1)</script>",
                    "vbscript:x",
                ] {
                    for sent in [json!(script), json!({ "_type": "URL", "value": script })] {
                        let answer = written(table.table_name, column.name, &sent);
                        assert!(
                            answer.is_err(),
                            "{}.{} {answer:?}",
                            table.table_name,
                            column.name
                        );
                    }
                }
            }
        }
        assert!(links >= 28, "{links}");
        Ok(())
    }

    #[test]
    fn an_empty_id_is_stored_as_nothing() -> TestResult {
        let table = find_table("Incident").ok_or("Incident")?;
        for sent in [json!(""), json!({ "_type": "ObjectID", "value": "" })] {
            for is_update in [false, true] {
                let mut data = Map::from_iter([("incidentSeverityId".to_string(), sent.clone())]);
                store_typed_values(table, &mut data, is_update)?;
                assert_eq!(data["incidentSeverityId"], Value::Null, "{sent}");
            }
        }
        Ok(())
    }

    /// A text that looks encrypted is an address like any other, whoever writes it. An update that
    /// sends an encrypted address empty leaves the one it has.
    #[test]
    fn an_encrypted_address_is_read_as_any_other() -> TestResult {
        let table = find_table("StatusPageSubscriber").ok_or("StatusPageSubscriber")?;
        let encrypted = ou_crypto::encrypt("https://hooks.example.com/x", "a secret of the tests");
        for (sent, created, updated) in [
            (json!(""), Value::Null, json!("")),
            (Value::Null, Value::Null, Value::Null),
        ] {
            for (is_update, stored) in [(false, created), (true, updated)] {
                let mut data = Map::from_iter([("subscriberWebhook".to_string(), sent.clone())]);
                store_typed_values(table, &mut data, is_update)?;
                assert_eq!(data["subscriberWebhook"], stored, "{sent} {is_update}");
            }
        }
        for is_update in [false, true] {
            let mut data = Map::from_iter([("subscriberWebhook".to_string(), json!(encrypted))]);
            if store_typed_values(table, &mut data, is_update).is_ok() {
                assert_ne!(data["subscriberWebhook"], json!(encrypted));
            }
            let invalid = format!("{} bad url with spaces", &encrypted[..10]);
            let mut data = Map::from_iter([("subscriberWebhook".to_string(), json!(invalid))]);
            assert!(store_typed_values(table, &mut data, is_update).is_err());
        }
        Ok(())
    }

    /// What a check or a hook reads of a write is what its column stores, whatever envelope the
    /// value came in: one that is still in its envelope then is refused before it is stored. An
    /// ID, a switch and a date are read in an envelope by what checks them, and a value kept as
    /// its hash may say in its envelope that it is one.
    #[test]
    fn a_value_in_an_envelope_is_checked_as_it_is_stored() -> TestResult {
        let is_left = |column: &PgColumnDescriptor| {
            matches!(column.sql_type, "uuid" | "boolean" | "timestamptz")
                || column.column_type == Some("Object ID")
                || is_hashed_string_column(column)
        };
        let is_text = |column: &PgColumnDescriptor| matches!(column.sql_type, "text" | "varchar");
        let (mut stored, mut differences) = (0, Vec::new());
        let mut kinds = HashSet::new();
        for table in ou_schema_ir::pg_tables() {
            for column in table.columns().iter().filter(|column| !is_left(column)) {
                // One column of each kind: all of them differ in nothing else here.
                let kind = kind_of(table.table_name, column);
                if !kinds.insert((kind, column.sql_type, column.column_type, column.encrypted)) {
                    continue;
                }
                // To a column that keeps no hash, a hashed text is a plain one, and a plain one is
                // read as an address, say, once the hooks have run.
                let reads_plain_text_later = kind.is_some_and(|kind| kind != Kind::Text);
                for tag in SCALARS {
                    if tag == "HashedString" && reads_plain_text_later {
                        continue;
                    }
                    for value in [
                        json!("a word"),
                        json!("1.2.3"),
                        json!("a@example.com"),
                        json!("https://example.com/x"),
                        json!("+1 (415) 555-0100"),
                        json!(7),
                        json!(true),
                        json!(["a", 1]),
                        json!({ "a": 1 }),
                        Value::Null,
                        json!({ "_type": "Name", "value": "in another one" }),
                    ] {
                        // A secret that is no text is refused where it is encrypted.
                        if column.encrypted && is_text(column) && !value.is_string() {
                            continue;
                        }
                        let sent = json!({ "_type": tag, "value": value });
                        let mut data = Map::from_iter([(column.name.to_string(), sent.clone())]);
                        if read_typed_values(table, &mut data).is_err() {
                            continue;
                        }
                        let checked = data[column.name].clone();
                        if store_typed_values(table, &mut data, false).is_err() {
                            continue;
                        }
                        let bound = &data[column.name];
                        if bind_column_value(column, bound, &mut ParamBinder::new()).is_err() {
                            continue;
                        }
                        let kept = match unwrap_typed_wire_scalar(bound)? {
                            plain @ (Value::Number(_) | Value::Bool(_)) if is_text(column) => {
                                json!(plain.to_string())
                            }
                            plain => plain,
                        };
                        stored += 1;
                        // A text with nothing in it is no value.
                        if checked != kept && !(checked == json!("") && kept.is_null()) {
                            differences.push(format!(
                                "{}.{} {sent}: {checked} is checked, {kept} is stored",
                                table.table_name, column.name
                            ));
                        }
                    }
                }
            }
        }
        let count = differences.len();
        differences.truncate(20);
        assert!(
            count == 0,
            "{count} of {stored}\n{}",
            differences.join("\n")
        );
        assert!(kinds.len() > 30 && stored > 4_000, "{kinds:?} {stored}");
        Ok(())
    }

    /// An envelope holds its type and its value: with anything beside them, or another envelope
    /// in it, whoever checks the write could read something else than what is stored.
    #[test]
    fn an_envelope_holds_a_type_and_a_value_alone() -> TestResult {
        for (table, column) in [
            ("Runner", "name"),
            ("NetworkDevice", "snmpV3Auth"),
            ("Project", "logsDailyIngestionBudgetInGB"),
            ("ProjectSMTPConfig", "fromEmail"),
            ("ApiKey", "apiKey"),
            ("User", "password"),
        ] {
            let descriptor = find_table(table).ok_or(table)?;
            for sent in [
                json!({ "_type": "Name", "value": "5", "_id": "another" }),
                json!({ "_type": "HashedString", "value": "5", "isHashed": true, "was": "another" }),
            ] {
                let mut data = Map::from_iter([(column.to_string(), sent.clone())]);
                let refusal = match read_typed_values(descriptor, &mut data) {
                    Err(DbError::BadData(refusal)) => refusal,
                    other => return Err(format!("{table}.{column} {sent}: {other:?}").into()),
                };
                assert!(refusal.contains(column), "{refusal}");
                assert!(!refusal.contains("another"), "{refusal}");
            }
        }
        let table = find_table("NetworkDevice").ok_or("NetworkDevice")?;
        let twice = json!({ "_type": "Name", "value": { "_type": "Name", "value": {} } });
        let mut data = Map::from_iter([("snmpV3Auth".to_string(), twice)]);
        assert!(read_typed_values(table, &mut data).is_err());
        Ok(())
    }

    #[test]
    fn hashed_string_envelopes_unwrap_on_non_hashed_columns_before_hooks() -> TestResult {
        let encrypted_secret = ou_crypto::encrypt("already-sealed", "a secret of the tests");
        for (table_name, col_name) in [
            ("ThreatIntelFeed", "apiToken"),
            ("ThreatIntelFeed", "basicAuthPassword"),
            ("XcpNgConnection", "apiToken"),
            ("ProjectCallSMSConfig", "twilioAuthToken"),
            ("ProjectSMTPConfig", "password"),
            ("NetworkDevice", "snmpV3AuthKey"),
            ("GlobalConfig", "smtpPassword"),
            ("UserWebhook", "secret"),
            // Non-encrypted plain text column too
            ("Incident", "title"),
        ] {
            let table = find_table(table_name).ok_or(table_name)?;
            for (sent, expected) in [
                (
                    json!({ "_type": "HashedString", "value": "my-secret-value" }),
                    json!("my-secret-value"),
                ),
                (json!({ "_type": "HashedString", "value": "" }), json!("")),
                (json!({ "_type": "HashedString", "value": null }), json!("")),
                (json!({ "_type": "HashedString" }), json!("")),
                (
                    json!({ "_type": "HashedString", "value": encrypted_secret }),
                    json!(encrypted_secret),
                ),
            ] {
                let mut data = Map::from_iter([(col_name.to_string(), sent.clone())]);
                read_typed_values(table, &mut data)?;
                assert_eq!(
                    data[col_name], expected,
                    "{table_name}.{col_name} with {sent}"
                );
            }
            // Non-string, non-null inner value is left alone so the binder refuses it.
            let bad = json!({ "_type": "HashedString", "value": ["x"] });
            let mut bad_data = Map::from_iter([(col_name.to_string(), bad.clone())]);
            read_typed_values(table, &mut bad_data)?;
            assert_eq!(bad_data[col_name], bad, "{table_name}.{col_name} invalid");
        }

        // Hashed columns (and Hashed String typed columns such as ApiKey.apiKey) keep their envelope.
        for (table_name, col_name, sent) in [
            (
                "User",
                "password",
                json!({ "_type": "HashedString", "value": "MyPassword123!" }),
            ),
            (
                "StatusPage",
                "masterPassword",
                json!({ "_type": "HashedString", "value": "PageSecret123!" }),
            ),
            (
                "Dashboard",
                "masterPassword",
                json!({ "_type": "HashedString", "value": "DashSecret123!" }),
            ),
            (
                "ApiKey",
                "apiKey",
                json!({ "_type": "HashedString", "value": "abcdef", "isHashed": true }),
            ),
        ] {
            let table = find_table(table_name).ok_or(table_name)?;
            let mut data = Map::from_iter([(col_name.to_string(), sent.clone())]);
            read_typed_values(table, &mut data)?;
            assert_eq!(data[col_name], sent, "{table_name}.{col_name} preserved");
        }

        // Script URLs wrapped in HashedString are unwrapped and still refused by URL validation.
        assert!(written(
            "StatusPageSubscriber",
            "subscriberWebhook",
            &json!({ "_type": "HashedString", "value": "javascript:alert(1)" }),
        )
        .is_err());
        Ok(())
    }
}
