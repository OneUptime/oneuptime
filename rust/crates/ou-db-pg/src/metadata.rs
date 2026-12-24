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

mod owners_and_billing;
#[cfg(test)]
mod tests;

pub use owners_and_billing::*;

use crate::props::DatabaseRequestType;
use ou_schema_ir::{
    find_pg_table, is_after_create_column_kept_from_updates, pg_tables, PgColumnDescriptor,
    PgRelationDescriptor, PgTableDescriptor,
};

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

/// Whether an update that sends the column empty leaves what it holds: a form shows a secret as an
/// empty field.
pub(crate) fn keeps_its_value_when_sent_empty(column: &PgColumnDescriptor) -> bool {
    column.encrypted || column.hashed || column.secret || column.shown_once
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

impl ListOrderSpec {
    /// The columns that say which of two rows at one number is read first, the lowest value first.
    pub(crate) const fn ties(self) -> &'static [&'static str] {
        if self.is_numbered_list {
            &["_id"]
        } else {
            &["createdAt", "_id"]
        }
    }
}

pub(super) const SCOPE_PROJECT: &[&str] = &["projectId"];
pub(super) const SCOPE_STATUS_PAGE: &[&str] = &["statusPageId"];
pub(super) const SCOPE_CLOUD_COST_VIEW: &[&str] = &["cloudCostViewId"];
pub(super) const SCOPE_INCOMING_CALL_POLICY: &[&str] = &["incomingCallPolicyId"];
pub(super) const SCOPE_LOG_PIPELINE: &[&str] = &["logPipelineId"];
pub(super) const SCOPE_TRACE_PIPELINE: &[&str] = &["tracePipelineId"];
pub(super) const SCOPE_PROJECT_EVENT_TYPE: &[&str] = &["projectId", "eventType"];
pub(super) const SCOPE_ON_CALL_POLICY: &[&str] = &["onCallDutyPolicyId"];
pub(super) const SCOPE_ON_CALL_SCHEDULE: &[&str] = &["onCallDutyPolicyScheduleId"];
pub(super) const SCOPE_ON_CALL_LAYER: &[&str] = &["onCallDutyPolicyScheduleLayerId"];
pub(super) const SCOPE_STATUS_PAGE_GROUP: &[&str] = &["statusPageId", "statusPageGroupId"];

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
pub(super) const CAN_ACCESS_IF_CAN_READ_ON: &[(&str, &str)] = &[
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
pub(super) const PARENT_READ_OPTIONAL: &[&str] = &[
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
pub(super) const CURRENT_USER_COLUMNS: &[(&str, &str)] = &[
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
pub(super) const COLUMNS_DEFAULTED_ON_EVERY_CREATE: &[(&str, &str)] = &[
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

/// The column a record keeps the values of its custom fields in, by each field's name.
pub const CUSTOM_FIELDS_COLUMN: &str = "customFields";

/// Each kind of record that holds custom fields (Node's `CUSTOM_FIELD_RECORD_KINDS`): its name in
/// the address of a file such a field holds, the table of its records, and the table that defines
/// the fields. A template holds values for the fields of what it creates.
pub const CUSTOM_FIELD_RECORD_KINDS: [(&str, &str, &str); 14] = [
    ("incident", "Incident", "IncidentCustomField"),
    (
        "incident-template",
        "IncidentTemplate",
        "IncidentCustomField",
    ),
    ("alert", "Alert", "AlertCustomField"),
    ("monitor", "Monitor", "MonitorCustomField"),
    ("monitor-template", "MonitorTemplate", "MonitorCustomField"),
    (
        "scheduled-maintenance",
        "ScheduledMaintenance",
        "ScheduledMaintenanceCustomField",
    ),
    (
        "scheduled-maintenance-template",
        "ScheduledMaintenanceTemplate",
        "ScheduledMaintenanceCustomField",
    ),
    ("status-page", "StatusPage", "StatusPageCustomField"),
    (
        "on-call-duty-policy",
        "OnCallDutyPolicy",
        "OnCallDutyPolicyCustomField",
    ),
    ("team", "Team", "TeamCustomField"),
    ("team-member", "ProjectUserProfile", "TeamMemberCustomField"),
    (
        "inventory-item",
        "InventoryItem",
        "InventoryItemCustomField",
    ),
    ("security-case", "SecurityCase", "SecurityCaseCustomField"),
    ("service", "Service", "ServiceCustomField"),
];

/// The table that defines the custom fields of `table`'s records, where they hold any.
pub fn custom_field_definition_table(table: &PgTableDescriptor) -> Option<&'static str> {
    CUSTOM_FIELD_RECORD_KINDS
        .iter()
        .find(|(_, records, _)| *records == table.table_name)
        .map(|(_, _, definitions)| *definitions)
}

/// The columns of `table` that hold Markdown, in the order the model declares them.
pub fn markdown_columns(table: &PgTableDescriptor) -> Vec<&'static str> {
    let is_markdown = |name: &&'static str| {
        find_column(table, name).is_some_and(|column| column.column_type == Some("Markdown"))
    };
    table
        .field_order()
        .iter()
        .copied()
        .filter(is_markdown)
        .collect()
}

/// Whether the records of `table` can show pictures in Markdown (Node's `canShowMarkdownFiles`):
/// records of a project with a Markdown column, or with custom fields, any of which may be one.
pub fn can_show_markdown_files(table: &PgTableDescriptor) -> bool {
    table.tenant_column.is_some()
        && (custom_field_definition_table(table).is_some() || !markdown_columns(table).is_empty())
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
pub(super) const JOIN_COLUMNS_NAMED_BY_NODE: &[(&str, &str, &str, &str)] = &[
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
