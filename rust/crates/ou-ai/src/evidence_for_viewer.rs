//! The query behind a citation, run again for someone who may read only part of what it read
//! (#14462). Node ran it under the viewer's own props (`rerunInvestigationEvidence`), so it read
//! what they may open in the dashboard and nothing more. Here the tool runs again on the
//! project's read-only tools, held to the same:
//! - Node's gate comes first (`AIToolbox.hasPermissionForTool`): for each kind of thing the tool
//!   reads, the viewer holds one of the permissions that read it, and no team of theirs blocks
//!   any of them, even on some labels. Else they are told "Permission denied for tool: <name>",
//!   Node's words.
//! - Its telemetry is read only from the resources whose telemetry the viewer may read, less
//!   those a block takes away ([`TelemetryReadScopes`]), as Node's tools read it.
//! - Each record it lists is kept only when the viewer may read it, as the model service reads
//!   it for them. The record it was asked about is not found when they may not read it.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::atomic::AtomicI64;
use std::sync::Arc;

use async_trait::async_trait;
use ou_code_host::allowance::{CodeRepositoryAllowance, EVERY_CODE_REPOSITORY};
use ou_db_pg::{
    find_table, DbError, HeldPermissions, InteractionProps, PgService, RbacEngine, ReadAudience,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::agentic::{ObservabilityToolExecutor, ToolExecutionOutcome};
use crate::ask_ai::tools::{read_permissions_of, reads_whole_table};
use crate::command_reach::CommandReach;
use crate::incidents_tool_reads::{self, no_monitor_named};
use crate::investigation_card::row_uuid;
use crate::pipelines::AiState;
use crate::telemetry_read_scope::{TelemetryReadScopes, TelemetryScope};
use crate::toolbox::{
    ClickHouseQueryClient, PgClickHouseToolExecutor, ToolCallerContext, TELEMETRY_NOT_HELD_MESSAGE,
};

/// What the viewer is told when what the tool read cannot be held to what they may read.
pub(crate) const EVIDENCE_NOT_LOADED_MESSAGE: &str = "This evidence could not be loaded.";

/// The most records the model service is asked about at once.
const RECORDS_PER_READ: usize = 100;

/// Who may read every kind of telemetry, and the project's records the tools list
/// (`CONTEXT_READ_PERMISSIONS`, `DOCS_TOOL_PERMISSIONS`).
const PROJECT_READERS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "TelemetryAdmin",
    "TelemetryMember",
    "TelemetryViewer",
];

/// Who may read the project's setup health (`SETUP_HEALTH_TOOL_PERMISSIONS`).
const SETUP_HEALTH_READERS: &[&str] = &["ProjectOwner", "ProjectAdmin", "ProjectMember", "Viewer"];

/// Who may read data security (`DATA_SECURITY_READ_PERMISSIONS`).
const DATA_SECURITY_READERS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "SecurityViewer",
    "ReadDataStore",
];

/// The kinds of resource `query_telemetry_resources` lists, each the table it is read from.
const RESOURCE_KINDS: &[(&str, &str)] = &[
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

/// The tables `query_telemetry_resources` reads (`RESOURCE_DESCRIPTORS`).
const RESOURCE_TABLES: &[&str] = &[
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

/// Who may run a tool (Node's `requiredPermissions`, or its `getRequiredPermissionGroups`).
#[derive(Debug, Clone, Copy)]
enum Reads {
    /// Whoever may read records of this table, as the table says.
    Table(&'static str),
    /// Whoever may read records of one of these tables (one group of all their permissions).
    AnyTable(&'static [&'static str]),
    /// Whoever holds one of these.
    AnyOf(&'static [&'static str]),
    /// Whoever may read the telemetry the arguments' `signal` names: metrics, logs or traces.
    Signal,
    /// Whoever may read the parent infrastructure table named by `args["resourceType"]`.
    ResourceType,
}

/// What of a tool's answer is the project's records, held to what the viewer may read.
#[derive(Debug, Clone, Copy)]
enum Records {
    /// The list under the key: each a record of the table, named by its `id`.
    List(&'static str, &'static str),
    /// The list under `key`: each a record named by its `id`, of the table its `kind` names.
    Kinds {
        key: &'static str,
        kind: &'static str,
        tables: &'static [(&'static str, &'static str)],
    },
    /// The list under `key`: each about the record of `table` its `field` names.
    About {
        key: &'static str,
        field: &'static str,
        table: &'static str,
    },
    /// The list under `key` (each item about `table` via `field`), plus nested arrays inside each
    /// kept item (each `(nested_key, count_key, nested_field, nested_table)`).
    AboutWithNested {
        key: &'static str,
        field: &'static str,
        table: &'static str,
        nested: &'static [(&'static str, &'static str, &'static str, &'static str)],
    },
    /// A list inside a nested JSON object (`answer[object][key]`), each item named by `field`
    /// in `table`, optionally updating `answer[object][count_key]`.
    InObject {
        object: &'static str,
        key: &'static str,
        count_key: Option<&'static str>,
        field: &'static str,
        table: &'static str,
    },
    /// The probes under `probes`: the project's, each a record of `Probe`, and the global ones,
    /// which every project reads (Node reads those as OneUptime).
    Probes,
    /// The record the arguments name (the first of `args` that is an id): when the viewer may
    /// not read it, it is not found.
    Asked {
        args: &'static [&'static str],
        table: &'static str,
        not_found: NotFound,
    },
}

/// What a tool answers about a record the viewer may not read.
#[derive(Debug, Clone, Copy)]
enum NotFound {
    /// This sentence, `{id}` the record's id, as Node's tool answered (`dataForLlm`).
    Sentence(&'static str),
}

/// How one or more tools are held to what the viewer may read.
#[derive(Debug)]
struct Holding {
    tools: &'static [&'static str],
    /// Every one of these must admit the viewer.
    reads: &'static [Reads],
    /// The telemetry tables the tools read, each held to the viewer's resources.
    telemetry: &'static [&'static str],
    records: &'static [Records],
}

const fn rows_of(
    tools: &'static [&'static str],
    reads: &'static [Reads],
    records: &'static [Records],
) -> Holding {
    Holding {
        tools,
        reads,
        telemetry: &[],
        records,
    }
}

const fn telemetry(
    tools: &'static [&'static str],
    reads: &'static [Reads],
    tables: &'static [&'static str],
) -> Holding {
    Holding {
        tools,
        reads,
        telemetry: tables,
        records: &[],
    }
}

/// Every tool whose evidence is loaded again, as it is held to what the viewer may read.
static HOLDINGS: &[Holding] = &[
    Holding {
        tools: &["lookup_context"],
        reads: &[Reads::AnyOf(PROJECT_READERS)],
        telemetry: &["LogItemV3", "MetricItemV3", "SpanItemV3", "ExceptionItemV3"],
        records: &[
            Records::List("services", "Service"),
            Records::List("monitors", "Monitor"),
        ],
    },
    rows_of(
        &["query_incidents", "search_incidents"],
        &[Reads::Table("Incident")],
        &[Records::List("incidents", "Incident")],
    ),
    rows_of(
        &["get_incident_timeline"],
        &[Reads::Table("Incident")],
        &[
            Records::Asked {
                args: &["incidentId", "id"],
                table: "Incident",
                not_found: NotFound::Sentence("Incident {id} was not found in this project."),
            },
            Records::Kinds {
                key: "timeline",
                kind: "kind",
                tables: &[
                    ("stateChange", "IncidentStateTimeline"),
                    ("feed", "IncidentFeed"),
                ],
            },
        ],
    ),
    rows_of(
        &["query_alerts", "search_alerts"],
        &[Reads::Table("Alert")],
        &[Records::List("alerts", "Alert")],
    ),
    rows_of(
        &["get_alert_timeline"],
        &[Reads::Table("Alert")],
        &[
            Records::Asked {
                args: &["alertId", "id"],
                table: "Alert",
                not_found: NotFound::Sentence("Alert {id} was not found in this project."),
            },
            Records::Kinds {
                key: "timeline",
                kind: "kind",
                tables: &[("stateChange", "AlertStateTimeline"), ("feed", "AlertFeed")],
            },
        ],
    ),
    rows_of(
        &["query_monitors"],
        &[Reads::Table("Monitor")],
        &[Records::List("monitors", "Monitor")],
    ),
    rows_of(
        &["query_rum_applications"],
        &[Reads::Table("RumApplication")],
        &[Records::List("rows", "RumApplication")],
    ),
    telemetry(
        &["query_rum_web_vitals"],
        &[Reads::Table("RumApplication"), Reads::Table("MetricItemV3")],
        &["MetricItemV3"],
    ),
    rows_of(
        &["query_telemetry_resources"],
        &[Reads::AnyTable(RESOURCE_TABLES)],
        &[Records::Kinds {
            key: "resources",
            kind: "resourceType",
            tables: RESOURCE_KINDS,
        }],
    ),
    telemetry(
        &["query_resource_telemetry"],
        &[Reads::ResourceType, Reads::Signal],
        &["MetricItemV3", "LogItemV3", "SpanItemV3"],
    ),
    telemetry(
        &["query_containers"],
        &[
            Reads::AnyTable(&["DockerHost", "PodmanHost"]),
            Reads::Table("MetricItemV3"),
        ],
        &["MetricItemV3"],
    ),
    rows_of(
        &["query_network_transceivers"],
        &[Reads::Table("NetworkDevice")],
        &[],
    ),
    rows_of(
        &["query_cloud_resource"],
        &[Reads::Table("CloudResource")],
        &[],
    ),
    rows_of(
        &["query_cloud_accounts"],
        &[Reads::Table("CloudAccount")],
        &[Records::List("rows", "CloudAccount")],
    ),
    rows_of(
        &["query_scheduled_maintenance"],
        &[Reads::Table("ScheduledMaintenance")],
        &[Records::List("rows", "ScheduledMaintenance")],
    ),
    rows_of(
        &["query_on_call_policies"],
        &[Reads::Table("OnCallDutyPolicy")],
        &[Records::List("rows", "OnCallDutyPolicy")],
    ),
    rows_of(
        &["get_on_call_status"],
        &[Reads::AnyTable(&[
            "OnCallDutyPolicySchedule",
            "OnCallDutyPolicy",
        ])],
        &[],
    ),
    rows_of(
        &["query_on_call_pages"],
        &[Reads::Table("OnCallDutyPolicyExecutionLog")],
        &[Records::List("rows", "OnCallDutyPolicyExecutionLog")],
    ),
    rows_of(
        &["query_status_pages"],
        &[Reads::Table("StatusPage")],
        &[Records::List("rows", "StatusPage")],
    ),
    rows_of(
        &["query_status_page_announcements"],
        &[Reads::Table("StatusPageAnnouncement")],
        &[Records::List("rows", "StatusPageAnnouncement")],
    ),
    rows_of(
        &["query_slos"],
        &[Reads::Table("ServiceLevelObjective")],
        &[Records::List("slos", "ServiceLevelObjective")],
    ),
    rows_of(
        &["query_runbooks"],
        &[Reads::Table("Runbook")],
        &[Records::List("rows", "Runbook")],
    ),
    // Reads as the viewer themselves and answers in words ([`crate::workflow_reads`]).
    rows_of(&["query_workflows"], &[Reads::Table("Workflow")], &[]),
    rows_of(
        &["query_probes"],
        &[Reads::Table("Probe")],
        &[Records::Probes],
    ),
    rows_of(
        &["query_teams"],
        &[Reads::Table("Team")],
        &[Records::List("rows", "Team")],
    ),
    // Read by the incidents domain as the viewer ([`read_incidents_for_viewer`]).
    rows_of(&["who_is_told"], &[Reads::Table("Monitor")], &[]),
    rows_of(
        &["get_setup_health"],
        &[Reads::AnyOf(SETUP_HEALTH_READERS)],
        &[],
    ),
    // OneUptime's own docs and Dashboard pages: nothing of the project's.
    rows_of(
        &["search_docs", "read_docs", "find_dashboard_page"],
        &[Reads::AnyOf(PROJECT_READERS)],
        &[],
    ),
    rows_of(
        &["query_ai_insights"],
        &[Reads::Table("AIInsight")],
        &[Records::List("insights", "AIInsight")],
    ),
    rows_of(
        &["query_data_stores"],
        &[Reads::Table("DataStore")],
        &[Records::List("rows", "DataStore")],
    ),
    rows_of(
        &["query_data_security_issues"],
        &[Reads::Table("DataSecurityIssue")],
        &[Records::List("rows", "DataSecurityIssue")],
    ),
    rows_of(
        &["query_data_store_access"],
        &[Reads::Table("DataStoreAccess")],
        &[Records::List("rows", "DataStoreAccess")],
    ),
    rows_of(
        &["query_data_security_proposals"],
        &[Reads::Table("DataSecurityAiProposal")],
        &[Records::List("rows", "DataSecurityAiProposal")],
    ),
    // Preview reads DataStore/Label/Team/TeamMember under viewer_resource_access, and nested
    // preview store arrays are also post-filtered here for defense in depth.
    rows_of(
        &["draft_data_security_rule"],
        &[Reads::AnyOf(DATA_SECURITY_READERS)],
        &[
            Records::InObject {
                object: "preview",
                key: "matched",
                count_key: Some("matchedCount"),
                field: "id",
                table: "DataStore",
            },
            Records::InObject {
                object: "preview",
                key: "breaking",
                count_key: Some("breakingCount"),
                field: "id",
                table: "DataStore",
            },
        ],
    ),
    rows_of(
        &["get_data_table_freshness"],
        &[Reads::Table("DataAsset")],
        &[Records::About {
            key: "tables",
            field: "dataAssetId",
            table: "DataAsset",
        }],
    ),
    rows_of(
        &["get_data_table_lineage"],
        &[Reads::Table("DataAsset")],
        &[Records::AboutWithNested {
            key: "lineages",
            field: "dataAssetId",
            table: "DataAsset",
            nested: &[
                ("upstream", "upstreamCount", "dataAssetId", "DataAsset"),
                ("downstream", "downstreamCount", "dataAssetId", "DataAsset"),
            ],
        }],
    ),
    rows_of(
        &["top_exceptions"],
        &[Reads::Table("TelemetryException")],
        &[Records::List("exceptions", "TelemetryException")],
    ),
    telemetry(
        &["search_logs", "log_histogram"],
        &[Reads::Table("LogItemV3")],
        &["LogItemV3"],
    ),
    telemetry(
        &["query_metrics", "baseline_anomaly"],
        &[Reads::Table("MetricItemV3")],
        &["MetricItemV3"],
    ),
    telemetry(
        &["query_traces", "get_trace", "query_feature_flag_impact"],
        &[Reads::Table("SpanItemV3")],
        &["SpanItemV3"],
    ),
    telemetry(
        &[
            "get_profile_hotspots",
            "compare_profiles",
            "get_profile_function",
        ],
        &[Reads::Table("ProfileItemV3")],
        &["ProfileItemV3"],
    ),
    telemetry(
        &[
            "search_security_events",
            "security_event_summary",
            "security_entity_activity",
        ],
        &[Reads::Table("SecurityEventItemV1")],
        &["SecurityEventItemV1"],
    ),
    telemetry(
        &["lookup_threat_intel"],
        &[Reads::Table("ThreatIntelIndicatorItemV1")],
        &["ThreatIntelIndicatorItemV1"],
    ),
    rows_of(
        &["query_security_cases"],
        &[Reads::Table("SecurityCase")],
        &[Records::List("rows", "SecurityCase")],
    ),
    rows_of(
        &["query_security_playbooks"],
        &[Reads::Table("SecurityPlaybook")],
        &[Records::List("rows", "SecurityPlaybook")],
    ),
    Holding {
        tools: &["recent_changes"],
        reads: &[Reads::Table("Monitor")],
        telemetry: &["ChangeEventV1"],
        records: &[Records::About {
            key: "monitorTransitions",
            field: "monitorId",
            table: "Monitor",
        }],
    },
    telemetry(
        &["get_change_details"],
        &[Reads::Table("Monitor"), Reads::Table("ChangeEventV1")],
        &["ChangeEventV1"],
    ),
    rows_of(
        &["list_code_repositories"],
        &[Reads::Table("CodeRepository")],
        &[Records::List("rows", "CodeRepository")],
    ),
    rows_of(
        &["find_code_for_exception"],
        &[Reads::AnyTable(&["TelemetryException", "CodeRepository"])],
        &[],
    ),
    rows_of(
        &["search_code", "read_code_file"],
        &[Reads::Table("CodeRepository")],
        &[],
    ),
    // The Builder's components and a draft's check: nothing of the project's here.
    rows_of(
        &["find_workflow_components", "check_workflow_draft"],
        &[Reads::Table("Workflow")],
        &[],
    ),
];

/// How `tool` is held to what the viewer may read; none for a tool that is not loaded again.
fn holding(tool: &str) -> Option<&'static Holding> {
    HOLDINGS
        .iter()
        .find(|holding| holding.tools.contains(&tool))
}

/// The ClickHouse telemetry tables `tool_name` queries, if any (checked by
/// `ask_ai::tools::reads_all_of_tool` before bypassing viewer scoping, #16578).
pub(crate) fn telemetry_tables_of_tool(tool_name: &str) -> &'static [&'static str] {
    holding(tool_name).map_or(&[], |holding| holding.telemetry)
}

/// Whether `held` grants one of `permissions` (or `wildcard`), and blocks none of them, even on
/// some labels.
fn opens(held: &HeldPermissions, permissions: &[&str], wildcard: Option<&str>) -> bool {
    !blocks_any(held, permissions, wildcard) && held.is_granted_any(permissions, wildcard)
}

/// Whether a team of the viewer's blocks one of `permissions`, on some labels or on all.
fn blocks_any(held: &HeldPermissions, permissions: &[&str], wildcard: Option<&str>) -> bool {
    permissions
        .iter()
        .copied()
        .chain(wildcard)
        .any(|permission| {
            held.blocked.contains(permission) || held.blocked_for_some_labels.contains(permission)
        })
}

/// The telemetry the arguments' `signal` names (`query_resource_telemetry`): metrics by default.
fn signal_table(args: &Map<String, Value>) -> &'static str {
    match args.get("signal").and_then(Value::as_str).map(str::trim) {
        Some("logs") => "LogItemV3",
        Some("traces") => "SpanItemV3",
        _ => "MetricItemV3",
    }
}

impl Reads {
    /// Whether `held` admits the viewer (`HeldPermissionsUtil.holdsAnyOf` with
    /// `labelledBlocksRefuse`).
    fn admits(self, held: &HeldPermissions, args: &Map<String, Value>) -> bool {
        let table_opens = |table: &str| {
            read_permissions_of(table)
                .is_some_and(|(names, wildcard)| opens(held, &names, wildcard))
        };
        match self {
            Self::Table(table) => table_opens(table),
            Self::AnyTable(tables) => {
                let permissions: Vec<(Vec<&str>, Option<&str>)> = tables
                    .iter()
                    .filter_map(|table| read_permissions_of(table))
                    .collect();
                permissions
                    .iter()
                    .any(|(names, wildcard)| held.is_granted_any(names, *wildcard))
                    && !permissions
                        .iter()
                        .any(|(names, wildcard)| blocks_any(held, names, *wildcard))
            }
            Self::AnyOf(permissions) => opens(held, permissions, None),
            Self::Signal => table_opens(signal_table(args)),
            Self::ResourceType => match args
                .get("resourceType")
                .and_then(Value::as_str)
                .map(str::trim)
                .and_then(crate::resource_telemetry::find_resource_kind)
            {
                Some(kind) => table_opens(kind.table),
                // Let `resource_telemetry::execute` reject missing/unknown `resourceType` before
                // touching any datastore.
                None => true,
            },
        }
    }
}

/// Whether `props` read everything a tool reads: a server admin, and OneUptime itself unless it
/// reads for everyone who may see what its run is about.
fn sees_everything(props: &InteractionProps) -> bool {
    props.reads_everything()
}

/// Holding for `get_ai_investigation`, which Ask AI offers to signed-in viewers (though it is
/// excluded from investigation-evidence re-runs).
static AI_INVESTIGATION_HOLDING: Holding = Holding {
    tools: &["get_ai_investigation"],
    reads: &[Reads::Table("AIRun")],
    telemetry: &[],
    records: &[],
};

/// Viewer-scoped [`ObservabilityToolExecutor`] used by Ask AI turns (`ask_ai/routes.rs`) so
/// every PG read tool runs through `PgService` under the caller's `InteractionProps` and every
/// ClickHouse telemetry tool runs with the caller's `TelemetryScope` and `without_company_ai_chats`.
/// A run nobody asked for reads through it as everyone who reads what the run writes
/// ([`crate::run_readers`]).
pub(crate) struct ViewerScopedToolExecutor {
    pool: PgPool,
    service: Arc<PgService>,
    clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
    telemetry_read_scopes: Option<Arc<dyn TelemetryReadScopes>>,
    code_commits: Option<Arc<crate::code_host_commits::CodeHostCommits>>,
    viewer: InteractionProps,
    project_id: Uuid,
    ai_run_id: Option<Uuid>,
    /// What the commands of a run nobody asked for may reach. A person's reach what they may read.
    command_reach: Arc<CommandReach>,
    /// The code repositories a run's AI rules allow.
    code_repositories: CodeRepositoryAllowance,
    /// The live reads of cloud accounts so far, which count against the run's quota.
    live_reads: Arc<AtomicI64>,
}

impl std::fmt::Debug for ViewerScopedToolExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ViewerScopedToolExecutor")
            .field("project_id", &self.project_id)
            .field("user_id", &self.viewer.user_id)
            .field("ai_run_id", &self.ai_run_id)
            .field("has_code_commits", &self.code_commits.is_some())
            .finish_non_exhaustive()
    }
}

impl ViewerScopedToolExecutor {
    /// Creates a viewer-scoped Ask AI read tool executor for `viewer` in `project_id`.
    pub(crate) fn new(
        pool: PgPool,
        service: Arc<PgService>,
        clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
        telemetry_read_scopes: Option<Arc<dyn TelemetryReadScopes>>,
        mut viewer: InteractionProps,
        project_id: Uuid,
    ) -> Self {
        viewer.tenant_id = Some(project_id.to_string());
        Self {
            pool,
            service,
            clickhouse,
            telemetry_read_scopes,
            code_commits: None,
            viewer,
            project_id,
            ai_run_id: None,
            command_reach: Arc::default(),
            code_repositories: EVERY_CODE_REPOSITORY,
            live_reads: Arc::default(),
        }
    }

    /// Associates the active `AIRun` ID with read-only command tool calls (`run_kubectl`,
    /// `run_infrastructure_command`).
    pub(crate) fn with_ai_run_id(mut self, ai_run_id: Option<Uuid>) -> Self {
        self.ai_run_id = ai_run_id;
        self
    }

    /// Lets the commands of a run nobody asked for reach `reach`: nothing before.
    pub(crate) fn with_command_reach(mut self, reach: Arc<CommandReach>) -> Self {
        self.command_reach = reach;
        self
    }

    /// Reads, and names, only `repositories` of the project's code repositories.
    pub(crate) fn with_code_repositories(mut self, repositories: CodeRepositoryAllowance) -> Self {
        self.code_repositories = repositories;
        self
    }

    /// Attaches a commit-history reader for `get_change_details` (`#16581`).
    pub(crate) fn with_code_commits(
        mut self,
        code_commits: Option<Arc<crate::code_host_commits::CodeHostCommits>>,
    ) -> Self {
        self.code_commits = code_commits;
        self
    }
}

fn is_read_only_command_tool(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "list_command_targets" | "run_kubectl" | "run_infrastructure_command"
    )
}

#[async_trait]
impl ObservabilityToolExecutor for ViewerScopedToolExecutor {
    async fn execute_observability_tool(
        &self,
        _project_id: &str,
        tool_name: &str,
        arguments: &Map<String, Value>,
    ) -> Result<ToolExecutionOutcome, String> {
        if is_read_only_command_tool(tool_name) {
            let mut executor = PgClickHouseToolExecutor::new(
                self.pool.clone(),
                self.clickhouse.clone(),
                ToolCallerContext {
                    project_id: self.project_id,
                    user_id: self
                        .viewer
                        .user_id
                        .as_deref()
                        .and_then(|id| Uuid::parse_str(id).ok()),
                    ai_run_id: self.ai_run_id,
                    allow_mutations: false,
                    shared_report_of: None,
                },
            )
            .counting_live_reads(Arc::clone(&self.live_reads));
            if self.viewer.audience().is_some() {
                executor = executor.with_command_reach(Arc::clone(&self.command_reach));
            } else if !sees_everything(&self.viewer) {
                let mut scoped_viewer = self.viewer.clone();
                scoped_viewer.tenant_id = Some(self.project_id.to_string());
                executor =
                    executor.with_viewer_resource_access(Arc::clone(&self.service), scoped_viewer);
            }
            return executor
                .execute_observability_tool(&self.project_id.to_string(), tool_name, arguments)
                .await;
        }
        let Some(holding) = holding(tool_name)
            .or_else(|| (tool_name == "get_ai_investigation").then_some(&AI_INVESTIGATION_HOLDING))
        else {
            return Err(format!("Unknown AI read tool '{tool_name}'."));
        };
        execute_held_for_viewer(
            ViewerRuntime {
                pool: &self.pool,
                service: &self.service,
                clickhouse: self.clickhouse.clone(),
                scopes_reader: self.telemetry_read_scopes.as_deref(),
                code_commits: self.code_commits.clone(),
                code_repositories: self.code_repositories.clone(),
            },
            &self.viewer,
            self.project_id,
            holding,
            tool_name,
            arguments,
        )
        .await
    }
}

/// Shared datastores and optional readers used to run a read-only tool on behalf of a viewer.
struct ViewerRuntime<'a> {
    pool: &'a PgPool,
    service: &'a Arc<PgService>,
    clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
    scopes_reader: Option<&'a dyn TelemetryReadScopes>,
    code_commits: Option<Arc<crate::code_host_commits::CodeHostCommits>>,
    code_repositories: CodeRepositoryAllowance,
}

/// What the tool `tool_name` answers `args` with in `project`, held to what `viewer` may read;
/// or why it is not loaded, in the words the viewer is told.
pub(crate) async fn run_for_viewer(
    state: &AiState,
    service: &Arc<PgService>,
    pool: &PgPool,
    viewer: &InteractionProps,
    project: Uuid,
    tool_name: &str,
    args: &Map<String, Value>,
) -> Result<ToolExecutionOutcome, String> {
    let Some(holding) = holding(tool_name) else {
        return Err("This evidence can't be re-run.".to_string());
    };
    execute_held_for_viewer(
        ViewerRuntime {
            pool,
            service,
            clickhouse: state.clickhouse_client.clone(),
            scopes_reader: state.telemetry_read_scopes().map(Arc::as_ref),
            code_commits: state.code_commits.clone(),
            code_repositories: EVERY_CODE_REPOSITORY,
        },
        viewer,
        project,
        holding,
        tool_name,
        args,
    )
    .await
}

async fn execute_held_for_viewer(
    rt: ViewerRuntime<'_>,
    viewer: &InteractionProps,
    project: Uuid,
    holding: &Holding,
    tool_name: &str,
    args: &Map<String, Value>,
) -> Result<ToolExecutionOutcome, String> {
    // OneUptime's own run holds no permission: its reads are held to its audience below.
    if !viewer.is_root && !viewer.is_master_admin {
        let held =
            RbacEngine::held_permissions_for(viewer, viewer.normalized_tenant_id().as_deref());
        if !holding.reads.iter().all(|reads| reads.admits(&held, args)) {
            return Err(format!("Permission denied for tool: {tool_name}"));
        }
    }
    if let Some(read) =
        read_incidents_for_viewer(rt.service, viewer, project, tool_name, args).await
    {
        return read;
    }
    let repositories = rt.code_repositories;
    if let Some(read) = read_code_for_viewer(viewer, project, &repositories, tool_name, args).await
    {
        return read;
    }

    let mut executor = PgClickHouseToolExecutor::new(
        rt.pool.clone(),
        rt.clickhouse,
        ToolCallerContext {
            project_id: project,
            user_id: None,
            ai_run_id: None,
            allow_mutations: false,
            shared_report_of: viewer.audience().map(record_named_by),
        },
    )
    .with_code_repositories(repositories);
    if let Some(commits) = rt.code_commits {
        executor = executor.with_code_commits(commits);
    }
    if !sees_everything(viewer) {
        let mut scoped_viewer = viewer.clone();
        scoped_viewer.tenant_id = Some(project.to_string());
        executor = executor.with_viewer_resource_access(Arc::clone(rt.service), scoped_viewer);
    }
    let needs_telemetry_scopes = !holding.telemetry.is_empty()
        && !(tool_name == "lookup_context"
            && args.get("type").and_then(Value::as_str) != Some("attributeKeys"));
    if needs_telemetry_scopes && !sees_everything(viewer) {
        let mut scopes = telemetry_scopes(rt.scopes_reader, viewer, holding.telemetry).await?;
        // Feature flag impact optionally enriches cohorts with RUM sessions when the viewer may
        // read `RumSessionV1` too (fail-closed: absent means RUM is left out, matching Node's
        // `QueryFeatureFlagImpactTool`).
        if let Some(audience) = viewer.audience() {
            scopes.insert(
                "RumSessionV1".to_string(),
                TelemetryScope::of_audience(audience, "RumSessionV1"),
            );
        } else if tool_name == "query_feature_flag_impact" {
            let held =
                RbacEngine::held_permissions_for(viewer, viewer.normalized_tenant_id().as_deref());
            if Reads::Table("RumSessionV1").admits(&held, args) {
                if let Some(reader) = rt.scopes_reader {
                    if let Ok(rum_scope) = reader.read_scope(viewer, "RumSessionV1").await {
                        scopes.insert("RumSessionV1".to_string(), rum_scope);
                    }
                } else if reads_whole_table(&held, "RumSessionV1") {
                    scopes.insert("RumSessionV1".to_string(), TelemetryScope::project_wide());
                }
            }
        }
        executor = executor.with_telemetry_scopes(scopes);
    }
    // The company AI tools' chats, for whoever may read them; left out for anyone else.
    if crate::telemetry_read_scope::reads_company_ai_chats(viewer, project) {
        executor = executor.reading_company_ai_chats();
    }
    let outcome = executor
        .execute_observability_tool(&project.to_string(), tool_name, args)
        .await?;
    if !outcome.success || holding.records.is_empty() {
        return Ok(outcome);
    }
    hold_records(rt.service, viewer, holding.records, args, outcome).await
}

/// The incident or alert the subject of a run is or names itself, which its readers may read
/// though it is private: the one investigated or fixed, or the one a security case declared. No
/// record's id when there is none.
fn record_named_by(audience: &ReadAudience) -> Uuid {
    ["Incident", "Alert"]
        .iter()
        .filter_map(|kind| audience.named.get(*kind)?.first())
        .find_map(|id| Uuid::parse_str(id).ok())
        .unwrap_or_default()
}

/// Connected code reads (`find_code_for_exception`, `search_code`, `read_code_file`), read as
/// the viewer themselves through `PgService` so only repositories and exceptions they may read
/// are opened. `None` for any other tool.
async fn read_code_for_viewer(
    viewer: &InteractionProps,
    project: Uuid,
    repositories: &CodeRepositoryAllowance,
    tool_name: &str,
    args: &Map<String, Value>,
) -> Option<Result<ToolExecutionOutcome, String>> {
    let mut props = viewer.clone();
    props.tenant_id = Some(project.to_string());
    let readers = crate::code_reads::installed_repository_readers()
        .map(|readers| Arc::new(readers.held_to(repositories.clone())));
    crate::code_reads::run(readers, project, &props, tool_name, args).await
}

/// `who_is_told` and `get_setup_health`, read by the incidents domain as the viewer, as Node ran
/// every tool again under the viewer's own props: Setup Health as they may see it, and a
/// monitor's chain without what they may not read of it. The monitor itself must be one they
/// may read, or it is not found, in Node's words. `None` for any other tool.
async fn read_incidents_for_viewer(
    service: &PgService,
    viewer: &InteractionProps,
    project: Uuid,
    tool_name: &str,
    args: &Map<String, Value>,
) -> Option<Result<ToolExecutionOutcome, String>> {
    let args = Value::Object(args.clone());
    let read = match incidents_tool_reads::read(None, project, viewer, tool_name, &args).await? {
        Ok(read) => read,
        Err(error) => return Some(Err(error)),
    };
    if let Some(monitor) = read.found_monitor.filter(|_| !sees_everything(viewer)) {
        match readable(service, viewer, "Monitor", &[monitor.to_string()]).await {
            Ok(kept) if kept.contains(&monitor) => {}
            Ok(_) => {
                return Some(Err(no_monitor_named(
                    incidents_tool_reads::monitor_argument(&args),
                )))
            }
            Err(error) => return Some(Err(error)),
        }
    }
    Some(Ok(read.into_outcome()))
}

/// The resources whose rows of each of `tables` `viewer` may read.
async fn telemetry_scopes(
    scopes_reader: Option<&dyn TelemetryReadScopes>,
    viewer: &InteractionProps,
    tables: &[&str],
) -> Result<BTreeMap<String, TelemetryScope>, String> {
    let mut held = BTreeMap::new();
    if let Some(audience) = viewer.audience() {
        for table in tables {
            let scope = TelemetryScope::of_audience(audience, table);
            held.insert((*table).to_string(), scope);
        }
        return Ok(held);
    }
    if let Some(scopes) = scopes_reader {
        for table in tables {
            let scope = scopes.read_scope(viewer, table).await.map_err(|error| {
                tracing::warn!(%error, table, "whose telemetry a viewer may read was not worked out");
                TELEMETRY_NOT_HELD_MESSAGE.to_string()
            })?;
            held.insert((*table).to_string(), scope);
        }
        return Ok(held);
    }
    // Without a live `TelemetryReadScopes` resolver, only project-wide (unblocked, unlabelled)
    // table grants can safely read telemetry; any label-scoped viewer fails closed.
    let perms = RbacEngine::held_permissions_for(viewer, viewer.normalized_tenant_id().as_deref());
    for table in tables {
        if reads_whole_table(&perms, table) {
            held.insert((*table).to_string(), TelemetryScope::project_wide());
        } else {
            return Err(TELEMETRY_NOT_HELD_MESSAGE.to_string());
        }
    }
    Ok(held)
}

/// Which of `ids` (records of `table`) `viewer` may read, as the model service reads them for
/// them: none of a table they may not read at all.
async fn readable(
    service: &PgService,
    viewer: &InteractionProps,
    table: &str,
    ids: &[String],
) -> Result<HashSet<Uuid>, String> {
    let ids: Vec<String> = ids
        .iter()
        .filter_map(|id| Uuid::parse_str(id.trim()).ok())
        .collect::<BTreeSet<Uuid>>()
        .into_iter()
        .map(|id| id.to_string())
        .collect();
    let Some(descriptor) = find_table(table) else {
        return Ok(HashSet::new());
    };
    let mut kept = HashSet::new();
    for chunk in ids.chunks(RECORDS_PER_READ) {
        let mut query = Map::new();
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": chunk }),
        );
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        let limit = u32::try_from(chunk.len()).unwrap_or(u32::MAX);
        match service
            .find_by(
                descriptor,
                query,
                Some(&select),
                None,
                0,
                limit,
                viewer,
                false,
            )
            .await
        {
            Ok(found) => kept.extend(found.rows.iter().filter_map(|row| row_uuid(row.get("_id")))),
            Err(error) if is_refusal(&error) => return Ok(HashSet::new()),
            Err(error) => {
                tracing::warn!(%error, table, "the records a viewer may read were not read");
                return Err(EVIDENCE_NOT_LOADED_MESSAGE.to_string());
            }
        }
    }
    Ok(kept)
}

/// The id a record of an answer is named by.
fn id_of(item: &Value, field: &str) -> Option<Uuid> {
    item.get(field)
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
}

/// What an item of an answer's list is, to hold it to the viewer.
enum Hold {
    /// A record of this table.
    Record(&'static str),
    /// Something every project's people read.
    Everyones,
    /// Of no table it is read from: not shown.
    Unknown,
}

/// The items under `key` of `answer` the viewer may read: those `hold` finds every project's,
/// and the records (named by `field`) the model service reads for them; how many were left out.
async fn keep_readable(
    service: &PgService,
    viewer: &InteractionProps,
    answer: &mut Map<String, Value>,
    key: &str,
    field: &str,
    hold: impl Fn(&Value) -> Hold,
) -> Result<usize, String> {
    let Some(Value::Array(items)) = answer.get(key) else {
        return Ok(0);
    };
    let mut by_table: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    for item in items {
        if let (Hold::Record(table), Some(id)) = (hold(item), id_of(item, field)) {
            by_table.entry(table).or_default().push(id.to_string());
        }
    }
    let mut kept: HashSet<(&'static str, Uuid)> = HashSet::new();
    for (table, ids) in by_table {
        kept.extend(
            readable(service, viewer, table, &ids)
                .await?
                .into_iter()
                .map(|id| (table, id)),
        );
    }
    let items = items.clone();
    let before = items.len();
    let held: Vec<Value> = items
        .into_iter()
        .filter(|item| match (hold(item), id_of(item, field)) {
            (Hold::Everyones, _) => true,
            (Hold::Record(table), Some(id)) => kept.contains(&(table, id)),
            // A record not named, or of no table it is read from, is not shown.
            _ => false,
        })
        .collect();
    let left_out = before - held.len();
    answer.insert(key.to_string(), Value::Array(held));
    Ok(left_out)
}

/// `outcome`, the tool's answer, with only the records of `records` the viewer may read.
async fn hold_records(
    service: &PgService,
    viewer: &InteractionProps,
    records: &[Records],
    args: &Map<String, Value>,
    outcome: ToolExecutionOutcome,
) -> Result<ToolExecutionOutcome, String> {
    // Check `Records::Asked` first so plain-text not-found answers from viewer-scoped PG tools
    // (such as `get_incident_timeline` / `get_alert_timeline`) return cleanly without failing JSON parsing.
    for held in records {
        if let Records::Asked {
            args: names,
            table,
            not_found,
        } = *held
        {
            let Some(id) = names.iter().find_map(|name| {
                args.get(*name)
                    .and_then(Value::as_str)
                    .and_then(|id| Uuid::parse_str(id.trim()).ok())
            }) else {
                continue;
            };
            if readable(service, viewer, table, &[id.to_string()])
                .await?
                .contains(&id)
            {
                continue;
            }
            match not_found {
                NotFound::Sentence(sentence) => {
                    return Ok(ToolExecutionOutcome {
                        success: true,
                        text: sentence.replace("{id}", &id.to_string()),
                        row_count: Some(0),
                        error_message: None,
                    });
                }
            }
        }
    }
    let Ok(Value::Object(mut answer)) = serde_json::from_str::<Value>(&outcome.text) else {
        // An answer the records cannot be found in is not shown.
        return Err(EVIDENCE_NOT_LOADED_MESSAGE.to_string());
    };
    let mut left_out = 0usize;
    for held in records {
        match *held {
            Records::List(key, table) => {
                left_out += keep_readable(service, viewer, &mut answer, key, "id", |_| {
                    Hold::Record(table)
                })
                .await?;
            }
            Records::Kinds { key, kind, tables } => {
                left_out += keep_readable(service, viewer, &mut answer, key, "id", |item| {
                    let kind = item.get(kind).and_then(Value::as_str).unwrap_or_default();
                    tables
                        .iter()
                        .find(|(name, _)| *name == kind)
                        .map_or(Hold::Unknown, |&(_, table)| Hold::Record(table))
                })
                .await?;
            }
            Records::About { key, field, table } => {
                left_out += keep_readable(service, viewer, &mut answer, key, field, |_| {
                    Hold::Record(table)
                })
                .await?;
            }
            Records::AboutWithNested {
                key,
                field,
                table,
                nested,
            } => {
                left_out += keep_readable(service, viewer, &mut answer, key, field, |_| {
                    Hold::Record(table)
                })
                .await?;
                if let Some(Value::Array(items)) = answer.get_mut(key) {
                    for item in items.iter_mut() {
                        if let Some(obj) = item.as_object_mut() {
                            for &(nested_key, nested_count_key, nested_field, nested_table) in
                                nested
                            {
                                let nested_removed = keep_readable(
                                    service,
                                    viewer,
                                    obj,
                                    nested_key,
                                    nested_field,
                                    |_| Hold::Record(nested_table),
                                )
                                .await?;
                                if let Some(count) =
                                    obj.get(nested_count_key).and_then(Value::as_u64)
                                {
                                    let removed = u64::try_from(nested_removed).unwrap_or(u64::MAX);
                                    obj.insert(
                                        nested_count_key.to_string(),
                                        json!(count.saturating_sub(removed)),
                                    );
                                }
                            }
                        }
                    }
                }
            }
            Records::InObject {
                object,
                key,
                count_key,
                field,
                table,
            } => {
                if let Some(Value::Object(sub)) = answer.get_mut(object) {
                    let removed =
                        keep_readable(service, viewer, sub, key, field, |_| Hold::Record(table))
                            .await?;
                    if removed > 0 {
                        if let Some(ck) = count_key {
                            if let Some(count) = sub.get(ck).and_then(Value::as_u64) {
                                let removed = u64::try_from(removed).unwrap_or(u64::MAX);
                                sub.insert(ck.to_string(), json!(count.saturating_sub(removed)));
                            }
                        }
                    }
                }
            }
            Records::Probes => {
                left_out += keep_readable(service, viewer, &mut answer, "probes", "id", |probe| {
                    // A global probe is every project's (Node reads those as OneUptime).
                    if probe.get("isGlobalProbe") == Some(&Value::Bool(true)) {
                        Hold::Everyones
                    } else {
                        Hold::Record("Probe")
                    }
                })
                .await?;
            }
            Records::Asked { .. } => {}
        }
    }
    if let Some(count) = answer.get("count").and_then(Value::as_u64) {
        let left_out = u64::try_from(left_out).unwrap_or(u64::MAX);
        answer.insert("count".to_string(), json!(count.saturating_sub(left_out)));
    }
    Ok(ToolExecutionOutcome {
        success: true,
        text: Value::Object(answer).to_string(),
        row_count: outcome
            .row_count
            .map(|count| count.saturating_sub(left_out)),
        error_message: None,
    })
}

/// Whether the model service refused the read itself: the viewer may not read the table.
fn is_refusal(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_)
            | DbError::Forbidden(_)
            | DbError::NotAuthenticated(_)
            | DbError::PaymentRequired(_)
            | DbError::SsoRequired(_)
    )
}

#[cfg(test)]
#[path = "evidence_for_viewer_tests.rs"]
mod reads_for_others;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::investigation_report::is_rerunnable_evidence_tool;
    use crate::toolbox::build_all_tool_metadata;
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor, UserPermission, UserTenantAccessPermission};

    const PROJECT: &str = "a1111111-1111-4111-8111-111111111111";

    fn held(permissions: Vec<UserPermission>) -> HeldPermissions {
        let mut props = InteractionProps::for_user("user", Some(PROJECT.to_owned()));
        props.user_tenant_access_permission.insert(
            PROJECT.to_owned(),
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
        );
        RbacEngine::held_permissions_for(&props, Some(PROJECT))
    }

    #[test]
    fn every_tool_whose_evidence_is_loaded_again_is_held_to_its_viewer() {
        let rerun: BTreeSet<String> = build_all_tool_metadata()
            .into_iter()
            .map(|tool| tool.name)
            .filter(|name| is_rerunnable_evidence_tool(name))
            .collect();
        let held: BTreeSet<String> = HOLDINGS
            .iter()
            .flat_map(|holding| holding.tools.iter().map(|tool| (*tool).to_string()))
            .collect();
        assert_eq!(rerun, held);
        // Each tool is held once, and every table it names is one this server knows.
        assert_eq!(
            HOLDINGS
                .iter()
                .map(|holding| holding.tools.len())
                .sum::<usize>(),
            held.len()
        );
        for holding in HOLDINGS {
            assert!(!holding.reads.is_empty(), "{:?}", holding.tools);
            for reads in holding.reads {
                let tables: Vec<&str> = match *reads {
                    Reads::Table(table) => vec![table],
                    Reads::AnyTable(tables) => tables.to_vec(),
                    Reads::AnyOf(_) | Reads::Signal => Vec::new(),
                    Reads::ResourceType => RESOURCE_TABLES.to_vec(),
                };
                for table in tables {
                    assert!(read_permissions_of(table).is_some(), "{table}");
                }
            }
            for table in holding.telemetry {
                assert!(ou_schema_ir::find_ch_table(table).is_some(), "{table}");
            }
            for records in holding.records {
                let tables: Vec<&str> = match *records {
                    Records::List(_, table)
                    | Records::About { table, .. }
                    | Records::InObject { table, .. }
                    | Records::Asked { table, .. } => vec![table],
                    Records::AboutWithNested { table, nested, .. } => std::iter::once(table)
                        .chain(nested.iter().map(|(_, _, _, t)| *t))
                        .collect(),
                    Records::Kinds { tables, .. } => tables.iter().map(|(_, t)| *t).collect(),
                    Records::Probes => vec!["Probe"],
                };
                for table in tables {
                    assert!(find_table(table).is_some(), "{table}");
                }
            }
        }
    }

    #[test]
    fn the_gate_asks_for_one_permission_and_refuses_a_block_on_any() {
        let none = Map::new();
        let monitors = Reads::Table("Monitor");
        assert!(monitors.admits(
            &held(vec![UserPermission::allow("ReadProjectMonitor")]),
            &none
        ));
        // Granted on some labels only: admitted, the rows are held to them afterwards.
        assert!(monitors.admits(
            &held(vec![UserPermission::allow("ReadProjectMonitor")
                .with_labels(vec![Uuid::new_v4().to_string()])]),
            &none
        ));
        assert!(!monitors.admits(
            &held(vec![UserPermission::allow("ReadProjectIncident")]),
            &none
        ));
        // A team's block on one of the permissions, even on one label, refuses the tool.
        let block = UserPermission {
            is_block_permission: true,
            label_ids: vec![Uuid::new_v4().to_string()],
            ..UserPermission::allow("ReadProjectMonitor")
        };
        assert!(!monitors.admits(
            &held(vec![UserPermission::allow("ProjectMember"), block]),
            &none
        ));
        // Logs, traces or metrics, as the arguments' signal names.
        let logs: Map<String, Value> = [("signal".to_string(), json!("logs"))]
            .into_iter()
            .collect();
        let log_reader = held(vec![UserPermission::allow("ReadTelemetryServiceLog")]);
        assert!(Reads::Signal.admits(&log_reader, &logs));
        assert!(!Reads::Signal.admits(&log_reader, &none));
        assert!(Reads::AnyOf(SETUP_HEALTH_READERS)
            .admits(&held(vec![UserPermission::allow("Viewer")]), &none));
    }

    #[test]
    fn records_post_filters_match_emitted_json_keys_for_data_obs_and_rules() {
        // Ensure no holding references the obsolete dead `"assets"` key.
        for h in HOLDINGS {
            for r in h.records {
                if let Records::List(key, _) | Records::About { key, .. } = *r {
                    assert_ne!(
                        key, "assets",
                        "dead key 'assets' must not appear on {:?}",
                        h.tools
                    );
                }
            }
        }

        let freshness = holding("get_data_table_freshness");
        assert!(freshness.is_some());
        if let Some(h) = freshness {
            assert!(h.records.iter().any(|r| matches!(
                r,
                Records::About {
                    key: "tables",
                    field: "dataAssetId",
                    table: "DataAsset"
                }
            )));
        }

        let lineage = holding("get_data_table_lineage");
        assert!(lineage.is_some());
        if let Some(h) = lineage {
            assert!(h.records.iter().any(|r| matches!(
                r,
                Records::AboutWithNested {
                    key: "lineages",
                    field: "dataAssetId",
                    table: "DataAsset",
                    nested: [
                        ("upstream", "upstreamCount", "dataAssetId", "DataAsset"),
                        ("downstream", "downstreamCount", "dataAssetId", "DataAsset"),
                    ]
                }
            )));
        }

        let draft = holding("draft_data_security_rule");
        assert!(draft.is_some());
        if let Some(h) = draft {
            assert!(h.records.iter().any(|r| matches!(
                r,
                Records::InObject {
                    object: "preview",
                    key: "matched",
                    count_key: Some("matchedCount"),
                    field: "id",
                    table: "DataStore",
                }
            )));
            assert!(h.records.iter().any(|r| matches!(
                r,
                Records::InObject {
                    object: "preview",
                    key: "breaking",
                    count_key: Some("breakingCount"),
                    field: "id",
                    table: "DataStore",
                }
            )));
        }
    }

    #[tokio::test]
    async fn hold_records_filters_tables_lineages_nested_neighbors_and_rule_previews(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project = Uuid::new_v4();
        let label_ok = Uuid::new_v4();
        let label_no = Uuid::new_v4();
        let store_ok = Uuid::new_v4();
        let store_no = Uuid::new_v4();
        let asset_ok = Uuid::new_v4();
        let asset_no = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", version, name, slug) VALUES ($1, 1, 'HoldRec', $2)"#,
        )
        .bind(project)
        .bind(format!("hold-rec-{}", project.simple()))
        .execute(&pool)
        .await?;
        for (lid, name) in [(label_ok, "Ok"), (label_no, "No")] {
            sqlx::query(
                r#"INSERT INTO "Label" ("_id", version, "projectId", name, slug, color)
                   VALUES ($1, 1, $2, $3, $4, '#00ff00')"#,
            )
            .bind(lid)
            .bind(project)
            .bind(name)
            .bind(format!("lbl-{}", lid.simple()))
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", version, "projectId", name, "storeKey", kind)
               VALUES ($1, 1, $3, 'store-ok', 's-ok', 'Postgres'),
                      ($2, 1, $3, 'store-no', 's-no', 'Postgres')"#,
        )
        .bind(store_ok)
        .bind(store_no)
        .bind(project)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId") VALUES ($1, $2), ($3, $4)"#,
        )
        .bind(store_ok)
        .bind(label_ok)
        .bind(store_no)
        .bind(label_no)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "DataAsset" ("_id", version, "projectId", "dataStoreId", "assetKey", "assetKind", name)
               VALUES ($1, 1, $3, $4, 'public.ok', 'Table', 'ok'),
                      ($2, 1, $3, $5, 'public.no', 'Table', 'no')"#,
        )
        .bind(asset_ok)
        .bind(asset_no)
        .bind(project)
        .bind(store_ok)
        .bind(store_no)
        .execute(&pool)
        .await?;

        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool, None)),
            PgServiceConfig::default(),
        );
        let mut viewer =
            InteractionProps::for_user(Uuid::new_v4().to_string(), Some(project.to_string()));
        viewer.user_tenant_access_permission.insert(
            project.to_string(),
            UserTenantAccessPermission {
                permissions: vec![
                    UserPermission::allow("ReadDataAsset").with_labels(vec![label_ok.to_string()]),
                    UserPermission::allow("ReadDataStore").with_labels(vec![label_ok.to_string()]),
                ],
                is_sso_sign_in_awaited: false,
            },
        );
        let empty_args = Map::new();

        // 1. Freshness post-filter strips forbidden DataAsset from `"tables"`.
        let freshness_holding = holding("get_data_table_freshness").ok_or("freshness holding")?;
        let freshness_out = hold_records(
            &service,
            &viewer,
            freshness_holding.records,
            &empty_args,
            ToolExecutionOutcome {
                success: true,
                text: json!({
                    "tables": [
                        { "dataAssetId": asset_ok.to_string(), "table": "public.ok" },
                        { "dataAssetId": asset_no.to_string(), "table": "public.no" },
                    ],
                    "count": 2,
                })
                .to_string(),
                row_count: Some(2),
                error_message: None,
            },
        )
        .await?;
        let freshness_val: Value = serde_json::from_str(&freshness_out.text)?;
        assert_eq!(freshness_val["count"], json!(1));
        assert_eq!(freshness_val["tables"].as_array().map(Vec::len), Some(1));
        assert_eq!(
            freshness_val["tables"][0]["dataAssetId"],
            json!(asset_ok.to_string())
        );

        // 2. Lineage post-filter strips forbidden root AND nested upstream/downstream DataAssets.
        let lineage_holding = holding("get_data_table_lineage").ok_or("lineage holding")?;
        let lineage_out = hold_records(
            &service,
            &viewer,
            lineage_holding.records,
            &empty_args,
            ToolExecutionOutcome {
                success: true,
                text: json!({
                    "lineages": [
                        {
                            "dataAssetId": asset_ok.to_string(),
                            "upstream": [
                                { "dataAssetId": asset_ok.to_string() },
                                { "dataAssetId": asset_no.to_string() },
                            ],
                            "downstream": [
                                { "dataAssetId": asset_no.to_string() },
                            ],
                            "upstreamCount": 2,
                            "downstreamCount": 1,
                        },
                        {
                            "dataAssetId": asset_no.to_string(),
                            "upstream": [],
                            "downstream": [],
                            "upstreamCount": 0,
                            "downstreamCount": 0,
                        },
                    ],
                    "count": 2,
                })
                .to_string(),
                row_count: Some(2),
                error_message: None,
            },
        )
        .await?;
        let lineage_val: Value = serde_json::from_str(&lineage_out.text)?;
        assert_eq!(lineage_val["count"], json!(1));
        assert_eq!(lineage_val["lineages"][0]["upstreamCount"], json!(1));
        assert_eq!(lineage_val["lineages"][0]["downstreamCount"], json!(0));
        assert!(!lineage_out.text.contains(&asset_no.to_string()));

        // 3. Rule draft post-filter strips forbidden DataStores from preview.matched & preview.breaking.
        let draft_holding = holding("draft_data_security_rule").ok_or("draft holding")?;
        let draft_out = hold_records(
            &service,
            &viewer,
            draft_holding.records,
            &empty_args,
            ToolExecutionOutcome {
                success: true,
                text: json!({
                    "draft": { "kind": "residency" },
                    "preview": {
                        "matchedCount": 2,
                        "matched": [
                            { "id": store_ok.to_string(), "name": "store-ok" },
                            { "id": store_no.to_string(), "name": "store-no" },
                        ],
                        "breakingCount": 1,
                        "breaking": [
                            { "id": store_no.to_string(), "name": "store-no" },
                        ],
                    },
                })
                .to_string(),
                row_count: Some(2),
                error_message: None,
            },
        )
        .await?;
        let draft_val: Value = serde_json::from_str(&draft_out.text)?;
        assert_eq!(draft_val["preview"]["matchedCount"], json!(1));
        assert_eq!(draft_val["preview"]["breakingCount"], json!(0));
        assert!(!draft_out.text.contains(&store_no.to_string()));
        Ok(())
    }
}
