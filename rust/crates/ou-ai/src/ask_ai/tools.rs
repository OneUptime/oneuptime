//! The read tools Ask AI offers a person (`#14462`, `#16114`).
//!
//! Every PostgreSQL read tool runs directly through `PgService` under the signed-in caller's
//! `InteractionProps` (applying table/label RBAC and private-record narrowing inside SQL before
//! `LIMIT`), and every ClickHouse telemetry tool runs with the caller's `TelemetryScope` and
//! `without_company_ai_chats` privacy filter. Offering therefore follows Node's viewer-scoped
//! toolbox gate (`AIToolbox.hasPermissionForTool` with `labelledBlocksRefuse: true`): whoever
//! holds a read permission for what a tool reads — with no team block on any of it — is offered
//! the tool and sees only the records and telemetry they are authorized to read.

use ou_db_pg::record_privacy::{private_record_columns, should_bypass_record_privacy};
use ou_db_pg::table_permission::ModelPermissions;
use ou_db_pg::{find_table, DatabaseRequestType, HeldPermissions, InteractionProps, RbacEngine};

use crate::setup_actions::holds_any_of;
use crate::setup_actions::workflow::{
    CHECK_WORKFLOW_DRAFT, FIND_WORKFLOW_COMPONENTS, WORKFLOW_COMPONENTS_CITATION,
    WORKFLOW_DRAFT_CITATION,
};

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

/// How Ask AI decides whether a person may be offered a read tool.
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
    /// How Ask AI gates offering this tool to a signed-in person.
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
/// this server does not know (which no one is offered).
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

/// Whether `held` holds any read permission of `table` (including label-scoped) with no block
/// on any of them (matching Node's viewer-scoped tool gates).
fn holds_any_table_read(held: &HeldPermissions, table: &str) -> bool {
    let Some((names, wildcard)) = read_permissions_of(table) else {
        return false;
    };
    let mut all = names;
    if let Some(wildcard) = wildcard {
        if !all.contains(&wildcard) {
            all.push(wildcard);
        }
    }
    holds_any_of(held, &all)
}

/// Whether `held` holds any read permission across `tables` and has no block on any of them.
fn holds_any_of_tables(held: &HeldPermissions, tables: &[&str]) -> bool {
    let mut combined = Vec::new();
    for table in tables {
        if let Some((names, wildcard)) = read_permissions_of(table) {
            for name in names.into_iter().chain(wildcard) {
                if !combined.contains(&name) {
                    combined.push(name);
                }
            }
        }
    }
    !combined.is_empty() && holds_any_of(held, &combined)
}

/// Whether `held` may read the project's workflows, as Node's workflow reads asked
/// (`requiredPermissions`): one of Workflow's read permissions, and no block on any of them.
fn reads_workflows(held: &HeldPermissions) -> bool {
    read_permissions_of("Workflow").is_some_and(|(names, _)| holds_any_of(held, &names))
}

/// The names of the tools Ask AI offers `props`, with ClickHouse's when this server reads it.
pub fn offered_tool_names(props: &InteractionProps, reads_clickhouse: bool) -> Vec<String> {
    // OneUptime's own run holds no permission to offer a tool by. What a tool answers is held to
    // the readers of its report, when it has some.
    let sees_everything = props.is_root || props.is_master_admin;
    let held = RbacEngine::held_permissions_for(props, props.normalized_tenant_id().as_deref());
    let workflow_reads = ASK_AI_WORKFLOW_READS
        .iter()
        .filter(|_| sees_everything || reads_workflows(&held))
        .map(|name| (*name).to_string());
    all_tools()
        .filter(|tool| reads_clickhouse || !tool.reads_clickhouse)
        .filter(|tool| {
            if sees_everything {
                return true;
            }
            match tool.gate {
                AskAiGate::ViewerTables => tool
                    .tables
                    .iter()
                    .all(|table| holds_any_table_read(&held, table)),
                AskAiGate::AnyOfTables => holds_any_of_tables(&held, tool.tables),
                AskAiGate::Containers => {
                    holds_any_of_tables(&held, &["DockerHost", "PodmanHost"])
                        && holds_any_table_read(&held, "MetricItemV3")
                }
                AskAiGate::AnyPermission(permissions) => holds_any_of(&held, permissions),
            }
        })
        .map(|tool| tool.name.to_string())
        .chain(workflow_reads)
        .collect()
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
    use std::collections::{BTreeSet, HashMap};

    const PROJECT: &str = "11111111-1111-4111-8111-111111111111";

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

    #[test]
    fn an_owner_is_offered_every_tool_and_clickhouse_decides_the_telemetry_tools() {
        let owner = member_with(&["ProjectOwner"]);
        let with_clickhouse = offered_tool_names(&owner, true);
        assert_eq!(
            with_clickhouse.len(),
            all_tools().count() + ASK_AI_WORKFLOW_READS.len()
        );
        let without = offered_tool_names(&owner, false);
        assert!(without.iter().all(|name| name != "search_logs"));
        assert!(without.iter().any(|name| name == "query_incidents"));
        assert!(without.iter().any(|name| name == "search_docs"));
        assert!(without.iter().any(|name| name == "lookup_context"));
    }

    #[test]
    fn non_admin_members_and_viewers_get_viewer_scoped_incidents_alerts_docs_and_telemetry() {
        let member = member_with(&["ProjectMember"]);
        let offered = offered_tool_names(&member, true);
        for tool in [
            "query_incidents",
            "search_incidents",
            "get_incident_timeline",
            "query_alerts",
            "search_alerts",
            "get_alert_timeline",
            "get_ai_investigation",
            "query_on_call_pages",
            "query_monitors",
            "search_docs",
            "read_docs",
            "find_dashboard_page",
            "get_profile_hotspots",
            "compare_profiles",
            "get_profile_function",
            "get_data_table_freshness",
            "get_data_table_lineage",
        ] {
            assert!(offered.iter().any(|name| name == tool), "missing {tool}");
        }
        // ProjectMember does NOT bypass record privacy in investigation_card::may_read_all_of.
        assert!(!reads_all_of_tool(&member, "query_incidents"));
        assert!(!reads_all_of_tool(&member, "query_alerts"));
        assert!(!reads_all_of_tool(&member, "get_ai_investigation"));

        // ProjectMember does NOT get Security/Data Security tools without Security roles.
        assert!(!offered.iter().any(|name| name == "query_data_stores"));
        assert!(!offered.iter().any(|name| name == "search_security_events"));
        assert!(!offered
            .iter()
            .any(|name| name == "draft_data_security_rule"));

        // SecurityViewer gets Data Security & SIEM read tools.
        let sec_viewer = member_with(&["SecurityViewer"]);
        let sec_offered = offered_tool_names(&sec_viewer, true);
        for tool in [
            "query_data_stores",
            "query_data_security_issues",
            "query_data_store_access",
            "query_data_security_proposals",
            "draft_data_security_rule",
            "search_security_events",
            "security_event_summary",
            "security_entity_activity",
            "lookup_threat_intel",
            "query_security_cases",
            "query_security_playbooks",
        ] {
            assert!(
                sec_offered.iter().any(|name| name == tool),
                "SecurityViewer missing {tool}"
            );
        }
    }

    #[test]
    fn someone_with_no_read_permission_is_offered_nothing_it_reads() {
        let nobody = member_with(&[]);
        let offered = offered_tool_names(&nobody, true);
        assert!(offered.is_empty(), "unexpected tools: {offered:?}");
    }

    #[test]
    fn whoever_may_read_the_workflows_is_offered_the_workflow_reads() {
        let reader = member_with(&["ReadWorkflow"]);
        let offered = offered_tool_names(&reader, false);
        for read in ASK_AI_WORKFLOW_READS {
            assert!(offered.iter().any(|name| name == read), "{read}");
        }
        assert!(!offered.iter().any(|name| name == "query_monitors"));
        assert_eq!(citation_label("check_workflow_draft"), "Workflow draft");
    }

    #[test]
    fn label_scoped_readers_get_their_tools_and_blocks_remove_them() {
        // A label-scoped Monitor reader gets both `who_is_told` and `query_monitors` (executed
        // through PgService so only labeled monitors are returned), while `reads_all_of_tool`
        // remains false!
        let mut monitor_reader = member_with(&[]);
        if let Some(access) = monitor_reader
            .user_tenant_access_permission
            .get_mut(PROJECT)
        {
            access
                .permissions
                .push(UserPermission::allow("ReadProjectMonitor").with_labels(["lbl-1"]));
        }
        let offered = offered_tool_names(&monitor_reader, false);
        assert!(offered.iter().any(|name| name == "who_is_told"));
        assert!(offered.iter().any(|name| name == "query_monitors"));
        assert!(!offered.iter().any(|name| name == "get_setup_health"));
        assert!(!reads_all_of_tool(&monitor_reader, "query_monitors"));

        // Blocking ReadProjectMonitor removes both who_is_told and query_monitors.
        let mut blocked_monitor = member_with(&["ProjectMember"]);
        if let Some(access) = blocked_monitor
            .user_tenant_access_permission
            .get_mut(PROJECT)
        {
            access
                .permissions
                .push(UserPermission::block("ReadProjectMonitor"));
        }
        let offered = offered_tool_names(&blocked_monitor, false);
        assert!(!offered.iter().any(|name| name == "who_is_told"));
        assert!(!offered.iter().any(|name| name == "query_monitors"));
        assert!(offered.iter().any(|name| name == "get_setup_health"));

        // A CodeRepository reader gets search_code, read_code_file, and find_code_for_exception.
        let code_reader = member_with(&["ReadCodeRepository"]);
        let offered = offered_tool_names(&code_reader, false);
        for tool in ["search_code", "read_code_file", "find_code_for_exception"] {
            assert!(offered.iter().any(|name| name == tool), "{tool}");
        }

        // An exception-only reader gets find_code_for_exception but not search_code / read_code_file.
        let exception_reader = member_with(&["ReadTelemetryException"]);
        let offered = offered_tool_names(&exception_reader, false);
        assert!(offered.iter().any(|name| name == "find_code_for_exception"));
        assert!(!offered.iter().any(|name| name == "search_code"));
        assert!(!offered.iter().any(|name| name == "read_code_file"));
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
