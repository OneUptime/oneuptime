//! Setup Health over MCP (Node's `get_setup_health`, `WorkflowTools.ts`): what is misconfigured
//! or missing in the caller's project, and the fix for each finding, read from
//! `GET /api/setup-health` as the caller - the same answer the Setup health page reads (#14465).
//!
//! The route answers a signed-in member of the project (`assertAuthenticatedProjectMember`), as
//! Node's did. So a client that signed in reads its person's findings, and an API key is
//! refused by the route. A refusal fails the call with the route's status code and answer, as
//! Node's `OneUptimeApiError` did. The route also refuses an answer that a check it does not
//! work out yet would change (#14672); the tool passes that refusal on, and never answers
//! without those checks.

use serde_json::{json, Map, Value};

use crate::api_client::McpApiClient;
use crate::catalog::{
    McpOperation, McpToolAccess, McpToolDescriptor, McpToolFailure, ToolAnnotations,
    ToolExecutionContext,
};
use crate::telemetry_tools::credential_headers;

/// `get_setup_health`.
pub const GET_SETUP_HEALTH_TOOL_NAME: &str = "get_setup_health";

/// The route the tool reads.
pub const SETUP_HEALTH_PATH: &str = "/api/setup-health";

/// Whether this module runs the tool `name`.
pub fn is_setup_health_tool(name: &str) -> bool {
    name == GET_SETUP_HEALTH_TOOL_NAME
}

/// The tool, as Node's `WORKFLOW_TOOL_DEFINITIONS` describes it. It is read-only, so it has
/// `readOnlyToolAnnotations()`.
pub fn setup_health_tool_descriptors() -> Vec<McpToolDescriptor> {
    vec![McpToolDescriptor {
        name: GET_SETUP_HEALTH_TOOL_NAME.to_owned(),
        description: "Check what is misconfigured or missing in this project (monitors with no on-call policy, unverified notification methods, disconnected probes, status pages without monitors) and the recommended fix for each finding. Read-only.".to_owned(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "refresh": {
                    "type": "boolean",
                    "description": "Recompute findings instead of returning cached results.",
                },
            },
            "additionalProperties": false,
        }),
        annotations: ToolAnnotations {
            title: "Get Setup Health".to_owned(),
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

/// The path the tool reads: with `?refresh=true` only when `refresh` is the boolean `true`
/// (Node's `args["refresh"] === true`).
pub fn setup_health_path(arguments: &Map<String, Value>) -> String {
    match arguments.get("refresh") {
        Some(Value::Bool(true)) => format!("{SETUP_HEALTH_PATH}?refresh=true"),
        _ => SETUP_HEALTH_PATH.to_owned(),
    }
}

/// Runs the tool `name`, or answers `None` when it is not this module's (`getSetupHealth`).
pub async fn run_setup_health_tool(
    api: Option<&dyn McpApiClient>,
    ctx: &ToolExecutionContext,
    name: &str,
    arguments: &Map<String, Value>,
) -> Option<Result<Value, McpToolFailure>> {
    if !is_setup_health_tool(name) {
        return None;
    }
    Some(get_setup_health(api, ctx, arguments).await)
}

async fn get_setup_health(
    api: Option<&dyn McpApiClient>,
    ctx: &ToolExecutionContext,
    arguments: &Map<String, Value>,
) -> Result<Value, McpToolFailure> {
    // `validateCredential`, before anything is sent.
    let headers = credential_headers(ctx)?;
    let api = api.ok_or_else(|| {
        format!(
            "The '{GET_SETUP_HEALTH_TOOL_NAME}' tool cannot run on this server: it has no API to read Setup Health through. Nothing was read."
        )
    })?;
    let response = api
        .get_json(&setup_health_path(arguments), &headers)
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
    Ok(json!({
        "success": true,
        "operation": GET_SETUP_HEALTH_TOOL_NAME,
        "data": response.body,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn only_a_boolean_true_asks_for_the_findings_to_be_worked_out_again() {
        assert_eq!(
            setup_health_path(&arguments(json!({"refresh": true}))),
            "/api/setup-health?refresh=true"
        );
        for refresh in [
            json!({}),
            json!({"refresh": false}),
            json!({"refresh": "true"}),
            json!({"refresh": 1}),
            json!({"refresh": null}),
        ] {
            assert_eq!(
                setup_health_path(&arguments(refresh.clone())),
                "/api/setup-health",
                "{refresh}"
            );
        }
    }

    #[test]
    fn the_tool_is_described_as_node_described_it() -> Result<(), String> {
        let tools = setup_health_tool_descriptors();
        let [tool] = tools.as_slice() else {
            return Err(format!("expected one tool, found {}", tools.len()));
        };
        assert_eq!(tool.name, "get_setup_health");
        assert_eq!(tool.annotations.title, "Get Setup Health");
        assert!(tool.annotations.read_only_hint);
        assert!(!tool.annotations.destructive_hint);
        assert!(!tool.annotations.open_world_hint);
        assert!(!tool.is_mutating());
        assert_eq!(tool.access, McpToolAccess::Read);
        assert_eq!(
            tool.input_schema,
            json!({
                "type": "object",
                "properties": {
                    "refresh": {
                        "type": "boolean",
                        "description": "Recompute findings instead of returning cached results.",
                    },
                },
                "additionalProperties": false,
            })
        );
        Ok(())
    }
}
