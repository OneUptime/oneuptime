//! What an approval says of the fix it is for: the fingerprint of a fix.
//!
//! The Dashboard makes its own of the fix it shows, so what is hashed is the text JavaScript
//! writes: these parts in this order, and of a fix through MCP servers only the calls that wait
//! for an approval.

use crate::auto_remediation::command_plan::{CommandPlan, PlanCommand};
use crate::auto_remediation::mcp_plan::{McpCall, McpCallPlan, McpCallStatus};
use crate::auto_remediation::resource_type::AiResourceType;
use ou_config::js_json::{self, JsObject, JsValue};
use ou_telemetry::exception::sha256_hex;
use serde_json::Value;

/// What a person approves a fix by, in 16 hex digits (`getRemediationPlanFingerprint`).
pub fn compute_remediation_plan_fingerprint(
    suggestion_type: &str,
    runbook_id: Option<&str>,
    command_plan: Option<&Value>,
    mcp_tool_call_plan: Option<&Value>,
) -> String {
    let (kind, name, change) = match suggestion_type {
        "CommandPlan" => {
            let plan = CommandPlan::parse(command_plan);
            let commands = plan.iter().flat_map(|plan| &plan.commands);
            let commands = commands.map(command_parts).collect();
            (suggestion_type, "commands", JsValue::Array(commands))
        }
        "McpToolCalls" => {
            let plan = McpCallPlan::parse(mcp_tool_call_plan);
            let calls = plan
                .iter()
                .flat_map(|plan| &plan.calls)
                .filter(|call| call.status == McpCallStatus::Proposed)
                .map(mcp_call_parts)
                .collect();
            (suggestion_type, "calls", JsValue::Array(calls))
        }
        "" => ("Runbook", "runbookId", id(runbook_id)),
        other => (other, "runbookId", id(runbook_id)),
    };
    let parts = object([("type", text(kind)), (name, change)]);
    let mut fingerprint = sha256_hex(&js_json::stringify(&parts));
    fingerprint.truncate(super::REMEDIATION_PLAN_FINGERPRINT_LENGTH);
    fingerprint
}

/// What a command does (`describeCommand`).
fn command_parts(command: &PlanCommand) -> JsValue {
    let resource_type = command.resource_type.map_or("", AiResourceType::as_str);
    let rollback = command.rollback_command.as_deref().unwrap_or_default();
    object([
        ("sequence", JsValue::from(&Value::from(command.sequence))),
        ("stepType", text(command.step_type.as_str())),
        ("runnerId", id(Some(&command.runner_id))),
        (
            "kubernetesClusterId",
            id(command.kubernetes_cluster_id.as_deref()),
        ),
        ("resourceType", text(resource_type)),
        ("resourceId", id(command.resource_id.as_deref())),
        ("command", text(&command.command)),
        ("rollbackCommand", text(rollback)),
    ])
}

/// What a call to an MCP server does (`describeMcpCall`).
fn mcp_call_parts(call: &McpCall) -> JsValue {
    let mut arguments = JsObject::new();
    for (name, value) in &call.arguments {
        arguments.insert(name.clone(), value.into());
    }
    object([
        ("sequence", JsValue::from(&Value::from(call.sequence))),
        ("serverId", id(Some(&call.server_id))),
        ("toolName", text(&call.tool_name)),
        ("arguments", JsValue::Object(arguments)),
    ])
}

/// An object with these fields, in this order.
fn object<const N: usize>(fields: [(&str, JsValue); N]) -> JsValue {
    let mut object = JsObject::new();
    for (name, value) in fields {
        object.insert(name.to_string(), value);
    }
    JsValue::Object(object)
}

fn text(text: &str) -> JsValue {
    JsValue::String(text.to_string())
}

/// An id in small letters, `""` for none.
fn id(id: Option<&str>) -> JsValue {
    JsValue::String(id.unwrap_or_default().to_lowercase())
}
