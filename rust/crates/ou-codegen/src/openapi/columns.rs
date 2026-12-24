//! What the description says of one field: the type of its value, an example, its default, and
//! the marks the provider generators read.

use super::{
    effective_allowed_values, is_password_format_column, is_secret_column,
    is_written_only_by_oneuptime, relation_tag_for_table, schema_type, OpenApiVersion,
};
use ou_schema_ir::{
    answer_envelope, AnswerEnvelope, ChColumnDescriptor, EnvelopeValue, PgColumnDescriptor,
    PgRelationDescriptor, PgTableDescriptor, PG_TABLES,
};
use serde_json::{json, Value};

/// Which way a value goes. The API takes an ID as plain text and answers it in an envelope,
/// `{ "_type": "ObjectID", "value": "..." }`, so one schema cannot say both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Way {
    /// A client sends it.
    Sent,
    /// The API answers it.
    Answered,
}

/// The columns every record has, declared alike on every model: each is described once, under the
/// name beside it, and a model's schemas refer to it.
const SHARED_COLUMNS: [(&str, &str); 11] = [
    ("_id", "RecordId"),
    ("createdAt", "RecordCreatedAt"),
    ("updatedAt", "RecordUpdatedAt"),
    ("deletedAt", "RecordDeletedAt"),
    ("version", "RecordVersion"),
    ("createdByActorId", "RecordCreatedByActorId"),
    ("createdByActorType", "RecordCreatedByActorType"),
    ("lastModifiedAt", "RecordLastModifiedAt"),
    ("lastModifiedByUserId", "RecordLastModifiedByUserId"),
    ("lastModifiedByActorId", "RecordLastModifiedByActorId"),
    ("lastModifiedByActorType", "RecordLastModifiedByActorType"),
];

const EXAMPLE_ID: &str = "123e4567-e89b-12d3-a456-426614174000";
const EXAMPLE_LISTED_ID: &str = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
const EXAMPLE_TIME: &str = "2023-10-01T12:00:00Z";
const EXAMPLE_TELEMETRY_TIME: &str = "2026-01-01T00:00:00.000Z";
const EXAMPLE_NANOSECONDS: u64 = 1_767_225_600_000_000_000;

fn text(example: &str) -> Value {
    json!({ "type": "string", "example": example })
}

fn formatted(format: &str, example: &str) -> Value {
    json!({ "type": "string", "format": format, "example": example })
}

/// Any JSON value: an object in most columns, a list in many.
fn any_json(example: Value) -> Value {
    json!({ "x-oneuptime-type": "JSON", "example": example })
}

/// A value in its envelope, whose `value` is what `value_schema` says.
fn enveloped(type_name: &str, value_schema: Value, example: Option<Value>) -> Value {
    let mut schema = json!({
        "type": "object",
        "x-oneuptime-type": type_name,
        "required": ["_type", "value"],
        "properties": {
            "_type": { "type": "string", "enum": [type_name] },
            "value": value_schema
        }
    });
    if let Some(example) = example {
        schema["example"] = json!({ "_type": type_name, "value": example });
    }
    schema
}

fn is_uuid(text: &str) -> bool {
    text.len() == EXAMPLE_ID.len()
        && text.char_indices().all(|(at, c)| match at {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// The value of `col` as plain JSON, by Common's `TableColumnType` (as ou-schema-ir holds it).
fn plain_value(col: &PgColumnDescriptor) -> Value {
    let allowed = effective_allowed_values(col);
    let own_text = |placeholder| {
        text(
            col.example
                .unwrap_or(allowed.first().copied().unwrap_or(placeholder)),
        )
    };
    let mut value = match col.column_type.unwrap_or("Text") {
        "Object ID" => formatted("uuid", EXAMPLE_ID),
        "Date" => formatted("date-time", EXAMPLE_TIME),
        "Boolean" => json!({ "type": "boolean", "example": true }),
        "Small Number" => json!({ "type": "integer", "example": 10 }),
        "Small Positive Number" => json!({ "type": "integer", "example": 5 }),
        "Number" | "Positive Number" => json!({ "type": "number", "example": 42 }),
        "Big Number" | "Big Positive Number" => json!({ "type": "number", "example": 1_000_000 }),
        "JSON" => any_json(json!({ "key": "value", "nested": { "data": 123 } })),
        "Monitor Steps" => json!({
            "type": "object",
            "x-oneuptime-type": "MonitorSteps",
            "example": { "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [] } }
        }),
        "Permission" => {
            let mut permission = own_text("IncidentMember");
            permission["x-oneuptime-type"] = json!("Permission");
            permission
        }
        "File" | "Buffer" => json!({ "type": "string", "format": "binary" }),
        "Color" => text("#ff0000"),
        "Domain" => text("example.com"),
        "Email" => text("user@example.com"),
        "Name" => text("John Doe"),
        "Phone" => text("+1-555-123-4567"),
        "Version" => text("1.0.0"),
        "Slug" => text("example-slug-value"),
        "Description" => text("This is a description of the item"),
        "Markdown" => text("# Heading\n\nThis is **markdown** content"),
        "HTML" => text("<div><h1>Title</h1><p>Content</p></div>"),
        "JavaSCript" => text("function example() { return true; }"),
        "CSS" => text("body { color: #333; margin: 0; }"),
        "One Time Password" => text("123456"),
        "Short URL" => text("https://short.url/abc123"),
        "URL" => text("https://www.example.com/path/to/resource?param=value"),
        "Password" => text("••••••••"),
        "Hashed String" => own_text("hashed_string_value"),
        "Long Text" => own_text(
            "This is an example of longer text content that might be stored in this field.",
        ),
        "Very Long Text" => own_text(
            "This is an example of very long text content that might be stored in this field. It can contain a lot of information, such as detailed descriptions, comments, or any other lengthy text data that needs to be stored in the database.",
        ),
        _ => own_text("Example short text"),
    };
    if !allowed.is_empty() {
        value["enum"] = json!(allowed);
    }
    if is_password_format_column(col) {
        value["format"] = json!("password");
    } else if col.shown_once && col.example.is_some_and(is_uuid) {
        value["format"] = json!("uuid");
    }
    value
}

/// Types a client sends in the envelope the API answers them in. It sends the others as plain
/// JSON, an ID and a web address too.
fn is_sent_in_its_envelope(col: &PgColumnDescriptor) -> bool {
    matches!(
        col.column_type,
        Some("Color" | "Date" | "Domain" | "Email" | "Name" | "Phone" | "Version")
    )
}

/// `plain` in `envelope`.
fn in_envelope(envelope: AnswerEnvelope, mut plain: Value) -> Value {
    let example = plain
        .as_object_mut()
        .and_then(|plain| plain.remove("example"));
    match envelope.value {
        EnvelopeValue::Text | EnvelopeValue::DateTime | EnvelopeValue::Number => {
            enveloped(envelope.type_name, plain, example)
        }
        EnvelopeValue::Decimal => enveloped(
            envelope.type_name,
            json!({ "type": "string" }),
            example.map(|number| json!(number.to_string())),
        ),
        EnvelopeValue::Bytes => enveloped(
            envelope.type_name,
            json!({
                "type": "object",
                "properties": {
                    "type": { "type": "string", "enum": ["Buffer"] },
                    "data": { "type": "array", "items": { "type": "integer" } }
                }
            }),
            None,
        ),
    }
}

/// Lets `schema` take no value too, as `version` says it. One that names no type takes any.
fn allow_null(schema: &mut Value, version: OpenApiVersion) {
    let json_type = schema
        .get("type")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if let (Some(json_type), Some(schema)) = (json_type, schema.as_object_mut()) {
        schema.extend(schema_type(version, &json_type, true));
    }
}

/// The default every record that leaves a column out gets. A column whose first value OneUptime
/// works out has none: a client that sent it would decide what OneUptime does.
fn default_of(documented_default: Option<&str>) -> Option<Value> {
    serde_json::from_str(documented_default?).ok()
}

/// The model a relation points at, by the tag its endpoints have.
fn related_model(relation: &PgRelationDescriptor) -> Value {
    json!({
        "tag": relation_tag_for_table(relation.target_table),
        "tableName": relation.target_table
    })
}

/// Everything the description says of `col` of `table`.
pub(super) fn describe_pg_column(
    table: &PgTableDescriptor,
    col: &PgColumnDescriptor,
    version: OpenApiVersion,
    way: Way,
) -> Value {
    let envelope = answer_envelope(table.table_name, col)
        .filter(|_| way == Way::Answered || is_sent_in_its_envelope(col));
    let plain = plain_value(col);
    let mut schema = match envelope {
        Some(envelope) => in_envelope(envelope, plain),
        None => plain,
    };
    if col.nullable {
        allow_null(&mut schema, version);
    }
    let words = [col.description, col.title];
    if let Some(words) = words.into_iter().flatten().find(|words| !words.is_empty()) {
        schema["description"] = json!(words);
    }
    if let Some(default) = default_of(col.documented_default) {
        schema["default"] = default;
    }
    if is_written_only_by_oneuptime(col) {
        schema["readOnly"] = json!(true);
    }
    if is_secret_column(col) {
        schema["x-oneuptime-secret"] = json!(true);
    }
    if col.shown_once {
        schema["x-oneuptime-shown-once"] = json!(true);
    }
    if let Some(owned) = col.server_owned {
        schema["x-oneuptime-server-owned"] = json!(owned);
    }
    if col.volatile {
        schema["x-oneuptime-volatile"] = json!(true);
    }
    if let Some(companion) = col.changes_only_with {
        schema["x-oneuptime-changes-only-with"] = json!(companion);
    }
    let relation = table.relations().iter().find(|relation| {
        relation.join_column == Some(col.name) || relation.property_name == col.name
    });
    if let Some(relation) = relation {
        schema["x-oneuptime-relation"] = related_model(relation);
    }
    schema
}

/// The schema of `col` of `table`: a reference where every record has the column.
pub(super) fn pg_column_schema(
    table: &PgTableDescriptor,
    col: &PgColumnDescriptor,
    version: OpenApiVersion,
    way: Way,
) -> Value {
    match SHARED_COLUMNS
        .iter()
        .find(|(column, _)| *column == col.name)
    {
        Some((_, name)) => json!({ "$ref": format!("#/components/schemas/{name}") }),
        None => describe_pg_column(table, col, version, way),
    }
}

/// The columns every record has, each by the name a model's schemas refer to it by.
pub(super) fn shared_column_schemas(
    version: OpenApiVersion,
) -> impl Iterator<Item = (String, Value)> {
    SHARED_COLUMNS
        .into_iter()
        .filter_map(move |(column, name)| {
            let table = PG_TABLES.first()?;
            let described =
                describe_pg_column(table, table.find_column(column)?, version, Way::Answered);
            Some((name.to_string(), described))
        })
}

/// The schema of a list of related records.
pub(super) fn pg_list_schema(relation: &PgRelationDescriptor, version: OpenApiVersion) -> Value {
    let mut schema = json!({
        "type": "array",
        "items": {
            "type": "object",
            "properties": { "_id": { "type": "string", "format": "uuid" } }
        },
        "example": [{ "_id": EXAMPLE_LISTED_ID }],
        "x-oneuptime-relation": related_model(relation)
    });
    allow_null(&mut schema, version);
    let words = [relation.description, relation.title];
    if let Some(words) = words.into_iter().flatten().find(|words| !words.is_empty()) {
        schema["description"] = json!(words);
    }
    if let Some(owned) = relation.server_owned {
        schema["x-oneuptime-server-owned"] = json!(owned);
    }
    if relation.read_only {
        schema["readOnly"] = json!(true);
    }
    schema
}

/// The schema of a telemetry column, by Common's `AnalyticsTableColumnType` (as ou-schema-ir
/// holds it). `x-oneuptime-telemetry-type` names that type.
pub(super) fn ch_column_schema(
    col: &ChColumnDescriptor,
    version: OpenApiVersion,
    way: Way,
) -> Value {
    let sent = way == Way::Sent;
    let mut schema = match col.column_type {
        "Object ID" if sent => formatted("uuid", EXAMPLE_ID),
        "Object ID" => enveloped(
            "ObjectID",
            json!({ "type": "string" }),
            Some(json!(EXAMPLE_ID)),
        ),
        "Date" | "DateTime64" if sent => formatted("date-time", EXAMPLE_TELEMETRY_TIME),
        "Date" | "DateTime64" => enveloped(
            "DateTime",
            json!({ "type": "string", "format": "date-time" }),
            Some(json!(EXAMPLE_TELEMETRY_TIME)),
        ),
        "Boolean" => json!({ "type": "boolean", "example": true }),
        "Number" | "UInt8" => json!({ "type": "number", "example": 42 }),
        "Decimal" => json!({ "type": "number", "example": 123.45 }),
        "Long Number" => json!({ "type": "number", "example": 1_000_000 }),
        // A client may write one as text, since a JavaScript number cannot hold it to the unit.
        "UInt64" if sent => json!({
            "anyOf": [{ "type": "number" }, { "type": "string", "pattern": "^[0-9]+$" }],
            "example": EXAMPLE_NANOSECONDS.to_string()
        }),
        "UInt64" => json!({
            "type": "integer",
            "format": "int64",
            "example": EXAMPLE_NANOSECONDS
        }),
        "Big Number" => json!({ "type": "integer", "format": "int64", "example": 1_000_000 }),
        "JSON" => any_json(json!({ "key": "value" })),
        "JSON Array" => json!({
            "type": "array",
            "items": { "type": "object" },
            "example": [{ "key": "value" }]
        }),
        "Map(String, String)" => json!({
            "type": "object",
            "additionalProperties": { "type": "string" },
            "example": { "http.method": "GET" }
        }),
        "Array of Numbers" | "Array of Decimals" | "Array of Big Numbers" => json!({
            "type": "array",
            "items": { "type": "number" },
            "example": [1, 2, 3]
        }),
        "Array of Text" => json!({
            "type": "array",
            "items": { "type": "string" },
            "example": ["item1", "item2"]
        }),
        _ => text("Example text"),
    };
    if !col.required {
        allow_null(&mut schema, version);
    }
    let words = if sent {
        [col.description, col.title]
    } else {
        [col.title, col.description]
    };
    if let Some(words) = words.into_iter().flatten().find(|words| !words.is_empty()) {
        schema["description"] = json!(words);
    }
    if let Some(default) = default_of(col.documented_default) {
        schema["default"] = default;
    }
    schema["x-oneuptime-telemetry-type"] = json!(col.column_type);
    schema
}
