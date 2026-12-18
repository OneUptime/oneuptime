//! Extended static table metadata helpers layered over `ou-schema-ir::PgTableDescriptor`.
//!
//! Includes:
//! - `RETIRED_COLUMNS` & `EXCLUDED_COLUMNS_FOR_READ`
//! - Numbered lists (`NUMBERED_LIST_TABLES`) & `@ListOrderColumn` registry
//! - `OwnerTableRegistry` (all 42 resource kinds with user/team owner tables)
//! - `LinkTableRelation` registry (`LinkedTo` link tables such as `Team.members`)
//! - `BillingPlanGate` registry & `ParentAccessRule` (`@CanAccessIfCanReadOn`) helpers
//! - `OwnerOnlyColumn` registry (all 10 `User*` notification/contact tables)
//! - `SCOPE_EXEMPT_PERMISSIONS`, `OPERATIONAL_RESOURCE_WILDCARDS`, and `COUNT_BY_GROUP_COLUMN_TYPES`

use crate::props::{DatabaseRequestType, PlanType};
use ou_schema_ir::{
    find_pg_table, is_after_create_column_kept_from_updates, pg_tables, PgColumnDescriptor,
    PgRelationDescriptor, PgTableDescriptor,
};
use std::collections::HashMap;

/// Looks up a `PgTableDescriptor` by exact `table_name` across all 707 Postgres tables
/// (using `find_pg_table` fast path with linear fallback for case-mixed names like `AIAgent`).
pub fn find_table(table_name: &str) -> Option<&'static PgTableDescriptor> {
    find_pg_table(table_name).or_else(|| pg_tables().iter().find(|t| t.table_name == table_name))
}

/// Looks up a `PgColumnDescriptor` by exact `name` (using `table.find_column` fast path
/// with linear fallback for case-mixed column names).
pub fn find_column(table: &PgTableDescriptor, name: &str) -> Option<&'static PgColumnDescriptor> {
    table
        .find_column(name)
        .or_else(|| table.columns().iter().find(|c| c.name == name))
}

/// Retired columns dropped in `1809187480000-DropDeletedByUserColumns` that legacy clients may still reference.
pub const RETIRED_COLUMNS: &[&str] = &["deletedByUserId", "deletedByUser"];

/// System columns always selectable without explicit column-level read permissions.
pub const EXCLUDED_COLUMNS_FOR_READ: &[&str] =
    &["_id", "createdAt", "deletedAt", "updatedAt", "version"];

/// System columns written exclusively by OneUptime (`ColumnsOnlyOneUptimeWrites`).
pub const SYSTEM_SERVER_OWNED_COLUMNS: &[&str] = &[
    "createdAt",
    "updatedAt",
    "deletedAt",
    "version",
    "createdByUserId",
    "createdByActorType",
    "createdByActorId",
    "lastModifiedByUserId",
    "lastModifiedByActorType",
    "lastModifiedByActorId",
];

/// Five legacy numbered-list tables ordered by `"order"` (`NUMBERED_LIST_TABLES` in `MoveInList.ts`).
pub const NUMBERED_LIST_TABLES: &[&str] = &[
    "OnCallDutyPolicyEscalationRule",
    "OnCallDutyPolicyScheduleLayer",
    "OnCallDutyPolicyScheduleLayerUser",
    "StatusPageGroup",
    "StatusPageResource",
];

/// Permissions exempt from `Owned`/`Labels` narrowing (`isScopeApplicable == false`).
pub const SCOPE_EXEMPT_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "SettingsAdmin",
    "SettingsMember",
    "SettingsViewer",
    "BillingAdmin",
    "BillingMember",
    "BillingViewer",
];

/// Operational-resource wildcard permissions (`Create/Read/Edit/DeleteAllOperationalResources`).
pub const OPERATIONAL_RESOURCE_WILDCARDS: [(&str, DatabaseRequestType); 4] = [
    ("CreateAllOperationalResources", DatabaseRequestType::Create),
    ("ReadAllOperationalResources", DatabaseRequestType::Read),
    ("EditAllOperationalResources", DatabaseRequestType::Update),
    ("DeleteAllOperationalResources", DatabaseRequestType::Delete),
];

/// Allowed logical `TableColumnType` values for `POST /<path>/count-by-group` (matching `ou-schema-ir` values).
pub const COUNT_BY_GROUP_COLUMN_TYPES: &[&str] = &[
    "Object ID",
    "Boolean",
    "Text",
    "Monitor Type",
    "Workflow Status",
    "Small Number",
    "Number",
    "Big Number",
    "Small Positive Number",
    "Positive Number",
    "Big Positive Number",
    // Canonical enum names accepted as aliases
    "ObjectID",
    "ShortText",
    "MonitorType",
    "WorkflowStatus",
    "SmallNumber",
    "BigNumber",
    "SmallPositiveNumber",
    "PositiveNumber",
    "BigPositiveNumber",
];

/// Ordered-list configuration (`@ListOrderColumn` or `NUMBERED_LIST_TABLES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListOrderSpec {
    /// Table name.
    pub table_name: &'static str,
    /// Numeric order column (`"order"`, `"priority"`, or `"sortOrder"`).
    pub column: &'static str,
    /// Scope columns partitioning independent lists within the table.
    pub scope_columns: &'static [&'static str],
    /// When `true`, highest number appears first (`n..=1`).
    pub descending: bool,
    /// When `true`, tie-break by `_id` (`NUMBERED_LIST_TABLES`), else by `createdAt` then `_id`.
    pub is_numbered_list: bool,
}

const SCOPE_PROJECT: &[&str] = &["projectId"];
const SCOPE_STATUS_PAGE: &[&str] = &["statusPageId"];
const SCOPE_CLOUD_COST_VIEW: &[&str] = &["cloudCostViewId"];
const SCOPE_INCOMING_CALL_POLICY: &[&str] = &["incomingCallPolicyId"];
const SCOPE_LOG_PIPELINE: &[&str] = &["logPipelineId"];
const SCOPE_TRACE_PIPELINE: &[&str] = &["tracePipelineId"];
const SCOPE_PROJECT_EVENT_TYPE: &[&str] = &["projectId", "eventType"];
const SCOPE_ON_CALL_POLICY: &[&str] = &["onCallDutyPolicyId"];
const SCOPE_ON_CALL_SCHEDULE: &[&str] = &["onCallDutyPolicyScheduleId"];
const SCOPE_ON_CALL_LAYER: &[&str] = &["onCallDutyPolicyScheduleLayerId"];
const SCOPE_STATUS_PAGE_GROUP: &[&str] = &["statusPageId", "statusPageGroupId"];

/// Complete registry of all 5 numbered-list tables + 40 `@ListOrderColumn` tables.
pub const LIST_ORDER_SPECS: &[ListOrderSpec] = &[
    // 5 NUMBERED_LIST_TABLES
    ListOrderSpec {
        table_name: "OnCallDutyPolicyEscalationRule",
        column: "order",
        scope_columns: SCOPE_ON_CALL_POLICY,
        descending: false,
        is_numbered_list: true,
    },
    ListOrderSpec {
        table_name: "OnCallDutyPolicyScheduleLayer",
        column: "order",
        scope_columns: SCOPE_ON_CALL_SCHEDULE,
        descending: false,
        is_numbered_list: true,
    },
    ListOrderSpec {
        table_name: "OnCallDutyPolicyScheduleLayerUser",
        column: "order",
        scope_columns: SCOPE_ON_CALL_LAYER,
        descending: false,
        is_numbered_list: true,
    },
    ListOrderSpec {
        table_name: "StatusPageGroup",
        column: "order",
        scope_columns: SCOPE_STATUS_PAGE,
        descending: false,
        is_numbered_list: true,
    },
    ListOrderSpec {
        table_name: "StatusPageResource",
        column: "order",
        scope_columns: SCOPE_STATUS_PAGE_GROUP,
        descending: false,
        is_numbered_list: true,
    },
    // 40 @ListOrderColumn tables
    ListOrderSpec {
        table_name: "AIPostmortemRule",
        column: "order",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "AlertGroupingRule",
        column: "priority",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "AlertIncidentRule",
        column: "order",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "AlertMeasurement",
        column: "order",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "AlertReminderRule",
        column: "order",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "AlertSeverity",
        column: "order",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "AlertState",
        column: "order",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "CloudCostGroup",
        column: "order",
        scope_columns: SCOPE_CLOUD_COST_VIEW,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "HostCollectorConfig",
        column: "order",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "IncidentCustomField",
        column: "sortOrder",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "IncidentGroupingRule",
        column: "priority",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "IncidentMeasurement",
        column: "order",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "IncidentPostmortemStatus",
        column: "order",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "IncidentReminderRule",
        column: "order",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "IncidentSeverity",
        column: "order",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "IncidentSlaRule",
        column: "order",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "IncidentState",
        column: "order",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "IncomingCallPolicyEscalationRule",
        column: "order",
        scope_columns: SCOPE_INCOMING_CALL_POLICY,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "LogDropFilter",
        column: "sortOrder",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "LogPipeline",
        column: "sortOrder",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "LogPipelineProcessor",
        column: "sortOrder",
        scope_columns: SCOPE_LOG_PIPELINE,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "LogScrubRule",
        column: "sortOrder",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "MetricPipelineRule",
        column: "sortOrder",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "MonitorStatus",
        column: "priority",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "NetworkDeviceNamingRule",
        column: "priority",
        scope_columns: SCOPE_PROJECT,
        descending: true,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "NetworkDeviceRole",
        column: "order",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "NetworkSiteAssignmentRule",
        column: "priority",
        scope_columns: SCOPE_PROJECT,
        descending: true,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "PublicNoteApprovalStep",
        column: "order",
        scope_columns: SCOPE_PROJECT_EVENT_TYPE,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "ScheduledMaintenanceMeasurement",
        column: "order",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "ScheduledMaintenanceReminderRule",
        column: "order",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "ScheduledMaintenanceState",
        column: "order",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "SecurityCasePriority",
        column: "order",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "SecurityCaseStatus",
        column: "order",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "StatusPageFooterLink",
        column: "order",
        scope_columns: SCOPE_STATUS_PAGE,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "StatusPageHeaderLink",
        column: "order",
        scope_columns: SCOPE_STATUS_PAGE,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "StatusPageHistoryChartBarColorRule",
        column: "order",
        scope_columns: SCOPE_STATUS_PAGE,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "TraceDropFilter",
        column: "sortOrder",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "TracePipeline",
        column: "sortOrder",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "TracePipelineProcessor",
        column: "sortOrder",
        scope_columns: SCOPE_TRACE_PIPELINE,
        descending: false,
        is_numbered_list: false,
    },
    ListOrderSpec {
        table_name: "TraceScrubRule",
        column: "sortOrder",
        scope_columns: SCOPE_PROJECT,
        descending: false,
        is_numbered_list: false,
    },
];

/// Looks up the `ListOrderSpec` for `table_name`, if it is a movable ordered list.
pub fn list_order_spec(table_name: &str) -> Option<ListOrderSpec> {
    LIST_ORDER_SPECS
        .iter()
        .copied()
        .find(|spec| spec.table_name == table_name)
}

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

const F: Option<PlanType> = Some(PlanType::Free);
const G: Option<PlanType> = Some(PlanType::Growth);
const S: Option<PlanType> = Some(PlanType::Scale);
const E: Option<PlanType> = Some(PlanType::Enterprise);

const fn tbl_gate(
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

const fn col_gate(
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

/// All PostgreSQL table billing gates from `rust/schema-ir/schema-ir.json.gz`.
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

/// All PostgreSQL column billing gates from `rust/schema-ir/schema-ir.json.gz`.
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
    col_gate(
        "StatusPage",
        "allowSubscribersToChooseIncidentCategories",
        S,
        F,
        S,
    ),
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
/// `rust/schema-ir/schema-ir.json.gz`.
#[derive(Debug, Clone)]
pub struct BillingPlanGateRegistry {
    gates: HashMap<String, BillingPlanGate>,
    leftovers: HashMap<String, TableBillingLeftoverPolicy>,
    column_gates: HashMap<(String, String), ColumnBillingPlanGate>,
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

    /// Registers or overrides the downgrade-leftover policy for `table_name`.
    pub fn set_leftover_policy(
        &mut self,
        table_name: impl Into<String>,
        policy: TableBillingLeftoverPolicy,
    ) {
        self.leftovers.insert(table_name.into(), policy);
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

    /// Registers or overrides the column billing plan gate for `(table_name, column_name)`.
    pub fn register_column(
        &mut self,
        table_name: impl Into<String>,
        column_name: impl Into<String>,
        gate: ColumnBillingPlanGate,
    ) {
        self.column_gates
            .insert((table_name.into(), column_name.into()), gate);
    }

    /// Looks up the column billing plan gate for `(table_name, column_name)`.
    pub fn get_column(&self, table_name: &str, column_name: &str) -> Option<ColumnBillingPlanGate> {
        self.column_gates
            .get(&(table_name.to_string(), column_name.to_string()))
            .copied()
    }

    /// Total number of table billing gates registered.
    pub fn table_count(&self) -> usize {
        self.gates.len()
    }

    /// Total number of column billing gates registered.
    pub fn column_count(&self) -> usize {
        self.column_gates.len()
    }
}

/// Parent access inheritance descriptor (`@CanAccessIfCanReadOn`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentAccessRule {
    /// Relation property name on the child table (e.g. `"incident"`).
    pub parent_relation: String,
    /// Foreign-key column on the child table (e.g. `"incidentId"`).
    pub parent_fk_column: String,
    /// Target parent table name (e.g. `"Incident"`).
    pub parent_table: String,
}

/// Every model Node reads through another record but the owner tables (which
/// `parent_access_rule` reads off `OwnerTableRegistry`), each with the relation its model names
/// (`@CanAccessIfCanReadOn("<relation>")`). A test holds it to Node's model files.
const CAN_ACCESS_IF_CAN_READ_ON: &[(&str, &str)] = &[
    ("IncidentFeed", "incident"),
    ("IncidentStateTimeline", "incident"),
    ("IncidentInternalNote", "incident"),
    ("IncidentPublicNote", "incident"),
    ("IncidentVideoCall", "incident"),
    ("IncidentPostmortemActionItem", "incident"),
    ("IncidentEpisodeFeed", "incidentEpisode"),
    ("IncidentEpisodeStateTimeline", "incidentEpisode"),
    ("IncidentEpisodeInternalNote", "incidentEpisode"),
    ("IncidentEpisodePublicNote", "incidentEpisode"),
    ("AlertFeed", "alert"),
    ("AlertStateTimeline", "alert"),
    ("AlertInternalNote", "alert"),
    ("AlertVideoCall", "alert"),
    ("AlertEpisodeFeed", "alertEpisode"),
    ("AlertEpisodeStateTimeline", "alertEpisode"),
    ("AlertEpisodeInternalNote", "alertEpisode"),
    ("AlertEpisodeMember", "alert"),
    ("MonitorFeed", "monitor"),
    ("MonitorStatusTimeline", "monitor"),
    ("MonitorProbe", "monitor"),
    ("MonitorGroupResource", "monitorGroup"),
    ("StatusPageResource", "statusPage"),
    ("StatusPageGroup", "statusPage"),
    ("StatusPagePrivateUser", "statusPage"),
    ("StatusPageDomain", "statusPage"),
    ("StatusPageSSO", "statusPage"),
    ("StatusPageOIDC", "statusPage"),
    ("StatusPageSubscriber", "statusPage"),
    ("StatusPageHeaderLink", "statusPage"),
    ("StatusPageIncidentCategory", "statusPage"),
    ("StatusPageFooterLink", "statusPage"),
    // A list of parents: `parent_list_rule` follows it (`parent_access_rule` follows a single
    // parent).
    ("StatusPageAnnouncement", "statusPages"),
    ("ScheduledMaintenanceFeed", "scheduledMaintenance"),
    ("ScheduledMaintenanceStateTimeline", "scheduledMaintenance"),
    ("ScheduledMaintenanceInternalNote", "scheduledMaintenance"),
    ("ScheduledMaintenancePublicNote", "scheduledMaintenance"),
    ("WorkflowLog", "workflow"),
    ("WorkflowVersion", "workflow"),
    ("WorkflowVariable", "workflow"),
    ("OnCallDutyPolicyFeed", "onCallDutyPolicy"),
    ("OnCallDutyPolicyEscalationRule", "onCallDutyPolicy"),
    ("ServiceFeed", "service"),
    ("ServiceLevelObjectiveFeed", "serviceLevelObjective"),
    ("HostFeed", "host"),
    ("KubernetesClusterFeed", "kubernetesCluster"),
    ("AlertEpisodeOnCallRuleOwningTeam", "alertEpisodeOnCallRule"),
    ("AlertMeasurementValue", "alert"),
    ("AlertOnCallRuleOwningTeam", "alertOnCallRule"),
    ("CephClusterFeed", "cephCluster"),
    ("CloudAccountFeed", "cloudAccount"),
    ("CloudResourceFeed", "cloudResource"),
    ("DashboardDomain", "dashboard"),
    ("DashboardOIDC", "dashboard"),
    ("DashboardPrivateUser", "dashboard"),
    ("DashboardPrivateUserSession", "dashboard"),
    ("DashboardSSO", "dashboard"),
    ("DataAssetFeed", "dataAsset"),
    ("DataAssetLineage", "downstreamDataAsset"),
    ("DataAssetUsage", "dataAsset"),
    ("DataCheck", "dataAsset"),
    ("DataPipelineRun", "dataPipeline"),
    ("DataSecurityAiDecision", "dataSecurityIssue"),
    ("DataSecurityAiProposal", "dataSecurityIssue"),
    ("DataSecurityIssueFeed", "dataSecurityIssue"),
    ("DataSecurityIssuePullRequest", "dataSecurityIssue"),
    ("DataStoreFeed", "dataStore"),
    ("DatabaseServerEndpoint", "databaseServer"),
    ("DatabaseServerFeed", "databaseServer"),
    ("DockerHostFeed", "dockerHost"),
    ("DockerSwarmClusterFeed", "dockerSwarmCluster"),
    ("FormDomain", "form"),
    ("FormOIDC", "form"),
    ("FormPrivateUser", "form"),
    ("FormPrivateUserSession", "form"),
    ("FormSSO", "form"),
    ("FormSubmissionFollower", "form"),
    ("FormSubmissionMessage", "form"),
    ("HostLogSession", "host"),
    ("IncidentAlert", "incident"),
    ("IncidentEpisodeMember", "incident"),
    (
        "IncidentEpisodeOnCallRuleOwningTeam",
        "incidentEpisodeOnCallRule",
    ),
    ("IncidentEpisodeRoleMember", "incidentEpisode"),
    ("IncidentMeasurementValue", "incident"),
    ("IncidentMember", "incident"),
    ("IncidentOnCallRuleOwningTeam", "incidentOnCallRule"),
    ("IncidentOwnerRuleOwningTeam", "incidentOwnerRule"),
    ("IncidentPostmortemComment", "incident"),
    ("IncidentPostmortemVersion", "incident"),
    ("IncidentSla", "incident"),
    ("IncomingCallPolicyPhoneNumber", "incomingCallPolicy"),
    ("MetricPipelineRule", "service"),
    ("MonitorTest", "monitor"),
    ("NetworkSiteStatusTimeline", "site"),
    ("OnCallDutyPolicyEscalationRuleSchedule", "onCallDutyPolicy"),
    ("OnCallDutyPolicyEscalationRuleTeam", "onCallDutyPolicy"),
    ("OnCallDutyPolicyEscalationRuleUser", "onCallDutyPolicy"),
    ("OnCallDutyPolicyExecutionLog", "onCallDutyPolicy"),
    ("OnCallDutyPolicyExecutionLogTimeline", "onCallDutyPolicy"),
    (
        "OnCallDutyPolicyScheduleCalendarFeed",
        "onCallDutyPolicySchedule",
    ),
    ("OnCallDutyPolicyUserOverride", "onCallDutyPolicy"),
    ("OpenStackCloudFeed", "openStackCloud"),
    ("PodmanHostFeed", "podmanHost"),
    ("ProxmoxClusterFeed", "proxmoxCluster"),
    (
        "ScheduledMaintenanceMeasurementValue",
        "scheduledMaintenance",
    ),
    ("SecurityCaseAiAction", "securityCase"),
    ("SecurityCaseEvidence", "securityCase"),
    ("SecurityCaseFeed", "securityCase"),
    ("SecurityCaseNote", "securityCase"),
    ("SecurityCasePullRequest", "securityCase"),
    ("SecurityCaseStepCheck", "securityCase"),
    ("SecurityCaseTask", "securityCase"),
    ("SecurityDetection", "securityCase"),
    ("SecurityPlaybookRun", "securityCase"),
    ("ServiceAINote", "service"),
    ("ServiceLevelObjectiveBurnRateRule", "serviceLevelObjective"),
    (
        "ServiceLevelObjectiveErrorBudgetPolicyTier",
        "serviceLevelObjective",
    ),
    ("ServiceLevelObjectiveMonitorRule", "serviceLevelObjective"),
    // A list of parents as well, as the announcement's.
    ("StatusPageAnnouncementTemplate", "statusPages"),
    ("StatusPageHistoryChartBarColorRule", "statusPage"),
    ("StatusPageMonitorGroupRule", "statusPage"),
    ("StatusPageMonitorRule", "statusPage"),
    ("StatusPagePrivateUserSession", "statusPage"),
    ("StatusPageSCIM", "statusPage"),
    ("StatusPageSCIMLog", "statusPage"),
    (
        "StatusPageSubscriberNotificationTemplateStatusPage",
        "statusPage",
    ),
    ("StorageArrayFeed", "storageArray"),
    ("TelemetrySourceMap", "service"),
    ("UserOnCallLog", "onCallDutyPolicy"),
    ("UserOnCallLogTimeline", "onCallDutyPolicy"),
    ("VMwareVCenterFeed", "vmwareVCenter"),
    (
        "WorkspaceNotificationRuleOwningTeam",
        "workspaceNotificationRule",
    ),
    ("XcpNgPoolFeed", "xcpNgPool"),
];

/// The models whose parent read is optional (Node's `@CanAccessIfCanReadOn(..., {
/// isParentReadOptional: true })`): a caller who may read none of the parent's records reads
/// their rows by the rows' own rule - an alert responder an incident's alerts, a telemetry reader
/// the rules and source maps of services, a person the pages they were sent.
const PARENT_READ_OPTIONAL: &[&str] = &[
    "IncidentAlert",
    "MetricPipelineRule",
    "TelemetrySourceMap",
    "UserOnCallLog",
    "UserOnCallLogTimeline",
];

/// Whether reading the parent `table_name`'s rows are read through is optional
/// (`isParentReadOptional`).
pub fn is_parent_read_optional(table_name: &str) -> bool {
    PARENT_READ_OPTIONAL.contains(&table_name)
}

/// Resolves the `@CanAccessIfCanReadOn` parent rule for `table`, checking both explicit mappings
/// and `*OwnerUser` / `*OwnerTeam` tables derived from `OwnerTableRegistry`.
pub fn parent_access_rule(table: &PgTableDescriptor) -> Option<ParentAccessRule> {
    if let Some((_, rel_name)) = CAN_ACCESS_IF_CAN_READ_ON
        .iter()
        .find(|&&(t, _)| t == table.table_name)
    {
        // The many-to-one relation and the column that holds its parent's id.
        if let Some((rel, fk)) = table.relations().iter().find_map(|r| {
            (r.property_name == *rel_name && r.relation_type == "many-to-one")
                .then_some(r)
                .zip(r.join_column)
        }) {
            return Some(ParentAccessRule {
                parent_relation: rel.property_name.to_string(),
                parent_fk_column: fk.to_string(),
                parent_table: rel.target_table.to_string(),
            });
        }
    }

    // Owner tables (*OwnerUser / *OwnerTeam) inherit read scope from their owning resource.
    for entry in OwnerTableRegistry::ALL {
        if table.table_name == entry.owner_user_table || table.table_name == entry.owner_team_table
        {
            let rel_name = table
                .relations()
                .iter()
                .find(|r| r.join_column == Some(entry.fk_column))
                .map_or(entry.fk_column, |r| r.property_name);
            return Some(ParentAccessRule {
                parent_relation: rel_name.to_string(),
                parent_fk_column: entry.fk_column.to_string(),
                parent_table: entry.table_name.to_string(),
            });
        }
    }

    None
}

/// A model read through a list of parents (`@CanAccessIfCanReadOn` naming a many-to-many
/// relation: an announcement's status pages): the relation, its join table and that table's
/// columns naming the row and the parent, and the parents' table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentListRule {
    /// The relation naming the parents (`"statusPages"`).
    pub parent_relation: String,
    /// The join table listing each row's parents (`"AnnouncementStatusPage"`).
    pub join_table: String,
    /// Its column naming the row (`"announcementId"`).
    pub child_fk: String,
    /// Its column naming the parent (`"statusPageId"`).
    pub parent_fk: String,
    /// The parents' table (`"StatusPage"`).
    pub parent_table: String,
}

/// The list of parents `table`'s rows are read through, for a model whose registry relation is
/// many-to-many (`parent_access_rule` follows a single parent).
pub fn parent_list_rule(table: &PgTableDescriptor) -> Option<ParentListRule> {
    let (_, relation) = CAN_ACCESS_IF_CAN_READ_ON
        .iter()
        .find(|&&(t, _)| t == table.table_name)?;
    let rel = find_relation(table, relation).filter(|rel| rel.relation_type == "many-to-many")?;
    let join_table = rel.join_table?;
    let (child_fk, parent_fk) = join_table_columns(table, rel);
    Some(ParentListRule {
        parent_relation: rel.property_name.to_string(),
        join_table: join_table.to_string(),
        child_fk,
        parent_fk,
        parent_table: rel.target_table.to_string(),
    })
}

/// Node's `@CurrentUserCanAccessRecordBy`: the column naming the user a row belongs to, on the
/// models that declare one. A caller let through only by `CurrentUser` reaches the rows this
/// column gives them, and creates rows only for themselves (`TenantPermission`,
/// `CreatePermission.checkCreateOwnership`).
const CURRENT_USER_COLUMNS: &[(&str, &str)] = &[
    ("McpOAuthGrant", "userId"),
    ("ProjectUserProfile", "userId"),
    ("TableView", "createdByUserId"),
    ("TeamMember", "userId"),
    ("User", "_id"),
    ("UserCall", "userId"),
    ("UserEmail", "userId"),
    ("UserIncomingCallNumber", "userId"),
    ("UserMattermost", "userId"),
    ("UserMicrosoftTeams", "userId"),
    ("UserNotificationEmailRollupSetting", "userId"),
    ("UserNotificationRule", "userId"),
    ("UserNotificationSetting", "userId"),
    ("UserOnCallCalendarFeed", "userId"),
    ("UserOnCallLog", "userId"),
    ("UserOnCallLogTimeline", "userId"),
    ("UserOnCallShiftReminder", "userId"),
    ("UserPush", "userId"),
    ("UserSMS", "userId"),
    ("UserSession", "userId"),
    ("UserSlack", "userId"),
    ("UserTelegram", "userId"),
    ("UserTotpAuth", "userId"),
    ("UserTwoFactorBackupCode", "userId"),
    ("UserWebAuthn", "userId"),
    ("UserWebhook", "userId"),
    ("UserWhatsApp", "userId"),
    ("WorkspaceUserAuthToken", "userId"),
];

/// The column naming the user a row of `table_name` belongs to (Node's `getUserColumn()`).
pub fn current_user_column(table_name: &str) -> Option<&'static str> {
    CURRENT_USER_COLUMNS
        .iter()
        .find(|&&(t, _)| t == table_name)
        .map(|&(_, column)| column)
}

/// All `@OwnerOnlyColumn` columns across the 10 user notification/contact tables.
pub const OWNER_ONLY_COLUMNS: &[(&str, &[&str])] = &[
    ("UserCall", &["phone", "verificationCode"]),
    ("UserEmail", &["email", "verificationCode"]),
    (
        "UserMattermost",
        &["mattermostUserId", "mattermostUserName"],
    ),
    (
        "UserMicrosoftTeams",
        &["microsoftTeamsUserId", "microsoftTeamsUserName"],
    ),
    ("UserPush", &["deviceToken"]),
    ("UserSMS", &["phone", "verificationCode"]),
    ("UserSlack", &["slackUserId", "slackUserName"]),
    (
        "UserTelegram",
        &["telegramUserHandle", "telegramChatId", "verificationCode"],
    ),
    ("UserWebhook", &["webhookUrl", "secret"]),
    ("UserWhatsApp", &["phone", "verificationCode"]),
];

/// Returns `true` if `column` on `table_name` is an `@OwnerOnlyColumn`.
pub fn is_owner_only_column(table_name: &str, column: &str) -> bool {
    OWNER_ONLY_COLUMNS
        .iter()
        .find(|&&(t, _)| t == table_name)
        .is_some_and(|&(_, cols)| cols.contains(&column))
}

/// Returns `true` if `perm` is exempt from `Owned`/`Labels` narrowing.
pub fn is_scope_exempt_permission(perm: &str) -> bool {
    SCOPE_EXEMPT_PERMISSIONS.contains(&perm)
}

/// Returns the `*AllOperationalResources` wildcard for `(table, op)`, if `table.is_operational_resource`.
pub fn operational_wildcard_for(
    table: &PgTableDescriptor,
    op: DatabaseRequestType,
) -> Option<&'static str> {
    if !table.is_operational_resource {
        return None;
    }
    OPERATIONAL_RESOURCE_WILDCARDS
        .iter()
        .find(|&&(_, kind)| kind == op)
        .map(|&(name, _)| name)
}

/// Returns `true` if `name` is a retired column on `table` (not declared by `table`).
pub fn is_retired_column(table: &PgTableDescriptor, name: &str) -> bool {
    RETIRED_COLUMNS.contains(&name) && find_column(table, name).is_none()
}

/// Returns `true` if `name` is in `EXCLUDED_COLUMNS_FOR_READ`.
pub fn is_excluded_for_read(name: &str) -> bool {
    EXCLUDED_COLUMNS_FOR_READ.contains(&name)
}

/// Returns `true` if `col` may be grouped on by `POST /<path>/count-by-group`.
pub fn is_count_by_group_column(col: &PgColumnDescriptor) -> bool {
    if col.name == "_id"
        || col.unique
        || col.hashed
        || col.encrypted
        || col.secret
        || col.shown_once
    {
        return false;
    }
    col.column_type
        .is_some_and(|ct| COUNT_BY_GROUP_COLUMN_TYPES.contains(&ct))
}

/// Returns `true` if `col` is server-owned on Create (stripped into `fields_left_out`).
pub fn is_server_owned_on_create(col: &PgColumnDescriptor) -> bool {
    col.computed
        || col.server_owned == Some("always")
        || SYSTEM_SERVER_OWNED_COLUMNS.contains(&col.name)
}

/// Columns whose value every create replaces with their default, whatever was sent
/// (`forceGetDefaultValueOnCreate`), beside the computed ones, which a create leaves out
/// anyway ([`is_server_owned_on_create`]).
const COLUMNS_DEFAULTED_ON_EVERY_CREATE: &[(&str, &str)] = &[
    ("OpenStackCloudConnectionTest", "status"),
    ("VMwareVCenterConnectionTest", "status"),
    ("XcpNgConnectionTest", "status"),
];

/// Whether a create takes no value for `col` from anyone, and so refuses none: OneUptime
/// writes its default, or its slug, over whatever was sent (`ColumnPermission
/// .checkDataColumnPermissions`).
pub fn is_replaced_on_create(table_name: &str, col: &PgColumnDescriptor) -> bool {
    col.column_type == Some("Slug")
        || COLUMNS_DEFAULTED_ON_EVERY_CREATE.contains(&(table_name, col.name))
}

/// Returns `true` if `col` of `table` is server-owned on Update (refused with `400 BadData`).
///
/// Matches Node's `ColumnsOnlyOneUptimeWrites` and `ColumnPermission`: a `computed`
/// column that declares `update` permissions (such as `IncidentTemplate.isScopedToStatusPages`,
/// which the service's `onBeforeUpdate` derives into the caller's update) is checked against
/// those permissions rather than refused as server-owned.
///
/// A column OneUptime keeps once the record exists (`ServerOwned.AfterCreate`), which Node's
/// API took on an update and its service then moved the record for, is checked against its
/// update permissions once the record's update hooks move the record as Node's service did
/// (`ou_schema_ir::AFTER_CREATE_COLUMNS_AN_UPDATE_SETS`), and refused until then (#14949).
pub fn is_server_owned_on_update(table: &PgTableDescriptor, col: &PgColumnDescriptor) -> bool {
    (col.computed && col.update_permissions().is_empty())
        || col.server_owned == Some("always")
        || is_after_create_column_kept_from_updates(table.table_name, col)
        || SYSTEM_SERVER_OWNED_COLUMNS.contains(&col.name)
}

/// Returns `true` if `table` declares at least one Markdown column (eligible for `/:id/markdown-files`).
pub fn has_markdown_columns(table: &PgTableDescriptor) -> bool {
    table
        .columns()
        .iter()
        .any(|c| c.column_type == Some("Markdown"))
}

/// Returns all `many-to-many` relation property names declared on `table` (eligible for `ListChanges`).
pub fn list_relation_columns(table: &PgTableDescriptor) -> Vec<&'static str> {
    table
        .relations()
        .iter()
        .filter(|r| r.relation_type == "many-to-many")
        .map(|r| r.property_name)
        .collect()
}

/// Looks up a relation on `table` by property name.
pub fn find_relation(
    table: &PgTableDescriptor,
    property_name: &str,
) -> Option<&'static PgRelationDescriptor> {
    table
        .relations()
        .iter()
        .find(|r| r.property_name == property_name)
}

/// Resolves the target `PgTableDescriptor` for a relation.
pub fn target_table_of(rel: &PgRelationDescriptor) -> Option<&'static PgTableDescriptor> {
    find_table(rel.target_table)
}

/// Converts a PascalCase table name into its TypeORM join-table FK column name
/// (e.g. `"Incident"` -> `"incidentId"`, `"AIAgent"` -> `"aiAgentId"`).
pub fn table_name_to_join_fk(table_name: &str) -> String {
    let chars: Vec<char> = table_name.chars().collect();
    if chars.is_empty() {
        return "id".to_string();
    }
    let mut out = String::with_capacity(table_name.len() + 2);
    // Lowercase leading uppercase run (preserving the last uppercase if followed by lowercase, e.g. AIAgent -> aiAgent)
    let mut i = 0usize;
    while i < chars.len() && chars[i].is_ascii_uppercase() {
        let next_is_lower = chars.get(i + 1).is_some_and(char::is_ascii_lowercase);
        if i > 0 && next_is_lower {
            break;
        }
        out.push(chars[i].to_ascii_lowercase());
        i += 1;
    }
    for &ch in &chars[i..] {
        out.push(ch);
    }
    out.push_str("Id");
    out
}

/// The lists whose join table names its columns otherwise than `table_name_to_join_fk` would
/// (`@JoinTable({ joinColumn, inverseJoinColumn })`): the model, the relation, the column naming
/// the model's record and the one naming the related record. A test holds every list to Node's
/// model files.
const JOIN_COLUMNS_NAMED_BY_NODE: &[(&str, &str, &str, &str)] = &[
    ("Alert", "vmwareVCenters", "alertId", "vmwareVCenterId"),
    ("Alert", "iotFleets", "alertId", "iotFleetId"),
    (
        "GlobalOIDCProject",
        "teams",
        "globalOidcProjectId",
        "teamId",
    ),
    ("GlobalSSOProject", "teams", "globalSsoProjectId", "teamId"),
    (
        "Incident",
        "vmwareVCenters",
        "incidentId",
        "vmwareVCenterId",
    ),
    ("Incident", "iotFleets", "incidentId", "iotFleetId"),
    ("IoTFleet", "labels", "iotFleetId", "labelId"),
    (
        "IoTFleetLabelRule",
        "iotFleetLabels",
        "iotFleetLabelRuleId",
        "labelId",
    ),
    (
        "IoTFleetLabelRule",
        "labelsToAdd",
        "iotFleetLabelRuleId",
        "labelId",
    ),
    (
        "IoTFleetOwnerRule",
        "iotFleetLabels",
        "iotFleetOwnerRuleId",
        "labelId",
    ),
    (
        "IoTFleetOwnerRule",
        "ownerUsers",
        "iotFleetOwnerRuleId",
        "userId",
    ),
    (
        "IoTFleetOwnerRule",
        "ownerTeams",
        "iotFleetOwnerRuleId",
        "teamId",
    ),
    (
        "Monitor",
        "dependsOnMonitors",
        "monitorId",
        "dependsOnMonitorId",
    ),
    ("Monitor", "vmwareVCenters", "monitorId", "vmwareVCenterId"),
    ("Monitor", "iotFleets", "monitorId", "iotFleetId"),
    ("ProjectOIDC", "teams", "projectOidcId", "teamId"),
    ("ProjectOIDC", "domains", "projectOidcId", "domainId"),
    ("ProjectSCIM", "teams", "projectScimId", "teamId"),
    ("ProjectSSO", "teams", "projectSsoId", "teamId"),
    ("ProjectSSO", "domains", "projectSsoId", "domainId"),
    (
        "ScheduledMaintenance",
        "vmwareVCenters",
        "scheduledMaintenanceId",
        "vmwareVCenterId",
    ),
    (
        "ScheduledMaintenance",
        "iotFleets",
        "scheduledMaintenanceId",
        "iotFleetId",
    ),
    (
        "ScheduledMaintenanceTemplate",
        "vmwareVCenters",
        "scheduledMaintenanceTemplateId",
        "vmwareVCenterId",
    ),
    (
        "ScheduledMaintenanceTemplate",
        "iotFleets",
        "scheduledMaintenanceTemplateId",
        "iotFleetId",
    ),
    (
        "StatusPageAnnouncement",
        "statusPages",
        "announcementId",
        "statusPageId",
    ),
    (
        "StatusPageAnnouncement",
        "monitors",
        "announcementId",
        "monitorId",
    ),
    (
        "StatusPageAnnouncementTemplate",
        "statusPages",
        "announcementTemplateId",
        "statusPageId",
    ),
    (
        "StatusPageAnnouncementTemplate",
        "monitors",
        "announcementTemplateId",
        "monitorId",
    ),
    ("VMwareVCenter", "labels", "vmwareVCenterId", "labelId"),
    (
        "VMwareVCenterLabelRule",
        "vmwareVCenterLabels",
        "vmwareVCenterLabelRuleId",
        "labelId",
    ),
    (
        "VMwareVCenterLabelRule",
        "labelsToAdd",
        "vmwareVCenterLabelRuleId",
        "labelId",
    ),
    (
        "VMwareVCenterOwnerRule",
        "vmwareVCenterLabels",
        "vmwareVCenterOwnerRuleId",
        "labelId",
    ),
    (
        "VMwareVCenterOwnerRule",
        "ownerUsers",
        "vmwareVCenterOwnerRuleId",
        "userId",
    ),
    (
        "VMwareVCenterOwnerRule",
        "ownerTeams",
        "vmwareVCenterOwnerRuleId",
        "teamId",
    ),
];

/// Computes `(source_fk_col, target_fk_col)` for a `many-to-many` join table: the columns its
/// model names (`JOIN_COLUMNS_NAMED_BY_NODE`), or else the ones its tables' names give.
pub fn join_table_columns(
    source_table: &PgTableDescriptor,
    rel: &PgRelationDescriptor,
) -> (String, String) {
    if let Some(&(_, _, src, dst)) =
        JOIN_COLUMNS_NAMED_BY_NODE
            .iter()
            .find(|(table, relation, _, _)| {
                *table == source_table.table_name && *relation == rel.property_name
            })
    {
        return (src.to_string(), dst.to_string());
    }
    let src = table_name_to_join_fk(source_table.table_name);
    let dst = table_name_to_join_fk(rel.target_table);
    (src, dst)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_schema_ir::SchemaIrDocument;
    use std::path::Path;

    #[test]
    fn metadata_registries_cover_real_schema_ir_tables() -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("missing Incident")?;
        assert!(is_retired_column(incident, "deletedByUserId"));
        assert!(is_retired_column(incident, "deletedByUser"));
        assert!(!is_retired_column(incident, "title"));
        assert!(is_excluded_for_read("_id"));
        assert!(is_excluded_for_read("createdAt"));
        assert!(!is_excluded_for_read("title"));
        assert_eq!(
            operational_wildcard_for(incident, DatabaseRequestType::Read),
            Some("ReadAllOperationalResources")
        );
        assert_eq!(
            operational_wildcard_for(incident, DatabaseRequestType::Update),
            Some("EditAllOperationalResources")
        );
        assert!(has_markdown_columns(incident));
        assert!(list_relation_columns(incident).contains(&"labels"));
        let labels_rel = find_relation(incident, "labels").ok_or("missing labels rel")?;
        assert_eq!(
            join_table_columns(incident, labels_rel),
            ("incidentId".to_string(), "labelId".to_string())
        );
        // A list whose join table names its columns its own way.
        let fleets = find_pg_table("IoTFleet").ok_or("missing IoTFleet")?;
        let fleet_labels = find_relation(fleets, "labels").ok_or("missing labels rel")?;
        assert_eq!(
            join_table_columns(fleets, fleet_labels),
            ("iotFleetId".to_string(), "labelId".to_string())
        );
        assert_eq!(
            target_table_of(labels_rel).map(|t| t.table_name),
            Some("Label")
        );

        let project = find_pg_table("Project").ok_or("missing Project")?;
        assert_eq!(
            operational_wildcard_for(project, DatabaseRequestType::Read),
            None
        );

        // CountByGroup column rules
        let id_col = incident.find_column("_id").ok_or("missing _id")?;
        assert!(!is_count_by_group_column(id_col));
        let state_col = incident
            .find_column("currentIncidentStateId")
            .ok_or("missing currentIncidentStateId")?;
        assert!(is_count_by_group_column(state_col));
        assert!(!is_server_owned_on_create(state_col));
        // An incident's state an update writes is held to its timeline's rule and recorded on
        // it, and a monitor's status is a status event, so their update permissions say who may
        // write them.
        assert!(!is_server_owned_on_update(incident, state_col));
        let monitor = find_pg_table("Monitor").ok_or("missing Monitor")?;
        let status_col = monitor
            .find_column("currentMonitorStatusId")
            .ok_or("missing currentMonitorStatusId")?;
        assert!(!is_server_owned_on_create(status_col));
        assert!(!is_server_owned_on_update(monitor, status_col));
        assert!(!status_col.update_permissions().is_empty());
        // No permission may update a timeline row's end, which OneUptime writes.
        let timeline = find_pg_table("IncidentStateTimeline").ok_or("missing timeline")?;
        let ends_at_col = timeline.find_column("endsAt").ok_or("missing endsAt")?;
        assert!(!is_server_owned_on_create(ends_at_col));
        assert!(is_server_owned_on_update(timeline, ends_at_col));

        let created_at = incident
            .find_column("createdAt")
            .ok_or("missing createdAt")?;
        assert!(is_server_owned_on_create(created_at));
        assert!(is_server_owned_on_update(incident, created_at));

        // Computed columns with empty update permissions stay server-owned on update,
        // while computed columns that grant update permissions (for hook-derived writes)
        // defer to their update permissions.
        let incident_number = incident
            .find_column("incidentNumber")
            .ok_or("missing incidentNumber")?;
        assert!(is_server_owned_on_create(incident_number));
        assert!(is_server_owned_on_update(incident, incident_number));

        let template = find_table("IncidentTemplate").ok_or("missing IncidentTemplate")?;
        let is_scoped = template
            .find_column("isScopedToStatusPages")
            .ok_or("missing isScopedToStatusPages")?;
        assert!(is_server_owned_on_create(is_scoped));
        assert!(!is_server_owned_on_update(template, is_scoped));

        // List order registry (5 numbered + 40 @ListOrderColumn = 45)
        assert_eq!(LIST_ORDER_SPECS.len(), 45);
        assert_eq!(NUMBERED_LIST_TABLES.len(), 5);
        let esc = list_order_spec("OnCallDutyPolicyEscalationRule").ok_or("esc")?;
        assert!(esc.is_numbered_list);
        assert_eq!(esc.column, "order");
        let site_rule = list_order_spec("NetworkSiteAssignmentRule").ok_or("site")?;
        assert!(site_rule.descending);
        assert_eq!(site_rule.column, "priority");
        assert!(list_order_spec("Incident").is_none());

        // OwnerTableRegistry & LinkTableRelation
        assert!(OwnerTableRegistry::ALL.len() >= 42);
        let inc_owner = OwnerTableRegistry::get("Incident").ok_or("inc owner")?;
        assert_eq!(inc_owner.owner_user_table, "IncidentOwnerUser");
        assert_eq!(inc_owner.owner_team_table, "IncidentOwnerTeam");
        assert_eq!(inc_owner.fk_column, "incidentId");
        assert!(!inc_owner.owned_scope_leaves_reads);
        assert!(OwnerTableRegistry::has_owner_tables("Monitor"));
        assert!(!OwnerTableRegistry::has_owner_tables("Label"));
        let probe_owner = OwnerTableRegistry::get("Probe").ok_or("probe owner")?;
        assert!(probe_owner.owned_scope_leaves_reads);

        let members_link = find_link_table_relation("Team", "members").ok_or("team members")?;
        assert_eq!(members_link.link_table, "TeamMember");
        assert!(find_link_table_relation("Incident", "members").is_none());

        // BillingPlanGateRegistry
        let mut billing = BillingPlanGateRegistry::default();
        let scim_gate = billing.get("ProjectSCIM").ok_or("scim gate")?;
        assert_eq!(
            scim_gate.required_for(DatabaseRequestType::Create),
            Some(PlanType::Scale)
        );
        let sp_scim_gate = billing
            .get("StatusPageSCIM")
            .ok_or("status page scim gate")?;
        assert_eq!(
            sp_scim_gate.required_for(DatabaseRequestType::Create),
            Some(PlanType::Scale)
        );
        let ai_gate = billing.get("AIAgent").ok_or("ai gate")?;
        assert_eq!(ai_gate.required_for(DatabaseRequestType::Read), None);
        assert_eq!(
            ai_gate.required_for(DatabaseRequestType::Create),
            Some(PlanType::Growth)
        );
        assert_eq!(
            ai_gate.required_for(DatabaseRequestType::Update),
            Some(PlanType::Growth)
        );
        assert_eq!(ai_gate.required_for(DatabaseRequestType::Delete), None);
        billing.register(
            "CustomTable",
            BillingPlanGate {
                create: Some(PlanType::Scale),
                ..BillingPlanGate::default()
            },
        );
        assert_eq!(
            billing
                .get("CustomTable")
                .and_then(|g| g.required_for(DatabaseRequestType::Create)),
            Some(PlanType::Scale)
        );

        // ParentAccessRule (@CanAccessIfCanReadOn + owner tables)
        let inc_feed = find_pg_table("IncidentFeed").ok_or("IncidentFeed")?;
        let feed_rule = parent_access_rule(inc_feed).ok_or("feed parent")?;
        assert_eq!(feed_rule.parent_table, "Incident");
        assert_eq!(feed_rule.parent_fk_column, "incidentId");
        let inc_owner_u = find_pg_table("IncidentOwnerUser").ok_or("IncidentOwnerUser")?;
        let owner_rule = parent_access_rule(inc_owner_u).ok_or("owner parent")?;
        assert_eq!(owner_rule.parent_table, "Incident");
        assert!(parent_access_rule(incident).is_none());

        // OwnerOnlyColumn & ScopeExempt & join FK helper
        assert!(is_owner_only_column("UserSMS", "phone"));
        assert!(is_owner_only_column("UserWebhook", "secret"));
        assert!(!is_owner_only_column("UserSMS", "name"));
        assert!(!is_owner_only_column("Incident", "title"));
        assert!(is_scope_exempt_permission("ProjectOwner"));
        assert!(is_scope_exempt_permission("BillingViewer"));
        assert!(!is_scope_exempt_permission("ReadIncident"));
        assert_eq!(table_name_to_join_fk("AIAgent"), "aiAgentId");
        assert_eq!(table_name_to_join_fk("Incident"), "incidentId");
        assert_eq!(table_name_to_join_fk(""), "id");

        Ok(())
    }

    #[test]
    fn a_name_no_table_has_is_searched_for_and_not_found() {
        assert_eq!(find_table("AIAgent").map(|t| t.table_name), Some("AIAgent"));
        assert!(find_table("NoSuchTable").is_none());
        assert!(find_table("").is_none());
    }

    fn rule(relation: &str, fk: &str, parent: &str) -> Option<ParentAccessRule> {
        Some(ParentAccessRule {
            parent_relation: relation.to_string(),
            parent_fk_column: fk.to_string(),
            parent_table: parent.to_string(),
        })
    }

    #[test]
    fn the_user_a_row_belongs_to_is_the_column_its_node_model_names(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for &(table_name, column) in CURRENT_USER_COLUMNS {
            let table = find_table(table_name).ok_or(table_name)?;
            assert!(
                find_column(table, column).is_some(),
                "{table_name}.{column}"
            );
        }
        // TableView.ts: @CurrentUserCanAccessRecordBy("createdByUserId"); User.ts: "_id".
        assert_eq!(current_user_column("TableView"), Some("createdByUserId"));
        assert_eq!(current_user_column("User"), Some("_id"));
        assert_eq!(current_user_column("UserEmail"), Some("userId"));
        // A model that declares none, though it has a userId column.
        assert_eq!(current_user_column("IncidentOwnerUser"), None);
        // Every model a caller may read, change or delete as themselves names its column.
        for table in ou_schema_ir::pg_tables() {
            let as_themselves = [
                table.read_permissions(),
                table.update_permissions(),
                table.delete_permissions(),
            ]
            .iter()
            .any(|perms| perms.contains(&"CurrentUser"));
            assert!(
                !as_themselves || current_user_column(table.table_name).is_some(),
                "{}",
                table.table_name
            );
        }
        Ok(())
    }

    #[test]
    fn parent_rules_are_the_ones_the_node_models_declare() -> Result<(), Box<dyn std::error::Error>>
    {
        for (child, _) in CAN_ACCESS_IF_CAN_READ_ON {
            assert!(find_table(child).is_some(), "{child} is not a table");
        }
        // StatusPageOIDC.ts: @CanAccessIfCanReadOn("statusPage").
        let oidc = find_table("StatusPageOIDC").ok_or("StatusPageOIDC")?;
        assert_eq!(
            parent_access_rule(oidc),
            rule("statusPage", "statusPageId", "StatusPage")
        );
        // These models declare none: reading them needs no read on a parent.
        for child in [
            "MonitorSecret",
            "OnCallDutyPolicyScheduleLayer",
            "OnCallDutyPolicyScheduleLayerUser",
        ] {
            let table = find_table(child).ok_or(child)?;
            assert_eq!(parent_access_rule(table), None, "{child}");
        }
        // StatusPageAnnouncement.ts names a many-to-many parent ("statusPages"),
        // which no rule follows yet.
        let announcement = find_table("StatusPageAnnouncement").ok_or("announcement")?;
        assert_eq!(
            find_relation(announcement, "statusPages").map(|r| r.relation_type),
            Some("many-to-many")
        );
        assert_eq!(parent_access_rule(announcement), None);
        Ok(())
    }

    #[test]
    fn billing_plan_gate_registry_matches_schema_ir_and_scim_scale_access(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let ir_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema-ir/schema-ir.json.gz");
        let doc = SchemaIrDocument::from_gzip_path(&ir_path)?;
        let registry = BillingPlanGateRegistry::default();

        let parse_opt = |raw: Option<&str>| -> Option<PlanType> { raw.and_then(PlanType::parse) };
        let mut expected_tables = 0usize;
        let mut expected_columns = 0usize;

        for model in &doc.postgres_models {
            if let Some(ref tb) = model.table_billing_access_control {
                expected_tables += 1;
                let expected_gate = BillingPlanGate {
                    create: parse_opt(tb.create.as_deref()),
                    read: parse_opt(tb.read.as_deref()),
                    update: parse_opt(tb.update.as_deref()),
                    delete: parse_opt(tb.delete.as_deref()),
                };
                assert_eq!(
                    registry.get(&model.table_name),
                    Some(expected_gate),
                    "table billing gate mismatch for {}",
                    model.table_name
                );
                assert_eq!(
                    registry.is_readable_below_plan(&model.table_name),
                    tb.readable_below_plan,
                    "readableBelowPlan mismatch for {}",
                    model.table_name
                );
                assert_eq!(
                    registry.delete_stays_gated(&model.table_name),
                    tb.delete_stays_gated,
                    "deleteStaysGated mismatch for {}",
                    model.table_name
                );
            }
            for col in &model.columns {
                if let Some(ref cb) = col.billing_access_control {
                    expected_columns += 1;
                    let expected_col = ColumnBillingPlanGate {
                        create: parse_opt(cb.create.as_deref()),
                        read: parse_opt(cb.read.as_deref()),
                        update: parse_opt(cb.update.as_deref()),
                    };
                    assert_eq!(
                        registry.get_column(&model.table_name, &col.name),
                        Some(expected_col),
                        "column billing gate mismatch for {}.{}",
                        model.table_name,
                        col.name
                    );
                }
            }
        }

        assert_eq!(registry.table_count(), expected_tables);
        assert_eq!(registry.column_count(), expected_columns);
        assert!(expected_tables >= 111);
        assert!(expected_columns >= 80);

        // Verify strict plan tier ordering Free < Growth < Scale < Enterprise.
        assert!(PlanType::Free < PlanType::Growth);
        assert!(PlanType::Growth < PlanType::Scale);
        assert!(PlanType::Scale < PlanType::Enterprise);

        // Both ProjectSCIM and StatusPageSCIM require Scale (so Scale & Enterprise are allowed,
        // while Free & Growth are refused).
        for scim_table in ["ProjectSCIM", "StatusPageSCIM"] {
            let gate = registry.get(scim_table).ok_or(scim_table)?;
            let req = gate
                .required_for(DatabaseRequestType::Create)
                .ok_or("expected Scale requirement")?;
            assert_eq!(req, PlanType::Scale);
            assert!(!PlanType::Free.satisfies(req));
            assert!(!PlanType::Growth.satisfies(req));
            assert!(PlanType::Scale.satisfies(req));
            assert!(PlanType::Enterprise.satisfies(req));
            assert!(registry.is_readable_below_plan(scim_table));
            assert!(!registry.delete_stays_gated(scim_table));
        }

        // ApiKeyPermission is the one table where delete stays gated.
        assert!(registry.delete_stays_gated("ApiKeyPermission"));
        Ok(())
    }
}
