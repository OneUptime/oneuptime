//! What a model is told of OneUptime AI's tools: the 106 of the toolbox, and the 8 that only a
//! conversation or a run has.
//!
//! The words, the arguments and their values are those of Node's toolbox. An action, and the two
//! reads a workflow's draft is written with, are defined beside their code; the other reads are
//! defined in `data/tool_definitions.json`.

use std::sync::OnceLock;

use super::*;
use crate::auto_remediation::command_tools::roll_back_change_definition;
use crate::code_changes::actions::{CommitCodeToBranch, OpenCodePullRequest};
use crate::data_security_actions::DATA_SECURITY_ACTIONS;
use crate::external_mcp::toolkit::{
    call_tool_definition, change_tool_definition, list_tools_definition, CALL_MCP_TOOL,
};
use crate::governance::READ_TOOL_OUTPUT_TOOL_NAME;
use crate::llm::LLMToolDefinition;
use crate::record_actions::RECORD_ACTIONS;
use crate::setup_actions::workflow::read_definitions;
use ou_resource_policy::AiResourceType;
use serde_json::json;

/// The definitions of `data/tool_definitions.json`. The file is part of this crate: the tests
/// read it, and one that could not be read would leave its tools out.
fn definitions() -> &'static [LLMToolDefinition] {
    static DEFINITIONS: OnceLock<Vec<LLMToolDefinition>> = OnceLock::new();
    DEFINITIONS.get_or_init(|| {
        serde_json::from_str(include_str!("../../data/tool_definitions.json")).unwrap_or_default()
    })
}

/// What a model is told of a read that `data/tool_definitions.json` defines.
pub(crate) fn tool_definition(name: &str) -> Option<&'static LLMToolDefinition> {
    definitions().iter().find(|tool| tool.name == name)
}

/// A tool of the toolbox that only reads.
fn reading(definition: &LLMToolDefinition) -> AiToolMetadata {
    AiToolMetadata {
        name: definition.name.clone(),
        description: definition.description.clone(),
        is_mutation: false,
        setup_action: false,
        always_asks_approval: false,
        run_only: false,
        input_schema: definition.input_schema.clone(),
    }
}

fn read_tools() -> Vec<AiToolMetadata> {
    let drafting = read_definitions();
    ALL_AI_READ_TOOL_NAMES
        .iter()
        .filter_map(|name| {
            tool_definition(name).or_else(|| drafting.iter().find(|tool| tool.name == *name))
        })
        .map(reading)
        .collect()
}

fn write_and_setup_tools() -> Vec<AiToolMetadata> {
    let mut tools: Vec<AiToolMetadata> = RECORD_ACTIONS
        .iter()
        .map(|action| setup_tool(action))
        .collect();
    tools.extend(
        DATA_SECURITY_ACTIONS
            .iter()
            .map(|action| setup_tool(action)),
    );
    tools.extend([
        setup_tool(&OpenCodePullRequest),
        setup_tool(&CommitCodeToBranch),
        setup_tool(&crate::setup_actions::workflow::CreateWorkflow),
        setup_tool(&crate::setup_actions::workflow_change::UpdateWorkflow),
        setup_tool(&crate::setup_actions::invite::InvitePeople),
        setup_tool(&crate::setup_actions::paging::SetUpPaging),
        setup_tool(&crate::setup_actions::paging::AddToOnCallPolicy),
        setup_tool(&crate::setup_actions::health_fix::ApplySetupHealthFix),
        setup_tool(&crate::setup_actions::ladder::SetHowToReachMe),
        setup_tool(&crate::setup_actions::website::SetUpWebsiteMonitoring),
        setup_tool(&crate::setup_actions::monitor::SetUpMonitor),
        setup_tool(&crate::setup_actions::service_monitor::SetUpServiceMonitor),
        setup_tool(&crate::setup_actions::slo::SetUpSlo),
        setup_tool(&crate::setup_actions::status_page::PublishStatusPage),
        setup_tool(&crate::setup_actions::status_page::AddMonitorsToStatusPage),
    ]);
    tools
}

/// `run_kubectl` (`KubectlInvestigationToolkit`).
fn run_kubectl() -> LLMToolDefinition {
    LLMToolDefinition {
        name: "run_kubectl".to_string(),
        description: format!("Run ONE read-only kubectl command on a linked cluster and get its output. Allowed: get, describe, logs, events, top, rollout status/history, api-resources, explain, auth can-i, cluster-info. Anything that changes the cluster (delete, scale, patch, apply, exec, ...) is refused here \u{2014} this is an investigation. Reading Secrets is refused too, and credential-looking values (Secret data, passwords, tokens, keys) are redacted from every output before you see it, so do not spend commands on them. Always pass -n <namespace> for namespaced objects. Output is never cut off: a long output shows its first page and tells you how to read the rest with {READ_TOOL_OUTPUT_TOOL_NAME}. Run as many commands as the investigation needs."),
        input_schema: json!({
            "type": "object",
            "properties": {
                "clusterId": {"type": "string", "description": "The clusterId of the linked cluster to inspect (from the context or list_command_targets)."},
                "command": {"type": "string", "description": "The kubectl command, e.g. \"kubectl describe pod web-7d9f-abc -n web\" or \"kubectl get events -n web --sort-by=.lastTimestamp\". One line, no shell operators."},
                "rationale": rationale(),
                "timeoutInMs": timeout_in_ms(),
            },
            "required": ["clusterId", "command", "rationale"],
        }),
    }
}

/// `run_infrastructure_command` (`InfrastructureInvestigationToolkit`). A run that knows which
/// resources it may name says them, and what each accepts, in its own definition
/// (`CommandReach::definitions`).
fn run_infrastructure_command() -> LLMToolDefinition {
    let kinds: Vec<&str> = AiResourceType::ALL
        .iter()
        .map(|kind| kind.info().wire_name)
        .collect();
    LLMToolDefinition {
        name: "run_infrastructure_command".to_string(),
        description: format!("Run ONE read-only command on a linked infrastructure resource through its AI agent and get its output. list_command_targets names the resources and the programs each one runs.\n\nOne command per call, written as the program followed by its arguments \u{2014} never a shell line: pipes, redirects, ;, &&, $( ) and sudo are refused. Anything that changes a resource is refused here \u{2014} this is an investigation \u{2014} and so is anything that would read credentials; credential-looking values (passwords, tokens, keys, connection strings) are redacted from every output before you see it, so do not spend commands on them. Output is never cut off: a long output shows its first page and tells you how to read the rest with {READ_TOOL_OUTPUT_TOOL_NAME}. Run as many commands as the investigation needs."),
        input_schema: json!({
            "type": "object",
            "properties": {
                "resourceId": {"type": "string", "description": "The resourceId of the linked resource to inspect (from the context or list_command_targets)."},
                "resourceType": {"type": "string", "enum": kinds, "description": "Optional: the resource's resourceType, as list_command_targets gives it."},
                "command": {"type": "string", "description": "The command, starting with one of the resource's programs, e.g. \"docker ps -a\", \"docker logs --tail 100 web\", \"systemctl status nginx --no-pager\", \"pvesh get /cluster/resources\", \"ceph health detail\", \"openstack compute service list\", \"xo-cli rest get vms fields=name_label,power_state\" or \"db sessions --limit 20\". One line, no shell operators."},
                "rationale": rationale(),
                "timeoutInMs": timeout_in_ms(),
            },
            "required": ["resourceId", "command", "rationale"],
        }),
    }
}

fn rationale() -> Value {
    json!({"type": "string", "description": "One sentence on what you expect this command to tell you \u{2014} shown to humans on the timeline."})
}

fn timeout_in_ms() -> Value {
    json!({"type": "number", "description": format!("Timeout in milliseconds (default {DEFAULT_AI_COMMAND_TIMEOUT_MS}, max {MAX_AI_COMMAND_TIMEOUT_MS}). Shortened automatically when the investigation's time limit is close.")})
}

/// `list_command_targets`: what Node's `list_cluster_access` and `list_infrastructure_access` say,
/// in one tool.
fn list_command_targets() -> LLMToolDefinition {
    LLMToolDefinition {
        name: "list_command_targets".to_string(),
        description: "List the Kubernetes clusters (with their clusterId) and the infrastructure resources (Docker and Podman hosts, Docker Swarm, Proxmox, VMware and Ceph clusters, OpenStack clouds, XCP-ng pools, database servers, hosts, cloud accounts, with their resourceId and resourceType) that OneUptime AI may inspect with read-only commands, and the programs each resource runs. Call this once before run_kubectl or run_infrastructure_command if you are unsure which one to target.".to_string(),
        input_schema: json!({"type": "object", "properties": {}}),
    }
}

/// `read_tool_output` (`ToolOutputPager.buildReadTool`).
pub(crate) fn read_tool_output() -> LLMToolDefinition {
    LLMToolDefinition {
        name: READ_TOOL_OUTPUT_TOOL_NAME.to_string(),
        description: "Read more of a long command output. When a command's output is longer than one page, you are shown its first 40,000 characters and an outputId; call this with that outputId and an offset to read the rest. Nothing is ever cut off \u{2014} read further whenever the part you need was not in the first page (for example the Capacity, Allocatable and Conditions sections of kubectl describe node, or the end of a log). A negative offset reads from the end (e.g. -8000 for the last 8000 characters).".to_string(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "outputId": {"type": "string", "description": "The outputId named at the end of a long output, e.g. \"out-2\"."},
                "offset": {"type": "integer", "description": "Character offset to start reading from. Use the offset the output's note gives to continue; negative counts back from the end."},
                "length": {"type": "integer", "description": "How many characters to read (default 40000, max 60000)."},
            },
            "required": ["outputId"],
        }),
    }
}

/// The tools of a conversation or a run, in the order of `RUN_ONLY_AI_TOOL_NAMES`. The servers
/// of the project are named in the definitions of its own toolkit (`McpRunToolkit::tools`), and
/// what becomes of a rollback in those of a fix.
fn run_only_tools() -> Vec<AiToolMetadata> {
    let run_only = |definition: LLMToolDefinition, is_mutation: bool| AiToolMetadata {
        is_mutation,
        run_only: true,
        ..reading(&definition)
    };
    vec![
        run_only(run_kubectl(), false),
        run_only(run_infrastructure_command(), false),
        run_only(read_tool_output(), false),
        run_only(roll_back_change_definition(""), true),
        run_only(list_command_targets(), false),
        run_only(list_tools_definition(&[]), false),
        run_only(
            call_tool_definition(CALL_MCP_TOOL, "Call one tool", "", &[]),
            false,
        ),
        AiToolMetadata {
            always_asks_approval: true,
            ..run_only(change_tool_definition(&[]), true)
        },
    ]
}

/// Builds the complete metadata catalog of all 106 toolbox tools + 8 run-only tools (114 total).
pub fn build_all_tool_metadata() -> Vec<AiToolMetadata> {
    let mut tools = read_tools();
    tools.extend(write_and_setup_tools());
    tools.extend(run_only_tools());
    tools
}

/// Returns `LLMToolDefinition`s for the requested slices of the unified registry.
pub fn build_full_toolbox_definitions(
    include_mutations: bool,
    include_run_only: bool,
) -> Vec<LLMToolDefinition> {
    build_all_tool_metadata()
        .into_iter()
        .filter(|m| (include_mutations || !m.is_mutation) && (include_run_only || !m.run_only))
        .map(|m| m.to_llm_definition())
        .collect()
}
