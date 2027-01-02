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

use crate::metadata::{
    find_table, operational_wildcard_for, parent_list_rule, OwnerTableEntry, OwnerTableRegistry,
};
use crate::project_references::{resolve_reference_id, resolve_reference_ids};
use crate::props::{DatabaseRequestType, DbError, InteractionProps};
use crate::query::{OwnerTables, ScopePredicate};
use crate::rbac::{HeldPermissions, RbacEngine};
use crate::service::PgService;
use ou_config::each_once;
use ou_schema_ir::PgTableDescriptor;
use ou_wire::LIMIT_MAX;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// A model whose records take their owners from another's (`OwnedThroughMetadata`, as
/// `OwnedScopePermission.getOwnedThrough` reads it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnedThrough {
    /// The model's table: `"MonitorProbe"`.
    pub table_name: &'static str,
    /// The column its rows name the record they take their owners from by: `"monitorId"` - or the
    /// relation listing such records, where a row can have several (`is_list`): `"statusPages"`.
    pub key: &'static str,
    /// A second column naming one, for a model whose rows belong to two of them alike: the other
    /// end of a link between two network devices. A row is reached through either, and stays on
    /// one the caller or their teams own.
    pub or_key: Option<&'static str>,
    /// The other record its rows may take their owners from instead, of a kind of its own: a user
    /// override is on an on-call policy, or on an on-call schedule. A row names one of the two, and
    /// is reached through, and put only on, one the caller or their teams own.
    pub or_on: Option<OtherOwner>,
    /// Whether `key` lists the records. A row is reached through any one of them, and is put only
    /// on ones the caller or their teams own.
    pub is_list: bool,
    /// The tables of the kinds it takes its owners from: `["Monitor"]`.
    pub parents: &'static [&'static str],
    /// Whether it is an owner table of its parent (`MonitorOwnerUser`), which Node reads off the
    /// owner table registry, rather than a model that declares its parent (`@OwnedThrough`).
    pub is_owner_table: bool,
    /// Whether a row whose key names the project itself, the records of no owner (the
    /// unattributed telemetry), is the project's (`includeProjectScope`): every grant scoped to
    /// Owned reaches it.
    pub includes_project_scope: bool,
    /// Whether a row whose key names no record at all is the project's (`includeUnattributed`):
    /// every grant scoped to Owned reaches it, and may make or leave one.
    pub includes_unattributed: bool,
    /// What its rows say of the record their key names, for a model whose key may name one of a
    /// kind without owners, or one that nobody could tell.
    pub says_kind: Option<SaysKind>,
}

/// The other record a model's rows may take their owners from, instead of their parent
/// ([`OwnedThrough::or_on`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OtherOwner {
    /// The column its rows name it by: `"onCallDutyPolicyScheduleId"`.
    pub key: &'static str,
    /// The table of its kind, as the one parent of a row that names it:
    /// `["OnCallDutyPolicySchedule"]`.
    pub parents: &'static [&'static str; 1],
}

/// How the rows of a model say what kind of record they are about ([`OwnedThrough::says_kind`]).
/// A row that says none is about something nobody could tell: no grant limited to owners or to
/// labels reaches it, a block with labels leaves it out, and so does a read for everyone who may
/// see a subject where an owner or a label sets anything apart from one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SaysKind {
    /// The column that holds the kind, by its table: `"resourceType"`.
    pub column: &'static str,
    /// The kinds it may hold that have no owners, the project itself among them: every grant
    /// scoped to Owned reaches the rows about one.
    pub without_owners: &'static [&'static str],
}

impl SaysKind {
    /// The rows that say one of `kinds`.
    pub(crate) fn one_of(&self, kinds: impl Iterator<Item = &'static str>) -> ScopePredicate {
        ScopePredicate::ColumnIn {
            column: self.column.to_string(),
            values: kinds.map(ToString::to_string).collect(),
        }
    }
}

/// The kind of a row that is about the project itself, and about no resource of it.
pub const ABOUT_THE_PROJECT: &str = "Project";

impl OwnedThrough {
    /// The same, of a model whose `key` lists the records its rows take their owners from.
    pub const fn naming_a_list(self) -> Self {
        Self {
            is_list: true,
            ..self
        }
    }

    /// The same, of a model whose rows belong to two such records alike: `or_key` names the other.
    pub const fn or(self, or_key: &'static str) -> Self {
        Self {
            or_key: Some(or_key),
            ..self
        }
    }

    /// The same, of a model whose rows may name another record instead, of another kind: `key`
    /// names it.
    pub const fn or_on(self, key: &'static str, parents: &'static [&'static str; 1]) -> Self {
        Self {
            or_on: Some(OtherOwner { key, parents }),
            ..self
        }
    }

    /// What its rows name the records they take their owners from by: `key`, and the second where
    /// there is one, of the same kind or of another.
    pub fn keys(&self) -> impl Iterator<Item = &'static str> {
        std::iter::once(self.key)
            .chain(self.or_key)
            .chain(self.or_on.map(|other| other.key))
    }

    /// The tables of the kinds `key`, one of its [`Self::keys`], names a record of.
    pub fn parents_named_by(&self, key: &str) -> &'static [&'static str] {
        match self.or_on.filter(|other| other.key == key) {
            Some(other) => other.parents,
            None => self.parents,
        }
    }

    /// The tables of every kind its rows take their owners from, whichever key names it.
    fn every_parent(&self) -> impl Iterator<Item = &'static str> {
        let others: &'static [&'static str] = match self.or_on {
            Some(other) => other.parents,
            None => &[],
        };
        self.parents.iter().chain(others).copied()
    }

    /// The records `row` names as the ones it takes its owners from.
    pub(crate) fn named_by(&self, row: &Map<String, Value>) -> Vec<String> {
        if self.is_list {
            let named = row.get(self.key);
            return named.map(resolve_reference_ids).unwrap_or_default();
        }
        self.keys()
            .filter_map(|key| row.get(key).and_then(resolve_reference_id))
            .collect()
    }

    /// The same, with the rows naming the project itself kept for the project (`includeProjectScope`).
    pub const fn including_project_scope(self) -> Self {
        Self {
            includes_project_scope: true,
            ..self
        }
    }

    /// The same, with the rows naming no record kept for the project (`includeUnattributed`).
    pub const fn including_unattributed(self) -> Self {
        Self {
            includes_unattributed: true,
            ..self
        }
    }

    /// The same, of a model whose rows say what kind of record their key names.
    pub const fn saying_the_kind(self, says_kind: SaysKind) -> Self {
        Self {
            says_kind: Some(says_kind),
            ..self
        }
    }

    /// The kinds of record its key may name: its parents, and those without owners that its rows
    /// say they are about.
    pub fn kinds(&self) -> impl Iterator<Item = &'static str> {
        self.kinds_named_by(self.key)
    }

    /// The kinds of record `key`, one of its [`Self::keys`], may name.
    pub fn kinds_named_by(&self, key: &str) -> impl Iterator<Item = &'static str> {
        let without_owners: &'static [&'static str] =
            self.says_kind.map_or(&[], |says| says.without_owners);
        self.parents_named_by(key)
            .iter()
            .chain(without_owners)
            .copied()
    }
}

macro_rules! declared {
    ($table:literal, $key:literal, $($parent:literal),+ $(,)?) => {
        OwnedThrough {
            table_name: $table,
            key: $key,
            or_key: None,
            or_on: None,
            is_list: false,
            parents: &[$($parent),+],
            is_owner_table: false,
            includes_project_scope: false,
            includes_unattributed: false,
            says_kind: None,
        }
    };
}

macro_rules! owner_table {
    ($table:literal, $key:literal, $parent:literal) => {
        OwnedThrough {
            table_name: $table,
            key: $key,
            or_key: None,
            or_on: None,
            is_list: false,
            parents: &[$parent],
            is_owner_table: true,
            includes_project_scope: false,
            includes_unattributed: false,
            says_kind: None,
        }
    };
}

/// Every model that takes its owners from another, in the order Node lists its models
/// (`AllModelTypes`), which is the order `getTablesOwnedThrough` names them in. Whatever is read
/// through a record with owners belongs here
/// (`what_is_read_through_a_record_with_owners_takes_its_owners_from_one`), and whatever has to
/// name one (`what_has_to_name_a_record_with_owners_takes_its_owners_from_it`).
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
    declared!("DataSecurityIssue", "dataStoreId", "DataStore"),
    declared!("DataStoreAccess", "dataStoreId", "DataStore"),
    declared!("DataStoreFinding", "dataStoreId", "DataStore"),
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
    )
    .or_on("onCallDutyPolicyScheduleId", &["OnCallDutyPolicySchedule"]),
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
    declared!("StatusPageResource", "statusPageId", "StatusPage"),
    declared!("StatusPageMonitorRule", "statusPageId", "StatusPage"),
    declared!("StatusPageMonitorGroupRule", "statusPageId", "StatusPage"),
    declared!("StatusPageAnnouncement", "statusPages", "StatusPage")
        .naming_a_list()
        .including_unattributed(),
    declared!(
        "StatusPageAnnouncementTemplate",
        "statusPages",
        "StatusPage"
    )
    .naming_a_list()
    .including_unattributed(),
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
    declared!("RunbookExecution", "runbookId", "Runbook"),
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
        "WorkspaceUserGroup",
        "onCallDutyPolicySchedules",
        "OnCallDutyPolicySchedule"
    )
    .naming_a_list(),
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
    declared!(
        "AIInsight",
        "resourceId",
        "Service",
        "Monitor",
        "NetworkDevice",
        "ServiceLevelObjective",
        "Host",
        "DockerHost",
        "PodmanHost",
        "KubernetesCluster",
        "ProxmoxCluster",
        "OpenStackCloud",
        "CephCluster",
        "StorageArray",
        "DockerSwarmCluster",
        "VMwareVCenter",
        "XcpNgPool",
        "IoTFleet",
        "ServerlessFunction",
        "CloudResource",
        "RumApplication",
        "DatabaseServer",
        "DataStore",
        "DataPipeline",
        "DataAsset"
    )
    .saying_the_kind(SaysKind {
        column: "resourceType",
        without_owners: &[ABOUT_THE_PROJECT, "CloudAccount"],
    }),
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
    )
    .including_project_scope(),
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
    declared!("HostLogSession", "hostId", "Host"),
    declared!("CloudResourceFeed", "cloudResourceId", "CloudResource"),
    declared!("ServiceFeed", "serviceId", "Service"),
    declared!("TelemetrySourceMap", "serviceId", "Service"),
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
    declared!(
        "NetworkDeviceDiagnostic",
        "networkDeviceId",
        "NetworkDevice"
    ),
    declared!("NetworkDeviceLink", "fromDeviceId", "NetworkDevice").or("toDeviceId"),
    declared!(
        "NetworkEndpoint",
        "attachedNetworkDeviceId",
        "NetworkDevice"
    ),
    declared!("NetworkInterface", "networkDeviceId", "NetworkDevice"),
    owner_table!("NetworkSiteOwnerTeam", "networkSiteId", "NetworkSite"),
    owner_table!("NetworkSiteOwnerUser", "networkSiteId", "NetworkSite"),
    declared!("NetworkSiteLink", "fromSiteId", "NetworkSite").or("toSiteId"),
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
    declared!("OpenStackBudget", "openStackCloudId", "OpenStackCloud"),
    declared!("OpenStackCloudCheck", "openStackCloudId", "OpenStackCloud"),
    declared!(
        "OpenStackProjectNotice",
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
    declared!("IoTDeviceCredential", "iotFleetId", "IoTFleet"),
    owner_table!("CephClusterOwnerTeam", "cephClusterId", "CephCluster"),
    owner_table!("CephClusterOwnerUser", "cephClusterId", "CephCluster"),
    owner_table!("StorageArrayOwnerTeam", "storageArrayId", "StorageArray"),
    owner_table!("StorageArrayOwnerUser", "storageArrayId", "StorageArray"),
    owner_table!("XcpNgPoolOwnerTeam", "xcpNgPoolId", "XcpNgPool"),
    owner_table!("XcpNgPoolOwnerUser", "xcpNgPoolId", "XcpNgPool"),
    owner_table!("VMwareVCenterOwnerTeam", "vmwareVCenterId", "VMwareVCenter"),
    owner_table!("VMwareVCenterOwnerUser", "vmwareVCenterId", "VMwareVCenter"),
    declared!(
        "VMwareHealthRuleOverride",
        "vmwareVCenterId",
        "VMwareVCenter"
    ),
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
    declared!(
        "RumProductAnalyticsSavedView",
        "rumApplicationId",
        "RumApplication"
    ),
    declared!("RumSessionPin", "rumApplicationId", "RumApplication"),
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
    match owned_through(table_name) {
        Some(model) => model.keys().all(|key| leaves_reads_of(model, key)),
        None => is_read_by_all(table_name),
    }
}

/// Whether the Owned scope leaves reads of a kind alone: other records are set up with its records.
fn is_read_by_all(kind: &str) -> bool {
    OwnerTableRegistry::get(kind).is_some_and(|entry| entry.owned_scope_leaves_reads)
}

/// Whether the Owned scope leaves alone reads of the rows of `model` that name the record they take
/// their owners from by `key`: a record of a kind whose own reads it leaves alone. Of a model whose
/// rows name records of two kinds ([`OwnedThrough::or_on`]) it may narrow the ones and leave the
/// others: the overrides of an on-call policy, and those of a schedule.
fn leaves_reads_of(model: &OwnedThrough, key: &str) -> bool {
    let parents = model.parents_named_by(key);
    !parents.is_empty() && parents.iter().all(|kind| is_read_by_all(kind))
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
            model.table_name != table.table_name
                && model.every_parent().any(|kind| kind == table.table_name)
        })
        .filter_map(|model| Some((model, find_table(model.table_name)?)));
    for (model, model_table) in owned_through {
        let operations = narrowed(
            model_table,
            &[
                DatabaseRequestType::Create,
                DatabaseRequestType::Read,
                DatabaseRequestType::Update,
                DatabaseRequestType::Delete,
            ],
        );
        let naming_it = model
            .keys()
            .filter(|key| model.parents_named_by(key).contains(&table.table_name));
        tables.extend(naming_it.map(|key| {
            let mut operations = operations.clone();
            if leaves_reads_of(model, key) {
                operations.retain(|op| *op != DatabaseRequestType::Read);
            }
            TableOwnedThrough {
                table_name: model_table.table_name,
                key,
                operations,
            }
        }));
    }
    tables
}

/// The owner tables of a kind with owners of its own, as a condition reads them.
fn owner_tables_of(entry: OwnerTableEntry) -> OwnerTables {
    OwnerTables {
        user_table: entry.owner_user_table.to_string(),
        team_table: entry.owner_team_table.to_string(),
        fk_column: entry.fk_column.to_string(),
    }
}

/// The rows of `table`, which names a list of parents (`OwnedThrough::is_list`), that are on one
/// the caller (`user_id`) or one of `team_ids` owns - and, where the project keeps them, on none.
fn on_an_owned_parent(
    table: &PgTableDescriptor,
    model: &OwnedThrough,
    user_id: Option<Uuid>,
    team_ids: &[Uuid],
) -> ScopePredicate {
    let Some(list) = parent_list_rule(table) else {
        return ScopePredicate::False;
    };
    let mut reached = Vec::new();
    if let Some(entry) = OwnerTableRegistry::get(&list.parent_table) {
        reached.push(ScopePredicate::ParentListReadable {
            join_table: list.join_table.clone(),
            child_fk: list.child_fk.clone(),
            parent_fk: list.parent_fk,
            parent_table: list.parent_table,
            parent_predicates: vec![owned_by(entry, user_id, team_ids.to_vec())],
            on_one: true,
            is_live: true,
        });
    }
    if model.includes_unattributed {
        reached.push(ScopePredicate::LinkedToNothing {
            join_table: list.join_table,
            source_fk: list.child_fk,
        });
    }
    ScopePredicate::Or(reached)
}

/// The records of a kind with owners of its own that `user_id` or one of `team_ids` owns.
fn owned_by(entry: OwnerTableEntry, user_id: Option<Uuid>, team_ids: Vec<Uuid>) -> ScopePredicate {
    ScopePredicate::OwnedByGrant {
        owner_user_table: entry.owner_user_table.to_string(),
        owner_team_table: entry.owner_team_table.to_string(),
        fk_column: entry.fk_column.to_string(),
        user_id,
        grant_team_ids: team_ids,
    }
}

/// The records of `table` a grant scoped to Owned reaches, as a condition on its rows (Node's
/// `OwnedScopePermission.getOwnedRecordsCondition`): the ones the caller (`user_id`) or one of
/// `team_ids` - the teams of the grant's rows, never the caller's other teams - owns. A kind
/// with owners of its own is narrowed by its id; a model that takes its owners from a parent
/// (`owned_through`), by the key naming the parent - or either of the two keys of a link, or of an
/// override - owned by owner rows of the request's project, with the rows naming the project itself
/// or no record at all where the model keeps those for the project, and those that say they are
/// about a kind without owners. A read reaches every row that names a record of a kind whose own
/// reads the scope leaves alone: an override of any on-call schedule, as the schedule itself. A
/// model with owners but no owner tables to read them from, and a parent kind without any, reach no
/// record.
pub fn owned_records_condition(
    table: &PgTableDescriptor,
    props: &InteractionProps,
    op: DatabaseRequestType,
    user_id: Option<Uuid>,
    team_ids: Vec<Uuid>,
) -> ScopePredicate {
    if let Some(model) = owned_through(table.table_name) {
        if model.is_list {
            return on_an_owned_parent(table, model, user_id, &team_ids);
        }
        let project_id = props
            .normalized_tenant_id()
            .and_then(|id| Uuid::parse_str(&id).ok());
        let named_by = |key: &str| ScopePredicate::InOwnedRecords {
            column: key.to_string(),
            kinds: model
                .parents_named_by(key)
                .iter()
                .filter_map(|kind| OwnerTableRegistry::get(kind))
                .map(owner_tables_of)
                .collect(),
            user_id,
            grant_team_ids: team_ids.clone(),
            project_id,
            also_ids: project_id
                .filter(|_| model.includes_project_scope)
                .into_iter()
                .collect(),
            or_null: model.includes_unattributed,
        };
        // The rows on the other record, whoever owns it, for a read the scope leaves alone.
        let read_by_all = model
            .or_on
            .filter(|other| op == DatabaseRequestType::Read && leaves_reads_of(model, other.key));
        let mut reached: Vec<ScopePredicate> = model
            .keys()
            .map(|key| match read_by_all.filter(|other| other.key == key) {
                Some(other) => ScopePredicate::ParentReadable {
                    child_fk_column: other.key.to_string(),
                    parent_table: other.parents[0].to_string(),
                    parent_predicates: Vec::new(),
                },
                None => named_by(key),
            })
            .collect();
        reached.extend(
            model
                .says_kind
                .map(|says| says.one_of(says.without_owners.iter().copied())),
        );
        return match reached.len() {
            1 => reached.remove(0),
            _ => ScopePredicate::Or(reached),
        };
    }
    match OwnerTableRegistry::get(table.table_name) {
        Some(entry) => owned_by(entry, user_id, team_ids),
        None => ScopePredicate::False,
    }
}

/// The refusal of an update that puts a record of `table` under a parent its editor does not own.
pub(crate) fn not_kept_under_an_owned_parent(
    table: &PgTableDescriptor,
    model: &OwnedThrough,
) -> DbError {
    DbError::NotAuthorized(format!(
        "Your access lets you change {} only to keep them under the {} you or your teams own.",
        table.plural_name,
        parents_plural_name(model)
    ))
}

/// The teams of the caller's rows that grant `op` on `table`, each once in the order they come,
/// when every one of those rows is scoped to Owned and the scope narrows `op` on the model's
/// records (Node's `OwnedScopePermission.isLimitedToOwnedRecords` and `getOwningTeamIds`, and
/// `CreateScopePermission.getWriteScope`'s `isOwnedOnly` on a create); `None` otherwise: a row
/// that reaches more than what its holder owns, no row at all, or nothing for the scope to narrow.
/// A permission the caller holds globally - `Public` and `CurrentUser`, which every caller holds,
/// among them - grants as a row over the whole project does, as Node reads the rows of the
/// caller's global permissions.
pub fn owned_only_team_ids(
    table: &PgTableDescriptor,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> Option<Vec<Uuid>> {
    let accepted = RbacEngine::table_permissions(table, op);
    owned_only_team_ids_for_permissions(table, props, op, accepted)
}

/// Like [`owned_only_team_ids`], evaluated against an explicit permission list `accepted`
/// (such as a column's update permissions, mirroring Node's
/// `OwnedScopePermission.getOwnedOnlyTeamIdsForPermissions`): used where the table's own
/// operation list contains `CurrentUser`, while a specific column (such as
/// `TeamMember.inviteeName`) is granted only through owned-scoped project permissions.
pub fn owned_only_team_ids_for_permissions(
    table: &PgTableDescriptor,
    props: &InteractionProps,
    op: DatabaseRequestType,
    accepted: &[&str],
) -> Option<Vec<Uuid>> {
    if !is_narrowed(table, props, op) {
        return None;
    }
    let held = RbacEngine::held_permissions_for(props, props.normalized_tenant_id().as_deref());
    owned_only_teams(table, op, accepted, &held)
}

/// [`owned_only_team_ids`], by what the caller is known to hold.
pub(crate) fn owned_only_team_ids_held(
    table: &PgTableDescriptor,
    props: &InteractionProps,
    op: DatabaseRequestType,
    held: &HeldPermissions,
) -> Option<Vec<Uuid>> {
    if !is_narrowed(table, props, op) {
        return None;
    }
    owned_only_teams(table, op, RbacEngine::table_permissions(table, op), held)
}

/// Whether the Owned scope narrows what `op` by `props` reaches of `table`'s records at all.
fn is_narrowed(
    table: &PgTableDescriptor,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> bool {
    !props.is_root && !props.is_master_admin && narrows_records(table, op)
}

fn owned_only_teams(
    table: &PgTableDescriptor,
    op: DatabaseRequestType,
    accepted: &[&str],
    held: &HeldPermissions,
) -> Option<Vec<Uuid>> {
    let wildcard = crate::rbac::column_wildcard_for(table, op, accepted);
    let rows = held.matching_allow_rows(accepted, wildcard);
    let usable_wildcard = wildcard.filter(|wildcard| !held.blocked.contains(*wildcard));
    let reaches_project = accepted
        .iter()
        .copied()
        .chain(usable_wildcard)
        .any(|permission| held.allowed_project_wide.contains(permission));
    if rows.is_empty() || reaches_project || !rows.iter().all(|row| row.is_owned_scoped()) {
        return None;
    }
    let mut team_ids = Vec::new();
    for row in rows {
        let team = row.team_id.as_deref().map(str::trim);
        if let Some(team_id) = team.and_then(|team| Uuid::parse_str(team).ok()) {
            if !team_ids.contains(&team_id) {
                team_ids.push(team_id);
            }
        }
    }
    Some(team_ids)
}

/// Whether every row of the caller's that grants `op` on `table` is scoped to Owned, whether
/// the scope narrows the model's records or not (Node's
/// `OwnedScopePermission.isGrantedOnlyAsOwned`): a custom role is given to teams of every owner,
/// so a grant limited to the teams someone owns may not change one. False for the server itself,
/// a master admin, a caller with no row granting it, and one whose rows reach the whole project.
pub fn is_granted_only_as_owned(
    table: &PgTableDescriptor,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> bool {
    if props.is_root || props.is_master_admin {
        return false;
    }
    let held = RbacEngine::held_permissions_for(props, props.normalized_tenant_id().as_deref());
    let accepted = RbacEngine::table_permissions(table, op);
    let wildcard = operational_wildcard_for(table, op);
    let rows = held.matching_allow_rows(accepted, wildcard);
    let usable_wildcard = wildcard.filter(|wildcard| !held.blocked.contains(*wildcard));
    let reaches_project = accepted
        .iter()
        .copied()
        .chain(usable_wildcard)
        .any(|permission| held.allowed_project_wide.contains(permission));
    !rows.is_empty() && !reaches_project && rows.iter().all(|row| row.is_owned_scoped())
}

/// What a refusal calls the records `model` takes its owners from: its first parent's plural name
/// (Node's `CreateScopePermission.getOwnedParentPluralName`).
pub(crate) fn parents_plural_name(model: &OwnedThrough) -> &'static str {
    plural_name_of(model.parents)
}

/// The same, in a refusal of `row`: the kind it names a record of, where the model's rows name one
/// of two kinds ([`OwnedThrough::or_on`]).
pub(crate) fn parents_plural_name_of(
    model: &OwnedThrough,
    row: &Map<String, Value>,
) -> &'static str {
    let other = model
        .or_on
        .filter(|other| row.get(other.key).and_then(resolve_reference_id).is_some());
    plural_name_of(other.map_or(model.parents, |other| other.parents))
}

/// The plural name of the first of `kinds`, or plain records.
fn plural_name_of(kinds: &[&str]) -> &'static str {
    kinds
        .first()
        .and_then(|kind| find_table(kind))
        .map_or("records", |kind| kind.plural_name)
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

impl RecordOwners {
    /// Whether the caller or one of the teams asked about owns the record.
    pub(crate) fn has_any(&self) -> bool {
        self.is_owned_by_caller || !self.team_ids.is_empty()
    }
}

/// JavaScript's `trim()`.
fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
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

/// The ids a write names, each once, in lower case.
fn ids_named(ids: &[String]) -> HashSet<String> {
    let ids = ids.iter().map(|id| js_trim(id).to_lowercase());
    ids.filter(|id| !id.is_empty()).collect()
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
        let ids = resource_ids.iter().map(|id| js_trim(id).to_lowercase());
        let ids = each_once(ids.filter(|id| is_valid_uuid(id)));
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

    /// Of `parent_ids`, the parents a create or an update names for `model`, the ones the caller
    /// may not put a record under on grants scoped to Owned (Node's `CreateScopePermission
    /// .isOwnedParent`): neither they nor one of `team_ids` own it, read in the request's project,
    /// it is none of `owned_parent_ids` - the parents they are to own once the create it comes
    /// with is saved - and not the project itself, where the model keeps its rows for the project.
    async fn parents_not_owned(
        &self,
        model: &OwnedThrough,
        parent_ids: &HashSet<String>,
        props: &InteractionProps,
        (team_ids, owned_parent_ids): (&[Uuid], &[String]),
    ) -> Result<HashSet<String>, DbError> {
        let mut not_owned = parent_ids.clone();
        for pending in owned_parent_ids {
            not_owned.remove(&js_trim(pending).to_lowercase());
        }
        let project = props.normalized_tenant_id();
        if let Some(project) = project.filter(|_| model.includes_project_scope) {
            not_owned.remove(&project);
        }
        let team_ids: Vec<String> = team_ids.iter().map(Uuid::to_string).collect();
        for kind in model.every_parent().filter_map(find_table) {
            if not_owned.is_empty() {
                break;
            }
            let asked: Vec<String> = not_owned.iter().cloned().collect();
            let owners = self.owners_of(kind, props, &team_ids, &asked).await?;
            not_owned.retain(|id| !owners.get(id).is_some_and(RecordOwners::has_any));
        }
        Ok(not_owned)
    }

    /// Whether every ID in `parent_ids` is owned by the caller or by one of `team_ids` for the
    /// parent tables `table` is owned through (Node's `OwnedScopePermission.getOwnedIds` check
    /// for column-level owned-scope guards like `TeamMember.inviteeName`).
    pub async fn are_all_owned_parents(
        &self,
        table: &PgTableDescriptor,
        parent_ids: &[String],
        props: &InteractionProps,
        team_ids: &[Uuid],
    ) -> Result<bool, DbError> {
        let Some(model) = owned_through(table.table_name) else {
            return Ok(true);
        };
        let named = ids_named(parent_ids);
        if named.is_empty() {
            return Ok(false);
        }
        let not_owned = self
            .parents_not_owned(model, &named, props, (team_ids, &[][..]))
            .await?;
        Ok(not_owned.is_empty())
    }

    /// Whether the caller may put a record under `parent_ids`, which a write names for `model`:
    /// every one of a list is theirs, and one of the two that a link has (`OwnedThrough::or_key`).
    /// No parent at all is let through only where records of no parent belong to the project.
    pub(crate) async fn are_owned_parents(
        &self,
        model: &OwnedThrough,
        parent_ids: &[String],
        props: &InteractionProps,
        owners: (&[Uuid], &[String]),
    ) -> Result<bool, DbError> {
        let named = ids_named(parent_ids);
        if named.is_empty() {
            return Ok(model.includes_unattributed);
        }
        let not_owned = self.parents_not_owned(model, &named, props, owners).await?;
        Ok(match model.or_key {
            Some(_) => not_owned.len() < named.len(),
            None => not_owned.is_empty(),
        })
    }

    /// Whether a record under `parent_ids` is one a grant scoped to Owned reaches: one of them is
    /// owned, or there is none and the project keeps such records.
    pub(crate) async fn is_under_an_owned_parent(
        &self,
        model: &OwnedThrough,
        parent_ids: &[String],
        props: &InteractionProps,
        team_ids: &[Uuid],
    ) -> Result<bool, DbError> {
        let named = ids_named(parent_ids);
        if named.is_empty() {
            return Ok(model.includes_unattributed);
        }
        let owners = (team_ids, &[][..]);
        let not_owned = self.parents_not_owned(model, &named, props, owners).await?;
        Ok(not_owned.len() < named.len())
    }

    /// Node's `CreateScopePermission.checkOwnedCreate`, on a record as it will be saved: a caller
    /// every grant of whose to create it is scoped to Owned creates only a record they will own.
    /// A kind whose creator becomes its owner is created only by a person; a model that takes its
    /// owners from a parent (an owner table's resource among them), only under parents the
    /// caller or the teams of those grants own, or `owned_parent_ids` (`are_owned_parents`).
    /// On any other model the scope has nothing to narrow. Root and master admin callers are left
    /// alone.
    pub(crate) async fn check_owned_create(
        &self,
        table: &PgTableDescriptor,
        data: &Map<String, Value>,
        props: &InteractionProps,
        owned_parent_ids: &[String],
    ) -> Result<(), DbError> {
        if props.is_root || props.is_master_admin {
            return Ok(());
        }
        let Some(team_ids) = owned_only_team_ids(table, props, DatabaseRequestType::Create) else {
            return Ok(());
        };
        // A kind whose creator becomes one of its owners is created only by a person; any other
        // create the scope narrows names the parent it takes its owners from (`narrows_records`).
        let named_parent = owned_through(table.table_name)
            .filter(|_| !OwnerTableRegistry::has_owner_tables(table.table_name));
        let Some(model) = named_parent else {
            return match props.user_id.as_deref().filter(|id| !id.is_empty()) {
                Some(_) => Ok(()),
                None => Err(DbError::NotAuthorized(format!(
                    "Your access lets you create only the {} you own, and only a person can own one.",
                    table.plural_name
                ))),
            };
        };
        let named = model.named_by(data);
        if self
            .are_owned_parents(model, &named, props, (&team_ids, owned_parent_ids))
            .await?
        {
            return Ok(());
        }
        let parents = parents_plural_name_of(model, data);
        Err(DbError::NotAuthorized(if model.is_owner_table {
            format!("Your access lets you add owners only to the {parents} you or your teams own.")
        } else {
            format!(
                "Your access lets you create {} only for the {parents} you or your teams own.",
                table.plural_name
            )
        }))
    }

    /// Node's `CreateScopePermission.checkOwnedUpdate`: an update every grant of whose is scoped
    /// to Owned, of a model that takes its owners from a parent, that writes the parent - by its
    /// key or the relation over it - may name only a parent its caller or the teams of those
    /// grants own (`are_owned_parents`), as a create may. An update that leaves the parent alone,
    /// and one a grant reaching more than what its holder owns lets through, are not asked. Root
    /// and master admin callers are left alone. Of a list of parents only the ones it adds are
    /// asked about (`check_owned_parents_added`), and a link by what its rows name once written
    /// (`check_an_end_stays_owned`).
    pub(crate) async fn check_owned_update(
        &self,
        table: &PgTableDescriptor,
        data: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        if props.is_root || props.is_master_admin {
            return Ok(());
        }
        let named_by_one_key = |model: &&OwnedThrough| !model.is_list && model.or_key.is_none();
        let Some(model) = owned_through(table.table_name).filter(named_by_one_key) else {
            return Ok(());
        };
        let relation = table
            .relations()
            .iter()
            .find(|relation| relation.join_column == Some(model.key))
            .map(|relation| relation.property_name);
        let writes_parent =
            data.contains_key(model.key) || relation.is_some_and(|name| data.contains_key(name));
        if !writes_parent {
            return Ok(());
        }
        let Some(team_ids) = owned_only_team_ids(table, props, DatabaseRequestType::Update) else {
            return Ok(());
        };
        let parent_id = data
            .get(model.key)
            .and_then(resolve_reference_id)
            .or_else(|| {
                relation
                    .and_then(|name| data.get(name))
                    .and_then(resolve_reference_id)
            });
        let named: Vec<String> = parent_id.into_iter().collect();
        self.check_owned_parents(table, model, &named, props, &team_ids)
            .await
    }

    /// The same for a model that names a list of parents (`OwnedThrough::is_list`), of the parents
    /// `added` that an update gives a row: an announcement goes on another page only when its
    /// editor or the teams of those grants own that page. The ones it is on already may stay.
    pub(crate) async fn check_owned_parents_added(
        &self,
        table: &PgTableDescriptor,
        added: &[String],
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        if props.is_root || props.is_master_admin {
            return Ok(());
        }
        let Some(model) = owned_through(table.table_name).filter(|model| model.is_list) else {
            return Ok(());
        };
        let Some(team_ids) = owned_only_team_ids(table, props, DatabaseRequestType::Update) else {
            return Ok(());
        };
        self.check_owned_parents(table, model, added, props, &team_ids)
            .await
    }

    /// Refuses an update that puts a record under one of `named` that is owned by neither the
    /// caller nor one of `team_ids`.
    async fn check_owned_parents(
        &self,
        table: &PgTableDescriptor,
        model: &OwnedThrough,
        named: &[String],
        props: &InteractionProps,
        team_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if self
            .are_owned_parents(model, named, props, (team_ids, &[]))
            .await?
        {
            return Ok(());
        }
        Err(not_kept_under_an_owned_parent(table, model))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::parent_access_rule;
    use crate::props::{PermissionScope, UserPermission, UserTenantAccessPermission, UserType};
    use crate::service::{InMemoryPgExecutor, PgServiceConfig};
    use ou_schema_ir::pg_tables;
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

    fn table(name: &str) -> Result<&'static PgTableDescriptor, &'static str> {
        find_table(name).ok_or("no such table")
    }

    fn uuid(id: &str) -> Result<Uuid, uuid::Error> {
        Uuid::parse_str(id)
    }

    /// An Owned grant reaches the rows naming the records its holder owns, by the key a model
    /// takes its owners through (with the rows the model keeps for the project), a kind's own
    /// records by their id, and nothing of a model with owners but no owner tables.
    #[test]
    fn an_owned_grant_reaches_rows_by_the_parent_they_name_or_by_their_own_id(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let props = caller_with(Vec::new());
        let (user, team, project) = (uuid(CALLER)?, uuid(TEAM)?, uuid(PROJECT)?);
        let condition = |name: &str, props: &InteractionProps| -> Result<_, String> {
            Ok(owned_records_condition(
                table(name)?,
                props,
                DatabaseRequestType::Read,
                Some(user),
                vec![team],
            ))
        };
        let monitors = OwnerTables {
            user_table: "MonitorOwnerUser".to_string(),
            team_table: "MonitorOwnerTeam".to_string(),
            fk_column: "monitorId".to_string(),
        };
        assert_eq!(
            condition("MonitorProbe", &props)?,
            ScopePredicate::InOwnedRecords {
                column: "monitorId".to_string(),
                kinds: vec![monitors],
                user_id: Some(user),
                grant_team_ids: vec![team],
                project_id: Some(project),
                also_ids: Vec::new(),
                or_null: false,
            }
        );
        // The project's own rows: naming the project, or no record at all.
        let kept = |predicate| match predicate {
            ScopePredicate::InOwnedRecords {
                project_id,
                also_ids,
                or_null,
                ..
            } => Some((project_id, also_ids, or_null)),
            _ => None,
        };
        assert_eq!(kept(ScopePredicate::False), None);
        let exceptions = kept(condition("TelemetryException", &props)?);
        assert_eq!(exceptions, Some((Some(project), vec![project], false)));
        let mut anywhere = props.clone();
        anywhere.tenant_id = None;
        let exceptions = kept(condition("TelemetryException", &anywhere)?);
        assert_eq!(exceptions, Some((None, Vec::new(), false)));
        // An insight about a kind that has no owners, beside those about what is owned.
        let ScopePredicate::Or(reached) = condition("AIInsight", &props)? else {
            return Err("one condition".into());
        };
        let [ScopePredicate::InOwnedRecords {
            column,
            kinds,
            also_ids,
            or_null: false,
            ..
        }, without_owners] = &reached[..]
        else {
            return Err(format!("{reached:?}").into());
        };
        assert_eq!((column.as_str(), kinds.len()), ("resourceId", 23));
        assert!(also_ids.is_empty());
        assert_eq!(
            *without_owners,
            ScopePredicate::ColumnIn {
                column: "resourceType".to_string(),
                values: vec!["Project".to_string(), "CloudAccount".to_string()],
            }
        );
        // A parent kind with no owner tables gives nothing to own a row by.
        let notes = condition("SecurityCaseNote", &props)?;
        assert!(matches!(notes, ScopePredicate::InOwnedRecords { kinds, .. } if kinds.is_empty()));
        assert_eq!(
            condition("Monitor", &props)?,
            ScopePredicate::OwnedByGrant {
                owner_user_table: "MonitorOwnerUser".to_string(),
                owner_team_table: "MonitorOwnerTeam".to_string(),
                fk_column: "monitorId".to_string(),
                user_id: Some(user),
                grant_team_ids: vec![team],
            }
        );
        assert_eq!(condition("Label", &props)?, ScopePredicate::False);

        // The two flags, as the list sets them on a model.
        let probes = *owned_through("MonitorProbe").ok_or("MonitorProbe")?;
        assert!(!probes.includes_project_scope && !probes.includes_unattributed);
        let kept = probes.including_project_scope().including_unattributed();
        assert!(kept.includes_project_scope && kept.includes_unattributed);
        assert_eq!((kept.table_name, kept.key), (probes.table_name, probes.key));
        Ok(())
    }

    /// A user override is on an on-call policy, or on an on-call schedule (#16273). An Owned grant
    /// writes the ones on a policy or a schedule its holder owns. It reads those of any schedule, as
    /// it reads any schedule, and of the policies the ones owned.
    #[test]
    fn an_owned_grant_reaches_an_override_through_its_policy_or_its_schedule(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const POLICY: &str = "onCallDutyPolicyId";
        const SCHEDULE: &str = "onCallDutyPolicyScheduleId";
        let props = caller_with(Vec::new());
        let (user, team, project) = (uuid(CALLER)?, uuid(TEAM)?, uuid(PROJECT)?);
        let overrides = table("OnCallDutyPolicyUserOverride")?;
        let model = owned_through(overrides.table_name).ok_or("the overrides")?;
        assert_eq!(model.keys().collect::<Vec<_>>(), [POLICY, SCHEDULE]);
        assert_eq!(model.parents_named_by(POLICY), ["OnCallDutyPolicy"]);
        assert_eq!(
            model.parents_named_by(SCHEDULE),
            ["OnCallDutyPolicySchedule"]
        );
        assert_eq!(
            model.kinds_named_by(SCHEDULE).collect::<Vec<_>>(),
            ["OnCallDutyPolicySchedule"]
        );
        assert_eq!(
            model.kinds().collect::<Vec<_>>(),
            model.kinds_named_by(POLICY).collect::<Vec<_>>()
        );

        let owned = |column: &str, kind: &str| ScopePredicate::InOwnedRecords {
            column: column.to_string(),
            kinds: vec![OwnerTables {
                user_table: format!("{kind}OwnerUser"),
                team_table: format!("{kind}OwnerTeam"),
                fk_column: column.to_string(),
            }],
            user_id: Some(user),
            grant_team_ids: vec![team],
            project_id: Some(project),
            also_ids: Vec::new(),
            or_null: false,
        };
        let of_any_schedule = ScopePredicate::ParentReadable {
            child_fk_column: SCHEDULE.to_string(),
            parent_table: "OnCallDutyPolicySchedule".to_string(),
            parent_predicates: Vec::new(),
        };
        let owned_policy = owned(POLICY, "OnCallDutyPolicy");
        let owned_schedule = owned(SCHEDULE, "OnCallDutyPolicySchedule");
        for (op, on_a_schedule) in [
            (DatabaseRequestType::Read, &of_any_schedule),
            (DatabaseRequestType::Create, &owned_schedule),
            (DatabaseRequestType::Update, &owned_schedule),
            (DatabaseRequestType::Delete, &owned_schedule),
        ] {
            assert_eq!(
                owned_records_condition(overrides, &props, op, Some(user), vec![team]),
                ScopePredicate::Or(vec![owned_policy.clone(), on_a_schedule.clone()]),
                "{op:?}"
            );
        }
        // Not every override may be read by whoever may read one.
        assert!(!leaves_reads_alone(overrides.table_name));
        assert!(leaves_reads_alone("OnCallDutyPolicySchedule"));

        // Which of them an owner of each may do what to: a schedule's owner does not decide who
        // reads its overrides.
        let through = |kind: &str| -> Result<_, String> {
            Ok(tables_owned_through(table(kind)?)
                .into_iter()
                .filter(|owned| owned.table_name == overrides.table_name)
                .map(|owned| (owned.key, owned.operations))
                .collect::<Vec<_>>())
        };
        let writes = [
            DatabaseRequestType::Create,
            DatabaseRequestType::Update,
            DatabaseRequestType::Delete,
        ];
        let of_policies = through("OnCallDutyPolicy")?;
        assert_eq!(of_policies.len(), 1);
        assert_eq!(of_policies[0].0, POLICY);
        assert!(of_policies[0].1.contains(&DatabaseRequestType::Read));
        let of_schedules = through("OnCallDutyPolicySchedule")?;
        assert_eq!(of_schedules.len(), 1);
        assert_eq!(of_schedules[0].0, SCHEDULE);
        assert!(!of_schedules[0].1.contains(&DatabaseRequestType::Read));
        for (_, operations) in [&of_policies[0], &of_schedules[0]] {
            assert!(
                writes.iter().all(|op| operations.contains(op)),
                "{operations:?}"
            );
        }

        // What a refusal says one is put on: the kind it names.
        for (named, kind) in [
            (json!({ SCHEDULE: MONITOR }), "On-Call Schedules"),
            (
                json!({ SCHEDULE: null, POLICY: MONITOR }),
                "On-Call Policies",
            ),
            (json!({}), "On-Call Policies"),
        ] {
            assert_eq!(
                parents_plural_name_of(model, &row(named.clone())),
                kind,
                "{named}"
            );
        }
        Ok(())
    }

    /// Only the overrides name one of two kinds, and no record is reached through them: what is
    /// read through a record with one kind of parent would be read through half of its rows.
    #[test]
    fn no_record_is_owned_or_read_through_one_that_names_two_kinds() {
        let of_two_kinds: Vec<&OwnedThrough> = OWNED_THROUGH
            .iter()
            .filter(|model| model.or_on.is_some())
            .collect();
        assert_eq!(
            of_two_kinds
                .iter()
                .map(|model| model.table_name)
                .collect::<Vec<_>>(),
            ["OnCallDutyPolicyUserOverride"]
        );
        for model in of_two_kinds {
            assert!(
                !OWNED_THROUGH
                    .iter()
                    .any(|other| other.every_parent().any(|kind| kind == model.table_name)),
                "{} is owned through",
                model.table_name
            );
            for table in pg_tables() {
                assert!(
                    !table
                        .relations()
                        .iter()
                        .any(|relation| relation.target_table == model.table_name),
                    "{} names {}",
                    table.table_name,
                    model.table_name
                );
            }
        }
    }

    /// A write is limited to owned records when every row granting it is scoped to Owned and
    /// the scope narrows it; the teams it reaches are those rows' own, each once.
    #[test]
    fn a_write_is_owned_only_when_every_row_granting_it_is_scoped_to_owned(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let monitors = table("Monitor")?;
        let update = DatabaseRequestType::Update;
        let owned =
            |team: Option<&str>| team_row("EditProjectMonitor", PermissionScope::Owned, team);
        let upper = TEAM.to_uppercase();
        let props = caller_with(vec![
            owned(Some(TEAM)),
            owned(Some(&upper)),
            owned(None),
            owned(Some("not-a-team")),
            owned(Some(OTHER_TEAM)),
        ]);
        let teams = owned_only_team_ids(monitors, &props, update);
        assert_eq!(teams, Some(vec![uuid(TEAM)?, uuid(OTHER_TEAM)?]));
        let wider = caller_with(vec![
            owned(Some(TEAM)),
            team_row("EditProjectMonitor", PermissionScope::All, None),
        ]);
        assert_eq!(owned_only_team_ids(monitors, &wider, update), None);
        assert_eq!(
            owned_only_team_ids(monitors, &caller_with(Vec::new()), update),
            None
        );
        let labels = caller_with(vec![team_row(
            "EditLabel",
            PermissionScope::Owned,
            Some(TEAM),
        )]);
        assert_eq!(owned_only_team_ids(table("Label")?, &labels, update), None);
        // StatusPageSubscriber no longer grants Public create on the generic BaseAPI
        // (public subscriptions go through the verified subscribe route), so an owned-scoped
        // CreateStatusPageSubscriber grant stays scoped to the caller's team.
        let subscribes = caller_with(vec![team_row(
            "CreateStatusPageSubscriber",
            PermissionScope::Owned,
            Some(TEAM),
        )]);
        let subscribers = table("StatusPageSubscriber")?;
        let create = DatabaseRequestType::Create;
        assert_eq!(
            owned_only_team_ids(subscribers, &subscribes, create),
            Some(vec![uuid(TEAM)?])
        );
        // A permission set that includes Public is never narrowed to owned teams.
        assert_eq!(
            owned_only_team_ids_for_permissions(
                subscribers,
                &subscribes,
                create,
                &["Public", "CreateStatusPageSubscriber"],
            ),
            None
        );
        Ok(())
    }

    /// Whether a permission adds, changes or deletes records of `table`: what only OneUptime
    /// writes has none.
    fn is_written(table: &PgTableDescriptor) -> bool {
        [
            DatabaseRequestType::Create,
            DatabaseRequestType::Update,
            DatabaseRequestType::Delete,
        ]
        .iter()
        .any(|op| !RbacEngine::table_permissions(table, *op).is_empty())
    }

    /// The columns that have to name a record with owners whose table is no part of it.
    const NO_PART_OF: &[(&str, &str)] = &[
        // The probe that runs a test, a scan or a capture is picked.
        ("HostConnectionTest", "probeId"),
        ("NetworkDeviceDiscoveryScan", "probeId"),
        ("OpenStackCloudConnectionTest", "probeId"),
        ("PacketCapture", "probeId"),
        ("StorageArrayConnectionTest", "probeId"),
        ("VMwareVCenterConnectionTest", "probeId"),
        ("XcpNgConnectionTest", "probeId"),
        // The team a rule belongs to: a rule's own check says who changes it.
        ("AlertEpisodeOnCallRuleOwningTeam", "teamId"),
        ("AlertOnCallRuleOwningTeam", "teamId"),
        ("IncidentEpisodeOnCallRuleOwningTeam", "teamId"),
        ("IncidentOnCallRuleOwningTeam", "teamId"),
        ("IncidentOwnerRuleOwningTeam", "teamId"),
        ("WorkspaceNotificationRuleOwningTeam", "teamId"),
        // The rules that sort every network device into sites are the project's.
        ("NetworkSiteAssignmentRule", "siteId"),
    ];

    /// What has to name a record with owners, and has none of its own, takes its owners from it,
    /// however it is read - but for what only names one (`NO_PART_OF`).
    #[test]
    fn what_has_to_name_a_record_with_owners_takes_its_owners_from_it() {
        let has_owner_tables = OwnerTableRegistry::has_owner_tables;
        let mut named_only: Vec<(&str, &str)> = Vec::new();
        for table in pg_tables().iter().filter(|table| is_written(table)) {
            if has_owner_tables(table.table_name) {
                continue;
            }
            let listed = owned_through(table.table_name);
            for relation in table.relations() {
                let key = relation.join_column.and_then(|key| table.find_column(key));
                let Some(key) = key.filter(|key| key.required || !key.nullable) else {
                    continue;
                };
                if !has_owner_tables(relation.target_table) {
                    continue;
                }
                if NO_PART_OF.contains(&(table.table_name, key.name)) {
                    named_only.push((table.table_name, key.name));
                    assert_eq!(listed, None, "{}", table.table_name);
                } else {
                    assert!(listed.is_some(), "{} by {}", table.table_name, key.name);
                }
            }
        }
        // Each reason is still needed, and a second key is one the rows have to have too.
        named_only.sort_unstable();
        let mut reasons = NO_PART_OF.to_vec();
        reasons.sort_unstable();
        assert_eq!(named_only, reasons);
        for model in OWNED_THROUGH.iter().filter(|model| model.or_key.is_some()) {
            for key in model.keys() {
                let column = find_table(model.table_name).and_then(|table| table.find_column(key));
                let is_named = column.is_some_and(|column| column.required && !column.nullable);
                assert!(is_named, "{} by {key}", model.table_name);
            }
        }
    }

    /// What is read through a record with owners takes its owners from one, so a grant scoped to
    /// Owned keeps to them - but for what only OneUptime writes, which no permission adds,
    /// changes or deletes.
    #[test]
    fn what_is_read_through_a_record_with_owners_takes_its_owners_from_one() {
        for table in pg_tables().iter().filter(|table| is_written(table)) {
            let parent = parent_access_rule(table)
                .map(|rule| rule.parent_table)
                .or_else(|| parent_list_rule(table).map(|list| list.parent_table));
            if parent.is_some_and(|kind| OwnerTableRegistry::has_owner_tables(&kind)) {
                assert!(
                    owned_through(table.table_name).is_some(),
                    "{}",
                    table.table_name
                );
            }
        }
        // A list names the parents its rows are read through.
        for model in OWNED_THROUGH.iter().filter(|model| model.is_list) {
            let list = find_table(model.table_name).and_then(parent_list_rule);
            assert_eq!(
                list.map(|list| (list.parent_relation, vec![list.parent_table])),
                Some((
                    model.key.to_string(),
                    model.parents.iter().map(ToString::to_string).collect()
                )),
                "{}",
                model.table_name
            );
        }
    }

    /// What a row may say it is about: a kind with owners is one of the parents, by which it is
    /// weighed, and each of the others is a table of its own project that has none.
    #[test]
    fn a_kind_a_row_may_say_has_owners_only_as_a_parent() {
        let mut saying = 0;
        for model in OWNED_THROUGH {
            let Some(says) = model.says_kind else {
                assert!(model.kinds().eq(model.parents.iter().copied()));
                continue;
            };
            saying += 1;
            let table = find_table(model.table_name);
            let column = table.and_then(|table| table.find_column(says.column));
            assert!(
                column.is_some_and(|column| column.nullable),
                "{}",
                says.column
            );
            for parent in model.parents {
                assert!(OwnerTableRegistry::has_owner_tables(parent), "{parent}");
            }
            for kind in says.without_owners {
                assert!(!OwnerTableRegistry::has_owner_tables(kind), "{kind}");
                let is_of_a_project = find_table(kind).is_some_and(|table| {
                    *kind == ABOUT_THE_PROJECT || table.tenant_column == Some("projectId")
                });
                assert!(is_of_a_project, "{kind}");
            }
            let kinds: HashSet<_> = model.kinds().collect();
            assert_eq!(kinds.len(), model.parents.len() + says.without_owners.len());
        }
        assert_eq!(saying, 1);
    }

    /// A refusal names the records a model takes its owners from by its first parent's plural
    /// name, and plain records where it has none to name.
    #[test]
    fn a_refusal_names_the_parents_by_the_first_ones_plural() -> Result<(), String> {
        let probes = owned_through("MonitorProbe").ok_or("MonitorProbe")?;
        assert_eq!(parents_plural_name(probes), "Monitors");
        let orphan = OwnedThrough {
            table_name: "Orphan",
            key: "parentId",
            or_key: None,
            or_on: None,
            is_list: false,
            parents: &[],
            is_owner_table: false,
            includes_project_scope: false,
            includes_unattributed: false,
            says_kind: None,
        };
        assert_eq!(parents_plural_name(&orphan), "records");
        let unknown = OwnedThrough {
            parents: &["NoSuchTable"],
            ..orphan
        };
        assert_eq!(parents_plural_name(&unknown), "records");
        Ok(())
    }

    fn refused(message: &str) -> Result<(), DbError> {
        Err(DbError::NotAuthorized(message.to_string()))
    }

    /// A create every grant of which is scoped to Owned makes only a record its creator will
    /// own, as Node's `checkOwnedCreate` holds it: under a parent the caller or the grant's team
    /// owns in the project, however the parent is written; an owner row only on such a parent;
    /// a record of a kind with owners only by a person. Root, a master admin and a grant over
    /// the whole project are not asked.
    #[tokio::test]
    async fn an_owned_create_names_a_parent_its_caller_or_the_grants_team_owns(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let service = service_with_owners();
        let probes = table("MonitorProbe")?;
        let creates = |team| {
            caller_with(vec![team_row(
                "CreateMonitorProbe",
                PermissionScope::Owned,
                Some(team),
            )])
        };
        let naming = |value: Value| row(json!({ "monitorId": value }));
        let props = creates(TEAM);
        let padded = format!(" {} ", MONITOR.to_uppercase());
        for value in [
            json!(MONITOR),
            json!(padded),
            json!({ "_id": MONITOR }),
            json!({ "_type": "ObjectID", "value": MONITOR }),
        ] {
            service
                .check_owned_create(probes, &naming(value), &props, &[])
                .await?;
        }
        // Owned by another team, and by the caller only in another project: by that team's
        // grant alone. No parent at all: refused.
        let refusal = "Your access lets you create Monitor Probes only for the Monitors you or your teams own.";
        let elsewhere = naming(json!(OTHER_MONITOR));
        assert_eq!(
            service
                .check_owned_create(probes, &elsewhere, &props, &[])
                .await,
            refused(refusal)
        );
        service
            .check_owned_create(probes, &elsewhere, &creates(OTHER_TEAM), &[])
            .await?;
        let none = Map::new();
        assert_eq!(
            service.check_owned_create(probes, &none, &props, &[]).await,
            refused(refusal)
        );

        let mut root = props.clone();
        root.is_root = true;
        service
            .check_owned_create(probes, &elsewhere, &root, &[])
            .await?;
        let mut master_admin = props.clone();
        master_admin.is_master_admin = true;
        service
            .check_owned_create(probes, &elsewhere, &master_admin, &[])
            .await?;
        let wide = caller_with(vec![UserPermission::allow("CreateMonitorProbe")]);
        service
            .check_owned_create(probes, &elsewhere, &wide, &[])
            .await?;

        // An owner row, said as adding an owner.
        let owner_rows = table("MonitorOwnerTeam")?;
        let adds = caller_with(vec![team_row(
            "CreateMonitorOwnerTeam",
            PermissionScope::Owned,
            Some(TEAM),
        )]);
        let checked = service
            .check_owned_create(owner_rows, &elsewhere, &adds, &[])
            .await;
        let refusal = "Your access lets you add owners only to the Monitors you or your teams own.";
        assert_eq!(checked, refused(refusal));

        // A kind whose creator becomes one of its owners: made by a person alone.
        let monitors = table("Monitor")?;
        let makes = caller_with(vec![team_row(
            "CreateProjectMonitor",
            PermissionScope::Owned,
            Some(TEAM),
        )]);
        service
            .check_owned_create(monitors, &none, &makes, &[])
            .await?;
        let refusal =
            "Your access lets you create only the Monitors you own, and only a person can own one.";
        for user_id in [None, Some(String::new())] {
            let mut key = makes.clone();
            key.user_id = user_id;
            assert_eq!(
                service.check_owned_create(monitors, &none, &key, &[]).await,
                refused(refusal)
            );
        }

        // A record kept for the project: one naming the project itself.
        let exceptions = table("TelemetryException")?;
        let reports = caller_with(vec![team_row(
            "CreateTelemetryException",
            PermissionScope::Owned,
            Some(TEAM),
        )]);
        let for_project = row(json!({ "primaryEntityId": PROJECT }));
        service
            .check_owned_create(exceptions, &for_project, &reports, &[])
            .await?;
        Ok(())
    }

    /// An update every grant of which is scoped to Owned keeps a record under a parent its
    /// caller or the grant's team owns, as Node's `checkOwnedUpdate` holds it: the parent it
    /// names by the key or the relation over it, in any shape, or none where the model keeps
    /// such records for the project. An update that leaves the parent alone, a grant over the
    /// whole project, root, a master admin and a model owned through nothing are not asked.
    #[tokio::test]
    async fn an_owned_update_keeps_a_record_under_a_parent_the_caller_or_the_team_owns(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const SERVICE: &str = "a8000000-0000-4000-8000-000000000001";
        const OTHER_SERVICE: &str = "a8000000-0000-4000-8000-000000000002";
        let exec = Arc::new(InMemoryPgExecutor::new());
        exec.seed_row(
            "ServiceOwnerTeam",
            row(
                json!({ "_id": "a9000000-0000-4000-8000-000000000001", "projectId": PROJECT,
                "serviceId": SERVICE, "teamId": TEAM }),
            ),
        );
        let service = PgService::new(exec, PgServiceConfig::default());
        let rules = table("MetricPipelineRule")?;
        let props = caller_with(vec![team_row(
            "EditProjectMetricPipelineRule",
            PermissionScope::Owned,
            Some(TEAM),
        )]);
        for kept in [
            json!({ "serviceId": SERVICE }),
            json!({ "service": { "_id": SERVICE } }),
            json!({ "service": SERVICE }),
            json!({ "serviceId": "", "service": SERVICE }),
            json!({ "name": "Renamed" }),
        ] {
            service
                .check_owned_update(rules, &row(kept), &props)
                .await?;
        }
        let refusal = "Your access lets you change Metric Pipeline Rules only to keep them under the Services you or your teams own.";
        for moved in [
            json!({ "serviceId": OTHER_SERVICE }),
            json!({ "service": { "_id": OTHER_SERVICE } }),
            json!({ "serviceId": null }),
            json!({ "service": null }),
        ] {
            let checked = service.check_owned_update(rules, &row(moved), &props).await;
            assert_eq!(checked, refused(refusal));
        }

        let moved = row(json!({ "serviceId": OTHER_SERVICE }));
        let mut root = props.clone();
        root.is_root = true;
        service.check_owned_update(rules, &moved, &root).await?;
        let mut master_admin = props.clone();
        master_admin.is_master_admin = true;
        service
            .check_owned_update(rules, &moved, &master_admin)
            .await?;
        let wide = caller_with(vec![UserPermission::allow("EditProjectMetricPipelineRule")]);
        service.check_owned_update(rules, &moved, &wide).await?;
        service
            .check_owned_update(table("Monitor")?, &moved, &props)
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn the_owners_of_many_records_are_asked_in_a_time_in_line_with_their_number(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let service = PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig::default(),
        );
        let monitors = find_table("Monitor").ok_or("Monitor")?;
        let ids = ou_testkit::very_many_ids();
        let props = InteractionProps::for_user(CALLER, Some(PROJECT));
        let owners = service.owners_of(monitors, &props, &[], &ids).await?;
        assert_eq!(owners.len(), ids.len());
        Ok(())
    }
}
