//! Dynamic MCP tool, resource, and prompt catalog driven directly by `ou-schema-ir`.
//!
//! - Generates typed CRUD tools for all `@EnableMCP` Postgres tables (up to 6 per table,
//!   omitting `update_*` when a model has 0 updatable columns) and read-only `list_*`/`count_*`
//!   tools for all `@EnableMCP` ClickHouse analytics tables.
//! - Implements all 18 toolsets + aliases (`intelligence` -> `sre`, `ai` -> `closed-loop`) with
//!   the strict default `core` profile budget (`<= 60` tools, `< 64 KiB` serialized JSON).
//! - Enforces `MCP_READ_ONLY`, `MCP_ALLOW_DESTRUCTIVE`, per-credential read-only gating,
//!   `AlwaysAskWrites` Data Security human-approval refusals, tenant/RBAC permission checks,
//!   and 10-attempt restricted-column stripping on read retries.

use crate::always_ask::describe_writes_that_ask_a_person;
use ou_schema_ir::{
    ch_tables, find_pg_table, is_after_create_column_kept_from_updates, pg_tables,
    PgColumnDescriptor, PgTableDescriptor,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};

/// Default pagination limit for MCP `list_*` tools.
mod execution;

pub(crate) use execution::extract_written;
#[cfg(any(test, feature = "testkit"))]
pub use execution::InMemoryMcpBackend;
pub use execution::{
    execute_read_with_column_retry, execute_read_with_column_retry_reporting_status,
    extract_create_data, extract_owners_on_create, extract_update_data, not_run_message,
    takes_owners_on_create, BackendReadError, McpToolBackend, McpToolFailure, ToolExecutionContext,
    OWNER_TEAMS_ON_CREATE_KEY, OWNER_USERS_ON_CREATE_KEY, TABLES_TAKING_OWNERS_ON_CREATE,
};

pub const LIST_DEFAULT_LIMIT: usize = 10;
/// Maximum pagination limit for MCP `list_*` tools.
pub const LIST_MAX_LIMIT: usize = 100;
/// Maximum tools allowed in the default `core` toolset profile (`<= 60`).
pub const CORE_TOOLSET_MAX_TOOLS: usize = 60;
/// Maximum serialized byte budget for the default `core` `tools/list` response (`< 64 KiB`).
pub const CORE_TOOLSET_MAX_BYTES: usize = 64 * 1024;
/// Maximum restricted-column strip retries on read calls (`10`).
pub const MAX_SELECT_COLUMN_RETRIES: usize = 10;

/// Access tier required by an MCP tool (enforced by `RequestGate` before JSON-RPC dispatch).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpToolAccess {
    /// No authentication required (`oneuptime_help`, docs, public status pages).
    Public,
    /// Requires authentication with `mcp:read` (or API key).
    Read,
    /// Requires authentication with `mcp:write` (or write-capable API key).
    Write,
}

/// Operation kind of a tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpOperation {
    /// Creates a new record.
    Create,
    /// Reads a single record by ID.
    Read,
    /// Lists records with filters/pagination.
    List,
    /// Updates an existing record.
    Update,
    /// Deletes a record (destructive).
    Delete,
    /// Counts matching records.
    Count,
    /// Curated non-CRUD helper/workflow/SRE action.
    Custom,
}

/// MCP ToolAnnotations (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
    /// Human-readable title.
    pub title: String,
    /// True if tool performs no state mutation.
    pub read_only_hint: bool,
    /// True if tool performs irreversible/destructive mutation (`delete_*`).
    pub destructive_hint: bool,
    /// True if repeated identical calls have the same effect.
    pub idempotent_hint: bool,
    /// True if tool reaches external systems outside OneUptime.
    pub open_world_hint: bool,
}

/// Complete MCP tool descriptor in the catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolDescriptor {
    /// Exact MCP tool name (e.g. `list_incidents`, `create_monitor`).
    pub name: String,
    /// Concise tool description.
    pub description: String,
    /// JSON Schema for tool arguments.
    pub input_schema: Value,
    /// MCP tool annotations.
    pub annotations: ToolAnnotations,
    /// Access gate tier (`Public`, `Read`, `Write`).
    pub access: McpToolAccess,
    /// Operation classification.
    pub operation: McpOperation,
    /// Backing Schema-IR table name when generated from PG or CH.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_name: Option<String>,
    /// Backing CRUD API path when generated from Schema-IR.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crud_api_path: Option<String>,
    /// Required permissions (at least one must be held by caller, unless master admin or public).
    #[serde(skip_serializing)]
    pub required_permissions: Vec<String>,
    /// Readable columns for PG/CH models (used for `readableColumnsOnly` default select).
    #[serde(skip_serializing)]
    pub readable_columns: Vec<String>,
    /// Whether this tool belongs to ClickHouse analytics storage.
    #[serde(skip_serializing)]
    pub is_analytics: bool,
}

impl McpToolDescriptor {
    /// The tool as `tools/list` lists it (`handleListTools`): its name, description and input
    /// schema, and its title both beside them and in its annotations, where clients look for it
    /// (`getListedToolAnnotations`). Node leaves the title out of a tool that has none; every
    /// tool here has one.
    pub fn to_mcp_wire_json(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": self.input_schema,
            "title": self.annotations.title,
            "annotations": self.annotations
        })
    }

    /// True if this tool mutates state.
    pub const fn is_mutating(&self) -> bool {
        matches!(self.access, McpToolAccess::Write) || !self.annotations.read_only_hint
    }
}

/// Server-level write safety policy (`MCP_READ_ONLY`, `MCP_ALLOW_DESTRUCTIVE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WritePolicy {
    /// When `true` (`MCP_READ_ONLY=true`), all mutating tools are stripped and refused.
    pub read_only: bool,
    /// When `false` (`MCP_ALLOW_DESTRUCTIVE=false`), all `delete_*` tools are stripped and refused.
    pub allow_destructive: bool,
}

impl Default for WritePolicy {
    fn default() -> Self {
        Self {
            read_only: false,
            allow_destructive: true,
        }
    }
}

impl WritePolicy {
    /// Whether this server offers `tool` under its policy (`applyWritePolicy`): with
    /// `MCP_READ_ONLY`, no tool that creates, updates or deletes, or says it is not read-only;
    /// with `MCP_ALLOW_DESTRUCTIVE` false, no delete tool - and not every tool whose
    /// `destructiveHint` is set, as Node keeps the create and update tools then.
    pub const fn allows_tool(&self, tool: &McpToolDescriptor) -> bool {
        let writes = matches!(
            tool.operation,
            McpOperation::Create | McpOperation::Update | McpOperation::Delete
        ) || !tool.annotations.read_only_hint;
        let deletes = matches!(tool.operation, McpOperation::Delete);
        !(self.read_only && writes) && !(!self.allow_destructive && deletes)
    }

    /// What a caller is told of a tool this policy took off the server (`getWritePolicyRefusal`):
    /// which switch did it, and where the change can still be made.
    pub const fn refusal(&self) -> &'static str {
        if self.read_only {
            return "This OneUptime server's MCP tools only read (its operator set MCP_READ_ONLY), and this tool makes changes, so it is turned off here. Make the change in OneUptime itself, or ask whoever runs this server.";
        }
        "This OneUptime server's MCP tools do not delete anything (its operator set MCP_ALLOW_DESTRUCTIVE to false), and this tool deletes, so it is turned off here. Make the change in OneUptime itself, or ask whoever runs this server."
    }
}

// ============================================================================
// 1. All 18 MCP Toolsets & Aliases
// ============================================================================

/// All 18 canonical MCP toolset names matching `Toolsets.ts`.
pub const AVAILABLE_TOOLSETS: &[&str] = &[
    "core",
    "sre",
    "closed-loop",
    "incidents",
    "alerts",
    "monitors",
    "telemetry",
    "on-call",
    "status-pages",
    "slos",
    "workflows",
    "infrastructure",
    "security",
    "data-security",
    "data-observability",
    "cloud-costs",
    "setup",
    "all",
];

/// Normalizes a raw toolset name, resolving aliases (`intelligence` -> `sre`, `ai` -> `closed-loop`).
pub fn normalize_toolset_name(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "intelligence" => Some("sre"),
        "ai" => Some("closed-loop"),
        other => AVAILABLE_TOOLSETS.iter().copied().find(|&t| t == other),
    }
}

/// Reads `?toolsets=` as Node's `parseToolsetsQuery` reads it: each value the query gives it
/// (one, or several when the parameter is repeated) split at commas, each name trimmed and
/// lowercased; aliases resolved and repeats dropped. `Ok(None)` when it names no toolset (the
/// default profile); otherwise every name it gives that is no toolset, refused together.
pub fn parse_toolsets_param<'a>(
    values: impl IntoIterator<Item = &'a str>,
) -> Result<Option<Vec<&'static str>>, Vec<String>> {
    parse_toolsets(&values.into_iter().collect::<Vec<_>>())
}

fn parse_toolsets(values: &[&str]) -> Result<Option<Vec<&'static str>>, Vec<String>> {
    let mut toolsets = Vec::new();
    let mut invalid: Vec<String> = Vec::new();
    let mut named = false;
    for name in values.iter().flat_map(|value| value.split(',')) {
        let name = name.trim_matches(is_js_whitespace).to_lowercase();
        if name.is_empty() {
            continue;
        }
        named = true;
        match normalize_toolset_name(&name) {
            Some(toolset) if !toolsets.contains(&toolset) => toolsets.push(toolset),
            Some(_) => {}
            None if !invalid.contains(&name) => invalid.push(name),
            None => {}
        }
    }
    match (named, invalid.is_empty()) {
        (_, false) => Err(invalid),
        (false, true) => Ok(None),
        (true, true) => Ok(Some(toolsets)),
    }
}

/// What Node says of toolsets it does not know (`handleStatelessRequest`, `GET /mcp/tools`).
pub fn unknown_toolsets_message(invalid: &[String]) -> String {
    format!(
        "Unknown MCP toolset(s): {}. Valid toolsets are: {}.",
        invalid.join(", "),
        AVAILABLE_TOOLSETS.join(", ")
    )
}

/// What JavaScript's `String.prototype.trim` takes off a string's ends: its white space and
/// line terminators, which are not quite Rust's (`U+FEFF` is one, `U+0085` is not).
pub(crate) const fn is_js_whitespace(c: char) -> bool {
    ou_config::js::is_whitespace(c)
}

/// Curated `core` toolset (<= 60 tools, < 64 KiB serialized JSON).
pub const CORE_TOOL_NAMES: &[&str] = &[
    // Discovery, orientation, cross-domain read, setup health & docs (8)
    "oneuptime_help",
    "oneuptime_list_resources",
    "oneuptime_describe_resource",
    "oneuptime_call_read_tool",
    "oneuptime_whoami",
    "get_setup_health",
    "search_docs",
    "read_docs",
    // Incidents (9)
    "list_incidents",
    "get_incident",
    "create_incident",
    "list_incident_states",
    "list_incident_severities",
    "list_incident_internal_notes",
    "acknowledge_incident",
    "resolve_incident",
    "add_incident_note",
    // Alerts (4)
    "list_alerts",
    "acknowledge_alert",
    "resolve_alert",
    "add_alert_note",
    // Monitors (8)
    "list_monitors",
    "get_monitor",
    "list_monitor_statuses",
    "list_monitor_status_events",
    "list_monitor_logs",
    "create_monitor",
    "set_up_website_monitoring",
    "set_up_service_monitor",
    // On-call, Teams & people (8)
    "list_on_call_duty_policies",
    "list_on_call_duty_policy_schedules",
    "list_teams",
    "who_is_told",
    "set_up_paging",
    "add_to_on_call_policy",
    "set_how_to_reach_me",
    "invite_people",
    // Status Pages & Public Status Pages (7)
    "list_status_pages",
    "publish_status_page",
    "add_monitors_to_status_page",
    "get_public_status_page_overview",
    "get_public_status_page_incidents",
    "get_public_status_page_scheduled_maintenance",
    "get_public_status_page_announcements",
    // Telemetry & changes (5)
    "list_logs",
    "list_spans",
    "list_metrics",
    "list_exception_instances",
    "list_change_events",
    // Flagship SRE Intelligence tools (6), by Node's names (`CORE_SRE_INTELLIGENCE_TOOL_NAMES`)
    "get_trace",
    "baseline_anomaly",
    "top_exceptions",
    "log_histogram",
    "get_profile_hotspots",
    "recent_changes",
    // SLOs, Services, Hosts, Workflows, Runbooks (5)
    "list_service_level_objectives",
    "list_services",
    "list_hosts",
    "list_workflows",
    "list_runbooks",
];

/// What a retired legacy alias in [`RETIRED_LEGACY_TOOL_ALIASES`] resolves to: why this server
/// does not offer it, and any tracking issue if applicable. All 92 active Node hand-written MCP
/// tools are offered directly; only the retired earlier Rust aliases remain in this list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitsOn {
    /// Why, in words an agent can pass on.
    pub why: &'static str,
    /// The issue's address; none for a retired legacy alias superseded by its canonical name.
    pub issue: Option<&'static str>,
}

/// Explanation for a retired legacy alias in [`RETIRED_LEGACY_TOOL_ALIASES`].
pub fn waits_on(name: &str) -> WaitsOn {
    let renamed = |why: &'static str| WaitsOn { why, issue: None };
    match name {
        "sre_trace_waterfall" => {
            renamed("it is this server's earlier name for get_trace: call get_trace instead.")
        }
        "sre_metric_anomaly" => renamed(
            "it is this server's earlier name for baseline_anomaly: call baseline_anomaly instead.",
        ),
        "sre_top_exceptions" => renamed(
            "it is this server's earlier name for top_exceptions: call top_exceptions instead.",
        ),
        "sre_log_histogram" => renamed(
            "it is this server's earlier name for log_histogram: call log_histogram instead.",
        ),
        "sre_profile_hotspots" => renamed(
            "it is this server's earlier name for get_profile_hotspots: call get_profile_hotspots instead.",
        ),
        "sre_recent_changes" => renamed(
            "it is this server's earlier name for recent_changes: call recent_changes instead.",
        ),
        "list_auto_remediations" => renamed(
            "it is this server's earlier name for list_auto_remediation_suggestions: call list_auto_remediation_suggestions instead.",
        ),
        _ => renamed("this tool name has been retired on this server."),
    }
}

/// Intentionally retired legacy tool aliases that this server offered before Node's canonical
/// hand-written tool names (`SreIntelligenceTools`, `ClosedLoopTools`) were restored (#14465).
///
/// All 92 active Node hand-written MCP tools are now offered directly. None of these 7 legacy
/// aliases is listed in `tools/list`; calling one returns an explicit in-band error pointing
/// the caller to its canonical replacement name.
pub const RETIRED_LEGACY_TOOL_ALIASES: &[&str] = &[
    // Retired aliases superseded by Node's canonical tool names
    "sre_trace_waterfall",
    "sre_metric_anomaly",
    "sre_top_exceptions",
    "sre_log_histogram",
    "sre_profile_hotspots",
    "sre_recent_changes",
    "list_auto_remediations",
];

const ALWAYS_INCLUDED_HELPER_TOOLS: &[&str] = &[
    "oneuptime_help",
    "oneuptime_list_resources",
    "oneuptime_describe_resource",
    "oneuptime_whoami",
    "search_docs",
    "read_docs",
];

/// Checks whether a tool belongs to a named toolset (`toolMatchesToolset`): every tool is in
/// `all`, the curated ones in `core`, and the helpers in every domain toolset.
fn tool_matches_toolset(tool: &McpToolDescriptor, toolset: &str) -> bool {
    match toolset {
        "all" => true,
        "core" => CORE_TOOL_NAMES.contains(&tool.name.as_str()),
        _ => {
            ALWAYS_INCLUDED_HELPER_TOOLS.contains(&tool.name.as_str())
                || in_domain_toolset(tool, toolset)
        }
    }
}

/// Whether a domain toolset's rule takes a tool, by its name or its table.
fn in_domain_toolset(tool: &McpToolDescriptor, toolset: &str) -> bool {
    let table = tool.table_name.as_deref().unwrap_or("");
    let name = tool.name.as_str();
    if let Some(held) = crate::toolbox::in_toolset(name, toolset) {
        return held;
    }
    match toolset {
        "sre" => {
            name.starts_with("sre_")
                || matches!(
                    name,
                    "list_ai_insights"
                        | "list_code_tasks"
                        | "list_auto_remediation_suggestions"
                        | "get_ai_outcomes"
                        | "get_pull_request_production_verdict"
                )
        }
        "closed-loop" => matches!(
            name,
            "confirm_or_dismiss_insight"
                | "get_ai_outcomes"
                | "list_ai_insights"
                | "list_code_tasks"
                | "list_auto_remediation_suggestions"
                | "record_deployment"
                | "start_code_task"
                | "trigger_runbook"
                | "trigger_workflow"
                | "get_pull_request_production_verdict"
                | "watch_pull_request_in_production"
        ),
        "incidents" => {
            table.starts_with("Incident")
                || table == "Label"
                || matches!(
                    name,
                    "acknowledge_incident"
                        | "resolve_incident"
                        | "add_incident_note"
                        | "oneuptime_move_in_list"
                        | "list_auto_remediation_suggestions"
                )
        }
        "alerts" => {
            table.starts_with("Alert")
                || table == "IncidentAlert"
                || matches!(
                    name,
                    "acknowledge_alert"
                        | "resolve_alert"
                        | "add_alert_note"
                        | "oneuptime_move_in_list"
                        | "list_auto_remediation_suggestions"
                )
        }
        "monitors" => {
            table.starts_with("Monitor")
                || matches!(
                    name,
                    "set_up_website_monitoring"
                        | "set_up_monitor"
                        | "set_up_service_monitor"
                        | "who_is_told"
                )
        }
        "telemetry" => {
            matches!(
                table,
                "LogItemV3"
                    | "MetricItemV3"
                    | "SpanItemV3"
                    | "ExceptionItemV3"
                    | "MonitorLogV4"
                    | "ChangeEventV1"
                    | "Service"
                    | "ServiceLevelObjective"
                    | "TelemetryException"
                    | "Host"
            ) || matches!(
                name,
                "record_deployment" | "list_ai_insights" | "set_up_service_monitor"
            )
        }
        "on-call" => {
            table.starts_with("OnCallDuty")
                || table == "Team"
                || matches!(
                    name,
                    "who_is_told"
                        | "set_up_paging"
                        | "add_to_on_call_policy"
                        | "invite_people"
                        | "set_how_to_reach_me"
                )
        }
        "status-pages" => {
            table.starts_with("StatusPage")
                || table.starts_with("ScheduledMaintenance")
                || name.starts_with("get_public_status_page_")
                || matches!(name, "publish_status_page" | "add_monitors_to_status_page")
        }
        "slos" => {
            table.contains("ServiceLevelObjective") || table == "Service" || name == "set_up_slo"
        }
        "workflows" => {
            table.starts_with("Workflow")
                || table.starts_with("Runbook")
                || matches!(name, "trigger_runbook" | "trigger_workflow")
        }
        "infrastructure" => {
            matches!(
                table,
                "Host" | "Service" | "Monitor" | "MonitorLogV4" | "KubernetesCluster"
            )
        }
        "security" => {
            table.starts_with("Security")
                || table.starts_with("DetectionRule")
                || table.starts_with("ThreatIntel")
        }
        "data-security" => {
            table.starts_with("DataSecurity")
                || table.starts_with("DataStore")
                || crate::data_security_tools::is_data_security_tool(name)
        }
        "data-observability" => {
            table.starts_with("DataAsset")
                || table.starts_with("DataPipeline")
                || table.starts_with("DataProduct")
                || table.starts_with("DataCheck")
                || name == "get_data_table_freshness"
                || name == "get_data_table_lineage"
        }
        "cloud-costs" => {
            table.starts_with("CloudCost")
                || table.starts_with("CloudBudget")
                || table == "KubernetesCostAllocationV1"
        }
        // `setup`: the toolsets above are every other domain toolset a request can name.
        _ => matches!(
            name,
            "get_setup_health"
                | "apply_setup_health_fix"
                | "set_up_website_monitoring"
                | "set_up_monitor"
                | "set_up_service_monitor"
                | "set_up_slo"
                | "set_up_paging"
                | "add_to_on_call_policy"
                | "set_how_to_reach_me"
                | "invite_people"
                | "publish_status_page"
                | "add_monitors_to_status_page"
                | "who_is_told"
        ),
    }
}

/// The toolsets that hold a tool, as `getToolsetsForTool` names them to a caller that called it
/// outside the toolsets it asked for: the domain toolsets, then `core`. Node names the
/// toolsets whose rule names the tool before those that hold its table; these rules do not
/// tell the two apart, so the domain toolsets come in their own order.
fn toolsets_of(tool: &McpToolDescriptor) -> Vec<&'static str> {
    let mut toolsets: Vec<&'static str> = AVAILABLE_TOOLSETS
        .iter()
        .copied()
        .filter(|ts| !matches!(*ts, "core" | "all") && in_domain_toolset(tool, ts))
        .collect();
    if CORE_TOOL_NAMES.contains(&tool.name.as_str()) {
        toolsets.push("core");
    }
    toolsets
}

/// Why a `tools/call` was not run, as Node's tool handler says it (`resolveUnavailableTool`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolCallRefusal {
    /// A tool the server's write policy took off: answered in-band, as an error result, so the
    /// agent reads why.
    TurnedOff(WritePolicy),
    /// A tool in toolsets the request did not name: a JSON-RPC "Method not found".
    NotInToolsets {
        /// The tool asked for.
        name: String,
        /// The toolsets that hold it.
        toolsets: Vec<&'static str>,
    },
    /// No tool of that name: a JSON-RPC "Method not found".
    Unknown {
        /// The name asked for.
        name: String,
        /// The closest names the request may call (`findClosestToolNames`).
        suggestions: Vec<String>,
    },
    /// A retired legacy tool alias ([`RETIRED_LEGACY_TOOL_ALIASES`]): answered in-band, as an
    /// error result pointing to its canonical replacement name, so the agent reads that nothing
    /// was done and why.
    NotOfferedYet {
        /// The tool asked for.
        name: String,
        /// Why this server does not offer it, and where that is tracked.
        waits_on: WaitsOn,
    },
}

/// What an agent is told to do after calling a tool this server does not offer yet.
pub const NOT_OFFERED_YET_SUGGESTION: &str = "Do not retry this tool, and do not tell the person it worked: nothing was done. Tell them this OneUptime server does not offer it yet, and do it another way - in the OneUptime dashboard, or with the tools tools/list offers.";

impl ToolCallRefusal {
    /// What the caller is told.
    pub fn message(&self) -> String {
        match self {
            Self::TurnedOff(policy) => policy.refusal().to_string(),
            Self::NotInToolsets { name, toolsets } => match toolsets.split_first() {
                None => format!("Tool '{name}' is not enabled in the requested toolsets. Connect with ?toolsets=all to enable every tool."),
                Some((primary, rest)) => {
                    let hint = match rest.is_empty() {
                        true => " (or use ?toolsets=all)".to_string(),
                        false => format!(" (available in: {}, or use ?toolsets=all)", toolsets.join(", ")),
                    };
                    format!("Tool '{name}' is not enabled in the requested toolsets. Connect with ?toolsets={primary}{hint} to enable it.")
                }
            },
            Self::Unknown { name, suggestions } => {
                let did_you_mean = match suggestions.is_empty() {
                    true => String::new(),
                    false => format!(" Did you mean: {}?", suggestions.join(", ")),
                };
                format!("Unknown tool: {name}.{did_you_mean} Use 'oneuptime_list_resources' or 'oneuptime_help' to see available tools.")
            }
            Self::NotOfferedYet { name, waits_on } => match waits_on.issue {
                Some(issue) => format!(
                    "The '{name}' tool is not available on this OneUptime server yet: {} Nothing was done. It is tracked in {issue}.",
                    waits_on.why
                ),
                None => format!(
                    "The '{name}' tool is not available on this OneUptime server: {} Nothing was done.",
                    waits_on.why
                ),
            },
        }
    }
}

/// The edit distance between two strings, counted in UTF-16 units as JavaScript strings count
/// (`levenshteinDistance`).
fn levenshtein_distance(a: &[u16], b: &[u16]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// A name's lowercase words, split at anything that is not a letter or digit.
fn name_tokens(lower: &str) -> Vec<&str> {
    lower
        .split(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit())
        .filter(|token| !token.is_empty())
        .collect()
}

/// Up to `max_results` tool names closest to `query`, as Node's `findClosestToolNames` scores
/// them: edit distance and shared words, and a bonus when one name holds the other; the best
/// first, ties in collation order.
pub fn find_closest_tool_names(
    query: &str,
    candidates: &[&str],
    max_results: usize,
) -> Vec<String> {
    let needle = query.trim_matches(is_js_whitespace).to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let needle_units = utf16(&needle);
    let needle_tokens: Vec<&str> = name_tokens(&needle);
    let mut needle_token_set: Vec<&str> = Vec::new();
    for token in &needle_tokens {
        if !needle_token_set.contains(token) {
            needle_token_set.push(token);
        }
    }
    let mut scored: Vec<(f64, &str)> = Vec::new();
    for candidate in candidates {
        let lower = candidate.to_lowercase();
        let lower_units = utf16(&lower);
        let max_len = needle_units.len().max(lower_units.len());
        let distance = levenshtein_distance(&needle_units, &lower_units);
        let edit_sim = 1.0 - distance as f64 / max_len as f64;
        let candidate_tokens = name_tokens(&lower);
        let mut matched = 0.0;
        for token in &candidate_tokens {
            if needle_token_set.contains(token) {
                matched += 1.0;
                continue;
            }
            let near = needle_token_set.iter().any(|nt| {
                nt.encode_utf16().count() >= 3
                    && (token.starts_with(nt)
                        || nt.starts_with(token)
                        || levenshtein_distance(&utf16(nt), &utf16(token)) <= 1)
            });
            if near {
                matched += 0.7;
            }
        }
        let mut union: Vec<&str> = needle_token_set.clone();
        for token in &candidate_tokens {
            if !union.contains(token) {
                union.push(token);
            }
        }
        let token_sim = matched / union.len().max(1) as f64;
        let contains_bonus = match lower.contains(&needle) || needle.contains(&lower) {
            true => 0.2,
            false => 0.0,
        };
        let score = edit_sim * 0.55 + token_sim * 0.45 + contains_bonus;
        if score >= 0.45 {
            scored.push((score, candidate));
        }
    }
    scored.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| collation_key(a.1).cmp(&collation_key(b.1)))
    });
    scored
        .into_iter()
        .take(max_results)
        .map(|(_, name)| name.to_string())
        .collect()
}

/// A tool name's order as `localeCompare` sorts it: ICU's root collation puts `_` before the
/// digits and the digits before the letters, where byte order puts the digits first.
fn collation_key(name: &str) -> Vec<u32> {
    name.chars()
        .map(|c| match c {
            '_' => 0,
            '0'..='9' => 1 + (u32::from(c) - u32::from('0')),
            'a'..='z' => 11 + (u32::from(c) - u32::from('a')),
            other => 100 + u32::from(other),
        })
        .collect()
}

// ============================================================================
// 3. Schema-IR Dynamic Tool Generator & Catalog
// ============================================================================

/// Preserved `ModelApiName` singular mapping for renamed tables (matching `ModelApiName.ts`).
const API_SINGULAR_NAMES: &[(&str, &str)] = &[
    ("On-Call Schedule", "On-Call Policy Schedule"),
    ("Maintenance Event", "Scheduled Maintenance Event"),
    ("Ingestion Key", "Telemetry Ingestion Key"),
    ("Docker Swarm Cluster", "DockerSwarm Cluster"),
];

fn api_singular_name(singular_name: &str) -> &str {
    API_SINGULAR_NAMES
        .iter()
        .find(|(name, _)| *name == singular_name)
        .map_or(singular_name, |(_, api)| api)
}

/// Converts a display/table name into a canonical snake_case MCP tool suffix.
pub fn sanitize_tool_suffix(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_underscore = true;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_underscore = false;
        } else if !prev_underscore {
            out.push('_');
            prev_underscore = true;
        }
    }
    out.trim_matches('_').to_string()
}

/// The JSON Schema type of a Postgres column, as `ModelSchema.ts` types it: from Common's
/// `TableColumnType` value as ou-schema-ir holds it (`"Positive Number"`, not the enum key
/// `PositiveNumber`) or, for a column without one, from its SQL type.
fn pg_column_json_type(column_type: Option<&str>, sql_type: &str) -> &'static str {
    match column_type.unwrap_or(sql_type) {
        "Boolean" | "bool" | "boolean" => "boolean",
        "Small Number" | "Small Positive Number" | "smallint" | "int2" => "integer",
        "Number"
        | "Positive Number"
        | "Big Number"
        | "Big Positive Number"
        | "Port"
        | "int4"
        | "int8"
        | "integer"
        | "bigint"
        | "float8"
        | "numeric"
        | "decimal"
        | "double precision" => "number",
        "JSON" | "Monitor Steps" | "jsonb" | "json" => "object",
        "Entity Array" => "array",
        _ => "string",
    }
}

fn pg_column_json_schema(col: &PgColumnDescriptor) -> Value {
    match pg_column_json_type(col.column_type, col.sql_type) {
        // A model's provider refuses a list that does not say what is in it: here, records.
        "array" => json!({
            "type": "array",
            "items": { "type": "object", "properties": { "id": { "type": "string" } } }
        }),
        kind => json!({ "type": kind }),
    }
}

fn is_column_readable(col: &PgColumnDescriptor) -> bool {
    !col.secret && !col.hashed && !col.read_permissions().is_empty()
}

fn is_column_creatable(col: &PgColumnDescriptor) -> bool {
    !col.computed
        && !col.primary
        && col.server_owned != Some("always")
        && !col.create_permissions().is_empty()
}

/// Whether an update may set `col` of `table`: not a column only OneUptime writes, nor one it
/// keeps once the record exists that its record's update hooks do not move the record for yet
/// (`ou_schema_ir::AFTER_CREATE_COLUMNS_AN_UPDATE_SETS`), and one some permission may update.
fn is_column_updatable(table: &PgTableDescriptor, col: &PgColumnDescriptor) -> bool {
    !col.computed
        && !col.primary
        && col.server_owned != Some("always")
        && !is_after_create_column_kept_from_updates(table.table_name, col)
        && !col.update_permissions().is_empty()
}

/// The MCP tool registry compiled from `ou-schema-ir`. Tools only: Node's MCP server offers no
/// resources or prompts (`createMCPServerInstance` declares the tools capability alone).
#[derive(Debug)]
pub struct McpCatalog {
    tools: Vec<McpToolDescriptor>,
    by_name: HashMap<String, usize>,
    /// The tools OneUptime's MCP server offers that this one does not offer yet, each with why:
    /// never listed, and refused when called.
    not_offered: BTreeMap<String, WaitsOn>,
    pg_mcp_table_count: usize,
    ch_mcp_table_count: usize,
}

impl Default for McpCatalog {
    fn default() -> Self {
        Self::build_from_schema_ir()
    }
}

impl McpCatalog {
    /// Dynamically builds the entire MCP catalog from `ou-schema-ir` (`PgTableDescriptor::enable_mcp`
    /// and `ChTableDescriptor::enable_mcp`) plus curated static SRE/Ops/Docs/Public tools.
    pub fn build_from_schema_ir() -> Self {
        let mut tools = Vec::new();
        let mut by_name: HashMap<String, usize> = HashMap::new();
        // The first tool of a name is kept (`generateAllTools` skips a later one of the same).
        let mut push_unique = |tool: McpToolDescriptor| {
            by_name.entry(tool.name.clone()).or_insert_with(|| {
                tools.push(tool);
                tools.len() - 1
            });
        };

        // 1. Curated static tool families first (canonical names & annotations)
        for static_tool in build_curated_static_tools() {
            push_unique(static_tool);
        }

        // 2. Dynamic Postgres DatabaseModels (`enable_mcp == true`)
        let mut pg_mcp_table_count = 0usize;
        for table in pg_tables() {
            if !table.enable_mcp || table.crud_api_path.is_none() {
                continue;
            }
            pg_mcp_table_count += 1;
            for tool in generate_pg_model_tools(table) {
                push_unique(tool);
            }
        }

        // 3. Dynamic ClickHouse AnalyticsModels (`enable_mcp == true`): the telemetry tools, a
        // `list_` and a `count_` each, which read the model's analytics route as the caller.
        let mut ch_mcp_table_count = 0usize;
        for table in ch_tables() {
            if !table.enable_mcp || table.crud_api_path.is_none() {
                continue;
            }
            ch_mcp_table_count += 1;
            for tool in crate::telemetry_tools::telemetry_tools_of(table) {
                push_unique(tool);
            }
        }
        let mut not_offered: BTreeMap<String, WaitsOn> = RETIRED_LEGACY_TOOL_ALIASES
            .iter()
            .map(|name| ((*name).to_string(), waits_on(name)))
            .collect();
        // A tool this server offers is never also said to be missing.
        not_offered.retain(|name, _| !by_name.contains_key(name));

        Self {
            tools,
            by_name,
            not_offered,
            pg_mcp_table_count,
            ch_mcp_table_count,
        }
    }

    /// Why this server does not offer `name` yet, and where that is tracked, when it is one of
    /// OneUptime's MCP tools that this server does not offer yet (#14465).
    pub fn not_offered_yet(&self, name: &str) -> Option<WaitsOn> {
        self.not_offered.get(name).copied()
    }

    /// The names of OneUptime's MCP tools that this server does not offer yet, sorted.
    pub fn tools_not_offered_yet(&self) -> Vec<&str> {
        self.not_offered.keys().map(String::as_str).collect()
    }

    /// Total number of tools registered in the full catalog.
    pub fn total_tool_count(&self) -> usize {
        self.tools.len()
    }

    /// Number of `@EnableMCP` Postgres tables compiled from `ou-schema-ir`.
    pub fn pg_mcp_table_count(&self) -> usize {
        self.pg_mcp_table_count
    }

    /// Number of `@EnableMCP` ClickHouse tables compiled from `ou-schema-ir`.
    pub fn ch_mcp_table_count(&self) -> usize {
        self.ch_mcp_table_count
    }

    /// Looks up any tool by exact name across the entire catalog.
    pub fn find_tool(&self, name: &str) -> Option<&McpToolDescriptor> {
        self.by_name.get(name).map(|&idx| &self.tools[idx])
    }

    /// The tools a request is offered in `tools/list` and `GET /mcp/tools`, as Node's
    /// `resolveRequestTools` picks them from those the write policy leaves: the toolsets it
    /// named, or the curated `core` profile when it named none. Who is asking does not change
    /// the list; a call is refused when it is made.
    ///
    /// Node lists every tool when it has 60 or fewer altogether; a catalog built from the
    /// schema has hundreds, so that branch is not carried here.
    pub fn list_tools(
        &self,
        explicit_toolsets: Option<&[&str]>,
        policy: WritePolicy,
    ) -> Vec<&McpToolDescriptor> {
        let toolsets = explicit_toolsets.unwrap_or(&["core"]);
        self.tools
            .iter()
            .filter(|t| policy.allows_tool(t))
            .filter(|t| toolsets.iter().any(|ts| tool_matches_toolset(t, ts)))
            .collect()
    }

    /// The tool a `tools/call` names, when the request may call it: one the write policy leaves
    /// and - when the request named toolsets - in one of them. With no toolsets named, every
    /// tool the policy leaves may be called by name, though only `core` is listed.
    ///
    /// Refused as Node's `resolveUnavailableTool` refuses one: a tool the policy took off is
    /// said to be off, one in toolsets the request did not name says which, and a name that
    /// is no tool suggests the closest of those it may call. One of OneUptime's tools that this
    /// server does not offer yet is said to be so (#14465).
    pub fn resolve_callable_tool(
        &self,
        name: &str,
        explicit_toolsets: Option<&[&str]>,
        policy: WritePolicy,
    ) -> Result<&McpToolDescriptor, ToolCallRefusal> {
        let in_toolsets = |tool: &McpToolDescriptor| {
            explicit_toolsets.is_none_or(|ts| ts.iter().any(|set| tool_matches_toolset(tool, set)))
        };
        match self.find_tool(name) {
            Some(tool) if !policy.allows_tool(tool) => Err(ToolCallRefusal::TurnedOff(policy)),
            Some(tool) if in_toolsets(tool) => Ok(tool),
            Some(tool) => Err(ToolCallRefusal::NotInToolsets {
                name: name.to_string(),
                toolsets: toolsets_of(tool),
            }),
            None => {
                if let Some(waits_on) = self.not_offered_yet(name) {
                    return Err(ToolCallRefusal::NotOfferedYet {
                        name: name.to_string(),
                        waits_on,
                    });
                }
                let callable: Vec<&str> = self
                    .tools
                    .iter()
                    .filter(|t| policy.allows_tool(t) && in_toolsets(t))
                    .map(|t| t.name.as_str())
                    .collect();
                Err(ToolCallRefusal::Unknown {
                    name: name.to_string(),
                    suggestions: find_closest_tool_names(name, &callable, 5),
                })
            }
        }
    }

    /// Describes a Postgres or ClickHouse table's columns, permissions, and CRUD API path.
    pub fn describe_resource(&self, table_name: &str) -> Option<Value> {
        if let Some(pg) = find_pg_table(table_name) {
            let cols: Vec<Value> = pg
                .columns()
                .iter()
                .map(|c| {
                    json!({
                        "name": c.name,
                        "sqlType": c.sql_type,
                        "columnType": c.column_type,
                        "required": c.required,
                        "readable": is_column_readable(c),
                        "creatable": is_column_creatable(c),
                        "updatable": is_column_updatable(pg, c),
                        "secret": c.secret
                    })
                })
                .collect();
            let mut described = json!({
                "kind": "postgres",
                "tableName": pg.table_name,
                "singularName": pg.singular_name,
                "pluralName": pg.plural_name,
                "crudApiPath": pg.crud_api_path,
                "enableMcp": pg.enable_mcp,
                "tenantColumn": pg.tenant_column,
                "accessControlColumn": pg.access_control_column,
                "columns": cols
            });
            if let Some(asks) = describe_writes_that_ask_a_person(pg.table_name) {
                described["asksAPerson"] = Value::String(asks);
            }
            return Some(described);
        }
        if let Some(ch) = ou_schema_ir::find_ch_table(table_name) {
            let cols: Vec<Value> = ch
                .columns()
                .iter()
                .map(|c| {
                    json!({
                        "key": c.key,
                        "columnType": c.column_type,
                        "clickhouseType": c.clickhouse_type,
                        "required": c.required
                    })
                })
                .collect();
            return Some(json!({
                "kind": "clickhouse",
                "tableName": ch.table_name,
                "singularName": ch.singular_name,
                "pluralName": ch.plural_name,
                "crudApiPath": ch.crud_api_path,
                "defaultSortColumn": ch.default_sort_column,
                "enableMcp": ch.enable_mcp,
                "tools": telemetry_tool_names(ch.plural_name),
                "columns": cols
            }));
        }
        None
    }

    /// The table a resource's name names, in any form (`IncidentSeverity`, `Incident Severity`,
    /// `incident_severities`), or the name of one of its tools (`list_incidents`)
    /// (`findResource`).
    pub fn resolve_resource(&self, name: &str) -> Option<&'static str> {
        let wanted = crate::workflow_tools::tool_name_form(name);
        if wanted.is_empty() {
            return None;
        }
        let named = |names: &[&str]| {
            names
                .iter()
                .any(|n| crate::workflow_tools::tool_name_form(n) == wanted)
        };
        if let Some(table) = self
            .find_tool(&wanted)
            .and_then(|t| t.table_name.as_deref())
        {
            if let Some(pg) = pg_tables().iter().find(|t| t.table_name == table) {
                return Some(pg.table_name);
            }
        }
        if let Some(pg) = pg_tables().iter().filter(|t| t.enable_mcp).find(|t| {
            named(&[
                t.table_name,
                t.singular_name,
                t.plural_name,
                api_singular_name(t.singular_name),
            ])
        }) {
            return Some(pg.table_name);
        }
        ch_tables()
            .iter()
            .filter(|t| t.enable_mcp)
            .find(|t| {
                let plural = sanitize_tool_suffix(t.plural_name);
                named(&[t.table_name, t.singular_name, t.plural_name])
                    || wanted == format!("list_{plural}")
                    || wanted == format!("count_{plural}")
            })
            .map(|t| t.table_name)
    }

    /// `oneuptime_describe_resource`'s answer: the fields of the resource `resource` names (or,
    /// as this server took it before, `tableName`).
    pub fn describe_resource_answer(
        &self,
        arguments: &Map<String, Value>,
    ) -> Result<Value, String> {
        let name = arguments
            .get("resource")
            .or_else(|| arguments.get("tableName"));
        name.and_then(Value::as_str)
            .and_then(|wanted| self.resolve_resource(wanted))
            .and_then(|table| self.describe_resource(table))
            .ok_or_else(|| {
                format!(
                    "Unknown resource {}. Use oneuptime_list_resources to see the resources.",
                    name.map_or_else(|| "undefined".to_owned(), Value::to_string)
                )
            })
    }

    /// `oneuptime_list_resources`' answer: the resources whose tools this server offers, and the
    /// telemetry, with the tools that read it.
    pub fn list_resources_answer(&self) -> Value {
        let pg: Vec<&str> = pg_tables()
            .iter()
            .filter(|t| t.enable_mcp)
            .map(|t| t.table_name)
            .collect();
        let telemetry: Vec<Value> = ch_tables()
            .iter()
            .filter(|t| t.enable_mcp && t.crud_api_path.is_some())
            .map(|t| {
                json!({
                    "name": t.table_name,
                    "singularName": t.singular_name,
                    "pluralName": t.plural_name,
                    "tools": telemetry_tool_names(t.plural_name),
                })
            })
            .collect();
        json!({
            "postgresTables": pg,
            "telemetryTables": telemetry,
        })
    }

    /// The toolsets other than `core` and `all` that list `tool` (`getToolsetsForTool`).
    pub fn domain_toolsets_of(&self, tool: &McpToolDescriptor) -> Vec<&'static str> {
        AVAILABLE_TOOLSETS
            .iter()
            .copied()
            .filter(|t| *t != "core" && *t != "all" && in_domain_toolset(tool, t))
            .collect()
    }
}

fn generate_pg_model_tools(table: &PgTableDescriptor) -> Vec<McpToolDescriptor> {
    let singular_api = api_singular_name(table.singular_name);
    let singular_slug = sanitize_tool_suffix(singular_api);
    let plural_slug = sanitize_tool_suffix(table.plural_name);
    let crud_path = table.crud_api_path.map(ToString::to_string);

    let readable_cols: Vec<String> = table
        .columns()
        .iter()
        .filter(|c| is_column_readable(c))
        .map(|c| c.name.to_string())
        .collect();

    let mut create_props = Map::new();
    let mut create_required = Vec::new();
    let mut update_props = Map::new();
    for col in table.columns() {
        if is_column_creatable(col) {
            create_props.insert(col.name.to_string(), pg_column_json_schema(col));
            if col.required && !col.nullable && col.name != "projectId" {
                create_required.push(Value::String(col.name.to_string()));
            }
        }
        if is_column_updatable(table, col) {
            update_props.insert(col.name.to_string(), pg_column_json_schema(col));
        }
    }

    let mut tools = Vec::with_capacity(6);

    // 1. create_<singular>
    if !table.create_permissions().is_empty() && !create_props.is_empty() {
        let mut data_schema = Map::new();
        data_schema.insert("type".to_string(), json!("object"));
        data_schema.insert("properties".to_string(), Value::Object(create_props));
        let required = (!create_required.is_empty())
            .then(|| ("required".to_string(), Value::Array(create_required)));
        data_schema.extend(required);
        let mut properties = Map::new();
        properties.insert("data".to_string(), Value::Object(data_schema));
        // An incident's or an alert's owners go beside its fields (`buildOwnersOnCreateProperties`).
        if takes_owners_on_create(table.table_name) {
            for key in [OWNER_USERS_ON_CREATE_KEY, OWNER_TEAMS_ON_CREATE_KEY] {
                properties.insert(
                    key.to_string(),
                    json!({ "type": "array", "items": { "type": "string" } }),
                );
            }
        }
        tools.push(McpToolDescriptor {
            name: format!("create_{singular_slug}"),
            description: format!(
                "Create a {}. projectId comes from your credentials.",
                table.singular_name
            ),
            input_schema: json!({
                "type": "object",
                "properties": Value::Object(properties),
                "required": ["data"]
            }),
            annotations: ToolAnnotations {
                title: format!("Create {}", table.singular_name),
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            access: McpToolAccess::Write,
            operation: McpOperation::Create,
            table_name: Some(table.table_name.to_string()),
            crud_api_path: crud_path.clone(),
            required_permissions: table
                .create_permissions()
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            readable_columns: readable_cols.clone(),
            is_analytics: false,
        });
    }

    // 2. get_<singular>. The read tools (2-4) are generated for every table, as Node's are.
    tools.push(McpToolDescriptor {
        name: format!("get_{singular_slug}"),
        description: format!("Get a {} by ID.", table.singular_name),
        input_schema: json!({
            "type": "object",
            "properties": { "id": { "type": "string" } },
            "required": ["id"]
        }),
        annotations: ToolAnnotations {
            title: format!("Get {}", table.singular_name),
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: true,
            open_world_hint: false,
        },
        access: McpToolAccess::Read,
        operation: McpOperation::Read,
        table_name: Some(table.table_name.to_string()),
        crud_api_path: crud_path.clone(),
        required_permissions: table
            .read_permissions()
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        readable_columns: readable_cols.clone(),
        is_analytics: false,
    });

    // 3. list_<plural>
    tools.push(McpToolDescriptor {
        name: format!("list_{plural_slug}"),
        description: format!("List {}.", table.plural_name),
        input_schema: json!({
            "type": "object",
            "properties": {
                "query": { "type": "object", "additionalProperties": true },
                "limit": { "type": "integer", "minimum": 1, "maximum": LIST_MAX_LIMIT, "default": LIST_DEFAULT_LIMIT },
                "skip": { "type": "integer", "minimum": 0, "default": 0 }
            }
        }),
        annotations: ToolAnnotations {
            title: format!("List {}", table.plural_name),
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: true,
            open_world_hint: false,
        },
        access: McpToolAccess::Read,
        operation: McpOperation::List,
        table_name: Some(table.table_name.to_string()),
        crud_api_path: crud_path.clone(),
        required_permissions: table
            .read_permissions()
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        readable_columns: readable_cols.clone(),
        is_analytics: false,
    });

    // 4. count_<plural>
    tools.push(McpToolDescriptor {
        name: format!("count_{plural_slug}"),
        description: format!("Count {}.", table.plural_name),
        input_schema: json!({
            "type": "object",
            "properties": {
                "query": { "type": "object", "additionalProperties": true }
            }
        }),
        annotations: ToolAnnotations {
            title: format!("Count {}", table.plural_name),
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: true,
            open_world_hint: false,
        },
        access: McpToolAccess::Read,
        operation: McpOperation::Count,
        table_name: Some(table.table_name.to_string()),
        crud_api_path: crud_path.clone(),
        required_permissions: table
            .read_permissions()
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        readable_columns: readable_cols.clone(),
        is_analytics: false,
    });

    // 5. update_<singular> — OMITTED if model has 0 updatable columns!
    if !table.update_permissions().is_empty() && !update_props.is_empty() {
        tools.push(McpToolDescriptor {
            name: format!("update_{singular_slug}"),
            description: format!("Update a {} by ID.", table.singular_name),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "data": { "type": "object", "properties": Value::Object(update_props) }
                },
                "required": ["id", "data"]
            }),
            annotations: ToolAnnotations {
                title: format!("Update {}", table.singular_name),
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            access: McpToolAccess::Write,
            operation: McpOperation::Update,
            table_name: Some(table.table_name.to_string()),
            crud_api_path: crud_path.clone(),
            required_permissions: table
                .update_permissions()
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            readable_columns: readable_cols.clone(),
            is_analytics: false,
        });
    }

    // 6. delete_<singular>
    if !table.delete_permissions().is_empty() {
        tools.push(McpToolDescriptor {
            name: format!("delete_{singular_slug}"),
            description: format!("Delete a {} by ID.", table.singular_name),
            input_schema: json!({
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "required": ["id"]
            }),
            annotations: ToolAnnotations {
                title: format!("Delete {}", table.singular_name),
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: true,
                open_world_hint: false,
            },
            access: McpToolAccess::Write,
            operation: McpOperation::Delete,
            table_name: Some(table.table_name.to_string()),
            crud_api_path: crud_path,
            required_permissions: table
                .delete_permissions()
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            readable_columns: readable_cols,
            is_analytics: false,
        });
    }

    tools
}

/// The tools that read a telemetry model, by what they do (`getResourceTools`).
fn telemetry_tool_names(plural_name: &str) -> Value {
    let plural = sanitize_tool_suffix(plural_name);
    json!({ "list": format!("list_{plural}"), "count": format!("count_{plural}") })
}

fn static_tool(
    name: &str,
    title: &str,
    description: &str,
    access: McpToolAccess,
    input_schema: Value,
) -> McpToolDescriptor {
    let read_only = !matches!(access, McpToolAccess::Write);
    McpToolDescriptor {
        name: name.to_string(),
        description: description.to_string(),
        input_schema,
        annotations: ToolAnnotations {
            title: title.to_string(),
            read_only_hint: read_only,
            destructive_hint: false,
            idempotent_hint: read_only,
            open_world_hint: false,
        },
        access,
        operation: McpOperation::Custom,
        table_name: None,
        crud_api_path: None,
        required_permissions: Vec::new(),
        readable_columns: Vec::new(),
        is_analytics: false,
    }
}

/// All hand-written MCP tools offered by this server: helpers, `oneuptime_call_read_tool`,
/// workflow/setup/closed-loop/SRE/data-security tools, public status page tools, and docs tools.
/// Earlier superseded alias names are excluded via [`RETIRED_LEGACY_TOOL_ALIASES`] and return a
/// clear error pointing to their canonical names (#14465).
fn build_curated_static_tools() -> Vec<McpToolDescriptor> {
    let empty_obj = json!({ "type": "object", "properties": {} });

    vec![
        static_tool(
            "oneuptime_help",
            "OneUptime Help",
            "Overview of OneUptime MCP toolsets and usage.",
            McpToolAccess::Public,
            empty_obj.clone(),
        ),
        static_tool(
            "oneuptime_list_resources",
            "List Resources",
            "List MCP-enabled OneUptime resources and toolsets.",
            McpToolAccess::Public,
            json!({ "type": "object", "properties": { "toolset": { "type": "string" } } }),
        ),
        static_tool(
            "oneuptime_describe_resource",
            "Describe Resource",
            "Get the fields of one OneUptime resource: what each means, and how to filter, sort and select on it. Use it before filtering or sorting a list_ or count_ tool, or to understand a field of a create_ or update_ tool.",
            McpToolAccess::Public,
            json!({
                "type": "object",
                "properties": {
                    "resource": {
                        "type": "string",
                        "description": "The resource, or any of its tools. Examples: \"Incident\", \"list_incidents\".",
                    },
                },
                "required": ["resource"],
            }),
        ),
        static_tool(
            "oneuptime_whoami",
            "Who Am I",
            "Identify the authenticated principal, project, and scopes.",
            McpToolAccess::Read,
            empty_obj,
        ),
        static_tool(
            CALL_READ_TOOL_NAME,
            "Call Read-Only Tool",
            "Call any project read-only tool outside core (get_*, list_*, count_*). Discover names with oneuptime_list_resources and fields with oneuptime_describe_resource. Refuses writes.",
            McpToolAccess::Read,
            json!({
                "type": "object",
                "properties": {
                    "tool": {
                        "type": "string",
                        "description": "Read-only tool name, such as list_security_events or get_runbook.",
                    },
                    "arguments": {
                        "type": "object",
                        "description": "Arguments for the target tool.",
                        "additionalProperties": true,
                    },
                },
                "required": ["tool"],
                "additionalProperties": false,
            }),
        ),
    ]
    .into_iter()
    .chain(crate::workflow_tools::workflow_tool_descriptors())
    .chain(crate::setup_health_tool::setup_health_tool_descriptors())
    .chain(crate::data_table_tools::data_table_tool_descriptors())
    .chain(crate::setup_tools::setup_tool_descriptors())
    .chain(crate::data_security_tools::data_security_tool_descriptors())
    .chain(crate::public_status_page_tools::public_status_page_tool_descriptors())
    .chain(crate::closed_loop_tools::closed_loop_tool_descriptors())
    .chain(crate::toolbox::descriptors())
    .chain(crate::docs_tools::docs_tool_descriptors())
    .collect()
}

/// `oneuptime_call_read_tool` (`CALL_READ_TOOL_NAME`): runs a read-only tool outside the
/// toolsets a client listed.
pub const CALL_READ_TOOL_NAME: &str = "oneuptime_call_read_tool";

#[cfg(test)]
mod column_type_tests {
    use super::*;
    use ou_testkit::tool_schemas::lists_without_items;

    /// `#17310`: a client hands these schemas to its model, and OpenAI and Azure OpenAI refuse a
    /// whole request for one list, in whichever tool, that does not say what is in it.
    #[test]
    fn every_list_a_tool_takes_says_what_is_in_it() {
        for tool in McpCatalog::build_from_schema_ir().tools {
            let refused = lists_without_items(&tool.input_schema);
            assert!(refused.is_empty(), "{}: {refused:?}", tool.name);
        }
    }

    #[test]
    fn postgres_columns_are_typed_by_their_table_column_type_value() {
        for (column_type, expected) in [
            ("Boolean", "boolean"),
            ("Small Number", "integer"),
            ("Small Positive Number", "integer"),
            ("Number", "number"),
            ("Positive Number", "number"),
            ("Big Number", "number"),
            ("Big Positive Number", "number"),
            ("JSON", "object"),
            ("Monitor Steps", "object"),
            ("Object ID", "string"),
            ("Date", "string"),
            ("Long Text", "string"),
        ] {
            assert_eq!(pg_column_json_type(Some(column_type), "varchar"), expected);
        }
        assert_eq!(pg_column_json_type(None, "int8"), "number");
        assert_eq!(pg_column_json_type(None, "smallint"), "integer");
        assert_eq!(pg_column_json_type(None, "jsonb"), "object");
        assert_eq!(pg_column_json_type(Some("Entity Array"), "uuid"), "array");
    }
}
