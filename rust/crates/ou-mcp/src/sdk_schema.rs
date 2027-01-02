//! The params of the requests the MCP server answers, read as Node's server reads them: by the
//! MCP SDK's zod schemas (`@modelcontextprotocol/sdk` `types.ts`, zod 4), which its `Protocol`
//! parses each request with before the handler runs.
//!
//! Params that do not fit are refused as the SDK refuses them. zod throws a `ZodError`, which
//! has no numeric `code`, so the SDK answers JSON-RPC `-32603` (`InternalError`) with the
//! error's message: zod's issue list, as `JSON.stringify(issues, null, 2)` writes it. The first
//! [`MAX_ISSUES`] are listed, in the order of the schema's fields.
//!
//! A request's `_meta` is not read here: the transport has refused any message whose `_meta`
//! does not fit (`JSONRPCMessageSchema`) before a handler sees it.

use serde_json::Value;
use std::fmt::Write as _;

/// A zod schema, of the kinds the SDK's request params are built from.
#[derive(Debug)]
enum Schema {
    /// `z.string()`.
    String,
    /// `z.number()`.
    Number,
    /// `z.boolean()`.
    Boolean,
    /// `z.unknown()`.
    Unknown,
    /// `AssertObjectSchema`: `z.custom(v => v !== null && typeof v === 'object')`.
    AssertObject,
    /// `z.enum([...])`.
    Enum(&'static [&'static str]),
    /// `z.array(of)`.
    Array(&'static Schema),
    /// `z.record(z.string(), of)`.
    Record(&'static Schema),
    /// `z.object({...})` or `z.looseObject({...})`: neither refuses a member it does not name.
    Object(&'static [(&'static str, Field)]),
    /// `z.intersection(left, right)`: both read, the left's issues first.
    Intersection(&'static Schema, &'static Schema),
}

/// A member of an object schema.
#[derive(Debug)]
struct Field {
    schema: &'static Schema,
    /// `.optional()`: absent is fine (`null` is not).
    optional: bool,
}

/// A member that must be there.
macro_rules! required {
    ($schema:expr) => {
        Field {
            schema: $schema,
            optional: false,
        }
    };
}

/// A member that may be left out (`.optional()`).
macro_rules! optional {
    ($schema:expr) => {
        Field {
            schema: $schema,
            optional: true,
        }
    };
}

const STRING: Schema = Schema::String;
const NUMBER: Schema = Schema::Number;
const BOOLEAN: Schema = Schema::Boolean;
const UNKNOWN: Schema = Schema::Unknown;
const ASSERT_OBJECT: Schema = Schema::AssertObject;
const RECORD_OF_OBJECTS: Schema = Schema::Record(&ASSERT_OBJECT);
const RECORD_OF_UNKNOWN: Schema = Schema::Record(&UNKNOWN);

/// `IconSchema`.
const ICON: Schema = Schema::Object(&[
    ("src", required!(&STRING)),
    ("mimeType", optional!(&STRING)),
    ("sizes", optional!(&Schema::Array(&STRING))),
    ("theme", optional!(&Schema::Enum(&["light", "dark"]))),
]);

/// `ImplementationSchema`: `BaseMetadataSchema` and `IconsSchema`, with a version.
const IMPLEMENTATION: Schema = Schema::Object(&[
    ("name", required!(&STRING)),
    ("title", optional!(&STRING)),
    ("icons", optional!(&Schema::Array(&ICON))),
    ("version", required!(&STRING)),
    ("websiteUrl", optional!(&STRING)),
    ("description", optional!(&STRING)),
]);

/// `FormElicitationCapabilitySchema`.
const FORM_ELICITATION: Schema = Schema::Intersection(
    &Schema::Object(&[("applyDefaults", optional!(&BOOLEAN))]),
    &RECORD_OF_UNKNOWN,
);

/// `ElicitationCapabilitySchema`. Its preprocessing - an empty object read as `{ form: {} }` -
/// changes nothing either side of it would refuse, so it is not repeated here.
const ELICITATION: Schema = Schema::Intersection(
    &Schema::Object(&[
        ("form", optional!(&FORM_ELICITATION)),
        ("url", optional!(&ASSERT_OBJECT)),
    ]),
    &RECORD_OF_UNKNOWN,
);

/// `ClientTasksCapabilitySchema`.
const CLIENT_TASKS: Schema = Schema::Object(&[
    ("list", optional!(&ASSERT_OBJECT)),
    ("cancel", optional!(&ASSERT_OBJECT)),
    (
        "requests",
        optional!(&Schema::Object(&[
            (
                "sampling",
                optional!(&Schema::Object(&[(
                    "createMessage",
                    optional!(&ASSERT_OBJECT),
                )])),
            ),
            (
                "elicitation",
                optional!(&Schema::Object(&[("create", optional!(&ASSERT_OBJECT))])),
            ),
        ])),
    ),
]);

/// `ClientCapabilitiesSchema`.
const CLIENT_CAPABILITIES: Schema = Schema::Object(&[
    ("experimental", optional!(&RECORD_OF_OBJECTS)),
    (
        "sampling",
        optional!(&Schema::Object(&[
            ("context", optional!(&ASSERT_OBJECT)),
            ("tools", optional!(&ASSERT_OBJECT)),
        ])),
    ),
    ("elicitation", optional!(&ELICITATION)),
    (
        "roots",
        optional!(&Schema::Object(&[("listChanged", optional!(&BOOLEAN))])),
    ),
    ("tasks", optional!(&CLIENT_TASKS)),
    ("extensions", optional!(&RECORD_OF_OBJECTS)),
]);

/// `TaskMetadataSchema`.
const TASK_METADATA: Schema = Schema::Object(&[("ttl", optional!(&NUMBER))]);

/// `InitializeRequestParamsSchema`.
const INITIALIZE_PARAMS: Schema = Schema::Object(&[
    ("protocolVersion", required!(&STRING)),
    ("capabilities", required!(&CLIENT_CAPABILITIES)),
    ("clientInfo", required!(&IMPLEMENTATION)),
]);

/// `CallToolRequestParamsSchema`: `TaskAugmentedRequestParamsSchema` with the tool's name and
/// arguments.
const CALL_TOOL_PARAMS: Schema = Schema::Object(&[
    ("task", optional!(&TASK_METADATA)),
    ("name", required!(&STRING)),
    ("arguments", optional!(&RECORD_OF_UNKNOWN)),
]);

/// `PaginatedRequestParamsSchema`.
const PAGINATED_PARAMS: Schema = Schema::Object(&[("cursor", optional!(&STRING))]);

/// How many issues a refusal lists. zod lists all, and each takes a hundred times the room of the
/// value that it is about.
const MAX_ISSUES: usize = 100;

/// Where in the request an issue is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PathSegment {
    Key(String),
    Index(usize),
}

/// One thing zod found wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Issue {
    /// `invalid_type`.
    InvalidType {
        expected: &'static str,
        received: &'static str,
        path: Vec<PathSegment>,
    },
    /// `custom`, from `AssertObjectSchema`.
    Custom { path: Vec<PathSegment> },
    /// `invalid_value`, from an enum.
    InvalidValue {
        values: &'static [&'static str],
        path: Vec<PathSegment>,
    },
}

/// A value's type as zod names it in an issue (`util.parsedType`).
fn type_of(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn check(
    schema: &Schema,
    value: Option<&Value>,
    path: &mut Vec<PathSegment>,
    out: &mut Vec<Issue>,
) {
    if out.len() >= MAX_ISSUES {
        return;
    }
    let mut invalid_type = |expected: &'static str| {
        out.push(Issue::InvalidType {
            expected,
            received: type_of(value),
            path: path.clone(),
        });
    };
    match schema {
        Schema::String if !matches!(value, Some(Value::String(_))) => invalid_type("string"),
        Schema::Number if !matches!(value, Some(Value::Number(_))) => invalid_type("number"),
        Schema::Boolean if !matches!(value, Some(Value::Bool(_))) => invalid_type("boolean"),
        Schema::AssertObject if !matches!(value, Some(Value::Object(_) | Value::Array(_))) => {
            out.push(Issue::Custom { path: path.clone() });
        }
        Schema::Enum(values) => {
            let listed = value
                .and_then(Value::as_str)
                .is_some_and(|v| values.contains(&v));
            if !listed {
                out.push(Issue::InvalidValue {
                    values,
                    path: path.clone(),
                });
            }
        }
        Schema::Array(of) => match value {
            Some(Value::Array(items)) => {
                for (index, item) in items.iter().enumerate() {
                    path.push(PathSegment::Index(index));
                    check(of, Some(item), path, out);
                    path.pop();
                }
            }
            _ => invalid_type("array"),
        },
        Schema::Record(of) => match value {
            Some(Value::Object(entries)) => {
                for (key, entry) in entries {
                    path.push(PathSegment::Key(key.clone()));
                    check(of, Some(entry), path, out);
                    path.pop();
                }
            }
            _ => invalid_type("record"),
        },
        Schema::Object(fields) => match value {
            Some(Value::Object(members)) => {
                for (name, field) in *fields {
                    let member = members.get(*name);
                    if member.is_none() && field.optional {
                        continue;
                    }
                    path.push(PathSegment::Key((*name).to_string()));
                    check(field.schema, member, path, out);
                    path.pop();
                }
            }
            _ => invalid_type("object"),
        },
        Schema::Intersection(left, right) => {
            check(left, value, path, out);
            check(right, value, path, out);
        }
        Schema::String
        | Schema::Number
        | Schema::Boolean
        | Schema::AssertObject
        | Schema::Unknown => {}
    }
}

/// Reads a request's params by `schema`, as the SDK's `parseWithCompat` reads the request:
/// `params` absent is an issue of its own (each of these requests requires params, or none
/// of its members), and every member that does not fit is one more.
fn read_params(schema: &Schema, params: Option<&Value>, required: bool) -> Result<(), String> {
    if params.is_none() && !required {
        return Ok(());
    }
    let mut issues = Vec::new();
    let mut path = vec![PathSegment::Key("params".to_string())];
    check(schema, params, &mut path, &mut issues);
    match issues.is_empty() {
        true => Ok(()),
        false => Err(zod_error_message(&issues)),
    }
}

/// The params of an `initialize` request (`InitializeRequestSchema`).
pub(crate) fn read_initialize_params(params: Option<&Value>) -> Result<(), String> {
    read_params(&INITIALIZE_PARAMS, params, true)
}

/// The params of a `tools/call` request (`CallToolRequestSchema`).
pub(crate) fn read_call_tool_params(params: Option<&Value>) -> Result<(), String> {
    read_params(&CALL_TOOL_PARAMS, params, true)
}

/// The params of a `tools/list` request (`ListToolsRequestSchema`): optional, as its cursor is.
pub(crate) fn read_list_tools_params(params: Option<&Value>) -> Result<(), String> {
    read_params(&PAGINATED_PARAMS, params, false)
}

/// Whether params ask for a task to be created (`isTaskAugmentedRequestParams` holding a
/// `task`). The SDK refuses any such request this server has a handler for before the handler
/// runs (`assertTaskHandlerCapability`), as Node's server offers no tasks.
pub(crate) fn asks_for_task(params: Option<&Value>) -> bool {
    let task = params.and_then(|p| p.get("task"));
    let mut issues = Vec::new();
    check(&TASK_METADATA, task, &mut Vec::new(), &mut issues);
    task.is_some() && issues.is_empty()
}

/// zod's `ZodError.message`: its issues as `JSON.stringify(issues, null, 2)` writes them, each
/// member in the order zod builds the issue.
fn zod_error_message(issues: &[Issue]) -> String {
    let mut out = String::from("[");
    for (index, issue) in issues.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str("\n  {");
        let (path, message) = match issue {
            Issue::InvalidType {
                expected,
                received,
                path,
            } => {
                let _ = write!(
                    out,
                    "\n    \"expected\": {},\n    \"code\": \"invalid_type\",",
                    json_string(expected)
                );
                let message = format!("Invalid input: expected {expected}, received {received}");
                (path, message)
            }
            Issue::Custom { path } => {
                out.push_str("\n    \"code\": \"custom\",");
                (path, "Invalid input".to_string())
            }
            Issue::InvalidValue { values, path } => {
                out.push_str("\n    \"code\": \"invalid_value\",\n    \"values\": [");
                for (i, value) in values.iter().enumerate() {
                    let separator = if i > 0 { "," } else { "" };
                    let _ = write!(out, "{separator}\n      {}", json_string(value));
                }
                out.push_str("\n    ],");
                let quoted: Vec<String> = values.iter().map(|v| json_string(v)).collect();
                let message = format!("Invalid option: expected one of {}", quoted.join("|"));
                (path, message)
            }
        };
        out.push_str("\n    \"path\": [");
        for (i, segment) in path.iter().enumerate() {
            let separator = if i > 0 { "," } else { "" };
            let segment = match segment {
                PathSegment::Key(key) => json_string(key),
                PathSegment::Index(index) => index.to_string(),
            };
            let _ = write!(out, "{separator}\n      {segment}");
        }
        let _ = write!(
            out,
            "\n    ],\n    \"message\": {}\n  }}",
            json_string(&message)
        );
    }
    out.push_str("\n]");
    out
}

/// A string as `JSON.stringify` writes one.
fn json_string(text: &str) -> String {
    Value::String(text.to_string()).to_string()
}
