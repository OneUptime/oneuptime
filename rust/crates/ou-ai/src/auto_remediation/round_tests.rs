use chrono::Utc;
use serde_json::{json, Value};

use super::{
    get_round_applied_steps, get_round_checks, RoundCheckStatus, CALL_MCP_TOOL_TOOL_NAME,
    INFRASTRUCTURE_RESULT_UNKNOWN_EVENT_PREFIX, KUBECTL_RESULT_UNKNOWN_EVENT_PREFIX,
    RUN_INFRASTRUCTURE_COMMAND_TOOL_NAME, RUN_KUBECTL_TOOL_NAME,
};
use crate::store::AiRunEventRecord;

fn event(
    seq: i32,
    event_type: &str,
    tool_name: Option<&str>,
    tool_arguments: Option<Value>,
    result_summary: Option<Value>,
) -> AiRunEventRecord {
    AiRunEventRecord {
        id: format!("ev-{seq}"),
        project_id: "proj-1".to_string(),
        ai_run_id: "run-1".to_string(),
        user_id: None,
        sequence: seq,
        event_type: event_type.to_string(),
        tool_name: tool_name.map(str::to_string),
        tool_arguments,
        result_summary,
        citation_id: None,
        content_payload: None,
        created_at: Utc::now(),
    }
}

#[test]
fn get_round_applied_steps_handles_unparseable_command_plan_fallback() {
    // Missing required fields so CommandPlan::parse returns None, triggering raw fallback count.
    let raw_plan = json!({
        "commands": [
            { "execution": { "status": "Succeeded" } },
            { "runnerJobId": "job-123" },
            { "runnerJobId": "   " },
            { "command": "noop" }
        ]
    });
    let steps = get_round_applied_steps(Some(&raw_plan), None, Some("exec-1"));
    assert_eq!(steps.command_count, 2);
    assert_eq!(steps.change_count, 0);
    assert!(steps.is_runbook_started);
    assert!(steps.has_applied_steps());
}

#[test]
fn get_round_checks_covers_overlapping_starts_mcp_failures_unknowns_and_run_over() {
    let evs = vec![
        // 1. Start kubectl check, then interrupt with another start (marks first Stopped)
        event(
            1,
            "ToolCallStarted",
            Some(RUN_KUBECTL_TOOL_NAME),
            Some(json!({"command": "kubectl get pods", "rationale": "inspect"})),
            None,
        ),
        event(
            2,
            "ToolCallStarted",
            Some(RUN_KUBECTL_TOOL_NAME),
            Some(json!({"command": "kubectl describe pod web"})),
            None,
        ),
        event(
            3,
            "ToolCallCompleted",
            Some(RUN_KUBECTL_TOOL_NAME),
            None,
            Some(json!({"rowCount": 0})),
        ),
        // 2. Infrastructure check with unknown result prefix
        event(
            4,
            "ToolCallStarted",
            Some(RUN_INFRASTRUCTURE_COMMAND_TOOL_NAME),
            Some(json!({"command": "aws ecs describe-services"})),
            None,
        ),
        event(
            5,
            "ToolCallFailed",
            Some(RUN_INFRASTRUCTURE_COMMAND_TOOL_NAME),
            None,
            Some(
                json!({"errorMessage": format!("{INFRASTRUCTURE_RESULT_UNKNOWN_EVENT_PREFIX} timed out")}),
            ),
        ),
        // 3. Kubectl check with unknown prefix
        event(
            6,
            "ToolCallStarted",
            Some(RUN_KUBECTL_TOOL_NAME),
            Some(json!({"command": "kubectl get nodes"})),
            None,
        ),
        event(
            7,
            "ToolCallFailed",
            Some(RUN_KUBECTL_TOOL_NAME),
            None,
            Some(
                json!({"errorMessage": format!("{KUBECTL_RESULT_UNKNOWN_EVENT_PREFIX} connection dropped")}),
            ),
        ),
        // 4. MCP check completed with " (not run)" -> dropped
        event(
            8,
            "ToolCallStarted",
            Some(CALL_MCP_TOOL_TOOL_NAME),
            Some(json!({"server": "PagerDuty", "tool": "list_incidents"})),
            None,
        ),
        event(
            9,
            "ToolCallCompleted",
            Some(CALL_MCP_TOOL_TOOL_NAME),
            None,
            Some(json!({"citationLabel": "list_incidents (not run)"})),
        ),
        // 5. MCP check failed with server error
        event(
            10,
            "ToolCallStarted",
            Some(CALL_MCP_TOOL_TOOL_NAME),
            Some(json!({"server": "PagerDuty", "tool": "get_service"})),
            None,
        ),
        event(
            11,
            "ToolCallFailed",
            Some(CALL_MCP_TOOL_TOOL_NAME),
            None,
            Some(json!({"errorMessage": "Error calling get_service on PagerDuty: HTTP 500"})),
        ),
        // 6. MCP check failed with non-server refusal -> dropped
        event(
            12,
            "ToolCallStarted",
            Some(CALL_MCP_TOOL_TOOL_NAME),
            Some(json!({"server": "PagerDuty", "tool": "bad_tool"})),
            None,
        ),
        event(
            13,
            "ToolCallFailed",
            Some(CALL_MCP_TOOL_TOOL_NAME),
            None,
            Some(json!({"errorMessage": "Tool is not allowed"})),
        ),
        // 7. Open check still running when is_run_over == true -> closed as Stopped
        event(
            14,
            "ToolCallStarted",
            Some(RUN_KUBECTL_TOOL_NAME),
            Some(json!({"command": "kubectl logs deploy/web"})),
            None,
        ),
    ];
    let refs: Vec<&AiRunEventRecord> = evs.iter().collect();
    let checks = get_round_checks(&refs, true, &[]);
    assert_eq!(checks.len(), 6);
    assert_eq!(checks[0].status, RoundCheckStatus::Stopped);
    assert_eq!(checks[1].status, RoundCheckStatus::Failed);
    assert_eq!(checks[2].status, RoundCheckStatus::Unknown);
    assert_eq!(checks[3].status, RoundCheckStatus::Unknown);
    assert_eq!(checks[4].status, RoundCheckStatus::Failed);
    assert_eq!(checks[5].status, RoundCheckStatus::Stopped);
}

/// What came of a command reads the same for a cluster and for anything else (#18148): it
/// succeeded, it ended with an error, it may have run, or it did not run.
#[test]
fn what_came_of_a_command_reads_the_same_on_a_cluster_and_elsewhere() {
    for (tool, unknown) in [
        (RUN_KUBECTL_TOOL_NAME, KUBECTL_RESULT_UNKNOWN_EVENT_PREFIX),
        (
            RUN_INFRASTRUCTURE_COMMAND_TOOL_NAME,
            INFRASTRUCTURE_RESULT_UNKNOWN_EVENT_PREFIX,
        ),
    ] {
        let not_picked_up = "No command was run there: its agent did not pick it up in time.";
        for (ended, summary, status) in [
            (
                "ToolCallCompleted",
                json!({"rowCount": 1}),
                RoundCheckStatus::Ran,
            ),
            (
                "ToolCallCompleted",
                json!({"rowCount": 0}),
                RoundCheckStatus::Failed,
            ),
            (
                "ToolCallFailed",
                json!({"errorMessage": format!("{unknown} no result came back.")}),
                RoundCheckStatus::Unknown,
            ),
            (
                "ToolCallFailed",
                json!({ "errorMessage": not_picked_up }),
                RoundCheckStatus::Failed,
            ),
        ] {
            let asked = Some(json!({"command": "uptime"}));
            let events = [
                event(1, "ToolCallStarted", Some(tool), asked, None),
                event(2, ended, Some(tool), None, Some(summary)),
            ];
            let events: Vec<&AiRunEventRecord> = events.iter().collect();
            let checks = get_round_checks(&events, true, &[]);
            assert_eq!(checks.len(), 1, "{tool}: {ended}");
            assert_eq!(checks[0].status, status, "{tool}: {ended}");
        }
    }
}
