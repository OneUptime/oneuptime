//! What a query and a sort of the description may hold: for each kind of field the value it is
//! compared with, and each operator it takes as an object of its own, so that a client made from
//! the description can write all of them. `tests/answers_as_described.rs` asks the API each.

use super::columns::{EXAMPLE_ID, EXAMPLE_TELEMETRY_TIME};
use ou_schema_ir::{
    ChColumnDescriptor, PgColumnDescriptor, PgTableDescriptor, QueryOperatorFamily,
};
use serde_json::{json, Value};
use std::iter;

/// The operators on a telemetry field that holds a list of texts, on its entries.
const TEXT_LIST_OPERATORS: [&str; 6] = [
    "EqualTo", "Includes", "IsNull", "NotEqual", "NotNull", "Search",
];

/// What one operator is sent as, on a field compared with `value`.
fn operator(name: &str, value: &Value) -> Value {
    let takes = match name {
        "IsNull" | "NotNull" => Vec::new(),
        "InBetween" => vec![("startValue", value.clone()), ("endValue", value.clone())],
        "Includes" => vec![("value", json!({ "type": "array", "items": value }))],
        "Search" => vec![("value", json!({ "type": "string" }))],
        _ => vec![("value", value.clone())],
    };
    let mut schema = json!({
        "type": "object",
        "required": ["_type"],
        "properties": { "_type": { "type": "string", "enum": [name] } }
    });
    for (field, holds) in takes {
        schema["properties"][field] = holds;
        if let Some(required) = schema["required"].as_array_mut() {
            required.push(json!(field));
        }
    }
    schema
}

/// `value` itself, or any of `operators` on it.
fn value_or(operators: &[&str], value: &Value) -> Vec<Value> {
    iter::once(value.clone())
        .chain(operators.iter().map(|name| operator(name, value)))
        .collect()
}

/// A filter on the keys of a field: each key takes any of `forms`.
fn by_key(forms: Vec<Value>) -> Value {
    json!({ "type": "object", "additionalProperties": { "anyOf": forms } })
}

fn described(forms: Vec<Value>, words: String, example: Value) -> Value {
    json!({ "description": words, "example": example, "anyOf": forms })
}

/// A field of `family` compared with `value`. `more` is what else there is to say of it.
fn plain(family: QueryOperatorFamily, value: &Value, more: &str, example: Value) -> Value {
    let operators = family.operators();
    let words = format!(
        "A value, which the field must equal, or one of these operators: {}.{more}",
        operators.join(", ")
    );
    described(value_or(operators, value), words, example)
}

/// The filters of all kinds of fields, and the orders a sort takes, by name.
pub(super) fn filter_and_sort_schemas() -> [(&'static str, Value); 15] {
    use QueryOperatorFamily as Family;
    let text = json!({ "type": "string" });
    let id = json!({ "type": "string", "format": "uuid" });
    let time = json!({ "type": "string", "format": "date-time" });
    let number = json!({ "type": "number" });
    let any_scalar = json!({ "anyOf": [text, number, { "type": "boolean" }] });
    let not_empty = || json!({ "_type": "NotNull" });
    let presence = || -> Vec<Value> {
        let operators = Family::Presence.operators().iter();
        operators.map(|name| operator(name, &Value::Null)).collect()
    };
    let in_the_first_week = json!({
        "_type": "InBetween",
        "startValue": EXAMPLE_TELEMETRY_TIME,
        "endValue": "2026-01-08T00:00:00.000Z"
    });

    let mut json_forms = presence();
    json_forms.push(by_key(value_or(Family::Json.operators(), &any_scalar)));
    let related = Family::EntityArray.operators();
    let related = related.iter().map(|name| operator(name, &id));

    [
        (
            "QueryFilterPresence",
            described(
                presence(),
                "Only whether the field holds anything can be asked: IsNull or NotNull.".to_string(),
                not_empty(),
            ),
        ),
        (
            "QueryFilterCommon",
            plain(Family::Common, &text, "", not_empty()),
        ),
        (
            "QueryFilterBoolean",
            plain(Family::Common, &json!({ "type": "boolean" }), "", json!(true)),
        ),
        (
            "QueryFilterId",
            plain(Family::Id, &id, "", json!(EXAMPLE_ID)),
        ),
        (
            "QueryFilterWholeText",
            plain(
                Family::Id,
                &text,
                " The field, such as an email address or a slug, is compared as a whole.",
                json!({ "_type": "Includes", "value": ["user@example.com"] }),
            ),
        ),
        (
            "QueryFilterText",
            plain(
                Family::Text,
                &text,
                " Search finds a part of the text, in small or capital letters.",
                json!({ "_type": "Search", "value": "example" }),
            ),
        ),
        (
            "QueryFilterNumber",
            plain(
                Family::Range,
                &number,
                " InBetween takes both of its ends in.",
                json!({ "_type": "GreaterThan", "value": 10 }),
            ),
        ),
        (
            "QueryFilterWideNumber",
            plain(
                Family::Range,
                &json!({ "anyOf": [{ "type": "integer" }, text] }),
                " Send a number past 2^53, such as a time in nanoseconds, as a string of digits: as a JSON number many clients round it.",
                json!({ "_type": "GreaterThan", "value": "1767225600000000000" }),
            ),
        ),
        (
            "QueryFilterDate",
            plain(
                Family::Range,
                &time,
                &format!(" Times are ISO 8601, such as {EXAMPLE_TELEMETRY_TIME}. InBetween takes both of its ends in."),
                in_the_first_week,
            ),
        ),
        (
            "QueryFilterJson",
            described(
                json_forms,
                format!(
                    "A JSON field is filtered by its keys: {{\"<field>\": {{\"<key>\": <value or operator>}}}}. A key takes a value, which it must equal, or one of these operators: {}. IsNull and NotNull on the field itself ask whether it holds anything.",
                    Family::Json.operators().join(", ")
                ),
                json!({ "key": "value" }),
            ),
        ),
        (
            "QueryFilterMap",
            map_filter(&any_scalar, &number),
        ),
        (
            "QueryFilterTextList",
            described(
                TEXT_LIST_OPERATORS
                    .iter()
                    .map(|name| operator(name, &text))
                    .collect(),
                format!(
                    "The field holds a list of texts, and is filtered by one of these operators: {}. EqualTo, NotEqual and Search look for one entry, Includes for any of several.",
                    TEXT_LIST_OPERATORS.join(", ")
                ),
                json!({ "_type": "EqualTo", "value": "example" }),
            ),
        ),
        (
            "QueryFilterEntityArray",
            described(
                iter::once(json!({ "type": "array", "items": id }))
                    .chain(related)
                    .collect(),
                "A list of IDs, or Includes with one, finds the records related to any of them; IsNull those related to none, and NotNull those related to some record.".to_string(),
                json!([EXAMPLE_ID]),
            ),
        ),
        (
            "SortOrder",
            json!({
                "type": "string",
                "enum": ["ASC", "DESC"],
                "description": "Sort direction: ascending (ASC) or descending (DESC).",
                "example": "DESC"
            }),
        ),
        ("SortFieldOrder", order_of_a_record_field()),
    ]
}

/// A map, such as the attributes of a log, by its keys. Its values are text, which a range reads
/// as numbers.
fn map_filter(any_scalar: &Value, number: &Value) -> Value {
    let operators = QueryOperatorFamily::Json.operators();
    let forms = operators.iter().map(|name| match *name {
        "GreaterThan" | "GreaterThanOrEqual" | "InBetween" | "LessThan" | "LessThanOrEqual" => {
            operator(name, number)
        }
        _ => operator(name, any_scalar),
    });
    let mut filter = by_key(iter::once(any_scalar.clone()).chain(forms).collect());
    filter["description"] = json!(format!(
        "A map, such as the attributes of a log, is filtered by its keys: {{\"<field>\": {{\"<key>\": <value or operator>}}}}. A key takes a value, which it must equal, or one of these operators: {}.",
        operators.join(", ")
    ));
    filter["example"] = json!({ "key": "value" });
    filter
}

/// How a field of a database record orders a list. One of a telemetry table takes a `SortOrder`.
fn order_of_a_record_field() -> Value {
    let direction = json!({ "$ref": "#/components/schemas/SortOrder" });
    json!({
        "description": "How a field orders a list: ASC or DESC, or { \"direction\": \"DESC\", \"nulls\": \"LAST\" } to say where the records with no value in it go.",
        "example": { "direction": "DESC", "nulls": "LAST" },
        "anyOf": [
            direction,
            {
                "type": "object",
                "required": ["direction"],
                "additionalProperties": false,
                "properties": {
                    "direction": direction,
                    "nulls": {
                        "type": "string",
                        "enum": ["FIRST", "LAST"],
                        "description": "Where the records with no value in this field go: FIRST or LAST. Left out, they come last in an ascending sort and first in a descending one."
                    }
                }
            }
        ]
    })
}

/// Whether nobody may compare or sort by `col`, matching `ou-db-pg`'s `is_protected`: a secret, a
/// value stored encrypted, hashed, or shown once, or one that is masked when it is read.
pub(super) fn is_protected_column(table: &PgTableDescriptor, col: &PgColumnDescriptor) -> bool {
    let is_secret = col.secret || col.hashed || col.encrypted || col.shown_once;
    is_secret || ou_db_pg::columns_masked_when_read(table.table_name).contains(&col.name)
}

/// Whether no non-root caller may filter on `col` in any way (not even `IsNull` / `NotNull`),
/// matching `ou-db-pg`'s `is_unfilterable_secret_column`.
pub(super) fn is_unfilterable_column(table: &PgTableDescriptor, col: &PgColumnDescriptor) -> bool {
    if table.table_name == "UserTotpAuth" && col.name == "twoFactorOtpUrl" {
        return true;
    }
    if !col.read_permissions().is_empty() {
        return false;
    }
    if col.is_kept_as_a_hash()
        || col.shown_once
        || matches!(col.name, "passwordSalt" | "masterPasswordSalt")
    {
        return true;
    }
    if col.encrypted || !col.secret {
        return false;
    }
    !table.read_permissions().is_empty()
        || matches!(
            (table.table_name, col.name),
            ("EmailVerificationToken", "token")
                | ("EnterpriseLicenseAccessLink", "tokenHash")
                | ("InstanceTokenSigningKey", "signingKey")
        )
}

/// The name of the filter of a column of a database record.
///
/// Protected columns (secrets, hashes, encrypted values, shown-once values, values masked when
/// they are read) only accept presence checks (`IsNull` / `NotNull`) in the API.
pub(super) fn pg_query_filter(table: &PgTableDescriptor, col: &PgColumnDescriptor) -> &'static str {
    if is_protected_column(table, col) {
        return "QueryFilterPresence";
    }
    match col.column_type {
        Some("Boolean") => "QueryFilterBoolean",
        Some("Date") => "QueryFilterDate",
        Some("Object ID") => "QueryFilterId",
        kind => match QueryOperatorFamily::for_column_type(kind) {
            QueryOperatorFamily::Presence => "QueryFilterPresence",
            QueryOperatorFamily::Common => "QueryFilterCommon",
            QueryOperatorFamily::Id => "QueryFilterWholeText",
            QueryOperatorFamily::Text => "QueryFilterText",
            QueryOperatorFamily::Range => "QueryFilterNumber",
            QueryOperatorFamily::Json => "QueryFilterJson",
            QueryOperatorFamily::EntityArray => "QueryFilterEntityArray",
        },
    }
}

/// The name of the filter of a column of a telemetry table, by Common's
/// `AnalyticsTableColumnType` (as ou-schema-ir holds it).
pub(super) fn ch_query_filter(col: &ChColumnDescriptor) -> &'static str {
    match col.column_type {
        "Object ID" => "QueryFilterId",
        "Boolean" => "QueryFilterBoolean",
        "Date" | "DateTime64" => "QueryFilterDate",
        "Number" | "Decimal" | "UInt8" => "QueryFilterNumber",
        "Long Number" | "Big Number" | "UInt64" => "QueryFilterWideNumber",
        "Map(String, String)" => "QueryFilterMap",
        "Array of Text" => "QueryFilterTextList",
        "JSON"
        | "JSON Array"
        | "Array of Numbers"
        | "Array of Big Numbers"
        | "Array of Decimals" => "QueryFilterPresence",
        _ => "QueryFilterText",
    }
}
