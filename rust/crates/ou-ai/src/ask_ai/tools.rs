//! The read tools Ask AI offers a person (`#14462`, `#16114`).
//!
//! Every PostgreSQL read tool runs directly through `PgService` under the signed-in caller's
//! `InteractionProps` (applying table/label RBAC and private-record narrowing inside SQL before
//! `LIMIT`), and every ClickHouse telemetry tool runs with the caller's `TelemetryScope` and
//! `without_company_ai_chats` privacy filter. Who may use a tool follows Node's viewer-scoped
//! toolbox gate (`AIToolbox.hasPermissionForTool` with `labelledBlocksRefuse: true`): whoever
//! holds a read permission for what a tool reads — with no team block on any of it — sees through
//! it only the records and telemetry they are authorized to read.
//!
//! Every read this server can answer is offered to whoever asks. One they may not use reads
//! nothing when it is called and says why (`refused_read`), so that the answer names the
//! permission that is missing, or the one a team of theirs blocks (`#19169`).

use std::collections::HashSet;

use ou_db_pg::record_privacy::{private_record_columns, should_bypass_record_privacy};
use ou_db_pg::table_permission::ModelPermissions;
use ou_db_pg::{find_table, DatabaseRequestType, HeldPermissions, InteractionProps, RbacEngine};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::agentic::ToolExecutionOutcome;
use crate::setup_actions::workflow::{
    CHECK_WORKFLOW_DRAFT, FIND_WORKFLOW_COMPONENTS, WORKFLOW_COMPONENTS_CITATION,
    WORKFLOW_DRAFT_CITATION,
};
use crate::setup_actions::{holds_any_of, is_granted_any, permission_refusal, ToolRefusal};
use crate::shared_tool_reads::refused;

/// The reads Ask AI answers itself, as the person: what a workflow can be made of, and whether
/// a draft holds together (`FindWorkflowComponentsTool`, `CheckWorkflowDraftTool`).
pub const ASK_AI_WORKFLOW_READS: [&str; 2] = [FIND_WORKFLOW_COMPONENTS, CHECK_WORKFLOW_DRAFT];

/// Who may read context (`lookup_context`) and OneUptime's docs/navigation tools
/// (`CONTEXT_READ_PERMISSIONS`, `DOCS_TOOL_PERMISSIONS`).
const PROJECT_READERS: [&str; 7] = [
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "TelemetryAdmin",
    "TelemetryMember",
    "TelemetryViewer",
];

/// Who may read Setup Health (`SETUP_HEALTH_TOOL_PERMISSIONS` in Node's `SetupHealthTools.ts`).
const SETUP_HEALTH_READERS: [&str; 4] = ["ProjectOwner", "ProjectAdmin", "ProjectMember", "Viewer"];

/// Who may read Data Security / draft Data Security rules (`DATA_SECURITY_READ_PERMISSIONS`).
const DATA_SECURITY_READERS: [&str; 6] = [
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "SecurityViewer",
    "ReadDataStore",
];

/// All 16 infrastructure resource tables read by `query_telemetry_resources` and
/// `query_resource_telemetry` (`RESOURCE_DESCRIPTORS`).
const RESOURCE_TABLES: [&str; 16] = [
    "Host",
    "KubernetesCluster",
    "DockerHost",
    "PodmanHost",
    "DockerSwarmCluster",
    "ProxmoxCluster",
    "VMwareVCenter",
    "CephCluster",
    "OpenStackCloud",
    "XcpNgPool",
    "DatabaseServer",
    "CloudResource",
    "NetworkDevice",
    "StorageArray",
    "ServerlessFunction",
    "IoTFleet",
];

/// The permission that reads every operational resource (`HeldPermissionsUtil.getModelWildcard`).
const READS_EVERY_RESOURCE: &str = "ReadAllOperationalResources";

/// How Ask AI decides whether a person may use a read tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskAiGate {
    /// Viewer-scoped table reads: caller holds any read permission (including label-scoped) for
    /// every table in `tables`, with no team block on any of them.
    ViewerTables,
    /// Caller holds a read permission for at least one table in `tables` and no block on any.
    AnyOfTables,
    /// `query_containers`: caller reads either `DockerHost` or `PodmanHost` (with no block) AND
    /// reads `MetricItemV3` (with no block).
    Containers,
    /// Caller holds one of these named permissions and no block on any of them.
    AnyPermission(&'static [&'static str]),
}

/// One read tool Ask AI may offer, and the tables what it returns is read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AskAiTool {
    /// The toolbox's name for it.
    pub name: &'static str,
    /// Every table it reads, PostgreSQL's and ClickHouse's.
    pub tables: &'static [&'static str],
    /// Whether it reads the project's telemetry in ClickHouse, and so is offered only where
    /// this server reads ClickHouse.
    pub reads_clickhouse: bool,
    /// Whether it reads OneUptime AI's own runs.
    pub reads_ai_runs: bool,
    /// Which signed-in people may use it.
    pub gate: AskAiGate,
}

const fn pg(name: &'static str, tables: &'static [&'static str]) -> AskAiTool {
    AskAiTool {
        name,
        tables,
        reads_clickhouse: false,
        reads_ai_runs: false,
        gate: AskAiGate::ViewerTables,
    }
}

const fn pg_gated(
    name: &'static str,
    tables: &'static [&'static str],
    gate: AskAiGate,
) -> AskAiTool {
    AskAiTool {
        name,
        tables,
        reads_clickhouse: false,
        reads_ai_runs: false,
        gate,
    }
}

const fn ch(name: &'static str, tables: &'static [&'static str]) -> AskAiTool {
    AskAiTool {
        name,
        tables,
        reads_clickhouse: true,
        reads_ai_runs: false,
        gate: AskAiGate::ViewerTables,
    }
}

const fn ch_gated(
    name: &'static str,
    tables: &'static [&'static str],
    gate: AskAiGate,
) -> AskAiTool {
    AskAiTool {
        name,
        tables,
        reads_clickhouse: true,
        reads_ai_runs: false,
        gate,
    }
}

/// The core read tools Ask AI offers on this server, in the toolbox's order.
pub const ASK_AI_TOOLS: [AskAiTool; 48] = [
    pg_gated(
        "lookup_context",
        &[
            "Service",
            "MetricType",
            "LogItemV3",
            "MetricItemV3",
            "SpanItemV3",
            "ExceptionItemV3",
        ],
        AskAiGate::AnyPermission(&PROJECT_READERS),
    ),
    pg("query_incidents", &["Incident"]),
    pg("search_incidents", &["Incident"]),
    pg("get_incident_timeline", &["Incident"]),
    pg("get_alert_timeline", &["Alert"]),
    pg("query_alerts", &["Alert"]),
    pg("search_alerts", &["Alert"]),
    pg("query_monitors", &["Monitor"]),
    pg("query_rum_applications", &["RumApplication"]),
    ch("query_rum_web_vitals", &["RumApplication", "MetricItemV3"]),
    pg_gated(
        "query_telemetry_resources",
        &RESOURCE_TABLES,
        AskAiGate::AnyOfTables,
    ),
    ch_gated(
        "query_resource_telemetry",
        &RESOURCE_TABLES,
        AskAiGate::AnyOfTables,
    ),
    ch_gated(
        "query_containers",
        &["DockerHost", "PodmanHost", "MetricItemV3"],
        AskAiGate::Containers,
    ),
    pg("query_network_transceivers", &["NetworkDevice"]),
    pg("query_cloud_resource", &["CloudResource"]),
    pg("query_cloud_accounts", &["CloudAccount"]),
    pg("query_scheduled_maintenance", &["ScheduledMaintenance"]),
    pg("query_on_call_policies", &["OnCallDutyPolicy"]),
    pg("get_on_call_status", &["OnCallDutyPolicySchedule"]),
    pg("query_on_call_pages", &["OnCallDutyPolicyExecutionLog"]),
    pg("query_status_pages", &["StatusPage"]),
    pg(
        "query_status_page_announcements",
        &["StatusPageAnnouncement"],
    ),
    pg("query_slos", &["ServiceLevelObjective"]),
    pg("query_runbooks", &["Runbook"]),
    pg("query_workflows", &["Workflow"]),
    pg("query_probes", &["Probe"]),
    pg("query_teams", &["Team"]),
    pg("who_is_told", &["Monitor"]),
    pg_gated(
        "get_setup_health",
        &["Monitor", "OnCallDutyPolicy", "StatusPage"],
        AskAiGate::AnyPermission(&SETUP_HEALTH_READERS),
    ),
    pg_gated(
        "search_docs",
        &[],
        AskAiGate::AnyPermission(&PROJECT_READERS),
    ),
    pg_gated("read_docs", &[], AskAiGate::AnyPermission(&PROJECT_READERS)),
    pg_gated(
        "find_dashboard_page",
        &[],
        AskAiGate::AnyPermission(&PROJECT_READERS),
    ),
    AskAiTool {
        name: "get_ai_investigation",
        tables: &["AIRun"],
        reads_clickhouse: false,
        reads_ai_runs: true,
        gate: AskAiGate::ViewerTables,
    },
    pg("query_ai_insights", &["AIInsight"]),
    pg("query_data_stores", &["DataStore"]),
    pg("query_data_security_issues", &["DataSecurityIssue"]),
    pg("query_data_store_access", &["DataStoreAccess"]),
    pg("query_data_security_proposals", &["DataSecurityAiProposal"]),
    pg_gated(
        "draft_data_security_rule",
        &["DataStore"],
        AskAiGate::AnyPermission(&DATA_SECURITY_READERS),
    ),
    pg("get_data_table_freshness", &["DataAsset"]),
    pg("get_data_table_lineage", &["DataAsset"]),
    pg("top_exceptions", &["TelemetryException"]),
    ch("search_logs", &["LogItemV3"]),
    ch("log_histogram", &["LogItemV3"]),
    ch("query_metrics", &["MetricItemV3"]),
    ch("baseline_anomaly", &["MetricItemV3"]),
    ch("query_traces", &["SpanItemV3"]),
    ch("get_trace", &["SpanItemV3"]),
];

/// Security, profiling, changes, feature-flag, and code read tools offered on the same terms.
pub const ASK_AI_MORE_TOOLS: [AskAiTool; 16] = [
    ch("search_security_events", &["SecurityEventItemV1"]),
    ch("security_event_summary", &["SecurityEventItemV1"]),
    ch("security_entity_activity", &["SecurityEventItemV1"]),
    ch("lookup_threat_intel", &["ThreatIntelIndicatorItemV1"]),
    pg("query_security_cases", &["SecurityCase"]),
    pg("query_security_playbooks", &["SecurityPlaybook"]),
    ch("get_profile_hotspots", &["ProfileItemV3"]),
    ch("compare_profiles", &["ProfileItemV3"]),
    ch("get_profile_function", &["ProfileItemV3"]),
    pg("recent_changes", &["Monitor", "ChangeEventV1"]),
    ch("get_change_details", &["Monitor", "ChangeEventV1"]),
    ch("query_feature_flag_impact", &["SpanItemV3"]),
    pg("list_code_repositories", &["CodeRepository"]),
    pg_gated(
        "find_code_for_exception",
        &["CodeRepository", "TelemetryException"],
        AskAiGate::AnyOfTables,
    ),
    pg("search_code", &["CodeRepository"]),
    pg("read_code_file", &["CodeRepository"]),
];

/// Every read tool Ask AI may offer (besides [`ASK_AI_WORKFLOW_READS`]).
pub fn all_tools() -> impl Iterator<Item = &'static AskAiTool> {
    ASK_AI_TOOLS.iter().chain(ASK_AI_MORE_TOOLS.iter())
}

/// The permissions any of which lets one read `table`, and its wildcard, or `None` for a table
/// this server does not know (which no one may read).
pub(crate) fn read_permissions_of(
    table: &str,
) -> Option<(Vec<&'static str>, Option<&'static str>)> {
    if let Some(descriptor) = find_table(table) {
        let model = ModelPermissions::for_table(descriptor);
        return Some((
            model.names(DatabaseRequestType::Read),
            model.wildcard(DatabaseRequestType::Read),
        ));
    }
    ou_schema_ir::find_ch_table(table)
        .map(|descriptor| (descriptor.read_permissions().to_vec(), None))
}

/// Whether `held` reads every record of `table` in the project: a grant that reaches the
/// whole project, and no block - not even one limited to labels - on any permission that
/// reads it.
pub(crate) fn reads_whole_table(held: &HeldPermissions, table: &str) -> bool {
    let Some((names, wildcard)) = read_permissions_of(table) else {
        return false;
    };
    let is_granted = names
        .iter()
        .any(|name| held.allowed_project_wide.contains(*name))
        || wildcard.is_some_and(|wildcard| {
            held.allowed_project_wide.contains(wildcard) && !held.blocked.contains(wildcard)
        });
    let is_blocked = names
        .iter()
        .chain(wildcard.iter())
        .any(|name| held.blocked.contains(*name) || held.blocked_for_some_labels.contains(*name));
    is_granted && !is_blocked
}

/// Whether `table`'s rows are, or are part of, an incident or alert that can be private.
fn holds_private_records(table: &str) -> bool {
    !private_record_columns(table).is_empty()
}

/// Whether `props` may read every record of every table `tool_name` touches across the whole
/// project without viewer-level filtering (used by `investigation_card::may_read_all_of` so
/// non-Owner/non-Admin and label-scoped viewers ALWAYS go through `evidence_for_viewer`).
pub(crate) fn reads_all_of_tool(props: &InteractionProps, tool_name: &str) -> bool {
    if props.reads_everything() {
        return true;
    }
    let Some(tool) = all_tools().find(|t| t.name == tool_name) else {
        return false;
    };
    if tool.tables.is_empty() {
        return true;
    }
    let held = RbacEngine::held_permissions_for(props, props.normalized_tenant_id().as_deref());
    let reads_private_records = should_bypass_record_privacy(props);
    if !reads_private_records
        && (tool.reads_ai_runs || tool.tables.iter().any(|table| holds_private_records(table)))
    {
        return false;
    }
    tool.tables
        .iter()
        .chain(crate::evidence_for_viewer::telemetry_tables_of_tool(tool_name).iter())
        .all(|table| reads_whole_table(&held, table))
}

/// Every permission any of which reads one of `tables`, on some labels or on all, each once.
/// None for tables this server does not know.
pub(crate) fn readers_of(tables: &[&str]) -> Vec<&'static str> {
    let mut readers = Vec::new();
    for (names, wildcard) in tables.iter().filter_map(|table| read_permissions_of(table)) {
        for name in names.into_iter().chain(wildcard) {
            if !readers.contains(&name) {
                readers.push(name);
            }
        }
    }
    readers
}

/// Who may use the read `tool_name`: whoever holds one permission of every group, while no team
/// of theirs blocks any of them, even on some labels (`getRequiredPermissionGroups`). `None` for
/// a tool that is not one of Ask AI's reads.
fn permission_groups(tool_name: &str) -> Option<Vec<Vec<&'static str>>> {
    if ASK_AI_WORKFLOW_READS.contains(&tool_name) {
        // Without the wildcard, as Node asked for them (`requiredPermissions`).
        let readers = read_permissions_of("Workflow").map_or_else(Vec::new, |(names, _)| names);
        return Some(vec![readers]);
    }
    let tool = all_tools().find(|tool| tool.name == tool_name)?;
    Some(match tool.gate {
        AskAiGate::ViewerTables => tool
            .tables
            .iter()
            .map(|table| readers_of(&[*table]))
            .collect(),
        AskAiGate::AnyOfTables => vec![readers_of(tool.tables)],
        AskAiGate::Containers => vec![
            readers_of(&["DockerHost", "PodmanHost"]),
            readers_of(&["MetricItemV3"]),
        ],
        AskAiGate::AnyPermission(permissions) => vec![permissions.to_vec()],
    })
}

/// What `props` hold in `project_id`. `None` for a server admin, and for OneUptime's own run,
/// which holds no permission to use a tool by: what a tool answers it is held to the readers of
/// its report, when it has some.
fn held_in(props: &InteractionProps, project_id: Uuid) -> Option<HeldPermissions> {
    (!props.is_root && !props.is_master_admin)
        .then(|| RbacEngine::held_permissions_for(props, Some(&project_id.to_string())))
}

/// The names of the reads Ask AI offers whoever asks, with ClickHouse's when this server reads it.
pub fn offered_tool_names(reads_clickhouse: bool) -> Vec<String> {
    all_tools()
        .filter(|tool| reads_clickhouse || !tool.reads_clickhouse)
        .map(|tool| tool.name)
        .chain(ASK_AI_WORKFLOW_READS)
        .map(str::to_string)
        .collect()
}

/// The reads of Ask AI that `props` may not use in `project_id`, whatever is asked of them.
pub fn kept_tools(props: &InteractionProps, project_id: Uuid) -> HashSet<&'static str> {
    let Some(held) = held_in(props, project_id) else {
        return HashSet::new();
    };
    let may_use = |groups: Vec<Vec<&str>>| groups.iter().all(|group| holds_any_of(&held, group));
    all_tools()
        .map(|tool| tool.name)
        .chain(ASK_AI_WORKFLOW_READS)
        .filter(|name| !permission_groups(name).is_some_and(may_use))
        .collect()
}

/// The answer of the read `tool_name` when `props` may not use it with `arguments` in
/// `project_id`, and what kind of refusal it is. To be asked before anything is read: the answer
/// tells the model which permission is missing, or which one a team blocks. `None` when they may
/// use it, and for a tool that is not one of Ask AI's reads.
pub(crate) fn refused_read(
    props: &InteractionProps,
    project_id: Uuid,
    tool_name: &str,
    arguments: &Map<String, Value>,
) -> Option<(ToolExecutionOutcome, ToolRefusal)> {
    let held = held_in(props, project_id)?;
    let mut groups = permission_groups(tool_name)?;
    groups.extend(crate::evidence_for_viewer::permission_groups(
        tool_name, arguments,
    ));
    refused_by_permission(tool_name, &held, groups)
}

/// The answer of `tool_name`, and what kind of refusal it is, when `held` does not hold one
/// permission of each of `groups` or a team blocks any of them; `None` when it may be used.
pub(crate) fn refused_by_permission(
    tool_name: &str,
    held: &HeldPermissions,
    groups: Vec<Vec<&'static str>>,
) -> Option<(ToolExecutionOutcome, ToolRefusal)> {
    let mut missing = groups
        .into_iter()
        .find(|group| !holds_any_of(held, group))?;
    // Many of these reads take more than the wildcard, so it is not named as one to ask for.
    if !is_granted_any(held, &missing) {
        missing.retain(|permission| *permission != READS_EVERY_RESOURCE);
    }
    let (told_model, refusal) = permission_refusal(tool_name, held, &[missing]);
    let why = format!("Permission denied for tool: {tool_name}");
    Some((refused(told_model, why), refusal))
}

/// What a citation of `tool_name` is called on its chip.
pub fn citation_label(tool_name: &str) -> String {
    let label = match tool_name {
        "lookup_context" => "Services, metrics and attribute keys",
        "query_incidents" | "search_incidents" => "Incidents",
        "get_incident_timeline" => "Incident timeline",
        "query_alerts" | "search_alerts" => "Alerts",
        "get_alert_timeline" => "Alert timeline",
        "query_monitors" => "Monitors",
        "query_rum_applications" => "RUM applications",
        "query_rum_web_vitals" => "Web vitals",
        "query_telemetry_resources" => "Infrastructure",
        "query_resource_telemetry" => "Resource telemetry",
        "query_containers" => "Containers",
        "query_network_transceivers" => "Transceivers",
        "query_cloud_resource" => "Cloud resource",
        "query_cloud_accounts" => "Cloud accounts",
        "query_scheduled_maintenance" => "Scheduled maintenance",
        "query_on_call_policies" => "On-call policies",
        "get_on_call_status" => "On-call schedules",
        "query_on_call_pages" => "On-call pages",
        "query_status_pages" => "Status pages",
        "query_status_page_announcements" => "Status page announcements",
        "query_slos" => "SLOs",
        "query_runbooks" => "Runbooks",
        "query_workflows" => "Workflows",
        "query_probes" => "Probes",
        "query_teams" => "Teams",
        "who_is_told" => "Who is told",
        "get_setup_health" => "Setup health",
        "search_docs" | "read_docs" => "Documentation",
        "find_dashboard_page" => "Dashboard page",
        "get_ai_investigation" => "AI investigation",
        "query_ai_insights" => "AI insights",
        "query_data_stores" => "Data stores",
        "query_data_security_issues" => "Data security issues",
        "query_data_store_access" => "Data store access",
        "query_data_security_proposals" => "Data security proposals",
        "draft_data_security_rule" => "Data security rule draft",
        "get_data_table_freshness" => "Data table freshness",
        "get_data_table_lineage" => "Data table lineage",
        "top_exceptions" => "Exceptions",
        "search_logs" => "Logs",
        "log_histogram" => "Log volume",
        "query_metrics" => "Metrics",
        "baseline_anomaly" => "Metric baseline",
        "query_traces" => "Traces",
        "get_trace" => "Trace",
        "query_feature_flag_impact" => "Feature flag impact",
        "search_security_events" => "Security events",
        "security_event_summary" => "Security event summary",
        "security_entity_activity" => "Security entity activity",
        "lookup_threat_intel" => "Threat intelligence",
        "query_security_cases" => "Security cases",
        "query_security_playbooks" => "Security playbooks",
        "get_profile_hotspots" => "Profile hotspots",
        "compare_profiles" => "Profile comparison",
        "get_profile_function" => "Profile function",
        "recent_changes" => "Recent changes",
        "get_change_details" => "Change",
        "list_code_repositories" => "Code repositories",
        "find_code_for_exception" => "Code for exception",
        "search_code" => "Code search",
        "read_code_file" => "Code file",
        FIND_WORKFLOW_COMPONENTS => WORKFLOW_COMPONENTS_CITATION,
        CHECK_WORKFLOW_DRAFT => WORKFLOW_DRAFT_CITATION,
        other => return other.replace('_', " "),
    };
    label.to_string()
}

#[cfg(test)]
#[path = "tools_coverage_tests.rs"]
mod coverage_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::toolbox::ALL_AI_READ_TOOL_NAMES;
    use ou_db_pg::{UserPermission, UserTenantAccessPermission, UserType};
    use serde_json::json;
    use std::collections::{BTreeSet, HashMap};

    const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
    const PROJECT_ID: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);

    fn member_with(permissions: &[&str]) -> InteractionProps {
        let mut props = InteractionProps::root();
        props.is_root = false;
        props.user_type = UserType::User;
        props.user_id = Some("44444444-4444-4444-4444-444444444444".to_string());
        props.tenant_id = Some(PROJECT.to_string());
        let mut access = HashMap::new();
        access.insert(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: permissions
                    .iter()
                    .map(|permission| UserPermission::allow(*permission))
                    .collect(),
                is_sso_sign_in_awaited: false,
            },
        );
        props.user_tenant_access_permission = access;
        props
    }

    #[test]
    fn every_table_a_tool_reads_is_one_this_server_knows() {
        for tool in all_tools() {
            for table in tool.tables {
                assert!(
                    read_permissions_of(table).is_some_and(|(names, _)| !names.is_empty()),
                    "{} reads {table}, which has no read permissions here",
                    tool.name
                );
            }
        }
    }

    #[test]
    fn ask_ai_offers_every_single_read_tool_from_node_toolbox() {
        let expected: BTreeSet<&str> = ALL_AI_READ_TOOL_NAMES.iter().copied().collect();
        let actual: BTreeSet<&str> = all_tools()
            .map(|tool| tool.name)
            .chain(ASK_AI_WORKFLOW_READS.iter().copied())
            .collect();
        assert_eq!(actual, expected);
        assert_eq!(
            all_tools().count() + ASK_AI_WORKFLOW_READS.len(),
            ALL_AI_READ_TOOL_NAMES.len()
        );
    }

    /// The reads that only those who work on the project's security may use.
    const OF_SECURITY: [&str; 11] = [
        "draft_data_security_rule",
        "lookup_threat_intel",
        "query_data_security_issues",
        "query_data_security_proposals",
        "query_data_store_access",
        "query_data_stores",
        "query_security_cases",
        "query_security_playbooks",
        "search_security_events",
        "security_entity_activity",
        "security_event_summary",
    ];

    /// `props`, in a team that has `rows` too.
    fn with_rows(mut props: InteractionProps, rows: Vec<UserPermission>) -> InteractionProps {
        if let Some(access) = props.user_tenant_access_permission.get_mut(PROJECT) {
            access.permissions.extend(rows);
        }
        props
    }

    fn may_use(props: &InteractionProps, tool: &str) -> bool {
        !kept_tools(props, PROJECT_ID).contains(tool)
    }

    /// The reads `props` may use, whatever is offered.
    fn usable(props: &InteractionProps) -> BTreeSet<String> {
        offered_tool_names(true)
            .into_iter()
            .filter(|name| may_use(props, name))
            .collect()
    }

    fn names(tools: &[&str]) -> BTreeSet<String> {
        tools.iter().map(|name| (*name).to_string()).collect()
    }

    /// What the model is told of `tool` when `props` may not use it with `arguments`.
    fn told(
        props: &InteractionProps,
        tool: &str,
        arguments: &Value,
    ) -> Option<(String, ToolRefusal)> {
        let arguments = arguments.as_object().cloned().unwrap_or_default();
        let (refused, refusal) = refused_read(props, PROJECT_ID, tool, &arguments)?;
        assert!(!refused.success && refused.details.is_none(), "{refused:?}");
        assert_eq!(
            refused.error_message,
            Some(format!("Permission denied for tool: {tool}"))
        );
        Some((refused.text, refusal))
    }

    #[test]
    fn every_read_is_offered_whoever_asks_and_clickhouse_decides_the_telemetry_tools() {
        let with_clickhouse = offered_tool_names(true);
        assert_eq!(
            with_clickhouse.len(),
            all_tools().count() + ASK_AI_WORKFLOW_READS.len()
        );
        let without = offered_tool_names(false);
        assert!(without.iter().all(|name| name != "search_logs"));
        for read in [
            "query_incidents",
            "query_security_cases",
            "search_docs",
            "lookup_context",
            "check_workflow_draft",
        ] {
            assert!(without.iter().any(|name| name == read), "{read}");
        }
    }

    #[test]
    fn each_role_may_use_the_reads_its_permissions_open() {
        let everything = names(
            &all_tools()
                .map(|tool| tool.name)
                .chain(ASK_AI_WORKFLOW_READS)
                .collect::<Vec<_>>(),
        );
        for role in ["ProjectOwner", "ProjectAdmin"] {
            assert_eq!(usable(&member_with(&[role])), everything, "{role}");
        }
        let without = |kept: BTreeSet<String>| -> BTreeSet<String> {
            everything.difference(&kept).cloned().collect()
        };
        let member = member_with(&["ProjectMember"]);
        assert_eq!(usable(&member), without(names(&OF_SECURITY)));
        let mut kept_from_a_viewer = names(&OF_SECURITY);
        kept_from_a_viewer.insert("query_ai_insights".to_string());
        assert_eq!(
            usable(&member_with(&["Viewer"])),
            without(kept_from_a_viewer)
        );
        let of_a_blocked_member = with_rows(
            member.clone(),
            vec![
                UserPermission::block("ReadProjectIncident").with_labels(["lbl-1"]),
                UserPermission::block("ReadTelemetryServiceLog"),
                UserPermission::block("ReadProjectMonitor").with_labels(["lbl-1"]),
            ],
        );
        let mut kept_by_the_blocks = names(&OF_SECURITY);
        kept_by_the_blocks.extend(names(&[
            "get_change_details",
            "get_incident_timeline",
            "log_histogram",
            "query_incidents",
            "query_monitors",
            "query_probes",
            "recent_changes",
            "search_incidents",
            "search_logs",
            "who_is_told",
        ]));
        assert_eq!(usable(&of_a_blocked_member), without(kept_by_the_blocks));
        for (permission, opens) in [
            ("SecurityViewer", &OF_SECURITY[..]),
            (
                "IncidentMember",
                &[
                    "get_incident_timeline",
                    "query_incidents",
                    "search_incidents",
                ][..],
            ),
            (
                "ReadProjectMonitor",
                &["query_monitors", "query_probes", "who_is_told"][..],
            ),
            (
                "ReadWorkflow",
                &[
                    "check_workflow_draft",
                    "find_workflow_components",
                    "query_workflows",
                ][..],
            ),
        ] {
            assert_eq!(
                usable(&member_with(&[permission])),
                names(opens),
                "{permission}"
            );
        }
        assert_eq!(usable(&member_with(&[])), BTreeSet::new());

        // ProjectMember does NOT bypass record privacy in investigation_card::may_read_all_of.
        assert!(!reads_all_of_tool(&member, "query_incidents"));
        assert!(!reads_all_of_tool(&member, "query_alerts"));
        assert!(!reads_all_of_tool(&member, "get_ai_investigation"));
    }

    #[test]
    fn a_read_that_is_kept_from_a_role_names_the_permissions_it_needs() {
        let member = member_with(&["ProjectMember"]);
        for (tool, permission) in [
            ("query_security_cases", "Read Security Case"),
            ("query_data_stores", "Read Data Store"),
            ("lookup_threat_intel", "Read Threat Intel Feed"),
        ] {
            assert_eq!(
                told(&member, tool, &Value::Null),
                Some((
                    format!("Error: the current user does not have permission to use {tool}. Answer with the data you already have, and tell the user which permission is missing. It needs one of these permissions: Project Owner, Project Admin, Security Admin, Security Member, Security Viewer, {permission}."),
                    ToolRefusal::Permission
                ))
            );
        }
        // Whoever holds none is told the permissions that open the read, and not the one of every
        // operational resource, which opens few of them.
        let nobody = member_with(&[]);
        for tool in offered_tool_names(true) {
            let words = told(&nobody, &tool, &Value::Null).map(|(words, _)| words);
            assert!(
                words.as_deref().is_some_and(|words| words
                    .contains(" It needs one of these permissions: Project Owner, ")
                    && !words.contains("Read All Operational Resources")),
                "{tool}: {words:?}"
            );
        }
        // What is no read of Ask AI's is refused by its own rules.
        for other in ["create_incident", "run_kubectl", "mcp__github__search"] {
            assert_eq!(told(&nobody, other, &Value::Null), None, "{other}");
        }
    }

    #[test]
    fn a_read_that_a_team_blocks_names_the_block_and_whether_it_is_for_some_labels() {
        let member = member_with(&["ProjectMember"]);
        let in_a_team = |blocks: Vec<UserPermission>| with_rows(member.clone(), blocks);
        let logs_blocked = in_a_team(vec![UserPermission::block("ReadTelemetryServiceLog")]);
        let blocks_logs = |tool: &str| {
            Some((
                format!("Error: the current user does not have permission to use {tool}. Answer with the data you already have, and tell the user why: they hold a permission it needs, but a team they belong to blocks Read Logs, and a block on any permission this tool accepts refuses it."),
                ToolRefusal::TeamBlock,
            ))
        };
        assert_eq!(
            told(&logs_blocked, "search_logs", &Value::Null),
            blocks_logs("search_logs")
        );
        // One that reads several kinds of record is refused for the kind that is blocked alone.
        let of_a_host = |signal: &str| json!({ "resourceType": "Host", "signal": signal });
        let tool = "query_resource_telemetry";
        assert!(may_use(&logs_blocked, tool));
        assert_eq!(
            told(&logs_blocked, tool, &of_a_host("logs")),
            blocks_logs(tool)
        );
        assert_eq!(told(&logs_blocked, tool, &of_a_host("metrics")), None);

        let some_incidents = in_a_team(vec![
            UserPermission::block("ReadProjectIncident").with_labels(["lbl-1"])
        ]);
        assert_eq!(
            told(&some_incidents, "query_incidents", &Value::Null),
            Some((
                "Error: the current user does not have permission to use query_incidents. Answer with the data you already have, and tell the user why: they hold a permission it needs, but a team they belong to blocks Read Incident on some labels, and a block on any permission this tool accepts refuses it everywhere.".to_string(),
                ToolRefusal::TeamBlock
            ))
        );
        assert_eq!(told(&some_incidents, "query_alerts", &Value::Null), None);

        // The one of every operational resource is named when it is what a team blocks.
        let no_resources = in_a_team(vec![UserPermission::block(READS_EVERY_RESOURCE)]);
        let words = told(&no_resources, "query_monitors", &Value::Null).map(|(words, _)| words);
        assert!(
            words
                .as_deref()
                .is_some_and(|words| words.contains(" blocks Read All Operational Resources, and ")),
            "{words:?}"
        );
    }

    #[test]
    fn a_server_admin_and_oneuptimes_own_run_are_refused_nothing() {
        let admin = InteractionProps {
            is_master_admin: true,
            ..InteractionProps::default()
        };
        for props in [admin, InteractionProps::root()] {
            assert!(kept_tools(&props, PROJECT_ID).is_empty());
            for tool in offered_tool_names(true) {
                assert_eq!(told(&props, &tool, &json!({ "signal": "logs" })), None);
            }
        }
    }

    #[test]
    fn label_scoped_readers_use_their_tools_and_blocks_keep_them() {
        // A label-scoped Monitor reader uses both `who_is_told` and `query_monitors` (executed
        // through PgService so only labeled monitors are returned), while `reads_all_of_tool`
        // remains false!
        let monitor_reader = with_rows(
            member_with(&[]),
            vec![UserPermission::allow("ReadProjectMonitor").with_labels(["lbl-1"])],
        );
        assert!(may_use(&monitor_reader, "who_is_told"));
        assert!(may_use(&monitor_reader, "query_monitors"));
        assert!(!may_use(&monitor_reader, "get_setup_health"));
        assert!(!reads_all_of_tool(&monitor_reader, "query_monitors"));

        // Blocking ReadProjectMonitor keeps both who_is_told and query_monitors.
        let blocked_monitor = with_rows(
            member_with(&["ProjectMember"]),
            vec![UserPermission::block("ReadProjectMonitor")],
        );
        assert!(!may_use(&blocked_monitor, "who_is_told"));
        assert!(!may_use(&blocked_monitor, "query_monitors"));
        assert!(may_use(&blocked_monitor, "get_setup_health"));

        // A CodeRepository reader uses search_code, read_code_file, and find_code_for_exception.
        let code_reader = member_with(&["ReadCodeRepository"]);
        for tool in ["search_code", "read_code_file", "find_code_for_exception"] {
            assert!(may_use(&code_reader, tool), "{tool}");
        }

        // An exception-only reader uses find_code_for_exception but not search_code / read_code_file.
        let exception_reader = member_with(&["ReadTelemetryException"]);
        assert!(may_use(&exception_reader, "find_code_for_exception"));
        assert!(!may_use(&exception_reader, "search_code"));
        assert!(!may_use(&exception_reader, "read_code_file"));
    }

    #[test]
    fn a_citation_is_named_for_what_it_read() {
        assert_eq!(citation_label("query_incidents"), "Incidents");
        assert_eq!(citation_label("search_code"), "Code search");
        assert_eq!(citation_label("read_code_file"), "Code file");
        assert_eq!(citation_label("search_docs"), "Documentation");
        assert_eq!(citation_label("get_profile_hotspots"), "Profile hotspots");
        assert_eq!(citation_label("some_new_tool"), "some new tool");
    }
}

#[cfg(test)]
#[path = "tools_tests.rs"]
mod runtime_const_tests;
