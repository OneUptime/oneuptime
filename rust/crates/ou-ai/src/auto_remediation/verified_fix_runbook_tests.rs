use serde_json::{json, Map};

use super::super::command_plan::{CommandStepType, PlanCommand, PolicyVerdict};
use super::super::mcp_plan::{McpCall, McpCallStatus};
use super::{agent_target, to_runbook_steps};

fn sample_command(
    step_type: CommandStepType,
    cluster: Option<&str>,
    resource: Option<&str>,
    agent: &str,
) -> PlanCommand {
    PlanCommand {
        sequence: 1,
        step_type,
        runner_id: "runner-1".to_string(),
        runner_name_snapshot: agent.to_string(),
        kubernetes_cluster_id: None,
        kubernetes_cluster_name_snapshot: cluster.map(str::to_string),
        kubectl_tier: None,
        resource_type: None,
        resource_id: None,
        resource_name_snapshot: resource.map(str::to_string),
        resource_command_tier: None,
        managed_as_code: None,
        command: "restart service api".to_string(),
        timeout_in_ms: 30_000,
        rationale: "Restore service".to_string(),
        expected_effect: "Healthy pods".to_string(),
        rollback_command: None,
        policy_verdict: PolicyVerdict::RequiresApproval,
        rolled_back_change_id: None,
        was_auto_executed: false,
        git_ops: None,
        revert_watch: None,
        git_ops_lasting_fix: None,
        dry_run: None,
        reach: None,
        track_record: None,
        execution: None,
        rollback_execution: None,
    }
}

#[test]
fn agent_target_and_to_runbook_steps_cover_resource_kubectl_and_mcp_calls() {
    let k8s_named = sample_command(CommandStepType::Kubectl, Some("prod-eks"), None, "agent");
    assert_eq!(agent_target(&k8s_named), "the prod-eks cluster");

    let k8s_blank = sample_command(CommandStepType::Kubectl, Some("   "), None, "agent");
    assert_eq!(agent_target(&k8s_blank), "the cluster");

    let res_both = sample_command(
        CommandStepType::ResourceCommand,
        None,
        Some("web-db"),
        "aws-agent",
    );
    assert_eq!(agent_target(&res_both), "web-db (aws-agent)");

    let res_only = sample_command(CommandStepType::ResourceCommand, None, Some("web-db"), "  ");
    assert_eq!(agent_target(&res_only), "web-db");

    let agent_only = sample_command(CommandStepType::ResourceCommand, None, None, "gcp-agent");
    assert_eq!(agent_target(&agent_only), "gcp-agent");

    let neither = sample_command(CommandStepType::ResourceCommand, None, Some(""), "");
    assert_eq!(agent_target(&neither), "the resource");

    let mut args = Map::new();
    args.insert("service".to_string(), json!("checkout"));
    let named_call = McpCall {
        sequence: 1,
        server_id: "srv-1".to_string(),
        server_name_snapshot: "PagerDuty MCP".to_string(),
        tool_name: "ack_incident".to_string(),
        arguments: args.clone(),
        status: McpCallStatus::Succeeded,
        started_at: None,
        completed_at: None,
    };
    let unnamed_call = McpCall {
        sequence: 2,
        server_id: "srv-2".to_string(),
        server_name_snapshot: "   ".to_string(),
        tool_name: "flush_cache".to_string(),
        arguments: args,
        status: McpCallStatus::Succeeded,
        started_at: None,
        completed_at: None,
    };

    let steps = to_runbook_steps(&[&res_both], &[&named_call, &unnamed_call]);
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[0]["type"], "Manual");
    assert_eq!(steps[1]["title"], "ack_incident on PagerDuty MCP");
    assert!(steps[1]["description"]
        .as_str()
        .is_some_and(|s| s.contains("PagerDuty MCP") && s.contains("checkout")));
    assert_eq!(steps[2]["title"], "flush_cache on the MCP server");
}
