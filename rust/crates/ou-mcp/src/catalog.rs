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

use async_trait::async_trait;
use ou_schema_ir::{
    ch_tables, find_pg_table, pg_tables, schema_summary, ChColumnDescriptor, ChTableDescriptor,
    PgColumnDescriptor, PgTableDescriptor,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Default pagination limit for MCP `list_*` tools.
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
    /// Serializes this tool into the compact wire format returned by `tools/list`.
    pub fn to_mcp_wire_json(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": self.input_schema,
            "annotations": self.annotations
        })
    }

    /// True if this tool is a destructive deletion operation.
    pub const fn is_destructive(&self) -> bool {
        matches!(self.operation, McpOperation::Delete) || self.annotations.destructive_hint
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
    /// Returns `true` when `tool` is allowed under this server policy and caller's `can_write`.
    pub const fn allows_tool(&self, tool: &McpToolDescriptor, credential_can_write: bool) -> bool {
        if self.read_only && tool.is_mutating() {
            return false;
        }
        if !self.allow_destructive && tool.is_destructive() {
            return false;
        }
        if !credential_can_write && tool.is_mutating() {
            return false;
        }
        true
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

/// Parses a comma-separated `?toolsets=a,b` query parameter into normalized toolset names.
pub fn parse_toolsets_param(raw: Option<&str>) -> Result<Option<Vec<&'static str>>, String> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for part in s.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(norm) = normalize_toolset_name(trimmed) else {
            return Err(format!(
                "Unknown MCP toolset '{trimmed}'. Valid toolsets: {}",
                AVAILABLE_TOOLSETS.join(", ")
            ));
        };
        if seen.insert(norm) {
            out.push(norm);
        }
    }
    if out.is_empty() {
        Ok(None)
    } else {
        Ok(Some(out))
    }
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
    // Flagship SRE Intelligence tools (6)
    "sre_trace_waterfall",
    "sre_metric_anomaly",
    "sre_top_exceptions",
    "sre_log_histogram",
    "sre_profile_hotspots",
    "sre_recent_changes",
    // SLOs, Services, Hosts, Workflows, Runbooks (5)
    "list_service_level_objectives",
    "list_services",
    "list_hosts",
    "list_workflows",
    "list_runbooks",
];

const ALWAYS_INCLUDED_HELPER_TOOLS: &[&str] = &[
    "oneuptime_help",
    "oneuptime_list_resources",
    "oneuptime_describe_resource",
    "oneuptime_whoami",
    "search_docs",
    "read_docs",
];

/// Checks whether a tool belongs to a named domain toolset.
fn tool_matches_toolset(tool: &McpToolDescriptor, toolset: &str) -> bool {
    if toolset == "all" {
        return true;
    }
    if toolset == "core" {
        return CORE_TOOL_NAMES.contains(&tool.name.as_str());
    }
    if ALWAYS_INCLUDED_HELPER_TOOLS.contains(&tool.name.as_str()) {
        return true;
    }
    let table = tool.table_name.as_deref().unwrap_or("");
    let name = tool.name.as_str();
    match toolset {
        "sre" => name.starts_with("sre_") || name == "get_ai_investigation",
        "closed-loop" => matches!(
            name,
            "get_ai_investigation"
                | "list_ai_insights"
                | "list_code_tasks"
                | "list_auto_remediations"
                | "record_deployment"
                | "start_code_task"
                | "trigger_runbook"
                | "trigger_workflow"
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
                )
        }
        "monitors" => {
            table.starts_with("Monitor")
                || matches!(name, "set_up_website_monitoring" | "set_up_service_monitor")
        }
        "telemetry" => {
            tool.is_analytics
                || matches!(
                    table,
                    "Service" | "ServiceLevelObjective" | "TelemetryException" | "Host"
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
                        | "set_how_to_reach_me"
                )
        }
        "status-pages" => {
            table.starts_with("StatusPage")
                || table.starts_with("ScheduledMaintenance")
                || name.starts_with("get_public_status_page_")
                || matches!(name, "publish_status_page" | "add_monitors_to_status_page")
        }
        "slos" => table.contains("ServiceLevelObjective") || table == "Service",
        "workflows" => {
            table.starts_with("Workflow")
                || table.starts_with("Runbook")
                || matches!(name, "trigger_runbook" | "trigger_workflow")
        }
        "infrastructure" => {
            matches!(
                table,
                "Host" | "Service" | "Monitor" | "MonitorLog" | "KubernetesCluster"
            )
        }
        "security" => {
            table.starts_with("Security")
                || table.starts_with("DetectionRule")
                || table.starts_with("ThreatIntel")
        }
        "data-security" => table.starts_with("DataSecurity") || table.starts_with("DataStore"),
        "data-observability" => {
            table.starts_with("DataAsset")
                || table.starts_with("DataPipeline")
                || table.starts_with("DataProduct")
                || table.starts_with("DataCheck")
        }
        "cloud-costs" => table.starts_with("CloudCost") || table.starts_with("CloudBudget"),
        "setup" => matches!(
            name,
            "get_setup_health"
                | "set_up_website_monitoring"
                | "set_up_service_monitor"
                | "set_up_paging"
                | "add_to_on_call_policy"
                | "set_how_to_reach_me"
                | "invite_people"
                | "publish_status_page"
                | "add_monitors_to_status_page"
        ),
        _ => false,
    }
}

// ============================================================================
// 2. AlwaysAskWrites Safety Guard (Data Security Human-Approval Refusal)
// ============================================================================

/// Refusal prefix matching `AlwaysAskWrites.ts` so agents know NOT to retry or work around it.
pub const ASKS_IN_EVERY_MODE_REFUSAL_PREFIX: &str =
    "This change always requires human approval in the OneUptime UI";

/// Checks whether a record write violates `AlwaysAskWrites` (high-risk Data Security mutations).
pub fn check_always_ask_writes(
    table_name: &str,
    operation: McpOperation,
    data: Option<&Map<String, Value>>,
) -> Result<(), String> {
    match (table_name, operation) {
        ("DataSecurityIssue", McpOperation::Update) => {
            if let Some(status) = data
                .and_then(|d| d.get("status"))
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase)
            {
                if matches!(
                    status.as_str(),
                    "accepted" | "riskaccepted" | "risk_accepted"
                ) {
                    return Err(format!(
                        "{ASKS_IN_EVERY_MODE_REFUSAL_PREFIX}: accepting a Data Security risk cannot be done over MCP. Open Data Security → Issues in OneUptime."
                    ));
                }
            }
        }
        ("DataSecurityFinding", McpOperation::Update) => {
            let suppressed_bool = data
                .and_then(|d| d.get("isSuppressed"))
                .and_then(Value::as_bool)
                == Some(true);
            let suppressed_status = data
                .and_then(|d| d.get("status"))
                .and_then(Value::as_str)
                .is_some_and(|s| s.eq_ignore_ascii_case("suppressed"));
            if suppressed_bool || suppressed_status {
                return Err(format!(
                    "{ASKS_IN_EVERY_MODE_REFUSAL_PREFIX}: suppressing a Data Security finding must be reviewed in the OneUptime UI."
                ));
            }
        }
        (
            "DataSecurityResidencyRule" | "DataSecurityComplianceSetting",
            McpOperation::Create | McpOperation::Update | McpOperation::Delete,
        ) => {
            return Err(format!(
                "{ASKS_IN_EVERY_MODE_REFUSAL_PREFIX}: changing Data Security compliance/residency policy ({table_name}) must be done by a person in OneUptime."
            ));
        }
        _ => {}
    }
    Ok(())
}

// ============================================================================
// 3. Schema-IR Dynamic Tool Generator & Catalog
// ============================================================================

/// Preserved `ModelApiName` singular mapping for renamed tables (matching `ModelApiName.ts`).
fn api_singular_name(singular_name: &str) -> &str {
    match singular_name {
        "On-Call Schedule" => "On-Call Policy Schedule",
        "Maintenance Event" => "Scheduled Maintenance Event",
        "Ingestion Key" => "Telemetry Ingestion Key",
        "Docker Swarm Cluster" => "DockerSwarm Cluster",
        other => other,
    }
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
    json!({ "type": pg_column_json_type(col.column_type, col.sql_type) })
}

/// The JSON Schema type of a ClickHouse column, from Common's analytics `TableColumnType` value.
/// Not from its ClickHouse type: ou-schema-ir records the arrays, maps and big numbers' as
/// `String` (ExtractSchemaIR.ts matches the enum's keys, not its values), and a `Decimal` is a
/// `Double`.
fn ch_column_json_type(column_type: &str) -> &'static str {
    match column_type {
        "Number" | "Long Number" | "Big Number" | "Decimal" | "UInt8" | "UInt64" | "Port" => {
            "number"
        }
        "Boolean" => "boolean",
        "JSON" | "Map(String, String)" => "object",
        "JSON Array"
        | "Array of Text"
        | "Array of Numbers"
        | "Array of Big Numbers"
        | "Array of Decimals" => "array",
        _ => "string",
    }
}

fn ch_column_json_schema(col: &ChColumnDescriptor) -> Value {
    json!({ "type": ch_column_json_type(col.column_type) })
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

fn is_column_updatable(col: &PgColumnDescriptor) -> bool {
    !col.computed
        && !col.primary
        && col.server_owned != Some("always")
        && col.server_owned != Some("after-create")
        && !col.update_permissions().is_empty()
}

/// MCP Resource descriptor exposed via `resources/list` and `resources/read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpResourceDescriptor {
    /// Resource URI (e.g. `oneuptime://schema/summary`).
    pub uri: String,
    /// Resource display name.
    pub name: String,
    /// Human-readable description.
    pub description: String,
    /// MIME type.
    pub mime_type: String,
}

/// MCP Prompt template descriptor exposed via `prompts/list` and `prompts/get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpPromptDescriptor {
    /// Prompt identifier.
    pub name: String,
    /// Description of what the prompt accomplishes.
    pub description: String,
    /// Expected argument names.
    pub arguments: Vec<McpPromptArgument>,
}

/// Argument definition for an MCP prompt template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpPromptArgument {
    /// Argument name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Whether required.
    pub required: bool,
}

/// Complete MCP tool, resource, and prompt registry compiled from `ou-schema-ir`.
#[derive(Debug)]
pub struct McpCatalog {
    tools: Vec<McpToolDescriptor>,
    by_name: HashMap<String, usize>,
    pg_mcp_table_count: usize,
    ch_mcp_table_count: usize,
    resources: Vec<McpResourceDescriptor>,
    prompts: Vec<McpPromptDescriptor>,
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
        let mut push_unique = |tool: McpToolDescriptor| {
            if !by_name.contains_key(&tool.name) {
                let idx = tools.len();
                by_name.insert(tool.name.clone(), idx);
                tools.push(tool);
            }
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

        // 3. Dynamic ClickHouse AnalyticsModels (`enable_mcp == true`)
        let mut ch_mcp_table_count = 0usize;
        for table in ch_tables() {
            if !table.enable_mcp || table.crud_api_path.is_none() {
                continue;
            }
            ch_mcp_table_count += 1;
            for tool in generate_ch_model_tools(table) {
                push_unique(tool);
            }
        }

        let resources = vec![
            McpResourceDescriptor {
                uri: "oneuptime://schema/summary".to_string(),
                name: "Schema Summary".to_string(),
                description: "Compiled OneUptime Postgres and ClickHouse Schema-IR statistics."
                    .to_string(),
                mime_type: "application/json".to_string(),
            },
            McpResourceDescriptor {
                uri: "oneuptime://schema/tables".to_string(),
                name: "MCP-Enabled Tables".to_string(),
                description: "List of all MCP-enabled Postgres and ClickHouse tables.".to_string(),
                mime_type: "application/json".to_string(),
            },
            McpResourceDescriptor {
                uri: "oneuptime://docs/getting-started".to_string(),
                name: "OneUptime MCP Guide".to_string(),
                description: "Quick reference for toolsets, filters, and read/write policies."
                    .to_string(),
                mime_type: "text/markdown".to_string(),
            },
        ];

        let prompts = vec![
            McpPromptDescriptor {
                name: "investigate_incident".to_string(),
                description: "Guided SRE incident root-cause investigation using logs, traces, metrics, and recent changes.".to_string(),
                arguments: vec![McpPromptArgument {
                    name: "incidentId".to_string(),
                    description: "Incident UUID to investigate".to_string(),
                    required: true,
                }],
            },
            McpPromptDescriptor {
                name: "triage_alert".to_string(),
                description: "Triage a firing alert, inspect correlated telemetry, and propose next steps.".to_string(),
                arguments: vec![McpPromptArgument {
                    name: "alertId".to_string(),
                    description: "Alert UUID to triage".to_string(),
                    required: true,
                }],
            },
            McpPromptDescriptor {
                name: "postmortem_draft".to_string(),
                description: "Draft a blameless postmortem summarizing timeline, root cause, and follow-up actions.".to_string(),
                arguments: vec![McpPromptArgument {
                    name: "incidentId".to_string(),
                    description: "Resolved incident UUID".to_string(),
                    required: true,
                }],
            },
            McpPromptDescriptor {
                name: "slo_burn_analysis".to_string(),
                description: "Analyze SLO error budget burn rate and contributing failing monitors or spans.".to_string(),
                arguments: vec![McpPromptArgument {
                    name: "service".to_string(),
                    description: "Optional service name".to_string(),
                    required: false,
                }],
            },
        ];

        Self {
            tools,
            by_name,
            pg_mcp_table_count,
            ch_mcp_table_count,
            resources,
            prompts,
        }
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

    /// Lists tools for `tools/list` or `GET /mcp/tools`:
    /// - When `explicit_toolsets` is `None`, defaults to the curated `core` profile (`<= 60` tools, `< 64 KiB`).
    /// - Filters out tools forbidden by `policy` and `credential_can_write`.
    pub fn list_tools(
        &self,
        explicit_toolsets: Option<&[&str]>,
        policy: WritePolicy,
        credential_can_write: bool,
    ) -> Vec<&McpToolDescriptor> {
        let effective: Vec<&str> = match explicit_toolsets {
            Some(ts) => ts.to_vec(),
            None => vec!["core"],
        };
        let mut matched: Vec<&McpToolDescriptor> = self
            .tools
            .iter()
            .filter(|t| policy.allows_tool(t, credential_can_write))
            .filter(|t| effective.iter().any(|ts| tool_matches_toolset(t, ts)))
            .collect();

        if explicit_toolsets.is_none() && matched.len() > CORE_TOOLSET_MAX_TOOLS {
            matched.truncate(CORE_TOOLSET_MAX_TOOLS);
        }
        matched
    }

    /// Resolves a tool for `tools/call`:
    /// - When `explicit_toolsets` is `None`, EVERY policy-allowed tool in the full catalog is callable by name!
    /// - When `explicit_toolsets` is `Some(...)`, the tool MUST belong to one of those toolsets.
    pub fn resolve_callable_tool(
        &self,
        name: &str,
        explicit_toolsets: Option<&[&str]>,
        policy: WritePolicy,
        credential_can_write: bool,
    ) -> Result<&McpToolDescriptor, String> {
        let tool = self
            .find_tool(name)
            .ok_or_else(|| format!("Unknown MCP tool '{name}'"))?;
        if let Some(ts) = explicit_toolsets {
            if !ts
                .iter()
                .any(|set_name| tool_matches_toolset(tool, set_name))
            {
                return Err(format!(
                    "Tool '{name}' is not included in the requested toolsets ({}).",
                    ts.join(", ")
                ));
            }
        }
        if !policy.allows_tool(tool, credential_can_write) {
            if !policy.allow_destructive && tool.is_destructive() {
                return Err(format!(
                    "Tool '{name}' is disabled because MCP_ALLOW_DESTRUCTIVE is false."
                ));
            }
            return Err(format!(
                "Tool '{name}' is disabled because this connection or server is read-only."
            ));
        }
        Ok(tool)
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
                        "updatable": is_column_updatable(c),
                        "secret": c.secret
                    })
                })
                .collect();
            return Some(json!({
                "kind": "postgres",
                "tableName": pg.table_name,
                "singularName": pg.singular_name,
                "pluralName": pg.plural_name,
                "crudApiPath": pg.crud_api_path,
                "enableMcp": pg.enable_mcp,
                "tenantColumn": pg.tenant_column,
                "accessControlColumn": pg.access_control_column,
                "columns": cols
            }));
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
                "columns": cols
            }));
        }
        None
    }

    /// Lists MCP resources (`resources/list`).
    pub fn list_resources(&self) -> &[McpResourceDescriptor] {
        &self.resources
    }

    /// Reads an MCP resource by URI (`resources/read`).
    pub fn read_resource(&self, uri: &str) -> Result<(String, String), String> {
        match uri {
            "oneuptime://schema/summary" => {
                let s = schema_summary();
                let txt = serde_json::to_string_pretty(&json!({
                    "schemaSummary": s,
                    "mcpPostgresTables": self.pg_mcp_table_count,
                    "mcpClickhouseTables": self.ch_mcp_table_count,
                    "totalMcpTools": self.tools.len()
                }))
                .unwrap_or_else(|_| "{}".to_string());
                Ok(("application/json".to_string(), txt))
            }
            "oneuptime://schema/tables" => {
                let pg_names: Vec<&str> = pg_tables()
                    .iter()
                    .filter(|t| t.enable_mcp)
                    .map(|t| t.table_name)
                    .collect();
                let ch_names: Vec<&str> = ch_tables()
                    .iter()
                    .filter(|t| t.enable_mcp)
                    .map(|t| t.table_name)
                    .collect();
                let txt = serde_json::to_string_pretty(&json!({
                    "postgres": pg_names,
                    "clickhouse": ch_names
                }))
                .unwrap_or_else(|_| "{}".to_string());
                Ok(("application/json".to_string(), txt))
            }
            "oneuptime://docs/getting-started" => Ok((
                "text/markdown".to_string(),
                "# OneUptime MCP Server\n\nUse `?toolsets=core,incidents,telemetry` to scope tools, or `oneuptime_describe_resource` to inspect fields.".to_string(),
            )),
            other => {
                if let Some(table) = other.strip_prefix("oneuptime://schema/table/") {
                    if let Some(desc) = self.describe_resource(table) {
                        let txt =
                            serde_json::to_string_pretty(&desc).unwrap_or_else(|_| "{}".to_string());
                        return Ok(("application/json".to_string(), txt));
                    }
                }
                Err(format!("Unknown MCP resource URI '{other}'"))
            }
        }
    }

    /// Lists MCP prompts (`prompts/list`).
    pub fn list_prompts(&self) -> &[McpPromptDescriptor] {
        &self.prompts
    }

    /// Renders an MCP prompt (`prompts/get`).
    pub fn get_prompt(&self, name: &str, arguments: &Map<String, Value>) -> Result<Value, String> {
        let Some(prompt) = self.prompts.iter().find(|p| p.name == name) else {
            return Err(format!("Unknown MCP prompt '{name}'"));
        };
        for arg in &prompt.arguments {
            if arg.required
                && arguments
                    .get(&arg.name)
                    .and_then(Value::as_str)
                    .is_none_or(|s| s.trim().is_empty())
            {
                return Err(format!("Missing required prompt argument '{}'", arg.name));
            }
        }
        let text = match name {
            "investigate_incident" => {
                let id = arguments
                    .get("incidentId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                format!("Investigate incident {id}: fetch incident details, recent change events, top exceptions, and correlated traces/logs.")
            }
            "triage_alert" => {
                let id = arguments
                    .get("alertId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                format!("Triage alert {id}: check monitor status, recent anomalies, and determine if an incident should be declared.")
            }
            "postmortem_draft" => {
                let id = arguments
                    .get("incidentId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                format!("Draft a blameless postmortem for incident {id} covering impact, timeline, root cause, and action items.")
            }
            _ => {
                let svc = arguments
                    .get("service")
                    .and_then(Value::as_str)
                    .unwrap_or("all services");
                format!("Analyze SLO burn rate and error budget consumption for {svc}.")
            }
        };
        Ok(json!({
            "description": prompt.description,
            "messages": [{
                "role": "user",
                "content": { "type": "text", "text": text }
            }]
        }))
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
        if is_column_updatable(col) {
            update_props.insert(col.name.to_string(), pg_column_json_schema(col));
        }
    }

    let mut tools = Vec::with_capacity(6);

    // 1. create_<singular>
    if !table.create_permissions().is_empty() && !create_props.is_empty() {
        let mut data_schema = Map::new();
        data_schema.insert("type".to_string(), json!("object"));
        data_schema.insert("properties".to_string(), Value::Object(create_props));
        if !create_required.is_empty() {
            data_schema.insert("required".to_string(), Value::Array(create_required));
        }
        tools.push(McpToolDescriptor {
            name: format!("create_{singular_slug}"),
            description: format!("Create a {}.", table.singular_name),
            input_schema: json!({
                "type": "object",
                "properties": { "data": Value::Object(data_schema) },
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

    // 2. get_<singular>
    if !table.read_permissions().is_empty() {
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
    }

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

fn generate_ch_model_tools(table: &ChTableDescriptor) -> Vec<McpToolDescriptor> {
    let plural_slug = sanitize_tool_suffix(table.plural_name);
    let crud_path = table.crud_api_path.map(ToString::to_string);
    let readable_cols: Vec<String> = table.columns().iter().map(|c| c.key.to_string()).collect();

    let mut filter_props = Map::new();
    for col in table.columns().iter().take(16) {
        filter_props.insert(col.key.to_string(), ch_column_json_schema(col));
    }

    vec![
        McpToolDescriptor {
            name: format!("list_{plural_slug}"),
            description: format!(
                "List {} analytics records (default sort: {}).",
                table.plural_name, table.default_sort_column
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "object", "properties": Value::Object(filter_props), "additionalProperties": true },
                    "sort": { "type": "object", "additionalProperties": { "type": "string", "enum": ["ASC", "DESC"] } },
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
            required_permissions: vec!["ProjectMember".to_string()],
            readable_columns: readable_cols.clone(),
            is_analytics: true,
        },
        McpToolDescriptor {
            name: format!("count_{plural_slug}"),
            description: format!("Count {} analytics records.", table.plural_name),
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
            crud_api_path: crud_path,
            required_permissions: vec!["ProjectMember".to_string()],
            readable_columns: readable_cols,
            is_analytics: true,
        },
    ]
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

fn build_curated_static_tools() -> Vec<McpToolDescriptor> {
    let empty_obj = json!({ "type": "object", "properties": {} });
    let id_obj = json!({ "type": "object", "properties": { "id": { "type": "string" } }, "required": ["id"] });
    let query_obj = json!({ "type": "object", "properties": { "query": { "type": "string" } } });
    let sp_obj = json!({ "type": "object", "properties": { "statusPageUrl": { "type": "string" } }, "required": ["statusPageUrl"] });

    vec![
        // Public helper, docs & public status page tools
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
            "Inspect columns and permissions of a OneUptime table.",
            McpToolAccess::Public,
            json!({ "type": "object", "properties": { "tableName": { "type": "string" } }, "required": ["tableName"] }),
        ),
        static_tool(
            "search_docs",
            "Search Docs",
            "Search OneUptime documentation.",
            McpToolAccess::Public,
            query_obj.clone(),
        ),
        static_tool(
            "read_docs",
            "Read Docs",
            "Read a OneUptime documentation page by slug.",
            McpToolAccess::Public,
            json!({ "type": "object", "properties": { "slug": { "type": "string" } }, "required": ["slug"] }),
        ),
        static_tool(
            "get_public_status_page_overview",
            "Public Status Page Overview",
            "Read public status page overview.",
            McpToolAccess::Public,
            sp_obj.clone(),
        ),
        static_tool(
            "get_public_status_page_incidents",
            "Public Status Page Incidents",
            "Read public status page incidents.",
            McpToolAccess::Public,
            sp_obj.clone(),
        ),
        static_tool(
            "get_public_status_page_scheduled_maintenance",
            "Public Status Page Maintenance",
            "Read public scheduled maintenance.",
            McpToolAccess::Public,
            sp_obj.clone(),
        ),
        static_tool(
            "get_public_status_page_announcements",
            "Public Status Page Announcements",
            "Read public status page announcements.",
            McpToolAccess::Public,
            sp_obj,
        ),
        // Authenticated read-only helper, setup health & SRE intelligence tools
        static_tool(
            "oneuptime_whoami",
            "Who Am I",
            "Identify the authenticated principal, project, and scopes.",
            McpToolAccess::Read,
            empty_obj.clone(),
        ),
        static_tool(
            "oneuptime_call_read_tool",
            "Call Read Tool",
            "Invoke any read-only OneUptime tool by name.",
            McpToolAccess::Read,
            json!({ "type": "object", "properties": { "toolName": { "type": "string" }, "arguments": { "type": "object" } }, "required": ["toolName"] }),
        ),
        static_tool(
            "get_setup_health",
            "Setup Health",
            "Inspect project monitoring, paging, and status page readiness.",
            McpToolAccess::Read,
            empty_obj.clone(),
        ),
        static_tool(
            "who_is_told",
            "Who Is Told",
            "Preview who will be paged for an alert or incident.",
            McpToolAccess::Read,
            empty_obj.clone(),
        ),
        static_tool(
            "sre_trace_waterfall",
            "Trace Waterfall",
            "Inspect distributed trace waterfall spans.",
            McpToolAccess::Read,
            query_obj.clone(),
        ),
        static_tool(
            "sre_metric_anomaly",
            "Metric Anomaly",
            "Detect metric deviations against historical baseline.",
            McpToolAccess::Read,
            query_obj.clone(),
        ),
        static_tool(
            "sre_top_exceptions",
            "Top Exceptions",
            "Rank highest-volume telemetry exceptions.",
            McpToolAccess::Read,
            query_obj.clone(),
        ),
        static_tool(
            "sre_log_histogram",
            "Log Histogram",
            "Bucket logs by severity over time.",
            McpToolAccess::Read,
            query_obj.clone(),
        ),
        static_tool(
            "sre_profile_hotspots",
            "Profile Hotspots",
            "Find CPU and allocation hotspots from continuous profiling.",
            McpToolAccess::Read,
            query_obj.clone(),
        ),
        static_tool(
            "sre_recent_changes",
            "Recent Changes",
            "List recent deployments and infrastructure changes.",
            McpToolAccess::Read,
            query_obj.clone(),
        ),
        static_tool(
            "get_ai_investigation",
            "Get AI Investigation",
            "Read an AI SRE investigation summary and evidence.",
            McpToolAccess::Read,
            id_obj.clone(),
        ),
        static_tool(
            "list_ai_insights",
            "List AI Insights",
            "List proactive AI insights for the project.",
            McpToolAccess::Read,
            empty_obj.clone(),
        ),
        static_tool(
            "list_code_tasks",
            "List Code Tasks",
            "List AI code-fix tasks and pull request verdicts.",
            McpToolAccess::Read,
            empty_obj.clone(),
        ),
        static_tool(
            "list_auto_remediations",
            "List Auto Remediations",
            "List proposed and executed auto-remediations.",
            McpToolAccess::Read,
            empty_obj,
        ),
        // Authenticated mutating workflow, setup & closed-loop tools
        static_tool(
            "acknowledge_incident",
            "Acknowledge Incident",
            "Transition an incident to Acknowledged.",
            McpToolAccess::Write,
            id_obj.clone(),
        ),
        static_tool(
            "resolve_incident",
            "Resolve Incident",
            "Transition an incident to Resolved.",
            McpToolAccess::Write,
            id_obj.clone(),
        ),
        static_tool(
            "add_incident_note",
            "Add Incident Note",
            "Post an internal or public note on an incident.",
            McpToolAccess::Write,
            json!({ "type": "object", "properties": { "incidentId": { "type": "string" }, "note": { "type": "string" } }, "required": ["incidentId", "note"] }),
        ),
        static_tool(
            "acknowledge_alert",
            "Acknowledge Alert",
            "Transition an alert to Acknowledged.",
            McpToolAccess::Write,
            id_obj.clone(),
        ),
        static_tool(
            "resolve_alert",
            "Resolve Alert",
            "Transition an alert to Resolved.",
            McpToolAccess::Write,
            id_obj.clone(),
        ),
        static_tool(
            "add_alert_note",
            "Add Alert Note",
            "Post an internal note on an alert.",
            McpToolAccess::Write,
            json!({ "type": "object", "properties": { "alertId": { "type": "string" }, "note": { "type": "string" } }, "required": ["alertId", "note"] }),
        ),
        static_tool(
            "oneuptime_move_in_list",
            "Move In List",
            "Reorder a record within a numbered list.",
            McpToolAccess::Write,
            json!({ "type": "object", "properties": { "tableName": { "type": "string" }, "id": { "type": "string" }, "order": { "type": "integer" } }, "required": ["tableName", "id", "order"] }),
        ),
        static_tool(
            "set_up_website_monitoring",
            "Set Up Website Monitoring",
            "Create a website uptime monitor.",
            McpToolAccess::Write,
            json!({ "type": "object", "properties": { "url": { "type": "string" }, "name": { "type": "string" } }, "required": ["url"] }),
        ),
        static_tool(
            "set_up_service_monitor",
            "Set Up Service Monitor",
            "Create a service API/port monitor.",
            McpToolAccess::Write,
            json!({ "type": "object", "properties": { "name": { "type": "string" } }, "required": ["name"] }),
        ),
        static_tool(
            "set_up_paging",
            "Set Up Paging",
            "Configure an on-call duty policy.",
            McpToolAccess::Write,
            json!({ "type": "object", "properties": { "name": { "type": "string" } }, "required": ["name"] }),
        ),
        static_tool(
            "add_to_on_call_policy",
            "Add To On-Call Policy",
            "Add users or schedules to an on-call policy.",
            McpToolAccess::Write,
            id_obj.clone(),
        ),
        static_tool(
            "set_how_to_reach_me",
            "Set How To Reach Me",
            "Configure user notification channels.",
            McpToolAccess::Write,
            json!({ "type": "object", "properties": { "email": { "type": "string" } } }),
        ),
        static_tool(
            "invite_people",
            "Invite People",
            "Invite team members to the project.",
            McpToolAccess::Write,
            json!({ "type": "object", "properties": { "emails": { "type": "array", "items": { "type": "string" } } }, "required": ["emails"] }),
        ),
        static_tool(
            "publish_status_page",
            "Publish Status Page",
            "Create and publish a status page.",
            McpToolAccess::Write,
            json!({ "type": "object", "properties": { "name": { "type": "string" } }, "required": ["name"] }),
        ),
        static_tool(
            "add_monitors_to_status_page",
            "Add Monitors To Status Page",
            "Attach monitors to a status page.",
            McpToolAccess::Write,
            id_obj.clone(),
        ),
        static_tool(
            "record_deployment",
            "Record Deployment",
            "Record a deployment change event.",
            McpToolAccess::Write,
            json!({ "type": "object", "properties": { "service": { "type": "string" }, "version": { "type": "string" } }, "required": ["service"] }),
        ),
        static_tool(
            "start_code_task",
            "Start Code Task",
            "Queue an AI code-fix task.",
            McpToolAccess::Write,
            json!({ "type": "object", "properties": { "taskType": { "type": "string" } }, "required": ["taskType"] }),
        ),
        static_tool(
            "trigger_runbook",
            "Trigger Runbook",
            "Start a runbook execution.",
            McpToolAccess::Write,
            id_obj.clone(),
        ),
        static_tool(
            "trigger_workflow",
            "Trigger Workflow",
            "Start a manual workflow run.",
            McpToolAccess::Write,
            id_obj,
        ),
    ]
}

// ============================================================================
// 4. Restricted-Column Retry Loop (Up to 10 Retries) & Tool Execution Backend
// ============================================================================

/// Error returned by backend CRUD reads when a selected column is restricted for the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendReadError {
    /// Backend refused `column` in `select`; caller should strip it and retry.
    RestrictedColumn(String),
    /// Non-retryable backend error.
    Other(String),
}

/// Executes a read query while stripping any restricted column rejected by the backend up to 10 times.
pub async fn execute_read_with_column_retry<F, Fut>(
    initial_select: Vec<String>,
    mut run_query: F,
) -> Result<(Value, Vec<String>), String>
where
    F: FnMut(Vec<String>) -> Fut,
    Fut: std::future::Future<Output = Result<Value, BackendReadError>>,
{
    let mut select: Vec<String> = initial_select;
    let mut stripped: Vec<String> = Vec::new();
    for _ in 0..=MAX_SELECT_COLUMN_RETRIES {
        match run_query(select.clone()).await {
            Ok(val) => return Ok((val, stripped)),
            Err(BackendReadError::RestrictedColumn(col)) => {
                let before = select.len();
                select.retain(|c| c != &col);
                if select.len() == before {
                    return Err(format!(
                        "Backend rejected column '{col}' which was not in select list"
                    ));
                }
                stripped.push(col);
            }
            Err(BackendReadError::Other(msg)) => return Err(msg),
        }
    }
    Err(format!(
        "Read query failed after stripping {MAX_SELECT_COLUMN_RETRIES} restricted columns"
    ))
}

/// Authenticated execution context passed to `McpToolBackend::execute_tool`.
#[derive(Debug, Clone)]
pub struct ToolExecutionContext {
    /// Acting project UUID (empty for public tools).
    pub project_id: Option<String>,
    /// Acting user UUID (set for OAuth principals).
    pub user_id: Option<String>,
    /// 60-second signed delegation token (for OAuth calls; NEVER raw `oumcp_at_`).
    pub delegation_token: Option<String>,
    /// OAuth client ID for audit logging.
    pub mcp_client_id: Option<String>,
    /// OAuth client name for audit logging.
    pub mcp_client_name: Option<String>,
    /// Caller's effective permissions in `project_id`.
    pub permissions: BTreeSet<String>,
    /// True if caller holds write capability.
    pub can_write: bool,
    /// True if caller is an API key master admin.
    pub is_master_admin: bool,
}

/// Pluggable backend that executes cataloged MCP tools against OneUptime APIs/storage.
#[async_trait]
pub trait McpToolBackend: Send + Sync + std::fmt::Debug {
    /// Executes `tool` with `arguments` under `ctx`, enforcing tenant/RBAC checks.
    async fn execute_tool(
        &self,
        catalog: &McpCatalog,
        tool: &McpToolDescriptor,
        arguments: &Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> Result<Value, String>;
}

/// In-memory CRUD & helper tool backend enforcing tenant isolation, RBAC, AlwaysAskWrites,
/// and restricted-column retries for unit and HTTP integration tests.
#[derive(Debug, Default)]
pub struct InMemoryMcpBackend {
    records: parking_lot::RwLock<BTreeMap<(String, String), BTreeMap<String, Value>>>,
    restricted_columns: parking_lot::RwLock<HashMap<String, HashSet<String>>>,
}

impl InMemoryMcpBackend {
    /// Creates an empty in-memory backend.
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks `column` on `table_name` as restricted to test automatic select-stripping retries.
    pub fn restrict_column(&self, table_name: impl Into<String>, column: impl Into<String>) {
        self.restricted_columns
            .write()
            .entry(table_name.into())
            .or_default()
            .insert(column.into());
    }

    /// Seeds a record under `(project_id, table_name, id)`.
    pub fn seed_record(
        &self,
        project_id: impl Into<String>,
        table_name: impl Into<String>,
        id: impl Into<String>,
        record: Value,
    ) {
        self.records
            .write()
            .entry((project_id.into(), table_name.into()))
            .or_default()
            .insert(id.into(), record);
    }

    fn enforce_rbac(tool: &McpToolDescriptor, ctx: &ToolExecutionContext) -> Result<(), String> {
        if matches!(tool.access, McpToolAccess::Public) || ctx.is_master_admin {
            return Ok(());
        }
        if ctx.project_id.is_none() {
            return Err("Project context is required for this tool.".to_string());
        }
        if tool.is_mutating() && !ctx.can_write {
            return Err("Read-only credentials cannot execute mutating tools.".to_string());
        }
        if !tool.required_permissions.is_empty() && !ctx.permissions.is_empty() {
            let allowed = ctx.permissions.contains("ProjectOwner")
                || ctx.permissions.contains("ProjectAdmin")
                || tool
                    .required_permissions
                    .iter()
                    .any(|p| ctx.permissions.contains(p));
            if !allowed {
                return Err(format!(
                    "Insufficient RBAC permissions to invoke '{}'.",
                    tool.name
                ));
            }
        }
        Ok(())
    }
}

#[async_trait]
impl McpToolBackend for InMemoryMcpBackend {
    async fn execute_tool(
        &self,
        catalog: &McpCatalog,
        tool: &McpToolDescriptor,
        arguments: &Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> Result<Value, String> {
        Self::enforce_rbac(tool, ctx)?;

        // Always-Ask Data Security writes guard
        if let Some(ref table_name) = tool.table_name {
            let data = arguments.get("data").and_then(Value::as_object);
            check_always_ask_writes(table_name, tool.operation, data)?;
        }

        // Built-in discovery & meta tools
        match tool.name.as_str() {
            "oneuptime_help" => {
                return Ok(json!({
                    "server": "OneUptime MCP Server",
                    "toolsets": AVAILABLE_TOOLSETS,
                    "totalTools": catalog.total_tool_count()
                }));
            }
            "oneuptime_list_resources" => {
                let pg: Vec<&str> = pg_tables()
                    .iter()
                    .filter(|t| t.enable_mcp)
                    .map(|t| t.table_name)
                    .collect();
                let ch: Vec<&str> = ch_tables()
                    .iter()
                    .filter(|t| t.enable_mcp)
                    .map(|t| t.table_name)
                    .collect();
                return Ok(json!({ "postgresTables": pg, "clickhouseTables": ch }));
            }
            "oneuptime_describe_resource" => {
                let tbl = arguments
                    .get("tableName")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "tableName is required".to_string())?;
                return catalog
                    .describe_resource(tbl)
                    .ok_or_else(|| format!("Unknown resource table '{tbl}'"));
            }
            "oneuptime_whoami" => {
                return Ok(json!({
                    "projectId": ctx.project_id,
                    "userId": ctx.user_id,
                    "canWrite": ctx.can_write,
                    "mcpClientId": ctx.mcp_client_id,
                    "mcpClientName": ctx.mcp_client_name,
                    "hasDelegationToken": ctx.delegation_token.is_some()
                }));
            }
            "search_docs" => {
                let q = arguments.get("query").and_then(Value::as_str).unwrap_or("");
                return Ok(
                    json!({ "query": q, "results": [{ "slug": "mcp/overview", "title": "MCP Server Overview" }] }),
                );
            }
            "read_docs" => {
                let slug = arguments
                    .get("slug")
                    .and_then(Value::as_str)
                    .unwrap_or("mcp/overview");
                return Ok(
                    json!({ "slug": slug, "content": "# OneUptime Documentation\nMCP server reference." }),
                );
            }
            name if name.starts_with("get_public_status_page_") => {
                return Ok(json!({
                    "tool": name,
                    "statusPageUrl": arguments.get("statusPageUrl").and_then(Value::as_str).unwrap_or(""),
                    "status": "Operational"
                }));
            }
            _ => {}
        }

        // Dynamic Schema-IR CRUD execution
        let Some(ref table_name) = tool.table_name else {
            return Ok(json!({
                "tool": tool.name,
                "projectId": ctx.project_id,
                "ok": true,
                "arguments": arguments
            }));
        };

        let project_id = ctx
            .project_id
            .clone()
            .ok_or_else(|| "projectId required".to_string())?;
        let key = (project_id.clone(), table_name.clone());

        match tool.operation {
            McpOperation::Create => {
                let mut obj = arguments
                    .get("data")
                    .and_then(Value::as_object)
                    .cloned()
                    .ok_or_else(|| "data object is required".to_string())?;
                let id = uuid::Uuid::new_v4().to_string();
                obj.insert("_id".to_string(), Value::String(id.clone()));
                obj.insert("projectId".to_string(), Value::String(project_id));
                let val = Value::Object(obj);
                self.records
                    .write()
                    .entry(key)
                    .or_default()
                    .insert(id, val.clone());
                Ok(val)
            }
            McpOperation::Read => {
                let id = arguments
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "id is required".to_string())?;
                let restricted = self
                    .restricted_columns
                    .read()
                    .get(table_name)
                    .cloned()
                    .unwrap_or_default();
                let record = self
                    .records
                    .read()
                    .get(&key)
                    .and_then(|m| m.get(id))
                    .cloned()
                    .ok_or_else(|| format!("{table_name} '{id}' not found"))?;
                let (projected, stripped) =
                    execute_read_with_column_retry(tool.readable_columns.clone(), |select| {
                        let restricted_c = restricted.clone();
                        let rec_c = record.clone();
                        async move {
                            for col in &select {
                                if restricted_c.contains(col) {
                                    return Err(BackendReadError::RestrictedColumn(col.clone()));
                                }
                            }
                            if let Value::Object(map) = rec_c {
                                let allowed: HashSet<&str> =
                                    select.iter().map(String::as_str).collect();
                                let filtered: Map<String, Value> = map
                                    .into_iter()
                                    .filter(|(k, _)| {
                                        k == "_id"
                                            || allowed.is_empty()
                                            || allowed.contains(k.as_str())
                                    })
                                    .collect();
                                Ok(Value::Object(filtered))
                            } else {
                                Ok(rec_c)
                            }
                        }
                    })
                    .await?;
                Ok(json!({ "data": projected, "strippedColumns": stripped }))
            }
            McpOperation::List => {
                let limit = arguments
                    .get("limit")
                    .and_then(Value::as_u64)
                    .and_then(|n| usize::try_from(n).ok())
                    .unwrap_or(LIST_DEFAULT_LIMIT)
                    .clamp(1, LIST_MAX_LIMIT);
                let skip = arguments
                    .get("skip")
                    .and_then(Value::as_u64)
                    .and_then(|n| usize::try_from(n).ok())
                    .unwrap_or(0);
                let items: Vec<Value> = self
                    .records
                    .read()
                    .get(&key)
                    .map(|m| m.values().skip(skip).take(limit).cloned().collect())
                    .unwrap_or_default();
                let count = items.len();
                Ok(json!({ "data": items, "count": count, "limit": limit, "skip": skip }))
            }
            McpOperation::Count => {
                let count = self.records.read().get(&key).map_or(0, BTreeMap::len);
                Ok(json!({ "count": count }))
            }
            McpOperation::Update => {
                let id = arguments
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "id is required".to_string())?;
                let patch = arguments
                    .get("data")
                    .and_then(Value::as_object)
                    .ok_or_else(|| "data object is required".to_string())?;
                let mut guard = self.records.write();
                let rec = guard
                    .get_mut(&key)
                    .and_then(|m| m.get_mut(id))
                    .ok_or_else(|| format!("{table_name} '{id}' not found"))?;
                if let Value::Object(map) = rec {
                    for (k, v) in patch {
                        map.insert(k.clone(), v.clone());
                    }
                }
                Ok(rec.clone())
            }
            McpOperation::Delete => {
                let id = arguments
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "id is required".to_string())?;
                let removed = self
                    .records
                    .write()
                    .get_mut(&key)
                    .and_then(|m| m.remove(id))
                    .is_some();
                if !removed {
                    return Err(format!("{table_name} '{id}' not found"));
                }
                Ok(json!({ "deleted": true, "id": id }))
            }
            McpOperation::Custom => Ok(json!({ "ok": true })),
        }
    }
}

#[cfg(test)]
mod column_type_tests {
    use super::*;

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

    #[test]
    fn clickhouse_columns_are_typed_by_their_table_column_type_value() {
        for (column_type, expected) in [
            ("Number", "number"),
            ("Long Number", "number"),
            ("Big Number", "number"),
            ("Decimal", "number"),
            ("UInt64", "number"),
            ("Boolean", "boolean"),
            ("JSON", "object"),
            ("Map(String, String)", "object"),
            ("JSON Array", "array"),
            ("Array of Text", "array"),
            ("Array of Decimals", "array"),
            ("DateTime64", "string"),
            ("Object ID", "string"),
        ] {
            assert_eq!(ch_column_json_type(column_type), expected, "{column_type}");
        }
    }

    #[test]
    fn generated_tools_carry_the_column_types() {
        let catalog = McpCatalog::build_from_schema_ir();
        let logs = catalog.find_tool("list_logs").map(|t| &t.input_schema);
        let filters = logs.map(|s| &s["properties"]["query"]["properties"]);
        assert_eq!(
            filters.map(|f| &f["attributes"]["type"]),
            Some(&json!("object"))
        );
        assert_eq!(
            filters.map(|f| &f["attributeKeys"]["type"]),
            Some(&json!("array"))
        );
        assert_eq!(
            filters.map(|f| &f["droppedAttributesCount"]["type"]),
            Some(&json!("number"))
        );
    }
}
