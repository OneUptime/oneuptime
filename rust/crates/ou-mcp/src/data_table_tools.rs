//! Data Observability over MCP (Node's `get_data_table_freshness` and `get_data_table_lineage`,
//! `WorkflowTools.ts`): whether a table Data Observability watches is fresh, read from `POST
//! /api/data-observability/tables/freshness` as the caller - the answer the route gives each
//! table the name matches, with the sentence an agent can quote - and what it is built from and
//! what is built from it, read from `POST /api/data-observability/tables/lineage/answer`.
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

/// `get_data_table_lineage`.
pub const GET_DATA_TABLE_LINEAGE_TOOL_NAME: &str = "get_data_table_lineage";

/// The route it reads (`DATA_OBSERVABILITY_API_ROUTES.tableLineageAnswer`).
pub const DATA_TABLE_LINEAGE_PATH: &str = "/api/data-observability/tables/lineage/answer";

/// The steps each way a lineage goes when none is asked for, and the most it goes
/// (`DEFAULT_DATA_LINEAGE_DEPTH`, `MAX_DATA_LINEAGE_DEPTH`).
const DEFAULT_LINEAGE_DEPTH: i64 = 3;
const MAX_LINEAGE_DEPTH: i64 = 5;

/// Whether this module runs the tool `name`.
pub fn is_data_table_tool(name: &str) -> bool {
    name == GET_DATA_TABLE_FRESHNESS_TOOL_NAME || name == GET_DATA_TABLE_LINEAGE_TOOL_NAME
}

/// The tools, as Node's `WORKFLOW_TOOL_DEFINITIONS` describes them. They are read-only, so they
/// have `readOnlyToolAnnotations()`.
pub fn data_table_tool_descriptors() -> Vec<McpToolDescriptor> {
    vec![freshness_descriptor(), lineage_descriptor()]
}

/// `get_data_table_lineage`'s descriptor.
fn lineage_descriptor() -> McpToolDescriptor {
    McpToolDescriptor {
        name: GET_DATA_TABLE_LINEAGE_TOOL_NAME.to_owned(),
        description: "What a table Data Observability watches is built from and what is built from it, before you change it or trust its data: the tables upstream and downstream, several steps each way, that are late, dropped, have open alerts, or whose pipeline failed its last run - nearest first, with how many steps away and the tables between - then the rest, the pipelines that load the upstream tables from outside with their latest run, and the BI dashboards built on it. Pass table: its schema.table key (public.orders), its name alone (orders), or its ID; and depth: the steps each way, 1 to 5 (default 3). A name several databases share answers with each match. Read-only.".to_owned(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "table": {
                    "type": "string",
                    "description": "The table: its schema.table key (public.orders), its name alone (orders), or its ID.",
                },
                "depth": {
                    "type": "number",
                    "description": "How many steps each way (default 3, max 5). Ask with more when the answer says the lineage goes on.",
                },
            },
            "required": ["table"],
            "additionalProperties": false,
        }),
        annotations: ToolAnnotations {
            title: "Get Data Table Lineage".to_owned(),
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
    }
}

/// `get_data_table_freshness`'s descriptor.
fn freshness_descriptor() -> McpToolDescriptor {
    McpToolDescriptor {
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
    }
}

/// Runs the tool `name`, or answers `None` when it is not this module's.
pub async fn run_data_table_tool(
    api: Option<&dyn McpApiClient>,
    ctx: &ToolExecutionContext,
    name: &str,
    arguments: &Map<String, Value>,
) -> Option<Result<Value, McpToolFailure>> {
    match name {
        GET_DATA_TABLE_FRESHNESS_TOOL_NAME => {
            Some(get_data_table_freshness(api, ctx, arguments).await)
        }
        GET_DATA_TABLE_LINEAGE_TOOL_NAME => Some(get_data_table_lineage(api, ctx, arguments).await),
        _ => None,
    }
}

/// `readDataLineageDepth`: the steps each way asked for, a number or a number's text, rounded
/// down and held to 1 to 5; 3 for anything else.
fn lineage_depth(value: Option<&Value>) -> i64 {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) if !text.trim().is_empty() => {
            Some(ou_sandbox::js::value::string_to_number(text))
        }
        _ => None,
    };
    match number.filter(|number| number.is_finite()) {
        // Held to 1 to 5 before it is made whole, so no number is too big to be one.
        Some(number) => number.floor().clamp(1.0, MAX_LINEAGE_DEPTH as f64) as i64,
        None => DEFAULT_LINEAGE_DEPTH,
    }
}

/// What the tool answers for the route's `tables` (`getDataTableLineage`): the lineage of each
/// table the name matches is the message, and each match is listed by its ID, name and database
/// alone, to ask about one again - the route's own structure tells the same tables again, at
/// twice the length, and an MCP client reads all of it into its model.
fn lineage_answer(table: &str, depth: i64, tables: Vec<Value>) -> Value {
    let text_of = |row: &Value, key: &str| match row.get(key) {
        Some(Value::String(text)) if !text.is_empty() => json!(text),
        _ => Value::Null,
    };
    let answers: Vec<String> = tables
        .iter()
        .map(|row| match row.get("answer") {
            Some(Value::String(answer)) => answer.clone(),
            Some(Value::Number(number)) => number.to_string(),
            Some(Value::Bool(true)) => "true".to_owned(),
            _ => String::new(),
        })
        .collect();
    let message = match tables.len() {
        0 => format!("No table Data Observability watches is called \"{table}\"."),
        1 => answers.join("\n\n"),
        many => std::iter::once(format!(
            "{many} watched tables are called \"{table}\". The lineage of each:"
        ))
        .chain(answers)
        .collect::<Vec<_>>()
        .join("\n\n"),
    };
    json!({
        "success": true,
        "operation": GET_DATA_TABLE_LINEAGE_TOOL_NAME,
        "table": table,
        "depth": depth,
        "matches": tables.len(),
        "tables": tables
            .iter()
            .map(|row| json!({
                "dataAssetId": text_of(row, "dataAssetId"),
                "name": text_of(row, "name"),
                "database": text_of(row, "database"),
            }))
            .collect::<Vec<_>>(),
        "message": message,
    })
}

async fn get_data_table_lineage(
    api: Option<&dyn McpApiClient>,
    ctx: &ToolExecutionContext,
    arguments: &Map<String, Value>,
) -> Result<Value, McpToolFailure> {
    let table = require_string(arguments, "table")?;
    let depth = lineage_depth(arguments.get("depth"));
    // `validateCredential`, before anything is sent.
    let headers = credential_headers(ctx)?;
    let api = api.ok_or_else(|| {
        format!(
            "The '{GET_DATA_TABLE_LINEAGE_TOOL_NAME}' tool cannot run on this server: it has no API to read Data Observability through. Nothing was read."
        )
    })?;
    let response = api
        .post_json(
            DATA_TABLE_LINEAGE_PATH,
            json!({ "table": table, "depth": depth }),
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
        Some(Value::Array(tables)) => tables
            .iter()
            .map(|row| match row {
                Value::Object(_) => row.clone(),
                _ => json!({}),
            })
            .collect(),
        _ => Vec::new(),
    };
    Ok(lineage_answer(&table, depth, tables))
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
    fn the_tools_are_described_as_node_described_them() -> Result<(), String> {
        let tools = data_table_tool_descriptors();
        let [freshness, lineage] = tools.as_slice() else {
            return Err(format!("expected two tools, found {}", tools.len()));
        };
        assert_eq!(freshness.name, "get_data_table_freshness");
        assert_eq!(freshness.annotations.title, "Get Data Table Freshness");
        assert_eq!(lineage.name, "get_data_table_lineage");
        assert_eq!(lineage.annotations.title, "Get Data Table Lineage");
        assert_eq!(
            lineage.input_schema["properties"]["depth"]["type"],
            json!("number")
        );
        for tool in [freshness, lineage] {
            assert!(tool.annotations.read_only_hint);
            assert!(!tool.annotations.destructive_hint);
            assert!(!tool.is_mutating());
            assert_eq!(tool.access, McpToolAccess::Read);
            assert_eq!(tool.input_schema["required"], json!(["table"]));
        }
        Ok(())
    }

    #[test]
    fn a_depth_is_held_to_one_to_five_steps_and_is_three_otherwise() {
        for (asked, depth) in [
            (json!(2), 2),
            (json!(4.9), 4),
            (json!(0), 1),
            (json!(-3), 1),
            (json!(9), 5),
            (json!(1e300), 5),
            (json!("2"), 2),
            (json!(" 5 "), 5),
            (json!(""), 3),
            (json!("deep"), 3),
            (json!(true), 3),
            (Value::Null, 3),
        ] {
            assert_eq!(lineage_depth(Some(&asked)), depth, "{asked}");
        }
        assert_eq!(lineage_depth(None), 3);
    }

    #[test]
    fn each_matchs_lineage_is_the_message_and_its_names_are_listed() {
        let one = lineage_answer(
            "orders",
            3,
            vec![json!({
                "dataAssetId": "a",
                "name": "public.orders",
                "database": "Orders DB",
                "upstream": [{ "name": "raw.orders" }],
                "answer": "public.orders on Orders DB is built from raw.orders.",
            })],
        );
        assert_eq!(
            one,
            json!({
                "success": true,
                "operation": "get_data_table_lineage",
                "table": "orders",
                "depth": 3,
                "matches": 1,
                "tables": [{ "dataAssetId": "a", "name": "public.orders", "database": "Orders DB" }],
                "message": "public.orders on Orders DB is built from raw.orders.",
            })
        );
        let two = lineage_answer(
            "orders",
            5,
            vec![
                json!({ "dataAssetId": "a", "answer": "First." }),
                json!({ "answer": "Second." }),
            ],
        );
        assert_eq!(
            two["message"],
            json!(
                "2 watched tables are called \"orders\". The lineage of each:\n\nFirst.\n\nSecond."
            )
        );
        assert_eq!(
            two["tables"][1],
            json!({ "dataAssetId": null, "name": null, "database": null })
        );
        assert_eq!(
            lineage_answer("orders", 3, Vec::new())["message"],
            json!("No table Data Observability watches is called \"orders\".")
        );
    }
}
