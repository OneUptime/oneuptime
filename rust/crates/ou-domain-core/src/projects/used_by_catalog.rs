//! Declarative `UsedBy` relation catalog covering all 9 `UsedByRecordKind` kinds and
//! all 42 `UsedByRelation` definitions matching Node's `UsedBy.ts` and `UsedByService.ts`
//! (`#6813`, `#14411`, `#16381`).

use super::*;

#[derive(Clone, Copy)]
pub(super) enum MemberQuery {
    /// Standard M2M join table with `(owner_col, ref_col)` (no `projectId`/`deletedAt` columns).
    M2mJoin {
        join_table: &'static str,
        owner_col: &'static str,
        ref_col: &'static str,
    },
    /// Union across multiple M2M join tables (e.g. SLO burn-rate rules alert + incident policies).
    AnyM2mJoin(&'static [(&'static str, &'static str, &'static str)]),
    /// `*OwnerTeam` model table with `("projectId", "deletedAt", "teamId", owner_col)`.
    OwnerTeam {
        join_table: &'static str,
        owner_col: &'static str,
    },
    /// Model table with direct FK column pointing to the target IDs (e.g. `serviceLevelObjectiveId`).
    DirectFk { fk_col: &'static str },
    /// Model table with JSONB column whose text contains any of the target UUIDs.
    JsonContains { json_col: &'static str },
    /// Escalation rule join table (`OnCallDutyPolicyEscalationRuleSchedule` / `*Team`) with
    /// `"deletedAt"` and `"projectId"`.
    EscalationJoin {
        join_table: &'static str,
        ref_col: &'static str,
    },
    /// Monitor's status pages: direct `StatusPageResource.monitorId` OR transitive via
    /// `MonitorGroupResource` -> `StatusPageResource.monitorGroupId`.
    MonitorStatusPages,
    /// Monitor's upcoming/ongoing scheduled maintenance (`ScheduledMaintenanceMonitor` filtered by
    /// `ScheduledMaintenanceStartUtil` waiting/in-progress state order).
    MonitorScheduledMaintenance,
    /// Service's SLOs: SLOs measuring any non-archived monitor watching the service.
    ServiceSlos,
    /// Status page's open incidents respecting `showIncidentsOnStatusPage`, `onlyShowScopedIncidents`,
    /// `isScopedToStatusPages`, `isVisibleOnStatusPage`, `isPrivate`, and unresolved state order.
    StatusPageOpenIncidents,
    /// Status page's upcoming/ongoing scheduled maintenance respecting
    /// `showScheduledMaintenanceEventsOnStatusPage`, `isVisibleOnStatusPage`, and `publishOnStatusPageAt`.
    StatusPageMaintenance,
    /// Monitor group's status pages via `StatusPageResource.monitorGroupId`.
    MonitorGroupStatusPages,
    /// Monitor group's SLOs: SLOs measuring any monitor in the group.
    MonitorGroupSlos,
    /// Monitor's groups via `MonitorGroupResource.monitorId`.
    MonitorGroups,
}

#[derive(Clone, Copy)]
pub(super) enum DetailKind {
    None,
    ScheduleEscalationRules,
    TeamEscalationRules,
}

#[derive(Clone, Copy)]
pub(super) struct MemberSpec {
    pub(super) row_kind: &'static str,
    pub(super) row_table: &'static str,
    pub(super) name_col: &'static str,
    pub(super) number_col: Option<&'static str>,
    pub(super) sort_col: Option<&'static str>,
    pub(super) sort_desc: bool,
    pub(super) link_id_col: Option<&'static str>,
    pub(super) off_when: Option<(&'static str, bool)>,
    pub(super) row_kind_by_col: Option<(&'static str, &'static [(&'static str, &'static str)])>,
    pub(super) detail: DetailKind,
    pub(super) query: MemberQuery,
}

impl MemberSpec {
    const fn simple(row_kind: &'static str, row_table: &'static str, query: MemberQuery) -> Self {
        Self {
            row_kind,
            row_table,
            name_col: "name",
            number_col: None,
            sort_col: None,
            sort_desc: false,
            link_id_col: None,
            off_when: None,
            row_kind_by_col: None,
            detail: DetailKind::None,
            query,
        }
    }

    const fn rule(row_kind: &'static str, row_table: &'static str, query: MemberQuery) -> Self {
        Self {
            off_when: Some(("isEnabled", false)),
            ..Self::simple(row_kind, row_table, query)
        }
    }

    const fn template(row_kind: &'static str, row_table: &'static str, query: MemberQuery) -> Self {
        Self {
            name_col: "templateName",
            ..Self::simple(row_kind, row_table, query)
        }
    }

    const fn owner_team(
        row_kind: &'static str,
        row_table: &'static str,
        join_table: &'static str,
        owner_col: &'static str,
    ) -> Self {
        Self::simple(
            row_kind,
            row_table,
            MemberQuery::OwnerTeam {
                join_table,
                owner_col,
            },
        )
    }

    const fn with_name(mut self, name_col: &'static str) -> Self {
        self.name_col = name_col;
        self
    }

    const fn with_event(mut self, number_col: &'static str) -> Self {
        self.name_col = "title";
        self.number_col = Some(number_col);
        self.sort_col = Some("createdAt");
        self.sort_desc = true;
        self
    }

    const fn with_soonest_maintenance(mut self) -> Self {
        self.name_col = "title";
        self.number_col = Some("scheduledMaintenanceNumberWithPrefix");
        self.sort_col = Some("startsAt");
        self.sort_desc = false;
        self
    }

    const fn with_link_id(mut self, col: &'static str) -> Self {
        self.link_id_col = Some(col);
        self
    }

    const fn with_off_when(mut self, col: &'static str, value: bool) -> Self {
        self.off_when = Some((col, value));
        self
    }

    const fn with_row_kind_by(
        mut self,
        col: &'static str,
        map: &'static [(&'static str, &'static str)],
    ) -> Self {
        self.row_kind_by_col = Some((col, map));
        self
    }

    const fn with_detail(mut self, detail: DetailKind) -> Self {
        self.detail = detail;
        self
    }
}

#[derive(Clone, Copy)]
pub(super) struct UsedByRelationSpec {
    pub(super) relation: &'static str,
    pub(super) row_kind: &'static str,
    pub(super) is_family: bool,
    pub(super) is_one_record_only: bool,
    pub(super) members: &'static [MemberSpec],
}

const AUTO_REMEDIATION_KINDS: &[(&str, &str)] =
    &[("Incident", "IncidentAiRule"), ("Alert", "AlertAiRule")];

const RUNBOOK_RULE_KINDS: &[(&str, &str)] = &[
    ("Incident", "IncidentRunbookRule"),
    ("Alert", "AlertRunbookRule"),
    ("ScheduledMaintenance", "MaintenanceRunbookRule"),
];

const SLO_BURN_POLICY_JOINS: &[(&str, &str, &str)] = &[
    (
        "ServiceLevelObjectiveBurnRateRuleOnCallDutyPolicy",
        "serviceLevelObjectiveBurnRateRuleId",
        "onCallDutyPolicyId",
    ),
    (
        "ServiceLevelObjectiveBurnRateRuleIncidentOnCallDutyPolicy",
        "serviceLevelObjectiveBurnRateRuleId",
        "onCallDutyPolicyId",
    ),
];

const SLO_TIER_POLICY_JOINS: &[(&str, &str, &str)] = &[
    (
        "SloErrorBudgetPolicyTierAlertOnCallDutyPolicy",
        "serviceLevelObjectiveErrorBudgetPolicyTierId",
        "onCallDutyPolicyId",
    ),
    (
        "SloErrorBudgetPolicyTierIncidentOnCallDutyPolicy",
        "serviceLevelObjectiveErrorBudgetPolicyTierId",
        "onCallDutyPolicyId",
    ),
];

static MONITOR_RULE_MEMBERS: &[MemberSpec] = &[
    MemberSpec::rule(
        "IncidentOnCallRule",
        "IncidentOnCallRule",
        MemberQuery::M2mJoin {
            join_table: "IncidentOnCallRuleMonitor",
            owner_col: "incidentOnCallRuleId",
            ref_col: "monitorId",
        },
    ),
    MemberSpec::rule(
        "AlertOnCallRule",
        "AlertOnCallRule",
        MemberQuery::M2mJoin {
            join_table: "AlertOnCallRuleMonitor",
            owner_col: "alertOnCallRuleId",
            ref_col: "monitorId",
        },
    ),
    MemberSpec::rule(
        "IncidentGroupingRule",
        "IncidentGroupingRule",
        MemberQuery::M2mJoin {
            join_table: "IncidentGroupingRuleMonitor",
            owner_col: "incidentGroupingRuleId",
            ref_col: "monitorId",
        },
    ),
    MemberSpec::rule(
        "AlertGroupingRule",
        "AlertGroupingRule",
        MemberQuery::M2mJoin {
            join_table: "AlertGroupingRuleMonitor",
            owner_col: "alertGroupingRuleId",
            ref_col: "monitorId",
        },
    ),
    MemberSpec::rule(
        "IncidentOwnerRule",
        "IncidentOwnerRule",
        MemberQuery::M2mJoin {
            join_table: "IncidentOwnerRuleMonitor",
            owner_col: "incidentOwnerRuleId",
            ref_col: "monitorId",
        },
    ),
    MemberSpec::rule(
        "AlertOwnerRule",
        "AlertOwnerRule",
        MemberQuery::M2mJoin {
            join_table: "AlertOwnerRuleMonitor",
            owner_col: "alertOwnerRuleId",
            ref_col: "monitorId",
        },
    ),
    MemberSpec::rule(
        "IncidentLabelRule",
        "IncidentLabelRule",
        MemberQuery::M2mJoin {
            join_table: "IncidentLabelRuleMonitor",
            owner_col: "incidentLabelRuleId",
            ref_col: "monitorId",
        },
    ),
    MemberSpec::rule(
        "AlertLabelRule",
        "AlertLabelRule",
        MemberQuery::M2mJoin {
            join_table: "AlertLabelRuleMonitor",
            owner_col: "alertLabelRuleId",
            ref_col: "monitorId",
        },
    ),
    MemberSpec::rule(
        "IncidentPrivacyRule",
        "IncidentPrivacyRule",
        MemberQuery::M2mJoin {
            join_table: "IncidentPrivacyRuleMonitor",
            owner_col: "incidentPrivacyRuleId",
            ref_col: "monitorId",
        },
    ),
    MemberSpec::rule(
        "AlertPrivacyRule",
        "AlertPrivacyRule",
        MemberQuery::M2mJoin {
            join_table: "AlertPrivacyRuleMonitor",
            owner_col: "alertPrivacyRuleId",
            ref_col: "monitorId",
        },
    ),
    MemberSpec::rule(
        "IncidentSlaRule",
        "IncidentSlaRule",
        MemberQuery::M2mJoin {
            join_table: "IncidentSlaRuleMonitor",
            owner_col: "incidentSlaRuleId",
            ref_col: "monitorId",
        },
    ),
    MemberSpec::rule(
        "AlertIncidentRule",
        "AlertIncidentRule",
        MemberQuery::M2mJoin {
            join_table: "AlertIncidentRuleMonitor",
            owner_col: "alertIncidentRuleId",
            ref_col: "monitorId",
        },
    ),
    MemberSpec::rule(
        "IncidentAiRule",
        "AutoRemediationRule",
        MemberQuery::M2mJoin {
            join_table: "AutoRemediationRuleMonitor",
            owner_col: "autoRemediationRuleId",
            ref_col: "monitorId",
        },
    )
    .with_row_kind_by("triggerEntityType", AUTO_REMEDIATION_KINDS),
    MemberSpec::rule(
        "IncidentRunbookRule",
        "RunbookRule",
        MemberQuery::M2mJoin {
            join_table: "RunbookRuleMonitor",
            owner_col: "runbookRuleId",
            ref_col: "monitorId",
        },
    )
    .with_row_kind_by("triggerEntityType", RUNBOOK_RULE_KINDS),
    MemberSpec::rule(
        "PostmortemRule",
        "AIPostmortemRule",
        MemberQuery::M2mJoin {
            join_table: "AIPostmortemRuleMonitor",
            owner_col: "aiPostmortemRuleId",
            ref_col: "monitorId",
        },
    ),
    MemberSpec::rule(
        "MaintenanceOwnerRule",
        "ScheduledMaintenanceOwnerRule",
        MemberQuery::M2mJoin {
            join_table: "ScheduledMaintenanceOwnerRuleMonitor",
            owner_col: "scheduledMaintenanceOwnerRuleId",
            ref_col: "monitorId",
        },
    ),
    MemberSpec::rule(
        "MaintenanceLabelRule",
        "ScheduledMaintenanceLabelRule",
        MemberQuery::M2mJoin {
            join_table: "ScheduledMaintenanceLabelRuleMonitor",
            owner_col: "scheduledMaintenanceLabelRuleId",
            ref_col: "monitorId",
        },
    ),
];

static MONITOR_TEMPLATE_MEMBERS: &[MemberSpec] = &[
    MemberSpec::template(
        "IncidentTemplate",
        "IncidentTemplate",
        MemberQuery::M2mJoin {
            join_table: "IncidentTemplateMonitor",
            owner_col: "incidentTemplateId",
            ref_col: "monitorId",
        },
    ),
    MemberSpec::template(
        "MaintenanceTemplate",
        "ScheduledMaintenanceTemplate",
        MemberQuery::M2mJoin {
            join_table: "ScheduledMaintenanceTemplateMonitor",
            owner_col: "scheduledMaintenanceTemplateId",
            ref_col: "monitorId",
        },
    ),
    MemberSpec::template(
        "AnnouncementTemplate",
        "StatusPageAnnouncementTemplate",
        MemberQuery::M2mJoin {
            join_table: "AnnouncementTemplateMonitor",
            owner_col: "announcementTemplateId",
            ref_col: "monitorId",
        },
    ),
];

static TEAM_OWNED_OTHER_MEMBERS: &[MemberSpec] = &[
    MemberSpec::owner_team(
        "ServiceLevelObjective",
        "ServiceLevelObjective",
        "ServiceLevelObjectiveOwnerTeam",
        "serviceLevelObjectiveId",
    ),
    MemberSpec::owner_team(
        "Dashboard",
        "Dashboard",
        "DashboardOwnerTeam",
        "dashboardId",
    ),
    MemberSpec::owner_team("Workflow", "Workflow", "WorkflowOwnerTeam", "workflowId"),
    MemberSpec::owner_team(
        "MonitorGroup",
        "MonitorGroup",
        "MonitorGroupOwnerTeam",
        "monitorGroupId",
    ),
    MemberSpec::owner_team("Runbook", "Runbook", "RunbookOwnerTeam", "runbookId"),
    MemberSpec::owner_team(
        "IncidentTemplate",
        "IncidentTemplate",
        "IncidentTemplateOwnerTeam",
        "incidentTemplateId",
    )
    .with_name("templateName"),
    MemberSpec::owner_team(
        "MaintenanceTemplate",
        "ScheduledMaintenanceTemplate",
        "ScheduledMaintenanceTemplateOwnerTeam",
        "scheduledMaintenanceTemplateId",
    )
    .with_name("templateName"),
    MemberSpec::owner_team(
        "IncomingCallPolicy",
        "IncomingCallPolicy",
        "IncomingCallPolicyOwnerTeam",
        "incomingCallPolicyId",
    ),
    MemberSpec::owner_team("Team", "Team", "TeamOwnerTeam", "ownedTeamId"),
    MemberSpec::owner_team("Host", "Host", "HostOwnerTeam", "hostId"),
    MemberSpec::owner_team(
        "KubernetesCluster",
        "KubernetesCluster",
        "KubernetesClusterOwnerTeam",
        "kubernetesClusterId",
    ),
    MemberSpec::owner_team(
        "DockerHost",
        "DockerHost",
        "DockerHostOwnerTeam",
        "dockerHostId",
    ),
    MemberSpec::owner_team(
        "DockerSwarmCluster",
        "DockerSwarmCluster",
        "DockerSwarmClusterOwnerTeam",
        "dockerSwarmClusterId",
    ),
    MemberSpec::owner_team(
        "PodmanHost",
        "PodmanHost",
        "PodmanHostOwnerTeam",
        "podmanHostId",
    ),
    MemberSpec::owner_team(
        "ProxmoxCluster",
        "ProxmoxCluster",
        "ProxmoxClusterOwnerTeam",
        "proxmoxClusterId",
    ),
    MemberSpec::owner_team(
        "OpenStackCloud",
        "OpenStackCloud",
        "OpenStackCloudOwnerTeam",
        "openStackCloudId",
    ),
    MemberSpec::owner_team(
        "VMwareVCenter",
        "VMwareVCenter",
        "VMwareVCenterOwnerTeam",
        "vmwareVCenterId",
    ),
    MemberSpec::owner_team(
        "XcpNgPool",
        "XcpNgPool",
        "XcpNgPoolOwnerTeam",
        "xcpNgPoolId",
    ),
    MemberSpec::owner_team(
        "CephCluster",
        "CephCluster",
        "CephClusterOwnerTeam",
        "cephClusterId",
    ),
    MemberSpec::owner_team(
        "StorageArray",
        "StorageArray",
        "StorageArrayOwnerTeam",
        "storageArrayId",
    ),
    MemberSpec::owner_team(
        "NetworkDevice",
        "NetworkDevice",
        "NetworkDeviceOwnerTeam",
        "networkDeviceId",
    ),
    MemberSpec::owner_team(
        "NetworkSite",
        "NetworkSite",
        "NetworkSiteOwnerTeam",
        "networkSiteId",
    ),
    MemberSpec::owner_team("IoTFleet", "IoTFleet", "IoTFleetOwnerTeam", "iotFleetId"),
    MemberSpec::owner_team(
        "CloudResource",
        "CloudResource",
        "CloudResourceOwnerTeam",
        "cloudResourceId",
    ),
    MemberSpec::owner_team(
        "ServerlessFunction",
        "ServerlessFunction",
        "ServerlessFunctionOwnerTeam",
        "serverlessFunctionId",
    ),
    MemberSpec::owner_team(
        "DatabaseServer",
        "DatabaseServer",
        "DatabaseServerOwnerTeam",
        "databaseServerId",
    ),
    MemberSpec::owner_team(
        "MessageQueue",
        "MessageQueue",
        "MessageQueueOwnerTeam",
        "messageQueueId",
    ),
    MemberSpec::owner_team(
        "RumApplication",
        "RumApplication",
        "RumApplicationOwnerTeam",
        "rumApplicationId",
    ),
    MemberSpec::owner_team(
        "DataStore",
        "DataStore",
        "DataStoreOwnerTeam",
        "dataStoreId",
    ),
    MemberSpec::owner_team(
        "DataAsset",
        "DataAsset",
        "DataAssetOwnerTeam",
        "dataAssetId",
    ),
    MemberSpec::owner_team(
        "DataPipeline",
        "DataPipeline",
        "DataPipelineOwnerTeam",
        "dataPipelineId",
    )
    .with_name("jobName"),
    MemberSpec::owner_team("Probe", "Probe", "ProbeOwnerTeam", "probeId"),
    MemberSpec::owner_team("Runner", "Runner", "RunnerOwnerTeam", "runnerId"),
    MemberSpec::owner_team("AIAgent", "AIAgent", "AIAgentOwnerTeam", "aiAgentId"),
    MemberSpec::owner_team("Incident", "Incident", "IncidentOwnerTeam", "incidentId")
        .with_event("incidentNumberWithPrefix"),
    MemberSpec::owner_team(
        "IncidentEpisode",
        "IncidentEpisode",
        "IncidentEpisodeOwnerTeam",
        "incidentEpisodeId",
    )
    .with_event("episodeNumberWithPrefix"),
    MemberSpec::owner_team("Alert", "Alert", "AlertOwnerTeam", "alertId")
        .with_event("alertNumberWithPrefix"),
    MemberSpec::owner_team(
        "AlertEpisode",
        "AlertEpisode",
        "AlertEpisodeOwnerTeam",
        "alertEpisodeId",
    )
    .with_event("episodeNumberWithPrefix"),
    MemberSpec::owner_team(
        "ScheduledMaintenance",
        "ScheduledMaintenance",
        "ScheduledMaintenanceOwnerTeam",
        "scheduledMaintenanceId",
    )
    .with_event("scheduledMaintenanceNumberWithPrefix"),
];

static ON_CALL_POLICY_RULE_MEMBERS: &[MemberSpec] = &[
    MemberSpec::rule(
        "IncidentOnCallRule",
        "IncidentOnCallRule",
        MemberQuery::M2mJoin {
            join_table: "IncidentOnCallRuleOnCallDutyPolicy",
            owner_col: "incidentOnCallRuleId",
            ref_col: "onCallDutyPolicyId",
        },
    ),
    MemberSpec::rule(
        "AlertOnCallRule",
        "AlertOnCallRule",
        MemberQuery::M2mJoin {
            join_table: "AlertOnCallRuleOnCallDutyPolicy",
            owner_col: "alertOnCallRuleId",
            ref_col: "onCallDutyPolicyId",
        },
    ),
    MemberSpec::rule(
        "IncidentEpisodeOnCallRule",
        "IncidentEpisodeOnCallRule",
        MemberQuery::M2mJoin {
            join_table: "IncidentEpisodeOnCallRuleOnCallDutyPolicy",
            owner_col: "incidentEpisodeOnCallRuleId",
            ref_col: "onCallDutyPolicyId",
        },
    ),
    MemberSpec::rule(
        "AlertEpisodeOnCallRule",
        "AlertEpisodeOnCallRule",
        MemberQuery::M2mJoin {
            join_table: "AlertEpisodeOnCallRuleOnCallDutyPolicy",
            owner_col: "alertEpisodeOnCallRuleId",
            ref_col: "onCallDutyPolicyId",
        },
    ),
];

static ON_CALL_POLICY_OTHER_MEMBERS: &[MemberSpec] = &[
    MemberSpec::template(
        "IncidentTemplate",
        "IncidentTemplate",
        MemberQuery::M2mJoin {
            join_table: "IncidentTemplateOnCallDutyPolicy",
            owner_col: "incidentTemplateId",
            ref_col: "onCallDutyPolicyId",
        },
    ),
    MemberSpec::rule(
        "IncidentGroupingRule",
        "IncidentGroupingRule",
        MemberQuery::M2mJoin {
            join_table: "IncidentGroupingRuleOnCallDutyPolicy",
            owner_col: "incidentGroupingRuleId",
            ref_col: "onCallDutyPolicyId",
        },
    ),
    MemberSpec::rule(
        "AlertGroupingRule",
        "AlertGroupingRule",
        MemberQuery::M2mJoin {
            join_table: "AlertGroupingRuleOnCallDutyPolicy",
            owner_col: "alertGroupingRuleId",
            ref_col: "onCallDutyPolicyId",
        },
    ),
    MemberSpec::rule(
        "SloBurnRateRule",
        "ServiceLevelObjectiveBurnRateRule",
        MemberQuery::AnyM2mJoin(SLO_BURN_POLICY_JOINS),
    )
    .with_link_id("serviceLevelObjectiveId"),
    MemberSpec::rule(
        "SloErrorBudgetPolicyTier",
        "ServiceLevelObjectiveErrorBudgetPolicyTier",
        MemberQuery::AnyM2mJoin(SLO_TIER_POLICY_JOINS),
    )
    .with_link_id("serviceLevelObjectiveId"),
    MemberSpec::simple(
        "CloudBudget",
        "CloudBudget",
        MemberQuery::M2mJoin {
            join_table: "CloudBudgetOnCallDutyPolicy",
            owner_col: "cloudBudgetId",
            ref_col: "onCallDutyPolicyId",
        },
    ),
];

// Single-member relation specs.
static M_STATUS_PAGES: &[MemberSpec] = &[MemberSpec::simple(
    "StatusPage",
    "StatusPage",
    MemberQuery::MonitorStatusPages,
)];
static M_GROUPS: &[MemberSpec] = &[MemberSpec::simple(
    "MonitorGroup",
    "MonitorGroup",
    MemberQuery::MonitorGroups,
)];
static M_SLOS: &[MemberSpec] = &[MemberSpec::simple(
    "ServiceLevelObjective",
    "ServiceLevelObjective",
    MemberQuery::M2mJoin {
        join_table: "ServiceLevelObjectiveMonitor",
        owner_col: "serviceLevelObjectiveId",
        ref_col: "monitorId",
    },
)];
static M_MAINTENANCE: &[MemberSpec] = &[MemberSpec::simple(
    "ScheduledMaintenance",
    "ScheduledMaintenance",
    MemberQuery::MonitorScheduledMaintenance,
)
.with_soonest_maintenance()];
static M_DEPENDENTS: &[MemberSpec] = &[MemberSpec::simple(
    "Monitor",
    "Monitor",
    MemberQuery::M2mJoin {
        join_table: "MonitorDependency",
        owner_col: "monitorId",
        ref_col: "dependsOnMonitorId",
    },
)];
static M_WORKFLOWS: &[MemberSpec] = &[MemberSpec::simple(
    "Workflow",
    "Workflow",
    MemberQuery::JsonContains { json_col: "graph" },
)];
static M_DASHBOARDS: &[MemberSpec] = &[MemberSpec::simple(
    "Dashboard",
    "Dashboard",
    MemberQuery::JsonContains {
        json_col: "dashboardViewConfig",
    },
)];

static S_POLICIES: &[MemberSpec] = &[MemberSpec::simple(
    "OnCallDutyPolicy",
    "OnCallDutyPolicy",
    MemberQuery::EscalationJoin {
        join_table: "OnCallDutyPolicyEscalationRuleSchedule",
        ref_col: "onCallDutyPolicyScheduleId",
    },
)
.with_detail(DetailKind::ScheduleEscalationRules)];

static SVC_MONITORS: &[MemberSpec] = &[MemberSpec::simple(
    "Monitor",
    "Monitor",
    MemberQuery::M2mJoin {
        join_table: "MonitorService",
        owner_col: "monitorId",
        ref_col: "serviceId",
    },
)];
static SVC_SLOS: &[MemberSpec] = &[MemberSpec::simple(
    "ServiceLevelObjective",
    "ServiceLevelObjective",
    MemberQuery::ServiceSlos,
)];

static SP_OPEN_INCIDENTS: &[MemberSpec] =
    &[
        MemberSpec::simple("Incident", "Incident", MemberQuery::StatusPageOpenIncidents)
            .with_event("incidentNumberWithPrefix"),
    ];
static SP_MAINTENANCE: &[MemberSpec] = &[MemberSpec::simple(
    "ScheduledMaintenance",
    "ScheduledMaintenance",
    MemberQuery::StatusPageMaintenance,
)
.with_soonest_maintenance()];

static T_ON_CALL_POLICIES: &[MemberSpec] = &[MemberSpec::simple(
    "OnCallDutyPolicy",
    "OnCallDutyPolicy",
    MemberQuery::EscalationJoin {
        join_table: "OnCallDutyPolicyEscalationRuleTeam",
        ref_col: "teamId",
    },
)
.with_detail(DetailKind::TeamEscalationRules)];
static T_MONITORS: &[MemberSpec] = &[MemberSpec::owner_team(
    "Monitor",
    "Monitor",
    "MonitorOwnerTeam",
    "monitorId",
)];
static T_STATUS_PAGES: &[MemberSpec] = &[MemberSpec::owner_team(
    "StatusPage",
    "StatusPage",
    "StatusPageOwnerTeam",
    "statusPageId",
)];
static T_SERVICES: &[MemberSpec] = &[MemberSpec::owner_team(
    "Service",
    "Service",
    "ServiceOwnerTeam",
    "serviceId",
)];
static T_OWNED_POLICIES: &[MemberSpec] = &[MemberSpec::owner_team(
    "OnCallDutyPolicy",
    "OnCallDutyPolicy",
    "OnCallDutyPolicyOwnerTeam",
    "onCallDutyPolicyId",
)];
static T_OWNED_SCHEDULES: &[MemberSpec] = &[MemberSpec::owner_team(
    "OnCallSchedule",
    "OnCallDutyPolicySchedule",
    "OnCallDutyPolicyScheduleOwnerTeam",
    "onCallDutyPolicyScheduleId",
)];

static P_MONITORS: &[MemberSpec] = &[MemberSpec::simple(
    "Monitor",
    "Monitor",
    MemberQuery::JsonContains {
        json_col: "monitorSteps",
    },
)
.with_off_when("disableActiveMonitoring", true)];
static P_WORKFLOWS: &[MemberSpec] = &[MemberSpec::simple(
    "Workflow",
    "Workflow",
    MemberQuery::JsonContains { json_col: "graph" },
)];

static MG_STATUS_PAGES: &[MemberSpec] = &[MemberSpec::simple(
    "StatusPage",
    "StatusPage",
    MemberQuery::MonitorGroupStatusPages,
)];
static MG_SLOS: &[MemberSpec] = &[MemberSpec::simple(
    "ServiceLevelObjective",
    "ServiceLevelObjective",
    MemberQuery::MonitorGroupSlos,
)];

static SLO_BURN_RULES: &[MemberSpec] = &[MemberSpec::rule(
    "SloBurnRateRule",
    "ServiceLevelObjectiveBurnRateRule",
    MemberQuery::DirectFk {
        fk_col: "serviceLevelObjectiveId",
    },
)
.with_link_id("serviceLevelObjectiveId")];
static SLO_TIERS: &[MemberSpec] = &[MemberSpec::rule(
    "SloErrorBudgetPolicyTier",
    "ServiceLevelObjectiveErrorBudgetPolicyTier",
    MemberQuery::DirectFk {
        fk_col: "serviceLevelObjectiveId",
    },
)
.with_link_id("serviceLevelObjectiveId")];
static SLO_DASHBOARDS: &[MemberSpec] = &[MemberSpec::simple(
    "Dashboard",
    "Dashboard",
    MemberQuery::JsonContains {
        json_col: "dashboardViewConfig",
    },
)];

static L_MONITORS: &[MemberSpec] = &[MemberSpec::simple(
    "Monitor",
    "Monitor",
    MemberQuery::M2mJoin {
        join_table: "MonitorLabel",
        owner_col: "monitorId",
        ref_col: "labelId",
    },
)];
static L_MONITOR_GROUPS: &[MemberSpec] = &[MemberSpec::simple(
    "MonitorGroup",
    "MonitorGroup",
    MemberQuery::M2mJoin {
        join_table: "MonitorGroupLabel",
        owner_col: "monitorGroupId",
        ref_col: "labelId",
    },
)];
static L_STATUS_PAGES: &[MemberSpec] = &[MemberSpec::simple(
    "StatusPage",
    "StatusPage",
    MemberQuery::M2mJoin {
        join_table: "StatusPageLabel",
        owner_col: "statusPageId",
        ref_col: "labelId",
    },
)];
static L_SERVICES: &[MemberSpec] = &[MemberSpec::simple(
    "Service",
    "Service",
    MemberQuery::M2mJoin {
        join_table: "ServiceLabel",
        owner_col: "serviceId",
        ref_col: "labelId",
    },
)];
static L_INCIDENTS: &[MemberSpec] = &[MemberSpec::simple(
    "Incident",
    "Incident",
    MemberQuery::M2mJoin {
        join_table: "IncidentLabel",
        owner_col: "incidentId",
        ref_col: "labelId",
    },
)
.with_event("incidentNumberWithPrefix")];
static L_ALERTS: &[MemberSpec] = &[MemberSpec::simple(
    "Alert",
    "Alert",
    MemberQuery::M2mJoin {
        join_table: "AlertLabel",
        owner_col: "alertId",
        ref_col: "labelId",
    },
)
.with_event("alertNumberWithPrefix")];
static L_MAINTENANCE: &[MemberSpec] = &[MemberSpec::simple(
    "ScheduledMaintenance",
    "ScheduledMaintenance",
    MemberQuery::M2mJoin {
        join_table: "ScheduledMaintenanceLabel",
        owner_col: "scheduledMaintenanceId",
        ref_col: "labelId",
    },
)
.with_event("scheduledMaintenanceNumberWithPrefix")];
static L_ON_CALL_POLICIES: &[MemberSpec] = &[MemberSpec::simple(
    "OnCallDutyPolicy",
    "OnCallDutyPolicy",
    MemberQuery::M2mJoin {
        join_table: "OnCallDutyPolicyLabel",
        owner_col: "onCallDutyPolicyId",
        ref_col: "labelId",
    },
)];
static L_ON_CALL_SCHEDULES: &[MemberSpec] = &[MemberSpec::simple(
    "OnCallSchedule",
    "OnCallDutyPolicySchedule",
    MemberQuery::M2mJoin {
        join_table: "OnCallDutyPolicyScheduleLabel",
        owner_col: "onCallDutyPolicyScheduleId",
        ref_col: "labelId",
    },
)];
static L_SLOS: &[MemberSpec] = &[MemberSpec::simple(
    "ServiceLevelObjective",
    "ServiceLevelObjective",
    MemberQuery::M2mJoin {
        join_table: "ServiceLevelObjectiveLabel",
        owner_col: "serviceLevelObjectiveId",
        ref_col: "labelId",
    },
)];
static L_WORKFLOWS: &[MemberSpec] = &[MemberSpec::simple(
    "Workflow",
    "Workflow",
    MemberQuery::M2mJoin {
        join_table: "WorkflowLabel",
        owner_col: "workflowId",
        ref_col: "labelId",
    },
)];
static L_DASHBOARDS: &[MemberSpec] = &[MemberSpec::simple(
    "Dashboard",
    "Dashboard",
    MemberQuery::M2mJoin {
        join_table: "DashboardLabel",
        owner_col: "dashboardId",
        ref_col: "labelId",
    },
)];

const fn single(
    relation: &'static str,
    row_kind: &'static str,
    members: &'static [MemberSpec],
) -> UsedByRelationSpec {
    UsedByRelationSpec {
        relation,
        row_kind,
        is_family: false,
        is_one_record_only: false,
        members,
    }
}

const fn family(
    relation: &'static str,
    row_kind: &'static str,
    members: &'static [MemberSpec],
) -> UsedByRelationSpec {
    UsedByRelationSpec {
        relation,
        row_kind,
        is_family: true,
        is_one_record_only: false,
        members,
    }
}

pub(super) fn used_by_target_table(kind: &str) -> Option<&'static PgTableDescriptor> {
    let table_name = match kind {
        "monitor" => "Monitor",
        "on-call-schedule" => "OnCallDutyPolicySchedule",
        "service" => "Service",
        "status-page" => "StatusPage",
        "team" => "Team",
        "label" => "Label",
        "on-call-policy" => "OnCallDutyPolicy",
        "monitor-group" => "MonitorGroup",
        "slo" => "ServiceLevelObjective",
        _ => return None,
    };
    find_table(table_name)
}

pub(super) fn used_by_specs_for_kind(kind: &str) -> Option<&'static [UsedByRelationSpec]> {
    static MONITOR_SPECS: &[UsedByRelationSpec] = &[
        single("MonitorStatusPages", "StatusPage", M_STATUS_PAGES),
        single("MonitorGroups", "MonitorGroup", M_GROUPS),
        single("MonitorSlos", "ServiceLevelObjective", M_SLOS),
        single(
            "MonitorScheduledMaintenance",
            "ScheduledMaintenance",
            M_MAINTENANCE,
        ),
        single("MonitorDependents", "Monitor", M_DEPENDENTS),
        family("MonitorRules", "IncidentOnCallRule", MONITOR_RULE_MEMBERS),
        family(
            "MonitorTemplates",
            "IncidentTemplate",
            MONITOR_TEMPLATE_MEMBERS,
        ),
        single("MonitorWorkflows", "Workflow", M_WORKFLOWS),
        single("MonitorDashboards", "Dashboard", M_DASHBOARDS),
    ];
    static SCHEDULE_SPECS: &[UsedByRelationSpec] = &[single(
        "ScheduleOnCallPolicies",
        "OnCallDutyPolicy",
        S_POLICIES,
    )];
    static SERVICE_SPECS: &[UsedByRelationSpec] = &[
        single("ServiceMonitors", "Monitor", SVC_MONITORS),
        single("ServiceSlos", "ServiceLevelObjective", SVC_SLOS),
    ];
    static STATUS_PAGE_SPECS: &[UsedByRelationSpec] = &[
        UsedByRelationSpec {
            relation: "StatusPageOpenIncidents",
            row_kind: "Incident",
            is_family: false,
            is_one_record_only: true,
            members: SP_OPEN_INCIDENTS,
        },
        single(
            "StatusPageMaintenance",
            "ScheduledMaintenance",
            SP_MAINTENANCE,
        ),
    ];
    static TEAM_SPECS: &[UsedByRelationSpec] = &[
        single("TeamOnCallPolicies", "OnCallDutyPolicy", T_ON_CALL_POLICIES),
        single("TeamOwnedMonitors", "Monitor", T_MONITORS),
        single("TeamOwnedStatusPages", "StatusPage", T_STATUS_PAGES),
        single("TeamOwnedServices", "Service", T_SERVICES),
        single(
            "TeamOwnedOnCallPolicies",
            "OnCallDutyPolicy",
            T_OWNED_POLICIES,
        ),
        single("TeamOwnedSchedules", "OnCallSchedule", T_OWNED_SCHEDULES),
        family(
            "TeamOwnedOther",
            "ServiceLevelObjective",
            TEAM_OWNED_OTHER_MEMBERS,
        ),
    ];
    static LABEL_SPECS: &[UsedByRelationSpec] = &[
        single("LabelMonitors", "Monitor", L_MONITORS),
        single("LabelMonitorGroups", "MonitorGroup", L_MONITOR_GROUPS),
        single("LabelStatusPages", "StatusPage", L_STATUS_PAGES),
        single("LabelServices", "Service", L_SERVICES),
        single("LabelIncidents", "Incident", L_INCIDENTS),
        single("LabelAlerts", "Alert", L_ALERTS),
        single(
            "LabelScheduledMaintenance",
            "ScheduledMaintenance",
            L_MAINTENANCE,
        ),
        single(
            "LabelOnCallPolicies",
            "OnCallDutyPolicy",
            L_ON_CALL_POLICIES,
        ),
        single(
            "LabelOnCallSchedules",
            "OnCallSchedule",
            L_ON_CALL_SCHEDULES,
        ),
        single("LabelSlos", "ServiceLevelObjective", L_SLOS),
        single("LabelWorkflows", "Workflow", L_WORKFLOWS),
        single("LabelDashboards", "Dashboard", L_DASHBOARDS),
    ];
    static POLICY_SPECS: &[UsedByRelationSpec] = &[
        family(
            "OnCallPolicyRules",
            "IncidentOnCallRule",
            ON_CALL_POLICY_RULE_MEMBERS,
        ),
        single("OnCallPolicyMonitors", "Monitor", P_MONITORS),
        family(
            "OnCallPolicyOther",
            "IncidentTemplate",
            ON_CALL_POLICY_OTHER_MEMBERS,
        ),
        single("OnCallPolicyWorkflows", "Workflow", P_WORKFLOWS),
    ];
    static MONITOR_GROUP_SPECS: &[UsedByRelationSpec] = &[
        single("MonitorGroupStatusPages", "StatusPage", MG_STATUS_PAGES),
        single("MonitorGroupSlos", "ServiceLevelObjective", MG_SLOS),
    ];
    static SLO_SPECS: &[UsedByRelationSpec] = &[
        single("SloBurnRateRules", "SloBurnRateRule", SLO_BURN_RULES),
        single(
            "SloErrorBudgetPolicies",
            "SloErrorBudgetPolicyTier",
            SLO_TIERS,
        ),
        single("SloDashboards", "Dashboard", SLO_DASHBOARDS),
    ];

    match kind {
        "monitor" => Some(MONITOR_SPECS),
        "on-call-schedule" => Some(SCHEDULE_SPECS),
        "service" => Some(SERVICE_SPECS),
        "status-page" => Some(STATUS_PAGE_SPECS),
        "team" => Some(TEAM_SPECS),
        "label" => Some(LABEL_SPECS),
        "on-call-policy" => Some(POLICY_SPECS),
        "monitor-group" => Some(MONITOR_GROUP_SPECS),
        "slo" => Some(SLO_SPECS),
        _ => None,
    }
}

pub(super) fn used_by_unknown_kind_error() -> DomainError {
    DomainError::BadData(
        "This kind of record does not show what uses it. Ask about a monitor, an on-call schedule, an on-call policy, a service, a status page, a team, a label, a monitor group or an SLO."
            .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_used_by_relation_and_member_matches_schema_metadata() {
        let kinds = [
            "monitor",
            "on-call-schedule",
            "service",
            "status-page",
            "team",
            "label",
            "on-call-policy",
            "monitor-group",
            "slo",
        ];
        let mut total_relations = 0usize;
        let mut seen_relations = HashSet::new();

        for kind in kinds {
            assert!(
                used_by_target_table(kind).is_some(),
                "missing target table for {kind}"
            );
            let Some(specs) = used_by_specs_for_kind(kind) else {
                continue;
            };
            for spec in specs {
                assert!(
                    seen_relations.insert(spec.relation),
                    "duplicate relation {}",
                    spec.relation
                );
                total_relations += 1;
                assert!(!spec.members.is_empty());
                for member in spec.members {
                    let Some(tbl) = find_table(member.row_table) else {
                        assert!(
                            find_table(member.row_table).is_some(),
                            "missing row_table {} in {}",
                            member.row_table,
                            spec.relation
                        );
                        continue;
                    };
                    assert!(
                        find_column(tbl, member.name_col).is_some(),
                        "missing name_col {}.{} in {}",
                        member.row_table,
                        member.name_col,
                        spec.relation
                    );
                    if let Some(num_col) = member.number_col {
                        assert!(
                            find_column(tbl, num_col).is_some(),
                            "missing number_col {}.{}",
                            member.row_table,
                            num_col
                        );
                    }
                    if let Some(link_col) = member.link_id_col {
                        assert!(
                            find_column(tbl, link_col).is_some(),
                            "missing link_id_col {}.{}",
                            member.row_table,
                            link_col
                        );
                    }
                    if let Some((off_col, _)) = member.off_when {
                        assert!(
                            find_column(tbl, off_col).is_some(),
                            "missing off_when {}.{}",
                            member.row_table,
                            off_col
                        );
                    }
                    if let Some((col, _)) = member.row_kind_by_col {
                        assert!(
                            find_column(tbl, col).is_some(),
                            "missing row_kind_by_col {}.{}",
                            member.row_table,
                            col
                        );
                    }
                }
            }
        }
        // Full parity with Node's 42 UsedByRelation entries across all 9 kinds!
        assert_eq!(total_relations, 42);
    }
}
