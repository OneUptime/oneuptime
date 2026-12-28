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
//! One thing is not as Node ran it: Node sent `skip` and `limit` in the body, which the
//! analytics route never reads (it reads them from the query string, as `BaseAnalyticsAPI`
//! does), so every page was the route's first ten rows whatever the tool was asked. Here they
//! are sent where the route reads them.

use crate::api_calls::{credential_headers, read_with_select_retry};
use crate::api_client::McpApiClient;
use crate::catalog::{
    not_run_message, tool_name_form, McpOperation, McpToolAccess, McpToolDescriptor,
    McpToolFailure, ToolAnnotations, ToolExecutionContext, LIST_DEFAULT_LIMIT, LIST_MAX_LIMIT,
};
use crate::tool_answers::{count_answer, list_answer, Kind};
use crate::tool_inputs::{asked_select, filter_problem, normalize_values};
use ou_schema_ir::{find_ch_table, ChTableDescriptor};
use serde_json::{json, Map, Value};

/// What a `query` takes (`QUERY_DESCRIPTION`).
const QUERY_DESCRIPTION: &str = "A field's value, or an operator such as {\"_type\":\"GreaterThan\",\"value\":...}. Fields and operators: oneuptime_describe_resource.";

/// The directions a list sorts by (`SORT_DIRECTIONS`: `SortOrder`'s values).
pub(crate) const SORT_DIRECTIONS: [&str; 2] = ["ASC", "DESC"];

/// The `list_` and `count_` tools of a ClickHouse model (`generateToolsForAnalyticsModel`):
/// read-only, as telemetry is sent by OpenTelemetry, never made by an agent.
pub(crate) fn telemetry_tools_of(table: &ChTableDescriptor) -> Vec<McpToolDescriptor> {
    let plural = table.plural_name;
    let plural_slug = tool_name_form(plural);
    let time_column = table.default_sort_column;
    let read_permissions: Vec<String> = table
        .read_permissions()
        .iter()
        .map(|p| (*p).to_string())
        .collect();
    let tool = |name: String, title: String, description: String, input_schema, operation| {
        McpToolDescriptor {
            name,
            description,
            input_schema,
            annotations: ToolAnnotations::reads(title),
            access: McpToolAccess::Read,
            operation,
            table_name: Some(table.table_name.to_string()),
            crud_api_path: table.crud_api_path.map(ToString::to_string),
            required_permissions: read_permissions.clone(),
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

/// The `query` of a tool that lists or counts (`buildQueryProperty`): any field, so the fields
/// are not listed tool by tool.
pub(crate) fn query_property() -> Value {
    json!({
        "type": "object",
        "description": QUERY_DESCRIPTION,
        "additionalProperties": true
    })
}

/// What a telemetry read selects when its call names nothing (`generateAllFieldsSelect` of an
/// analytics model, `AnalyticsModelSchema.getModelSchema`): each column whose model says who
/// may read it.
fn default_select_of(table: &ChTableDescriptor) -> Map<String, Value> {
    let mut columns: Vec<&str> = table
        .columns()
        .iter()
        .filter(|c| c.has_declared_access_control() && !c.read_permissions().is_empty())
        .map(|c| c.key)
        .collect();
    if columns.is_empty() {
        // `getDefaultSelect`.
        columns = vec!["_id", "createdAt", "updatedAt"];
    }
    let named = columns
        .into_iter()
        .map(|column| (column.to_owned(), Value::Bool(true)));
    named.collect()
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
    let not_run = || not_run_message(&tool.name);
    let table = tool.table_name.as_deref().and_then(find_ch_table);
    let table = table.ok_or_else(not_run)?;
    let crud_path = table.crud_api_path.ok_or_else(not_run)?;
    let headers = credential_headers(ctx)?;

    let type_of = |field: &str| table.find_column(field).map(|column| column.column_type);
    if let Some(problem) = filter_problem(arguments.get("query"), type_of) {
        return Err(problem.into());
    }
    let api = api.ok_or_else(|| {
        format!(
            "The '{}' tool cannot run on this server: it has no API to read telemetry through. Nothing was read.",
            tool.name
        )
    })?;

    let query = arguments.get("query").and_then(Value::as_object).cloned();
    let query = normalize_values(query.unwrap_or_default(), type_of)?;
    let select = asked_select(arguments.get("select")).unwrap_or_else(|| default_select_of(table));
    let skip = read_skip(arguments.get("skip"));
    let limit = read_limit(arguments.get("limit"));
    let mut body = Map::from_iter([
        ("query".to_owned(), Value::Object(query)),
        ("select".to_owned(), Value::Object(select)),
        ("readableColumnsOnly".to_owned(), Value::Bool(true)),
        ("skip".to_owned(), json!(skip)),
        ("limit".to_owned(), json!(limit)),
    ]);
    if let Some(sort) = arguments.get("sort").filter(|s| !s.is_null()) {
        body.insert("sort".to_owned(), sort.clone());
    }

    let kind = Kind {
        one: table.singular_name,
        many: table.plural_name,
    };
    match tool.operation {
        McpOperation::List => {
            let path = format!("/api{crud_path}/get-list?skip={skip}&limit={limit}");
            let page = read_with_select_retry(api, &path, body, &ctx.sort_order, &headers).await?;
            let (skip, limit) = (json!(skip), json!(limit));
            Ok(list_answer(kind, page, Some(&skip), Some(&limit)))
        }
        McpOperation::Count => {
            let path = format!("/api{crud_path}/count");
            let counted = read_with_select_retry(api, &path, body, &[], &headers).await?;
            Ok(count_answer(kind, &counted))
        }
        _ => Err(not_run().into()),
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api_calls::{suggestion_for_failure, FILTER_PROBLEM_SUGGESTION};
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
        assert_eq!(select.get("body"), Some(&json!(true)));
        assert_eq!(select.get("time"), Some(&json!(true)));
        // Columns no permission reads (`retentionDate`), and those the model gives no access
        // control (`_id`, `createdAt`), are left out, as Node's select leaves them out.
        for left_out in ["retentionDate", "_id", "createdAt"] {
            assert!(!select.contains_key(left_out), "{left_out}");
        }
        Ok(())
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
        assert!(
            refused.is_err_and(|failure| suggestion_for_failure(&failure, false)
                == Some(FILTER_PROBLEM_SUGGESTION)
                && failure.status_code.is_none())
        );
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
