//! Complete OneUptime AI Toolbox (106 catalog tools + 7 run-only tools = 113 tools)
//! backed by live PostgreSQL queries/mutations, ClickHouse readonly HTTP queries, and
//! PostgreSQL `RunnerJob` dispatch for Kubernetes (`run_kubectl`) and Infrastructure
//! (`run_infrastructure_command`) AI agents (`#14463` Findings 3 & 4).

mod action_tools;
mod backends;
mod ch_changes;
mod ch_metrics_and_telemetry;
mod clickhouse_analytics;
mod clickhouse_tools;
mod data_obs_and_rules;
mod data_security_ai_fix;
mod data_security_writes;
mod executor;
mod metadata;
mod pg_ops_reads;
mod pg_security_and_data_reads;
mod pg_tools;
mod pg_viewer_reads;
mod rollback_and_code_writes;
mod transceivers;

pub(crate) use action_tools::ai_resource_type_table;
pub use backends::*;
pub use data_security_writes::{
    install_data_security_proposal_backend, install_data_store_response_backend,
    installed_data_security_proposal_backend, installed_data_store_response_backend,
    ApproveDataSecurityProposalRequest, DataSecurityProposalBackend,
    DataSecurityProposalDecisionResult, DataStoreResponseBackend, DataStoreResponseRequest,
    DataStoreResponseResult, DismissDataSecurityProposalRequest, VALID_RESPONSE_ACTIONS,
};
pub use executor::*;
pub use metadata::*;
pub use rollback_and_code_writes::{
    install_code_write_backend, installed_code_write_backend, BranchCommitResult, CodeFileWrite,
    CodeWriteBackend, CommitToBranchRequest, OpenPullRequestRequest, OpenedPullRequestResult,
};
pub(crate) use transceivers::format_transceiver_rows;

use crate::llm::LLMToolDefinition;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::time::Duration;

/// Per-tool execution timeout matching Node `Toolbox/Index.ts` (45 seconds).
pub const TOOL_EXECUTION_TIMEOUT: Duration = Duration::from_secs(45);

/// Default claim deadline window for enqueued AI `RunnerJob` rows (2 minutes, matching Node).
pub const AI_RUNNER_JOB_CLAIM_DEADLINE_SECS: i64 = 120;

/// Default command timeout in milliseconds for AI agent commands (60 seconds).
pub const DEFAULT_AI_COMMAND_TIMEOUT_MS: i64 = 60_000;

/// Maximum command timeout in milliseconds for AI agent commands (120 seconds).
pub const MAX_AI_COMMAND_TIMEOUT_MS: i64 = 120_000;

/// All 66 read-only tools from Node `packages/Common/Server/Utils/AI/Toolbox/Index.ts`.
pub const ALL_AI_READ_TOOL_NAMES: &[&str] = &[
    "lookup_context",
    "query_incidents",
    "search_incidents",
    "get_incident_timeline",
    "get_alert_timeline",
    "query_alerts",
    "search_alerts",
    "query_monitors",
    "query_rum_applications",
    "query_rum_web_vitals",
    "query_telemetry_resources",
    "query_resource_telemetry",
    "query_containers",
    "query_network_transceivers",
    "query_cloud_resource",
    "query_cloud_accounts",
    "query_scheduled_maintenance",
    "query_on_call_policies",
    "get_on_call_status",
    "query_on_call_pages",
    "query_status_pages",
    "query_status_page_announcements",
    "query_slos",
    "query_runbooks",
    "query_workflows",
    "find_workflow_components",
    "check_workflow_draft",
    "query_probes",
    "query_teams",
    "who_is_told",
    "get_setup_health",
    "search_docs",
    "read_docs",
    "find_dashboard_page",
    "get_ai_investigation",
    "query_ai_insights",
    "query_data_stores",
    "query_data_security_issues",
    "query_data_store_access",
    "query_data_security_proposals",
    "draft_data_security_rule",
    "get_data_table_freshness",
    "get_data_table_lineage",
    "top_exceptions",
    "search_logs",
    "search_security_events",
    "security_event_summary",
    "query_security_cases",
    "lookup_threat_intel",
    "security_entity_activity",
    "query_security_playbooks",
    "log_histogram",
    "query_metrics",
    "baseline_anomaly",
    "query_traces",
    "get_trace",
    "query_feature_flag_impact",
    "get_profile_hotspots",
    "compare_profiles",
    "get_profile_function",
    "recent_changes",
    "get_change_details",
    "list_code_repositories",
    "find_code_for_exception",
    "search_code",
    "read_code_file",
];

/// All 40 write/change tools from Node `packages/Common/Server/Utils/AI/Toolbox/Index.ts`.
pub const ALL_AI_WRITE_TOOL_NAMES: &[&str] = &[
    "create_incident",
    "acknowledge_incident",
    "resolve_incident",
    "create_alert",
    "acknowledge_alert",
    "resolve_alert",
    "add_incident_affected_resources",
    "add_alert_affected_resources",
    "page_on_call_policy",
    "run_runbook",
    "post_incident_status_update",
    "change_incident_severity",
    "create_incident_note",
    "create_alert_note",
    "start_investigation",
    "add_security_case_note",
    "run_security_playbook",
    "scrub_data_security_finding",
    "judge_data_security_finding",
    "change_data_security_issue",
    "set_data_store_owners",
    "save_data_security_rule",
    "respond_on_data_store",
    "fix_data_security_issue_with_ai",
    "decide_data_security_proposal",
    "open_code_pull_request",
    "commit_code_to_branch",
    "create_workflow",
    "update_workflow",
    "invite_people",
    "set_up_paging",
    "add_to_on_call_policy",
    "apply_setup_health_fix",
    "set_how_to_reach_me",
    "set_up_website_monitoring",
    "set_up_monitor",
    "set_up_service_monitor",
    "set_up_slo",
    "publish_status_page",
    "add_monitors_to_status_page",
];

/// All 7 run-only tools wired per `AIRun` (investigations, remediation rounds, and MCP).
pub const RUN_ONLY_AI_TOOL_NAMES: &[&str] = &[
    "run_kubectl",
    "run_infrastructure_command",
    "roll_back_change",
    "list_command_targets",
    "list_mcp_tools",
    "call_mcp_tool",
    "call_mcp_tool_with_approval",
];

/// Full metadata for one OneUptime AI tool in the unified registry.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiToolMetadata {
    /// Exact tool name.
    pub name: String,
    /// Human/model-facing tool description.
    pub description: String,
    /// Whether this tool mutates state (requires user context and permission/approval).
    pub is_mutation: bool,
    /// Whether this is a setup action (always requests human confirmation).
    pub setup_action: bool,
    /// Whether this tool always asks for approval in every permission mode.
    pub always_asks_approval: bool,
    /// Whether this tool is only attached during an active `AIRun` / remediation round.
    pub run_only: bool,
    /// JSON Schema describing accepted parameters.
    pub input_schema: Value,
}

impl AiToolMetadata {
    /// Converts this registry entry into an [`LLMToolDefinition`] sent to the model.
    pub fn to_llm_definition(&self) -> LLMToolDefinition {
        LLMToolDefinition {
            name: self.name.clone(),
            description: self.description.clone(),
            input_schema: self.input_schema.clone(),
        }
    }
}

pub(super) fn schema_obj(properties: Value, required: &[&str]) -> Value {
    let mut map = Map::new();
    map.insert("type".to_string(), json!("object"));
    map.insert("properties".to_string(), properties);
    if !required.is_empty() {
        map.insert("required".to_string(), json!(required));
    }
    map.insert("additionalProperties".to_string(), json!(true));
    Value::Object(map)
}

pub(super) fn read_tool(
    name: &str,
    description: &str,
    properties: Value,
    required: &[&str],
) -> AiToolMetadata {
    AiToolMetadata {
        name: name.to_string(),
        description: description.to_string(),
        is_mutation: false,
        setup_action: false,
        always_asks_approval: false,
        run_only: false,
        input_schema: schema_obj(properties, required),
    }
}

pub(super) fn write_tool(
    name: &str,
    description: &str,
    setup_action: bool,
    always_asks_approval: bool,
    properties: Value,
    required: &[&str],
) -> AiToolMetadata {
    AiToolMetadata {
        name: name.to_string(),
        description: description.to_string(),
        is_mutation: true,
        setup_action,
        always_asks_approval: always_asks_approval || setup_action,
        run_only: false,
        input_schema: schema_obj(properties, required),
    }
}

/// One of OneUptime AI's actions, as Node offered it: its description and schema
/// (`crate::setup_actions`). A setup action asks for approval in every mode.
pub(super) fn setup_tool(action: &dyn crate::setup_actions::SetupAction) -> AiToolMetadata {
    AiToolMetadata {
        name: action.name().to_string(),
        description: action.description().to_string(),
        is_mutation: true,
        setup_action: action.is_setup_action(),
        always_asks_approval: action.is_setup_action(),
        run_only: false,
        input_schema: action.input_schema(),
    }
}

/// One of the reads OneUptime AI writes a workflow's draft with, as Node offered it
/// (`crate::setup_actions::workflow`).
pub(super) fn workflow_read_tool(name: &str) -> AiToolMetadata {
    let definition = crate::setup_actions::workflow::read_definitions()
        .into_iter()
        .find(|definition| definition.name == name);
    AiToolMetadata {
        name: name.to_string(),
        description: definition
            .as_ref()
            .map(|definition| definition.description.clone())
            .unwrap_or_default(),
        is_mutation: false,
        setup_action: false,
        always_asks_approval: false,
        run_only: false,
        input_schema: definition.map_or_else(
            || json!({ "type": "object", "properties": {} }),
            |definition| definition.input_schema,
        ),
    }
}

pub(super) fn run_only_tool(
    name: &str,
    description: &str,
    is_mutation: bool,
    always_asks_approval: bool,
    properties: Value,
    required: &[&str],
) -> AiToolMetadata {
    AiToolMetadata {
        name: name.to_string(),
        description: description.to_string(),
        is_mutation,
        setup_action: false,
        always_asks_approval,
        run_only: true,
        input_schema: schema_obj(properties, required),
    }
}
