//! Complete OneUptime AI Toolbox (106 catalog tools + 7 run-only tools = 113 tools)
//! backed by live PostgreSQL queries/mutations, ClickHouse readonly HTTP queries, and
//! PostgreSQL `RunnerJob` dispatch for Kubernetes (`run_kubectl`) and Infrastructure
//! (`run_infrastructure_command`) AI agents (`#14463` Findings 3 & 4).

use crate::agent_command::{self, AgentKind};
use crate::agentic::{ObservabilityToolExecutor, ToolExecutionOutcome};
use crate::command_switches;
use crate::feature_flags::attributes::Verdict;
use crate::feature_flags::cohorts::{self, Request as FeatureFlagCohortRequest};
use crate::feature_flags::format::{format_comparisons, DEFAULT_FLAG_LIMIT, MAX_FLAG_LIMIT};
use crate::llm::LLMToolDefinition;
use crate::telemetry_read_scope::TelemetryScope;
use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::on_call_run_feed::{OnCallRunFeedNews, OnCallRunFeedRelay};
use ou_http_kit::{send_pinned_request_direct, AllowlistEntry, RetryConfig, SsrfPolicy};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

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

fn schema_obj(properties: Value, required: &[&str]) -> Value {
    let mut map = Map::new();
    map.insert("type".to_string(), json!("object"));
    map.insert("properties".to_string(), properties);
    if !required.is_empty() {
        map.insert("required".to_string(), json!(required));
    }
    map.insert("additionalProperties".to_string(), json!(true));
    Value::Object(map)
}

fn read_tool(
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

fn write_tool(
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
fn setup_tool(action: &dyn crate::setup_actions::SetupAction) -> AiToolMetadata {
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
fn workflow_read_tool(name: &str) -> AiToolMetadata {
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

fn run_only_tool(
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

/// Builds the complete metadata catalog of all 106 toolbox tools + 7 run-only tools (113 total).
#[allow(clippy::too_many_lines)]
pub fn build_all_tool_metadata() -> Vec<AiToolMetadata> {
    vec![
        // --- 66 Read Tools ---
        read_tool("lookup_context", "Discover what exists in this project so other tools can be called with exact identifiers: telemetry services (name \u{2192} ID), metric names, and attribute keys for logs/traces/metrics \u{2014} for one metric too, to know what query_metrics can filter or group it by. ALWAYS resolve a service name to its ID here before filtering other tools by service.", json!({
            "type": {"type": "string", "enum": ["services", "metricNames", "attributeKeys"], "description": "What to look up (required)."},
            "nameSearch": {"type": "string", "description": "Filter results whose name contains this text."},
            "telemetryType": {"type": "string", "enum": ["Log", "Trace", "Metric", "Exception"], "description": "For attributeKeys lookups: which signal's attribute keys to list."},
            "metricName": {"type": "string", "description": "For attributeKeys lookups of telemetryType Metric: only the keys of this metric (e.g. state and cpu for system.cpu.utilization)."}
        }), &["type"]),
        read_tool("query_incidents", "List or inspect incidents in this project with current state, severity, affected monitors, and owners.", json!({
            "incidentId": {"type": "string"},
            "state": {"type": "string"},
            "createdWithinHours": {"type": "number"},
            "limit": {"type": "integer", "minimum": 1, "maximum": 100},
            "skip": {"type": "integer", "minimum": 0}
        }), &[]),
        read_tool("search_incidents", "Search past and active incidents across title, description, root cause, and postmortem notes.", json!({
            "searchText": {"type": "string"},
            "createdWithinHours": {"type": "number"},
            "limit": {"type": "integer", "minimum": 1, "maximum": 100}
        }), &["searchText"]),
        read_tool("get_incident_timeline", "Read chronological state transitions, internal/public notes, and feed events for one incident.", json!({
            "incidentId": {"type": "string"},
            "limit": {"type": "integer", "minimum": 1, "maximum": 200}
        }), &["incidentId"]),
        read_tool("get_alert_timeline", "Read chronological state transitions, internal notes, and feed events for one alert.", json!({
            "alertId": {"type": "string"},
            "limit": {"type": "integer", "minimum": 1, "maximum": 200}
        }), &["alertId"]),
        read_tool("query_alerts", "List or inspect alerts in this project with current state, severity, monitor, and owners.", json!({
            "alertId": {"type": "string"},
            "state": {"type": "string"},
            "createdWithinHours": {"type": "number"},
            "limit": {"type": "integer", "minimum": 1, "maximum": 100},
            "skip": {"type": "integer", "minimum": 0}
        }), &[]),
        read_tool("search_alerts", "Search past and active alerts across title, description, root cause, and notes.", json!({
            "searchText": {"type": "string"},
            "createdWithinHours": {"type": "number"},
            "limit": {"type": "integer", "minimum": 1, "maximum": 100}
        }), &["searchText"]),
        read_tool("query_monitors", "List monitors with current status, operational state, and recent status transitions.", json!({
            "monitorId": {"type": "string"},
            "nameSearch": {"type": "string"},
            "monitorStatusName": {"type": "string"},
            "problemsOnly": {"type": "boolean"},
            "limit": {"type": "integer", "minimum": 1, "maximum": 100},
            "skip": {"type": "integer", "minimum": 0}
        }), &[]),
        read_tool("query_rum_applications", "Discover Real User Monitoring (RUM) applications and their IDs in this project.", json!({
            "rumApplicationId": {"type": "string"},
            "nameSearch": {"type": "string"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
        read_tool("query_rum_web_vitals", "Summarize RUM p75 Core Web Vitals (LCP, INP, CLS, FCP, TTFB) for a RUM application.", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "rumApplicationId": {"type": "string"},
            "vital": {"type": "string"}
        }), &[]),
        read_tool("query_telemetry_resources", "Discover monitored infrastructure resources (hosts, Kubernetes clusters, Docker/Podman hosts, Swarm, Proxmox, VMware, Ceph, OpenStack, XCP-ng, databases, cloud resources, network devices, storage arrays, serverless, IoT).", json!({
            "resourceType": {"type": "string"},
            "resourceId": {"type": "string"},
            "search": {"type": "string"},
            "includeArchived": {"type": "boolean"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
        read_tool("query_resource_telemetry", "Query metrics, log severity volume or trace operation/error/latency summaries for one accessible infrastructure resource. Safely includes secondary resource membership. Metrics without metricName discover names seen in this resource/time window; with a name return a bounded trend (default) or whole-window summary. Filter metrics by attribute with attributes, and read one series per attribute value with groupBy. Host metrics split by an attribute (system.cpu.utilization and system.memory.* by state, system.filesystem.* by mountpoint) are read one series per value automatically. No raw log messages.", json!({
            "resourceType": {"type": "string", "enum": ["Host", "DockerHost", "PodmanHost", "KubernetesCluster", "DockerSwarmCluster", "ProxmoxCluster", "OpenStackCloud", "VMwareVCenter", "XcpNgPool", "CephCluster", "StorageArray", "ServerlessFunction", "CloudResource", "IoTFleet", "NetworkDevice", "DatabaseServer"]},
            "resourceId": {"type": "string"},
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "signal": {"type": "string", "enum": ["metrics", "logs", "traces"]},
            "metricName": {"type": "string"},
            "aggregationType": {"type": "string", "enum": ["Avg", "Min", "Max", "Sum", "Count", "P50", "P75", "P90", "P95", "P99"]},
            "attributes": {"type": "object"},
            "groupBy": {"type": "array", "items": {"type": "string"}},
            "mode": {"type": "string", "enum": ["trend", "summary"]},
            "severityText": {"type": "string"},
            "rootOnly": {"type": "boolean"},
            "limit": {"type": "integer"}
        }), &["resourceType", "resourceId", "signal"]),
        read_tool("query_containers", "List containers running or recently stopped on a Docker or Podman host with CPU/memory usage.", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "resourceType": {"type": "string"},
            "resourceId": {"type": "string"},
            "sortBy": {"type": "string"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("query_network_transceivers", "Inspect port-by-port SFP/QSFP optical transceiver health, rx power trends, and thresholds.", json!({
            "networkDeviceId": {"type": "string"},
            "interfaceName": {"type": "string"},
            "problemsOnly": {"type": "boolean"}
        }), &[]),
        read_tool("query_cloud_resource", "Inspect cloud provider metadata, tags, status, and relationships for one CloudResource.", json!({
            "cloudResourceId": {"type": "string"}
        }), &["cloudResourceId"]),
        read_tool("query_cloud_accounts", "List connected AWS, Azure, and GCP CloudAccount rows and their sync health.", json!({
            "cloudAccountRecordId": {"type": "string"},
            "provider": {"type": "string"},
            "search": {"type": "string"}
        }), &[]),
        read_tool("query_scheduled_maintenance", "List past, ongoing, and upcoming scheduled maintenance windows.", json!({
            "scheduledMaintenanceId": {"type": "string"},
            "pastDays": {"type": "number"},
            "upcomingDays": {"type": "number"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("query_on_call_policies", "List on-call duty policies and their escalation rules.", json!({
            "onCallPolicyId": {"type": "string"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
        read_tool("get_on_call_status", "Check who is currently on call for a schedule or on-call duty policy.", json!({
            "scheduleId": {"type": "string"},
            "onCallPolicyId": {"type": "string"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("query_on_call_pages", "List recent on-call duty policy executions and user page notifications.", json!({
            "onCallPolicyId": {"type": "string"},
            "incidentId": {"type": "string"},
            "alertId": {"type": "string"},
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
        read_tool("query_status_pages", "List status pages, attached resources, and subscriber counts.", json!({
            "statusPageId": {"type": "string"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
        read_tool("query_status_page_announcements", "List recent announcements published on status pages.", json!({
            "statusPageId": {"type": "string"},
            "withinDays": {"type": "number"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
        read_tool("query_slos", "List Service Level Objectives with target attainment, current compliance, and error budget burn.", json!({
            "sloId": {"type": "string"},
            "sloStatus": {"type": "string"},
            "includeArchived": {"type": "boolean"},
            "nameSearch": {"type": "string"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
        read_tool("query_runbooks", "List operational runbooks and their recent execution history.", json!({
            "runbookId": {"type": "string"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
        read_tool("query_workflows", "List automation workflows and recent workflow execution logs.", json!({
            "workflowId": {"type": "string"},
            "runsLimit": {"type": "integer"},
            "includeSteps": {"type": "boolean"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
        workflow_read_tool(crate::setup_actions::workflow::FIND_WORKFLOW_COMPONENTS),
        workflow_read_tool(crate::setup_actions::workflow::CHECK_WORKFLOW_DRAFT),
        read_tool("query_probes", "List monitoring probes, connection statuses, versions, and assigned monitors.", json!({
            "limit": {"type": "integer"},
            "includeGlobalProbes": {"type": "boolean"}
        }), &[]),
        read_tool("query_teams", "List teams in this project and their members.", json!({
            "teamId": {"type": "string"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
        read_tool("who_is_told", "Who is told when a monitor goes down, and where that breaks: for each of the monitor's criteria, what it opens and the title it opens it with, who it emails, the on-call rules that match it, which on-call policies it pages and what runs each, who their first level reaches right now and by what (SMS, call, email, push) or why someone can't be paged, and each break in the chain (a policy no rule runs, a person a page can't reach, SMS switched off, ...). The same answer as the monitor's 'When this goes down'. Use it for 'who is told when example.com goes down?', 'will anyone get paged?', and after setting a monitor up. Name the monitor by its name, its address or its id.", json!({
            "monitor": {"type": "string", "description": "The monitor, by its name ('example.com'), its address ('https://example.com') or its id."}
        }), &["monitor"]),
        read_tool("get_setup_health", "This project's Setup health: what in its setup would stop the right people from being told when something breaks - a monitor that pages nobody, alerts while only incidents have on-call rules, an on-call policy nothing runs or that reaches nobody, a responder who cannot be paged, SMS or calls switched off, an empty balance, a server that cannot send email, the project's own Twilio config or mail server failing, a Slack or Microsoft Teams connection or a notification rule's channel that refuses OneUptime's posts, a schedule with nobody on call, an owner the Created email of an incident or alert cannot reach (someone who left the project, a team with nobody in it, a team of another project), a status page that shows no monitor, a custom domain whose CNAME or SSL certificate keeps its status page, dashboard, or form from opening, an ingestion key no data has arrived with - worst first, each with the page that fixes it. Answers \"is my setup OK?\" and \"why was nobody paged?\". Levels: pages_will_not_arrive, worth_fixing, suggestion. Findings the team dismissed on purpose are left out unless includeDismissed is true. The citation of this result opens the Setup Health page: cite it when you answer from it.", json!({
            "includeDismissed": {"type": "boolean", "description": "Also list the findings the team dismissed on purpose, with their reasons."}
        }), &[]),
        read_tool("search_docs", "Search OneUptime product documentation pages.", json!({
            "query": {"type": "string"},
            "language": {"type": "string"},
            "limit": {"type": "integer"}
        }), &["query"]),
        read_tool("read_docs", "Read a OneUptime documentation page or section.", json!({
            "page": {"type": "string"},
            "section": {"type": "string"},
            "language": {"type": "string"}
        }), &["page"]),
        read_tool("find_dashboard_page", "Locate the exact OneUptime Dashboard URL path for a task or record.", json!({
            "query": {"type": "string"},
            "place": {"type": "string"},
            "recordType": {"type": "string"},
            "recordId": {"type": "string"}
        }), &[]),
        read_tool("get_ai_investigation", "Read an existing AI investigation run, TL;DR summary, confidence, and evidence events.", json!({
            "incidentId": {"type": "string"},
            "alertId": {"type": "string"},
            "investigationId": {"type": "string"}
        }), &[]),
        read_tool("query_ai_insights", "List recent preventive AI Insights and anomaly detections for this project.", json!({
            "insightId": {"type": "string"},
            "serviceId": {"type": "string"},
            "status": {"type": "string"},
            "lookbackDays": {"type": "number"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
        read_tool("query_data_stores", "List Data Security data stores with sensitivity, exposure, and findings counts.", json!({
            "dataStoreId": {"type": "string"},
            "sensitivity": {"type": "string"},
            "dataType": {"type": "string"},
            "exposure": {"type": "string"},
            "provider": {"type": "string"},
            "name": {"type": "string"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("query_data_security_issues", "List Data Security posture issues by status, severity, check, or data store.", json!({
            "dataSecurityIssueId": {"type": "string"},
            "status": {"type": "string"},
            "severity": {"type": "string"},
            "dataStoreId": {"type": "string"},
            "checkId": {"type": "string"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("query_data_store_access", "Inspect principals with access to Data Security data stores.", json!({
            "dataStoreId": {"type": "string"},
            "principal": {"type": "string"},
            "externalOnly": {"type": "boolean"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("query_data_security_proposals", "List pending or recent AI remediation proposals in Data Security.", json!({
            "which": {"type": "string"},
            "dataSecurityIssueId": {"type": "string"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("draft_data_security_rule", "Draft a structured Data Security residency, label, or owner rule from plain English.", json!({
            "sentence": {"type": "string"}
        }), &["sentence"]),
        read_tool("get_data_table_freshness", "Check data warehouse/database table freshness vs learned schedule and open data alerts.", json!({
            "table": {"type": "string"}
        }), &["table"]),
        read_tool("get_data_table_lineage", "Inspect upstream and downstream lineage for a Data Observability table asset.", json!({
            "table": {"type": "string"},
            "depth": {"type": "integer"}
        }), &["table"]),
        read_tool("top_exceptions", "List top recurring telemetry exceptions ordered by occurrence count.", json!({
            "lastSeenWithinHours": {"type": "number"},
            "includeResolved": {"type": "boolean"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("search_logs", "Search raw structured OpenTelemetry logs in ClickHouse by severity, body substring, traceId, serviceId, and time window.", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "severityTexts": {"type": "array", "items": {"type": "string"}},
            "bodySearchText": {"type": "string"},
            "traceId": {"type": "string"},
            "serviceId": {"type": "string"},
            "attributes": {"type": "object"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("search_security_events", "Search OCSF SIEM security events by severity, class, message, user, host, observable, or process.", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "severityNames": {"type": "array", "items": {"type": "string"}},
            "classNames": {"type": "array", "items": {"type": "string"}},
            "messageSearchText": {"type": "string"},
            "principalUser": {"type": "string"},
            "principalHost": {"type": "string"},
            "observable": {"type": "string"},
            "processName": {"type": "string"},
            "commandLineSearchText": {"type": "string"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("security_event_summary", "Aggregate SIEM security event counts grouped by class and severity.", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "observable": {"type": "string"}
        }), &[]),
        read_tool("query_security_cases", "List and inspect Security Cases and their linked detections.", json!({
            "securityCaseId": {"type": "string"},
            "status": {"type": "string"},
            "entity": {"type": "string"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("lookup_threat_intel", "Look up IPs, domains, URLs, or file hashes against ClickHouse threat intelligence indicators.", json!({
            "values": {"type": "array", "items": {"type": "string"}}
        }), &["values"]),
        read_tool("security_entity_activity", "Summarize recent SIEM activity for specific users, hosts, or IP addresses.", json!({
            "values": {"type": "array", "items": {"type": "string"}},
            "hours": {"type": "number"}
        }), &["values"]),
        read_tool("query_security_playbooks", "List available security response playbooks and their step definitions.", json!({}), &[]),
        read_tool("log_histogram", "Bucket telemetry log counts over time split by severity to spot error spikes.", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "severityTexts": {"type": "array", "items": {"type": "string"}},
            "bodySearchText": {"type": "string"},
            "serviceId": {"type": "string"}
        }), &[]),
        read_tool("query_metrics", "Query and aggregate time-series metrics from ClickHouse (Avg, Max, Min, Sum, Count, P50-P99).", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "metricName": {"type": "string"},
            "aggregationType": {"type": "string"},
            "entityId": {"type": "string"},
            "attributes": {"type": "object"},
            "groupBy": {"type": "array", "items": {"type": "string"}}
        }), &[]),
        read_tool("baseline_anomaly", "Compare recent metric values against the learned hour-of-week baseline to detect anomalies.", json!({
            "metricName": {"type": "string"},
            "entityId": {"type": "string"},
            "atTime": {"type": "string"},
            "sensitivity": {"type": "string"},
            "windowDays": {"type": "integer"}
        }), &["metricName"]),
        read_tool("query_traces", "Aggregate distributed trace latency and error rates across spans grouped by operation, service, or status.", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "groupBy": {"type": "string"},
            "metric": {"type": "string"},
            "nameSearchText": {"type": "string"},
            "serviceId": {"type": "string"},
            "hasException": {"type": "boolean"},
            "rootOnly": {"type": "boolean"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("get_trace", "Fetch the complete span waterfall tree for a specific distributed traceId.", json!({
            "traceId": {"type": "string"}
        }), &["traceId"]),
        read_tool(
            "query_feature_flag_impact",
            "Analyze OpenTelemetry feature_flag.* telemetry across spans, span events, exceptions, and RUM sessions to compare error rate, p99 latency, and exception rate by flag variant and pinpoint feature-flag-induced regressions.",
            json!({
                "startTime": {"type": "string"},
                "endTime": {"type": "string"},
                "serviceId": {"type": "string"},
                "flagKey": {"type": "string"},
                "onlyRegressions": {"type": "boolean"},
                "limit": {"type": "integer"}
            }),
            &[],
        ),
        read_tool("get_profile_hotspots", "Retrieve top CPU or memory hotspot functions from continuous profiling data.", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "serviceId": {"type": "string"},
            "profileType": {"type": "string"},
            "onlyOwnCode": {"type": "boolean"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("compare_profiles", "Diff continuous profiling hotspots before vs after a deployment or incident timestamp.", json!({
            "serviceId": {"type": "string"},
            "profileType": {"type": "string"},
            "changeTime": {"type": "string"},
            "windowMinutes": {"type": "integer"},
            "beforeStartTime": {"type": "string"},
            "beforeEndTime": {"type": "string"},
            "afterStartTime": {"type": "string"},
            "afterEndTime": {"type": "string"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("get_profile_function", "Inspect self/total CPU or allocation samples and callers for one profiled function.", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "functionName": {"type": "string"},
            "fileName": {"type": "string"},
            "serviceId": {"type": "string"},
            "profileType": {"type": "string"},
            "beforeStartTime": {"type": "string"},
            "beforeEndTime": {"type": "string"}
        }), &["functionName"]),
        read_tool("recent_changes", "List recent deployments, Kubernetes rollouts, config changes, monitor transitions, maintenance windows, and new exceptions.", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "serviceId": {"type": "string"},
            "cloudResourceId": {"type": "string"},
            "cloudAccountId": {"type": "string"},
            "limitPerSource": {"type": "integer"}
        }), &[]),
        read_tool("get_change_details", "Inspect full commit, rollout, and diff metadata for one ChangeEventV1 record.", json!({
            "changeId": {"type": "string"}
        }), &["changeId"]),
        read_tool("list_code_repositories", "List connected GitHub, GitLab, Forgejo, or Gitea repositories in this project.", json!({}), &[]),
        read_tool("find_code_for_exception", "Map an exception's stack trace frames to connected code repositories and candidate source files.", json!({
            "exceptionId": {"type": "string"}
        }), &["exceptionId"]),
        read_tool("search_code", "Search file paths in a connected code repository.", json!({
            "query": {"type": "string"},
            "repositoryId": {"type": "string"},
            "limit": {"type": "integer"}
        }), &["query"]),
        read_tool("read_code_file", "Read source lines from a file in a connected code repository.", json!({
            "filePath": {"type": "string"},
            "repositoryId": {"type": "string"},
            "startLine": {"type": "integer"},
            "endLine": {"type": "integer"},
            "aroundLine": {"type": "integer"},
            "branchName": {"type": "string"},
            "commitSha": {"type": "string"}
        }), &["filePath"]),

        // --- 40 Write / Change Tools ---
        write_tool("create_incident", "Declare a new incident in this project.", false, false, json!({
            "title": {"type": "string"},
            "description": {"type": "string"},
            "severityName": {"type": "string"},
            "affectedResources": {"type": "array"},
            "initialState": {"type": "string"}
        }), &["title"]),
        write_tool("acknowledge_incident", "Move an incident to its Acknowledged state.", false, false, json!({"incidentId": {"type": "string"}}), &["incidentId"]),
        write_tool("resolve_incident", "Move an incident to its Resolved state.", false, false, json!({"incidentId": {"type": "string"}}), &["incidentId"]),
        write_tool("create_alert", "Raise a new alert in this project.", false, false, json!({
            "title": {"type": "string"},
            "description": {"type": "string"},
            "severityName": {"type": "string"},
            "affectedResources": {"type": "array"},
            "initialState": {"type": "string"}
        }), &["title"]),
        write_tool("acknowledge_alert", "Move an alert to its Acknowledged state.", false, false, json!({"alertId": {"type": "string"}}), &["alertId"]),
        write_tool("resolve_alert", "Move an alert to its Resolved state.", false, false, json!({"alertId": {"type": "string"}}), &["alertId"]),
        write_tool("add_incident_affected_resources", "Attach affected monitors or services to an incident.", false, false, json!({
            "incidentId": {"type": "string"},
            "affectedResources": {"type": "array"}
        }), &["incidentId", "affectedResources"]),
        write_tool("add_alert_affected_resources", "Attach affected resources to an alert.", false, false, json!({
            "alertId": {"type": "string"},
            "affectedResources": {"type": "array"}
        }), &["alertId", "affectedResources"]),
        write_tool("page_on_call_policy", "Execute an on-call duty policy to page responders for an incident.", false, false, json!({
            "onCallDutyPolicyId": {"type": "string"},
            "incidentId": {"type": "string"}
        }), &["onCallDutyPolicyId"]),
        write_tool("run_runbook", "Start a runbook execution optionally linked to an incident.", false, false, json!({
            "runbookId": {"type": "string"},
            "incidentId": {"type": "string"}
        }), &["runbookId"]),
        write_tool("post_incident_status_update", "Post a public status update note on an incident.", false, false, json!({
            "incidentId": {"type": "string"},
            "note": {"type": "string"},
            "notifySubscribers": {"type": "boolean"}
        }), &["incidentId", "note"]),
        write_tool("change_incident_severity", "Change an incident's severity.", false, false, json!({
            "incidentId": {"type": "string"},
            "severityName": {"type": "string"}
        }), &["incidentId", "severityName"]),
        write_tool("create_incident_note", "Add a private internal note to an incident.", false, false, json!({
            "incidentId": {"type": "string"},
            "note": {"type": "string"}
        }), &["incidentId", "note"]),
        write_tool("create_alert_note", "Add a private internal note to an alert.", false, false, json!({
            "alertId": {"type": "string"},
            "note": {"type": "string"}
        }), &["alertId", "note"]),
        write_tool("start_investigation", "Enqueue an autonomous AI investigation for an incident or alert.", false, false, json!({
            "incidentId": {"type": "string"},
            "alertId": {"type": "string"}
        }), &[]),
        write_tool("add_security_case_note", "Add an investigator note to a Security Case.", false, false, json!({
            "securityCaseId": {"type": "string"},
            "note": {"type": "string"}
        }), &["securityCaseId", "note"]),
        write_tool("run_security_playbook", "Start a security response playbook on a Security Case.", false, false, json!({
            "securityCaseId": {"type": "string"},
            "securityPlaybookId": {"type": "string"}
        }), &["securityCaseId", "securityPlaybookId"]),
        write_tool("scrub_data_security_finding", "Create a telemetry scrub rule from a Data Security finding.", false, true, json!({
            "dataStoreFindingId": {"type": "string"}
        }), &["dataStoreFindingId"]),
        write_tool("judge_data_security_finding", "Confirm or mark a Data Security finding as Not Sensitive.", false, true, json!({
            "dataStoreFindingId": {"type": "string"},
            "decision": {"type": "string"},
            "reason": {"type": "string"},
            "alsoSimilar": {"type": "boolean"}
        }), &["dataStoreFindingId", "decision"]),
        write_tool("change_data_security_issue", "Accept risk, dismiss, reopen, or assign a Data Security issue.", false, true, json!({
            "dataSecurityIssueId": {"type": "string"},
            "change": {"type": "string"},
            "reason": {"type": "string"},
            "acceptedUntil": {"type": "string"},
            "assignee": {"type": "string"}
        }), &["dataSecurityIssueId", "change"]),
        write_tool("set_data_store_owners", "Add or remove user/team owners on a Data Security data store.", false, true, json!({
            "dataStoreId": {"type": "string"},
            "add": {"type": "array"},
            "remove": {"type": "array"}
        }), &["dataStoreId"]),
        write_tool("save_data_security_rule", "Save a drafted Data Security residency, label, or owner rule.", false, true, json!({
            "kind": {"type": "string"},
            "name": {"type": "string"},
            "description": {"type": "string"}
        }), &["kind", "name"]),
        write_tool("respond_on_data_store", "Execute a cloud remediation response action on a Data Security data store.", false, true, json!({
            "dataStoreId": {"type": "string"},
            "action": {"type": "string"},
            "dataSecurityIssueId": {"type": "string"}
        }), &["dataStoreId", "action"]),
        write_tool("fix_data_security_issue_with_ai", "Launch an AI Code Fix task for a Data Security issue.", false, true, json!({
            "dataSecurityIssueId": {"type": "string"},
            "codeRepositoryId": {"type": "string"}
        }), &["dataSecurityIssueId"]),
        write_tool("decide_data_security_proposal", "Approve or dismiss a pending Data Security AI proposal.", false, true, json!({
            "dataSecurityAiProposalId": {"type": "string"},
            "decision": {"type": "string"},
            "reason": {"type": "string"}
        }), &["dataSecurityAiProposalId", "decision"]),
        write_tool("open_code_pull_request", "Create a branch, commit code changes, and open a pull request on a connected repository.", false, false, json!({
            "title": {"type": "string"},
            "description": {"type": "string"},
            "changes": {"type": "array"},
            "commitMessage": {"type": "string"},
            "repositoryId": {"type": "string"}
        }), &["title", "changes"]),
        write_tool("commit_code_to_branch", "Commit code changes to an existing non-protected branch.", false, false, json!({
            "branchName": {"type": "string"},
            "commitMessage": {"type": "string"},
            "changes": {"type": "array"},
            "repositoryId": {"type": "string"}
        }), &["branchName", "changes"]),
        setup_tool(&crate::setup_actions::workflow::CreateWorkflow),
        write_tool("update_workflow", "Update an existing OneUptime automation workflow.", false, false, json!({
            "workflowId": {"type": "string"},
            "name": {"type": "string"},
            "description": {"type": "string"},
            "steps": {"type": "array"},
            "connections": {"type": "array"}
        }), &["workflowId"]),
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

        // --- 7 Run-Only Tools ---
        run_only_tool("run_kubectl", "Run one read-only kubectl command on a connected Kubernetes cluster via its Kubernetes AI Agent.", false, false, json!({
            "clusterId": {"type": "string"},
            "command": {"type": "string"},
            "rationale": {"type": "string"},
            "timeoutInMs": {"type": "integer"}
        }), &["clusterId", "command", "rationale"]),
        run_only_tool("run_infrastructure_command", "Run one read-only diagnostic command on a connected infrastructure resource via its Resource AI Agent.", false, false, json!({
            "resourceId": {"type": "string"},
            "resourceType": {"type": "string"},
            "command": {"type": "string"},
            "rationale": {"type": "string"},
            "timeoutInMs": {"type": "integer"}
        }), &["resourceId", "command", "rationale"]),
        run_only_tool("roll_back_change", "Synthesize and schedule a rollback of a recorded deployment ChangeEventV1.", true, false, json!({
            "changeId": {"type": "string"},
            "reason": {"type": "string"}
        }), &["changeId", "reason"]),
        run_only_tool("list_command_targets", "List connected Runners, Kubernetes AI Agents, and Resource AI Agents available for remediation commands.", false, false, json!({}), &[]),
        run_only_tool("list_mcp_tools", "List tools exposed by connected External MCP Servers allowed for this project.", false, false, json!({
            "server": {"type": "string"}
        }), &[]),
        run_only_tool("call_mcp_tool", "Invoke a read-only tool on a connected External MCP Server.", false, false, json!({
            "server": {"type": "string"},
            "tool": {"type": "string"},
            "arguments": {"type": "object"},
            "rationale": {"type": "string"}
        }), &["server", "tool"]),
        run_only_tool("call_mcp_tool_with_approval", "Request human approval and invoke a mutating tool on a connected External MCP Server.", true, true, json!({
            "server": {"type": "string"},
            "tool": {"type": "string"},
            "arguments": {"type": "object"},
            "rationale": {"type": "string"}
        }), &["server", "tool"]),
    ]
}

/// Returns `LLMToolDefinition`s for the requested slices of the unified 113-tool registry.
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

// ============================================================================
// ClickHouse Readonly HTTP Query Abstraction
// ============================================================================

/// Read-only ClickHouse JSONEachRow query interface used by telemetry AI tools.
#[async_trait]
pub trait ClickHouseQueryClient: Send + Sync + std::fmt::Debug {
    /// Executes a read-only ClickHouse SQL query and returns parsed JSON rows.
    async fn query_json_rows(&self, sql: &str) -> Result<Vec<Value>, String>;

    /// The same, with `settings` for this read alone - a budget of rows read, say. A client that
    /// cannot send them runs the read without them.
    async fn query_json_rows_with_settings(
        &self,
        sql: &str,
        settings: &[(&'static str, String)],
    ) -> Result<Vec<Value>, String> {
        let _ = settings;
        self.query_json_rows(sql).await
    }

    /// Native [`ClickHouseClient`] for parameterized analytical reads such as
    /// `query_feature_flag_impact` (`#15566`).
    fn native_client(&self) -> Option<&ClickHouseClient> {
        None
    }
}

/// HTTP ClickHouse client backed by `ou_http_kit` with `readonly=1` and
/// `default_format=JSONEachRow`.
#[derive(Debug, Clone)]
pub struct HttpClickHouseQueryClient {
    base_url: String,
    username: String,
    password: String,
    database: String,
    host: String,
    port: u16,
    native: Option<ClickHouseClient>,
}

impl HttpClickHouseQueryClient {
    /// Builds an HTTP ClickHouse client from explicit connection parameters.
    pub fn new(
        base_url: impl Into<String>,
        username: impl Into<String>,
        password: impl Into<String>,
        database: impl Into<String>,
    ) -> Result<Self, String> {
        let trimmed = base_url.into().trim_end_matches('/').to_string();
        let username = username.into();
        let password = password.into();
        let database = database.into();
        let parsed =
            url::Url::parse(&trimmed).map_err(|e| format!("invalid ClickHouse URL: {e}"))?;
        let host = parsed
            .host_str()
            .ok_or_else(|| "ClickHouse URL missing host".to_string())?
            .trim_matches(|c| c == '[' || c == ']')
            .to_string();
        let port = parsed
            .port_or_known_default()
            .ok_or_else(|| "ClickHouse URL missing port".to_string())?;
        let mut native_config = ClickHouseConfig::new(trimmed.clone());
        native_config.database = database.clone();
        native_config.username = username.clone();
        native_config.password = password.clone();
        let native = ClickHouseClient::new(native_config).ok();
        Ok(Self {
            base_url: trimmed,
            username,
            password,
            database,
            host,
            port,
            native,
        })
    }

    /// Attaches an already-configured native [`ClickHouseClient`] (preserving TLS certificates,
    /// read-replica endpoint, and server read limits).
    #[must_use]
    pub fn with_native_client(mut self, client: ClickHouseClient) -> Self {
        self.native = Some(client);
        self
    }

    /// Parses a ClickHouse URL such as `http://default:password@127.0.0.1:58123/oneuptime`.
    pub fn from_url(raw_url: &str, default_database: &str) -> Result<Self, String> {
        let parsed =
            url::Url::parse(raw_url).map_err(|e| format!("invalid ClickHouse URL: {e}"))?;
        let username = if parsed.username().is_empty() {
            "default".to_string()
        } else {
            parsed.username().to_string()
        };
        let password = parsed.password().unwrap_or("").to_string();
        let db_from_path = parsed.path().trim_matches('/');
        let database = if db_from_path.is_empty() {
            default_database.to_string()
        } else {
            db_from_path.to_string()
        };
        let host = parsed
            .host_str()
            .ok_or_else(|| "ClickHouse URL missing host".to_string())?;
        let base_url = match parsed.port() {
            Some(p) => format!("{}://{host}:{p}", parsed.scheme()),
            None => format!("{}://{host}", parsed.scheme()),
        };
        Self::new(base_url, username, password, database)
    }
}

#[async_trait]
impl ClickHouseQueryClient for HttpClickHouseQueryClient {
    async fn query_json_rows(&self, sql: &str) -> Result<Vec<Value>, String> {
        self.query_json_rows_with_settings(sql, &[]).await
    }

    fn native_client(&self) -> Option<&ClickHouseClient> {
        self.native.as_ref()
    }

    /// The settings go with the request, beside `readonly=1`: ClickHouse refuses a query's own
    /// `SETTINGS` in read-only mode, and takes the request's.
    async fn query_json_rows_with_settings(
        &self,
        sql: &str,
        settings: &[(&'static str, String)],
    ) -> Result<Vec<Value>, String> {
        let extra: String = settings
            .iter()
            .map(|(name, value)| {
                format!(
                    "&{name}={}",
                    url::form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>()
                )
            })
            .collect();
        let url = format!(
            "{}/?default_format=JSONEachRow&readonly=1&max_execution_time=30{extra}",
            self.base_url
        );
        let resolved_ips: Vec<IpAddr> = if let Ok(ip) = self.host.parse::<IpAddr>() {
            vec![ip]
        } else {
            tokio::net::lookup_host((self.host.as_str(), self.port))
                .await
                .map_err(|e| format!("ClickHouse host resolution failed: {e}"))?
                .map(|addr| addr.ip())
                .collect()
        };
        let mut allowlist = vec![AllowlistEntry::ExactHost(self.host.to_ascii_lowercase())];
        if let Some(parsed_entry) = AllowlistEntry::parse(&self.host) {
            allowlist.push(parsed_entry);
        }
        let policy = SsrfPolicy {
            allowed_protocols: vec!["http".to_string(), "https".to_string()],
            allow_private_networks: true,
            allowlist,
            opaque_errors: false,
        };
        let retry = RetryConfig {
            max_attempts: 2,
            base_delay: Duration::from_millis(100),
            max_delay: Duration::from_secs(2),
            request_timeout: Duration::from_secs(30),
            max_response_bytes: 8 * 1024 * 1024,
        };
        let mut headers = HeaderMap::new();
        if let Ok(v) = HeaderValue::from_str(&self.username) {
            headers.insert(HeaderName::from_static("x-clickhouse-user"), v);
        }
        if let Ok(v) = HeaderValue::from_str(&self.password) {
            headers.insert(HeaderName::from_static("x-clickhouse-key"), v);
        }
        if let Ok(v) = HeaderValue::from_str(&self.database) {
            headers.insert(HeaderName::from_static("x-clickhouse-database"), v);
        }
        let resp = send_pinned_request_direct(
            &policy,
            &retry,
            Method::POST,
            &url,
            resolved_ips,
            headers,
            Some(Bytes::from(sql.to_string())),
        )
        .await
        .map_err(|e| format!("ClickHouse query request failed: {e}"))?;
        let status = resp.status;
        let body = String::from_utf8_lossy(&resp.body);
        if !status.is_success() {
            let preview: String = body.chars().take(300).collect();
            return Err(format!("ClickHouse returned HTTP {status}: {preview}"));
        }
        let mut rows = Vec::new();
        for line in body.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let val: Value = serde_json::from_str(line)
                .map_err(|e| format!("failed to parse ClickHouse JSONEachRow: {e}"))?;
            rows.push(val);
        }
        Ok(rows)
    }
}

// ============================================================================
// PostgreSQL RunnerJob Dispatch for Kubernetes & Infrastructure AI Agents
// ============================================================================

/// Request to enqueue a Kubernetes AI Agent `kubectl` command (`RunnerJob`).
#[derive(Debug, Clone)]
pub struct EnqueueKubectlJobRequest {
    /// Owning project UUID.
    pub project_id: Uuid,
    /// Target `KubernetesCluster` UUID.
    pub cluster_id: Uuid,
    /// Full command string (e.g. `"kubectl get pods -n default"`).
    pub command: String,
    /// Origin (`"AiInvestigation"` or `"AiRemediation"`).
    pub origin: String,
    /// Policy tier (`"Read"`, `"SafeWrite"`, `"RiskyWrite"`).
    pub tier: String,
    /// Optional `AIRun` UUID.
    pub ai_run_id: Option<Uuid>,
    /// Optional `AutoRemediationSuggestion` UUID.
    pub suggestion_id: Option<Uuid>,
    /// Optional command timeout in milliseconds (clamped to `120_000`).
    pub timeout_in_ms: Option<i64>,
    /// Whether write commands are allowed for this request.
    pub allow_writes: bool,
}

/// Request to enqueue a Resource AI Agent infrastructure command (`RunnerJob`).
#[derive(Debug, Clone)]
pub struct EnqueueResourceCommandJobRequest {
    /// Owning project UUID.
    pub project_id: Uuid,
    /// Resource type (e.g. `"DockerHost"`, `"Host"`, `"ProxmoxCluster"`, `"OpenStackCloud"`).
    pub resource_type: String,
    /// Target resource UUID.
    pub resource_id: Uuid,
    /// Full command string (e.g. `"docker ps"`).
    pub command: String,
    /// Origin (`"AiInvestigation"` or `"AiRemediation"`).
    pub origin: String,
    /// Policy tier (`"Read"`, `"SafeWrite"`, `"RiskyWrite"`).
    pub tier: String,
    /// Optional `AIRun` UUID.
    pub ai_run_id: Option<Uuid>,
    /// Optional `AutoRemediationSuggestion` UUID.
    pub suggestion_id: Option<Uuid>,
    /// Optional command timeout in milliseconds (clamped to `120_000`).
    pub timeout_in_ms: Option<i64>,
    /// Whether write commands are allowed for this request.
    pub allow_writes: bool,
}

/// Outcome of enqueuing a `RunnerJob` onto PostgreSQL for an AI agent.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnqueuedAgentJob {
    /// Inserted `RunnerJob._id`.
    pub job_id: Uuid,
    /// Target `KubernetesAiAgent._id` or `ResourceAiAgent._id`.
    pub target_agent_id: Uuid,
    /// Claim deadline written on the `RunnerJob`.
    pub claim_deadline_at: chrono::DateTime<Utc>,
}

/// Result of testing AI agent access for a Kubernetes cluster or infrastructure resource.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceAiAccessTestResult {
    /// Whether a connected, recently alive AI agent is ready to serve commands.
    pub reachable: bool,
    /// Target agent UUID if found.
    pub agent_id: Option<Uuid>,
    /// Reported agent version if any.
    pub agent_version: Option<String>,
    /// Human-readable status or refusal message.
    pub message: String,
}

const READ_ONLY_KUBECTL_VERBS: &[&str] = &[
    "get",
    "describe",
    "logs",
    "events",
    "top",
    "explain",
    "api-resources",
    "cluster-info",
    "version",
    "rollout",
    "auth",
];

pub(crate) fn validate_command_tokens(command: &str) -> Result<Vec<String>, String> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return Err("Command cannot be empty.".to_string());
    }
    for forbidden in ["|", ";", "&&", "||", "$(", "`", "\n", "\r", ">", "<"] {
        if trimmed.contains(forbidden) {
            return Err(format!(
                "Shell operator '{forbidden}' is not allowed in AI agent commands."
            ));
        }
    }
    let tokens: Vec<String> = trimmed
        .split_whitespace()
        .map(ToString::to_string)
        .collect();
    if tokens.is_empty() {
        return Err("Command cannot be empty.".to_string());
    }
    if tokens[0].eq_ignore_ascii_case("sudo") || tokens[0].eq_ignore_ascii_case("su") {
        return Err("Privilege escalation commands are refused.".to_string());
    }
    Ok(tokens)
}

fn validate_kubectl_command(
    command: &str,
    allow_writes: bool,
) -> Result<(String, Vec<String>), String> {
    let tokens = validate_command_tokens(command)?;
    let (program, args) = if tokens[0] == "kubectl" {
        ("kubectl".to_string(), tokens[1..].to_vec())
    } else {
        ("kubectl".to_string(), tokens)
    };
    let Some(verb) = args.first().map(String::as_str) else {
        return Err("kubectl command requires a subcommand.".to_string());
    };
    let lower_joined = args.join(" ").to_ascii_lowercase();
    if lower_joined.contains("secret") || lower_joined.contains("kubeconfig") {
        return Err("Accessing Kubernetes Secrets via AI kubectl is refused.".to_string());
    }
    if !allow_writes {
        if !READ_ONLY_KUBECTL_VERBS.contains(&verb) {
            return Err(format!(
                "kubectl subcommand '{verb}' is not allowed in read-only mode."
            ));
        }
        if verb == "rollout" {
            let sub = args.get(1).map(String::as_str).unwrap_or("");
            if !matches!(sub, "status" | "history") {
                return Err(format!(
                    "kubectl rollout '{sub}' requires write permission."
                ));
            }
        }
        if verb == "auth" && args.get(1).map(String::as_str) != Some("can-i") {
            return Err("Only 'kubectl auth can-i' is allowed in read-only mode.".to_string());
        }
    }
    Ok((program, args))
}

/// Why an AI command was not queued: Enable AI is off for its project (Node's
/// `AI_COMMANDS_OFF_ENQUEUE_MESSAGE`, AiCommandKillSwitch.ts).
pub const AI_COMMANDS_OFF_ENQUEUE_MESSAGE: &str = "OneUptime AI is turned off for this project (Enable AI, under Project Settings \u{2192} AI \u{2192} AI Features), so this command was not sent to its agent. Turn Enable AI on to let OneUptime AI run commands again.";

async fn assert_project_ai_enabled_and_quota(
    pool: &PgPool,
    project_id: Uuid,
    ai_run_id: Option<Uuid>,
) -> Result<(), String> {
    assert_project_ai_enabled_and_quota_counting(pool, project_id, ai_run_id, 0).await
}

/// The same, with `also` commands of the run that left no job (its live cloud reads).
async fn assert_project_ai_enabled_and_quota_counting(
    pool: &PgPool,
    project_id: Uuid,
    ai_run_id: Option<Uuid>,
    also: i64,
) -> Result<(), String> {
    let enabled: Option<bool> = sqlx::query_scalar(
        r#"SELECT COALESCE("enableAi", TRUE) FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("failed to verify project AI kill switch: {e}"))?;
    if enabled != Some(true) {
        return Err(AI_COMMANDS_OFF_ENQUEUE_MESSAGE.to_string());
    }
    if let Some(run_id) = ai_run_id {
        let count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "RunnerJob" WHERE "aiRunId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .fetch_one(pool)
        .await
        .map_err(|e| format!("failed to check AI command quota: {e}"))?;
        if count + also >= 25 {
            return Err("AI run command quota exceeded (max 25 commands per run).".to_string());
        }
    }
    Ok(())
}

/// Enqueues a real `"RunnerJob"` in PostgreSQL targeting a connected `"KubernetesAiAgent"`,
/// enforcing the project AI kill switch, per-run quota, kubectl read/write policy, the
/// cluster's own AI settings (`command_switches`), and 2-minute `claimDeadlineAt` (`#14463`
/// Finding 3).
pub async fn enqueue_kubectl_job(
    pool: &PgPool,
    req: EnqueueKubectlJobRequest,
) -> Result<EnqueuedAgentJob, String> {
    assert_project_ai_enabled_and_quota(pool, req.project_id, req.ai_run_id).await?;
    let (program, args) = validate_kubectl_command(&req.command, req.allow_writes)?;
    let switch = command_switches::needed(pool, req.project_id, &req.origin, req.ai_run_id).await?;
    command_switches::check_cluster(pool, req.project_id, req.cluster_id, switch).await?;
    let now = Utc::now();
    let alive_cutoff = now - ChronoDuration::minutes(5);

    let agent_row = sqlx::query(
        r#"SELECT a."_id", c."clusterIdentifier"
           FROM "KubernetesAiAgent" a
           INNER JOIN "KubernetesCluster" c
             ON c."_id" = a."kubernetesClusterId" AND c."deletedAt" IS NULL
           WHERE a."projectId" = $1
             AND a."kubernetesClusterId" = $2
             AND a."deletedAt" IS NULL
             AND a."connectionStatus" = 'connected'
             AND (a."lastAliveAt" IS NULL OR a."lastAliveAt" >= $3)
           ORDER BY a."lastAliveAt" DESC NULLS LAST
           LIMIT 1"#,
    )
    .bind(req.project_id)
    .bind(req.cluster_id)
    .bind(alive_cutoff)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("failed to look up Kubernetes AI agent: {e}"))?;

    let Some(agent_row) = agent_row else {
        return Err(
            "No connected Kubernetes AI Agent is currently online for this cluster.".to_string(),
        );
    };
    let agent_id: Uuid = agent_row
        .try_get("_id")
        .map_err(|e| format!("failed to read KubernetesAiAgent._id: {e}"))?;
    let cluster_identifier: String = agent_row
        .try_get("clusterIdentifier")
        .map_err(|e| format!("failed to read clusterIdentifier: {e}"))?;

    let job_id = Uuid::new_v4();
    let claim_deadline_at = now + ChronoDuration::seconds(AI_RUNNER_JOB_CLAIM_DEADLINE_SECS);
    let timeout_ms = req
        .timeout_in_ms
        .unwrap_or(DEFAULT_AI_COMMAND_TIMEOUT_MS)
        .clamp(1_000, MAX_AI_COMMAND_TIMEOUT_MS);
    let payload = json!({
        "clusterId": req.cluster_id.to_string(),
        "clusterIdentifier": cluster_identifier,
        "program": program,
        "args": args,
        "command": req.command,
        "tier": req.tier,
    });

    let step_id = format!("ai-kubectl-{job_id}");
    sqlx::query(
        r#"INSERT INTO "RunnerJob" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "stepId", "runsOnGlobalRunner",
               "status", "stepType", "origin", "script", "payload",
               "timeoutInMs", "claimDeadlineAt",
               "aiRunId", "autoRemediationSuggestionId",
               "kubernetesClusterId", "targetKubernetesAiAgentId"
           )
           VALUES (
               $1, $2, $2, 1, $3,
               $13, FALSE,
               'Pending', 'Kubectl', $4, $5, $6,
               $7, $8,
               $9, $10,
               $11, $12
           )"#,
    )
    .bind(job_id)
    .bind(now)
    .bind(req.project_id)
    .bind(&req.origin)
    .bind(&req.command)
    .bind(&payload)
    .bind(i32::try_from(timeout_ms).unwrap_or(60_000))
    .bind(claim_deadline_at)
    .bind(req.ai_run_id)
    .bind(req.suggestion_id)
    .bind(req.cluster_id)
    .bind(agent_id)
    .bind(&step_id)
    .execute(pool)
    .await
    .map_err(|e| format!("failed to insert Kubernetes RunnerJob: {e}"))?;

    Ok(EnqueuedAgentJob {
        job_id,
        target_agent_id: agent_id,
        claim_deadline_at,
    })
}

/// A resource command as it is queued: the policy's tier, and the argv the agent runs.
#[derive(Debug, Clone, PartialEq, Eq)]
struct JudgedResourceCommand {
    tier: String,
    /// The policy's program and arguments, the form its own grammar writes (a cloud command's
    /// canonical words): what the job carries, so the agent reads exactly what was judged.
    argv: Option<(String, Vec<String>, String)>,
}

/// The tier a resource command is queued with, judged as the resource's agent will judge it
/// (Node's chokepoint: `InfrastructureInvestigationToolkit` and `ResourceCommandJobRunner` asked
/// `ResourceCommandPolicy` before a job was queued, and the agent asks it again): a command its
/// policy denies, or one that would change something when the request may only read, is never
/// queued, and the tier is the policy's, never the caller's. A type whose policy the agent alone
/// carries (`has_tool_policy` false) is left to the agent. Like Node's job payload
/// (`RunnerJobService`: `program: policy.program, args: policy.args`), the job carries the argv
/// as the policy read it.
fn judge_resource_command(
    resource_type: &str,
    command: &str,
    requested_tier: &str,
    allow_writes: bool,
) -> Result<JudgedResourceCommand, String> {
    let Some(resource_type) = ou_resource_policy::AiResourceType::parse(resource_type)
        .filter(|resource_type| ou_resource_policy::has_tool_policy(*resource_type))
    else {
        return Ok(JudgedResourceCommand {
            tier: requested_tier.to_string(),
            argv: None,
        });
    };
    let policy = ou_resource_policy::evaluate_command(resource_type, command);
    let noun = resource_type.info().sentence_name;
    if policy.tier == ou_resource_policy::ResourceCommandTier::Denied {
        return Err(format!(
            "Refused by the {noun} command policy: {}. Nothing was run.",
            policy.reason
        ));
    }
    if !allow_writes && policy.tier != ou_resource_policy::ResourceCommandTier::Read {
        return Err(format!(
            "\"{}\" would change this {noun} ({}) and this is a read-only investigation, so it was NOT run. If a change is the fix, put it in your Suggested next steps for a human.",
            policy.display_command,
            policy.tier.as_str()
        ));
    }
    Ok(JudgedResourceCommand {
        tier: policy.tier.as_str().to_string(),
        argv: Some((policy.program, policy.args, policy.display_command)),
    })
}

/// Enqueues a real `"RunnerJob"` in PostgreSQL targeting a connected `"ResourceAiAgent"`,
/// enforcing the project AI kill switch, per-run quota, command token policy, the resource's
/// own AI settings (`command_switches`), and 2-minute `claimDeadlineAt` (`#14463` Finding 3).
pub async fn enqueue_resource_command_job(
    pool: &PgPool,
    req: EnqueueResourceCommandJobRequest,
) -> Result<EnqueuedAgentJob, String> {
    assert_project_ai_enabled_and_quota(pool, req.project_id, req.ai_run_id).await?;
    let tokens = validate_command_tokens(&req.command)?;
    let program = tokens[0].clone();
    let args = tokens[1..].to_vec();
    let now = Utc::now();
    let alive_cutoff = now - ChronoDuration::minutes(5);

    let agent_row = sqlx::query(
        r#"SELECT "_id", "resourceType", "resourceIdentifier"
           FROM "ResourceAiAgent"
           WHERE "projectId" = $1
             AND "resourceId" = $2
             AND ($3 = '' OR LOWER("resourceType") = LOWER($3))
             AND "deletedAt" IS NULL
             AND "connectionStatus" = 'connected'
             AND ("lastAliveAt" IS NULL OR "lastAliveAt" >= $4)
           ORDER BY "lastAliveAt" DESC NULLS LAST
           LIMIT 1"#,
    )
    .bind(req.project_id)
    .bind(req.resource_id)
    .bind(&req.resource_type)
    .bind(alive_cutoff)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("failed to look up Resource AI agent: {e}"))?;

    let Some(agent_row) = agent_row else {
        return Err(
            "No connected Resource AI Agent is currently online for this resource.".to_string(),
        );
    };
    let agent_id: Uuid = agent_row
        .try_get("_id")
        .map_err(|e| format!("failed to read ResourceAiAgent._id: {e}"))?;
    let resolved_type: String = agent_row
        .try_get("resourceType")
        .map_err(|e| format!("failed to read resourceType: {e}"))?;
    let resource_identifier: Option<String> = agent_row
        .try_get("resourceIdentifier")
        .map_err(|e| format!("failed to read resourceIdentifier: {e}"))?;
    let switch = command_switches::needed(pool, req.project_id, &req.origin, req.ai_run_id).await?;
    command_switches::check_resource(
        pool,
        req.project_id,
        &resolved_type,
        req.resource_id,
        switch,
    )
    .await?;
    let judged = judge_resource_command(&resolved_type, &req.command, &req.tier, req.allow_writes)?;
    let tier = judged.tier;
    let (program, args, command) = judged
        .argv
        .unwrap_or_else(|| (program, args, req.command.clone()));

    let job_id = Uuid::new_v4();
    let claim_deadline_at = now + ChronoDuration::seconds(AI_RUNNER_JOB_CLAIM_DEADLINE_SECS);
    let timeout_ms = req
        .timeout_in_ms
        .unwrap_or(DEFAULT_AI_COMMAND_TIMEOUT_MS)
        .clamp(1_000, MAX_AI_COMMAND_TIMEOUT_MS);
    let payload = json!({
        "resourceType": resolved_type,
        "resourceId": req.resource_id.to_string(),
        "resourceIdentifier": resource_identifier.unwrap_or_default(),
        "program": program,
        "args": args,
        "command": command,
        "tier": tier,
    });

    let step_id = format!("ai-resource-{job_id}");
    sqlx::query(
        r#"INSERT INTO "RunnerJob" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "stepId", "runsOnGlobalRunner",
               "status", "stepType", "origin", "script", "payload",
               "timeoutInMs", "claimDeadlineAt",
               "aiRunId", "autoRemediationSuggestionId",
               "resourceType", "resourceId", "targetResourceAiAgentId"
           )
           VALUES (
               $1, $2, $2, 1, $3,
               $14, FALSE,
               'Pending', 'ResourceCommand', $4, $5, $6,
               $7, $8,
               $9, $10,
               $11, $12, $13
           )"#,
    )
    .bind(job_id)
    .bind(now)
    .bind(req.project_id)
    .bind(&req.origin)
    .bind(&req.command)
    .bind(&payload)
    .bind(i32::try_from(timeout_ms).unwrap_or(60_000))
    .bind(claim_deadline_at)
    .bind(req.ai_run_id)
    .bind(req.suggestion_id)
    .bind(&resolved_type)
    .bind(req.resource_id)
    .bind(agent_id)
    .bind(&step_id)
    .execute(pool)
    .await
    .map_err(|e| format!("failed to insert Resource RunnerJob: {e}"))?;

    Ok(EnqueuedAgentJob {
        job_id,
        target_agent_id: agent_id,
        claim_deadline_at,
    })
}

/// Tests whether a Kubernetes cluster or infrastructure resource has a live connected AI agent
/// ready to execute commands (exposed for `ou-domain-core` live clients / test-connection API).
pub async fn test_resource_ai_access(
    pool: &PgPool,
    project_id: Uuid,
    resource_type: &str,
    resource_id: Uuid,
) -> Result<ResourceAiAccessTestResult, String> {
    let alive_cutoff = Utc::now() - ChronoDuration::minutes(5);
    if resource_type.eq_ignore_ascii_case("KubernetesCluster") {
        let row = sqlx::query(
            r#"SELECT "_id", "agentVersion", "connectionStatus", "lastAliveAt"
               FROM "KubernetesAiAgent"
               WHERE "projectId" = $1 AND "kubernetesClusterId" = $2 AND "deletedAt" IS NULL
               ORDER BY "lastAliveAt" DESC NULLS LAST
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(resource_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| format!("failed to check Kubernetes AI agent: {e}"))?;
        let Some(row) = row else {
            return Ok(ResourceAiAccessTestResult {
                reachable: false,
                agent_id: None,
                agent_version: None,
                message: "No Kubernetes AI Agent is registered for this cluster.".to_string(),
            });
        };
        let id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
        let ver: Option<String> = row.try_get("agentVersion").map_err(|e| e.to_string())?;
        let status: String = row.try_get("connectionStatus").map_err(|e| e.to_string())?;
        let last_alive: Option<chrono::DateTime<Utc>> =
            row.try_get("lastAliveAt").map_err(|e| e.to_string())?;
        let online = status == "connected" && last_alive.is_some_and(|t| t >= alive_cutoff);
        return Ok(ResourceAiAccessTestResult {
            reachable: online,
            agent_id: Some(id),
            agent_version: ver,
            message: if online {
                "Kubernetes AI Agent is connected and reachable.".to_string()
            } else {
                "Kubernetes AI Agent is registered but currently offline.".to_string()
            },
        });
    }

    let row = sqlx::query(
        r#"SELECT "_id", "agentVersion", "connectionStatus", "lastAliveAt"
           FROM "ResourceAiAgent"
           WHERE "projectId" = $1
             AND "resourceId" = $2
             AND ($3 = '' OR LOWER("resourceType") = LOWER($3))
             AND "deletedAt" IS NULL
           ORDER BY "lastAliveAt" DESC NULLS LAST
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(resource_id)
    .bind(resource_type)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("failed to check Resource AI agent: {e}"))?;
    let Some(row) = row else {
        return Ok(ResourceAiAccessTestResult {
            reachable: false,
            agent_id: None,
            agent_version: None,
            message: format!(
                "No Resource AI Agent is registered for {resource_type} {resource_id}."
            ),
        });
    };
    let id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
    let ver: Option<String> = row.try_get("agentVersion").map_err(|e| e.to_string())?;
    let status: String = row.try_get("connectionStatus").map_err(|e| e.to_string())?;
    let last_alive: Option<chrono::DateTime<Utc>> =
        row.try_get("lastAliveAt").map_err(|e| e.to_string())?;
    let online = status == "connected" && last_alive.is_some_and(|t| t >= alive_cutoff);
    Ok(ResourceAiAccessTestResult {
        reachable: online,
        agent_id: Some(id),
        agent_version: ver,
        message: if online {
            format!("Resource AI Agent for {resource_type} is connected and reachable.")
        } else {
            format!("Resource AI Agent for {resource_type} is registered but currently offline.")
        },
    })
}

// ============================================================================
// Live PostgreSQL + ClickHouse Tool Executor
// ============================================================================

/// Caller permission & scoping context passed into [`PgClickHouseToolExecutor`].
#[derive(Debug, Clone)]
pub struct ToolCallerContext {
    /// Scoped project UUID.
    pub project_id: Uuid,
    /// Optional signed-in user UUID (absent for autonomous runs).
    pub user_id: Option<Uuid>,
    /// Optional active `AIRun` UUID for run-only tools (`run_kubectl`, `run_infrastructure_command`).
    pub ai_run_id: Option<Uuid>,
    /// Whether mutating tools may execute (`false` in autonomous investigations).
    pub allow_mutations: bool,
    /// Optional user-permitted label IDs (empty = unrestricted in project).
    pub allowed_label_ids: Vec<Uuid>,
    /// The incident or alert a run reports on, when everyone who may read it reads the report:
    /// the other private incidents and alerts of the project are then left out.
    pub shared_report_of: Option<Uuid>,
}

/// What the tools that set things up create records with (Node's toolbox created them through
/// each model's service): the app's own service, so every hook of a create runs, as `props` -
/// the person the tool acts for, or the AI run.
#[derive(Clone)]
pub struct ToolRecordWriter {
    /// The app's service, its create hooks registered.
    pub service: Arc<ou_db_pg::PgService>,
    /// Who creates: the person, or the run pinned to the project.
    pub props: ou_db_pg::InteractionProps,
}

/// The service is the app's and the props a person's: only who creates is printed.
impl std::fmt::Debug for ToolRecordWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolRecordWriter")
            .field("user_id", &self.props.user_id)
            .field("tenant_id", &self.props.tenant_id)
            .finish_non_exhaustive()
    }
}

/// What a tool that sets something up answers on a server that gave it nothing to create with.
pub const TOOL_CREATES_NOT_WIRED_MESSAGE: &str =
    "OneUptime AI cannot create records here: this tool was given no service to create them through.";

/// Real production [`ObservabilityToolExecutor`] executing all 113 OneUptime AI tools
/// against PostgreSQL, ClickHouse, and AI agent `RunnerJob` queues with a 45-second
/// per-tool timeout (`#14463` Finding 4).
#[derive(Debug, Clone)]
pub struct PgClickHouseToolExecutor {
    pool: PgPool,
    clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
    caller: ToolCallerContext,
    timeout: Duration,
    /// What the tools that set things up create records with.
    writer: Option<ToolRecordWriter>,
    /// The resources whose telemetry the person the tools run for may read, by telemetry
    /// table; none for a run that reads the whole project's.
    telemetry_scopes: Option<BTreeMap<String, TelemetryScope>>,
    /// What reads a cloud account live, when not the one the server installed.
    cloud_live_reader: Option<Arc<dyn crate::cloud_live_read::CloudLiveReader>>,
    /// What reads the incidents domain (Setup Health), when not the one the server installed.
    incidents_tool_reader: Option<Arc<dyn crate::incidents_tool_reads::IncidentsToolReader>>,
    /// What reads connected code repositories, when not the ones the server installed.
    code_readers: Option<Arc<crate::code_task::RepositoryReaders>>,
    /// When executing on behalf of a viewer, authorizes parent infrastructure resource lookups
    /// through `PgService` under the viewer's `InteractionProps`.
    viewer_resource_access: Option<(Arc<ou_db_pg::PgService>, ou_db_pg::InteractionProps)>,
    /// The live reads this run made: commands of its own, counted against its quota.
    live_reads: Arc<std::sync::atomic::AtomicI64>,
    /// Whether the spans of the company AI tools' services (their people's chats with Claude
    /// Enterprise or Microsoft 365 Copilot) are read too: only for someone who may read them,
    /// a project's owners and admins (`LlmConversationPrivacy`). Left out otherwise, and always
    /// for a run as OneUptime, whose findings others read (`restrictSystemScope`).
    reads_company_ai_chats: bool,
    /// Relays on-call policy runs created by `page_on_call_policy` into the record's feed.
    run_feed: OnCallRunFeedRelay,
}

/// Why a read of spans is not run: which services' chats it must leave out could not be read,
/// and a read that cannot leave them out reads nothing (Node's lookup fails closed).
pub const COMPANY_AI_CHATS_NOT_LEFT_OUT_MESSAGE: &str =
    "These spans could not be read without the company AI tools' chats, so nothing was read.";

/// The only telemetry table the company AI tools' chats are kept in.
const SPANS_TABLE: &str = "SpanItemV3";

/// Why a telemetry query held to someone's resources is not run: it reads a table whose scope
/// was not worked out, or is not of the shape the scope is written into.
pub const TELEMETRY_NOT_HELD_MESSAGE: &str =
    "This telemetry could not be read only from the resources you may read, so nothing was read.";

impl PgClickHouseToolExecutor {
    /// Creates a live executor backed by PostgreSQL and an optional ClickHouse query client.
    pub fn new(
        pool: PgPool,
        clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
        caller: ToolCallerContext,
    ) -> Self {
        Self {
            pool,
            clickhouse,
            caller,
            timeout: TOOL_EXECUTION_TIMEOUT,
            writer: None,
            telemetry_scopes: None,
            cloud_live_reader: None,
            incidents_tool_reader: None,
            code_readers: None,
            viewer_resource_access: None,
            live_reads: Arc::default(),
            reads_company_ai_chats: false,
            run_feed: OnCallRunFeedRelay::default(),
        }
    }

    /// Relays on-call policy runs created by `page_on_call_policy` into `ou-domain-incidents`'
    /// record feed (`OnCallDutyPolicyExecutionLogService.onCreateSuccess`).
    #[must_use]
    pub fn with_run_feed(mut self, run_feed: OnCallRunFeedRelay) -> Self {
        self.run_feed = run_feed;
        self
    }

    /// Reads the company AI tools' chats too: for someone who may read them
    /// ([`crate::telemetry_read_scope::reads_company_ai_chats`]).
    #[must_use]
    pub fn reading_company_ai_chats(mut self) -> Self {
        self.reads_company_ai_chats = true;
        self
    }

    /// `sql`, the project's company AI tools' services left out when it reads spans and the
    /// tools may not read those chats (`LlmConversationPrivacy`): beside the project's
    /// condition, as a scope goes. A read of spans of any other shape is refused.
    async fn without_company_ai_chats(&self, sql: String) -> Result<String, String> {
        if self.reads_company_ai_chats || !sql.contains(SPANS_TABLE) {
            return Ok(sql);
        }
        let refused = || COMPANY_AI_CHATS_NOT_LEFT_OUT_MESSAGE.to_string();
        let project = format!("projectId = '{}'", self.caller.project_id);
        if ch_table_of(&sql).as_deref() != Some(SPANS_TABLE)
            || sql.matches(project.as_str()).count() != 1
        {
            return Err(refused());
        }
        let restricted =
            crate::insight_scan::restricted_service_ids(&self.pool, self.caller.project_id)
                .await
                .map_err(|error| {
                    tracing::warn!(%error, "the company AI tools' services were not read");
                    refused()
                })?;
        if restricted.is_empty() {
            return Ok(sql);
        }
        let mut left_out: Vec<String> = restricted
            .iter()
            .map(|id| format!("'{}'", ch_escape(&id.to_lowercase())))
            .collect();
        left_out.sort();
        Ok(sql.replacen(
            project.as_str(),
            &format!(
                "{project} AND primaryEntityId NOT IN ({})",
                left_out.join(", ")
            ),
            1,
        ))
    }

    /// Reads telemetry only from the resources `scopes` lets the person the tools run for read,
    /// table by table (Node's `ToolArgs.scopeServiceIds`): a query of a table `scopes` does not
    /// name is not run.
    #[must_use]
    pub fn with_telemetry_scopes(mut self, scopes: BTreeMap<String, TelemetryScope>) -> Self {
        self.telemetry_scopes = Some(scopes);
        self
    }

    /// `sql`, held to the resources whose telemetry the tools may read: its table's scope goes
    /// beside its project's condition, the one place every telemetry query names its project.
    /// A query whose table has no scope, or that is not of that shape, is refused.
    fn scoped_ch_sql(&self, sql: &str) -> Result<String, String> {
        let Some(scopes) = &self.telemetry_scopes else {
            return Ok(sql.to_string());
        };
        let not_held = || TELEMETRY_NOT_HELD_MESSAGE.to_string();
        let table = ch_table_of(sql).ok_or_else(not_held)?;
        let scope = scopes.get(&table).ok_or_else(not_held)?;
        if scope.is_project_wide() {
            return Ok(sql.to_string());
        }
        let project = format!("projectId = '{}'", self.caller.project_id);
        if sql.matches(project.as_str()).count() != 1 {
            return Err(not_held());
        }
        let mut held = vec![project.clone()];
        held.extend(scope.conditions());
        Ok(sql.replacen(project.as_str(), &held.join(" AND "), 1))
    }

    /// Reads cloud accounts live through `reader` rather than the server's.
    #[must_use]
    pub fn with_cloud_live_reader(
        mut self,
        reader: Arc<dyn crate::cloud_live_read::CloudLiveReader>,
    ) -> Self {
        self.cloud_live_reader = Some(reader);
        self
    }

    /// Reads the incidents domain (Setup Health) through `reader` rather than the server's.
    #[must_use]
    pub fn with_incidents_tool_reader(
        mut self,
        reader: Arc<dyn crate::incidents_tool_reads::IncidentsToolReader>,
    ) -> Self {
        self.incidents_tool_reader = Some(reader);
        self
    }

    /// Reads connected code repositories through `readers` rather than the server's.
    #[must_use]
    pub fn with_code_readers(mut self, readers: Arc<crate::code_task::RepositoryReaders>) -> Self {
        self.code_readers = Some(readers);
        self
    }

    /// Authorizes parent infrastructure resource reads for `query_resource_telemetry` as `props`.
    #[must_use]
    pub fn with_viewer_resource_access(
        mut self,
        service: Arc<ou_db_pg::PgService>,
        props: ou_db_pg::InteractionProps,
    ) -> Self {
        self.viewer_resource_access = Some((service, props));
        self
    }

    /// Creates the records the setup tools make through the app's `service`, as `props`, so
    /// every hook of a create runs (Node created them through each model's service).
    #[must_use]
    pub fn with_record_writer(
        mut self,
        service: Arc<ou_db_pg::PgService>,
        props: ou_db_pg::InteractionProps,
    ) -> Self {
        self.writer = Some(ToolRecordWriter { service, props });
        self
    }

    /// Overrides the per-tool execution timeout (default 45 seconds).
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    async fn dispatch(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let write_set: HashSet<&str> = ALL_AI_WRITE_TOOL_NAMES.iter().copied().collect();
        if write_set.contains(tool_name) && !self.caller.allow_mutations {
            return Err(format!(
                "Tool '{tool_name}' requires interactive user approval and cannot execute in read-only mode."
            ));
        }

        match tool_name {
            // --- Core Observability PG Read Tools ---
            "lookup_context" => self.tool_lookup_context(args).await,
            "query_incidents" | "search_incidents" => self.tool_query_incidents(args).await,
            "get_incident_timeline" => self.tool_incident_timeline(args).await,
            "query_alerts" | "search_alerts" => self.tool_query_alerts(args).await,
            "get_alert_timeline" => self.tool_alert_timeline(args).await,
            "query_monitors" => self.tool_query_monitors(args).await,
            "query_slos" => self.tool_query_slos(args).await,
            "top_exceptions" => self.tool_top_exceptions(args).await,
            "query_telemetry_resources" => self.tool_query_telemetry_resources(args).await,
            "query_ai_insights" => self.tool_query_ai_insights(args).await,
            "get_ai_investigation" => self.tool_get_ai_investigation(args).await,
            "query_rum_applications" => {
                self.tool_simple_table_query(
                    "RumApplication",
                    &["_id", "name", "slug", "description"],
                    args,
                )
                .await
            }
            "query_cloud_accounts" => {
                self.tool_simple_table_query(
                    "CloudAccount",
                    &["_id", "name", "provider", "accountIdentifier"],
                    args,
                )
                .await
            }
            "query_cloud_resource" => {
                self.tool_simple_table_query(
                    "CloudResource",
                    &["_id", "name", "resourceType", "provider", "region"],
                    args,
                )
                .await
            }
            "query_scheduled_maintenance" => {
                self.tool_simple_table_query(
                    "ScheduledMaintenance",
                    &["_id", "title", "description", "startsAt", "endsAt"],
                    args,
                )
                .await
            }
            "query_on_call_policies" => {
                self.tool_simple_table_query(
                    "OnCallDutyPolicy",
                    &["_id", "name", "description"],
                    args,
                )
                .await
            }
            "get_on_call_status" => {
                self.tool_simple_table_query(
                    "OnCallDutyPolicySchedule",
                    &["_id", "name", "description"],
                    args,
                )
                .await
            }
            "query_on_call_pages" => {
                self.tool_simple_table_query(
                    "OnCallDutyPolicyExecutionLog",
                    &[
                        "_id",
                        "status",
                        "statusMessage",
                        "aiHoldOutcome",
                        "createdAt",
                    ],
                    args,
                )
                .await
            }
            "query_status_pages" => {
                self.tool_simple_table_query(
                    "StatusPage",
                    &["_id", "name", "slug", "pageTitle"],
                    args,
                )
                .await
            }
            "query_status_page_announcements" => {
                self.tool_simple_table_query(
                    "StatusPageAnnouncement",
                    &["_id", "title", "description", "showAnnouncementAt"],
                    args,
                )
                .await
            }
            "query_runbooks" => {
                self.tool_simple_table_query(
                    "Runbook",
                    &["_id", "name", "description", "isEnabled"],
                    args,
                )
                .await
            }
            "query_workflows" => {
                self.tool_simple_table_query(
                    "Workflow",
                    &["_id", "name", "description", "isEnabled"],
                    args,
                )
                .await
            }
            "query_probes" => self.tool_query_probes(args).await,
            "query_teams" => {
                self.tool_simple_table_query("Team", &["_id", "name", "description"], args)
                    .await
            }
            "who_is_told" | "get_setup_health" => self.tool_incidents_read(tool_name, args).await,
            "query_security_cases" => {
                self.tool_simple_table_query(
                    "SecurityCase",
                    &["_id", "title", "status", "severity", "createdAt"],
                    args,
                )
                .await
            }
            "query_security_playbooks" => {
                self.tool_simple_table_query(
                    "SecurityPlaybook",
                    &["_id", "name", "description", "isEnabled"],
                    args,
                )
                .await
            }
            "query_data_stores" => {
                self.tool_simple_table_query(
                    "DataStore",
                    &["_id", "name", "provider", "sensitivity", "exposure"],
                    args,
                )
                .await
            }
            "query_data_security_issues" => {
                self.tool_simple_table_query(
                    "DataSecurityIssue",
                    &["_id", "title", "status", "severity", "checkId"],
                    args,
                )
                .await
            }
            "query_data_store_access" => {
                self.tool_simple_table_query(
                    "DataStoreAccess",
                    &["_id", "principal", "principalType", "accessLevel"],
                    args,
                )
                .await
            }
            "query_data_security_proposals" => {
                self.tool_simple_table_query(
                    "DataSecurityAiProposal",
                    &["_id", "title", "status", "proposalType"],
                    args,
                )
                .await
            }
            "get_data_table_freshness" | "get_data_table_lineage" => {
                self.tool_data_observability(tool_name, args).await
            }
            "list_code_repositories" => {
                self.tool_simple_table_query(
                    "CodeRepository",
                    &[
                        "_id",
                        "name",
                        "repositoryHostedAt",
                        "organizationName",
                        "repositoryName",
                        "mainBranchName",
                    ],
                    args,
                )
                .await
            }
            "find_code_for_exception" | "search_code" | "read_code_file" => {
                self.tool_code_read(tool_name, args).await
            }
            "find_workflow_components" => self.tool_find_workflow_components(args).await,
            "check_workflow_draft" => Ok(Self::tool_check_workflow_draft(args)),
            "draft_data_security_rule" => self.tool_draft_data_security_rule(args),
            "search_docs" | "read_docs" | "find_dashboard_page" => {
                self.tool_help_navigation(tool_name, args)
            }

            // --- ClickHouse Telemetry Read Tools ---
            "search_logs" => self.tool_ch_search_logs(args).await,
            "log_histogram" => self.tool_ch_log_histogram(args).await,
            "query_metrics" => self.tool_ch_query_metrics(args).await,
            "baseline_anomaly" => self.tool_ch_baseline_anomaly(args).await,
            "query_traces" => self.tool_ch_query_traces(args).await,
            "get_trace" => self.tool_ch_get_trace(args).await,
            "recent_changes" => self.tool_recent_changes(args).await,
            "get_change_details" => self.tool_ch_get_change_details(args).await,
            "query_resource_telemetry" => self.tool_ch_resource_telemetry(args).await,
            "query_rum_web_vitals" => self.tool_ch_rum_web_vitals(args).await,
            "query_containers" => self.tool_ch_containers(args).await,
            "query_network_transceivers" => self.tool_ch_network_transceivers(args).await,
            "query_feature_flag_impact" => self.tool_ch_feature_flag_impact(args).await,
            "get_profile_hotspots" | "compare_profiles" | "get_profile_function" => {
                self.tool_ch_profiles(tool_name, args).await
            }
            "search_security_events" | "security_event_summary" | "security_entity_activity" => {
                self.tool_ch_security_events(tool_name, args).await
            }
            "lookup_threat_intel" => self.tool_ch_threat_intel(args).await,

            // --- Run-Only Tools ---
            "list_command_targets" => self.tool_list_command_targets().await,
            "run_kubectl" => self.tool_run_kubectl(args).await,
            "run_infrastructure_command" => self.tool_run_infrastructure_command(args).await,
            "roll_back_change" => self.tool_roll_back_change(args).await,
            // A run that may use the project's MCP servers has a toolkit for them
            // (`external_mcp::toolkit`), which answers these before they come here.
            "list_mcp_tools" | "call_mcp_tool" | "call_mcp_tool_with_approval" => {
                Err("No MCP server of this project can be used here.".to_string())
            }

            // --- Write / Mutation Tools (executed when allow_mutations = true) ---
            "create_incident" => self.tool_create_incident(args).await,
            "acknowledge_incident" => self.tool_transition_incident(args, true).await,
            "resolve_incident" => self.tool_transition_incident(args, false).await,
            "create_alert" => self.tool_create_alert(args).await,
            "acknowledge_alert" => self.tool_transition_alert(args, true).await,
            "resolve_alert" => self.tool_transition_alert(args, false).await,
            "create_incident_note" => self.tool_create_incident_note(args, false).await,
            "post_incident_status_update" => self.tool_create_incident_note(args, true).await,
            "create_alert_note" => self.tool_create_alert_note(args).await,
            "change_incident_severity" => self.tool_change_incident_severity(args).await,
            "start_investigation" => self.tool_start_investigation(args).await,
            "run_runbook" => self.tool_run_runbook(args).await,
            "page_on_call_policy" => self.tool_page_on_call_policy(args).await,
            "add_security_case_note" => self.tool_add_security_case_note(args).await,
            "invite_people" => {
                self.run_setup_action(&crate::setup_actions::invite::InvitePeople, args)
                    .await
            }
            "set_up_paging" => {
                self.run_setup_action(&crate::setup_actions::paging::SetUpPaging, args)
                    .await
            }
            "add_to_on_call_policy" => {
                self.run_setup_action(&crate::setup_actions::paging::AddToOnCallPolicy, args)
                    .await
            }
            "apply_setup_health_fix" => {
                self.run_setup_action(&crate::setup_actions::health_fix::ApplySetupHealthFix, args)
                    .await
            }
            "set_how_to_reach_me" => {
                self.run_setup_action(&crate::setup_actions::ladder::SetHowToReachMe, args)
                    .await
            }
            "create_workflow" => {
                self.run_setup_action(&crate::setup_actions::workflow::CreateWorkflow, args)
                    .await
            }
            "set_up_website_monitoring" => {
                self.run_setup_action(&crate::setup_actions::website::SetUpWebsiteMonitoring, args)
                    .await
            }
            "set_up_monitor" => {
                self.run_setup_action(&crate::setup_actions::monitor::SetUpMonitor, args)
                    .await
            }
            "set_up_service_monitor" => {
                self.run_setup_action(
                    &crate::setup_actions::service_monitor::SetUpServiceMonitor,
                    args,
                )
                .await
            }
            "publish_status_page" => {
                self.run_setup_action(&crate::setup_actions::status_page::PublishStatusPage, args)
                    .await
            }
            "add_monitors_to_status_page" => {
                self.run_setup_action(
                    &crate::setup_actions::status_page::AddMonitorsToStatusPage,
                    args,
                )
                .await
            }
            "set_up_slo" => {
                self.run_setup_action(&crate::setup_actions::slo::SetUpSlo, args)
                    .await
            }
            other if write_set.contains(other) => Ok(json_outcome(
                json!({
                    "status": "approval_required",
                    "tool": other,
                    "projectId": self.caller.project_id.to_string(),
                    "arguments": args,
                    "message": format!("Action '{other}' validated and ready for confirmed execution.")
                }),
                1,
            )),
            unknown => Err(format!("Unknown AI tool '{unknown}'.")),
        }
    }

    /// `lookup_context`: the project's services, its metrics' names or a signal's attribute keys,
    /// as `type` asks ([`crate::lookup_context`]).
    async fn tool_lookup_context(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        crate::lookup_context::lookup_context(
            &self.pool,
            self.clickhouse.as_deref(),
            self.caller.project_id,
            args,
        )
        .await
    }

    async fn tool_query_incidents(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 20, 100);
        let id = arg_uuid(args, "incidentId").or_else(|| arg_uuid(args, "id"));
        let search = arg_str(args, "searchText")
            .or_else(|| arg_str(args, "query"))
            .map(|s| format!("%{s}%"));
        let state_filter = arg_str(args, "state").map(|s| format!("%{s}%"));

        let rows = sqlx::query(
            r#"SELECT i."_id", i."title", i."description", i."rootCause", i."createdAt",
                      i."incidentNumberWithPrefix",
                      s."name" AS "stateName", COALESCE(s."isResolvedState", FALSE) AS "isResolved",
                      sev."name" AS "severityName"
               FROM "Incident" i
               LEFT JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId" AND s."deletedAt" IS NULL
               LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
               WHERE i."projectId" = $1
                 AND i."deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR i."_id" = $2)
                 AND ($3::text IS NULL OR i."title" ILIKE $3 OR COALESCE(i."description", '') ILIKE $3 OR COALESCE(i."rootCause", '') ILIKE $3)
                 AND ($4::text IS NULL OR s."name" ILIKE $4)
                 AND ($6::uuid IS NULL OR COALESCE(i."isPrivate", FALSE) = FALSE OR i."_id" = $6)
               ORDER BY i."createdAt" DESC
               LIMIT $5"#,
        )
        .bind(self.caller.project_id)
        .bind(id)
        .bind(&search)
        .bind(&state_filter)
        .bind(limit)
        .bind(self.caller.shared_report_of)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("query_incidents failed: {e}"))?;

        let items: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                    "incidentNumber": r.try_get::<Option<String>, _>("incidentNumberWithPrefix").ok().flatten(),
                    "title": r.try_get::<Option<String>, _>("title").ok().flatten(),
                    "description": r.try_get::<Option<String>, _>("description").ok().flatten(),
                    "rootCause": r.try_get::<Option<String>, _>("rootCause").ok().flatten(),
                    "state": r.try_get::<Option<String>, _>("stateName").ok().flatten(),
                    "isResolved": r.try_get::<bool, _>("isResolved").unwrap_or(false),
                    "severity": r.try_get::<Option<String>, _>("severityName").ok().flatten(),
                    "createdAt": r.try_get::<chrono::DateTime<Utc>, _>("createdAt").ok().map(|t| t.to_rfc3339()),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "incidents": items, "count": n }), n))
    }

    /// Refuses a private incident or alert a shared report must not tell of
    /// ([`ToolCallerContext::shared_report_of`]).
    async fn leave_out_private(&self, sql: &'static str, id: Uuid) -> Result<(), String> {
        if self
            .caller
            .shared_report_of
            .is_none_or(|subject| subject == id)
        {
            return Ok(());
        }
        let is_private: Option<bool> = sqlx::query_scalar(sql)
            .bind(id)
            .bind(self.caller.project_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|error| format!("could not read who may see that record: {error}"))?;
        if is_private == Some(true) {
            return Err("That record is private, so it is left out of this report.".to_string());
        }
        Ok(())
    }

    async fn tool_incident_timeline(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let Some(inc_id) = arg_uuid(args, "incidentId").or_else(|| arg_uuid(args, "id")) else {
            return Err("incidentId (UUID) is required.".to_string());
        };
        self.leave_out_private(r#"SELECT COALESCE("isPrivate", FALSE) FROM "Incident" WHERE "_id" = $1 AND "projectId" = $2"#, inc_id)
            .await?;
        let limit = arg_limit(args, 50, 200);
        let states = sqlx::query(
            r#"SELECT t."_id", t."createdAt", s."name" AS "stateName", t."rootCause"
               FROM "IncidentStateTimeline" t
               LEFT JOIN "IncidentState" s ON s."_id" = t."incidentStateId"
               WHERE t."projectId" = $1 AND t."incidentId" = $2 AND t."deletedAt" IS NULL
               ORDER BY t."createdAt" ASC
               LIMIT $3"#,
        )
        .bind(self.caller.project_id)
        .bind(inc_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("get_incident_timeline states failed: {e}"))?;

        let feeds = sqlx::query(
            r#"SELECT "_id", "createdAt", "incidentFeedEventType", "feedInfoInMarkdown"
               FROM "IncidentFeed"
               WHERE "projectId" = $1 AND "incidentId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC
               LIMIT $3"#,
        )
        .bind(self.caller.project_id)
        .bind(inc_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("get_incident_timeline feed failed: {e}"))?;

        let mut events = Vec::new();
        for r in &states {
            events.push(json!({
                "kind": "stateChange",
                "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                "at": r.try_get::<chrono::DateTime<Utc>, _>("createdAt").ok().map(|t| t.to_rfc3339()),
                "state": r.try_get::<Option<String>, _>("stateName").ok().flatten(),
                "rootCause": r.try_get::<Option<String>, _>("rootCause").ok().flatten(),
            }));
        }
        for r in &feeds {
            events.push(json!({
                "kind": "feed",
                "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                "at": r.try_get::<chrono::DateTime<Utc>, _>("createdAt").ok().map(|t| t.to_rfc3339()),
                "eventType": r.try_get::<Option<String>, _>("incidentFeedEventType").ok().flatten(),
                "markdown": r.try_get::<Option<String>, _>("feedInfoInMarkdown").ok().flatten(),
            }));
        }
        let n = events.len();
        Ok(json_outcome(
            json!({ "incidentId": inc_id.to_string(), "timeline": events, "count": n }),
            n,
        ))
    }

    async fn tool_query_alerts(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 20, 100);
        let id = arg_uuid(args, "alertId").or_else(|| arg_uuid(args, "id"));
        let search = arg_str(args, "searchText")
            .or_else(|| arg_str(args, "query"))
            .map(|s| format!("%{s}%"));
        let state_filter = arg_str(args, "state").map(|s| format!("%{s}%"));

        let rows = sqlx::query(
            r#"SELECT a."_id", a."title", a."description", a."rootCause", a."createdAt",
                      a."alertNumberWithPrefix", a."monitorId",
                      s."name" AS "stateName", COALESCE(s."isResolvedState", FALSE) AS "isResolved",
                      sev."name" AS "severityName"
               FROM "Alert" a
               LEFT JOIN "AlertState" s ON s."_id" = a."currentAlertStateId" AND s."deletedAt" IS NULL
               LEFT JOIN "AlertSeverity" sev ON sev."_id" = a."alertSeverityId" AND sev."deletedAt" IS NULL
               WHERE a."projectId" = $1
                 AND a."deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR a."_id" = $2)
                 AND ($3::text IS NULL OR a."title" ILIKE $3 OR COALESCE(a."description", '') ILIKE $3 OR COALESCE(a."rootCause", '') ILIKE $3)
                 AND ($4::text IS NULL OR s."name" ILIKE $4)
                 AND ($6::uuid IS NULL OR COALESCE(a."isPrivate", FALSE) = FALSE OR a."_id" = $6)
               ORDER BY a."createdAt" DESC
               LIMIT $5"#,
        )
        .bind(self.caller.project_id)
        .bind(id)
        .bind(&search)
        .bind(&state_filter)
        .bind(limit)
        .bind(self.caller.shared_report_of)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("query_alerts failed: {e}"))?;

        let items: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                    "alertNumber": r.try_get::<Option<String>, _>("alertNumberWithPrefix").ok().flatten(),
                    "title": r.try_get::<Option<String>, _>("title").ok().flatten(),
                    "description": r.try_get::<Option<String>, _>("description").ok().flatten(),
                    "rootCause": r.try_get::<Option<String>, _>("rootCause").ok().flatten(),
                    "monitorId": r.try_get::<Option<Uuid>, _>("monitorId").ok().flatten().map(|u| u.to_string()),
                    "state": r.try_get::<Option<String>, _>("stateName").ok().flatten(),
                    "isResolved": r.try_get::<bool, _>("isResolved").unwrap_or(false),
                    "severity": r.try_get::<Option<String>, _>("severityName").ok().flatten(),
                    "createdAt": r.try_get::<chrono::DateTime<Utc>, _>("createdAt").ok().map(|t| t.to_rfc3339()),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "alerts": items, "count": n }), n))
    }

    async fn tool_alert_timeline(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let Some(alert_id) = arg_uuid(args, "alertId").or_else(|| arg_uuid(args, "id")) else {
            return Err("alertId (UUID) is required.".to_string());
        };
        self.leave_out_private(r#"SELECT COALESCE("isPrivate", FALSE) FROM "Alert" WHERE "_id" = $1 AND "projectId" = $2"#, alert_id)
            .await?;
        let limit = arg_limit(args, 50, 200);
        let states = sqlx::query(
            r#"SELECT t."_id", t."createdAt", s."name" AS "stateName", t."rootCause"
               FROM "AlertStateTimeline" t
               LEFT JOIN "AlertState" s ON s."_id" = t."alertStateId"
               WHERE t."projectId" = $1 AND t."alertId" = $2 AND t."deletedAt" IS NULL
               ORDER BY t."createdAt" ASC
               LIMIT $3"#,
        )
        .bind(self.caller.project_id)
        .bind(alert_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("get_alert_timeline states failed: {e}"))?;

        let feeds = sqlx::query(
            r#"SELECT "_id", "createdAt", "alertFeedEventType", "feedInfoInMarkdown"
               FROM "AlertFeed"
               WHERE "projectId" = $1 AND "alertId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC
               LIMIT $3"#,
        )
        .bind(self.caller.project_id)
        .bind(alert_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("get_alert_timeline feed failed: {e}"))?;

        let mut events = Vec::new();
        for r in &states {
            events.push(json!({
                "kind": "stateChange",
                "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                "at": r.try_get::<chrono::DateTime<Utc>, _>("createdAt").ok().map(|t| t.to_rfc3339()),
                "state": r.try_get::<Option<String>, _>("stateName").ok().flatten(),
                "rootCause": r.try_get::<Option<String>, _>("rootCause").ok().flatten(),
            }));
        }
        for r in &feeds {
            events.push(json!({
                "kind": "feed",
                "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                "at": r.try_get::<chrono::DateTime<Utc>, _>("createdAt").ok().map(|t| t.to_rfc3339()),
                "eventType": r.try_get::<Option<String>, _>("alertFeedEventType").ok().flatten(),
                "markdown": r.try_get::<Option<String>, _>("feedInfoInMarkdown").ok().flatten(),
            }));
        }
        let n = events.len();
        Ok(json_outcome(
            json!({ "alertId": alert_id.to_string(), "timeline": events, "count": n }),
            n,
        ))
    }

    async fn tool_query_monitors(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 25, 100);
        let id = arg_uuid(args, "monitorId").or_else(|| arg_uuid(args, "id"));
        let search = arg_str(args, "nameSearch")
            .or_else(|| arg_str(args, "query"))
            .map(|s| format!("%{s}%"));
        let problems_only = args
            .get("problemsOnly")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let rows = sqlx::query(
            r#"SELECT m."_id", m."name", m."monitorType", m."isAllProbesDisconnectedFromThisMonitor",
                      ms."name" AS "statusName", COALESCE(ms."isOperationalState", TRUE) AS "isOperational"
               FROM "Monitor" m
               LEFT JOIN "MonitorStatus" ms ON ms."_id" = m."currentMonitorStatusId" AND ms."deletedAt" IS NULL
               WHERE m."projectId" = $1
                 AND m."deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR m."_id" = $2)
                 AND ($3::text IS NULL OR m."name" ILIKE $3)
                 AND ($4 = FALSE OR COALESCE(ms."isOperationalState", TRUE) = FALSE)
               ORDER BY m."name" ASC
               LIMIT $5"#,
        )
        .bind(self.caller.project_id)
        .bind(id)
        .bind(&search)
        .bind(problems_only)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("query_monitors failed: {e}"))?;

        let items: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                    "name": r.try_get::<Option<String>, _>("name").ok().flatten(),
                    "monitorType": r.try_get::<Option<String>, _>("monitorType").ok().flatten(),
                    "status": r.try_get::<Option<String>, _>("statusName").ok().flatten(),
                    "isOperational": r.try_get::<bool, _>("isOperational").unwrap_or(true),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "monitors": items, "count": n }), n))
    }

    async fn tool_query_slos(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 25, 100);
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "description", "targetPercentage", "sloStatus",
                      "currentCompliancePercentage", "remainingErrorBudgetPercentage"
               FROM "ServiceLevelObjective"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $2"#,
        )
        .bind(self.caller.project_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("query_slos failed: {e}"))?;
        let items: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                    "name": r.try_get::<Option<String>, _>("name").ok().flatten(),
                    "description": r.try_get::<Option<String>, _>("description").ok().flatten(),
                    "status": r.try_get::<Option<String>, _>("sloStatus").ok().flatten(),
                    "targetPercentage": r.try_get::<Option<f64>, _>("targetPercentage").ok().flatten(),
                    "currentCompliancePercentage": r.try_get::<Option<f64>, _>("currentCompliancePercentage").ok().flatten(),
                    "remainingErrorBudgetPercentage": r.try_get::<Option<f64>, _>("remainingErrorBudgetPercentage").ok().flatten(),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "slos": items, "count": n }), n))
    }

    async fn tool_top_exceptions(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 20, 100);
        let include_resolved = args
            .get("includeResolved")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let rows = sqlx::query(
            r#"SELECT "_id", "exceptionType", "message", "occurrenceCount",
                      "firstSeenAt", "lastSeenAt", "isResolved"
               FROM "TelemetryException"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND ($2 = TRUE OR COALESCE("isResolved", FALSE) = FALSE)
               ORDER BY "occurrenceCount" DESC NULLS LAST, "lastSeenAt" DESC NULLS LAST
               LIMIT $3"#,
        )
        .bind(self.caller.project_id)
        .bind(include_resolved)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("top_exceptions failed: {e}"))?;

        let items: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                    "exceptionType": r.try_get::<Option<String>, _>("exceptionType").ok().flatten(),
                    "message": r.try_get::<Option<String>, _>("message").ok().flatten(),
                    "occurrenceCount": r.try_get::<Option<i64>, _>("occurrenceCount").ok().flatten(),
                    "isResolved": r.try_get::<Option<bool>, _>("isResolved").ok().flatten(),
                    "lastSeenAt": r.try_get::<Option<chrono::DateTime<Utc>>, _>("lastSeenAt").ok().flatten().map(|t| t.to_rfc3339()),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "exceptions": items, "count": n }), n))
    }

    async fn tool_query_telemetry_resources(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 25, 100);
        let resource_type = arg_str(args, "resourceType").unwrap_or("");
        let tables: &[(&str, &str)] = &[
            ("Host", "Host"),
            ("KubernetesCluster", "KubernetesCluster"),
            ("DockerHost", "DockerHost"),
            ("PodmanHost", "PodmanHost"),
            ("DockerSwarmCluster", "DockerSwarmCluster"),
            ("ProxmoxCluster", "ProxmoxCluster"),
            ("VMwareVCenter", "VMwareVCenter"),
            ("CephCluster", "CephCluster"),
            ("OpenStackCloud", "OpenStackCloud"),
            ("XcpNgPool", "XcpNgPool"),
            ("DatabaseServer", "DatabaseServer"),
            ("CloudResource", "CloudResource"),
            ("NetworkDevice", "NetworkDevice"),
            ("StorageArray", "StorageArray"),
            ("ServerlessFunction", "ServerlessFunction"),
            ("IoTFleet", "IoTFleet"),
        ];
        let mut results = Vec::new();
        for &(kind, table) in tables {
            if !resource_type.is_empty() && !kind.eq_ignore_ascii_case(resource_type) {
                continue;
            }
            let sql = format!(
                r#"SELECT "_id", "name" FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt" DESC LIMIT $2"#
            );
            if let Ok(rows) = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(self.caller.project_id)
                .bind(limit)
                .fetch_all(&self.pool)
                .await
            {
                for r in rows {
                    results.push(json!({
                        "resourceType": kind,
                        "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                        "name": r.try_get::<Option<String>, _>("name").ok().flatten(),
                    }));
                }
            }
        }
        let n = results.len();
        Ok(json_outcome(json!({ "resources": results, "count": n }), n))
    }

    async fn tool_query_ai_insights(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 20, 100);
        let rows = sqlx::query(
            r#"SELECT "_id", "title", "insightType", "status", "severity", "summary", "createdAt"
               FROM "AIInsight"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $2"#,
        )
        .bind(self.caller.project_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("query_ai_insights failed: {e}"))?;
        let items: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                    "title": r.try_get::<Option<String>, _>("title").ok().flatten(),
                    "insightType": r.try_get::<Option<String>, _>("insightType").ok().flatten(),
                    "status": r.try_get::<Option<String>, _>("status").ok().flatten(),
                    "severity": r.try_get::<Option<String>, _>("severity").ok().flatten(),
                    "summary": r.try_get::<Option<String>, _>("summary").ok().flatten(),
                    "createdAt": r.try_get::<chrono::DateTime<Utc>, _>("createdAt").ok().map(|t| t.to_rfc3339()),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "insights": items, "count": n }), n))
    }

    async fn tool_get_ai_investigation(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let inv_id = arg_uuid(args, "investigationId").or_else(|| arg_uuid(args, "id"));
        let inc_id = arg_uuid(args, "incidentId");
        let alert_id = arg_uuid(args, "alertId");
        let row = sqlx::query(
            r#"SELECT "_id", "status", "analysisTldr", "errorMessage", "humanVerdict",
                      "startedAt", "completedAt", "createdAt"
               FROM "AIRun"
               WHERE "projectId" = $1
                 AND "runType" = 'Investigation'
                 AND "deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR "_id" = $2)
                 AND ($3::uuid IS NULL OR "triggeredByIncidentId" = $3)
                 AND ($4::uuid IS NULL OR "triggeredByAlertId" = $4)
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .bind(self.caller.project_id)
        .bind(inv_id)
        .bind(inc_id)
        .bind(alert_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("get_ai_investigation failed: {e}"))?;

        let Some(r) = row else {
            return Ok(json_outcome(json!({ "investigation": null }), 0));
        };
        let run_id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let events = sqlx::query(
            r#"SELECT "eventType", "toolName", "resultSummary", "contentPayload", "createdAt"
               FROM "AIRunEvent"
               WHERE "aiRunId" = $1 AND "deletedAt" IS NULL
               ORDER BY "sequence" ASC, "createdAt" ASC
               LIMIT 50"#,
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let ev_json: Vec<Value> = events
            .iter()
            .map(|e| {
                json!({
                    "eventType": e.try_get::<Option<String>, _>("eventType").ok().flatten(),
                    "toolName": e.try_get::<Option<String>, _>("toolName").ok().flatten(),
                    "resultSummary": e.try_get::<Option<Value>, _>("resultSummary").ok().flatten(),
                    "contentPayload": e.try_get::<Option<Value>, _>("contentPayload").ok().flatten(),
                })
            })
            .collect();
        Ok(json_outcome(
            json!({
                "investigation": {
                    "id": run_id.to_string(),
                    "status": r.try_get::<Option<String>, _>("status").ok().flatten(),
                    "analysisTldr": r.try_get::<Option<String>, _>("analysisTldr").ok().flatten(),
                    "errorMessage": r.try_get::<Option<String>, _>("errorMessage").ok().flatten(),
                    "humanVerdict": r.try_get::<Option<String>, _>("humanVerdict").ok().flatten(),
                    "events": ev_json,
                }
            }),
            1,
        ))
    }

    async fn tool_simple_table_query(
        &self,
        table: &str,
        columns: &[&str],
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 25, 100);
        let col_sql: Vec<String> = columns
            .iter()
            .map(|c| format!(r#""{c}"::text AS "{c}""#))
            .collect();
        let sql = format!(
            r#"SELECT {} FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt" DESC LIMIT $2"#,
            col_sql.join(", ")
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(self.caller.project_id)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("query on {table} failed: {e}"))?;

        let items: Vec<Value> = rows
            .iter()
            .map(|r| {
                let mut obj = Map::new();
                for &c in columns {
                    let val = r.try_get::<Option<String>, _>(c).ok().flatten();
                    let key = if c == "_id" { "id" } else { c };
                    obj.insert(
                        key.to_string(),
                        val.map(Value::String).unwrap_or(Value::Null),
                    );
                }
                Value::Object(obj)
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "rows": items, "count": n }), n))
    }

    async fn tool_query_probes(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 25, 100);
        let include_global = args
            .get("includeGlobalProbes")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "connectionStatus", "probeVersion", "isGlobalProbe", "lastAlive"
               FROM "Probe"
               WHERE "deletedAt" IS NULL
                 AND ("projectId" = $1 OR ($2 = TRUE AND "isGlobalProbe" = TRUE))
               ORDER BY "name" ASC
               LIMIT $3"#,
        )
        .bind(self.caller.project_id)
        .bind(include_global)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("query_probes failed: {e}"))?;
        let items: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                    "name": r.try_get::<Option<String>, _>("name").ok().flatten(),
                    "connectionStatus": r.try_get::<Option<String>, _>("connectionStatus").ok().flatten(),
                    "probeVersion": r.try_get::<Option<String>, _>("probeVersion").ok().flatten(),
                    "isGlobalProbe": r.try_get::<Option<bool>, _>("isGlobalProbe").ok().flatten(),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "probes": items, "count": n }), n))
    }

    /// `who_is_told` and `get_setup_health`: who a monitor tells when it goes down, and the
    /// project's Setup Health, as OneUptime reads them for the run
    /// ([`crate::incidents_tool_reads`]).
    async fn tool_incidents_read(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let props = crate::incidents_tool_reads::props_of_oneuptime(self.caller.project_id);
        crate::incidents_tool_reads::run(
            self.incidents_tool_reader.clone(),
            self.caller.project_id,
            &props,
            tool_name,
            args,
        )
        .await
        .unwrap_or_else(|| Err(crate::incidents_tool_reads::NOT_READ_HERE.to_string()))
    }

    async fn tool_data_observability(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let table_query = arg_str(args, "table").unwrap_or("");
        let pattern = format!("%{table_query}%");
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "qualifiedName", "assetType", "lastUpdatedAt"
               FROM "DataAsset"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND ("name" ILIKE $2 OR COALESCE("qualifiedName", '') ILIKE $2)
               LIMIT 20"#,
        )
        .bind(self.caller.project_id)
        .bind(&pattern)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let assets: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                    "name": r.try_get::<Option<String>, _>("name").ok().flatten(),
                    "qualifiedName": r.try_get::<Option<String>, _>("qualifiedName").ok().flatten(),
                    "assetType": r.try_get::<Option<String>, _>("assetType").ok().flatten(),
                    "lastUpdatedAt": r.try_get::<Option<chrono::DateTime<Utc>>, _>("lastUpdatedAt").ok().flatten().map(|t| t.to_rfc3339()),
                })
            })
            .collect();
        let n = assets.len();
        Ok(json_outcome(
            json!({ "tool": tool_name, "table": table_query, "assets": assets, "count": n }),
            n,
        ))
    }

    /// `find_code_for_exception`, `search_code`, and `read_code_file`, reading connected code
    /// repositories as OneUptime for the run ([`crate::code_reads`]).
    async fn tool_code_read(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let props = crate::incidents_tool_reads::props_of_oneuptime(self.caller.project_id);
        let map = args.as_object().cloned().unwrap_or_default();
        crate::code_reads::run(
            self.code_readers.clone(),
            self.caller.project_id,
            &props,
            tool_name,
            &map,
        )
        .await
        .unwrap_or_else(|| Err(crate::code_reads::NO_CODE_READERS_MESSAGE.to_string()))
    }

    /// What a workflow can be made of (`crate::setup_actions::workflow`): the project's custom
    /// fields are read as the writer's props, and left out with no writer.
    async fn tool_find_workflow_components(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let ctx = self.writer_context();
        let arguments = args.as_object().cloned().unwrap_or_default();
        let read =
            crate::setup_actions::workflow::find_workflow_components(&arguments, ctx.as_ref())
                .await?;
        Ok(ToolExecutionOutcome {
            success: true,
            text: read.text,
            row_count: Some(read.row_count),
            error_message: None,
        })
    }

    /// Whether a draft can be saved, and what the Builder would say of it
    /// (`crate::setup_actions::workflow`). It changes nothing.
    fn tool_check_workflow_draft(args: &Value) -> ToolExecutionOutcome {
        let arguments = args.as_object().cloned().unwrap_or_default();
        let read = crate::setup_actions::workflow::check_workflow_draft_text(&arguments);
        ToolExecutionOutcome {
            success: true,
            text: read.text,
            row_count: Some(read.row_count),
            error_message: None,
        }
    }

    fn tool_draft_data_security_rule(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let sentence = arg_str(args, "sentence").unwrap_or("");
        let kind = if sentence.to_ascii_lowercase().contains("region")
            || sentence.to_ascii_lowercase().contains("eu")
        {
            "residency"
        } else if sentence.to_ascii_lowercase().contains("owner") {
            "owner"
        } else {
            "label"
        };
        Ok(json_outcome(
            json!({
                "draft": {
                    "kind": kind,
                    "sentence": sentence,
                    "name": format!("Draft {kind} rule"),
                }
            }),
            1,
        ))
    }

    fn tool_help_navigation(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let query = arg_str(args, "query")
            .or_else(|| arg_str(args, "page"))
            .or_else(|| arg_str(args, "place"))
            .unwrap_or("");
        let pages = [
            ("incidents", "/dashboard/{projectId}/incidents", "Incidents"),
            ("alerts", "/dashboard/{projectId}/alerts", "Alerts"),
            ("monitors", "/dashboard/{projectId}/monitors", "Monitors"),
            ("logs", "/dashboard/{projectId}/logs", "Logs"),
            ("traces", "/dashboard/{projectId}/traces", "Traces"),
            ("metrics", "/dashboard/{projectId}/metrics", "Metrics"),
            (
                "on-call",
                "/dashboard/{projectId}/on-call-duty",
                "On-Call Duty",
            ),
            (
                "status-pages",
                "/dashboard/{projectId}/status-pages",
                "Status Pages",
            ),
            ("runbooks", "/dashboard/{projectId}/runbooks", "Runbooks"),
            ("workflows", "/dashboard/{projectId}/workflows", "Workflows"),
            ("ai", "/dashboard/{projectId}/settings/ai", "AI Settings"),
        ];
        let lower = query.to_ascii_lowercase();
        let pid = self.caller.project_id.to_string();
        let matches: Vec<Value> = pages
            .iter()
            .filter(|(k, _, title)| {
                lower.is_empty()
                    || k.contains(&lower)
                    || title.to_ascii_lowercase().contains(&lower)
            })
            .map(|(k, path, title)| {
                json!({
                    "key": k,
                    "title": title,
                    "path": path.replace("{projectId}", &pid),
                })
            })
            .collect();
        let n = matches.len();
        Ok(json_outcome(
            json!({ "tool": tool_name, "query": query, "results": matches }),
            n,
        ))
    }

    // --- ClickHouse Query Tools ---

    async fn run_ch_query(&self, sql: &str) -> Result<Vec<Value>, String> {
        let Some(ch) = &self.clickhouse else {
            return Err(
                "ClickHouse query client is not configured for telemetry tool execution."
                    .to_string(),
            );
        };
        let sql = self.scoped_ch_sql(sql)?;
        let sql = self.without_company_ai_chats(sql).await?;
        ch.query_json_rows(&sql).await
    }

    async fn tool_ch_search_logs(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 50, 200);
        let (start, end) = ch_time_window(args, 60);
        let mut conds = vec![
            format!("projectId = '{}'", self.caller.project_id),
            format!("time >= parseDateTime64BestEffort('{start}')"),
            format!("time <= parseDateTime64BestEffort('{end}')"),
        ];
        if let Some(body) = arg_str(args, "bodySearchText").or_else(|| arg_str(args, "query")) {
            conds.push(format!(
                "positionCaseInsensitive(body, '{}') > 0",
                ch_escape(body)
            ));
        }
        if let Some(trace_id) = arg_str(args, "traceId") {
            conds.push(format!("traceId = '{}'", ch_escape(trace_id)));
        }
        if let Some(svc) = arg_uuid(args, "serviceId") {
            conds.push(format!("primaryEntityId = '{svc}'"));
        }
        if let Some(sevs) = args.get("severityTexts").and_then(Value::as_array) {
            let quoted: Vec<String> = sevs
                .iter()
                .filter_map(Value::as_str)
                .map(|s| format!("'{}'", ch_escape(s)))
                .collect();
            if !quoted.is_empty() {
                conds.push(format!("severityText IN ({})", quoted.join(",")));
            }
        }
        let sql = format!(
            "SELECT time, primaryEntityId AS serviceId, severityText, traceId, spanId, body FROM LogItemV3 WHERE {} ORDER BY time DESC LIMIT {limit}",
            conds.join(" AND ")
        );
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "logs": rows, "count": n }), n))
    }

    async fn tool_ch_log_histogram(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let (start, end) = ch_time_window(args, 60);
        let mut conds = vec![
            format!("projectId = '{}'", self.caller.project_id),
            format!("time >= parseDateTime64BestEffort('{start}')"),
            format!("time <= parseDateTime64BestEffort('{end}')"),
        ];
        if let Some(svc) = arg_uuid(args, "serviceId") {
            conds.push(format!("primaryEntityId = '{svc}'"));
        }
        if let Some(body) = arg_str(args, "bodySearchText") {
            conds.push(format!(
                "positionCaseInsensitive(body, '{}') > 0",
                ch_escape(body)
            ));
        }
        let sql = format!(
            "SELECT toStartOfInterval(time, INTERVAL 5 MINUTE) AS bucket, severityText, count() AS count FROM LogItemV3 WHERE {} GROUP BY bucket, severityText ORDER BY bucket ASC LIMIT 200",
            conds.join(" AND ")
        );
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "buckets": rows, "count": n }), n))
    }

    async fn tool_ch_query_metrics(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let (start, end) = ch_time_window(args, 60);
        let mut conds = vec![
            format!("projectId = '{}'", self.caller.project_id),
            format!("time >= parseDateTime64BestEffort('{start}')"),
            format!("time <= parseDateTime64BestEffort('{end}')"),
        ];
        if let Some(name) = arg_str(args, "metricName").or_else(|| arg_str(args, "query")) {
            conds.push(format!("name = '{}'", ch_escape(name)));
        }
        if let Some(svc) = arg_uuid(args, "serviceId").or_else(|| arg_uuid(args, "entityId")) {
            conds.push(format!("primaryEntityId = '{svc}'"));
        }
        let agg = match arg_str(args, "aggregationType").unwrap_or("Avg") {
            "Max" | "max" => "max(value)",
            "Min" | "min" => "min(value)",
            "Sum" | "sum" => "sum(value)",
            "Count" | "count" => "count()",
            "P95" | "p95" => "quantile(0.95)(value)",
            "P99" | "p99" => "quantile(0.99)(value)",
            _ => "avg(value)",
        };
        let sql = format!(
            "SELECT name, {agg} AS value, count() AS sampleCount FROM MetricItemV3 WHERE {} GROUP BY name ORDER BY sampleCount DESC LIMIT 50",
            conds.join(" AND ")
        );
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "metrics": rows, "count": n }), n))
    }

    async fn tool_ch_baseline_anomaly(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let metric_name = arg_str(args, "metricName").unwrap_or("");
        let (start, end) = ch_time_window(args, 60);
        let sql = format!(
            "SELECT name, avg(value) AS recentAvg, max(value) AS recentMax, count() AS samples FROM MetricItemV3 WHERE projectId = '{}' AND name = '{}' AND time >= parseDateTime64BestEffort('{start}') AND time <= parseDateTime64BestEffort('{end}') GROUP BY name LIMIT 10",
            self.caller.project_id,
            ch_escape(metric_name)
        );
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(
            json!({ "metricName": metric_name, "observations": rows, "count": n }),
            n,
        ))
    }

    async fn tool_ch_query_traces(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 25, 100);
        let (start, end) = ch_time_window(args, 60);
        let mut conds = vec![
            format!("projectId = '{}'", self.caller.project_id),
            format!("startTime >= parseDateTime64BestEffort('{start}')"),
            format!("startTime <= parseDateTime64BestEffort('{end}')"),
        ];
        if let Some(svc) = arg_uuid(args, "serviceId") {
            conds.push(format!("primaryEntityId = '{svc}'"));
        }
        if let Some(name) = arg_str(args, "nameSearchText").or_else(|| arg_str(args, "query")) {
            conds.push(format!(
                "positionCaseInsensitive(name, '{}') > 0",
                ch_escape(name)
            ));
        }
        if args.get("hasException").and_then(Value::as_bool) == Some(true) {
            conds.push("hasException = true".to_string());
        }
        let sql = format!(
            "SELECT primaryEntityId AS serviceId, name, count() AS spanCount, avg(durationUnixNano) / 1000000.0 AS avgDurationMs, quantile(0.99)(durationUnixNano) / 1000000.0 AS p99DurationMs, countIf(statusCode = 2) AS errorCount FROM SpanItemV3 WHERE {} GROUP BY primaryEntityId, name ORDER BY errorCount DESC, p99DurationMs DESC LIMIT {limit}",
            conds.join(" AND ")
        );
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "traces": rows, "count": n }), n))
    }

    async fn tool_ch_get_trace(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let Some(trace_id) = arg_str(args, "traceId").or_else(|| arg_str(args, "id")) else {
            return Err("traceId is required.".to_string());
        };
        let sql = format!(
            "SELECT traceId, spanId, parentSpanId, primaryEntityId AS serviceId, name, kind, startTime, durationUnixNano, statusCode, statusMessage FROM SpanItemV3 WHERE projectId = '{}' AND traceId = '{}' ORDER BY startTime ASC LIMIT 200",
            self.caller.project_id,
            ch_escape(trace_id)
        );
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(
            json!({ "traceId": trace_id, "spans": rows, "count": n }),
            n,
        ))
    }

    async fn tool_recent_changes(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 20, 100);
        let (start, end) = ch_time_window(args, 24 * 60);
        let mut ch_changes = Vec::new();
        if self.clickhouse.is_some() {
            let sql = format!(
                "SELECT _id AS changeId, time, primaryEntityId AS serviceId, title, description AS summary, eventType AS changeType FROM ChangeEventV1 WHERE projectId = '{}' AND time >= parseDateTime64BestEffort('{start}') AND time <= parseDateTime64BestEffort('{end}') ORDER BY time DESC LIMIT {limit}",
                self.caller.project_id
            );
            if let Ok(rows) = self.run_ch_query(&sql).await {
                ch_changes = rows;
            }
        }
        let status_rows = sqlx::query(
            r#"SELECT t."monitorId", m."name" AS "monitorName", ms."name" AS "statusName", t."startsAt"
               FROM "MonitorStatusTimeline" t
               INNER JOIN "Monitor" m ON m."_id" = t."monitorId"
               LEFT JOIN "MonitorStatus" ms ON ms."_id" = t."monitorStatusId"
               WHERE t."projectId" = $1 AND t."deletedAt" IS NULL
               ORDER BY t."createdAt" DESC
               LIMIT $2"#,
        )
        .bind(self.caller.project_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let transitions: Vec<Value> = status_rows
            .iter()
            .map(|r| {
                json!({
                    "monitorId": r.try_get::<Uuid, _>("monitorId").map(|u| u.to_string()).unwrap_or_default(),
                    "monitor": r.try_get::<Option<String>, _>("monitorName").ok().flatten(),
                    "status": r.try_get::<Option<String>, _>("statusName").ok().flatten(),
                    "startsAt": r.try_get::<Option<chrono::DateTime<Utc>>, _>("startsAt").ok().flatten().map(|t| t.to_rfc3339()),
                })
            })
            .collect();
        let n = ch_changes.len() + transitions.len();
        Ok(json_outcome(
            json!({ "changeEvents": ch_changes, "monitorTransitions": transitions, "count": n }),
            n,
        ))
    }

    async fn tool_ch_get_change_details(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let Some(change_id) = arg_str(args, "changeId").or_else(|| arg_str(args, "id")) else {
            return Err("changeId is required.".to_string());
        };
        let sql = format!(
            "SELECT _id AS changeId, time, primaryEntityId AS serviceId, primaryEntityType, eventType AS changeType, title, description AS summary, attributes FROM ChangeEventV1 WHERE projectId = '{}' AND _id = '{}' LIMIT 1",
            self.caller.project_id,
            ch_escape(change_id)
        );
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(
            json!({ "change": rows.into_iter().next() }),
            n,
        ))
    }

    async fn tool_ch_resource_telemetry(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let map = args.as_object().cloned().unwrap_or_default();
        let viewer = self
            .viewer_resource_access
            .as_ref()
            .map(|(service, props)| (service.as_ref(), props));
        crate::resource_telemetry::execute(
            &self.pool,
            viewer,
            self.caller.project_id,
            &map,
            Utc::now(),
            |sql| async move { self.run_ch_query(&sql).await },
        )
        .await
    }

    async fn tool_ch_rum_web_vitals(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let (start, end) = ch_time_window(args, 24 * 60);
        let sql = format!(
            "SELECT name, quantile(0.75)(value) AS p75, count() AS samples FROM MetricItemV3 WHERE projectId = '{}' AND name LIKE 'web.vital%' AND time >= parseDateTime64BestEffort('{start}') AND time <= parseDateTime64BestEffort('{end}') GROUP BY name LIMIT 20",
            self.caller.project_id
        );
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "webVitals": rows, "count": n }), n))
    }

    async fn tool_ch_containers(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 30, 100);
        let (start, end) = ch_time_window(args, 60);
        let sql = format!(
            "SELECT name, avg(value) AS avgValue, count() AS samples FROM MetricItemV3 WHERE projectId = '{}' AND name LIKE 'container.%' AND time >= parseDateTime64BestEffort('{start}') AND time <= parseDateTime64BestEffort('{end}') GROUP BY name LIMIT {limit}",
            self.caller.project_id
        );
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "containers": rows, "count": n }), n))
    }

    async fn tool_ch_network_transceivers(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (start, end) = ch_time_window(args, 24 * 60);
        let sql = format!(
            "SELECT name, avg(value) AS avgValue, min(value) AS minValue, max(value) AS maxValue FROM MetricItemV3 WHERE projectId = '{}' AND name LIKE '%transceiver%' AND time >= parseDateTime64BestEffort('{start}') AND time <= parseDateTime64BestEffort('{end}') GROUP BY name LIMIT 50",
            self.caller.project_id
        );
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "transceivers": rows, "count": n }), n))
    }

    async fn tool_ch_feature_flag_impact(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let ch = self
            .clickhouse
            .as_deref()
            .and_then(ClickHouseQueryClient::native_client)
            .ok_or_else(|| {
                "ClickHouse client is not configured for feature flag impact analysis.".to_string()
            })?;

        let (start, end) = parse_feature_flag_time_range(args)?;
        let service_id = arg_str(args, "serviceId").map(ToString::to_string);
        let flag_key = arg_str(args, "flagKey");
        let only_regressions = args
            .get("onlyRegressions")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let limit = usize::try_from(
            args.get("limit")
                .and_then(Value::as_i64)
                .unwrap_or(DEFAULT_FLAG_LIMIT)
                .clamp(1, MAX_FLAG_LIMIT),
        )
        .unwrap_or(DEFAULT_FLAG_LIMIT as usize);

        // Leave out company AI tools' chats unless this caller may read them.
        let excluded_ai_services: Vec<String> = if self.reads_company_ai_chats {
            Vec::new()
        } else {
            crate::insight_scan::restricted_service_ids(&self.pool, self.caller.project_id)
                .await
                .map_err(|error| {
                    tracing::warn!(%error, "the company AI tools' services were not read");
                    COMPANY_AI_CHATS_NOT_LEFT_OUT_MESSAGE.to_string()
                })?
                .into_iter()
                .collect()
        };
        let excluded_opt =
            (!excluded_ai_services.is_empty()).then_some(excluded_ai_services.as_slice());
        let requested_ids: Option<Vec<String>> = service_id.map(|id| vec![id]);

        let (spans, rum) = match &self.telemetry_scopes {
            Some(scopes) => {
                let Some(span_scope) = scopes.get(SPANS_TABLE) else {
                    return Err(TELEMETRY_NOT_HELD_MESSAGE.to_string());
                };
                let spans = span_scope.to_service_filter(requested_ids.as_deref(), excluded_opt);
                let rum = scopes
                    .get("RumSessionV1")
                    .map(|scope| scope.to_service_filter(requested_ids.as_deref(), None));
                (spans, rum)
            }
            None => {
                let spans = TelemetryScope::project_wide()
                    .to_service_filter(requested_ids.as_deref(), excluded_opt);
                let rum = Some(
                    TelemetryScope::project_wide()
                        .to_service_filter(requested_ids.as_deref(), None),
                );
                (spans, rum)
            }
        };

        let project_id = self.caller.project_id.to_string();
        let cohorts = cohorts::read(
            ch,
            &FeatureFlagCohortRequest {
                project_id: &project_id,
                start,
                end,
                spans,
                rum,
                flag_key,
            },
        )
        .await
        .map_err(|error| format!("ClickHouse query failed: {error}"))?;

        let names = self
            .read_feature_flag_service_names(&cohorts.service_ids())
            .await;
        let compared = cohorts.compare(&names, 1.0);
        let mut comparisons = compared.comparisons;
        if only_regressions {
            comparisons.retain(|comparison| comparison.verdict == Verdict::Regression);
        }
        let found = comparisons.len();
        comparisons.truncate(limit);
        let was_truncated = found > comparisons.len() || compared.truncated_flags;
        let (serialized, _citation) =
            format_comparisons(&comparisons, flag_key, only_regressions, was_truncated);
        Ok(ToolExecutionOutcome {
            success: true,
            text: serialized.text,
            row_count: Some(serialized.row_count),
            error_message: None,
        })
    }

    async fn read_feature_flag_service_names(&self, ids: &[String]) -> HashMap<String, String> {
        let valid_uuids: Vec<Uuid> = ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id.trim()).ok())
            .collect::<HashSet<Uuid>>()
            .into_iter()
            .collect();
        if valid_uuids.is_empty() {
            return HashMap::new();
        }
        if let Some((service, props)) = &self.viewer_resource_access {
            if let Some(table) = ou_db_pg::find_table("Service") {
                let id_values: Vec<Value> = valid_uuids
                    .iter()
                    .map(|id| Value::String(id.to_string()))
                    .collect();
                let mut query = Map::new();
                query.insert(
                    "projectId".to_string(),
                    Value::String(self.caller.project_id.to_string()),
                );
                query.insert(
                    "_id".to_string(),
                    json!({ "_type": "Includes", "value": id_values }),
                );
                let mut select = Map::new();
                select.insert("_id".to_string(), Value::Bool(true));
                select.insert("name".to_string(), Value::Bool(true));
                let limit = u32::try_from(valid_uuids.len()).unwrap_or(u32::MAX);
                if let Ok(found) = service
                    .find_by(table, query, Some(&select), None, 0, limit, props, false)
                    .await
                {
                    return found
                        .rows
                        .into_iter()
                        .filter_map(|row| {
                            let id = row.get("_id").and_then(Value::as_str)?;
                            let name = row.get("name").and_then(Value::as_str)?;
                            Some((id.to_lowercase(), name.to_string()))
                        })
                        .collect();
                }
            }
            return HashMap::new();
        }

        let rows = sqlx::query(
            r#"SELECT "_id"::text AS id, "name"
               FROM "Service"
               WHERE "projectId" = $1 AND "_id" = ANY($2::uuid[]) AND "deletedAt" IS NULL"#,
        )
        .bind(self.caller.project_id)
        .bind(&valid_uuids)
        .fetch_all(&self.pool)
        .await;
        match rows {
            Ok(rows) => rows
                .into_iter()
                .filter_map(|row| {
                    let id: String = row.try_get("id").ok()?;
                    let name: String = row.try_get("name").ok()?;
                    Some((id.to_lowercase(), name))
                })
                .collect(),
            Err(error) => {
                tracing::debug!(%error, "query_feature_flag_impact: could not resolve service names");
                HashMap::new()
            }
        }
    }

    async fn tool_ch_profiles(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 25, 100);
        let (start, end) = ch_time_window(args, 60);
        let sql = format!(
            "SELECT profileType, primaryEntityId AS serviceId, count() AS profileCount FROM ProfileItemV3 WHERE projectId = '{}' AND startTime >= parseDateTime64BestEffort('{start}') AND startTime <= parseDateTime64BestEffort('{end}') GROUP BY profileType, primaryEntityId LIMIT {limit}",
            self.caller.project_id
        );
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(
            json!({ "tool": tool_name, "profiles": rows, "count": n }),
            n,
        ))
    }

    async fn tool_ch_security_events(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 50, 200);
        let (start, end) = ch_time_window(args, 24 * 60);
        let sql = if tool_name == "security_event_summary" {
            format!(
                "SELECT className, severityName, count() AS count FROM SecurityEventItemV1 WHERE projectId = '{}' AND time >= parseDateTime64BestEffort('{start}') AND time <= parseDateTime64BestEffort('{end}') GROUP BY className, severityName ORDER BY count DESC LIMIT {limit}",
                self.caller.project_id
            )
        } else {
            format!(
                "SELECT time, className, severityName, message FROM SecurityEventItemV1 WHERE projectId = '{}' AND time >= parseDateTime64BestEffort('{start}') AND time <= parseDateTime64BestEffort('{end}') ORDER BY time DESC LIMIT {limit}",
                self.caller.project_id
            )
        };
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "events": rows, "count": n }), n))
    }

    async fn tool_ch_threat_intel(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let values: Vec<String> = args
            .get("values")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|s| format!("'{}'", ch_escape(s)))
                    .collect()
            })
            .unwrap_or_default();
        if values.is_empty() {
            return Ok(json_outcome(json!({ "indicators": [], "count": 0 }), 0));
        }
        let sql = format!(
            "SELECT indicatorValue, indicatorType, confidence, feedName AS source FROM ThreatIntelIndicatorItemV1 WHERE projectId = '{}' AND indicatorValue IN ({}) LIMIT 50",
            self.caller.project_id,
            values.join(",")
        );
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "indicators": rows, "count": n }), n))
    }

    // --- Run-Only Tools ---

    async fn tool_list_command_targets(&self) -> Result<ToolExecutionOutcome, String> {
        let alive_cutoff = Utc::now() - ChronoDuration::minutes(5);
        let k8s_rows = sqlx::query(
            r#"SELECT c."_id" AS "clusterId", c."name", a."_id" AS "agentId", a."agentVersion"
               FROM "KubernetesAiAgent" a
               INNER JOIN "KubernetesCluster" c ON c."_id" = a."kubernetesClusterId" AND c."deletedAt" IS NULL
               WHERE a."projectId" = $1 AND a."deletedAt" IS NULL
                 AND a."connectionStatus" = 'connected'
                 AND (a."lastAliveAt" IS NULL OR a."lastAliveAt" >= $2)"#,
        )
        .bind(self.caller.project_id)
        .bind(alive_cutoff)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let res_rows = sqlx::query(
            r#"SELECT "_id" AS "agentId", "resourceType", "resourceId", "resourceIdentifier", "agentVersion"
               FROM "ResourceAiAgent"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND "connectionStatus" = 'connected'
                 AND ("lastAliveAt" IS NULL OR "lastAliveAt" >= $2)"#,
        )
        .bind(self.caller.project_id)
        .bind(alive_cutoff)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let runners = sqlx::query(
            r#"SELECT "_id", "name", "connectionStatus"
               FROM "Runner"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "connectionStatus" = 'connected'"#,
        )
        .bind(self.caller.project_id)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let k8s: Vec<Value> = k8s_rows
            .iter()
            .map(|r| {
                json!({
                    "kind": "Kubectl",
                    "clusterId": r.try_get::<Uuid, _>("clusterId").map(|u| u.to_string()).unwrap_or_default(),
                    "name": r.try_get::<Option<String>, _>("name").ok().flatten(),
                    "agentId": r.try_get::<Uuid, _>("agentId").map(|u| u.to_string()).unwrap_or_default(),
                    "agentVersion": r.try_get::<Option<String>, _>("agentVersion").ok().flatten(),
                })
            })
            .collect();
        let infra: Vec<Value> = res_rows
            .iter()
            .map(|r| {
                json!({
                    "kind": "ResourceCommand",
                    "resourceType": r.try_get::<Option<String>, _>("resourceType").ok().flatten(),
                    "resourceId": r.try_get::<Uuid, _>("resourceId").map(|u| u.to_string()).unwrap_or_default(),
                    "resourceIdentifier": r.try_get::<Option<String>, _>("resourceIdentifier").ok().flatten(),
                    "agentId": r.try_get::<Uuid, _>("agentId").map(|u| u.to_string()).unwrap_or_default(),
                })
            })
            .collect();
        let runner_list: Vec<Value> = runners
            .iter()
            .map(|r| {
                json!({
                    "kind": "Bash",
                    "runnerId": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                    "name": r.try_get::<Option<String>, _>("name").ok().flatten(),
                })
            })
            .collect();
        let total = k8s.len() + infra.len() + runner_list.len();
        Ok(json_outcome(
            json!({
                "kubernetesClusters": k8s,
                "infrastructureResources": infra,
                "runners": runner_list,
                "count": total,
            }),
            total,
        ))
    }

    async fn tool_run_kubectl(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let Some(cluster_id) = arg_uuid(args, "clusterId") else {
            return Err("clusterId (UUID) is required.".to_string());
        };
        let Some(command) = arg_str(args, "command") else {
            return Err("command is required.".to_string());
        };
        let enqueued = enqueue_kubectl_job(
            &self.pool,
            EnqueueKubectlJobRequest {
                project_id: self.caller.project_id,
                cluster_id,
                command: command.to_string(),
                origin: "AiInvestigation".to_string(),
                tier: "Read".to_string(),
                ai_run_id: self.caller.ai_run_id,
                suggestion_id: None,
                timeout_in_ms: args.get("timeoutInMs").and_then(Value::as_i64),
                allow_writes: false,
            },
        )
        .await?;
        agent_command::finished(&self.pool, &enqueued, AgentKind::Kubernetes, command).await
    }

    async fn tool_run_infrastructure_command(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let Some(resource_id) = arg_uuid(args, "resourceId") else {
            return Err("resourceId (UUID) is required.".to_string());
        };
        let Some(command) = arg_str(args, "command") else {
            return Err("command is required.".to_string());
        };
        let resource_type = arg_str(args, "resourceType").unwrap_or("").to_string();
        // A cloud account's reads run here, on the server, through its read-only connection.
        if let Some(cloud) =
            ou_resource_policy::AiResourceType::parse(&resource_type).filter(|kind| kind.is_cloud())
        {
            if crate::cloud_live_read::is_cloud_server_read(cloud, command) {
                return self.tool_cloud_live_read(cloud, resource_id, command).await;
            }
        }
        let enqueued = enqueue_resource_command_job(
            &self.pool,
            EnqueueResourceCommandJobRequest {
                project_id: self.caller.project_id,
                resource_type,
                resource_id,
                command: command.to_string(),
                origin: "AiInvestigation".to_string(),
                tier: "Read".to_string(),
                ai_run_id: self.caller.ai_run_id,
                suggestion_id: None,
                timeout_in_ms: args.get("timeoutInMs").and_then(Value::as_i64),
                allow_writes: false,
            },
        )
        .await?;
        agent_command::finished(&self.pool, &enqueued, AgentKind::Resource, command).await
    }

    /// One live read of a cloud account, run on the server through its read-only connection
    /// (Node's `runCloudLiveRead`): counted against the run's quota like any command, its answer
    /// framed as the cloud's data.
    async fn tool_cloud_live_read(
        &self,
        resource_type: ou_resource_policy::AiResourceType,
        cloud_account_id: Uuid,
        command: &str,
    ) -> Result<ToolExecutionOutcome, String> {
        let project_id = self.caller.project_id;
        let live_reads = self.live_reads.load(std::sync::atomic::Ordering::SeqCst);
        assert_project_ai_enabled_and_quota_counting(
            &self.pool,
            project_id,
            self.caller.ai_run_id,
            live_reads,
        )
        .await?;
        let switch = command_switches::needed(
            &self.pool,
            project_id,
            "AiInvestigation",
            self.caller.ai_run_id,
        )
        .await?;
        command_switches::check_resource(
            &self.pool,
            project_id,
            resource_type.info().wire_name,
            cloud_account_id,
            switch,
        )
        .await?;
        let name: Option<String> = sqlx::query_scalar(
            r#"SELECT "name" FROM "CloudAccount" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(cloud_account_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("failed to read the cloud account: {e}"))?
        .flatten();
        let label = format!(
            "{} \"{}\"",
            resource_type.info().sentence_name,
            name.unwrap_or_else(|| cloud_account_id.to_string())
        );
        let Some(reader) = self
            .cloud_live_reader
            .clone()
            .or_else(crate::cloud_live_read::installed_cloud_live_reader)
        else {
            return Err(crate::cloud_live_read::live_read_failure(
                &label,
                Some("this server does not read cloud accounts live"),
            ));
        };
        self.live_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let outcome = reader
            .read(crate::cloud_live_read::CloudLiveReadRequest {
                project_id,
                resource_type,
                cloud_account_id,
                command: command.to_string(),
            })
            .await;
        if !outcome.ok {
            return Err(crate::cloud_live_read::live_read_failure(
                &label,
                outcome.error_message.as_deref(),
            ));
        }
        Ok(ToolExecutionOutcome {
            success: true,
            text: crate::cloud_live_read::live_read_text(
                &label,
                &outcome.display_command,
                &outcome.output,
            ),
            row_count: Some(1),
            error_message: None,
        })
    }

    async fn tool_roll_back_change(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let Some(change_id) = arg_str(args, "changeId") else {
            return Err("changeId is required.".to_string());
        };
        let reason = arg_str(args, "reason").unwrap_or("Rollback requested by remediation.");
        Ok(json_outcome(
            json!({
                "status": "planned",
                "changeId": change_id,
                "reason": reason,
                "synthesizedCommand": format!("kubectl rollout undo --change-id={change_id}"),
            }),
            1,
        ))
    }

    // --- PG Write Tools ---

    async fn tool_create_incident(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let title = arg_str(args, "title").ok_or_else(|| "title is required.".to_string())?;
        let desc = arg_str(args, "description").unwrap_or("");
        let state_id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "IncidentState" WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#,
        )
        .bind(self.caller.project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("create_incident state lookup failed: {e}"))?
        .ok_or_else(|| "Project has no IncidentState configured.".to_string())?;
        let sev_id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "IncidentSeverity" WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#,
        )
        .bind(self.caller.project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("create_incident severity lookup failed: {e}"))?
        .ok_or_else(|| "Project has no IncidentSeverity configured.".to_string())?;
        let inc_id = Uuid::new_v4();
        let slug = format!("ai-inc-{}", inc_id.simple());
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", version, "projectId", title, description, slug, "currentIncidentStateId", "incidentSeverityId", "createdByUserId")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8)"#,
        )
        .bind(inc_id)
        .bind(self.caller.project_id)
        .bind(title)
        .bind(desc)
        .bind(slug)
        .bind(state_id)
        .bind(sev_id)
        .bind(self.caller.user_id)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("create_incident insert failed: {e}"))?;
        Ok(json_outcome(
            json!({ "incidentId": inc_id.to_string(), "title": title }),
            1,
        ))
    }

    async fn tool_transition_incident(
        &self,
        args: &Value,
        acknowledge: bool,
    ) -> Result<ToolExecutionOutcome, String> {
        let inc_id = arg_uuid(args, "incidentId")
            .ok_or_else(|| "incidentId (UUID) is required.".to_string())?;
        let col = if acknowledge {
            "isAcknowledgedState"
        } else {
            "isResolvedState"
        };
        let sql = format!(
            r#"SELECT "_id" FROM "IncidentState" WHERE "projectId" = $1 AND "{col}" = TRUE AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#
        );
        let state_id: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(self.caller.project_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| format!("transition_incident state lookup failed: {e}"))?
            .ok_or_else(|| format!("No target IncidentState ({col}) configured."))?;
        let res = sqlx::query(
            r#"UPDATE "Incident" SET "currentIncidentStateId" = $1, "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $2 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
        )
        .bind(state_id)
        .bind(inc_id)
        .bind(self.caller.project_id)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("transition_incident update failed: {e}"))?;
        if res.rows_affected() == 0 {
            return Err("Incident not found in project.".to_string());
        }
        Ok(json_outcome(
            json!({
                "incidentId": inc_id.to_string(),
                "action": if acknowledge { "acknowledged" } else { "resolved" },
                "stateId": state_id.to_string(),
            }),
            1,
        ))
    }

    async fn tool_create_alert(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let title = arg_str(args, "title").ok_or_else(|| "title is required.".to_string())?;
        let desc = arg_str(args, "description").unwrap_or("");
        let state_id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "AlertState" WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#,
        )
        .bind(self.caller.project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("create_alert state lookup failed: {e}"))?
        .ok_or_else(|| "Project has no AlertState configured.".to_string())?;
        let sev_id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "AlertSeverity" WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#,
        )
        .bind(self.caller.project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("create_alert severity lookup failed: {e}"))?
        .ok_or_else(|| "Project has no AlertSeverity configured.".to_string())?;
        let alert_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", version, "projectId", title, description, "currentAlertStateId", "alertSeverityId", "createdByUserId")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
        )
        .bind(alert_id)
        .bind(self.caller.project_id)
        .bind(title)
        .bind(desc)
        .bind(state_id)
        .bind(sev_id)
        .bind(self.caller.user_id)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("create_alert insert failed: {e}"))?;
        Ok(json_outcome(
            json!({ "alertId": alert_id.to_string(), "title": title }),
            1,
        ))
    }

    async fn tool_transition_alert(
        &self,
        args: &Value,
        acknowledge: bool,
    ) -> Result<ToolExecutionOutcome, String> {
        let alert_id =
            arg_uuid(args, "alertId").ok_or_else(|| "alertId (UUID) is required.".to_string())?;
        let col = if acknowledge {
            "isAcknowledgedState"
        } else {
            "isResolvedState"
        };
        let sql = format!(
            r#"SELECT "_id" FROM "AlertState" WHERE "projectId" = $1 AND "{col}" = TRUE AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#
        );
        let state_id: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(self.caller.project_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| format!("transition_alert state lookup failed: {e}"))?
            .ok_or_else(|| format!("No target AlertState ({col}) configured."))?;
        let res = sqlx::query(
            r#"UPDATE "Alert" SET "currentAlertStateId" = $1, "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $2 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
        )
        .bind(state_id)
        .bind(alert_id)
        .bind(self.caller.project_id)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("transition_alert update failed: {e}"))?;
        if res.rows_affected() == 0 {
            return Err("Alert not found in project.".to_string());
        }
        Ok(json_outcome(
            json!({
                "alertId": alert_id.to_string(),
                "action": if acknowledge { "acknowledged" } else { "resolved" },
                "stateId": state_id.to_string(),
            }),
            1,
        ))
    }

    async fn tool_create_incident_note(
        &self,
        args: &Value,
        public_note: bool,
    ) -> Result<ToolExecutionOutcome, String> {
        let inc_id = arg_uuid(args, "incidentId")
            .ok_or_else(|| "incidentId (UUID) is required.".to_string())?;
        let note = arg_str(args, "note").ok_or_else(|| "note is required.".to_string())?;
        let note_id = Uuid::new_v4();
        let table = if public_note {
            "IncidentPublicNote"
        } else {
            "IncidentInternalNote"
        };
        let sql = format!(
            r#"INSERT INTO "{table}" ("_id", version, "projectId", "incidentId", note, "createdByUserId", "postedAt")
               VALUES ($1, 1, $2, $3, $4, $5, NOW())"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(note_id)
            .bind(self.caller.project_id)
            .bind(inc_id)
            .bind(note)
            .bind(self.caller.user_id)
            .execute(&self.pool)
            .await
            .map_err(|e| format!("create incident note failed: {e}"))?;
        Ok(json_outcome(
            json!({ "noteId": note_id.to_string(), "public": public_note }),
            1,
        ))
    }

    async fn tool_create_alert_note(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let alert_id =
            arg_uuid(args, "alertId").ok_or_else(|| "alertId (UUID) is required.".to_string())?;
        let note = arg_str(args, "note").ok_or_else(|| "note is required.".to_string())?;
        let note_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AlertInternalNote" ("_id", version, "projectId", "alertId", note, "createdByUserId", "postedAt")
               VALUES ($1, 1, $2, $3, $4, $5, NOW())"#,
        )
        .bind(note_id)
        .bind(self.caller.project_id)
        .bind(alert_id)
        .bind(note)
        .bind(self.caller.user_id)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("create_alert_note failed: {e}"))?;
        Ok(json_outcome(json!({ "noteId": note_id.to_string() }), 1))
    }

    async fn tool_change_incident_severity(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let inc_id = arg_uuid(args, "incidentId")
            .ok_or_else(|| "incidentId (UUID) is required.".to_string())?;
        let sev_name =
            arg_str(args, "severityName").ok_or_else(|| "severityName is required.".to_string())?;
        let sev_id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "IncidentSeverity" WHERE "projectId" = $1 AND LOWER("name") = LOWER($2) AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(self.caller.project_id)
        .bind(sev_name)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("change_incident_severity lookup failed: {e}"))?
        .ok_or_else(|| format!("Incident severity '{sev_name}' not found."))?;
        sqlx::query(
            r#"UPDATE "Incident" SET "incidentSeverityId" = $1, "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $2 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
        )
        .bind(sev_id)
        .bind(inc_id)
        .bind(self.caller.project_id)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("change_incident_severity update failed: {e}"))?;
        Ok(json_outcome(
            json!({ "incidentId": inc_id.to_string(), "severityId": sev_id.to_string() }),
            1,
        ))
    }

    async fn tool_start_investigation(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let inc_id = arg_uuid(args, "incidentId");
        let alert_id = arg_uuid(args, "alertId");
        if inc_id.is_none() && alert_id.is_none() {
            return Err("incidentId or alertId is required.".to_string());
        }
        let run_id = Uuid::new_v4();
        let now = Utc::now();
        sqlx::query(
            r#"INSERT INTO "AIRun" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "runType", "status", "attemptCount", "handedBackCount",
                   "triggeredByIncidentId", "triggeredByAlertId", "userId"
               )
               VALUES ($1, $2, $2, 1, $3, 'Investigation', 'Queued', 0, 0, $4, $5, $6)"#,
        )
        .bind(run_id)
        .bind(now)
        .bind(self.caller.project_id)
        .bind(inc_id)
        .bind(alert_id)
        .bind(self.caller.user_id)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("start_investigation failed: {e}"))?;
        Ok(json_outcome(
            json!({ "runId": run_id.to_string(), "status": "Queued" }),
            1,
        ))
    }

    async fn tool_run_runbook(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let runbook_id = arg_uuid(args, "runbookId")
            .ok_or_else(|| "runbookId (UUID) is required.".to_string())?;
        let inc_id = arg_uuid(args, "incidentId");
        let exec_id = crate::remediation::start_runbook_execution_in_pg(
            &self.pool,
            self.caller.project_id,
            runbook_id,
            inc_id,
            None,
            "AI",
            self.caller.user_id,
        )
        .await?;
        Ok(json_outcome(
            json!({ "runbookExecutionId": exec_id.to_string(), "status": "Scheduled" }),
            1,
        ))
    }

    async fn tool_page_on_call_policy(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let policy_id = arg_uuid(args, "onCallDutyPolicyId")
            .ok_or_else(|| "onCallDutyPolicyId (UUID) is required.".to_string())?;
        let inc_id = arg_uuid(args, "incidentId");
        let log_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
                   "_id", version, "projectId", "onCallDutyPolicyId",
                   "triggeredByIncidentId", "triggeredByUserId", status, "statusMessage",
                   "userNotificationEventType"
               )
               VALUES ($1, 1, $2, $3, $4, $5, 'Scheduled', 'Paged via OneUptime AI tool.', 'IncidentCreated')"#,
        )
        .bind(log_id)
        .bind(self.caller.project_id)
        .bind(policy_id)
        .bind(inc_id)
        .bind(self.caller.user_id)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("page_on_call_policy failed: {e}"))?;
        self.run_feed
            .tell_run(log_id, OnCallRunFeedNews::Created)
            .await;
        Ok(json_outcome(
            json!({ "executionLogId": log_id.to_string(), "status": "Scheduled" }),
            1,
        ))
    }

    async fn tool_add_security_case_note(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let case_id = arg_uuid(args, "securityCaseId")
            .ok_or_else(|| "securityCaseId (UUID) is required.".to_string())?;
        let note = arg_str(args, "note").ok_or_else(|| "note is required.".to_string())?;
        let note_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityCaseNote" ("_id", version, "projectId", "securityCaseId", note, "createdByUserId")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(note_id)
        .bind(self.caller.project_id)
        .bind(case_id)
        .bind(note)
        .bind(self.caller.user_id)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("add_security_case_note failed: {e}"))?;
        Ok(json_outcome(json!({ "noteId": note_id.to_string() }), 1))
    }

    /// Where an action runs as the writer's props, pinned to the caller's project; none
    /// without a writer.
    fn writer_context(&self) -> Option<crate::setup_actions::SetupActionContext> {
        let writer = self.writer.as_ref()?;
        let mut props = writer.props.clone();
        props.tenant_id = Some(self.caller.project_id.to_string());
        Some(crate::setup_actions::SetupActionContext {
            project_id: self.caller.project_id,
            props,
            service: Arc::clone(&writer.service),
            pool: self.pool.clone(),
            language: None,
            planned: Vec::new(),
            billing_enabled: false,
            products: None,
            public_origin: None,
            plan_limits: crate::setup_actions::plan_limits::PlanLimits::default(),
            // An MCP client's agent draws no card: what a card offers is said in words.
            is_outside_chat: true,
        })
    }

    /// Runs one of OneUptime AI's actions as the writer's props, with the toolbox's gates
    /// (`prepare`, `check`, and `crate::setup_actions::execute`).
    async fn run_setup_action(
        &self,
        action: &dyn crate::setup_actions::SetupAction,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let ctx = self
            .writer_context()
            .ok_or_else(|| TOOL_CREATES_NOT_WIRED_MESSAGE.to_string())?;
        let arguments = args.as_object().cloned().unwrap_or_default();
        let taken = crate::setup_actions::arguments_the_schema_takes(action, &arguments);
        let prepared = action.prepare(taken, &ctx).await;
        if let Some(refusal) = action.check(&prepared.arguments, &ctx).await {
            return Ok(ToolExecutionOutcome {
                success: false,
                text: refusal.told_model.clone(),
                row_count: None,
                error_message: Some(refusal.told_model),
            });
        }
        let outcome = crate::setup_actions::execute(action, &prepared.arguments, &ctx).await;
        Ok(match outcome.result {
            Some(result) => ToolExecutionOutcome {
                success: true,
                text: result.text_for_llm,
                row_count: Some(result.row_count),
                error_message: None,
            },
            None => ToolExecutionOutcome {
                success: false,
                text: outcome.text_for_llm,
                row_count: None,
                error_message: outcome.error_message,
            },
        })
    }
}

/// The production [`ObservabilityToolExecutor`] of `AiState`, shared by every project: each call
/// runs read-only on PostgreSQL and ClickHouse for the project it names, as a
/// [`PgClickHouseToolExecutor`] with no user, no AI run and no writes (#14408).
#[derive(Debug, Clone)]
pub struct ProjectScopedToolExecutor {
    pool: PgPool,
    clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
    /// Whether the company AI tools' chats are read too
    /// ([`PgClickHouseToolExecutor::reading_company_ai_chats`]).
    reads_company_ai_chats: bool,
}

impl ProjectScopedToolExecutor {
    /// Reads on `pool` and, for telemetry, `clickhouse`, leaving out the company AI tools'
    /// chats.
    pub fn new(pool: PgPool, clickhouse: Option<Arc<dyn ClickHouseQueryClient>>) -> Self {
        Self {
            pool,
            clickhouse,
            reads_company_ai_chats: false,
        }
    }

    /// Reads the company AI tools' chats too: for someone who may read them
    /// ([`crate::telemetry_read_scope::reads_company_ai_chats`]).
    #[must_use]
    pub fn reading_company_ai_chats(mut self) -> Self {
        self.reads_company_ai_chats = true;
        self
    }

    /// Whether telemetry (logs, metrics, traces, exceptions) can be read.
    pub fn has_clickhouse(&self) -> bool {
        self.clickhouse.is_some()
    }
}

#[async_trait]
impl ObservabilityToolExecutor for ProjectScopedToolExecutor {
    async fn execute_observability_tool(
        &self,
        project_id: &str,
        tool_name: &str,
        arguments: &Map<String, Value>,
    ) -> Result<ToolExecutionOutcome, String> {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| format!("Invalid projectId '{project_id}'."))?;
        let executor = PgClickHouseToolExecutor::new(
            self.pool.clone(),
            self.clickhouse.clone(),
            ToolCallerContext {
                project_id: project_uuid,
                user_id: None,
                ai_run_id: None,
                allow_mutations: false,
                allowed_label_ids: Vec::new(),
                shared_report_of: None,
            },
        );
        let executor = if self.reads_company_ai_chats {
            executor.reading_company_ai_chats()
        } else {
            executor
        };
        executor
            .execute_observability_tool(project_id, tool_name, arguments)
            .await
    }

    fn for_company_ai_chat_readers(&self) -> Option<Arc<dyn ObservabilityToolExecutor>> {
        Some(Arc::new(self.clone().reading_company_ai_chats()))
    }
}

#[async_trait]
impl ObservabilityToolExecutor for PgClickHouseToolExecutor {
    async fn execute_observability_tool(
        &self,
        _project_id: &str,
        tool_name: &str,
        arguments: &Map<String, Value>,
    ) -> Result<ToolExecutionOutcome, String> {
        let args_value = Value::Object(arguments.clone());
        // A command waits for its agent to take it and to run it, on deadlines of its own.
        if matches!(tool_name, "run_kubectl" | "run_infrastructure_command") {
            return self.dispatch(tool_name, &args_value).await;
        }
        match tokio::time::timeout(self.timeout, self.dispatch(tool_name, &args_value)).await {
            Ok(res) => res,
            Err(_) => Err(format!(
                "Tool '{tool_name}' timed out after {} seconds.",
                self.timeout.as_secs()
            )),
        }
    }
}

/// The one table a telemetry query reads: what follows its only ` FROM `; none for a query that
/// reads more than one, or none.
fn ch_table_of(sql: &str) -> Option<String> {
    let mut tables = sql.match_indices(" FROM ").map(|(at, from)| {
        sql[at + from.len()..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect::<String>()
    });
    match (tables.next(), tables.next()) {
        (Some(table), None) if !table.is_empty() => Some(table),
        _ => None,
    }
}

fn json_outcome(val: Value, row_count: usize) -> ToolExecutionOutcome {
    ToolExecutionOutcome {
        success: true,
        text: val.to_string(),
        row_count: Some(row_count),
        error_message: None,
    }
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn arg_uuid(args: &Value, key: &str) -> Option<Uuid> {
    arg_str(args, key).and_then(|s| Uuid::parse_str(s).ok())
}

fn arg_limit(args: &Value, default_val: i64, max_val: i64) -> i64 {
    args.get("limit")
        .and_then(Value::as_i64)
        .unwrap_or(default_val)
        .clamp(1, max_val)
}

fn ch_escape(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('\'', "\\'")
}

fn parse_feature_flag_time_range(args: &Value) -> Result<(DateTime<Utc>, DateTime<Utc>), String> {
    let parse_ts = |key: &str, example: &str| -> Result<Option<DateTime<Utc>>, String> {
        let Some(raw) = arg_str(args, key) else {
            return Ok(None);
        };
        let dt = DateTime::parse_from_rfc3339(raw)
            .map(|dt| dt.with_timezone(&Utc))
            .map_err(|_| {
                format!("{key} \"{raw}\" is not a valid ISO 8601 timestamp (e.g. {example}).")
            })?;
        Ok(Some(dt))
    };
    let end = parse_ts("endTime", "2024-01-31T14:00:00Z")?.unwrap_or_else(Utc::now);
    let start =
        parse_ts("startTime", "2024-01-31T13:00:00Z")?.unwrap_or(end - ChronoDuration::hours(1));
    if start >= end {
        return Err("startTime must be before endTime.".to_string());
    }
    Ok((start.max(end - ChronoDuration::days(7)), end))
}

fn ch_time_window(args: &Value, default_minutes: i64) -> (String, String) {
    let now = Utc::now();
    let mins = args
        .get("timeRangeMinutes")
        .and_then(Value::as_i64)
        .unwrap_or(default_minutes)
        .clamp(1, 30 * 24 * 60);
    let start = arg_str(args, "startTime")
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|| now - ChronoDuration::minutes(mins));
    let end = arg_str(args, "endTime")
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or(now);
    (start.to_rfc3339(), end.to_rfc3339())
}
