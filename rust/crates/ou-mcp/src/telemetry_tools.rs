//! The telemetry tools: a `list_` and a `count_` tool for each ClickHouse model OneUptime's MCP
//! server offers (logs, metrics, spans, exception instances, monitor logs, change events,
//! security events, threat-intel indicators and Kubernetes cost allocations), as Node made them
//! (`ToolGenerator.createAnalyticsListTool` / `createAnalyticsCountTool`) and ran them
//! (`ToolHandler` and `OneUptimeApiService`).
//!
//! A call reads the model's own analytics route (`/api/<path>/get-list`, `/api/<path>/count`) as
//! its caller: an API key is sent as the key, and a client that signed in sends its delegation
//! token, never its access token (`McpCredential.getApiHeaders`). So a tool reads what the
//! dashboard reads, in the caller's project, with the route's checks of who may read which rows
//! and which columns (#14465).
//!
//! Before anything is sent, a filter the API would not read as one is refused
//! (`Tools/FilterCheck`), and a date written as a plain string is written as the API takes it
//! (`Utils/InputNormalizer`). A column the caller may not read is dropped from the select and
//! the read is sent again, up to ten times, so a key that may read less still gets rows
//! (`makeApiRequestWithSelectRetry`).
//!
//! One thing is not as Node ran it: Node sent `skip` and `limit` in the body, which the
//! analytics route never reads (it reads them from the query string, as `BaseAnalyticsAPI`
//! does), so every page was the route's first ten rows whatever the tool was asked. Here they
//! are sent where the route reads them.

use crate::api_client::McpApiClient;
use crate::catalog::{
    sanitize_tool_suffix, McpOperation, McpToolAccess, McpToolDescriptor, McpToolFailure,
    ToolAnnotations, ToolExecutionContext, LIST_DEFAULT_LIMIT, LIST_MAX_LIMIT,
    MAX_SELECT_COLUMN_RETRIES,
};
use chrono::{FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, SecondsFormat, TimeZone, Utc};
use ou_schema_ir::{find_ch_table, ChColumnDescriptor, ChTableDescriptor};
use serde_json::{json, Map, Value};

/// What a telemetry tool's `query` takes (`QUERY_DESCRIPTION`).
const QUERY_DESCRIPTION: &str = "A field's value, or an operator such as {\"_type\":\"GreaterThan\",\"value\":...}. Fields and operators: oneuptime_describe_resource.";

/// The directions a telemetry list sorts by (`SORT_DIRECTIONS`: `SortOrder`'s values).
const SORT_DIRECTIONS: [&str; 2] = ["ASC", "DESC"];

/// What an agent is told to do after a filter the API would not read was refused.
pub const FILTER_PROBLEM_SUGGESTION: &str = "Write the filter again and retry. oneuptime_describe_resource lists each field's operators and how each is written.";

/// How a refusal of a `query` that is not an object of fields starts (`getFilterProblem`).
const QUERY_NOT_AN_OBJECT_PREFIX: &str = "query is an object of field names";

/// How a refusal of a field's value that is no value and no operator starts.
const NOT_A_FILTER_PREFIX: &str = "Not a value or an operator OneUptime reads: ";

/// How much of a refused value a refusal quotes (`MAX_QUOTED_LENGTH`).
const MAX_QUOTED_LENGTH: usize = 120;

/// The column types a plain object is a filter on, as a telemetry model has them
/// (`OBJECT_FILTER_TYPES`): a map filtered by its keys, and JSON.
const OBJECT_FILTER_TYPES: [&str; 3] = ["Map(String, String)", "JSON", "JSON Array"];

/// The operators and values the API reads from an object with a `_type`
/// (`SerializableObjectDictionary`'s keys): any other such object is no filter.
const FILTER_OBJECT_TYPES: [&str; 49] = [
    "Color",
    "DateTime",
    "Domain",
    "Email",
    "EndsWith",
    "EqualTo",
    "EqualToOrNull",
    "FilterGroups",
    "GreaterThan",
    "GreaterThanOrEqual",
    "GreaterThanOrNull",
    "HashedString",
    "Hostname",
    "IP",
    "InBetween",
    "Includes",
    "IncludesAll",
    "IncludesAnyOfGroups",
    "IncludesNone",
    "IncludesNoneOrNull",
    "IsNull",
    "LessThan",
    "LessThanOrEqual",
    "LessThanOrNull",
    "LinkedTo",
    "MonitorCriteria",
    "MonitorCriteriaInstance",
    "MonitorStep",
    "MonitorSteps",
    "MultiSearch",
    "Name",
    "NotContains",
    "NotEqual",
    "NotEqualOrNull",
    "NotNull",
    "NotOnWatchlist",
    "NotWildcard",
    "ObjectID",
    "OnWatchlist",
    "OwnedBy",
    "Phone",
    "Port",
    "Recurring",
    "Route",
    "Search",
    "StartsWith",
    "URL",
    "Version",
    "Wildcard",
];

/// How the API words a read refused for a column the caller may not read: "You do not have
/// permissions to select on - <column>." (`SELECT_PERMISSION_ERROR_REGEX`).
const SELECT_REFUSAL_MARKER: &str = "permissions to select on";

/// The `list_` and `count_` tools of a ClickHouse model (`generateToolsForAnalyticsModel`):
/// read-only, as telemetry is sent by OpenTelemetry, never made by an agent.
pub(crate) fn telemetry_tools_of(table: &ChTableDescriptor) -> Vec<McpToolDescriptor> {
    let plural = table.plural_name;
    let plural_slug = sanitize_tool_suffix(plural);
    let time_column = table.default_sort_column;
    let read_permissions: Vec<String> = table
        .read_permissions()
        .iter()
        .map(|p| (*p).to_string())
        .collect();
    let default_select: Vec<String> = default_select_of(table);
    let tool = |name: String, title: String, description: String, input_schema, operation| {
        McpToolDescriptor {
            name,
            description,
            input_schema,
            annotations: ToolAnnotations {
                title,
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            access: McpToolAccess::Read,
            operation,
            table_name: Some(table.table_name.to_string()),
            crud_api_path: table.crud_api_path.map(ToString::to_string),
            required_permissions: read_permissions.clone(),
            readable_columns: default_select.clone(),
            is_analytics: true,
        }
    };
    vec![
        tool(
            format!("list_{plural_slug}"),
            format!("List {plural}"),
            format!("Query {plural} telemetry. Telemetry tables are large: always filter on {time_column} and keep limit small (10-50)."),
            json!({
                "type": "object",
                "properties": {
                    "query": query_property(),
                    "select": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Field names to return. Select only what you need: telemetry rows can be large."
                    },
                    "skip": { "type": "number" },
                    "limit": {
                        "type": "number",
                        "description": format!("Default: {LIST_DEFAULT_LIMIT}, maximum: {LIST_MAX_LIMIT}.")
                    },
                    "sort": {
                        "type": "object",
                        "description": format!("For example {{\"{time_column}\":\"DESC\"}}."),
                        "additionalProperties": { "type": "string", "enum": SORT_DIRECTIONS }
                    }
                },
                "additionalProperties": false
            }),
            McpOperation::List,
        ),
        tool(
            format!("count_{plural_slug}"),
            format!("Count {plural}"),
            format!("Count {plural} telemetry, all of it or what a filter matches. Prefer to filter on {time_column}."),
            json!({
                "type": "object",
                "properties": { "query": query_property() },
                "additionalProperties": false
            }),
            McpOperation::Count,
        ),
    ]
}

/// A telemetry tool's `query` (`buildQueryProperty`): any field, so the fields are not listed
/// tool by tool.
fn query_property() -> Value {
    json!({
        "type": "object",
        "description": QUERY_DESCRIPTION,
        "additionalProperties": true
    })
}

/// What a telemetry read selects when its call names nothing (`generateAllFieldsSelect` of an
/// analytics model, `AnalyticsModelSchema.getModelSchema`): each column whose model says who
/// may read it.
fn default_select_of(table: &ChTableDescriptor) -> Vec<String> {
    let columns: Vec<String> = table
        .columns()
        .iter()
        .filter(|c| c.has_declared_access_control() && !c.read_permissions().is_empty())
        .map(|c| c.key.to_string())
        .collect();
    if columns.is_empty() {
        // `getDefaultSelect`.
        return vec!["_id".into(), "createdAt".into(), "updatedAt".into()];
    }
    columns
}

/// Whether `message` is a telemetry tool's refusal of a filter the API would not read.
pub fn is_filter_problem(message: &str) -> bool {
    message.starts_with(QUERY_NOT_AN_OBJECT_PREFIX) || message.starts_with(NOT_A_FILTER_PREFIX)
}

/// What an agent is told to do after a telemetry tool failed, when the default would mislead
/// (`buildErrorResult`): the filter to write again, or what the status the API refused the read
/// with means (`getSuggestionForStatusCode`).
pub fn suggestion_for_failure(failure: &McpToolFailure, is_oauth: bool) -> Option<&'static str> {
    if is_filter_problem(&failure.message) {
        return Some(FILTER_PROBLEM_SUGGESTION);
    }
    failure
        .status_code
        .map(|status| suggestion_for_status(status, is_oauth))
}

/// What a refused request's status code means for the agent (`getSuggestionForStatusCode`).
pub fn suggestion_for_status(status: u16, is_oauth: bool) -> &'static str {
    match status {
        400 => "The request was invalid. Check required parameters and value formats against the tool's input schema; the details field usually names the offending field. oneuptime_describe_resource lists a resource's fields and how to filter on them.",
        401 if is_oauth => "The sign-in was not accepted for this request. The user may have left the project or been blocked; ask them to connect this MCP client again.",
        401 => "The API key was rejected. Verify the key is correct and not expired (sent via the x-api-key header).",
        402 => "The project's billing does not allow this, and the error says why: a plan the project is not on, an unpaid subscription, or a balance to add. Do not retry: ask a Project Owner to resolve it in Project Settings > Billing and Invoices > Billing.",
        403 if is_oauth => "The signed-in user lacks permission for this operation in this project. Ask a Project Admin to grant their team the relevant permission.",
        403 => "The API key lacks permission for this operation. Ask a Project Admin to grant the relevant permission to the key.",
        404 => "The resource was not found. Use the corresponding list tool to find valid IDs.",
        429 => "Rate limited. Wait a moment and retry.",
        _ => "Use 'oneuptime_help' for guidance on available tools and workflows.",
    }
}

/// Runs the telemetry tool `tool`, or `None` when it is not one. A read the API refused fails
/// with the status code and the answer it refused it with (`OneUptimeApiError`).
pub async fn run_telemetry_tool(
    api: Option<&dyn McpApiClient>,
    tool: &McpToolDescriptor,
    ctx: &ToolExecutionContext,
    arguments: &Map<String, Value>,
) -> Option<Result<Value, McpToolFailure>> {
    if !tool.is_analytics {
        return None;
    }
    Some(run(api, tool, ctx, arguments).await)
}

async fn run(
    api: Option<&dyn McpApiClient>,
    tool: &McpToolDescriptor,
    ctx: &ToolExecutionContext,
    arguments: &Map<String, Value>,
) -> Result<Value, McpToolFailure> {
    let table = tool
        .table_name
        .as_deref()
        .and_then(find_ch_table)
        .ok_or_else(|| crate::catalog::not_run_message(&tool.name))?;
    let crud_path = table
        .crud_api_path
        .ok_or_else(|| crate::catalog::not_run_message(&tool.name))?;
    let headers = credential_headers(ctx)?;

    // A filter the API would not read as one never reaches it (`Tools/FilterCheck`).
    if let Some(problem) = filter_problem(table, arguments.get("query")) {
        return Err(problem.into());
    }

    let api = api.ok_or_else(|| {
        format!(
            "The '{}' tool cannot run on this server: it has no API to read telemetry through. Nothing was read.",
            tool.name
        )
    })?;

    let query = normalize_query_values(table, arguments.get("query"))?;
    let skip = read_skip(arguments.get("skip"));
    let limit = read_limit(arguments.get("limit"));
    let mut body = Map::new();
    body.insert("query".to_owned(), Value::Object(query));
    body.insert(
        "select".to_owned(),
        Value::Object(resolve_select(tool, arguments.get("select"))),
    );
    body.insert("readableColumnsOnly".to_owned(), Value::Bool(true));
    body.insert("skip".to_owned(), json!(skip));
    body.insert("limit".to_owned(), json!(limit));
    if let Some(sort) = arguments.get("sort").filter(|s| !s.is_null()) {
        body.insert("sort".to_owned(), sort.clone());
    }

    let path = match tool.operation {
        McpOperation::List => format!("/api{crud_path}/get-list?skip={skip}&limit={limit}"),
        McpOperation::Count => format!("/api{crud_path}/count"),
        _ => return Err(crate::catalog::not_run_message(&tool.name).into()),
    };
    let answer = read_with_select_retry(api, &path, body, &headers).await?;

    Ok(match tool.operation {
        McpOperation::Count => count_answer(table.plural_name, &answer),
        _ => list_answer(table, &answer, skip, limit),
    })
}

/// The headers a request is sent as the caller with (`McpCredential.getApiHeaders`): an API
/// key as it came, a client that signed in as its delegation token.
pub(crate) fn credential_headers(
    ctx: &ToolExecutionContext,
) -> Result<Vec<(String, String)>, String> {
    if ctx.is_oauth {
        if let Some(token) = ctx.delegation_token.as_deref().filter(|t| !t.is_empty()) {
            return Ok(vec![(
                ou_base_api::HEADER_MCP_DELEGATION.to_owned(),
                token.to_owned(),
            )]);
        }
    } else if let Some(key) = ctx.api_key.as_deref().filter(|k| !k.is_empty()) {
        return Ok(vec![(ou_wire::HEADER_API_KEY.to_owned(), key.to_owned())]);
    }
    // `validateCredential`.
    Err("API key is required. Please provide x-api-key header in your request.".to_owned())
}

/// Sends the read, and - while the API refuses it for a column the select names that the
/// caller may not read - sends it again without that column, up to ten times
/// (`makeApiRequestWithSelectRetry`).
async fn read_with_select_retry(
    api: &dyn McpApiClient,
    path: &str,
    mut body: Map<String, Value>,
    headers: &[(String, String)],
) -> Result<Value, McpToolFailure> {
    let mut attempt = 0usize;
    loop {
        let response = api
            .post_json(path, Value::Object(body.clone()), headers)
            .await?;
        if response.is_success() {
            return Ok(response.body);
        }
        let message = format!(
            "API request failed: {} - {}",
            response.status,
            response.error_message()
        );
        let column = (attempt < MAX_SELECT_COLUMN_RETRIES)
            .then(|| refused_column(&message))
            .flatten()
            .map(str::to_owned);
        let dropped = match (column, body.get_mut("select")) {
            (Some(column), Some(Value::Object(select))) => select.remove(&column).map(|_| column),
            _ => None,
        };
        let Some(column) = dropped else {
            return Err(McpToolFailure::from_api(
                message,
                response.status,
                response.body,
            ));
        };
        attempt += 1;
        tracing::warn!(
            column = %column,
            attempt,
            "the caller may not read a telemetry column; reading again without it"
        );
    }
}

/// The column a refusal names, as `/permissions to select on\s*-\s*([A-Za-z0-9_]+)/` reads it.
pub(crate) fn refused_column(message: &str) -> Option<&str> {
    let at = message.find(SELECT_REFUSAL_MARKER)?;
    let rest = message[at + SELECT_REFUSAL_MARKER.len()..].trim_start();
    let rest = rest.strip_prefix('-')?.trim_start();
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

/// The page a list starts at: `skip` when it is a number, else the first.
fn read_skip(value: Option<&Value>) -> u64 {
    value
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n > 0.0)
        .map_or(0, |n| n.floor() as u64)
}

/// How many rows a list reads: `limit` when it is a number, held to 1 to 100, else ten.
fn read_limit(value: Option<&Value>) -> u64 {
    let max = LIST_MAX_LIMIT as u64;
    value
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .map_or(LIST_DEFAULT_LIMIT as u64, |n| {
            if n < 1.0 {
                1
            } else if n >= max as f64 {
                max
            } else {
                n.floor() as u64
            }
        })
}

/// The select a read sends (`resolveSelect`): the fields the call names, as a list or as an
/// object, or - when it names none - each column the model says who may read.
fn resolve_select(tool: &McpToolDescriptor, select: Option<&Value>) -> Map<String, Value> {
    match select {
        Some(Value::Array(fields)) => {
            let named: Map<String, Value> = fields
                .iter()
                .filter_map(Value::as_str)
                .filter(|f| !f.is_empty())
                .map(|f| (f.to_owned(), Value::Bool(true)))
                .collect();
            if !named.is_empty() {
                return named;
            }
        }
        Some(Value::Object(fields)) if !fields.is_empty() => return fields.clone(),
        _ => {}
    }
    tool.readable_columns
        .iter()
        .map(|c| (c.clone(), Value::Bool(true)))
        .collect()
}

/// Why the API would not read a telemetry tool's `query` as a filter, or `None` when it would
/// (`getFilterProblem`). A field the model does not have is left for the API to refuse, as it
/// does, by name.
fn filter_problem(table: &ChTableDescriptor, query: Option<&Value>) -> Option<String> {
    let query = match query {
        None | Some(Value::Null) => return None,
        Some(Value::Object(query)) => query,
        Some(other) => {
            return Some(format!(
            "{QUERY_NOT_AN_OBJECT_PREFIX}, such as {{\"title\": \"Checkout is down\"}}, not {}.",
            quote(other)
        ))
        }
    };
    let unread: Vec<String> = query
        .iter()
        .filter(|(field, value)| {
            let Value::Object(value) = value else {
                return false;
            };
            table
                .find_column(field)
                .is_some_and(|column| !OBJECT_FILTER_TYPES.contains(&column.column_type))
                && !is_read_as_filter(value)
        })
        .map(|(field, value)| format!("{field} {}", quote(value)))
        .collect();
    if unread.is_empty() {
        return None;
    }
    Some(format!(
        "{NOT_A_FILTER_PREFIX}{}. A filter is a value, for an exact match, or an operator, such as {{\"_type\":\"Search\",\"value\":\"checkout\"}} or {{\"_type\":\"GreaterThan\",\"value\":\"2026-01-01T00:00:00Z\"}}.",
        unread.join(", ")
    ))
}

/// Whether the API reads an object as something other than a plain object
/// (`JSONFunctions.deserializeValue`): an operator or a typed value, by its `_type`, or a
/// buffer.
fn is_read_as_filter(value: &Map<String, Value>) -> bool {
    let Some(kind) = value.get("_type").and_then(Value::as_str) else {
        return false;
    };
    if kind == "Buffer" {
        let inner = value.get("value");
        return inner
            .and_then(|v| v.get("type"))
            .and_then(Value::as_str)
            .is_some_and(|t| t == "Buffer")
            && inner.and_then(|v| v.get("data")).is_some_and(is_truthy);
    }
    FILTER_OBJECT_TYPES.contains(&kind)
}

/// Whether JavaScript reads `value` as true.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// A refused value as a refusal quotes it (`quote`): its JSON, cut at 120 characters.
fn quote(value: &impl serde::Serialize) -> String {
    let text = serde_json::to_string(value).unwrap_or_default();
    if text.chars().count() > MAX_QUOTED_LENGTH {
        let cut: String = text.chars().take(MAX_QUOTED_LENGTH).collect();
        format!("{cut}...")
    } else {
        text
    }
}

/// The query a read sends (`normalizeQueryValues`): a date column's value written as a plain
/// ISO-8601 string is sent as the API takes a date, `{"_type":"DateTime","value":...}`.
/// Operators pass through as written.
fn normalize_query_values(
    table: &ChTableDescriptor,
    query: Option<&Value>,
) -> Result<Map<String, Value>, String> {
    let mut query = query
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (field, value) in &mut query {
        let Value::String(raw) = value else {
            continue;
        };
        if table.find_column(field).is_some_and(is_date_column) {
            *value = normalize_iso_date_string(field, raw)?;
        }
    }
    Ok(query)
}

/// Whether a telemetry column holds a date (Common's analytics `TableColumnType.Date`).
fn is_date_column(column: &ChColumnDescriptor) -> bool {
    column.column_type == "Date"
}

/// A plain ISO-8601 date or date-time, as the API takes a date (`normalizeIsoDateString`):
/// `{"_type":"DateTime","value":"2026-07-04T00:00:00.000Z"}`. Anything else is refused, rather
/// than read as some other date.
fn normalize_iso_date_string(field: &str, raw: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    let Some(parts) = read_iso_date(trimmed) else {
        return Err(format!(
            "Invalid date for '{field}': expected an ISO-8601 timestamp such as \"2026-07-04T00:00:00Z\" or {{\"_type\":\"DateTime\",\"value\":\"2026-07-04T00:00:00Z\"}}."
        ));
    };
    let not_a_date =
        || format!("Invalid date for '{field}': \"{raw}\" is not a valid calendar date.");
    let date =
        NaiveDate::from_ymd_opt(parts.year, parts.month, parts.day).ok_or_else(not_a_date)?;
    let time = NaiveTime::from_hms_nano_opt(parts.hour, parts.minute, parts.second, parts.nanos)
        .ok_or_else(not_a_date)?;
    let offset = FixedOffset::east_opt(parts.offset_seconds).ok_or_else(not_a_date)?;
    let at = offset
        .from_local_datetime(&NaiveDateTime::new(date, time))
        .single()
        .ok_or_else(not_a_date)?
        .with_timezone(&Utc);
    Ok(json!({
        "_type": "DateTime",
        "value": at.to_rfc3339_opts(SecondsFormat::Millis, true),
    }))
}

/// The parts of a date written as `ISO_DATE_PATTERN` takes one.
#[derive(Debug, PartialEq, Eq)]
struct IsoDateParts {
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    nanos: u32,
    offset_seconds: i32,
}

/// Reads `text` as `/^\d{4}-\d{2}-\d{2}(?:[T ]\d{2}:\d{2}(?::\d{2}(?:\.\d{1,9})?)?(?:Z|[+-]\d{2}:?\d{2})?)?$/`
/// (`ISO_DATE_PATTERN`) reads it, or `None` when it does not match. A date-time without an
/// offset is read in the server's time, which is UTC.
fn read_iso_date(text: &str) -> Option<IsoDateParts> {
    let b = text.as_bytes();
    let number = |from: usize, len: usize| -> Option<u32> {
        let digits = b.get(from..from + len)?;
        digits.iter().all(u8::is_ascii_digit).then(|| {
            digits
                .iter()
                .fold(0u32, |n, d| n * 10 + u32::from(d - b'0'))
        })
    };
    let mut parts = IsoDateParts {
        year: i32::try_from(number(0, 4)?).ok()?,
        month: number(5, 2)?,
        day: number(8, 2)?,
        hour: 0,
        minute: 0,
        second: 0,
        nanos: 0,
        offset_seconds: 0,
    };
    if b.get(4) != Some(&b'-') || b.get(7) != Some(&b'-') {
        return None;
    }
    let mut at = 10;
    if at == b.len() {
        return Some(parts);
    }
    if !matches!(b.get(at), Some(b'T' | b' ')) {
        return None;
    }
    parts.hour = number(at + 1, 2)?;
    if b.get(at + 3) != Some(&b':') {
        return None;
    }
    parts.minute = number(at + 4, 2)?;
    at += 6;
    if b.get(at) == Some(&b':') {
        parts.second = number(at + 1, 2)?;
        at += 3;
        if b.get(at) == Some(&b'.') {
            let start = at + 1;
            let end = b[start..]
                .iter()
                .position(|c| !c.is_ascii_digit())
                .map_or(b.len(), |p| start + p);
            let digits = end - start;
            if digits == 0 || digits > 9 {
                return None;
            }
            let fraction = number(start, digits)?;
            parts.nanos = fraction * 10u32.pow(u32::try_from(9 - digits).ok()?);
            at = end;
        }
    }
    match b.get(at) {
        None => Some(parts),
        Some(b'Z') => (at + 1 == b.len()).then_some(parts),
        Some(sign @ (b'+' | b'-')) => {
            let hours = number(at + 1, 2)?;
            at += 3;
            if b.get(at) == Some(&b':') {
                at += 1;
            }
            let minutes = number(at, 2)?;
            if at + 2 != b.len() {
                return None;
            }
            let seconds = i32::try_from(hours * 3600 + minutes * 60).ok()?;
            parts.offset_seconds = if *sign == b'-' { -seconds } else { seconds };
            Some(parts)
        }
        Some(_) => None,
    }
}

/// A list's answer (`formatListResponse`): the rows, how many, and how to read the next page.
/// The analytics route counts no further than the page and the row after it, so a total says
/// at least how many there are.
fn list_answer(table: &ChTableDescriptor, answer: &Value, skip: u64, limit: u64) -> Value {
    let items: Vec<Value> = match answer {
        Value::Array(rows) => rows.clone(),
        _ => answer
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
    };
    let returned = items.len() as u64;
    let total = answer.get("count").filter(|c| c.is_number());
    let has_more = match total.and_then(Value::as_f64) {
        Some(total) => ((skip + returned) as f64) < total,
        None => returned >= limit,
    };
    let message = if items.is_empty() {
        format!("No {} found matching the criteria", table.plural_name)
    } else {
        format!(
            "Returning {returned} of {} matching {}",
            total.map_or_else(|| "unknown".to_owned(), js_number),
            if returned == 1 {
                table.singular_name
            } else {
                table.plural_name
            }
        )
    };
    let mut response = json!({
        "success": true,
        "operation": "list",
        "resourceType": table.plural_name,
        "returnedCount": returned,
        "totalCount": total.cloned().unwrap_or(Value::Null),
        "skip": skip,
        "limit": limit,
        "hasMore": has_more,
        "message": message,
        "data": items,
    });
    if has_more {
        if let Some(response) = response.as_object_mut() {
            response.insert(
                "note".to_owned(),
                json!(format!(
                    "More results available. Repeat the call with skip={} to get the next page.",
                    skip + returned
                )),
            );
        }
    }
    response
}

/// A count's answer (`formatCountResponse`).
fn count_answer(plural_name: &str, answer: &Value) -> Value {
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
    json!({
        "success": true,
        "operation": "count",
        "resourceType": plural_name,
        "message": format!("Total count of {plural_name}: {}", js_number(&count)),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api_client::McpApiResponse;
    use async_trait::async_trait;
    use parking_lot::Mutex;

    fn logs() -> Result<&'static ChTableDescriptor, String> {
        find_ch_table("LogItemV3").ok_or_else(|| "LogItemV3".to_owned())
    }

    #[test]
    fn the_tools_are_nodes() -> Result<(), String> {
        let tools = telemetry_tools_of(logs()?);
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["list_logs", "count_logs"]);
        let list = &tools[0];
        assert_eq!(list.annotations.title, "List Logs");
        assert_eq!(
            list.description,
            "Query Logs telemetry. Telemetry tables are large: always filter on time and keep limit small (10-50)."
        );
        assert_eq!(
            list.input_schema,
            json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "object",
                        "description": "A field's value, or an operator such as {\"_type\":\"GreaterThan\",\"value\":...}. Fields and operators: oneuptime_describe_resource.",
                        "additionalProperties": true
                    },
                    "select": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Field names to return. Select only what you need: telemetry rows can be large."
                    },
                    "skip": { "type": "number" },
                    "limit": { "type": "number", "description": "Default: 10, maximum: 100." },
                    "sort": {
                        "type": "object",
                        "description": "For example {\"time\":\"DESC\"}.",
                        "additionalProperties": { "type": "string", "enum": ["ASC", "DESC"] }
                    }
                },
                "additionalProperties": false
            })
        );
        let count = &tools[1];
        assert_eq!(count.annotations.title, "Count Logs");
        assert_eq!(
            count.description,
            "Count Logs telemetry, all of it or what a filter matches. Prefer to filter on time."
        );
        assert_eq!(
            count.input_schema["properties"]
                .as_object()
                .map(|p| p.keys().cloned().collect::<Vec<_>>()),
            Some(vec!["query".to_owned()])
        );
        assert!(tools.iter().all(|t| t.is_analytics && !t.is_mutating()));

        // A span's list is told to filter on its start.
        let spans = telemetry_tools_of(find_ch_table("SpanItemV3").ok_or("SpanItemV3")?);
        assert_eq!(spans[0].name, "list_spans");
        assert!(spans[0].description.contains("always filter on startTime"));
        Ok(())
    }

    #[test]
    fn the_default_select_is_each_column_a_reader_is_named_for() -> Result<(), String> {
        let select = default_select_of(logs()?);
        assert!(select.iter().any(|c| c == "body"));
        assert!(select.iter().any(|c| c == "time"));
        // Columns no permission reads (`retentionDate`), and those the model gives no access
        // control (`_id`, `createdAt`), are left out, as Node's select leaves them out.
        for left_out in ["retentionDate", "_id", "createdAt"] {
            assert!(!select.iter().any(|c| c == left_out), "{left_out}");
        }
        Ok(())
    }

    #[test]
    fn a_filter_the_api_would_not_read_is_refused() -> Result<(), String> {
        let logs = logs()?;
        assert_eq!(filter_problem(logs, None), None);
        assert_eq!(filter_problem(logs, Some(&Value::Null)), None);
        assert_eq!(
            filter_problem(logs, Some(&json!("severityText = ERROR"))),
            Some("query is an object of field names, such as {\"title\": \"Checkout is down\"}, not \"severityText = ERROR\".".to_owned())
        );
        // Values, operators and a map filtered by its keys are read.
        let read = json!({
            "severityText": "ERROR",
            "time": { "_type": "GreaterThan", "value": "2026-01-01T00:00:00Z" },
            "body": { "_type": "Search", "value": "checkout" },
            "attributes": { "http.method": "GET" },
            "notAColumn": { "$gt": 1 }
        });
        assert_eq!(filter_problem(logs, Some(&read)), None);
        // MongoDB's operators, and operators OneUptime does not have, are not.
        let unread = json!({
            "time": { "$gt": "2026-01-01" },
            "body": { "_type": "Contains", "value": "checkout" }
        });
        let problem = filter_problem(logs, Some(&unread)).ok_or("refused")?;
        assert_eq!(
            problem,
            "Not a value or an operator OneUptime reads: body {\"_type\":\"Contains\",\"value\":\"checkout\"}, time {\"$gt\":\"2026-01-01\"}. A filter is a value, for an exact match, or an operator, such as {\"_type\":\"Search\",\"value\":\"checkout\"} or {\"_type\":\"GreaterThan\",\"value\":\"2026-01-01T00:00:00Z\"}."
        );
        assert!(is_filter_problem(&problem));
        assert_eq!(
            suggestion_for_failure(&McpToolFailure::from(problem.clone()), false),
            Some(FILTER_PROBLEM_SUGGESTION)
        );
        // A long value is quoted in part: its first 120 characters.
        let long = json!({ "body": { "x": "y".repeat(300) } });
        let problem = filter_problem(logs, Some(&long)).ok_or("refused")?;
        let quoted = format!("body {{\"x\":\"{}.... A filter", "y".repeat(114));
        assert!(problem.contains(&quoted), "{problem}");
        Ok(())
    }

    #[test]
    fn a_date_written_plainly_is_sent_as_the_api_takes_a_date() -> Result<(), String> {
        let logs = logs()?;
        let query = json!({
            "createdAt": "2026-07-04",
            "retentionDate": "2026-07-04 10:30:15.123456+02:00",
            "time": "2026-07-04T00:00:00Z",
            "severityText": "2026-07-04"
        });
        let normalized = normalize_query_values(logs, Some(&query))?;
        assert_eq!(
            normalized["createdAt"],
            json!({ "_type": "DateTime", "value": "2026-07-04T00:00:00.000Z" })
        );
        assert_eq!(
            normalized["retentionDate"],
            json!({ "_type": "DateTime", "value": "2026-07-04T08:30:15.123Z" })
        );
        // `time` is a DateTime64 column, and a text column holds text: both are left as written.
        assert_eq!(normalized["time"], json!("2026-07-04T00:00:00Z"));
        assert_eq!(normalized["severityText"], json!("2026-07-04"));

        assert_eq!(
            normalize_query_values(logs, Some(&json!({ "createdAt": "tomorrow" }))),
            Err("Invalid date for 'createdAt': expected an ISO-8601 timestamp such as \"2026-07-04T00:00:00Z\" or {\"_type\":\"DateTime\",\"value\":\"2026-07-04T00:00:00Z\"}.".to_owned())
        );
        assert_eq!(
            normalize_query_values(logs, Some(&json!({ "createdAt": "2026-02-30" }))),
            Err(
                "Invalid date for 'createdAt': \"2026-02-30\" is not a valid calendar date."
                    .to_owned()
            )
        );
        for refused in [
            "2026-7-04",
            "2026-07-04T10",
            "2026-07-04T10:00:00.1234567891Z",
            "2026-07-04T10:00Zx",
            "2026-07-04T10:00+5",
        ] {
            assert!(read_iso_date(refused).is_none(), "{refused}");
        }
        assert_eq!(
            read_iso_date("2026-07-04T10:00-0330").map(|p| p.offset_seconds),
            Some(-(3 * 3600 + 30 * 60))
        );
        Ok(())
    }

    #[test]
    fn a_refusal_names_the_column_it_was_refused_for() {
        assert_eq!(
            refused_column("API request failed: 403 - You do not have permissions to select on - retentionDate. Ask your admin."),
            Some("retentionDate")
        );
        assert_eq!(
            refused_column("permissions to select on-body"),
            Some("body")
        );
        assert_eq!(refused_column("You do not have permissions to read"), None);
    }

    #[test]
    fn skip_and_limit_are_read_as_numbers() {
        assert_eq!(read_skip(None), 0);
        assert_eq!(read_skip(Some(&json!(20))), 20);
        assert_eq!(read_skip(Some(&json!(-3))), 0);
        assert_eq!(read_skip(Some(&json!("20"))), 0);
        assert_eq!(read_limit(None), 10);
        assert_eq!(read_limit(Some(&json!(25))), 25);
        assert_eq!(read_limit(Some(&json!(2.5))), 2);
        assert_eq!(read_limit(Some(&json!(0))), 1);
        assert_eq!(read_limit(Some(&json!(5000))), 100);
    }

    #[test]
    fn answers_are_worded_as_nodes() -> Result<(), String> {
        let logs = logs()?;
        let answer = json!({ "data": [{ "body": "a" }, { "body": "b" }], "count": 13, "skip": 10, "limit": 2 });
        let listed = list_answer(logs, &answer, 10, 2);
        assert_eq!(listed["resourceType"], json!("Logs"));
        assert_eq!(listed["returnedCount"], json!(2));
        assert_eq!(listed["totalCount"], json!(13));
        assert_eq!(listed["hasMore"], json!(true));
        assert_eq!(listed["message"], json!("Returning 2 of 13 matching Logs"));
        assert_eq!(
            listed["note"],
            json!("More results available. Repeat the call with skip=12 to get the next page.")
        );
        let one = list_answer(
            logs,
            &json!({ "data": [{ "body": "a" }], "count": 1 }),
            0,
            10,
        );
        assert_eq!(one["message"], json!("Returning 1 of 1 matching Log"));
        assert_eq!(one["hasMore"], json!(false));
        assert!(one.get("note").is_none());
        let none = list_answer(logs, &json!({ "data": [], "count": 0 }), 0, 10);
        assert_eq!(
            none["message"],
            json!("No Logs found matching the criteria")
        );

        assert_eq!(
            count_answer("Logs", &json!({ "count": 7 })),
            json!({
                "success": true,
                "operation": "count",
                "resourceType": "Logs",
                "count": 7,
                "message": "Total count of Logs: 7"
            })
        );
        assert_eq!(
            count_answer(
                "Logs",
                &json!({ "count": { "_type": "PositiveNumber", "value": 3 } })
            )["count"],
            json!(3)
        );
        Ok(())
    }

    #[test]
    fn a_failure_is_told_what_its_status_means() {
        let refused = McpToolFailure::from_api(
            "API request failed: 403 - Forbidden".to_owned(),
            403,
            json!({ "message": "Forbidden" }),
        );
        assert_eq!(
            suggestion_for_failure(&refused, false),
            Some("The API key lacks permission for this operation. Ask a Project Admin to grant the relevant permission to the key.")
        );
        assert_eq!(
            suggestion_for_failure(&refused, true),
            Some("The signed-in user lacks permission for this operation in this project. Ask a Project Admin to grant their team the relevant permission.")
        );
        // A failure no route answered has no status to explain: the default suggestion stands.
        let invalid = McpToolFailure::from("Invalid date for 'x'".to_owned());
        assert_eq!(suggestion_for_failure(&invalid, false), None);
        // What a route answered is kept whole; an answer of nothing is no details.
        assert_eq!(refused.details, Some(json!({ "message": "Forbidden" })));
        assert_eq!(
            McpToolFailure::from_api(
                "API request failed: 500 - status 500".to_owned(),
                500,
                Value::Null
            )
            .details,
            None
        );
    }

    /// A request the API was sent: its path, its body and its headers.
    type SentRequest = (String, Value, Vec<(String, String)>);

    /// The API, answering each request with the next answer it was given, and keeping what it
    /// was sent.
    #[derive(Debug)]
    struct ScriptedApi {
        answers: Mutex<Vec<McpApiResponse>>,
        sent: Mutex<Vec<SentRequest>>,
    }

    #[async_trait]
    impl McpApiClient for ScriptedApi {
        async fn post_json(
            &self,
            path: &str,
            body: Value,
            headers: &[(String, String)],
        ) -> Result<McpApiResponse, String> {
            self.sent
                .lock()
                .push((path.to_owned(), body, headers.to_vec()));
            let mut answers = self.answers.lock();
            if answers.is_empty() {
                return Err("no answer".to_owned());
            }
            Ok(answers.remove(0))
        }
    }

    fn list_logs() -> Result<McpToolDescriptor, String> {
        telemetry_tools_of(logs()?)
            .into_iter()
            .next()
            .ok_or_else(|| "list_logs".to_owned())
    }

    #[tokio::test]
    async fn a_read_is_sent_as_the_caller_and_without_the_columns_it_may_not_read(
    ) -> Result<(), String> {
        let refused = |column: &str| McpApiResponse {
            status: 403,
            body: json!({ "message": format!("You do not have permissions to select on - {column}.") }),
        };
        let api = ScriptedApi {
            answers: Mutex::new(vec![
                refused("body"),
                refused("traceId"),
                McpApiResponse {
                    status: 200,
                    body: json!({ "data": [{ "severityText": "ERROR" }], "count": 1, "hasMore": false }),
                },
            ]),
            sent: Mutex::new(Vec::new()),
        };
        let ctx = ToolExecutionContext {
            project_id: Some("p".to_owned()),
            api_key: Some("key-1".to_owned()),
            ..ToolExecutionContext::default()
        };
        let args: Map<String, Value> = json!({
            "query": { "severityText": "ERROR" },
            "select": ["severityText", "body", "traceId"],
            "limit": 5,
            "skip": 15,
            "sort": { "time": "DESC" }
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let answer = run_telemetry_tool(Some(&api), &list_logs()?, &ctx, &args)
            .await
            .ok_or("a telemetry tool")?
            .map_err(|failure| failure.message)?;
        assert_eq!(answer["returnedCount"], json!(1));
        assert_eq!(answer["skip"], json!(15));
        assert_eq!(answer["limit"], json!(5));

        let sent = api.sent.lock();
        assert_eq!(sent.len(), 3);
        let (path, body, headers) = &sent[0];
        assert_eq!(path, "/api/logs/get-list?skip=15&limit=5");
        assert_eq!(headers, &vec![("apikey".to_owned(), "key-1".to_owned())]);
        assert_eq!(body["readableColumnsOnly"], json!(true));
        assert_eq!(body["sort"], json!({ "time": "DESC" }));
        assert_eq!(
            body["select"],
            json!({ "severityText": true, "body": true, "traceId": true })
        );
        assert_eq!(
            sent[1].1["select"],
            json!({ "severityText": true, "traceId": true })
        );
        assert_eq!(sent[2].1["select"], json!({ "severityText": true }));
        Ok(())
    }

    #[tokio::test]
    async fn a_signed_in_client_sends_its_delegation_token_and_nothing_else() -> Result<(), String>
    {
        let api = ScriptedApi {
            answers: Mutex::new(vec![McpApiResponse {
                status: 200,
                body: json!({ "count": 4 }),
            }]),
            sent: Mutex::new(Vec::new()),
        };
        let ctx = ToolExecutionContext {
            project_id: Some("p".to_owned()),
            is_oauth: true,
            delegation_token: Some("delegation".to_owned()),
            api_key: Some("never-sent".to_owned()),
            ..ToolExecutionContext::default()
        };
        let count_logs = telemetry_tools_of(logs()?)
            .into_iter()
            .nth(1)
            .ok_or("count_logs")?;
        let answer = run_telemetry_tool(Some(&api), &count_logs, &ctx, &Map::new())
            .await
            .ok_or("a telemetry tool")?
            .map_err(|failure| failure.message)?;
        assert_eq!(answer["count"], json!(4));
        let sent = api.sent.lock();
        assert_eq!(sent[0].0, "/api/logs/count");
        assert_eq!(
            sent[0].2,
            vec![(
                "x-oneuptime-mcp-delegation".to_owned(),
                "delegation".to_owned()
            )]
        );
        Ok(())
    }

    #[tokio::test]
    async fn nothing_is_sent_without_a_credential_or_with_a_filter_the_api_would_not_read(
    ) -> Result<(), String> {
        let api = ScriptedApi {
            answers: Mutex::new(Vec::new()),
            sent: Mutex::new(Vec::new()),
        };
        let anonymous = ToolExecutionContext::default();
        assert_eq!(
            run_telemetry_tool(Some(&api), &list_logs()?, &anonymous, &Map::new()).await,
            Some(Err(McpToolFailure::from(
                "API key is required. Please provide x-api-key header in your request.".to_owned()
            )))
        );
        let ctx = ToolExecutionContext {
            api_key: Some("key-1".to_owned()),
            ..ToolExecutionContext::default()
        };
        let args: Map<String, Value> = json!({ "query": { "time": { "$gt": "2026-01-01" } } })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let refused = run_telemetry_tool(Some(&api), &list_logs()?, &ctx, &args)
            .await
            .ok_or("a telemetry tool")?;
        assert!(refused.is_err_and(
            |failure| is_filter_problem(&failure.message) && failure.status_code.is_none()
        ));
        assert!(api.sent.lock().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_read_the_api_refuses_keeps_its_status_and_answer() -> Result<(), String> {
        let refusal = json!({ "message": "You do not have permission to read logs." });
        let api = ScriptedApi {
            answers: Mutex::new(vec![McpApiResponse {
                status: 422,
                body: refusal.clone(),
            }]),
            sent: Mutex::new(Vec::new()),
        };
        let ctx = ToolExecutionContext {
            api_key: Some("key-1".to_owned()),
            ..ToolExecutionContext::default()
        };
        let failure = run_telemetry_tool(Some(&api), &list_logs()?, &ctx, &Map::new())
            .await
            .ok_or("a telemetry tool")?
            .err()
            .ok_or("a refused read")?;
        assert_eq!(
            failure,
            McpToolFailure {
                message: "API request failed: 422 - You do not have permission to read logs."
                    .to_owned(),
                status_code: Some(422),
                details: Some(refusal),
            }
        );
        assert_eq!(api.sent.lock().len(), 1);
        Ok(())
    }
}
