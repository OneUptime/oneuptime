//! Owner table registry, link table relations, and billing plan gate registries.

use crate::props::{DatabaseRequestType, PlanType};
use std::collections::HashMap;

/// Resource owner-table mapping matching `OwnerTableRegistry.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnerTableEntry {
    /// Resource table name (e.g. `"Incident"`).
    pub table_name: &'static str,
    /// Table storing user owner rows (e.g. `"IncidentOwnerUser"`).
    pub owner_user_table: &'static str,
    /// Table storing team owner rows (e.g. `"IncidentOwnerTeam"`).
    pub owner_team_table: &'static str,
    /// Foreign-key column in both owner tables pointing back to the resource (e.g. `"incidentId"`).
    pub fk_column: &'static str,
    /// When `true`, `Owned` scope narrows Update/Delete but leaves Read open (pickers/schedules/probes/teams).
    pub owned_scope_leaves_reads: bool,
    /// Whether telemetry rows can name this resource via polymorphic `serviceId`.
    pub can_own_telemetry: bool,
}

macro_rules! owner_entry {
    ($t:expr, $u:expr, $tm:expr, $fk:expr, $leaves_reads:expr, $telem:expr) => {
        OwnerTableEntry {
            table_name: $t,
            owner_user_table: $u,
            owner_team_table: $tm,
            fk_column: $fk,
            owned_scope_leaves_reads: $leaves_reads,
            can_own_telemetry: $telem,
        }
    };
}

/// Complete registry of all 42 resource tables with dedicated user & team owner tables.
#[derive(Debug, Clone, Copy)]
pub struct OwnerTableRegistry;

impl OwnerTableRegistry {
    /// All 42 registered owner-table entries.
    pub const ALL: &'static [OwnerTableEntry] = &[
        owner_entry!(
            "Monitor",
            "MonitorOwnerUser",
            "MonitorOwnerTeam",
            "monitorId",
            false,
            true
        ),
        owner_entry!(
            "Incident",
            "IncidentOwnerUser",
            "IncidentOwnerTeam",
            "incidentId",
            false,
            false
        ),
        owner_entry!(
            "Alert",
            "AlertOwnerUser",
            "AlertOwnerTeam",
            "alertId",
            false,
            false
        ),
        owner_entry!(
            "StatusPage",
            "StatusPageOwnerUser",
            "StatusPageOwnerTeam",
            "statusPageId",
            false,
            false
        ),
        owner_entry!(
            "Dashboard",
            "DashboardOwnerUser",
            "DashboardOwnerTeam",
            "dashboardId",
            false,
            false
        ),
        owner_entry!(
            "OnCallDutyPolicy",
            "OnCallDutyPolicyOwnerUser",
            "OnCallDutyPolicyOwnerTeam",
            "onCallDutyPolicyId",
            false,
            false
        ),
        owner_entry!(
            "Runbook",
            "RunbookOwnerUser",
            "RunbookOwnerTeam",
            "runbookId",
            false,
            false
        ),
        owner_entry!(
            "ServiceLevelObjective",
            "ServiceLevelObjectiveOwnerUser",
            "ServiceLevelObjectiveOwnerTeam",
            "serviceLevelObjectiveId",
            false,
            false
        ),
        owner_entry!(
            "ScheduledMaintenance",
            "ScheduledMaintenanceOwnerUser",
            "ScheduledMaintenanceOwnerTeam",
            "scheduledMaintenanceId",
            false,
            false
        ),
        owner_entry!(
            "Service",
            "ServiceOwnerUser",
            "ServiceOwnerTeam",
            "serviceId",
            false,
            true
        ),
        owner_entry!(
            "Host",
            "HostOwnerUser",
            "HostOwnerTeam",
            "hostId",
            false,
            true
        ),
        owner_entry!(
            "DockerHost",
            "DockerHostOwnerUser",
            "DockerHostOwnerTeam",
            "dockerHostId",
            false,
            true
        ),
        owner_entry!(
            "PodmanHost",
            "PodmanHostOwnerUser",
            "PodmanHostOwnerTeam",
            "podmanHostId",
            false,
            true
        ),
        owner_entry!(
            "KubernetesCluster",
            "KubernetesClusterOwnerUser",
            "KubernetesClusterOwnerTeam",
            "kubernetesClusterId",
            false,
            true
        ),
        owner_entry!(
            "ServerlessFunction",
            "ServerlessFunctionOwnerUser",
            "ServerlessFunctionOwnerTeam",
            "serverlessFunctionId",
            false,
            true
        ),
        owner_entry!(
            "CloudResource",
            "CloudResourceOwnerUser",
            "CloudResourceOwnerTeam",
            "cloudResourceId",
            false,
            true
        ),
        owner_entry!(
            "DataStore",
            "DataStoreOwnerUser",
            "DataStoreOwnerTeam",
            "dataStoreId",
            false,
            false
        ),
        owner_entry!(
            "DataAsset",
            "DataAssetOwnerUser",
            "DataAssetOwnerTeam",
            "dataAssetId",
            false,
            false
        ),
        owner_entry!(
            "DataPipeline",
            "DataPipelineOwnerUser",
            "DataPipelineOwnerTeam",
            "dataPipelineId",
            false,
            false
        ),
        owner_entry!(
            "RumApplication",
            "RumApplicationOwnerUser",
            "RumApplicationOwnerTeam",
            "rumApplicationId",
            false,
            true
        ),
        owner_entry!(
            "ProxmoxCluster",
            "ProxmoxClusterOwnerUser",
            "ProxmoxClusterOwnerTeam",
            "proxmoxClusterId",
            false,
            true
        ),
        owner_entry!(
            "OpenStackCloud",
            "OpenStackCloudOwnerUser",
            "OpenStackCloudOwnerTeam",
            "openStackCloudId",
            false,
            true
        ),
        owner_entry!(
            "CephCluster",
            "CephClusterOwnerUser",
            "CephClusterOwnerTeam",
            "cephClusterId",
            false,
            true
        ),
        owner_entry!(
            "StorageArray",
            "StorageArrayOwnerUser",
            "StorageArrayOwnerTeam",
            "storageArrayId",
            false,
            true
        ),
        owner_entry!(
            "DockerSwarmCluster",
            "DockerSwarmClusterOwnerUser",
            "DockerSwarmClusterOwnerTeam",
            "dockerSwarmClusterId",
            false,
            true
        ),
        owner_entry!(
            "VMwareVCenter",
            "VMwareVCenterOwnerUser",
            "VMwareVCenterOwnerTeam",
            "vmwareVCenterId",
            false,
            true
        ),
        owner_entry!(
            "XcpNgPool",
            "XcpNgPoolOwnerUser",
            "XcpNgPoolOwnerTeam",
            "xcpNgPoolId",
            false,
            true
        ),
        owner_entry!(
            "DatabaseServer",
            "DatabaseServerOwnerUser",
            "DatabaseServerOwnerTeam",
            "databaseServerId",
            false,
            true
        ),
        owner_entry!(
            "MessageQueue",
            "MessageQueueOwnerUser",
            "MessageQueueOwnerTeam",
            "messageQueueId",
            false,
            false
        ),
        owner_entry!(
            "IoTFleet",
            "IoTFleetOwnerUser",
            "IoTFleetOwnerTeam",
            "iotFleetId",
            false,
            true
        ),
        owner_entry!(
            "NetworkDevice",
            "NetworkDeviceOwnerUser",
            "NetworkDeviceOwnerTeam",
            "networkDeviceId",
            false,
            true
        ),
        owner_entry!(
            "Workflow",
            "WorkflowOwnerUser",
            "WorkflowOwnerTeam",
            "workflowId",
            false,
            false
        ),
        owner_entry!(
            "AlertEpisode",
            "AlertEpisodeOwnerUser",
            "AlertEpisodeOwnerTeam",
            "alertEpisodeId",
            false,
            false
        ),
        owner_entry!(
            "IncidentEpisode",
            "IncidentEpisodeOwnerUser",
            "IncidentEpisodeOwnerTeam",
            "incidentEpisodeId",
            false,
            false
        ),
        owner_entry!(
            "MonitorGroup",
            "MonitorGroupOwnerUser",
            "MonitorGroupOwnerTeam",
            "monitorGroupId",
            false,
            false
        ),
        owner_entry!(
            "IncomingCallPolicy",
            "IncomingCallPolicyOwnerUser",
            "IncomingCallPolicyOwnerTeam",
            "incomingCallPolicyId",
            false,
            false
        ),
        owner_entry!(
            "OnCallDutyPolicySchedule",
            "OnCallDutyPolicyScheduleOwnerUser",
            "OnCallDutyPolicyScheduleOwnerTeam",
            "onCallDutyPolicyScheduleId",
            true,
            false
        ),
        owner_entry!(
            "IncidentTemplate",
            "IncidentTemplateOwnerUser",
            "IncidentTemplateOwnerTeam",
            "incidentTemplateId",
            true,
            false
        ),
        owner_entry!(
            "ScheduledMaintenanceTemplate",
            "ScheduledMaintenanceTemplateOwnerUser",
            "ScheduledMaintenanceTemplateOwnerTeam",
            "scheduledMaintenanceTemplateId",
            true,
            false
        ),
        owner_entry!(
            "Probe",
            "ProbeOwnerUser",
            "ProbeOwnerTeam",
            "probeId",
            true,
            false
        ),
        owner_entry!(
            "NetworkSite",
            "NetworkSiteOwnerUser",
            "NetworkSiteOwnerTeam",
            "networkSiteId",
            true,
            false
        ),
        owner_entry!(
            "Runner",
            "RunnerOwnerUser",
            "RunnerOwnerTeam",
            "runnerId",
            true,
            false
        ),
        owner_entry!(
            "AIAgent",
            "AIAgentOwnerUser",
            "AIAgentOwnerTeam",
            "aiAgentId",
            true,
            false
        ),
        owner_entry!(
            "Team",
            "TeamOwnerUser",
            "TeamOwnerTeam",
            "ownedTeamId",
            true,
            false
        ),
    ];

    /// Looks up owner tables for `table_name`.
    pub fn get(table_name: &str) -> Option<OwnerTableEntry> {
        Self::ALL
            .iter()
            .copied()
            .find(|e| e.table_name == table_name)
    }

    /// The kind of record whose owners `owner_user_table` names.
    pub fn owned_in(owner_user_table: &str) -> Option<OwnerTableEntry> {
        Self::ALL
            .iter()
            .copied()
            .find(|e| e.owner_user_table == owner_user_table)
    }

    /// Returns `true` if `table_name` has dedicated user/team owner tables.
    pub fn has_owner_tables(table_name: &str) -> bool {
        Self::get(table_name).is_some()
    }
}

/// Link-table relation for `LinkedTo` queries (e.g. `Team.members -> TeamMember(teamId, userId)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkTableRelation {
    /// Model table queried (e.g. `"Team"`).
    pub table_name: &'static str,
    /// Logical relation name passed inside `LinkedTo.relations` (e.g. `"members"`).
    pub relation: &'static str,
    /// Link table name (e.g. `"TeamMember"`).
    pub link_table: &'static str,
    /// Column on `link_table` referencing the queried table's `_id`.
    pub record_column: &'static str,
    /// Column on `link_table` referencing the linked entity's `_id`.
    pub linked_column: &'static str,
}

/// All registered link-table relations matching `LinkedToLinkTables.ts`.
pub const LINK_TABLE_RELATIONS: &[LinkTableRelation] = &[LinkTableRelation {
    table_name: "Team",
    relation: "members",
    link_table: "TeamMember",
    record_column: "teamId",
    linked_column: "userId",
}];

/// Looks up a `LinkTableRelation` for `(table_name, relation)`.
pub fn find_link_table_relation(table_name: &str, relation: &str) -> Option<LinkTableRelation> {
    LINK_TABLE_RELATIONS
        .iter()
        .copied()
        .find(|entry| entry.table_name == table_name && entry.relation == relation)
}

/// Table-level billing plan requirements per CRUD operation (`@TableBillingAccessControl`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BillingPlanGate {
    /// Minimum plan to create records (`None` or `Free` = open to all plans).
    pub create: Option<PlanType>,
    /// Minimum plan to read records.
    pub read: Option<PlanType>,
    /// Minimum plan to update records.
    pub update: Option<PlanType>,
    /// Minimum plan to delete records.
    pub delete: Option<PlanType>,
}

impl BillingPlanGate {
    /// Returns the required plan for `op`, or `None` if met by every plan (`None` or `Free`).
    pub const fn required_for(&self, op: DatabaseRequestType) -> Option<PlanType> {
        let plan = match op {
            DatabaseRequestType::Create => self.create,
            DatabaseRequestType::Read => self.read,
            DatabaseRequestType::Update => self.update,
            DatabaseRequestType::Delete => self.delete,
        };
        match plan {
            None | Some(PlanType::Free) => None,
            other => other,
        }
    }
}

/// Column-level billing plan requirements (`@ColumnBillingAccessControl`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ColumnBillingPlanGate {
    /// Minimum plan to set this column on create (`None` or `Free` = open to all plans).
    pub create: Option<PlanType>,
    /// Minimum plan to read this column.
    pub read: Option<PlanType>,
    /// Minimum plan to update this column.
    pub update: Option<PlanType>,
}

impl ColumnBillingPlanGate {
    /// Returns the required plan for `op`, or `None` if met by every plan (`None` or `Free`).
    pub const fn required_for(&self, op: DatabaseRequestType) -> Option<PlanType> {
        let plan = match op {
            DatabaseRequestType::Create => self.create,
            DatabaseRequestType::Read => self.read,
            DatabaseRequestType::Update => self.update,
            DatabaseRequestType::Delete => None,
        };
        match plan {
            None | Some(PlanType::Free) => None,
            other => other,
        }
    }
}

/// Downgrade-leftover policy for a plan-gated table (`PlanGatedTable.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TableBillingLeftoverPolicy {
    /// Whether a project below the table's read plan may still read existing records.
    pub readable_below_plan: bool,
    /// Whether deleting records stays gated below the table's delete plan.
    pub delete_stays_gated: bool,
}

pub(super) const F: Option<PlanType> = Some(PlanType::Free);
pub(super) const G: Option<PlanType> = Some(PlanType::Growth);
pub(super) const S: Option<PlanType> = Some(PlanType::Scale);
pub(super) const E: Option<PlanType> = Some(PlanType::Enterprise);

pub(super) const fn tbl_gate(
    table: &'static str,
    create: Option<PlanType>,
    read: Option<PlanType>,
    update: Option<PlanType>,
    delete: Option<PlanType>,
    readable_below_plan: bool,
    delete_stays_gated: bool,
) -> (&'static str, BillingPlanGate, TableBillingLeftoverPolicy) {
    (
        table,
        BillingPlanGate {
            create,
            read,
            update,
            delete,
        },
        TableBillingLeftoverPolicy {
            readable_below_plan,
            delete_stays_gated,
        },
    )
}

pub(super) const fn col_gate(
    table: &'static str,
    column: &'static str,
    create: Option<PlanType>,
    read: Option<PlanType>,
    update: Option<PlanType>,
) -> (&'static str, &'static str, ColumnBillingPlanGate) {
    (
        table,
        column,
        ColumnBillingPlanGate {
            create,
            read,
            update,
        },
    )
}

/// All PostgreSQL table billing gates from `rust/schema-ir/`.
pub const SCHEMA_TABLE_BILLING_GATES: &[(&str, BillingPlanGate, TableBillingLeftoverPolicy)] = &[
    tbl_gate("AIAgent", G, F, G, F, false, false),
    tbl_gate("AIAgentOwnerTeam", G, F, G, F, false, false),
    tbl_gate("AIAgentOwnerUser", G, F, G, F, false, false),
    tbl_gate("AIAgentTaskPullRequest", G, G, G, G, false, false),
    tbl_gate("AIConversation", G, F, G, F, false, false),
    tbl_gate("AIConversationMessage", G, F, G, F, false, false),
    tbl_gate("AIInsight", G, F, G, F, false, false),
    tbl_gate("AIRun", G, F, G, F, false, false),
    tbl_gate("AIRunEvent", G, F, G, F, false, false),
    tbl_gate("AlertCustomField", G, G, G, G, false, false),
    tbl_gate("AlertNoteTemplate", G, G, G, G, false, false),
    tbl_gate("AlertSeverity", G, F, G, G, false, false),
    tbl_gate("AlertState", G, F, G, F, false, false),
    tbl_gate("ApiKey", G, G, G, G, true, false),
    tbl_gate("ApiKeyCustomRole", S, F, S, F, false, false),
    tbl_gate("ApiKeyPermission", G, G, G, G, true, true),
    tbl_gate("AuditLogExport", E, E, E, E, true, false),
    tbl_gate("CloudAccount", F, F, F, F, false, false),
    tbl_gate("CloudBudget", F, F, F, F, false, false),
    tbl_gate("CloudCommitment", F, F, F, F, false, false),
    tbl_gate("CloudConnection", F, F, F, F, false, false),
    tbl_gate("CloudCostGroup", F, F, F, F, false, false),
    tbl_gate("CloudCostLineItem", F, F, F, F, false, false),
    tbl_gate("CloudCostRecommendation", F, F, F, F, false, false),
    tbl_gate("CloudCostReport", F, F, F, F, false, false),
    tbl_gate("CloudCostSetting", F, F, F, F, false, false),
    tbl_gate("CloudCostView", F, F, F, F, false, false),
    tbl_gate("CloudOffHoursSchedule", F, F, F, F, false, false),
    tbl_gate("CloudRequiredTag", F, F, F, F, false, false),
    tbl_gate("CloudSavingsAction", F, F, F, F, false, false),
    tbl_gate("CloudTagCoverageDay", F, F, F, F, false, false),
    tbl_gate("CloudTagFinding", F, F, F, F, false, false),
    tbl_gate("CloudTagSetting", F, F, F, F, false, false),
    tbl_gate("CodeRepository", G, G, G, G, false, false),
    tbl_gate("CustomRole", S, F, S, F, false, false),
    tbl_gate("CustomRolePermission", S, F, S, F, false, false),
    tbl_gate("DashboardOIDC", S, S, S, S, true, false),
    tbl_gate("DashboardPrivateUser", G, G, G, G, false, false),
    tbl_gate("DashboardPrivateUserSession", G, G, G, G, false, false),
    tbl_gate("DashboardSSO", S, S, S, S, true, false),
    tbl_gate("DataAsset", F, F, F, F, false, false),
    tbl_gate("DataBiConnection", F, F, F, F, false, false),
    tbl_gate("DataCheck", F, F, F, F, false, false),
    tbl_gate("DataDashboard", F, F, F, F, false, false),
    tbl_gate("DataIssueReport", F, F, F, F, false, false),
    tbl_gate("DataObservabilitySetting", F, F, F, F, false, false),
    tbl_gate("DataPipeline", F, F, F, F, false, false),
    tbl_gate("DataProduct", F, F, F, F, false, false),
    tbl_gate("DataReconciliation", F, F, F, F, false, false),
    tbl_gate("DataSecurityAiDecision", F, F, F, F, false, false),
    tbl_gate("DataSecurityAiProposal", F, F, F, F, false, false),
    tbl_gate("DataSecurityCheckSetting", F, F, F, F, false, false),
    tbl_gate("DataSecurityComplianceSetting", F, F, F, F, false, false),
    tbl_gate("DataSecurityCustomDataType", F, F, F, F, false, false),
    tbl_gate("DataSecurityFlow", F, F, F, F, false, false),
    tbl_gate("DataSecurityIdentity", F, F, F, F, false, false),
    tbl_gate("DataSecurityIssue", F, F, F, F, false, false),
    tbl_gate("DataSecurityIssueFeed", F, F, F, F, false, false),
    tbl_gate("DataSecurityIssuePullRequest", F, F, F, F, false, false),
    tbl_gate("DataSecurityResidencyRule", F, F, F, F, false, false),
    tbl_gate("DataSecurityScan", F, F, F, F, false, false),
    tbl_gate("DataSecuritySetting", F, F, F, F, false, false),
    tbl_gate("DataSource", G, F, G, F, false, false),
    tbl_gate("DataStore", F, F, F, F, false, false),
    tbl_gate("DataStoreAccess", F, F, F, F, false, false),
    tbl_gate("DataStoreFinding", F, F, F, F, false, false),
    tbl_gate("DataWarehouseJob", F, F, F, F, false, false),
    tbl_gate("DetectionRule", F, F, F, F, false, false),
    tbl_gate("DetectionRuleException", F, F, F, F, false, false),
    tbl_gate("DeviceManagementConnection", F, F, F, F, false, false),
    tbl_gate("ExceptionSavedView", F, F, F, F, false, false),
    tbl_gate("ExternalMcpServer", G, F, G, F, false, false),
    tbl_gate("ExternalMcpToolReadOnlyMark", G, F, G, F, false, false),
    tbl_gate("Form", G, G, G, G, false, false),
    tbl_gate("FormDomain", G, G, G, G, false, false),
    tbl_gate("FormOIDC", S, S, S, S, true, false),
    tbl_gate("FormPrivateUser", G, G, G, G, false, false),
    tbl_gate("FormPrivateUserSession", G, G, G, G, false, false),
    tbl_gate("FormSSO", S, S, S, S, true, false),
    tbl_gate("FormSubmission", G, G, G, G, false, false),
    tbl_gate("FormSubmissionFollower", G, G, G, G, false, false),
    tbl_gate("FormSubmissionMessage", G, G, G, G, false, false),
    tbl_gate("Holiday", G, G, G, G, true, false),
    tbl_gate("HolidayCalendar", G, G, G, G, true, false),
    tbl_gate("IncidentCustomField", G, G, G, G, false, false),
    tbl_gate("IncidentNoteTemplate", G, G, G, G, false, false),
    tbl_gate("IncidentPostmortemStatus", G, F, G, F, false, false),
    tbl_gate("IncidentPostmortemTemplate", G, G, G, G, false, false),
    tbl_gate("IncidentRole", G, F, G, G, false, false),
    tbl_gate("IncidentSeverity", G, F, G, G, false, false),
    tbl_gate("IncidentState", G, F, G, F, false, false),
    tbl_gate("IncidentTemplate", G, G, G, G, false, false),
    tbl_gate("IncomingCallPolicyOwnerTeam", G, F, G, F, false, false),
    tbl_gate("IncomingCallPolicyOwnerUser", G, F, G, F, false, false),
    tbl_gate("InventoryItemCustomField", G, G, G, G, false, false),
    tbl_gate("Label", G, F, G, F, false, false),
    tbl_gate("LlmCostBudget", F, F, F, F, false, false),
    tbl_gate("LlmModelPrice", F, F, F, F, false, false),
    tbl_gate("LlmObservabilityConnection", F, F, F, F, false, false),
    tbl_gate("LlmProvider", G, F, G, F, false, false),
    tbl_gate("LogDropFilter", F, F, F, F, false, false),
    tbl_gate("LogPipeline", F, F, F, F, false, false),
    tbl_gate("LogPipelineProcessor", F, F, F, F, false, false),
    tbl_gate("LogRecordingRule", F, F, F, F, false, false),
    tbl_gate("LogSavedView", F, F, F, F, false, false),
    tbl_gate("LogScrubRule", F, F, F, F, false, false),
    tbl_gate("ManagedDevice", F, F, F, F, false, false),
    tbl_gate("ManagedDeviceApp", F, F, F, F, false, false),
    tbl_gate("McpOAuthGrant", G, F, F, F, false, false),
    tbl_gate("MetricPipelineRule", F, F, F, F, false, false),
    tbl_gate("MetricRecordingRule", F, F, F, F, false, false),
    tbl_gate("MetricSavedView", F, F, F, F, false, false),
    tbl_gate("MonitorCustomField", G, G, G, G, false, false),
    tbl_gate("MonitorGroup", S, S, S, S, false, false),
    tbl_gate("MonitorGroupOwnerTeam", G, F, G, F, false, false),
    tbl_gate("MonitorGroupOwnerUser", G, F, G, F, false, false),
    tbl_gate("MonitorOwnerTeam", G, F, G, F, false, false),
    tbl_gate("MonitorOwnerUser", G, F, G, F, false, false),
    tbl_gate("MonitorSecret", G, G, G, G, false, false),
    tbl_gate("MonitorStatus", G, F, G, F, false, false),
    tbl_gate("NetworkControllerConnection", F, F, F, F, false, false),
    tbl_gate("OnCallDutyPolicyCustomField", G, G, G, G, false, false),
    tbl_gate("OnCallDutyPolicyExecutionLog", G, G, G, G, false, false),
    tbl_gate(
        "OnCallDutyPolicyExecutionLogTimeline",
        G,
        G,
        G,
        G,
        false,
        false,
    ),
    tbl_gate("OnCallDutyPolicyOwnerTeam", G, F, G, F, false, false),
    tbl_gate("OnCallDutyPolicyOwnerUser", G, F, G, F, false, false),
    tbl_gate("OnCallDutyPolicySchedule", G, G, G, G, true, false),
    tbl_gate(
        "OnCallDutyPolicyScheduleCalendarFeed",
        G,
        G,
        G,
        G,
        false,
        false,
    ),
    tbl_gate("OnCallDutyPolicyScheduleLayer", G, G, G, G, false, false),
    tbl_gate(
        "OnCallDutyPolicyScheduleLayerUser",
        G,
        G,
        G,
        G,
        false,
        false,
    ),
    tbl_gate(
        "OnCallDutyPolicyScheduleOwnerTeam",
        G,
        F,
        G,
        F,
        false,
        false,
    ),
    tbl_gate(
        "OnCallDutyPolicyScheduleOwnerUser",
        G,
        F,
        G,
        F,
        false,
        false,
    ),
    tbl_gate("OnCallDutyPolicyTimeLog", G, G, G, G, false, false),
    tbl_gate("OnCallDutyPolicyUserOverride", G, G, G, G, false, false),
    tbl_gate("OpenStackBudget", F, F, F, F, false, false),
    tbl_gate("OpenStackProjectNotice", F, F, F, F, false, false),
    tbl_gate("OpenStackProjectNoticeDelivery", F, F, F, F, false, false),
    tbl_gate("Probe", G, F, G, F, false, false),
    tbl_gate("ProbeOwnerTeam", G, F, G, F, false, false),
    tbl_gate("ProbeOwnerUser", G, F, G, F, false, false),
    tbl_gate("ProjectCallSMSConfig", G, G, G, G, false, false),
    tbl_gate("ProjectOIDC", S, S, S, S, true, false),
    tbl_gate("ProjectOnCallCalendarFeed", G, G, G, G, false, false),
    tbl_gate("ProjectSCIM", S, S, S, S, true, false),
    tbl_gate("ProjectSMTPConfig", G, G, G, G, false, false),
    tbl_gate("ProjectSSO", S, S, S, S, true, false),
    tbl_gate("ProjectUserProfile", G, G, G, G, false, false),
    tbl_gate("RumProductAnalyticsSavedView", G, G, G, G, false, false),
    tbl_gate("RunbookVariable", G, G, G, G, false, false),
    tbl_gate("ScheduledMaintenanceCustomField", G, G, G, G, false, false),
    tbl_gate("ScheduledMaintenanceState", G, F, G, F, false, false),
    tbl_gate("ScheduledMaintenanceTemplate", G, G, G, G, false, false),
    tbl_gate("SecurityAutomaticResponseAction", F, F, F, F, false, false),
    tbl_gate("SecurityAutomaticResponsePolicy", F, F, F, F, false, false),
    tbl_gate("SecurityBlock", F, F, F, F, false, false),
    tbl_gate("SecurityBlockCloudWaf", F, F, F, F, false, false),
    tbl_gate("SecurityBlockEnforcement", F, F, F, F, false, false),
    tbl_gate("SecurityBlocklistFeed", F, F, F, F, false, false),
    tbl_gate("SecurityBlocklistFeedFetch", F, F, F, F, false, false),
    tbl_gate("SecurityCase", F, F, F, F, false, false),
    tbl_gate("SecurityCaseAiAction", F, F, F, F, false, false),
    tbl_gate("SecurityCaseCustomField", G, G, G, G, false, false),
    tbl_gate("SecurityCaseEvidence", F, F, F, F, false, false),
    tbl_gate("SecurityCaseFeed", F, F, F, F, false, false),
    tbl_gate("SecurityCaseNote", F, F, F, F, false, false),
    tbl_gate("SecurityCaseNoteTemplate", G, G, G, G, false, false),
    tbl_gate("SecurityCasePriority", F, F, F, F, false, false),
    tbl_gate("SecurityCasePullRequest", F, F, F, F, false, false),
    tbl_gate("SecurityCaseStatus", F, F, F, F, false, false),
    tbl_gate("SecurityCaseStepCheck", F, F, F, F, false, false),
    tbl_gate("SecurityCaseTask", F, F, F, F, false, false),
    tbl_gate("SecurityDetection", F, F, F, F, false, false),
    tbl_gate("SecurityEntityCriticality", F, F, F, F, false, false),
    tbl_gate("SecurityEntityRisk", F, F, F, F, false, false),
    tbl_gate("SecurityEventConnection", F, F, F, F, false, false),
    tbl_gate("SecurityEventConnectionRun", F, F, F, F, false, false),
    tbl_gate("SecurityEventDestination", F, F, F, F, false, false),
    tbl_gate("SecurityHunt", F, F, F, F, false, false),
    tbl_gate("SecurityHuntRun", F, F, F, F, false, false),
    tbl_gate("SecurityLogSource", F, F, F, F, false, false),
    tbl_gate("SecurityPlaybook", F, F, F, F, false, false),
    tbl_gate("SecurityPlaybookRun", F, F, F, F, false, false),
    tbl_gate("SecurityProtectedEntity", F, F, F, F, false, false),
    tbl_gate("SecurityTelemetrySource", F, F, F, F, false, false),
    tbl_gate("SecurityWatchlist", F, F, F, F, false, false),
    tbl_gate("SecurityWatchlistItem", F, F, F, F, false, false),
    tbl_gate("ServiceCustomField", G, G, G, G, false, false),
    tbl_gate("ServiceOwnerTeam", G, F, G, F, false, false),
    tbl_gate("ServiceOwnerUser", G, F, G, F, false, false),
    tbl_gate("StatusPageAnnouncement", G, F, G, F, false, false),
    tbl_gate("StatusPageAnnouncementTemplate", G, G, G, G, false, false),
    tbl_gate("StatusPageCustomField", G, G, G, G, false, false),
    tbl_gate("StatusPageGroup", G, F, G, F, false, false),
    tbl_gate("StatusPageOIDC", S, S, S, S, true, false),
    tbl_gate("StatusPageOwnerTeam", G, F, G, F, false, false),
    tbl_gate("StatusPageOwnerUser", G, F, G, F, false, false),
    tbl_gate("StatusPagePrivateUser", G, G, G, G, false, false),
    tbl_gate("StatusPagePrivateUserSession", G, G, G, G, false, false),
    tbl_gate("StatusPageSCIM", S, S, S, S, true, false),
    tbl_gate("StatusPageSSO", S, S, S, S, true, false),
    tbl_gate(
        "StatusPageSubscriberNotificationTemplate",
        S,
        S,
        S,
        F,
        false,
        false,
    ),
    tbl_gate(
        "StatusPageSubscriberNotificationTemplateStatusPage",
        S,
        S,
        S,
        S,
        false,
        false,
    ),
    tbl_gate("TableView", F, F, F, F, false, false),
    tbl_gate("Team", S, F, G, F, false, false),
    tbl_gate("TeamComplianceSetting", S, F, S, F, false, false),
    tbl_gate("TeamCustomField", G, G, G, G, false, false),
    tbl_gate("TeamCustomRole", S, F, S, F, false, false),
    tbl_gate("TeamMemberCustomField", G, G, G, G, false, false),
    tbl_gate("TeamPermission", S, F, S, F, false, false),
    tbl_gate("ThreatIntelFeed", F, F, F, F, false, false),
    tbl_gate("TraceDropFilter", F, F, F, F, false, false),
    tbl_gate("TracePipeline", F, F, F, F, false, false),
    tbl_gate("TracePipelineProcessor", F, F, F, F, false, false),
    tbl_gate("TraceRecordingRule", F, F, F, F, false, false),
    tbl_gate("TraceSavedView", F, F, F, F, false, false),
    tbl_gate("TraceScrubRule", F, F, F, F, false, false),
    tbl_gate("UserOnCallCalendarFeed", G, G, G, G, false, false),
    tbl_gate("UserOnCallLog", G, G, G, G, false, false),
    tbl_gate("UserOnCallLogTimeline", G, G, G, G, false, false),
    tbl_gate("Workflow", G, G, G, G, false, false),
    tbl_gate("WorkflowVariable", G, G, G, G, false, false),
    tbl_gate("WorkspaceNotificationRule", G, G, G, G, true, false),
    tbl_gate(
        "WorkspaceNotificationRuleOwningTeam",
        G,
        G,
        G,
        G,
        true,
        false,
    ),
    tbl_gate("WorkspaceNotificationSummary", G, G, G, G, true, false),
    tbl_gate("WorkspaceUserGroup", G, G, G, G, true, false),
];

/// All PostgreSQL column billing gates from `rust/schema-ir/`.
pub const SCHEMA_COLUMN_BILLING_GATES: &[(&str, &str, ColumnBillingPlanGate)] = &[
    col_gate("CephCluster", "retainTelemetryDataForDays", S, F, S),
    col_gate("CephCluster", "telemetryRetentionConfig", S, F, S),
    col_gate("CloudResource", "retainTelemetryDataForDays", S, F, S),
    col_gate("CloudResource", "telemetryRetentionConfig", S, F, S),
    col_gate("Dashboard", "ipWhitelist", S, F, S),
    col_gate("Dashboard", "isPublicDashboard", G, F, G),
    col_gate("Dashboard", "requireSignIn", G, F, G),
    col_gate("Dashboard", "requireSsoForLogin", S, F, S),
    col_gate("DatabaseServer", "retainTelemetryDataForDays", S, F, S),
    col_gate("DatabaseServer", "telemetryRetentionConfig", S, F, S),
    col_gate("DockerHost", "retainTelemetryDataForDays", S, F, S),
    col_gate("DockerHost", "telemetryRetentionConfig", S, F, S),
    col_gate("DockerSwarmCluster", "retainTelemetryDataForDays", S, F, S),
    col_gate("DockerSwarmCluster", "telemetryRetentionConfig", S, F, S),
    col_gate("Form", "ipWhitelist", S, F, S),
    col_gate("Form", "requireSsoForLogin", S, F, S),
    col_gate("Host", "retainTelemetryDataForDays", S, F, S),
    col_gate("Host", "telemetryRetentionConfig", S, F, S),
    col_gate("IoTFleet", "retainTelemetryDataForDays", S, F, S),
    col_gate("IoTFleet", "telemetryRetentionConfig", S, F, S),
    col_gate("KubernetesCluster", "retainTelemetryDataForDays", S, F, S),
    col_gate("KubernetesCluster", "telemetryRetentionConfig", S, F, S),
    col_gate("OpenStackCloud", "retainTelemetryDataForDays", S, F, S),
    col_gate("OpenStackCloud", "telemetryRetentionConfig", S, F, S),
    col_gate("PodmanHost", "retainTelemetryDataForDays", S, F, S),
    col_gate("PodmanHost", "telemetryRetentionConfig", S, F, S),
    col_gate("Project", "auditLogsRetentionInDays", E, F, E),
    col_gate("Project", "enableAuditLogs", E, F, E),
    col_gate("Project", "manageSignInWithSso", S, F, S),
    col_gate("Project", "requireSsoForLogin", S, F, S),
    col_gate("Project", "storeSystemEventsInAuditLogs", E, F, E),
    col_gate("Project", "telemetryRetentionConfig", S, F, S),
    col_gate("ProxmoxCluster", "retainTelemetryDataForDays", S, F, S),
    col_gate("ProxmoxCluster", "telemetryRetentionConfig", S, F, S),
    col_gate("RumApplication", "retainTelemetryDataForDays", S, F, S),
    col_gate("RumApplication", "telemetryRetentionConfig", S, F, S),
    col_gate("ServerlessFunction", "retainTelemetryDataForDays", S, F, S),
    col_gate("ServerlessFunction", "telemetryRetentionConfig", S, F, S),
    col_gate("Service", "retainTelemetryDataForDays", S, F, S),
    col_gate("Service", "telemetryRetentionConfig", S, F, S),
    col_gate("StatusPage", "allowedSubscriberEmailDomains", S, F, S),
    col_gate("StatusPage", "allowSubscribersToChooseEventTypes", S, F, S),
    col_gate("StatusPage", "allowSubscribersToChooseResources", S, F, S),
    col_gate("StatusPage", "customCSS", G, F, G),
    col_gate("StatusPage", "customJavaScript", G, F, G),
    col_gate("StatusPage", "embeddedOverallStatusToken", G, F, G),
    col_gate("StatusPage", "enableEmbeddedOverallStatus", G, F, G),
    col_gate("StatusPage", "enableMicrosoftTeamsSubscribers", S, F, S),
    col_gate("StatusPage", "enableSlackSubscribers", S, F, S),
    col_gate("StatusPage", "enableSmsSubscribers", G, F, G),
    col_gate("StatusPage", "enableWebhookSubscribers", S, F, S),
    col_gate("StatusPage", "footerHTML", G, F, G),
    col_gate("StatusPage", "headerHTML", G, F, G),
    col_gate("StatusPage", "hidePoweredByOneUptimeBranding", S, F, S),
    col_gate("StatusPage", "ipWhitelist", S, F, S),
    col_gate("StatusPage", "isPublicStatusPage", G, F, G),
    col_gate("StatusPage", "isReportEnabled", G, F, G),
    col_gate("StatusPage", "limitSubscribersToPrivateUsers", S, F, S),
    col_gate("StatusPage", "privateUserSessionLengthInHours", S, F, S),
    col_gate("StatusPage", "reportDataInDays", G, F, G),
    col_gate("StatusPage", "reportPeriodType", G, F, G),
    col_gate("StatusPage", "reportRecurringInterval", G, F, G),
    col_gate("StatusPage", "reportStartDateTime", G, F, G),
    col_gate("StatusPage", "reportTimezone", G, F, G),
    col_gate("StatusPage", "requireSsoForLogin", S, F, S),
    col_gate("StatusPage", "sendNextReportBy", G, F, G),
    col_gate("StatusPage", "sendReportsToNewSubscribers", G, F, G),
    col_gate("StatusPage", "showAnnouncementsOnStatusPage", G, F, G),
    col_gate("StatusPage", "showEpisodeHistoryInDays", G, F, G),
    col_gate("StatusPage", "showEpisodeLabelsOnStatusPage", G, F, G),
    col_gate("StatusPage", "showEpisodesOnStatusPage", G, F, G),
    col_gate("StatusPage", "showIncidentLabelsOnStatusPage", G, F, G),
    col_gate("StatusPage", "showIncidentsOnStatusPage", G, F, G),
    col_gate(
        "StatusPage",
        "showOverallUptimePercentOnStatusPage",
        S,
        F,
        S,
    ),
    col_gate(
        "StatusPage",
        "showScheduledEventLabelsOnStatusPage",
        G,
        F,
        G,
    ),
    col_gate(
        "StatusPage",
        "showScheduledMaintenanceEventsOnStatusPage",
        G,
        F,
        G,
    ),
    col_gate("StatusPage", "showSubscriberPageOnStatusPage", G, F, G),
    col_gate("StorageArray", "retainTelemetryDataForDays", S, F, S),
    col_gate("StorageArray", "telemetryRetentionConfig", S, F, S),
    col_gate("VMwareVCenter", "retainTelemetryDataForDays", S, F, S),
    col_gate("VMwareVCenter", "telemetryRetentionConfig", S, F, S),
    col_gate("XcpNgPool", "retainTelemetryDataForDays", S, F, S),
    col_gate("XcpNgPool", "telemetryRetentionConfig", S, F, S),
];

/// Extensible billing plan gate registry pre-populated with all OneUptime
/// `@TableBillingAccessControl` and `@ColumnBillingAccessControl` gates from
/// `rust/schema-ir/`.
#[derive(Debug, Clone)]
pub struct BillingPlanGateRegistry {
    pub(super) gates: HashMap<String, BillingPlanGate>,
    pub(super) leftovers: HashMap<String, TableBillingLeftoverPolicy>,
    pub(super) column_gates: HashMap<(String, String), ColumnBillingPlanGate>,
}

impl Default for BillingPlanGateRegistry {
    fn default() -> Self {
        let mut gates = HashMap::with_capacity(SCHEMA_TABLE_BILLING_GATES.len());
        let mut leftovers = HashMap::with_capacity(SCHEMA_TABLE_BILLING_GATES.len());
        for &(table, gate, policy) in SCHEMA_TABLE_BILLING_GATES {
            gates.insert(table.to_string(), gate);
            leftovers.insert(table.to_string(), policy);
        }
        let mut column_gates = HashMap::with_capacity(SCHEMA_COLUMN_BILLING_GATES.len());
        for &(table, column, gate) in SCHEMA_COLUMN_BILLING_GATES {
            column_gates.insert((table.to_string(), column.to_string()), gate);
        }
        Self {
            gates,
            leftovers,
            column_gates,
        }
    }
}

impl BillingPlanGateRegistry {
    /// Registers or overrides the plan gate for `table_name`.
    pub fn register(&mut self, table_name: impl Into<String>, gate: BillingPlanGate) {
        self.gates.insert(table_name.into(), gate);
    }

    /// Looks up the plan gate for `table_name`.
    pub fn get(&self, table_name: &str) -> Option<BillingPlanGate> {
        self.gates.get(table_name).copied()
    }

    /// Whether existing rows on `table_name` remain readable below its plan (`readableBelowPlan`).
    pub fn is_readable_below_plan(&self, table_name: &str) -> bool {
        self.leftovers
            .get(table_name)
            .is_some_and(|policy| policy.readable_below_plan)
    }

    /// Whether deleting rows on `table_name` stays gated below its plan (`deleteStaysGated`).
    pub fn delete_stays_gated(&self, table_name: &str) -> bool {
        self.leftovers
            .get(table_name)
            .is_some_and(|policy| policy.delete_stays_gated)
    }

    /// Looks up the column billing plan gate for `(table_name, column_name)`.
    pub fn get_column(&self, table_name: &str, column_name: &str) -> Option<ColumnBillingPlanGate> {
        self.column_gates
            .get(&(table_name.to_string(), column_name.to_string()))
            .copied()
    }

    /// Total number of table billing gates registered.
    #[cfg(test)]
    pub fn table_count(&self) -> usize {
        self.gates.len()
    }

    /// Total number of column billing gates registered.
    #[cfg(test)]
    pub fn column_count(&self) -> usize {
        self.column_gates.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl BillingPlanGateRegistry {
        /// Registers or overrides the downgrade-leftover policy for `table_name`.
        fn set_leftover_policy(
            &mut self,
            table_name: impl Into<String>,
            policy: TableBillingLeftoverPolicy,
        ) {
            self.leftovers.insert(table_name.into(), policy);
        }

        /// Registers or overrides the column billing plan gate for `(table_name, column_name)`.
        fn register_column(
            &mut self,
            table_name: impl Into<String>,
            column_name: impl Into<String>,
            gate: ColumnBillingPlanGate,
        ) {
            self.column_gates
                .insert((table_name.into(), column_name.into()), gate);
        }
    }

    #[test]
    fn column_billing_plan_gate_required_for_maps_operations_and_free() {
        let gate = ColumnBillingPlanGate {
            create: Some(PlanType::Growth),
            read: Some(PlanType::Free),
            update: Some(PlanType::Enterprise),
        };
        assert_eq!(
            gate.required_for(DatabaseRequestType::Create),
            Some(PlanType::Growth)
        );
        assert_eq!(gate.required_for(DatabaseRequestType::Read), None);
        assert_eq!(
            gate.required_for(DatabaseRequestType::Update),
            Some(PlanType::Enterprise)
        );
        assert_eq!(gate.required_for(DatabaseRequestType::Delete), None);

        let open = ColumnBillingPlanGate::default();
        assert_eq!(open.required_for(DatabaseRequestType::Create), None);
        assert_eq!(open.required_for(DatabaseRequestType::Update), None);
    }

    #[test]
    fn billing_plan_gate_registry_register_and_query_round_trip() {
        let mut reg = BillingPlanGateRegistry::default();
        assert!(reg.table_count() > 0);
        assert!(reg.column_count() > 0);
        assert!(reg.is_readable_below_plan("ApiKey"));
        assert!(!reg.delete_stays_gated("ApiKey"));

        let custom_gate = BillingPlanGate {
            create: S,
            read: F,
            update: E,
            delete: G,
        };
        reg.register("CustomTable", custom_gate);
        assert_eq!(reg.get("CustomTable"), Some(custom_gate));

        reg.set_leftover_policy(
            "CustomTable",
            TableBillingLeftoverPolicy {
                readable_below_plan: true,
                delete_stays_gated: true,
            },
        );
        assert!(reg.is_readable_below_plan("CustomTable"));
        assert!(reg.delete_stays_gated("CustomTable"));

        let col = ColumnBillingPlanGate {
            create: G,
            read: S,
            update: E,
        };
        reg.register_column("CustomTable", "secretCol", col);
        assert_eq!(reg.get_column("CustomTable", "secretCol"), Some(col));

        let (_, tbl_g, tbl_p) = tbl_gate("T", G, F, S, E, true, false);
        assert_eq!(tbl_g.create, G);
        assert!(tbl_p.readable_below_plan);
        let (_, _, col_g) = col_gate("T", "c", G, S, E);
        assert_eq!(col_g.update, E);
    }
}
