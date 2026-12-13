//! What the Owned scope reads off each model, and who owns a kind's records, as Node's
//! `OwnedScopePermission` reads them:
//!
//! - the record a model's rows take their owners from (`getOwnedThrough`): the parent its
//!   `@OwnedThrough` names - a monitor's probes, an incident's notes - or, for an owner table of a
//!   kind with owners of its own, the record its rows make someone an owner of;
//! - whether a grant scoped to Owned narrows an operation on a model's records
//!   (`narrowsRecords`), or reaches every one of them as a grant over the whole project does;
//! - the tables a kind's records hand their owners to, each by the column its rows name the
//!   record by, and the operations on each the scope narrows (`getTablesOwnedThrough`);
//! - the teams of a caller's grants scoped to Owned (`getTeamIdsOfOwnedRows`): the teams whose
//!   records those grants reach, never the caller's other teams;
//! - of some records, whether the caller owns each, and which of those teams do (`getOwnersOf`).
//!
//! The record-ownership route answers a page with these (`RecordOwnershipReader`): the page
//! locks what the scope would refuse, and learns of a record's owners only what the scope weighs
//! for this caller.

use crate::metadata::{find_table, OwnerTableRegistry};
use crate::props::{DatabaseRequestType, DbError, InteractionProps};
use crate::service::PgService;
use ou_schema_ir::PgTableDescriptor;
use ou_wire::LIMIT_MAX;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

/// A model whose records take their owners from another's (`OwnedThroughMetadata`, as
/// `OwnedScopePermission.getOwnedThrough` reads it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnedThrough {
    /// The model's table: `"MonitorProbe"`.
    pub table_name: &'static str,
    /// The column its rows name the record they take their owners from by: `"monitorId"`.
    pub key: &'static str,
    /// The tables of the kinds it takes its owners from: `["Monitor"]`.
    pub parents: &'static [&'static str],
    /// Whether it is an owner table of its parent (`MonitorOwnerUser`), which Node reads off the
    /// owner table registry, rather than a model that declares its parent (`@OwnedThrough`).
    pub is_owner_table: bool,
}

macro_rules! declared {
    ($table:literal, $key:literal, $($parent:literal),+ $(,)?) => {
        OwnedThrough {
            table_name: $table,
            key: $key,
            parents: &[$($parent),+],
            is_owner_table: false,
        }
    };
}

macro_rules! owner_table {
    ($table:literal, $key:literal, $parent:literal) => {
        OwnedThrough {
            table_name: $table,
            key: $key,
            parents: &[$parent],
            is_owner_table: true,
        }
    };
}

/// Every model that takes its owners from another, in the order Node lists its models
/// (`AllModelTypes`), which is the order `getTablesOwnedThrough` names them in. Held to Node's
/// models by `RustOwnedThroughGuard.test.ts` (packages/Common), which prints the line a model
/// given `@OwnedThrough`, or a kind given owner tables, needs here.
pub const OWNED_THROUGH: &[OwnedThrough] = &[
    declared!("TeamMember", "teamId", "Team"),
    declared!("TeamPermission", "teamId", "Team"),
    declared!("TeamCustomRole", "teamId", "Team"),
    declared!("TeamComplianceSetting", "teamId", "Team"),
    declared!("SecurityCaseFeed", "securityCaseId", "SecurityCase"),
    declared!("SecurityCaseNote", "securityCaseId", "SecurityCase"),
    declared!("SecurityCaseTask", "securityCaseId", "SecurityCase"),
    declared!("SecurityCaseStepCheck", "securityCaseId", "SecurityCase"),
    declared!("SecurityCasePullRequest", "securityCaseId", "SecurityCase"),
    declared!("SecurityCaseAiAction", "securityCaseId", "SecurityCase"),
    declared!("SecurityCaseEvidence", "securityCaseId", "SecurityCase"),
    declared!("SecurityDetection", "securityCaseId", "SecurityCase"),
    declared!("SecurityPlaybookRun", "securityCaseId", "SecurityCase"),
    declared!("DataStoreFeed", "dataStoreId", "DataStore"),
    owner_table!("DataStoreOwnerUser", "dataStoreId", "DataStore"),
    owner_table!("DataStoreOwnerTeam", "dataStoreId", "DataStore"),
    declared!("DataAssetFeed", "dataAssetId", "DataAsset"),
    declared!("DataAssetUsage", "dataAssetId", "DataAsset"),
    declared!("DataCheck", "dataAssetId", "DataAsset"),
    declared!("DataPipelineRun", "dataPipelineId", "DataPipeline"),
    declared!("DataIssueReport", "dataAssetId", "DataAsset"),
    owner_table!("DataAssetOwnerUser", "dataAssetId", "DataAsset"),
    owner_table!("DataAssetOwnerTeam", "dataAssetId", "DataAsset"),
    owner_table!("DataPipelineOwnerUser", "dataPipelineId", "DataPipeline"),
    owner_table!("DataPipelineOwnerTeam", "dataPipelineId", "DataPipeline"),
    declared!("MetricPipelineRule", "serviceId", "Service"),
    declared!(
        "OnCallDutyPolicyEscalationRule",
        "onCallDutyPolicyId",
        "OnCallDutyPolicy"
    ),
    declared!(
        "OnCallDutyPolicyEscalationRuleTeam",
        "onCallDutyPolicyId",
        "OnCallDutyPolicy"
    ),
    declared!(
        "OnCallDutyPolicyEscalationRuleUser",
        "onCallDutyPolicyId",
        "OnCallDutyPolicy"
    ),
    declared!(
        "OnCallDutyPolicyExecutionLog",
        "onCallDutyPolicyId",
        "OnCallDutyPolicy"
    ),
    declared!(
        "OnCallDutyPolicyExecutionLogTimeline",
        "onCallDutyPolicyId",
        "OnCallDutyPolicy"
    ),
    declared!(
        "OnCallDutyPolicyUserOverride",
        "onCallDutyPolicyId",
        "OnCallDutyPolicy"
    ),
    declared!(
        "IncomingCallPolicyEscalationRule",
        "incomingCallPolicyId",
        "IncomingCallPolicy"
    ),
    declared!(
        "IncomingCallLog",
        "incomingCallPolicyId",
        "IncomingCallPolicy"
    ),
    declared!(
        "IncomingCallLogItem",
        "incomingCallPolicyId",
        "IncomingCallPolicy"
    ),
    declared!("IncidentFeed", "incidentId", "Incident"),
    declared!("IncidentStateTimeline", "incidentId", "Incident"),
    declared!("IncidentInternalNote", "incidentId", "Incident"),
    declared!("IncidentPublicNote", "incidentId", "Incident"),
    owner_table!(
        "IncidentTemplateOwnerTeam",
        "incidentTemplateId",
        "IncidentTemplate"
    ),
    owner_table!(
        "IncidentTemplateOwnerUser",
        "incidentTemplateId",
        "IncidentTemplate"
    ),
    owner_table!("IncidentOwnerTeam", "incidentId", "Incident"),
    owner_table!("IncidentOwnerUser", "incidentId", "Incident"),
    declared!("IncidentMember", "incidentId", "Incident"),
    declared!("IncidentPostmortemActionItem", "incidentId", "Incident"),
    declared!("IncidentPostmortemComment", "incidentId", "Incident"),
    declared!("IncidentPostmortemVersion", "incidentId", "Incident"),
    declared!("FormSubmissionFollower", "formId", "Form"),
    declared!("FormSubmissionMessage", "formId", "Form"),
    declared!("FormPrivateUser", "formId", "Form"),
    declared!("FormPrivateUserSession", "formId", "Form"),
    declared!("FormSSO", "formId", "Form"),
    declared!("FormOIDC", "formId", "Form"),
    declared!("AlertFeed", "alertId", "Alert"),
    declared!("AlertStateTimeline", "alertId", "Alert"),
    declared!("AlertInternalNote", "alertId", "Alert"),
    owner_table!("AlertOwnerTeam", "alertId", "Alert"),
    owner_table!("AlertOwnerUser", "alertId", "Alert"),
    declared!("AlertEpisodeMember", "alertId", "Alert"),
    declared!(
        "AlertEpisodeStateTimeline",
        "alertEpisodeId",
        "AlertEpisode"
    ),
    owner_table!("AlertEpisodeOwnerUser", "alertEpisodeId", "AlertEpisode"),
    owner_table!("AlertEpisodeOwnerTeam", "alertEpisodeId", "AlertEpisode"),
    declared!("AlertEpisodeInternalNote", "alertEpisodeId", "AlertEpisode"),
    declared!("AlertEpisodeFeed", "alertEpisodeId", "AlertEpisode"),
    declared!("IncidentEpisodeMember", "incidentId", "Incident"),
    declared!("IncidentAlert", "incidentId", "Incident"),
    declared!(
        "IncidentEpisodeRoleMember",
        "incidentEpisodeId",
        "IncidentEpisode"
    ),
    declared!(
        "IncidentEpisodeStateTimeline",
        "incidentEpisodeId",
        "IncidentEpisode"
    ),
    owner_table!(
        "IncidentEpisodeOwnerUser",
        "incidentEpisodeId",
        "IncidentEpisode"
    ),
    owner_table!(
        "IncidentEpisodeOwnerTeam",
        "incidentEpisodeId",
        "IncidentEpisode"
    ),
    declared!(
        "IncidentEpisodeInternalNote",
        "incidentEpisodeId",
        "IncidentEpisode"
    ),
    declared!(
        "IncidentEpisodeFeed",
        "incidentEpisodeId",
        "IncidentEpisode"
    ),
    declared!(
        "IncidentEpisodePublicNote",
        "incidentEpisodeId",
        "IncidentEpisode"
    ),
    declared!("IncidentMeasurementValue", "incidentId", "Incident"),
    declared!("AlertMeasurementValue", "alertId", "Alert"),
    declared!(
        "ScheduledMaintenanceMeasurementValue",
        "scheduledMaintenanceId",
        "ScheduledMaintenance"
    ),
    declared!("IncidentSla", "incidentId", "Incident"),
    declared!(
        "ServiceLevelObjectiveBurnRateRule",
        "serviceLevelObjectiveId",
        "ServiceLevelObjective"
    ),
    declared!(
        "ServiceLevelObjectiveErrorBudgetPolicyTier",
        "serviceLevelObjectiveId",
        "ServiceLevelObjective"
    ),
    owner_table!(
        "ServiceLevelObjectiveOwnerUser",
        "serviceLevelObjectiveId",
        "ServiceLevelObjective"
    ),
    owner_table!(
        "ServiceLevelObjectiveOwnerTeam",
        "serviceLevelObjectiveId",
        "ServiceLevelObjective"
    ),
    declared!(
        "ServiceLevelObjectiveMonitorRule",
        "serviceLevelObjectiveId",
        "ServiceLevelObjective"
    ),
    declared!(
        "ServiceLevelObjectiveFeed",
        "serviceLevelObjectiveId",
        "ServiceLevelObjective"
    ),
    declared!("MonitorStatusTimeline", "monitorId", "Monitor"),
    declared!("StatusPageGroup", "statusPageId", "StatusPage"),
    declared!("StatusPageDomain", "statusPageId", "StatusPage"),
    declared!("StatusPageSubscriber", "statusPageId", "StatusPage"),
    declared!(
        "StatusPageSubscriberNotificationTemplateStatusPage",
        "statusPageId",
        "StatusPage"
    ),
    declared!("StatusPageFooterLink", "statusPageId", "StatusPage"),
    declared!("StatusPageHeaderLink", "statusPageId", "StatusPage"),
    declared!("StatusPagePrivateUser", "statusPageId", "StatusPage"),
    declared!("StatusPagePrivateUserSession", "statusPageId", "StatusPage"),
    declared!(
        "StatusPageHistoryChartBarColorRule",
        "statusPageId",
        "StatusPage"
    ),
    declared!(
        "ScheduledMaintenanceStateTimeline",
        "scheduledMaintenanceId",
        "ScheduledMaintenance"
    ),
    declared!(
        "ScheduledMaintenancePublicNote",
        "scheduledMaintenanceId",
        "ScheduledMaintenance"
    ),
    declared!(
        "ScheduledMaintenanceInternalNote",
        "scheduledMaintenanceId",
        "ScheduledMaintenance"
    ),
    declared!(
        "ScheduledMaintenanceFeed",
        "scheduledMaintenanceId",
        "ScheduledMaintenance"
    ),
    declared!("WorkflowVariable", "workflowId", "Workflow"),
    declared!("WorkflowLog", "workflowId", "Workflow"),
    declared!("WorkflowVersion", "workflowId", "Workflow"),
    owner_table!("WorkflowOwnerTeam", "workflowId", "Workflow"),
    owner_table!("WorkflowOwnerUser", "workflowId", "Workflow"),
    owner_table!("RunbookOwnerTeam", "runbookId", "Runbook"),
    owner_table!("RunbookOwnerUser", "runbookId", "Runbook"),
    owner_table!("RunnerOwnerTeam", "runnerId", "Runner"),
    owner_table!("RunnerOwnerUser", "runnerId", "Runner"),
    owner_table!("TeamOwnerTeam", "ownedTeamId", "Team"),
    owner_table!("TeamOwnerUser", "ownedTeamId", "Team"),
    declared!("StatusPageSSO", "statusPageId", "StatusPage"),
    declared!("StatusPageOIDC", "statusPageId", "StatusPage"),
    declared!("StatusPageSCIM", "statusPageId", "StatusPage"),
    declared!("MonitorProbe", "monitorId", "Monitor"),
    owner_table!("MonitorOwnerTeam", "monitorId", "Monitor"),
    owner_table!("MonitorOwnerUser", "monitorId", "Monitor"),
    owner_table!(
        "ScheduledMaintenanceOwnerTeam",
        "scheduledMaintenanceId",
        "ScheduledMaintenance"
    ),
    owner_table!(
        "ScheduledMaintenanceOwnerUser",
        "scheduledMaintenanceId",
        "ScheduledMaintenance"
    ),
    owner_table!("StatusPageOwnerTeam", "statusPageId", "StatusPage"),
    owner_table!("StatusPageOwnerUser", "statusPageId", "StatusPage"),
    declared!("UserOnCallLog", "onCallDutyPolicyId", "OnCallDutyPolicy"),
    declared!(
        "UserOnCallLogTimeline",
        "onCallDutyPolicyId",
        "OnCallDutyPolicy"
    ),
    owner_table!(
        "ScheduledMaintenanceTemplateOwnerTeam",
        "scheduledMaintenanceTemplateId",
        "ScheduledMaintenanceTemplate"
    ),
    owner_table!(
        "ScheduledMaintenanceTemplateOwnerUser",
        "scheduledMaintenanceTemplateId",
        "ScheduledMaintenanceTemplate"
    ),
    owner_table!("MonitorGroupOwnerTeam", "monitorGroupId", "MonitorGroup"),
    owner_table!("MonitorGroupOwnerUser", "monitorGroupId", "MonitorGroup"),
    declared!("MonitorGroupResource", "monitorGroupId", "MonitorGroup"),
    declared!(
        "OnCallDutyPolicyScheduleLayer",
        "onCallDutyPolicyScheduleId",
        "OnCallDutyPolicySchedule"
    ),
    declared!(
        "OnCallDutyPolicyScheduleLayerUser",
        "onCallDutyPolicyScheduleId",
        "OnCallDutyPolicySchedule"
    ),
    owner_table!(
        "OnCallDutyPolicyScheduleOwnerTeam",
        "onCallDutyPolicyScheduleId",
        "OnCallDutyPolicySchedule"
    ),
    owner_table!(
        "OnCallDutyPolicyScheduleOwnerUser",
        "onCallDutyPolicyScheduleId",
        "OnCallDutyPolicySchedule"
    ),
    declared!(
        "OnCallDutyPolicyScheduleCalendarFeed",
        "onCallDutyPolicyScheduleId",
        "OnCallDutyPolicySchedule"
    ),
    declared!(
        "OnCallDutyPolicyFeed",
        "onCallDutyPolicyId",
        "OnCallDutyPolicy"
    ),
    owner_table!(
        "OnCallDutyPolicyOwnerTeam",
        "onCallDutyPolicyId",
        "OnCallDutyPolicy"
    ),
    owner_table!(
        "OnCallDutyPolicyOwnerUser",
        "onCallDutyPolicyId",
        "OnCallDutyPolicy"
    ),
    owner_table!(
        "IncomingCallPolicyOwnerTeam",
        "incomingCallPolicyId",
        "IncomingCallPolicy"
    ),
    owner_table!(
        "IncomingCallPolicyOwnerUser",
        "incomingCallPolicyId",
        "IncomingCallPolicy"
    ),
    declared!(
        "OnCallDutyPolicyEscalationRuleSchedule",
        "onCallDutyPolicyId",
        "OnCallDutyPolicy"
    ),
    owner_table!("ServiceOwnerTeam", "serviceId", "Service"),
    owner_table!("ServiceOwnerUser", "serviceId", "Service"),
    owner_table!("ProbeOwnerTeam", "probeId", "Probe"),
    owner_table!("ProbeOwnerUser", "probeId", "Probe"),
    owner_table!("AIAgentOwnerTeam", "aiAgentId", "AIAgent"),
    owner_table!("AIAgentOwnerUser", "aiAgentId", "AIAgent"),
    declared!("AIInsight", "telemetryServiceId", "Service"),
    declared!(
        "TelemetryException",
        "primaryEntityId",
        "Service",
        "Host",
        "DockerHost",
        "PodmanHost",
        "KubernetesCluster",
        "ServerlessFunction",
        "CloudResource",
        "RumApplication",
        "DatabaseServer"
    ),
    declared!("DashboardDomain", "dashboardId", "Dashboard"),
    declared!("DashboardPrivateUser", "dashboardId", "Dashboard"),
    declared!("DashboardPrivateUserSession", "dashboardId", "Dashboard"),
    declared!("DashboardSSO", "dashboardId", "Dashboard"),
    declared!("DashboardOIDC", "dashboardId", "Dashboard"),
    owner_table!("DashboardOwnerTeam", "dashboardId", "Dashboard"),
    owner_table!("DashboardOwnerUser", "dashboardId", "Dashboard"),
    declared!("MonitorTest", "monitorId", "Monitor"),
    declared!("IncidentVideoCall", "incidentId", "Incident"),
    declared!("AlertVideoCall", "alertId", "Alert"),
    declared!("MonitorFeed", "monitorId", "Monitor"),
    declared!(
        "KubernetesClusterFeed",
        "kubernetesClusterId",
        "KubernetesCluster"
    ),
    declared!("DockerHostFeed", "dockerHostId", "DockerHost"),
    declared!(
        "DockerSwarmClusterFeed",
        "dockerSwarmClusterId",
        "DockerSwarmCluster"
    ),
    declared!("CephClusterFeed", "cephClusterId", "CephCluster"),
    declared!("StorageArrayFeed", "storageArrayId", "StorageArray"),
    declared!("XcpNgPoolFeed", "xcpNgPoolId", "XcpNgPool"),
    declared!("PodmanHostFeed", "podmanHostId", "PodmanHost"),
    declared!("ProxmoxClusterFeed", "proxmoxClusterId", "ProxmoxCluster"),
    declared!("OpenStackCloudFeed", "openStackCloudId", "OpenStackCloud"),
    declared!("VMwareVCenterFeed", "vmwareVCenterId", "VMwareVCenter"),
    declared!("HostFeed", "hostId", "Host"),
    declared!("CloudResourceFeed", "cloudResourceId", "CloudResource"),
    declared!("ServiceFeed", "serviceId", "Service"),
    declared!("ServiceAINote", "serviceId", "Service"),
    declared!(
        "OnCallDutyPolicyTimeLog",
        "onCallDutyPolicyId",
        "OnCallDutyPolicy"
    ),
    declared!("StatusPageSCIMLog", "statusPageId", "StatusPage"),
    owner_table!(
        "KubernetesClusterOwnerTeam",
        "kubernetesClusterId",
        "KubernetesCluster"
    ),
    owner_table!(
        "KubernetesClusterOwnerUser",
        "kubernetesClusterId",
        "KubernetesCluster"
    ),
    owner_table!("NetworkDeviceOwnerTeam", "networkDeviceId", "NetworkDevice"),
    owner_table!("NetworkDeviceOwnerUser", "networkDeviceId", "NetworkDevice"),
    owner_table!("NetworkSiteOwnerTeam", "networkSiteId", "NetworkSite"),
    owner_table!("NetworkSiteOwnerUser", "networkSiteId", "NetworkSite"),
    declared!("NetworkSiteStatusTimeline", "siteId", "NetworkSite"),
    owner_table!("DockerHostOwnerTeam", "dockerHostId", "DockerHost"),
    owner_table!("DockerHostOwnerUser", "dockerHostId", "DockerHost"),
    owner_table!("PodmanHostOwnerTeam", "podmanHostId", "PodmanHost"),
    owner_table!("PodmanHostOwnerUser", "podmanHostId", "PodmanHost"),
    owner_table!(
        "ProxmoxClusterOwnerTeam",
        "proxmoxClusterId",
        "ProxmoxCluster"
    ),
    owner_table!(
        "OpenStackCloudOwnerTeam",
        "openStackCloudId",
        "OpenStackCloud"
    ),
    owner_table!(
        "DockerSwarmClusterOwnerTeam",
        "dockerSwarmClusterId",
        "DockerSwarmCluster"
    ),
    owner_table!(
        "ProxmoxClusterOwnerUser",
        "proxmoxClusterId",
        "ProxmoxCluster"
    ),
    owner_table!(
        "OpenStackCloudOwnerUser",
        "openStackCloudId",
        "OpenStackCloud"
    ),
    owner_table!(
        "DockerSwarmClusterOwnerUser",
        "dockerSwarmClusterId",
        "DockerSwarmCluster"
    ),
    owner_table!("IoTFleetOwnerTeam", "iotFleetId", "IoTFleet"),
    owner_table!("IoTFleetOwnerUser", "iotFleetId", "IoTFleet"),
    owner_table!("CephClusterOwnerTeam", "cephClusterId", "CephCluster"),
    owner_table!("CephClusterOwnerUser", "cephClusterId", "CephCluster"),
    owner_table!("StorageArrayOwnerTeam", "storageArrayId", "StorageArray"),
    owner_table!("StorageArrayOwnerUser", "storageArrayId", "StorageArray"),
    owner_table!("XcpNgPoolOwnerTeam", "xcpNgPoolId", "XcpNgPool"),
    owner_table!("XcpNgPoolOwnerUser", "xcpNgPoolId", "XcpNgPool"),
    owner_table!("VMwareVCenterOwnerTeam", "vmwareVCenterId", "VMwareVCenter"),
    owner_table!("VMwareVCenterOwnerUser", "vmwareVCenterId", "VMwareVCenter"),
    owner_table!("HostOwnerTeam", "hostId", "Host"),
    owner_table!("HostOwnerUser", "hostId", "Host"),
    owner_table!(
        "ServerlessFunctionOwnerTeam",
        "serverlessFunctionId",
        "ServerlessFunction"
    ),
    owner_table!(
        "ServerlessFunctionOwnerUser",
        "serverlessFunctionId",
        "ServerlessFunction"
    ),
    owner_table!("CloudResourceOwnerTeam", "cloudResourceId", "CloudResource"),
    owner_table!("CloudResourceOwnerUser", "cloudResourceId", "CloudResource"),
    declared!(
        "DatabaseServerEndpoint",
        "databaseServerId",
        "DatabaseServer"
    ),
    declared!("DatabaseServerFeed", "databaseServerId", "DatabaseServer"),
    owner_table!(
        "DatabaseServerOwnerTeam",
        "databaseServerId",
        "DatabaseServer"
    ),
    owner_table!(
        "DatabaseServerOwnerUser",
        "databaseServerId",
        "DatabaseServer"
    ),
    owner_table!("MessageQueueOwnerTeam", "messageQueueId", "MessageQueue"),
    owner_table!("MessageQueueOwnerUser", "messageQueueId", "MessageQueue"),
    owner_table!(
        "RumApplicationOwnerTeam",
        "rumApplicationId",
        "RumApplication"
    ),
    owner_table!(
        "RumApplicationOwnerUser",
        "rumApplicationId",
        "RumApplication"
    ),
];

/// The record `table_name`'s rows take their owners from (`OwnedScopePermission.getOwnedThrough`);
/// `None` for a model that takes them from no other.
pub fn owned_through(table_name: &str) -> Option<&'static OwnedThrough> {
    OWNED_THROUGH
        .iter()
        .find(|model| model.table_name == table_name)
}

/// Whether a model's records have owners for the Owned scope to narrow by
/// (`OwnedScopePermission.hasOwners`): an operational resource, a kind with owner tables, or a
/// model declared to take its owners from one. An owner table does not count: who owns a record
/// is read through the record.
pub fn has_owners(table: &PgTableDescriptor) -> bool {
    table.is_operational_resource
        || OwnerTableRegistry::has_owner_tables(table.table_name)
        || owned_through(table.table_name).is_some_and(|model| !model.is_owner_table)
}

/// Whether the Owned scope leaves reads of a model alone (`OwnedScopePermission.leavesReadsAlone`):
/// a kind other records are set up with - a probe, a template, an on-call schedule - or a model
/// that takes its owners only from such kinds. Whoever may read it reads all of it.
pub fn leaves_reads_alone(table_name: &str) -> bool {
    let leaves_alone = |kind: &str| {
        OwnerTableRegistry::get(kind).is_some_and(|entry| entry.owned_scope_leaves_reads)
    };
    match owned_through(table_name) {
        Some(model) => {
            !model.parents.is_empty() && model.parents.iter().all(|kind| leaves_alone(kind))
        }
        None => leaves_alone(table_name),
    }
}

/// Whether a grant scoped to Owned narrows `op` on a model's records
/// (`OwnedScopePermission.narrowsRecords`), or reaches every one of them:
///
/// - a create of a record whose creator becomes one of its owners, or that names the record it
///   takes its owners from;
/// - a read, a change or a delete of a model whose records have owners (`has_owners`), or a change
///   or a delete of an owner table's rows - except a read of a model the scope leaves reads of
///   alone.
pub fn narrows_records(table: &PgTableDescriptor, op: DatabaseRequestType) -> bool {
    let owned_through = owned_through(table.table_name);
    if op == DatabaseRequestType::Create {
        return OwnerTableRegistry::has_owner_tables(table.table_name) || owned_through.is_some();
    }
    let is_owner_table_write = matches!(
        op,
        DatabaseRequestType::Update | DatabaseRequestType::Delete
    ) && owned_through.is_some_and(|model| model.is_owner_table);
    if !has_owners(table) && !is_owner_table_write {
        return false;
    }
    !(op == DatabaseRequestType::Read && leaves_reads_alone(table.table_name))
}

/// A table whose rows take their owners from a kind's records, and the operations on it the
/// Owned scope narrows (`TableOwnedThrough`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableOwnedThrough {
    /// `"Monitor"`, `"MonitorOwnerUser"`, `"MonitorProbe"`.
    pub table_name: &'static str,
    /// The column a row names the record by: `"_id"` for the kind itself.
    pub key: &'static str,
    /// The operations on it the record's owners decide.
    pub operations: Vec<DatabaseRequestType>,
}

impl TableOwnedThrough {
    /// As the record-ownership route answers it (`RecordOwnershipTable`).
    pub fn to_json(&self) -> Value {
        json!({
            "tableName": self.table_name,
            "key": self.key,
            "operations": self.operations.iter().map(|op| op.verb()).collect::<Vec<_>>(),
        })
    }
}

/// The tables a kind's records hand their owners to (`OwnedScopePermission.getTablesOwnedThrough`):
/// the kind's own table first, by `_id`, with the reads, changes and deletes the Owned scope
/// narrows of it; then every model that takes its owners from it - its owner tables, and every
/// model declaring it its parent - by the column naming the record, with the operations the
/// scope narrows of each.
pub fn tables_owned_through(table: &PgTableDescriptor) -> Vec<TableOwnedThrough> {
    let narrowed = |table: &PgTableDescriptor, operations: &[DatabaseRequestType]| {
        operations
            .iter()
            .copied()
            .filter(|op| narrows_records(table, *op))
            .collect::<Vec<_>>()
    };
    let mut tables = vec![TableOwnedThrough {
        table_name: table.table_name,
        key: "_id",
        operations: narrowed(
            table,
            &[
                DatabaseRequestType::Read,
                DatabaseRequestType::Update,
                DatabaseRequestType::Delete,
            ],
        ),
    }];
    let owned_through = OWNED_THROUGH
        .iter()
        .filter(|model| {
            model.table_name != table.table_name && model.parents.contains(&table.table_name)
        })
        .filter_map(|model| Some((model, find_table(model.table_name)?)));
    for (model, model_table) in owned_through {
        tables.push(TableOwnedThrough {
            table_name: model_table.table_name,
            key: model.key,
            operations: narrowed(
                model_table,
                &[
                    DatabaseRequestType::Create,
                    DatabaseRequestType::Read,
                    DatabaseRequestType::Update,
                    DatabaseRequestType::Delete,
                ],
            ),
        });
    }
    tables
}

/// The teams of the caller's grants scoped to Owned (`OwnedScopePermission.getTeamIdsOfOwnedRows`),
/// each once, in the order the grants name them: the teams whose records those grants reach. None
/// for the server itself or a master admin, whom the scope does not narrow. A grant of a role no
/// scope applies to, or one no team gives, names none; nor does a block.
pub fn team_ids_of_owned_rows(props: &InteractionProps) -> Vec<String> {
    if props.is_root || props.is_master_admin {
        return Vec::new();
    }
    let Some(access) = props
        .tenant_id
        .as_deref()
        .and_then(|tenant_id| props.tenant_access(tenant_id))
    else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut team_ids = Vec::new();
    for row in &access.permissions {
        if row.permission.is_empty() || !row.is_owned_scoped() {
            continue;
        }
        let Some(team_id) = row.team_id.as_deref().filter(|team_id| !team_id.is_empty()) else {
            continue;
        };
        if seen.insert(team_id.to_lowercase()) {
            team_ids.push(team_id.to_string());
        }
    }
    team_ids
}

/// Of one record, whether the caller owns it themselves, and which of the teams their grants
/// scoped to Owned are given on own it (`RecordOwners`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordOwners {
    /// Whether the caller is one of the record's owners.
    pub is_owned_by_caller: bool,
    /// Of the teams asked about, the ones that own the record, in lower case.
    pub team_ids: Vec<String>,
}

/// JavaScript's `trim()`.
fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c == '\u{feff}' || (c != '\u{85}' && c.is_whitespace()))
}

/// `ObjectID.isValidUUID`.
fn is_valid_uuid(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// A key column's value on a row read back, in lower case.
fn id_of(row: &Map<String, Value>, column: &str) -> Option<String> {
    row.get(column)
        .and_then(|value| crate::query::extract_uuid(value).ok())
        .map(|id| id.to_string())
}

impl PgService {
    /// Of `resource_ids` of `table`'s kind, whether the caller owns each, and which of `team_ids`
    /// own it (`OwnedScopePermission.getOwnersOf`), by the ids in lower case. Read in the
    /// request's project, from the kind's owner tables as the server reads them: the caller's own
    /// rows only for a person, and the teams' only of `team_ids` - the teams of the caller's
    /// grants scoped to Owned (`team_ids_of_owned_rows`), never every team they are on. Each id
    /// that is a valid one starts owned by nobody; nothing is answered for a kind without owner
    /// tables.
    pub async fn owners_of(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
        team_ids: &[String],
        resource_ids: &[String],
    ) -> Result<HashMap<String, RecordOwners>, DbError> {
        let mut owners: HashMap<String, RecordOwners> = HashMap::new();
        let Some((entry, owner_users, owner_teams)) = OwnerTableRegistry::get(table.table_name)
            .and_then(|entry| {
                Some((
                    entry,
                    find_table(entry.owner_user_table)?,
                    find_table(entry.owner_team_table)?,
                ))
            })
        else {
            return Ok(owners);
        };
        let mut ids: Vec<String> = Vec::new();
        for id in resource_ids {
            let id = js_trim(id).to_lowercase();
            if is_valid_uuid(&id) && !ids.contains(&id) {
                ids.push(id);
            }
        }
        if ids.is_empty() {
            return Ok(owners);
        }
        for id in &ids {
            owners.insert(id.clone(), RecordOwners::default());
        }

        let fk = entry.fk_column;
        let mut kept_to = Map::new();
        if let Some(tenant_id) = props.normalized_tenant_id() {
            kept_to.insert("projectId".to_string(), json!(tenant_id));
        }
        kept_to.insert(fk.to_string(), json!({ "_type": "Includes", "value": ids }));

        if let Some(user_id) = props.user_id.as_deref() {
            let mut query = kept_to.clone();
            query.insert("userId".to_string(), json!(user_id));
            let mut select = Map::new();
            select.insert(fk.to_string(), Value::Bool(true));
            let rows = self
                .find_by(
                    owner_users,
                    query,
                    Some(&select),
                    None,
                    0,
                    LIMIT_MAX,
                    &InteractionProps::root(),
                    false,
                )
                .await?;
            let owned: HashSet<String> =
                rows.rows.iter().filter_map(|row| id_of(row, fk)).collect();
            for (id, known) in owners.iter_mut() {
                known.is_owned_by_caller = owned.contains(id);
            }
        }

        if !team_ids.is_empty() {
            let mut query = kept_to;
            query.insert(
                "teamId".to_string(),
                json!({ "_type": "Includes", "value": team_ids }),
            );
            let mut select = Map::new();
            select.insert(fk.to_string(), Value::Bool(true));
            select.insert("teamId".to_string(), Value::Bool(true));
            let rows = self
                .find_by(
                    owner_teams,
                    query,
                    Some(&select),
                    None,
                    0,
                    LIMIT_MAX,
                    &InteractionProps::root(),
                    false,
                )
                .await?;
            let named = rows
                .rows
                .iter()
                .filter_map(|row| Some((id_of(row, fk)?, id_of(row, "teamId")?)));
            for (id, team_id) in named {
                // Each team once for a record, in the order its rows are read.
                if let Some(known) = owners
                    .get_mut(&id)
                    .filter(|known| !known.team_ids.contains(&team_id))
                {
                    known.team_ids.push(team_id);
                }
            }
        }

        Ok(owners)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::props::{PermissionScope, UserPermission, UserTenantAccessPermission, UserType};
    use crate::service::{InMemoryPgExecutor, PgServiceConfig};
    use std::sync::Arc;

    const PROJECT: &str = "b1000000-0000-4000-8000-000000000001";
    const OTHER_PROJECT: &str = "b1000000-0000-4000-8000-000000000002";
    const CALLER: &str = "a1000000-0000-4000-8000-000000000001";
    const SOMEONE_ELSE: &str = "a1000000-0000-4000-8000-000000000002";
    const MONITOR: &str = "a7000000-0000-4000-8000-000000000001";
    const OTHER_MONITOR: &str = "a7000000-0000-4000-8000-000000000002";
    const TEAM: &str = "d1000000-0000-4000-8000-000000000001";
    const OTHER_TEAM: &str = "d1000000-0000-4000-8000-000000000002";

    fn team_row(permission: &str, scope: PermissionScope, team_id: Option<&str>) -> UserPermission {
        let mut row = UserPermission::allow(permission).with_scope(scope);
        row.team_id = team_id.map(str::to_string);
        row
    }

    fn caller_with(rows: Vec<UserPermission>) -> InteractionProps {
        let mut props = InteractionProps::public();
        props.user_type = UserType::User;
        props.user_id = Some(CALLER.to_string());
        props.tenant_id = Some(PROJECT.to_string());
        props.user_tenant_access_permission.insert(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: rows,
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    #[test]
    fn only_the_teams_of_grants_scoped_to_owned_are_named_each_once() {
        let mut blocked = team_row("DeleteProjectMonitor", PermissionScope::Owned, Some("d3"));
        blocked.is_block_permission = true;
        let props = caller_with(vec![
            team_row("MonitorViewer", PermissionScope::Owned, Some("D1")),
            team_row("MonitorMember", PermissionScope::Owned, Some("d1")),
            team_row("ProjectAdmin", PermissionScope::Owned, Some("d2")),
            blocked,
            team_row("MonitorViewer", PermissionScope::All, Some("d4")),
            team_row("MonitorViewer", PermissionScope::Labels, Some("d5")),
            team_row("MonitorViewer", PermissionScope::Owned, None),
            team_row("MonitorViewer", PermissionScope::Owned, Some("")),
            team_row("", PermissionScope::Owned, Some("d6")),
            team_row("MonitorViewer", PermissionScope::Owned, Some("d7")),
        ]);
        assert_eq!(team_ids_of_owned_rows(&props), vec!["D1", "d7"]);

        let mut master_admin = props.clone();
        master_admin.is_master_admin = true;
        assert!(team_ids_of_owned_rows(&master_admin).is_empty());
        let mut root = props.clone();
        root.is_root = true;
        assert!(team_ids_of_owned_rows(&root).is_empty());
        let mut unscoped = props.clone();
        unscoped.tenant_id = None;
        assert!(team_ids_of_owned_rows(&unscoped).is_empty());
        let mut elsewhere = props;
        elsewhere.tenant_id = Some(OTHER_PROJECT.to_string());
        assert!(team_ids_of_owned_rows(&elsewhere).is_empty());
    }

    fn row(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn service_with_owners() -> PgService {
        let exec = Arc::new(InMemoryPgExecutor::new());
        for (id, monitor, user, project) in [
            (
                "a5000000-0000-4000-8000-000000000001",
                MONITOR,
                CALLER,
                PROJECT,
            ),
            (
                "a5000000-0000-4000-8000-000000000002",
                OTHER_MONITOR,
                SOMEONE_ELSE,
                PROJECT,
            ),
            (
                "a5000000-0000-4000-8000-000000000003",
                OTHER_MONITOR,
                CALLER,
                OTHER_PROJECT,
            ),
        ] {
            exec.seed_row(
                "MonitorOwnerUser",
                row(json!({ "_id": id, "projectId": project, "monitorId": monitor, "userId": user })),
            );
        }
        for (id, monitor, team) in [
            ("a6000000-0000-4000-8000-000000000001", MONITOR, TEAM),
            ("a6000000-0000-4000-8000-000000000002", MONITOR, OTHER_TEAM),
            (
                "a6000000-0000-4000-8000-000000000003",
                OTHER_MONITOR,
                OTHER_TEAM,
            ),
            // The same team given on the same monitor twice.
            ("a6000000-0000-4000-8000-000000000004", MONITOR, TEAM),
        ] {
            exec.seed_row(
                "MonitorOwnerTeam",
                row(json!({ "_id": id, "projectId": PROJECT, "monitorId": monitor, "teamId": team })),
            );
        }
        PgService::new(exec, PgServiceConfig::default())
    }

    #[tokio::test]
    async fn owners_are_the_callers_own_and_the_teams_asked_about(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let service = service_with_owners();
        let monitor = find_table("Monitor").ok_or("Monitor")?;
        let props = caller_with(Vec::new());
        let owners = service
            .owners_of(
                monitor,
                &props,
                &[TEAM.to_uppercase()],
                &[
                    format!(" {} ", MONITOR.to_uppercase()),
                    MONITOR.to_string(),
                    OTHER_MONITOR.to_string(),
                    "not-an-id".to_string(),
                ],
            )
            .await?;
        // A team given on a record twice is named once.
        assert_eq!(
            owners,
            HashMap::from([
                (
                    MONITOR.to_string(),
                    RecordOwners {
                        is_owned_by_caller: true,
                        team_ids: vec![TEAM.to_string()],
                    },
                ),
                (OTHER_MONITOR.to_string(), RecordOwners::default()),
            ])
        );

        // A request in no project reads the owners in every project: Node's lookup leaves out
        // a project it does not have (`findOwnerRows`).
        let mut anywhere = props.clone();
        anywhere.tenant_id = None;
        let owners = service
            .owners_of(monitor, &anywhere, &[], &[OTHER_MONITOR.to_string()])
            .await?;
        assert_eq!(
            owners,
            HashMap::from([(
                OTHER_MONITOR.to_string(),
                RecordOwners {
                    is_owned_by_caller: true,
                    team_ids: Vec::new(),
                },
            )])
        );

        // No one asks as a person: no record is the caller's own. No team asked about: none
        // is named.
        let mut key = props.clone();
        key.user_id = None;
        let owners = service
            .owners_of(monitor, &key, &[], &[MONITOR.to_string()])
            .await?;
        assert_eq!(
            owners,
            HashMap::from([(MONITOR.to_string(), RecordOwners::default())])
        );

        // Nothing asked about, or nothing valid: nothing answered.
        assert!(service
            .owners_of(monitor, &props, &[], &[])
            .await?
            .is_empty());
        assert!(service
            .owners_of(monitor, &props, &[], &["  ".to_string()])
            .await?
            .is_empty());

        // A kind with no owner tables has no owners to answer.
        let label = find_table("Label").ok_or("Label")?;
        assert!(service
            .owners_of(label, &props, &[TEAM.to_string()], &[MONITOR.to_string()])
            .await?
            .is_empty());
        Ok(())
    }
}
