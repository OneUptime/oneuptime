//! The tools Ask AI offers a person (#14462): only tools that read the project's real
//! records on this server, and of those only the ones whose every table the person may read
//! across the whole project.
//!
//! The toolbox reads as OneUptime, scoped to the project but to no one in it: it neither
//! narrows what it returns to the labels a person may read nor leaves out the private
//! incidents and alerts they are not on. So a tool is offered only to whoever may read all of
//! what it can return - every table it reads, project-wide, with no block on any of it; and a
//! tool that can return a private incident or alert only to whoever may read every one (a
//! Project Owner or Project Admin, OneUptime or a server admin). Anyone else is offered fewer
//! tools, never more data than they may read.
//!
//! The two reads a workflow's draft is written with ([`ASK_AI_WORKFLOW_READS`]), the incidents
//! reads (`who_is_told`, `get_setup_health`), and the code readers (`find_code_for_exception`,
//! `search_code`, `read_code_file`) run as the signed-in person themselves, so each is offered
//! under Node's viewer-scoped permission gate rather than requiring whole-table OneUptime access.
//!
//! Left out for everyone, because on this server they would answer with something that is not
//! the project's data: the docs tools (`search_docs`, `read_docs`, `find_dashboard_page`),
//! the data security rule drafter, and the tools whose records are read from tables this server
//! does not fill (security, data security, data observability and profiles).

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

/// How Ask AI decides whether a person may be offered a tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskAiGate {
    /// Whole-table OneUptime read: caller must read every table in `tables` project-wide with no
    /// block, and bypass record privacy if any table can hold private records or `reads_ai_runs`.
    WholeTables,
    /// Viewer-scoped `get_setup_health` (`SETUP_HEALTH_TOOL_PERMISSIONS`): runs as the signed-in
    /// person via `SetupHealthService.getForCaller`, offered to any project role.
    SetupHealth,
    /// Viewer-scoped `who_is_told` (`WhoIsToldTools.ts`): runs as the signed-in person via
    /// `WhoIsToldService.getForMonitor`, offered to whoever holds any `Monitor` read permission
    /// (including label-scoped) with no block.
    MonitorReaders,
    /// Viewer-scoped `search_code` / `read_code_file` (`CodeTools.ts`): runs as the signed-in
    /// person via `PgService`, offered to whoever holds any `CodeRepository` read permission
    /// (including label-scoped) with no block.
    CodeReaders,
    /// Viewer-scoped `find_code_for_exception` (`CodeTools.ts`): runs as the signed-in person via
    /// `PgService`, offered to whoever holds any `TelemetryException` OR `CodeRepository` read
    /// permission with no block.
    CodeForExceptionReaders,
}

/// Who may read Setup Health (`SETUP_HEALTH_TOOL_PERMISSIONS` in Node's `SetupHealthTools.ts`).
const SETUP_HEALTH_READERS: [&str; 4] = ["ProjectOwner", "ProjectAdmin", "ProjectMember", "Viewer"];

/// One tool Ask AI may offer, and the tables what it returns is read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AskAiTool {
    /// The toolbox's name for it.
    pub name: &'static str,
    /// Every table it reads, PostgreSQL's and ClickHouse's.
    pub tables: &'static [&'static str],
    /// Whether it reads the project's telemetry in ClickHouse, and so is offered only where
    /// this server reads ClickHouse.
    pub reads_clickhouse: bool,
    /// Whether it reads OneUptime AI's own runs, which only whoever may read every incident
    /// and alert may be shown.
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
        gate: AskAiGate::WholeTables,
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
        gate: AskAiGate::WholeTables,
    }
}

/// The tools Ask AI may offer on this server, in the toolbox's order.
pub const ASK_AI_TOOLS: [AskAiTool; 39] = [
    // The project's services, its metrics' names, or a signal's attribute keys - a security
    // event's are not read (`lookup_context`). The keys of a metric OneUptime records itself
    // (`MutableMetricItem`) are read as any metric's, held to who may read metrics, as Node
    // held them (`TelemetryReadAccess.getModelForTelemetryType`).
    ch(
        "lookup_context",
        &[
            "Service",
            "MetricType",
            "LogItemV3",
            "MetricItemV3",
            "SpanItemV3",
            "ExceptionItemV3",
        ],
    ),
    pg(
        "query_incidents",
        &["Incident", "IncidentSeverity", "IncidentState"],
    ),
    pg(
        "search_incidents",
        &["Incident", "IncidentSeverity", "IncidentState"],
    ),
    pg(
        "get_incident_timeline",
        &[
            "Incident",
            "IncidentFeed",
            "IncidentState",
            "IncidentStateTimeline",
        ],
    ),
    pg(
        "get_alert_timeline",
        &["Alert", "AlertFeed", "AlertState", "AlertStateTimeline"],
    ),
    pg("query_alerts", &["Alert", "AlertSeverity", "AlertState"]),
    pg("search_alerts", &["Alert", "AlertSeverity", "AlertState"]),
    pg("query_monitors", &["Monitor", "MonitorStatus"]),
    pg("query_rum_applications", &["RumApplication"]),
    ch("query_rum_web_vitals", &["MetricItemV3"]),
    pg(
        "query_telemetry_resources",
        &[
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
        ],
    ),
    ch(
        "query_resource_telemetry",
        &[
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
            "MetricItemV3",
            "SpanItemV3",
            "LogItemV3",
        ],
    ),
    ch("query_containers", &["MetricItemV3"]),
    ch("query_network_transceivers", &["MetricItemV3"]),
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
    pg_gated("who_is_told", &["Monitor"], AskAiGate::MonitorReaders),
    pg_gated(
        "get_setup_health",
        &["Monitor", "OnCallDutyPolicy", "StatusPage"],
        AskAiGate::SetupHealth,
    ),
    AskAiTool {
        name: "get_ai_investigation",
        tables: &["AIRun", "AIRunEvent", "Incident", "Alert"],
        reads_clickhouse: false,
        reads_ai_runs: true,
        gate: AskAiGate::WholeTables,
    },
    pg("query_ai_insights", &["AIInsight"]),
    pg("top_exceptions", &["TelemetryException"]),
    ch("search_logs", &["LogItemV3"]),
    ch("log_histogram", &["LogItemV3"]),
    ch("query_metrics", &["MetricItemV3"]),
    ch("baseline_anomaly", &["MetricItemV3"]),
    ch("query_traces", &["SpanItemV3"]),
    ch("get_trace", &["SpanItemV3"]),
    pg(
        "recent_changes",
        &[
            "Monitor",
            "MonitorStatus",
            "MonitorStatusTimeline",
            "ChangeEventV1",
        ],
    ),
];

/// More tools that read only what they say, on PostgreSQL or ClickHouse: offered on the same
/// terms as [`ASK_AI_TOOLS`].
pub const ASK_AI_MORE_TOOLS: [AskAiTool; 6] = [
    ch("get_change_details", &["ChangeEventV1"]),
    ch(
        "query_feature_flag_impact",
        &["SpanItemV3", "ExceptionItemV3", "RumSessionV1", "Service"],
    ),
    pg("list_code_repositories", &["CodeRepository"]),
    pg_gated(
        "find_code_for_exception",
        &["CodeRepository", "TelemetryException"],
        AskAiGate::CodeForExceptionReaders,
    ),
    pg_gated("search_code", &["CodeRepository"], AskAiGate::CodeReaders),
    pg_gated(
        "read_code_file",
        &["CodeRepository"],
        AskAiGate::CodeReaders,
    ),
];

/// Every tool Ask AI may offer.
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
fn reads_whole_table(held: &HeldPermissions, table: &str) -> bool {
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

/// Whether `held` may read the project's workflows, as Node's workflow reads asked
/// (`requiredPermissions`): one of Workflow's read permissions, and no block on any of them.
fn reads_workflows(held: &HeldPermissions) -> bool {
    read_permissions_of("Workflow").is_some_and(|(names, _)| holds_any_of(held, &names))
}

/// The names of the tools Ask AI offers `props`, with ClickHouse's when this server reads it.
pub fn offered_tool_names(props: &InteractionProps, reads_clickhouse: bool) -> Vec<String> {
    let sees_everything = props.is_root || props.is_master_admin;
    let reads_private_records = should_bypass_record_privacy(props);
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
                AskAiGate::WholeTables => {
                    let private_ok = reads_private_records
                        || !(tool.reads_ai_runs
                            || tool.tables.iter().any(|table| holds_private_records(table)));
                    private_ok
                        && tool
                            .tables
                            .iter()
                            .all(|table| reads_whole_table(&held, table))
                }
                AskAiGate::SetupHealth => holds_any_of(&held, &SETUP_HEALTH_READERS),
                AskAiGate::MonitorReaders => holds_any_table_read(&held, "Monitor"),
                AskAiGate::CodeReaders => holds_any_table_read(&held, "CodeRepository"),
                AskAiGate::CodeForExceptionReaders => {
                    let mut combined = Vec::new();
                    for table in ["TelemetryException", "CodeRepository"] {
                        if let Some((names, wildcard)) = read_permissions_of(table) {
                            for name in names.into_iter().chain(wildcard) {
                                if !combined.contains(&name) {
                                    combined.push(name);
                                }
                            }
                        }
                    }
                    holds_any_of(&held, &combined)
                }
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
        "get_ai_investigation" => "AI investigation",
        "query_ai_insights" => "AI insights",
        "top_exceptions" => "Exceptions",
        "search_logs" => "Logs",
        "log_histogram" => "Log volume",
        "query_metrics" => "Metrics",
        "baseline_anomaly" => "Metric baseline",
        "query_traces" => "Traces",
        "get_trace" => "Trace",
        "query_feature_flag_impact" => "Feature flag impact",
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
mod tests {
    use super::*;
    use ou_db_pg::{UserPermission, UserTenantAccessPermission, UserType};
    use std::collections::HashMap;

    const PROJECT: &str = "11111111-1111-1111-1111-111111111111";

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
    fn every_tool_is_one_the_toolbox_offers_and_reads() {
        let toolbox: Vec<String> = crate::toolbox::build_full_toolbox_definitions(false, true)
            .into_iter()
            .map(|tool| tool.name)
            .collect();
        for tool in all_tools() {
            assert!(
                toolbox.iter().any(|name| name == tool.name),
                "{}",
                tool.name
            );
        }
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
    }

    #[test]
    fn a_member_who_may_not_read_every_private_incident_is_not_offered_incident_tools() {
        let member = member_with(&["ProjectMember"]);
        let offered = offered_tool_names(&member, true);
        for private in [
            "query_incidents",
            "get_incident_timeline",
            "query_alerts",
            "get_ai_investigation",
            "query_on_call_pages",
        ] {
            assert!(!offered.iter().any(|name| name == private), "{private}");
        }
        assert!(offered.iter().any(|name| name == "query_monitors"));
    }

    #[test]
    fn someone_with_no_read_permission_is_offered_nothing_it_reads() {
        let nobody = member_with(&[]);
        let offered = offered_tool_names(&nobody, true);
        assert!(!offered.iter().any(|name| name == "query_monitors"));
        assert!(!offered.iter().any(|name| name == "search_logs"));
        assert!(!offered
            .iter()
            .any(|name| name == "find_workflow_components"));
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
    fn viewer_and_scoped_readers_get_viewer_scoped_incidents_and_code_tools() {
        // A Viewer gets get_setup_health (even without whole-table OnCall/StatusPage grants).
        let viewer = member_with(&["Viewer"]);
        let offered = offered_tool_names(&viewer, false);
        assert!(offered.iter().any(|name| name == "get_setup_health"));
        assert!(offered.iter().any(|name| name == "who_is_told"));

        // A Monitor-only reader (even label-scoped!) gets who_is_told without OnCallDutyPolicy.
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
        assert!(
            offered.iter().any(|name| name == "who_is_told"),
            "label-scoped Monitor reader must be offered who_is_told: {offered:?}"
        );
        assert!(!offered.iter().any(|name| name == "query_monitors"));
        assert!(!offered.iter().any(|name| name == "get_setup_health"));

        // Blocking ReadProjectMonitor removes who_is_told.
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
        assert_eq!(citation_label("some_new_tool"), "some new tool");
    }
}
