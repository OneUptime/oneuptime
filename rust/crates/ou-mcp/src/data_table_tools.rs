//! Data Observability over MCP (Node's `get_data_table_freshness`, `WorkflowTools.ts`): whether a
//! table Data Observability watches is fresh, read from `POST
//! /api/data-observability/tables/freshness` as the caller - the answer the route gives each
//! table the name matches, with the sentence an agent can quote.
//!
//! The route reads as the caller's Data Observability read scope, and answers a project API key
//! too, as Node's did. A refusal fails the call with the route's status code and answer, as
//! Node's `OneUptimeApiError` did.

use serde_json::{json, Map, Value};

use crate::api_client::McpApiClient;
use crate::catalog::{
    McpOperation, McpToolAccess, McpToolDescriptor, McpToolFailure, ToolAnnotations,
    ToolExecutionContext,
};
use crate::telemetry_tools::credential_headers;

/// `get_data_table_freshness`.
pub const GET_DATA_TABLE_FRESHNESS_TOOL_NAME: &str = "get_data_table_freshness";

/// The route the tool reads.
pub const DATA_TABLE_FRESHNESS_PATH: &str = "/api/data-observability/tables/freshness";

/// Whether this module runs the tool `name`.
pub fn is_data_table_tool(name: &str) -> bool {
    name == GET_DATA_TABLE_FRESHNESS_TOOL_NAME
}

/// The tool, as Node's `WORKFLOW_TOOL_DEFINITIONS` describes it. It is read-only, so it has
/// `readOnlyToolAnnotations()`.
pub fn data_table_tool_descriptors() -> Vec<McpToolDescriptor> {
    vec![McpToolDescriptor {
        name: GET_DATA_TABLE_FRESHNESS_TOOL_NAME.to_owned(),
        description: "Whether a table Data Observability watches is fresh, before you use its data: fresh or late by its own learned rhythm, when it last changed and how often it usually does, its open alerts, the pipelines that write it with how their latest run went, and the data products it is part of. Pass table: its schema.table key (public.orders), its name alone (orders), or its ID. A name several databases share answers with each match. Read-only.".to_owned(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "table": {
                    "type": "string",
                    "description": "The table: its schema.table key (public.orders), its name alone (orders), or its ID.",
                },
            },
            "required": ["table"],
            "additionalProperties": false,
        }),
        annotations: ToolAnnotations {
            title: "Get Data Table Freshness".to_owned(),
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: false,
            open_world_hint: false,
        },
        access: McpToolAccess::Read,
        operation: McpOperation::Custom,
        table_name: None,
        crud_api_path: None,
        required_permissions: Vec::new(),
        readable_columns: Vec::new(),
        is_analytics: false,
    }]
}

/// Runs the tool `name`, or answers `None` when it is not this module's.
pub async fn run_data_table_tool(
    api: Option<&dyn McpApiClient>,
    ctx: &ToolExecutionContext,
    name: &str,
    arguments: &Map<String, Value>,
) -> Option<Result<Value, McpToolFailure>> {
    if !is_data_table_tool(name) {
        return None;
    }
    Some(get_data_table_freshness(api, ctx, arguments).await)
}

/// `requireString`: the argument, as sent, when it is a string that is not blank.
fn require_string(arguments: &Map<String, Value>, key: &str) -> Result<String, McpToolFailure> {
    match arguments.get(key) {
        Some(Value::String(value)) if !value.trim().is_empty() => Ok(value.clone()),
        _ => Err(format!("'{key}' is required.").into()),
    }
}

/// What the tool answers for the route's `tables` (`getDataTableFreshness`): each table's
/// answer, a line each, or that no watched table has the name.
fn freshness_answer(table: &str, tables: Vec<Value>) -> Value {
    let message = match tables.is_empty() {
        true => format!("No table Data Observability watches is called \"{table}\"."),
        false => tables
            .iter()
            .map(|row| match row.get("answer") {
                Some(Value::String(answer)) => answer.clone(),
                Some(Value::Number(number)) => number.to_string(),
                Some(Value::Bool(true)) => "true".to_owned(),
                _ => String::new(),
            })
            .collect::<Vec<_>>()
            .join("\n"),
    };
    json!({
        "success": true,
        "operation": GET_DATA_TABLE_FRESHNESS_TOOL_NAME,
        "table": table,
        "matches": tables.len(),
        "tables": tables,
        "message": message,
    })
}

async fn get_data_table_freshness(
    api: Option<&dyn McpApiClient>,
    ctx: &ToolExecutionContext,
    arguments: &Map<String, Value>,
) -> Result<Value, McpToolFailure> {
    let table = require_string(arguments, "table")?;
    // `validateCredential`, before anything is sent.
    let headers = credential_headers(ctx)?;
    let api = api.ok_or_else(|| {
        format!(
            "The '{GET_DATA_TABLE_FRESHNESS_TOOL_NAME}' tool cannot run on this server: it has no API to read Data Observability through. Nothing was read."
        )
    })?;
    let response = api
        .post_json(
            DATA_TABLE_FRESHNESS_PATH,
            json!({ "table": table }),
            &headers,
        )
        .await?;
    if !response.is_success() {
        return Err(McpToolFailure::from_api(
            format!(
                "API request failed: {} - {}",
                response.status,
                response.error_message()
            ),
            response.status,
            response.body,
        ));
    }
    let tables = match response.body.get("tables") {
        Some(Value::Array(tables)) => tables.clone(),
        _ => Vec::new(),
    };
    Ok(freshness_answer(&table, tables))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn each_tables_answer_is_a_line_of_the_message() {
        let answer = freshness_answer(
            "orders",
            vec![
                json!({ "dataAssetId": "a", "answer": "public.orders on Orders DB is Late." }),
                json!({ "dataAssetId": "b", "answer": "sales.orders on Sales DB is fresh." }),
            ],
        );
        assert_eq!(answer["success"], json!(true));
        assert_eq!(answer["operation"], json!("get_data_table_freshness"));
        assert_eq!(answer["table"], json!("orders"));
        assert_eq!(answer["matches"], json!(2));
        assert_eq!(
            answer["message"],
            json!("public.orders on Orders DB is Late.\nsales.orders on Sales DB is fresh.")
        );
        assert_eq!(answer["tables"][1]["dataAssetId"], json!("b"));
    }

    #[test]
    fn no_match_is_said_in_words() {
        let answer = freshness_answer("orders", Vec::new());
        assert_eq!(answer["matches"], json!(0));
        assert_eq!(
            answer["message"],
            json!("No table Data Observability watches is called \"orders\".")
        );
    }

    #[test]
    fn a_table_is_required_and_kept_as_sent() -> Result<(), String> {
        for missing in [json!({}), json!({ "table": "  " }), json!({ "table": 7 })] {
            let refused = require_string(&arguments(missing.clone()), "table")
                .err()
                .ok_or_else(|| format!("{missing} was taken"))?;
            assert_eq!(refused.message, "'table' is required.");
        }
        assert_eq!(
            require_string(&arguments(json!({ "table": " public.orders " })), "table")
                .map_err(|failure| failure.message)?,
            " public.orders "
        );
        Ok(())
    }

    #[test]
    fn the_tool_is_described_as_node_described_it() -> Result<(), String> {
        let tools = data_table_tool_descriptors();
        let [tool] = tools.as_slice() else {
            return Err(format!("expected one tool, found {}", tools.len()));
        };
        assert_eq!(tool.name, "get_data_table_freshness");
        assert_eq!(tool.annotations.title, "Get Data Table Freshness");
        assert!(tool.annotations.read_only_hint);
        assert!(!tool.annotations.destructive_hint);
        assert!(!tool.is_mutating());
        assert_eq!(tool.access, McpToolAccess::Read);
        assert_eq!(tool.input_schema["required"], json!(["table"]));
        Ok(())
    }
}
