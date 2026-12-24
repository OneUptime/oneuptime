//! The toolsets a client picks with `?toolsets=`, and the tools each holds (Node's
//! `Tools/Toolsets.ts`).
//!
//! Many programs take few tools, and each pays for the list in tokens on every connection. One
//! that names no toolset is offered the curated `core` one, and may call every tool by name.

use crate::catalog::{is_js_whitespace, McpToolDescriptor};
use crate::data_security_tools::DATA_SECURITY_TOOL_NAMES;
use crate::toolbox;

/// Every toolset's name.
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

/// The most tools the `core` toolset may hold.
pub const CORE_TOOLSET_MAX_TOOLS: usize = 60;
/// The most bytes the list of the `core` toolset may take.
pub const CORE_TOOLSET_MAX_BYTES: usize = 64 * 1024;

/// The toolset a name means, `intelligence` and `ai` being older names of two.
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
/// lowercased; older names resolved and repeats dropped. `Ok(None)` when it names no toolset;
/// otherwise every name it gives that is no toolset, refused together.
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

/// The curated `core` toolset: what everyday work with incidents, monitors and on-call needs, in
/// at most [`CORE_TOOLSET_MAX_TOOLS`] tools.
pub const CORE_TOOL_NAMES: &[&str] = &[
    // To find one's way, and to read what the others do not (8)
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
    // On-call, teams and people (8)
    "list_on_call_duty_policies",
    "list_on_call_duty_policy_schedules",
    "list_teams",
    "who_is_told",
    "set_up_paging",
    "add_to_on_call_policy",
    "set_how_to_reach_me",
    "invite_people",
    // Status pages (7)
    "list_status_pages",
    "publish_status_page",
    "add_monitors_to_status_page",
    "get_public_status_page_overview",
    "get_public_status_page_incidents",
    "get_public_status_page_scheduled_maintenance",
    "get_public_status_page_announcements",
    // Telemetry and changes (5)
    "list_logs",
    "list_spans",
    "list_metrics",
    "list_exception_instances",
    "list_change_events",
    // What an investigation starts with (6)
    "get_trace",
    "baseline_anomaly",
    "top_exceptions",
    "log_histogram",
    "get_profile_hotspots",
    "recent_changes",
    // SLOs, services, hosts, workflows, runbooks (5)
    "list_service_level_objectives",
    "list_services",
    "list_hosts",
    "list_workflows",
    "list_runbooks",
];

/// The tools every toolset holds, so an agent can always find its way.
const TOOLS_OF_EVERY_TOOLSET: [&str; 6] = [
    "oneuptime_help",
    "oneuptime_list_resources",
    "oneuptime_describe_resource",
    "oneuptime_whoami",
    "search_docs",
    "read_docs",
];

/// What the toolset of one subject holds.
struct Subject {
    toolset: &'static str,
    /// The tables of its records: every tool of each is in it.
    tables: &'static [&'static str],
    /// Its hand-written tools, without those an agent investigates with: `toolbox/tools.json`
    /// names the toolsets of each of these.
    tools: &'static [&'static str],
}

/// The toolsets but `core` and `all`, which have no subject.
const SUBJECTS: [Subject; 16] = [
    Subject {
        toolset: "sre",
        tables: &[],
        tools: &[
            "list_ai_insights",
            "list_code_tasks",
            "list_auto_remediation_suggestions",
            "get_ai_outcomes",
            "get_pull_request_production_verdict",
        ],
    },
    Subject {
        toolset: "closed-loop",
        tables: &[],
        tools: &[
            "list_ai_insights",
            "list_code_tasks",
            "list_auto_remediation_suggestions",
            "get_ai_outcomes",
            "get_pull_request_production_verdict",
            "record_deployment",
            "trigger_runbook",
            "trigger_workflow",
            "confirm_or_dismiss_insight",
            "start_code_task",
            "watch_pull_request_in_production",
        ],
    },
    Subject {
        toolset: "incidents",
        tables: &[
            "Incident",
            "IncidentState",
            "IncidentSeverity",
            "IncidentStateTimeline",
            "IncidentPublicNote",
            "IncidentInternalNote",
            "IncidentAlert",
            "IncidentPostmortemActionItem",
            "IncidentPostmortemComment",
            "IncidentPostmortemStatus",
            "IncidentPostmortemVersion",
            "Label",
        ],
        tools: &[
            "acknowledge_incident",
            "resolve_incident",
            "add_incident_note",
            "oneuptime_move_in_list",
            "list_auto_remediation_suggestions",
        ],
    },
    Subject {
        toolset: "alerts",
        tables: &[
            "Alert",
            "AlertState",
            "AlertSeverity",
            "AlertStateTimeline",
            "AlertInternalNote",
            "IncidentAlert",
            "Label",
        ],
        tools: &[
            "acknowledge_alert",
            "resolve_alert",
            "add_alert_note",
            "oneuptime_move_in_list",
            "list_auto_remediation_suggestions",
        ],
    },
    Subject {
        toolset: "monitors",
        tables: &[
            "Monitor",
            "MonitorStatus",
            "MonitorStatusTimeline",
            "MonitorLogV4",
            "Label",
        ],
        tools: &[
            "set_up_website_monitoring",
            "set_up_monitor",
            "set_up_service_monitor",
            "who_is_told",
            "oneuptime_move_in_list",
        ],
    },
    Subject {
        toolset: "telemetry",
        tables: &[
            "LogItemV3",
            "MetricItemV3",
            "SpanItemV3",
            "ExceptionItemV3",
            "MonitorLogV4",
            "ChangeEventV1",
            "Service",
            "Host",
            "ServiceLevelObjective",
        ],
        tools: &[
            "set_up_service_monitor",
            "list_ai_insights",
            "record_deployment",
        ],
    },
    Subject {
        toolset: "on-call",
        tables: &["OnCallDutyPolicy", "OnCallDutyPolicySchedule", "Team"],
        tools: &[
            "set_up_paging",
            "add_to_on_call_policy",
            "invite_people",
            "set_how_to_reach_me",
            "who_is_told",
        ],
    },
    Subject {
        toolset: "status-pages",
        tables: &[
            "StatusPage",
            "StatusPageAnnouncement",
            "ScheduledMaintenance",
            "ScheduledMaintenanceState",
            "ScheduledMaintenanceStateTimeline",
            "Label",
        ],
        tools: &[
            "get_public_status_page_overview",
            "get_public_status_page_incidents",
            "get_public_status_page_scheduled_maintenance",
            "get_public_status_page_announcements",
            "publish_status_page",
            "add_monitors_to_status_page",
            "oneuptime_move_in_list",
        ],
    },
    Subject {
        toolset: "slos",
        tables: &["ServiceLevelObjective", "Service", "Monitor", "Label"],
        tools: &["set_up_slo"],
    },
    Subject {
        toolset: "workflows",
        tables: &["Workflow", "Runbook", "Label"],
        tools: &["trigger_runbook", "trigger_workflow"],
    },
    Subject {
        toolset: "infrastructure",
        tables: &[
            "Host",
            "Service",
            "Monitor",
            "MonitorStatus",
            "MonitorStatusTimeline",
            "MonitorLogV4",
            "Label",
        ],
        tools: &[],
    },
    Subject {
        toolset: "security",
        tables: &[
            "SecurityCase",
            "SecurityCaseEvidence",
            "SecurityCaseNote",
            "SecurityCasePriority",
            "SecurityCaseStatus",
            "SecurityCaseTask",
            "SecurityDetection",
            "SecurityPlaybook",
            "SecurityEventItemV1",
            "ThreatIntelIndicatorItemV1",
            "Label",
        ],
        tools: &["oneuptime_move_in_list"],
    },
    Subject {
        toolset: "data-security",
        tables: &[
            "DataStore",
            "DataStoreFinding",
            "DataStoreAccess",
            "DataSecurityIdentity",
            "DataSecurityFlow",
            "DataSecurityIssue",
            "DataSecurityScan",
            "DataSecuritySetting",
            "DataSecurityCheckSetting",
            "DataSecurityComplianceSetting",
            "DataSecurityCustomDataType",
            "DataSecurityResidencyRule",
            "Label",
        ],
        tools: &DATA_SECURITY_TOOL_NAMES,
    },
    Subject {
        toolset: "data-observability",
        tables: &[
            "DataAsset",
            "DataCheck",
            "DataObservabilitySetting",
            "DataPipeline",
            "DataProduct",
            "DataReconciliation",
            "DataBiConnection",
            "DataDashboard",
            "DataWarehouseJob",
            "Label",
        ],
        tools: &["get_data_table_freshness", "get_data_table_lineage"],
    },
    Subject {
        toolset: "cloud-costs",
        tables: &[
            "CloudBudget",
            "CloudCostGroup",
            "CloudCostLineItem",
            "CloudCostReport",
            "CloudCostView",
            "CloudRequiredTag",
            "KubernetesCostAllocationV1",
            "Label",
        ],
        tools: &[],
    },
    Subject {
        toolset: "setup",
        tables: &["Team", "OnCallDutyPolicy", "Monitor", "StatusPage"],
        tools: &[
            "get_setup_health",
            "apply_setup_health_fix",
            "set_up_website_monitoring",
            "set_up_monitor",
            "set_up_service_monitor",
            "set_up_slo",
            "set_up_paging",
            "add_to_on_call_policy",
            "invite_people",
            "set_how_to_reach_me",
            "publish_status_page",
            "add_monitors_to_status_page",
            "who_is_told",
        ],
    },
];

impl Subject {
    fn names_tool(&self, name: &str) -> bool {
        toolbox::in_toolset(name, self.toolset).unwrap_or_else(|| self.tools.contains(&name))
    }

    fn holds_records_of(&self, tool: &McpToolDescriptor) -> bool {
        let table = tool.table_name.as_deref();
        table.is_some_and(|table| self.tables.contains(&table))
    }
}

/// Whether `toolset` holds `tool`.
pub(crate) fn holds(toolset: &str, tool: &McpToolDescriptor) -> bool {
    let name = tool.name.as_str();
    match toolset {
        "all" => true,
        "core" => CORE_TOOL_NAMES.contains(&name),
        _ => {
            TOOLS_OF_EVERY_TOOLSET.contains(&name)
                || SUBJECTS
                    .iter()
                    .filter(|subject| subject.toolset == toolset)
                    .any(|subject| subject.names_tool(name) || subject.holds_records_of(tool))
        }
    }
}

/// The toolsets of a subject that hold `tool`: those that name it, then those that hold its
/// table's records. The first is the one to ask for.
pub(crate) fn subjects_of(tool: &McpToolDescriptor) -> Vec<&'static str> {
    let (mut naming, mut others) = (Vec::new(), Vec::new());
    for subject in &SUBJECTS {
        if subject.names_tool(&tool.name) {
            naming.push(subject.toolset);
        } else if subject.holds_records_of(tool) {
            others.push(subject.toolset);
        }
    }
    naming.append(&mut others);
    naming
}

/// The toolsets of a subject that hold the records of `table` (`getDomainToolsetsForTable`).
pub(crate) fn toolsets_of_table(table: &str) -> impl Iterator<Item = &'static str> + '_ {
    SUBJECTS
        .iter()
        .filter(move |subject| subject.tables.contains(&table))
        .map(|subject| subject.toolset)
}

/// The toolsets that hold `tool`, as a caller is told that asked for others
/// (`getToolsetsForTool`): those of a subject, then `core`.
pub(crate) fn toolsets_of(tool: &McpToolDescriptor) -> Vec<&'static str> {
    let mut toolsets = subjects_of(tool);
    if CORE_TOOL_NAMES.contains(&tool.name.as_str()) {
        toolsets.push("core");
    }
    toolsets
}
