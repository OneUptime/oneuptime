//! The changes a fix makes, or proposes, through the project's external MCP servers, as it keeps
//! them (`AutoRemediationSuggestion.mcpToolCallPlan`, Node's
//! `Types/AutoRemediation/ExternalMcpToolCallPlan.ts`).
//!
//! Each entry is one call of one tool that may change something. It is recorded before it is
//! sent, so a run that dies leaves a true record of what may have changed. Tools that only read
//! are never in it.

use ou_model_hooks::js;
use serde_json::{Map, Value};

/// The most of a server's answer a call keeps.
pub const MAX_STORED_MCP_RESULT_CHARS: usize = 6000;
/// The most of a server's name.
const MAX_SERVER_NAME_CHARS: usize = 200;
/// The most of a tool's.
const MAX_TOOL_NAME_CHARS: usize = 128;
/// The most of an id.
const MAX_ID_CHARS: usize = 64;
/// The most of a time, as text.
const MAX_TIME_CHARS: usize = 40;

stored_names! {
    /// How a call stands.
    pub enum McpCallStatus {
        /// Recorded for approval: nothing was sent.
        Proposed = "Proposed",
        /// Sent, and not answered yet - or the run died waiting.
        Running = "Running",
        /// Answered, and done.
        Succeeded = "Succeeded",
        /// Sent, and the server said it failed, or no answer came.
        Failed = "Failed",
        /// Never sent: an earlier call failed, or the fix was settled first.
        Skipped = "Skipped",
    }
}

/// One call of a plan (`ExternalMcpToolCall`).
#[derive(Debug, Clone, PartialEq)]
pub struct McpCall {
    /// Its place: calls are made in this order, from 1.
    pub sequence: i64,
    /// The server it goes to.
    pub server_id: String,
    /// What that was called then.
    pub server_name_snapshot: String,
    /// The tool.
    pub tool_name: String,
    /// What the tool was given; none when the plan holds no object.
    pub arguments: Map<String, Value>,
    /// How it stands.
    pub status: McpCallStatus,
    /// When it was sent.
    pub started_at: Option<String>,
    /// When it was answered.
    pub completed_at: Option<String>,
}

impl McpCall {
    fn parse(value: &Value, place: i64) -> Option<Self> {
        let call = value.as_object()?;
        Some(Self {
            sequence: call
                .get("sequence")
                .and_then(Value::as_i64)
                .unwrap_or(place),
            server_id: text(call, "serverId", MAX_ID_CHARS)?,
            server_name_snapshot: text(call, "serverNameSnapshot", MAX_SERVER_NAME_CHARS)
                .unwrap_or_else(|| "MCP server".to_string()),
            tool_name: text(call, "toolName", MAX_TOOL_NAME_CHARS)?,
            arguments: call
                .get("arguments")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
            status: call
                .get("status")
                .and_then(Value::as_str)
                .and_then(McpCallStatus::from_value)?,
            started_at: text(call, "startedAt", MAX_TIME_CHARS),
            completed_at: text(call, "completedAt", MAX_TIME_CHARS),
        })
    }

    /// Whether it was sent: it may have changed something.
    pub fn was_sent(&self) -> bool {
        matches!(
            self.status,
            McpCallStatus::Running | McpCallStatus::Succeeded | McpCallStatus::Failed
        )
    }
}

/// A fix's changes through MCP servers (`ExternalMcpToolCallPlan`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct McpCallPlan {
    /// The calls, in the order they are made.
    pub calls: Vec<McpCall>,
    /// How the services and SLOs of an incident with no monitor were before the fix, as stored.
    pub telemetry_verification_baseline: Option<Value>,
}

impl McpCallPlan {
    /// The plan `value` holds, or none when it is not one; an entry that is not a call is left
    /// out (`ExternalMcpToolCallPlanUtil.parse`).
    pub fn parse(value: Option<&Value>) -> Option<Self> {
        let plan = value?.as_object()?;
        let stored = plan.get("calls")?.as_array()?;
        let mut calls: Vec<McpCall> = Vec::with_capacity(stored.len());
        for call in stored {
            let place = i64::try_from(calls.len())
                .unwrap_or(i64::MAX)
                .saturating_add(1);
            calls.extend(McpCall::parse(call, place));
        }
        Some(Self {
            calls,
            telemetry_verification_baseline: plan.get("telemetryVerificationBaseline").cloned(),
        })
    }

    /// Serializes the plan to the JSON shape stored in `AutoRemediationSuggestion.mcpToolCallPlan`.
    pub fn to_json(&self) -> Value {
        let calls: Vec<Value> = self
            .calls
            .iter()
            .map(|call| {
                let mut obj = Map::new();
                obj.insert("sequence".to_owned(), Value::from(call.sequence));
                obj.insert("serverId".to_owned(), Value::String(call.server_id.clone()));
                obj.insert(
                    "serverNameSnapshot".to_owned(),
                    Value::String(call.server_name_snapshot.clone()),
                );
                obj.insert("toolName".to_owned(), Value::String(call.tool_name.clone()));
                obj.insert(
                    "arguments".to_owned(),
                    Value::Object(call.arguments.clone()),
                );
                obj.insert(
                    "status".to_owned(),
                    Value::String(call.status.as_str().to_owned()),
                );
                if let Some(started_at) = &call.started_at {
                    obj.insert("startedAt".to_owned(), Value::String(started_at.clone()));
                }
                if let Some(completed_at) = &call.completed_at {
                    obj.insert(
                        "completedAt".to_owned(),
                        Value::String(completed_at.clone()),
                    );
                }
                Value::Object(obj)
            })
            .collect();
        let mut out = Map::new();
        out.insert("calls".to_owned(), Value::Array(calls));
        if let Some(baseline) = &self.telemetry_verification_baseline {
            out.insert("telemetryVerificationBaseline".to_owned(), baseline.clone());
        }
        Value::Object(out)
    }

    /// How many of its calls were sent (`getSentCalls`).
    pub fn sent_calls(&self) -> usize {
        self.calls.iter().filter(|call| call.was_sent()).count()
    }

    /// How many of its calls wait for a person's approval (`getProposedCalls`).
    pub fn proposed_calls(&self) -> usize {
        self.calls
            .iter()
            .filter(|call| call.status == McpCallStatus::Proposed)
            .count()
    }

    /// Whether a call failed (`hasFailed`).
    pub fn has_failed(&self) -> bool {
        self.calls
            .iter()
            .any(|call| call.status == McpCallStatus::Failed)
    }

    /// The servers it reaches, as the feed names them (`describeServers`): MCP server "AWS",
    /// MCP servers "AWS" and "GitHub", MCP servers "AWS", "GitHub" and "Azure".
    pub fn describe_servers(&self) -> String {
        let mut names: Vec<String> = Vec::new();
        for call in &self.calls {
            let name = format!("\"{}\"", call.server_name_snapshot);
            if !names.contains(&name) {
                names.push(name);
            }
        }
        match names.as_slice() {
            [] => "MCP servers".to_string(),
            [only] => format!("MCP server {only}"),
            [first @ .., last] => format!("MCP servers {} and {last}", first.join(", ")),
        }
    }
}

/// How a fix's changes are counted: "1 change", "3 changes" (`describeChangeCount`).
pub fn change_count(count: usize) -> String {
    if count == 1 {
        "1 change".to_string()
    } else {
        format!("{count} changes")
    }
}

/// The text at `key` when it says something, held to `max` characters with an ellipsis
/// (`readString`).
fn text(object: &Map<String, Value>, key: &str, max: usize) -> Option<String> {
    let value = object
        .get(key)?
        .as_str()
        .filter(|value| !value.is_empty())?;
    Some(if js::length(value) > max {
        format!("{}…", js::slice(value, max - 1))
    } else {
        value.to_string()
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_calls_that_were_sent_may_have_changed_something() {
        let call = |status: &str| {
            json!({
                "serverId": "c8b1c0de-0000-4000-8000-000000000001",
                "serverNameSnapshot": "AWS",
                "toolName": "reboot_instance",
                "arguments": { "id": "i-1" },
                "status": status
            })
        };
        let plan = McpCallPlan::parse(Some(&json!({
            "calls": [
                call("Proposed"),
                call("Running"),
                call("Succeeded"),
                call("Failed"),
                call("Skipped"),
                // Not calls: no such status, no tool, not an object.
                call("Sent"),
                { "serverId": "1", "status": "Running" },
                "Running"
            ]
        })));
        assert_eq!(
            plan.as_ref()
                .map(|plan| (plan.calls.len(), plan.sent_calls())),
            Some((5, 3))
        );
        for not_a_plan in [json!(null), json!([]), json!({}), json!({ "calls": {} })] {
            assert!(
                McpCallPlan::parse(Some(&not_a_plan)).is_none(),
                "{not_a_plan}"
            );
        }
    }

    #[test]
    fn the_servers_a_plan_reaches_are_named_once_each() {
        let plan = |servers: &[&str]| {
            let calls: Vec<Value> = servers
                .iter()
                .map(|server| {
                    json!({
                        "serverId": "1", "serverNameSnapshot": server,
                        "toolName": "t", "status": "Proposed"
                    })
                })
                .collect();
            McpCallPlan::parse(Some(&json!({ "calls": calls }))).unwrap_or_default()
        };
        assert_eq!(plan(&[]).describe_servers(), "MCP servers");
        assert_eq!(
            plan(&["AWS", "AWS"]).describe_servers(),
            "MCP server \"AWS\""
        );
        assert_eq!(
            plan(&["AWS", "GitHub"]).describe_servers(),
            "MCP servers \"AWS\" and \"GitHub\""
        );
        assert_eq!(
            plan(&["AWS", "GitHub", "AWS", "Azure"]).describe_servers(),
            "MCP servers \"AWS\", \"GitHub\" and \"Azure\""
        );
        let two = plan(&["AWS", "GitHub"]);
        assert_eq!((two.proposed_calls(), two.has_failed()), (2, false));
    }

    #[test]
    fn changes_are_counted_in_words() {
        assert_eq!(change_count(1), "1 change");
        assert_eq!(change_count(3), "3 changes");
    }

    #[test]
    fn a_name_is_held_to_its_length() {
        let plan = McpCallPlan::parse(Some(&json!({
            "calls": [{
                "serverId": "1",
                "serverNameSnapshot": "s".repeat(300),
                "toolName": "t",
                "status": "Running"
            }]
        })));
        let name = plan.and_then(|plan| {
            plan.calls
                .first()
                .map(|call| call.server_name_snapshot.clone())
        });
        assert_eq!(name, Some(format!("{}…", "s".repeat(199))));
    }
}
