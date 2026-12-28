//! `RuleRunPermission` (#14171): validates `ruleType` on
//! `POST /api/rule-run/{ruleType}/{ruleId}/run` and checks per-rule-type
//! project-wide permissions (`ou_db_pg::table_permission::assert_may_change_every_record`)
//! across the rule table (Update), target resource table (Update), and owner
//! join tables (Create), matching Node's `RuleRun.ts`, `RuleRunRegistry.ts`,
//! and `RuleRunPermission.ts`.

use ou_db_pg::table_permission::{assert_may_change_every_record, ModelPermissions};
use ou_db_pg::{find_table, DatabaseRequestType, DbError, InteractionProps};
use ou_wire::ExceptionCode;

/// Exact 400 refusal message when `ruleType` is not a runnable `RuleRunType`.
pub const RULE_TYPE_CANNOT_BE_RUN: &str = "This rule type cannot be run.";

/// Exact 422 refusal message when the caller cannot update the rule table itself.
pub const RULE_EDIT_REFUSED: &str =
    "You do not have permission to edit this rule, which running it requires.";

/// Descriptor of one runnable `RuleRunType` from Node's `RuleRunRegistry.ts`
/// and `Types/Rules/RuleRun.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuleRunSpec {
    /// `RuleRunType` path string (identical to the rule table's name).
    pub rule_type: &'static str,
    /// Rule table name (`ruleModelType`).
    pub rule_table: &'static str,
    /// Target resource table name (`None` for self-syncing monitor rules).
    pub resource_table: Option<&'static str>,
    /// Owner join table names created by owner rules (empty for label/privacy/sync rules).
    pub owner_tables: &'static [&'static str],
    /// Lower-case singular resource noun for refusal sentences.
    pub resource_singular: &'static str,
    /// Lower-case plural resource noun for refusal sentences.
    pub resource_plural: &'static str,
}

/// All 78 runnable `RuleRunType` entries (75 resource-walking rules from
/// `RuleRunRegistry` + 3 self-syncing monitor rules from `SYNC_RULE_MODEL_TYPES`).
pub const RULE_RUN_SPECS: &[RuleRunSpec] = &[
    // --- 3 Sync Rule Types (`SYNC_RULE_MODEL_TYPES`) ---
    RuleRunSpec {
        rule_type: "StatusPageMonitorRule",
        rule_table: "StatusPageMonitorRule",
        resource_table: None,
        owner_tables: &[],
        resource_singular: "status page",
        resource_plural: "status pages",
    },
    RuleRunSpec {
        rule_type: "StatusPageMonitorGroupRule",
        rule_table: "StatusPageMonitorGroupRule",
        resource_table: None,
        owner_tables: &[],
        resource_singular: "status page",
        resource_plural: "status pages",
    },
    RuleRunSpec {
        rule_type: "ServiceLevelObjectiveMonitorRule",
        rule_table: "ServiceLevelObjectiveMonitorRule",
        resource_table: None,
        owner_tables: &[],
        resource_singular: "SLO",
        resource_plural: "SLOs",
    },
    // --- 75 Resource Rule Types (`RuleRunRegistry`) ---
    RuleRunSpec {
        rule_type: "AlertEpisodeLabelRule",
        rule_table: "AlertEpisodeLabelRule",
        resource_table: Some("AlertEpisode"),
        owner_tables: &[],
        resource_singular: "alert episode",
        resource_plural: "alert episodes",
    },
    RuleRunSpec {
        rule_type: "AlertEpisodeOwnerRule",
        rule_table: "AlertEpisodeOwnerRule",
        resource_table: Some("AlertEpisode"),
        owner_tables: &["AlertEpisodeOwnerUser", "AlertEpisodeOwnerTeam"],
        resource_singular: "alert episode",
        resource_plural: "alert episodes",
    },
    RuleRunSpec {
        rule_type: "AlertEpisodePrivacyRule",
        rule_table: "AlertEpisodePrivacyRule",
        resource_table: Some("AlertEpisode"),
        owner_tables: &[],
        resource_singular: "alert episode",
        resource_plural: "alert episodes",
    },
    RuleRunSpec {
        rule_type: "AlertLabelRule",
        rule_table: "AlertLabelRule",
        resource_table: Some("Alert"),
        owner_tables: &[],
        resource_singular: "alert",
        resource_plural: "alerts",
    },
    RuleRunSpec {
        rule_type: "AlertOwnerRule",
        rule_table: "AlertOwnerRule",
        resource_table: Some("Alert"),
        owner_tables: &["AlertOwnerUser", "AlertOwnerTeam"],
        resource_singular: "alert",
        resource_plural: "alerts",
    },
    RuleRunSpec {
        rule_type: "AlertPrivacyRule",
        rule_table: "AlertPrivacyRule",
        resource_table: Some("Alert"),
        owner_tables: &[],
        resource_singular: "alert",
        resource_plural: "alerts",
    },
    RuleRunSpec {
        rule_type: "CephClusterLabelRule",
        rule_table: "CephClusterLabelRule",
        resource_table: Some("CephCluster"),
        owner_tables: &[],
        resource_singular: "Ceph cluster",
        resource_plural: "Ceph clusters",
    },
    RuleRunSpec {
        rule_type: "CephClusterOwnerRule",
        rule_table: "CephClusterOwnerRule",
        resource_table: Some("CephCluster"),
        owner_tables: &["CephClusterOwnerUser", "CephClusterOwnerTeam"],
        resource_singular: "Ceph cluster",
        resource_plural: "Ceph clusters",
    },
    RuleRunSpec {
        rule_type: "CloudResourceLabelRule",
        rule_table: "CloudResourceLabelRule",
        resource_table: Some("CloudResource"),
        owner_tables: &[],
        resource_singular: "cloud resource",
        resource_plural: "cloud resources",
    },
    RuleRunSpec {
        rule_type: "CloudResourceOwnerRule",
        rule_table: "CloudResourceOwnerRule",
        resource_table: Some("CloudResource"),
        owner_tables: &["CloudResourceOwnerUser", "CloudResourceOwnerTeam"],
        resource_singular: "cloud resource",
        resource_plural: "cloud resources",
    },
    RuleRunSpec {
        rule_type: "DashboardLabelRule",
        rule_table: "DashboardLabelRule",
        resource_table: Some("Dashboard"),
        owner_tables: &[],
        resource_singular: "dashboard",
        resource_plural: "dashboards",
    },
    RuleRunSpec {
        rule_type: "DashboardOwnerRule",
        rule_table: "DashboardOwnerRule",
        resource_table: Some("Dashboard"),
        owner_tables: &["DashboardOwnerUser", "DashboardOwnerTeam"],
        resource_singular: "dashboard",
        resource_plural: "dashboards",
    },
    RuleRunSpec {
        rule_type: "DataAssetLabelRule",
        rule_table: "DataAssetLabelRule",
        resource_table: Some("DataAsset"),
        owner_tables: &[],
        resource_singular: "table",
        resource_plural: "tables",
    },
    RuleRunSpec {
        rule_type: "DataAssetOwnerRule",
        rule_table: "DataAssetOwnerRule",
        resource_table: Some("DataAsset"),
        owner_tables: &["DataAssetOwnerUser", "DataAssetOwnerTeam"],
        resource_singular: "table",
        resource_plural: "tables",
    },
    RuleRunSpec {
        rule_type: "DataPipelineOwnerRule",
        rule_table: "DataPipelineOwnerRule",
        resource_table: Some("DataPipeline"),
        owner_tables: &["DataPipelineOwnerUser", "DataPipelineOwnerTeam"],
        resource_singular: "pipeline",
        resource_plural: "pipelines",
    },
    RuleRunSpec {
        rule_type: "DataStoreLabelRule",
        rule_table: "DataStoreLabelRule",
        resource_table: Some("DataStore"),
        owner_tables: &[],
        resource_singular: "data store",
        resource_plural: "data stores",
    },
    RuleRunSpec {
        rule_type: "DataStoreOwnerRule",
        rule_table: "DataStoreOwnerRule",
        resource_table: Some("DataStore"),
        owner_tables: &["DataStoreOwnerUser", "DataStoreOwnerTeam"],
        resource_singular: "data store",
        resource_plural: "data stores",
    },
    RuleRunSpec {
        rule_type: "DatabaseServerLabelRule",
        rule_table: "DatabaseServerLabelRule",
        resource_table: Some("DatabaseServer"),
        owner_tables: &[],
        resource_singular: "database",
        resource_plural: "databases",
    },
    RuleRunSpec {
        rule_type: "DatabaseServerOwnerRule",
        rule_table: "DatabaseServerOwnerRule",
        resource_table: Some("DatabaseServer"),
        owner_tables: &["DatabaseServerOwnerUser", "DatabaseServerOwnerTeam"],
        resource_singular: "database",
        resource_plural: "databases",
    },
    RuleRunSpec {
        rule_type: "DockerHostLabelRule",
        rule_table: "DockerHostLabelRule",
        resource_table: Some("DockerHost"),
        owner_tables: &[],
        resource_singular: "Docker host",
        resource_plural: "Docker hosts",
    },
    RuleRunSpec {
        rule_type: "DockerHostOwnerRule",
        rule_table: "DockerHostOwnerRule",
        resource_table: Some("DockerHost"),
        owner_tables: &["DockerHostOwnerUser", "DockerHostOwnerTeam"],
        resource_singular: "Docker host",
        resource_plural: "Docker hosts",
    },
    RuleRunSpec {
        rule_type: "DockerSwarmClusterLabelRule",
        rule_table: "DockerSwarmClusterLabelRule",
        resource_table: Some("DockerSwarmCluster"),
        owner_tables: &[],
        resource_singular: "Docker Swarm cluster",
        resource_plural: "Docker Swarm clusters",
    },
    RuleRunSpec {
        rule_type: "DockerSwarmClusterOwnerRule",
        rule_table: "DockerSwarmClusterOwnerRule",
        resource_table: Some("DockerSwarmCluster"),
        owner_tables: &["DockerSwarmClusterOwnerUser", "DockerSwarmClusterOwnerTeam"],
        resource_singular: "Docker Swarm cluster",
        resource_plural: "Docker Swarm clusters",
    },
    RuleRunSpec {
        rule_type: "HostLabelRule",
        rule_table: "HostLabelRule",
        resource_table: Some("Host"),
        owner_tables: &[],
        resource_singular: "host",
        resource_plural: "hosts",
    },
    RuleRunSpec {
        rule_type: "HostOwnerRule",
        rule_table: "HostOwnerRule",
        resource_table: Some("Host"),
        owner_tables: &["HostOwnerUser", "HostOwnerTeam"],
        resource_singular: "host",
        resource_plural: "hosts",
    },
    RuleRunSpec {
        rule_type: "IncidentEpisodeLabelRule",
        rule_table: "IncidentEpisodeLabelRule",
        resource_table: Some("IncidentEpisode"),
        owner_tables: &[],
        resource_singular: "incident episode",
        resource_plural: "incident episodes",
    },
    RuleRunSpec {
        rule_type: "IncidentEpisodeOwnerRule",
        rule_table: "IncidentEpisodeOwnerRule",
        resource_table: Some("IncidentEpisode"),
        owner_tables: &["IncidentEpisodeOwnerUser", "IncidentEpisodeOwnerTeam"],
        resource_singular: "incident episode",
        resource_plural: "incident episodes",
    },
    RuleRunSpec {
        rule_type: "IncidentEpisodePrivacyRule",
        rule_table: "IncidentEpisodePrivacyRule",
        resource_table: Some("IncidentEpisode"),
        owner_tables: &[],
        resource_singular: "incident episode",
        resource_plural: "incident episodes",
    },
    RuleRunSpec {
        rule_type: "IncidentLabelRule",
        rule_table: "IncidentLabelRule",
        resource_table: Some("Incident"),
        owner_tables: &[],
        resource_singular: "incident",
        resource_plural: "incidents",
    },
    RuleRunSpec {
        rule_type: "IncidentOwnerRule",
        rule_table: "IncidentOwnerRule",
        resource_table: Some("Incident"),
        owner_tables: &["IncidentOwnerUser", "IncidentOwnerTeam"],
        resource_singular: "incident",
        resource_plural: "incidents",
    },
    RuleRunSpec {
        rule_type: "IncidentPrivacyRule",
        rule_table: "IncidentPrivacyRule",
        resource_table: Some("Incident"),
        owner_tables: &[],
        resource_singular: "incident",
        resource_plural: "incidents",
    },
    RuleRunSpec {
        rule_type: "IncomingCallPolicyLabelRule",
        rule_table: "IncomingCallPolicyLabelRule",
        resource_table: Some("IncomingCallPolicy"),
        owner_tables: &[],
        resource_singular: "incoming call policy",
        resource_plural: "incoming call policies",
    },
    RuleRunSpec {
        rule_type: "IncomingCallPolicyOwnerRule",
        rule_table: "IncomingCallPolicyOwnerRule",
        resource_table: Some("IncomingCallPolicy"),
        owner_tables: &["IncomingCallPolicyOwnerUser", "IncomingCallPolicyOwnerTeam"],
        resource_singular: "incoming call policy",
        resource_plural: "incoming call policies",
    },
    RuleRunSpec {
        rule_type: "IoTFleetLabelRule",
        rule_table: "IoTFleetLabelRule",
        resource_table: Some("IoTFleet"),
        owner_tables: &[],
        resource_singular: "IoT fleet",
        resource_plural: "IoT fleets",
    },
    RuleRunSpec {
        rule_type: "IoTFleetOwnerRule",
        rule_table: "IoTFleetOwnerRule",
        resource_table: Some("IoTFleet"),
        owner_tables: &["IoTFleetOwnerUser", "IoTFleetOwnerTeam"],
        resource_singular: "IoT fleet",
        resource_plural: "IoT fleets",
    },
    RuleRunSpec {
        rule_type: "KubernetesClusterLabelRule",
        rule_table: "KubernetesClusterLabelRule",
        resource_table: Some("KubernetesCluster"),
        owner_tables: &[],
        resource_singular: "Kubernetes cluster",
        resource_plural: "Kubernetes clusters",
    },
    RuleRunSpec {
        rule_type: "KubernetesClusterOwnerRule",
        rule_table: "KubernetesClusterOwnerRule",
        resource_table: Some("KubernetesCluster"),
        owner_tables: &["KubernetesClusterOwnerUser", "KubernetesClusterOwnerTeam"],
        resource_singular: "Kubernetes cluster",
        resource_plural: "Kubernetes clusters",
    },
    RuleRunSpec {
        rule_type: "MessageQueueLabelRule",
        rule_table: "MessageQueueLabelRule",
        resource_table: Some("MessageQueue"),
        owner_tables: &[],
        resource_singular: "queue",
        resource_plural: "queues",
    },
    RuleRunSpec {
        rule_type: "MessageQueueOwnerRule",
        rule_table: "MessageQueueOwnerRule",
        resource_table: Some("MessageQueue"),
        owner_tables: &["MessageQueueOwnerUser", "MessageQueueOwnerTeam"],
        resource_singular: "queue",
        resource_plural: "queues",
    },
    RuleRunSpec {
        rule_type: "MonitorLabelRule",
        rule_table: "MonitorLabelRule",
        resource_table: Some("Monitor"),
        owner_tables: &[],
        resource_singular: "monitor",
        resource_plural: "monitors",
    },
    RuleRunSpec {
        rule_type: "MonitorOwnerRule",
        rule_table: "MonitorOwnerRule",
        resource_table: Some("Monitor"),
        owner_tables: &["MonitorOwnerUser", "MonitorOwnerTeam"],
        resource_singular: "monitor",
        resource_plural: "monitors",
    },
    RuleRunSpec {
        rule_type: "NetworkDeviceLabelRule",
        rule_table: "NetworkDeviceLabelRule",
        resource_table: Some("NetworkDevice"),
        owner_tables: &[],
        resource_singular: "network device",
        resource_plural: "network devices",
    },
    RuleRunSpec {
        rule_type: "NetworkDeviceOwnerRule",
        rule_table: "NetworkDeviceOwnerRule",
        resource_table: Some("NetworkDevice"),
        owner_tables: &["NetworkDeviceOwnerUser", "NetworkDeviceOwnerTeam"],
        resource_singular: "network device",
        resource_plural: "network devices",
    },
    RuleRunSpec {
        rule_type: "OnCallDutyPolicyLabelRule",
        rule_table: "OnCallDutyPolicyLabelRule",
        resource_table: Some("OnCallDutyPolicy"),
        owner_tables: &[],
        resource_singular: "on-call policy",
        resource_plural: "on-call policies",
    },
    RuleRunSpec {
        rule_type: "OnCallDutyPolicyOwnerRule",
        rule_table: "OnCallDutyPolicyOwnerRule",
        resource_table: Some("OnCallDutyPolicy"),
        owner_tables: &["OnCallDutyPolicyOwnerUser", "OnCallDutyPolicyOwnerTeam"],
        resource_singular: "on-call policy",
        resource_plural: "on-call policies",
    },
    RuleRunSpec {
        rule_type: "OnCallDutyPolicyScheduleLabelRule",
        rule_table: "OnCallDutyPolicyScheduleLabelRule",
        resource_table: Some("OnCallDutyPolicySchedule"),
        owner_tables: &[],
        resource_singular: "on-call schedule",
        resource_plural: "on-call schedules",
    },
    RuleRunSpec {
        rule_type: "OnCallDutyPolicyScheduleOwnerRule",
        rule_table: "OnCallDutyPolicyScheduleOwnerRule",
        resource_table: Some("OnCallDutyPolicySchedule"),
        owner_tables: &[
            "OnCallDutyPolicyScheduleOwnerUser",
            "OnCallDutyPolicyScheduleOwnerTeam",
        ],
        resource_singular: "on-call schedule",
        resource_plural: "on-call schedules",
    },
    RuleRunSpec {
        rule_type: "OpenStackCloudLabelRule",
        rule_table: "OpenStackCloudLabelRule",
        resource_table: Some("OpenStackCloud"),
        owner_tables: &[],
        resource_singular: "OpenStack cloud",
        resource_plural: "OpenStack clouds",
    },
    RuleRunSpec {
        rule_type: "OpenStackCloudOwnerRule",
        rule_table: "OpenStackCloudOwnerRule",
        resource_table: Some("OpenStackCloud"),
        owner_tables: &["OpenStackCloudOwnerUser", "OpenStackCloudOwnerTeam"],
        resource_singular: "OpenStack cloud",
        resource_plural: "OpenStack clouds",
    },
    RuleRunSpec {
        rule_type: "PodmanHostLabelRule",
        rule_table: "PodmanHostLabelRule",
        resource_table: Some("PodmanHost"),
        owner_tables: &[],
        resource_singular: "Podman host",
        resource_plural: "Podman hosts",
    },
    RuleRunSpec {
        rule_type: "PodmanHostOwnerRule",
        rule_table: "PodmanHostOwnerRule",
        resource_table: Some("PodmanHost"),
        owner_tables: &["PodmanHostOwnerUser", "PodmanHostOwnerTeam"],
        resource_singular: "Podman host",
        resource_plural: "Podman hosts",
    },
    RuleRunSpec {
        rule_type: "ProxmoxClusterLabelRule",
        rule_table: "ProxmoxClusterLabelRule",
        resource_table: Some("ProxmoxCluster"),
        owner_tables: &[],
        resource_singular: "Proxmox cluster",
        resource_plural: "Proxmox clusters",
    },
    RuleRunSpec {
        rule_type: "ProxmoxClusterOwnerRule",
        rule_table: "ProxmoxClusterOwnerRule",
        resource_table: Some("ProxmoxCluster"),
        owner_tables: &["ProxmoxClusterOwnerUser", "ProxmoxClusterOwnerTeam"],
        resource_singular: "Proxmox cluster",
        resource_plural: "Proxmox clusters",
    },
    RuleRunSpec {
        rule_type: "RumApplicationLabelRule",
        rule_table: "RumApplicationLabelRule",
        resource_table: Some("RumApplication"),
        owner_tables: &[],
        resource_singular: "RUM application",
        resource_plural: "RUM applications",
    },
    RuleRunSpec {
        rule_type: "RumApplicationOwnerRule",
        rule_table: "RumApplicationOwnerRule",
        resource_table: Some("RumApplication"),
        owner_tables: &["RumApplicationOwnerUser", "RumApplicationOwnerTeam"],
        resource_singular: "RUM application",
        resource_plural: "RUM applications",
    },
    RuleRunSpec {
        rule_type: "RunbookLabelRule",
        rule_table: "RunbookLabelRule",
        resource_table: Some("Runbook"),
        owner_tables: &[],
        resource_singular: "runbook",
        resource_plural: "runbooks",
    },
    RuleRunSpec {
        rule_type: "RunbookOwnerRule",
        rule_table: "RunbookOwnerRule",
        resource_table: Some("Runbook"),
        owner_tables: &["RunbookOwnerUser", "RunbookOwnerTeam"],
        resource_singular: "runbook",
        resource_plural: "runbooks",
    },
    RuleRunSpec {
        rule_type: "ScheduledMaintenanceLabelRule",
        rule_table: "ScheduledMaintenanceLabelRule",
        resource_table: Some("ScheduledMaintenance"),
        owner_tables: &[],
        resource_singular: "maintenance event",
        resource_plural: "maintenance events",
    },
    RuleRunSpec {
        rule_type: "ScheduledMaintenanceOwnerRule",
        rule_table: "ScheduledMaintenanceOwnerRule",
        resource_table: Some("ScheduledMaintenance"),
        owner_tables: &[
            "ScheduledMaintenanceOwnerUser",
            "ScheduledMaintenanceOwnerTeam",
        ],
        resource_singular: "maintenance event",
        resource_plural: "maintenance events",
    },
    RuleRunSpec {
        rule_type: "ServerlessFunctionLabelRule",
        rule_table: "ServerlessFunctionLabelRule",
        resource_table: Some("ServerlessFunction"),
        owner_tables: &[],
        resource_singular: "serverless function",
        resource_plural: "serverless functions",
    },
    RuleRunSpec {
        rule_type: "ServerlessFunctionOwnerRule",
        rule_table: "ServerlessFunctionOwnerRule",
        resource_table: Some("ServerlessFunction"),
        owner_tables: &["ServerlessFunctionOwnerUser", "ServerlessFunctionOwnerTeam"],
        resource_singular: "serverless function",
        resource_plural: "serverless functions",
    },
    RuleRunSpec {
        rule_type: "ServiceLabelRule",
        rule_table: "ServiceLabelRule",
        resource_table: Some("Service"),
        owner_tables: &[],
        resource_singular: "service",
        resource_plural: "services",
    },
    RuleRunSpec {
        rule_type: "ServiceLevelObjectiveLabelRule",
        rule_table: "ServiceLevelObjectiveLabelRule",
        resource_table: Some("ServiceLevelObjective"),
        owner_tables: &[],
        resource_singular: "SLO",
        resource_plural: "SLOs",
    },
    RuleRunSpec {
        rule_type: "ServiceLevelObjectiveOwnerRule",
        rule_table: "ServiceLevelObjectiveOwnerRule",
        resource_table: Some("ServiceLevelObjective"),
        owner_tables: &[
            "ServiceLevelObjectiveOwnerUser",
            "ServiceLevelObjectiveOwnerTeam",
        ],
        resource_singular: "SLO",
        resource_plural: "SLOs",
    },
    RuleRunSpec {
        rule_type: "ServiceOwnerRule",
        rule_table: "ServiceOwnerRule",
        resource_table: Some("Service"),
        owner_tables: &["ServiceOwnerUser", "ServiceOwnerTeam"],
        resource_singular: "service",
        resource_plural: "services",
    },
    RuleRunSpec {
        rule_type: "StatusPageLabelRule",
        rule_table: "StatusPageLabelRule",
        resource_table: Some("StatusPage"),
        owner_tables: &[],
        resource_singular: "status page",
        resource_plural: "status pages",
    },
    RuleRunSpec {
        rule_type: "StatusPageOwnerRule",
        rule_table: "StatusPageOwnerRule",
        resource_table: Some("StatusPage"),
        owner_tables: &["StatusPageOwnerUser", "StatusPageOwnerTeam"],
        resource_singular: "status page",
        resource_plural: "status pages",
    },
    RuleRunSpec {
        rule_type: "StorageArrayLabelRule",
        rule_table: "StorageArrayLabelRule",
        resource_table: Some("StorageArray"),
        owner_tables: &[],
        resource_singular: "storage array",
        resource_plural: "storage arrays",
    },
    RuleRunSpec {
        rule_type: "StorageArrayOwnerRule",
        rule_table: "StorageArrayOwnerRule",
        resource_table: Some("StorageArray"),
        owner_tables: &["StorageArrayOwnerUser", "StorageArrayOwnerTeam"],
        resource_singular: "storage array",
        resource_plural: "storage arrays",
    },
    RuleRunSpec {
        rule_type: "VMwareVCenterLabelRule",
        rule_table: "VMwareVCenterLabelRule",
        resource_table: Some("VMwareVCenter"),
        owner_tables: &[],
        resource_singular: "VMware vCenter",
        resource_plural: "VMware vCenters",
    },
    RuleRunSpec {
        rule_type: "VMwareVCenterOwnerRule",
        rule_table: "VMwareVCenterOwnerRule",
        resource_table: Some("VMwareVCenter"),
        owner_tables: &["VMwareVCenterOwnerUser", "VMwareVCenterOwnerTeam"],
        resource_singular: "VMware vCenter",
        resource_plural: "VMware vCenters",
    },
    RuleRunSpec {
        rule_type: "WorkflowLabelRule",
        rule_table: "WorkflowLabelRule",
        resource_table: Some("Workflow"),
        owner_tables: &[],
        resource_singular: "workflow",
        resource_plural: "workflows",
    },
    RuleRunSpec {
        rule_type: "WorkflowOwnerRule",
        rule_table: "WorkflowOwnerRule",
        resource_table: Some("Workflow"),
        owner_tables: &["WorkflowOwnerUser", "WorkflowOwnerTeam"],
        resource_singular: "workflow",
        resource_plural: "workflows",
    },
    RuleRunSpec {
        rule_type: "XcpNgPoolLabelRule",
        rule_table: "XcpNgPoolLabelRule",
        resource_table: Some("XcpNgPool"),
        owner_tables: &[],
        resource_singular: "XCP-ng pool",
        resource_plural: "XCP-ng pools",
    },
    RuleRunSpec {
        rule_type: "XcpNgPoolOwnerRule",
        rule_table: "XcpNgPoolOwnerRule",
        resource_table: Some("XcpNgPool"),
        owner_tables: &["XcpNgPoolOwnerUser", "XcpNgPoolOwnerTeam"],
        resource_singular: "XCP-ng pool",
        resource_plural: "XCP-ng pools",
    },
];

/// Looks up a runnable `RuleRunType` descriptor by exact table name.
pub fn find_rule_run_spec(rule_type: &str) -> Option<&'static RuleRunSpec> {
    RULE_RUN_SPECS
        .iter()
        .find(|spec| spec.rule_type == rule_type)
}

fn check_table(
    table_name: &str,
    props: &InteractionProps,
    op: DatabaseRequestType,
    message: &str,
) -> Result<(), (ExceptionCode, String)> {
    let Some(table) = find_table(table_name) else {
        return Err((
            ExceptionCode::BadDataException,
            "This rule cannot be run.".to_string(),
        ));
    };
    let model = ModelPermissions::for_table(table);
    assert_may_change_every_record(&model, props, op, message, None).map_err(map_db_err)
}

fn map_db_err(err: DbError) -> (ExceptionCode, String) {
    (err.exception_code(), err.to_string())
}

/// Validates `rule_type` (`400 "This rule type cannot be run."` for unknown types)
/// and enforces `RuleRunPermission.assertCanRun` across the rule model, target
/// resource model, and owner join models.
pub fn assert_can_run_rule(
    rule_type: &str,
    props: &InteractionProps,
) -> Result<(), (ExceptionCode, String)> {
    let Some(spec) = find_rule_run_spec(rule_type) else {
        return Err((
            ExceptionCode::BadDataException,
            RULE_TYPE_CANNOT_BE_RUN.to_string(),
        ));
    };

    if props.is_master_admin || props.is_root {
        return Ok(());
    }

    // 1. Update permission on the rule table itself.
    check_table(
        spec.rule_table,
        props,
        DatabaseRequestType::Update,
        RULE_EDIT_REFUSED,
    )?;

    // 2. For resource-walking rules, Update permission on every target resource.
    if let Some(resource_table) = spec.resource_table {
        let msg = format!(
            "You do not have permission to edit every {} in this project, which running this rule does.",
            spec.resource_singular
        );
        check_table(resource_table, props, DatabaseRequestType::Update, &msg)?;
    }

    // 3. For owner rules, Create permission on each owner join table.
    for owner_table in spec.owner_tables {
        let msg = format!(
            "You do not have permission to add owners to {}, which running this rule does.",
            spec.resource_plural
        );
        check_table(owner_table, props, DatabaseRequestType::Create, &msg)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn all_78_rule_run_specs_exist_in_schema_ir() {
        assert_eq!(RULE_RUN_SPECS.len(), 78);
        for spec in RULE_RUN_SPECS {
            assert!(
                find_table(spec.rule_table).is_some(),
                "rule table missing from schema IR: {}",
                spec.rule_table
            );
            if let Some(res) = spec.resource_table {
                assert!(
                    find_table(res).is_some(),
                    "resource table missing from schema IR: {res}"
                );
            }
            for owner in spec.owner_tables {
                assert!(
                    find_table(owner).is_some(),
                    "owner table missing from schema IR: {owner}"
                );
            }
        }
    }

    #[test]
    fn rule_run_specs_account_for_every_rule_table_in_schema() {
        // `*Rule` tables that run automatically on events, schedules, or ingest rather than via
        // `POST /api/rule-run/{ruleType}/{ruleId}/run`.
        const NON_RUNNABLE_RULE_TABLES: &[&str] = &[
            "AIPostmortemRule",
            "AlertEpisodeOnCallRule",
            "AlertGroupingRule",
            "AlertIncidentRule",
            "AlertOnCallRule",
            "AlertReminderRule",
            "AutoRemediationRule",
            "DataSecurityResidencyRule",
            "DetectionRule",
            "IncidentEpisodeOnCallRule",
            "IncidentGroupingRule",
            "IncidentOnCallRule",
            "IncidentReminderRule",
            "IncidentSlaRule",
            "IncomingCallPolicyEscalationRule",
            "LogRecordingRule",
            "LogScrubRule",
            "MetricPipelineRule",
            "MetricRecordingRule",
            "NetworkDeviceAutoImportRule",
            "NetworkDeviceLinkRule",
            "NetworkDeviceNamingRule",
            "NetworkSiteAssignmentRule",
            "OnCallDutyPolicyEscalationRule",
            "RunbookRule",
            "ScheduledMaintenanceReminderRule",
            "ServiceLevelObjectiveBurnRateRule",
            "StatusPageHistoryChartBarColorRule",
            "TraceRecordingRule",
            "TraceScrubRule",
            "UserNotificationRule",
            "WorkspaceNotificationRule",
        ];

        let runnable: BTreeSet<&str> = RULE_RUN_SPECS.iter().map(|s| s.rule_table).collect();
        let non_runnable: BTreeSet<&str> = NON_RUNNABLE_RULE_TABLES.iter().copied().collect();
        assert_eq!(
            runnable.len(),
            RULE_RUN_SPECS.len(),
            "duplicate in RULE_RUN_SPECS"
        );
        assert!(
            runnable.is_disjoint(&non_runnable),
            "rule table appears in both RULE_RUN_SPECS and NON_RUNNABLE_RULE_TABLES"
        );

        let schema_rules: BTreeSet<&str> = ou_schema_ir::pg_tables()
            .iter()
            .map(|t| t.table_name)
            .filter(|name| name.ends_with("Rule"))
            .collect();
        let covered: BTreeSet<&str> = runnable.union(&non_runnable).copied().collect();
        assert_eq!(
            covered, schema_rules,
            "RULE_RUN_SPECS is out of step with *Rule tables in schema IR"
        );
    }
}
