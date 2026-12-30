import {
  ANY_MEMBER,
  findWiderRelationReads,
  WiderRelationRead,
} from "./RelationReadWidening";
import AllModelTypes from "../../../Models/DatabaseModels/Index";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import CloudAccount from "../../../Models/DatabaseModels/CloudAccount";
import CloudConnection from "../../../Models/DatabaseModels/CloudConnection";
import DataSecurityScan from "../../../Models/DatabaseModels/DataSecurityScan";
import DataStore from "../../../Models/DatabaseModels/DataStore";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import Project from "../../../Models/DatabaseModels/Project";
import SecurityCase from "../../../Models/DatabaseModels/SecurityCase";
import SecurityEventConnection from "../../../Models/DatabaseModels/SecurityEventConnection";
import ThreatIntelFeed from "../../../Models/DatabaseModels/ThreatIntelFeed";
import ColumnAccessControl from "../../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../../Types/Database/AccessControl/TableAccessControl";
import RelationReaders from "../../../Types/Database/RelationReaders";
import RelationReadersUtil from "../../../Types/Database/RelationReadersUtil";
import TableColumn, {
  getTableColumns,
  TableColumnMetadata,
} from "../../../Types/Database/TableColumn";
import TableColumnType from "../../../Types/Database/TableColumnType";
import TableMetadata from "../../../Types/Database/TableMetadata";
import Dictionary from "../../../Types/Dictionary";
import { ALWAYS_SELECTABLE_COLUMNS } from "../../../Types/HeldPermissions";
import IconProp from "../../../Types/Icon/IconProp";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import { describe, expect, test } from "@jest/globals";

/*
 * NO RELATION READS A COLUMN WIDER THAN THE COLUMN'S OWN READ, BUT FOR A
 * REASON WRITTEN DOWN HERE (#10281).
 *
 * A record names others, and a read of it may take their columns along:
 * `{ dataStore: { name: true } }` on a data asset. A column marked
 * canReadOnRelationQuery and nothing else is a label: every reader of the
 * relation reads it, and the related record's own read is not asked
 * (QueryPermission.checkRelationQueryPermission). That is what made every
 * Viewer, Project Member and Telemetry role a reader of every data store's
 * sensitivity, exposure, risk score, open issues and cloud account, through
 * the data assets, data alerts and warehouse jobs in the store - all of it
 * marked so, while the Data Store keeps itself to the Security tiers:
 * "which buckets hold card numbers is exactly what an attacker wants to
 * know". 17.0.0 had done the same with its data types (#10238).
 *
 * So every label a relation reads for a reader its own read does not let in
 * is written down below, with why that reader may read it on the record
 * that names it (RelationReadWidening works out who reads what, the way the
 * server checks a read). A new one fails this test, until it is:
 *
 *   - held to its own read through relations (relationReaders:
 *     RelationReaders.ColumnReaders): the server reads it through a relation
 *     only for who may read it on the related record - a data store's
 *     sensitivity - and a page sends it for those readers alone
 *     (PermissionGate.getSelectReadableThroughRelations;
 *     RelationSelectColumnsWiring holds the pages to it); or
 *   - kept off relations (no canReadOnRelationQuery), and read from its own
 *     record where it is needed (#10238's StoreDataTypes); or
 *   - a label after all, written down below with its reason;
 *
 * and one written down that no relation reads wider any more fails it too,
 * until it comes off the list.
 *
 * Why not hold every column to its own read through every relation? Most of
 * these are labels by design: an Incident Viewer reads the names, states and
 * hosts of the monitors an incident is on, every member the policies and
 * schedules that paged them, and the roles that read a record read its
 * severity's color. Held to their own read, each of those pages would be
 * refused whole for those readers - one column the server refuses fails the
 * read - and a team's block on reading monitors would refuse every incident
 * page. In 17.1.0, 4,094 relation reads in 90 models were wider than the
 * column's own read on purpose, against the 42 security facts of a data store
 * and a project's reseller license that were not. #10311 weighs making the
 * column's own read the default once record pages show what they can
 * (#10282), with these labels declared where they are.
 */

interface WiderOnPurpose {
  // Why every reader of the relations that reach these columns may read them.
  reason: string;
  // The columns, by the table of the record a relation reaches.
  columns: Record<string, Array<string>>;
}

const WIDER_ON_PURPOSE: Array<WiderOnPurpose> = [
  {
    reason:
      "The XCP-ng connection a connection test is of (#10996, #10999): whoever may test one creates or edits connections (Create XCP-ng Pool, Edit XCP-ng Pool), and reads through the test what its form shows them of the connection - its name, kind, address and description - as a vCenter's test reads its vCenter. Its secrets never: they are encrypted, write-only and no relation's (EncryptedColumnsStayOffRelations).",
    columns: {
      XcpNgConnection: ["address", "connectionType", "description", "name"],
    },
  },
  {
    reason:
      "The storage array connection a connection test is of (Dell PowerMax's Unisphere, #11004): whoever may test one creates or edits storage arrays (Create Storage Array, Edit Storage Array), and reads through the test the connection's name and platform its form shows them, as a vCenter's test reads its vCenter. Its password never: encrypted, write-only and no relation's (EncryptedColumnsStayOffRelations).",
    columns: {
      StorageArrayConnection: ["name", "storageSystem"],
    },
  },
  {
    reason:
      "Which store a data asset, a data alert or a warehouse job is in, or a data security issue, finding, access, flow or scan is about: its name, its kind, its environment and whether it is still there. Data Observability's readers (Viewer, Project Member, the Telemetry tiers) read that much of the stores their tables are in - the name and the kind are copied onto every data asset for them - and a custom role given one of Data Security's records reads which store it is on. Nothing the store holds, how exposed it is, what its issues are or where it lives in a cloud: those follow the store's own read through every relation (#10281).",
    columns: {
      DataStore: ["environment", "isArchived", "kind", "name"],
    },
  },
  {
    reason:
      "The resources an incident, an alert, a monitor or a maintenance event is about, the ones a resource runs on or is reached through, and the probe a record was checked from: the record's page draws each one's card - its name, what it is, where it runs and is, its versions and how it is doing - for the Incident, Alert, Monitor and Scheduled Maintenance tiers and their custom roles, who read the incident and not the host. A resource's credentials never: an encrypted column is no relation's label (EncryptedColumnsStayOffRelations).",
    columns: {
      CephCluster: [
        "agentVersion",
        "cephVersion",
        "description",
        "fsid",
        "lastSeenAt",
        "name",
        "otelCollectorStatus",
      ],
      CloudResource: [
        "cloudAccountId",
        "cloudConnectionId",
        "cloudPlatform",
        "cloudProvider",
        "cloudRegion",
        "cloudResourceGroup",
        "cloudResourceKind",
        "cloudResourceType",
        "description",
        "healthSeverity",
        "lastSeenAt",
        "name",
        "resourceIdentifier",
        "runtimeName",
        "runtimeVersion",
      ],
      DatabaseServer: [
        "databaseIdentifier",
        "dbSystem",
        "description",
        "discoverySource",
        "lastSeenAt",
        "name",
        "otelCollectorStatus",
        "serverAddress",
        "serverPort",
      ],
      DockerHost: [
        "agentVersion",
        "description",
        "hostIdentifier",
        "lastSeenAt",
        "name",
        "osType",
        "osVersion",
        "otelCollectorStatus",
      ],
      DockerResource: [
        "containerId",
        "dockerHostId",
        "imageName",
        "kind",
        "lastSeenAt",
        "latestCpuPercent",
        "latestMemoryBytes",
        "metricsUpdatedAt",
        "name",
        "resourceCreationTimestamp",
        "state",
      ],
      DockerSwarmCluster: [
        "agentVersion",
        "description",
        "dockerVersion",
        "lastSeenAt",
        "name",
        "otelCollectorStatus",
        "swarmId",
      ],
      Host: [
        "agentVersion",
        "bootedAt",
        "cloudAccountId",
        "cloudPlatform",
        "cloudProvider",
        "cloudRegion",
        /*
         * Agent or probe (#13586), as a vCenter's and an XCP-ng pool's
         * collectionMethod are. Where and how a probe polls the host - its
         * address, port, protocol, probe, credential profile and status -
         * is read on the host only, as a vCenter's collection probe is.
         */
        "collectionMethod",
        "containerRuntime",
        "cpuCores",
        "deploymentEnvironment",
        "description",
        "failedSystemdUnitCount",
        "failedSystemdUnits",
        "hostArch",
        "hostId",
        "hostIdentifier",
        "hostIpAddresses",
        "hostType",
        "lastSeenAt",
        "latestCpuPercent",
        "latestDiskMountpoint",
        "latestDiskPercent",
        "latestInodesMountpoint",
        "latestInodesPercent",
        "latestLoadAverage15m",
        "latestMemoryPercent",
        "latestSwapPercent",
        "name",
        "osType",
        "osVersion",
        "otelCollectorStatus",
        "processCount",
        "readingsUpdatedAt",
        "runtimeName",
        "runtimeVersion",
        "totalMemoryBytes",
      ],
      IoTFleet: [
        "agentVersion",
        "description",
        "lastSeenAt",
        "name",
        "otelCollectorStatus",
      ],
      KubernetesCluster: [
        "agentVersion",
        "aiAccessRunnerId",
        "clusterIdentifier",
        "description",
        "lastSeenAt",
        "name",
        "otelCollectorStatus",
        "provider",
      ],
      KubernetesContainer: [
        "image",
        "isReady",
        "kubernetesClusterId",
        "lastSeenAt",
        "latestCpuPercent",
        "latestMemoryBytes",
        "memoryLimitBytes",
        "metricsUpdatedAt",
        "name",
        "podName",
        "podNamespaceKey",
        "reason",
        "restartCount",
        "state",
      ],
      KubernetesResource: [
        "containerCount",
        "controllerCronJobName",
        "controllerDeploymentName",
        "hasDiskPressure",
        "hasMemoryPressure",
        "hasPidPressure",
        "healthSeverity",
        "isReady",
        "kind",
        "kubernetesClusterId",
        "lastSeenAt",
        "latestCpuPercent",
        "latestImageFsAvailableBytes",
        "latestImageFsCapacityBytes",
        "latestMemoryBytes",
        "latestMemoryPercent",
        "latestVolumeAvailableBytes",
        "latestVolumeCapacityBytes",
        "latestVolumeInodes",
        "latestVolumeInodesFree",
        "latestVolumeMeasuredAt",
        "latestVolumeUsedBaselineAt",
        "latestVolumeUsedBaselineBytes",
        "metricsUpdatedAt",
        "name",
        "namespaceKey",
        "phase",
        "resourceCreationTimestamp",
        "uid",
      ],
      NetworkDevice: [
        "currentMonitorStatusId",
        "description",
        "deviceModel",
        "deviceRole",
        "discoveredName",
        "discoveredNameSource",
        "dnsName",
        "hostname",
        "isMacAddressLearned",
        "isReachable",
        "isSnmpReachable",
        "lastPolledAt",
        "lastRebootedAt",
        "lastSeenAt",
        "lastSnmpSeenAt",
        "macAddress",
        "manufacturer",
        "monitorId",
        "monitoringMethod",
        "name",
        "networkDeviceRoleId",
        "oidTemplateId",
        "otherAddresses",
        "probeId",
        "ruleAssignedName",
        "siteId",
        "snmpCredentialProfileId",
        "snmpVersion",
        "sysDescr",
        "sysLocation",
        "sysName",
        "sysObjectId",
        "vendor",
      ],
      NetworkSite: [
        "address",
        "alertSeverityId",
        "code",
        "currentActiveAlertId",
        "currentMonitorStatusId",
        "depth",
        "description",
        "healthRollupPolicy",
        "lastRollupAt",
        "latitude",
        "longitude",
        "materializedPath",
        "name",
        "networkSiteTypeId",
        "offlineThresholdPercent",
        "parentSiteId",
        "probeId",
        "siteType",
        "snmpCredentialProfileId",
      ],
      OpenStackCloud: [
        "agentVersion",
        "collectionMethod",
        "description",
        "lastSeenAt",
        "name",
        "otelCollectorStatus",
      ],
      PodmanHost: [
        "agentVersion",
        "description",
        "hostIdentifier",
        "lastSeenAt",
        "name",
        "osType",
        "osVersion",
        "otelCollectorStatus",
      ],
      PodmanResource: [
        "containerId",
        "imageName",
        "kind",
        "lastSeenAt",
        "latestCpuPercent",
        "latestMemoryBytes",
        "metricsUpdatedAt",
        "name",
        "podmanHostId",
        "resourceCreationTimestamp",
        "state",
      ],
      Probe: [
        "checksLastLateAt",
        "checksLastLateDueAt",
        "checksLateSince",
        "connectionStatus",
        "devicePollsLastLateAt",
        "devicePollsLastLateDueAt",
        "devicePollsLateSince",
        "iconFileId",
        "isGlobalProbe",
        "lastAlive",
        "name",
        "packetCaptureCapability",
        "reportedVersion",
      ],
      ProxmoxCluster: [
        "agentLastSeenAt",
        "agentVersion",
        "description",
        "lastSeenAt",
        "name",
        "otelCollectorStatus",
        "pveVersion",
      ],
      Service: [
        "cloudAccountId",
        "cloudPlatform",
        "cloudProvider",
        "cloudRegion",
        "deploymentEnvironment",
        "description",
        "lastSeenAt",
        "name",
        "runtimeName",
        "runtimeVersion",
        "serviceColor",
        "serviceLanguage",
        "serviceNamespace",
        "serviceVersion",
        "techStack",
        "telemetrySdkLanguage",
      ],
      ServiceLevelObjective: [
        "description",
        "name",
        "sliType",
        "targetPercentage",
      ],
      StorageArray: [
        "agentVersion",
        "capacityBytes",
        "description",
        "lastSeenAt",
        "name",
        "osName",
        "osVersion",
        "otelCollectorStatus",
        "reportedName",
        "storageSystem",
        "systemId",
        "usedBytes",
      ],
      VMwareVCenter: [
        "agentVersion",
        "collectionMethod",
        "description",
        "lastSeenAt",
        "name",
        "otelCollectorStatus",
      ],
      XcpNgPool: [
        "agentLastSeenAt",
        "agentVersion",
        // Agent or probe, as a vCenter's collectionMethod is (#10996).
        "collectionMethod",
        "description",
        "lastSeenAt",
        "name",
        "otelCollectorStatus",
        "poolIdentifier",
        "reportedName",
        "xenOrchestraName",
      ],
    },
  },
  {
    reason:
      "The monitors an incident, an alert, a log, a data check or a rule names, and the template, network policy and group a monitor or a status page's resource comes from: their names, kinds and state wherever they are listed. Never what a monitor checks: its steps - its URLs, request headers and bodies, its queries and criteria - are no relation's to read, and a page that needs them reads them on the monitor, by the monitor's own read (#10309).",
    columns: {
      Monitor: [
        "autoProvisionedNetworkDeviceId",
        "currentMonitorStatusId",
        "disableActiveMonitoring",
        "disableActiveMonitoringBecauseOfManualIncident",
        "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
        "firstMeasuredAt",
        "isArchived",
        "monitorTemplateId",
        "monitorType",
        "name",
        "networkAlertPolicyId",
        "networkDeviceId",
        "networkDeviceTieSource",
      ],
      MonitorGroup: ["name"],
      MonitorTemplate: ["monitorType", "templateDescription", "templateName"],
      NetworkAlertPolicy: [
        "coveredDeviceCount",
        "isEnabled",
        "lastSyncAt",
        "monitorTemplateId",
        "name",
        "templateSyncedAt",
      ],
    },
  },
  {
    reason:
      "The project's labels for a record: its severity, state, status, priority, role or type, by its name, its color, its place in the project's list and which kind it is. A page draws them on every record that carries one, for every reader of the record: they say nothing the record does not.",
    columns: {
      AlertSeverity: ["color", "isArchived", "name", "order"],
      AlertState: [
        "color",
        "isAcknowledgedState",
        "isArchived",
        "isCreatedState",
        "isResolvedState",
        "name",
        "order",
      ],
      IncidentPostmortemStatus: [
        "color",
        "isArchived",
        "isCompletedStatus",
        "isDraftStatus",
        "isNotStartedStatus",
        "name",
        "order",
      ],
      IncidentRole: ["color", "isArchived", "name", "roleIcon"],
      IncidentSeverity: ["color", "isArchived", "name", "order"],
      IncidentState: [
        "color",
        "isAcknowledgedState",
        "isArchived",
        "isCreatedState",
        "isResolvedState",
        "name",
        "order",
      ],
      // Its name, color and place every member reads on the status itself (#22213).
      MonitorStatus: ["isOfflineState", "isOperationalState"],
      NetworkDeviceRole: [
        "isCoreLayer",
        "isSnmpWalkable",
        "key",
        "name",
        "order",
        "topologyIcon",
        "topologyShape",
      ],
      NetworkSiteType: [
        "isUnitLevel",
        "name",
        "order",
        "parentNetworkSiteTypeId",
      ],
      ScheduledMaintenanceState: [
        "color",
        "isArchived",
        "isEndedState",
        "isOngoingState",
        "isResolvedState",
        "isScheduledState",
        "name",
        "order",
      ],
      SecurityCasePriority: [
        "acknowledgeWithinInMinutes",
        "color",
        "containWithinInMinutes",
        "isArchived",
        "isCriticalPriority",
        "isHighPriority",
        "isInformationalPriority",
        "isLowPriority",
        "isMediumPriority",
        "name",
        "order",
      ],
      SecurityCaseStatus: [
        "color",
        "isAcknowledgedStatus",
        "isArchived",
        "isClosedStatus",
        "isContainedStatus",
        "isNewStatus",
        "name",
        "order",
      ],
    },
  },
  {
    reason:
      "The incident, alert, episode or maintenance event a notification, an on-call log, a call, a runbook's run, a form's submission, a session replay, a data alert or a data security issue is about, by its number, its title and the state it is in; and the status pages an incident or a maintenance event is posted on, by name and look and which email and SMS settings they send with. Their readers read that much of it on the record that names it.",
    columns: {
      Alert: [
        "alertNumber",
        "alertNumberWithPrefix",
        "createdByProbeId",
        "currentAlertStateId",
        "title",
      ],
      AlertEpisode: ["title"],
      Incident: [
        "createdByProbeId",
        "currentIncidentStateId",
        "incidentNumber",
        "incidentNumberWithPrefix",
        "postmortemStatusId",
        "title",
      ],
      IncidentEpisode: ["episodeNumber", "episodeNumberWithPrefix", "title"],
      ScheduledMaintenance: [
        "scheduledMaintenanceNumber",
        "scheduledMaintenanceNumberWithPrefix",
        "title",
      ],
      StatusPage: [
        "callSmsConfigId",
        "defaultBarColor",
        "name",
        "smtpConfigId",
        "subscriberEmailNotificationFooterText",
      ],
    },
  },
  {
    reason:
      "The episode an alert is in (#13515), by its number and whether it is flapping, beside its title (above): the alerts list's Episode column names and links it on every row, and marks a flapping one, for every reader of the alert - who reads the alert, not always the episode. The on-call, notification and workspace logs that name an episode read its title already, and these say no more of it. Nothing else of an episode is a relation's: its alerts, its owners and the policies it pages are read on the episode alone.",
    columns: {
      AlertEpisode: ["episodeNumber", "episodeNumberWithPrefix", "isFlapping"],
    },
  },
  {
    reason:
      "Which on-call policy, escalation rule, schedule and run paged a person, and through which custom channel: every member reads their own on-call logs, notification logs and notification rules, each kept to them, and what paged them is the point of each; the Incident and Alert tiers read which policies an incident or an alert pages.",
    columns: {
      CustomNotificationChannel: ["name"],
      OnCallDutyPolicy: [
        "isArchived",
        "name",
        "repeatPolicyIfNoOneAcknowledgesNoOfTimes",
      ],
      OnCallDutyPolicyEscalationRule: [
        "escalateAfterInMinutes",
        "name",
        "onCallDutyPolicyId",
      ],
      OnCallDutyPolicyExecutionLog: [
        "executeNextEscalationRuleInMinutes",
        "isObserverPage",
        "lastEscalationRuleExecutedAt",
        "lastExecutedEscalationRuleId",
        "lastExecutedEscalationRuleOrder",
        "onCallDutyPolicyId",
        "onCallPolicyExecutionRepeatCount",
        "testPageFireDrillId",
        "testPageFireDrillMonitorId",
        "testPageRecordKind",
        "testPageSeverityId",
        "testPageWalksEscalation",
        "triggeredByAlertEpisodeId",
        "triggeredByIncidentEpisodeId",
      ],
      OnCallDutyPolicyExecutionLogTimeline: [
        "onCallDutyPolicyEscalationRuleId",
        "onCallDutyPolicyExecutionLogId",
        "onCallDutyPolicyId",
        "triggeredByAlertEpisodeId",
        "triggeredByAlertId",
        "triggeredByIncidentEpisodeId",
        "triggeredByIncidentId",
      ],
      OnCallDutyPolicySchedule: [
        "currentUserIdOnRoster",
        "name",
        "shiftConfigVersion",
      ],
    },
  },
  {
    reason:
      "Whether a schedule is on call only in its layers' active hours, and, while nobody is on call because it is outside them, when they begin (#12654): the rest of what its roster says, read with it. A policy's levels read them with the schedule joined to an escalation rule, to tell off hours from a coverage gap; every other relation that reaches a schedule - the notification and on-call logs, its layers and layer users, an incoming call policy's rules - already reads who is on call on it now (currentUserIdOnRoster, above), for the same readers by the same read, and these say no more than why nobody is, and until when.",
    columns: {
      OnCallDutyPolicySchedule: [
        "coversOnlyActiveHours",
        "rosterOffHoursUntil",
      ],
    },
  },
  {
    reason:
      "The integration, agent or configuration a record runs with - an AI rule's LLM provider, runners, repositories and MCP servers, a status page's email and SMS settings, a host's collector configuration, a device's SNMP profile and OID template, a workflow's API key and role, an SSO provider's or a custom domain's domains, a video call's workspace rule - by its name and kind and whether it is working, which the record's page says. Never its credentials: an encrypted column is no relation's label (EncryptedColumnsStayOffRelations).",
    columns: {
      AIAgent: [
        "connectionStatus",
        "iconFileId",
        "isGlobalAIAgent",
        "lastAlive",
        "name",
      ],
      ApiKey: ["name"],
      CodeRepository: [
        "mainBranchName",
        "name",
        "organizationName",
        "productionReviewLlmProviderId",
        "repositoryHostedAt",
        "repositoryName",
        "repositoryUrl",
        "runnerId",
      ],
      CustomRole: ["name", "permissionCount"],
      Domain: ["domain", "isVerified"],
      ExternalMcpServer: ["isEnabled", "name"],
      HostCollectorConfig: ["currentVersionNumber", "name", "osType"],
      HostCollectorConfigVersion: ["hostCollectorConfigId", "versionNumber"],
      KubernetesAiAgent: [
        "connectionStatus",
        "kubernetesClusterId",
        "lastAliveAt",
      ],
      LlmProvider: ["isGlobalLlm", "name"],
      NetworkDeviceOidTemplate: ["name", "oids", "tables"],
      NetworkSnmpCredentialProfile: ["name", "snmpVersion"],
      ProjectCallSMSConfig: ["name", "usedFor"],
      ProjectSCIM: ["name"],
      ProjectSMTPConfig: ["name"],
      ResourceAiAgent: [
        "connectionStatus",
        "lastAliveAt",
        "resourceId",
        "resourceType",
      ],
      Runner: ["connectionStatus", "isGlobalRunner", "lastAlive", "name"],
      WorkspaceNotificationRule: [
        "description",
        "eventType",
        "name",
        "notificationRule",
        "workspaceType",
      ],
    },
  },
  {
    reason:
      "Which provider an SMS and call configuration sends through - Twilio, Telnyx, Vonage, an SMPP or HTTP gateway, a SIP voice gateway (#13311): its kind, beside its name and what it is used for. A status page's and an incoming call policy's relations already read those two (above), for the same readers by the same read, and this says no more than which kind of provider it is. Never the provider's settings or secrets: providerConfig is read on the configuration alone, and providerSecrets is encrypted and write-only (EncryptedColumnsStayOffRelations).",
    columns: {
      ProjectCallSMSConfig: ["providerType"],
    },
  },
  {
    reason:
      "The whole a part belongs to, named by the part a custom role is given to read: a log or trace pipeline by its processors, a call - who called and when - by its steps, a call policy and its escalation rule by the calls they routed, a form by its submissions, a runbook by its runs, a grouping rule by the episodes it grouped, a RUM application by its sessions, replays and requests. A reader of the parts reads which whole they are parts of.",
    columns: {
      AlertGroupingRule: ["name"],
      Form: ["name"],
      IncidentGroupingRule: ["name"],
      IncomingCallLog: [
        "callDurationInSeconds",
        "callerPhoneNumber",
        "incomingCallPolicyId",
        "routingPhoneNumber",
        "startedAt",
        "status",
      ],
      IncomingCallPolicy: ["name"],
      IncomingCallPolicyEscalationRule: [
        "incomingCallPolicyId",
        "name",
        "order",
      ],
      LogPipeline: [
        "description",
        "filterQuery",
        "isEnabled",
        "name",
        "sortOrder",
      ],
      RumApplication: [
        "appIdentifier",
        "clientType",
        "description",
        "lastSeenAt",
        "name",
        "sdkLanguage",
      ],
      Runbook: ["name"],
      TracePipeline: [
        "description",
        "filterQuery",
        "isEnabled",
        "name",
        "sortOrder",
      ],
    },
  },
  {
    reason:
      "The alert incident rule that declared an incident (#13428), by its name, as an episode names the grouping rule that grouped it: the incident's readers read which rule that is on the incident itself (alertIncidentRuleId), and the Incident tiers read its name in the entry the incident's feed opens with, \"Alert Incident Rule executed: <name>\", which its Slack and Microsoft Teams channels are sent too. Nothing else of the rule: what it matches, how long it waits and how it groups alerts are no relation's label.",
    columns: {
      AlertIncidentRule: ["name"],
    },
  },
  {
    reason:
      "Which feed a watchlist follows, which connection a feed reads through, which kind of scan last read a finding, which case a data security issue is worked in or a block was made for (#10338), which automatic response policy made a block (#10350), which cloud account and connection a data store is in, and which connection a cloud resource is read through: by its name, its kind or provider and whether it is on, and a case by its number. A custom role given the first reads which of the second it names, as the Security tiers read a store's cloud account and connection by name, and App Platforms' levels a resource's connection (#10289). Never what the second holds: a feed's URLs, cursor and page token, a connection's settings and errors, a scan's figures, a case's title, verdict, assignees and due dates, what a policy acts on and whether it is on, a cloud connection's configuration and an account's id follow the record's own read through every relation (#10310).",
    columns: {
      CloudAccount: ["name", "provider"],
      CloudConnection: ["isEnabled", "name", "provider"],
      DataSecurityScan: ["kind"],
      SecurityAutomaticResponsePolicy: ["kind", "name"],
      SecurityCase: ["caseNumber", "caseNumberWithPrefix"],
      SecurityEventConnection: ["isEnabled", "name", "provider"],
      ThreatIntelFeed: ["feedType", "isEnabled", "name"],
    },
  },
  {
    reason:
      "A project names the reseller that sold it and the plan it is on, which its members and its billing roles read on Billing; nobody reads a reseller's records on their own.",
    columns: {
      Reseller: ["changePlanLink", "description", "name"],
      ResellerPlan: [
        "description",
        "monitorLimit",
        "name",
        "otherFeatures",
        "planId",
        "planType",
        "resellerId",
        "teamMemberLimit",
      ],
    },
  },
  {
    reason:
      "A run is kept to who started it (AIRunPrivacyFilter): the conversation a Viewer's run names is their own, or the shared investigation thread of an incident or an alert they read.",
    columns: {
      AIConversation: [
        "alertId",
        "incidentId",
        "llmProviderId",
        "permissionMode",
        "title",
      ],
    },
  },
  {
    reason:
      "Which app a cloud resource's instance runs (#10289): a cloud's resources and their instances are Cloud's and App Platforms' both, so Cloud's levels read an instance's app as App Platforms' readers do - its name, platform, service and revisions, and when its signals last arrived - to say what the instance is. Changing an app is OneUptime's alone.",
    columns: {
      CloudApp: [
        "appKey",
        "cloudPlatform",
        "cloudResourceId",
        "currentRevision",
        "currentRevisionSince",
        "groupName",
        "lastSeenAt",
        "logsLastReceivedAt",
        "metricsLastReceivedAt",
        "name",
        "previousRevision",
        "revisionAttribute",
        "serviceName",
        "signalArrivalsTrackedSince",
        "tracesLastReceivedAt",
      ],
    },
  },
];

/*
 * A related record's project is the reader's own - a relation names records
 * of its own project - or none, for one the server shares (a global probe, an
 * AI agent or LLM of the server's): its id says nothing the reader does not
 * know.
 */
function isTenantColumn(read: WiderRelationRead): boolean {
  return read.column === "projectId";
}

function columnKey(table: string, column: string): string {
  return `${table}.${column}`;
}

function recordedColumns(
  recorded: ReadonlyArray<WiderOnPurpose>,
): Map<string, string> {
  const columns: Map<string, string> = new Map<string, string>();

  for (const entry of recorded) {
    for (const [table, names] of Object.entries(entry.columns)) {
      for (const name of names) {
        columns.set(columnKey(table, name), entry.reason);
      }
    }
  }

  return columns;
}

/*
 * The wider reads nothing below says why of: each as the relation it is read
 * through, the column, and who reads it there that may not on its own.
 */
function getUnrecordedWiderReads(
  reads: ReadonlyArray<WiderRelationRead>,
  recorded: ReadonlyArray<WiderOnPurpose>,
): Array<string> {
  const known: Map<string, string> = recordedColumns(recorded);

  return reads
    .filter((read: WiderRelationRead): boolean => {
      return (
        !isTenantColumn(read) &&
        !known.has(columnKey(read.relatedModel, read.column))
      );
    })
    .map((read: WiderRelationRead): string => {
      return `${read.model}.${read.relation} reads ${read.relatedModel}.${read.column} for ${read.readers.join(", ")}`;
    })
    .sort();
}

// Columns written down that no relation reads wider than their own read.
function getRecordedButNotWider(
  reads: ReadonlyArray<WiderRelationRead>,
  recorded: ReadonlyArray<WiderOnPurpose>,
): Array<string> {
  const wider: Set<string> = new Set<string>(
    reads.map((read: WiderRelationRead): string => {
      return columnKey(read.relatedModel, read.column);
    }),
  );

  return Array.from(recordedColumns(recorded).keys())
    .filter((key: string): boolean => {
      return !wider.has(key);
    })
    .sort();
}

type ModelType = { new (): BaseModel };

const ALL_MODELS: Array<ModelType> = AllModelTypes as Array<ModelType>;

const WIDER_READS: Array<WiderRelationRead> =
  findWiderRelationReads(ALL_MODELS);

describe("no relation reads a column wider than its own read, but for a reason written down", () => {
  test("the sweep reads the relations of every model", () => {
    // 4,094 wider reads in 17.1.0, in 479 relations to 90 models.
    expect(WIDER_READS.length).toBeGreaterThan(3000);
    expect(
      new Set(
        WIDER_READS.map((read: WiderRelationRead): string => {
          return read.relatedModel;
        }),
      ).size,
    ).toBeGreaterThan(60);
  });

  test("every label a relation reads for a reader its own read keeps out is written down with why", () => {
    expect(getUnrecordedWiderReads(WIDER_READS, WIDER_ON_PURPOSE)).toEqual([]);
  });

  test("every column written down is still read wider than its own read", () => {
    expect(getRecordedButNotWider(WIDER_READS, WIDER_ON_PURPOSE)).toEqual([]);
  });

  test("a column is written down once, with a reason that says why", () => {
    const seen: Array<string> = [];

    for (const entry of WIDER_ON_PURPOSE) {
      expect(entry.reason.length).toBeGreaterThan(120);
      expect(entry.reason.trim().endsWith(".")).toBe(true);

      for (const [table, names] of Object.entries(entry.columns)) {
        expect(names.length).toBeGreaterThan(0);

        for (const name of names) {
          seen.push(columnKey(table, name));
        }
      }
    }

    expect(seen.length).toBe(new Set(seen).size);
  });
});

describe("a data store's security facts are no relation's label (#10281)", () => {
  const store: DataStore = new DataStore();
  const storeColumns: Dictionary<TableColumnMetadata> = getTableColumns(store);

  // Which store it is: what every reader of a relation to it reads.
  const IDENTITY: Array<string> = [
    "projectId",
    "name",
    "kind",
    "environment",
    "isArchived",
  ];

  test("every reader of a relation reads which store it is, and nothing else of it", () => {
    // The ids and times every select may name are the store's own read's.
    const labels: Array<string> = Object.keys(storeColumns).filter(
      (column: string): boolean => {
        return (
          !ALWAYS_SELECTABLE_COLUMNS.includes(column) &&
          RelationReadersUtil.isReadByEveryReaderOfTheRelation(
            storeColumns[column],
          )
        );
      },
    );

    expect(labels.sort()).toEqual([...IDENTITY].sort());
  });

  test("every other column a relation reads is held to the store's own read", () => {
    const heldToOwnRead: Array<string> = Object.keys(storeColumns).filter(
      (column: string): boolean => {
        return RelationReadersUtil.isHeldToItsOwnRead(storeColumns[column]);
      },
    );

    expect(heldToOwnRead.length).toBe(44);
    expect(heldToOwnRead).toEqual(
      expect.arrayContaining([
        "sensitivity",
        "sensitivityOverride",
        "exposure",
        "riskScore",
        "openIssueCount",
        "highestIssueSeverity",
        "findingCount",
        "estimatedRecords",
        "isPublicByDesign",
        "isAiData",
        "cloudAccountNumber",
        "providerResourceId",
        "region",
        "storeKey",
        "probeConnectionVariable",
        "contentScanStatus",
        "purpose",
        "retention",
        // The record of processing's lawful basis and the people it is about (#10375).
        "legalBasis",
        "dataSubjects",
        "description",
      ]),
    );

    for (const column of heldToOwnRead) {
      expect({
        column: column,
        readers: store.getColumnAccessControlFor(column)?.read,
      }).toEqual({
        column: column,
        readers: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.SecurityAdmin,
          Permission.SecurityMember,
          Permission.SecurityViewer,
          Permission.ReadDataStore,
        ],
      });
    }
  });

  test("its data types, data categories and subject countries stay off relations (#10238)", () => {
    for (const column of [
      "dataTypeIds",
      "dataCategories",
      "subjectCountries",
    ]) {
      expect({
        column: column,
        canReadOnRelationQuery: Boolean(
          storeColumns[column]?.canReadOnRelationQuery,
        ),
      }).toEqual({ column: column, canReadOnRelationQuery: false });
    }
  });

  test("Data Observability's readers read only which store it is, through a data asset, a data alert and a warehouse job", () => {
    const throughDataObservability: Array<WiderRelationRead> =
      WIDER_READS.filter((read: WiderRelationRead): boolean => {
        return (
          read.relatedModel === "DataStore" &&
          ["DataAsset", "DataAlert", "DataWarehouseJob"].includes(read.model)
        );
      });

    expect(
      Array.from(
        new Set(
          throughDataObservability.map((read: WiderRelationRead): string => {
            return read.column;
          }),
        ),
      ).sort(),
    ).toEqual([...IDENTITY].sort());

    for (const read of throughDataObservability) {
      expect(read.readers).toEqual(
        expect.arrayContaining([
          Permission.Viewer,
          Permission.ProjectMember,
          Permission.TelemetryAdmin,
          Permission.TelemetryMember,
          Permission.TelemetryViewer,
          Permission.ReadDataAsset,
        ]),
      );
    }
  });

  test("on the Data Store as 17.1.0 shipped it, the guard names each security fact, and who read it through which relation", () => {
    const heldToOwnRead: Array<TableColumnMetadata> = Object.values(
      storeColumns,
    ).filter((metadata: TableColumnMetadata | undefined): boolean => {
      return RelationReadersUtil.isHeldToItsOwnRead(metadata);
    }) as Array<TableColumnMetadata>;

    expect(heldToOwnRead.length).toBe(44);

    // The column metadata is the model's own: planted off, and put back.
    for (const metadata of heldToOwnRead) {
      delete metadata.relationReaders;
    }

    try {
      const unrecorded: Array<string> = getUnrecordedWiderReads(
        findWiderRelationReads(ALL_MODELS, [DataStore]),
        WIDER_ON_PURPOSE,
      );

      /*
       * Data Observability's own levels (#10289) read a data asset as Viewer,
       * Project Member and Project Admin do, so the leak would reach them too.
       */
      expect(unrecorded).toEqual(
        expect.arrayContaining([
          "DataAsset.dataStore reads DataStore.sensitivity for ProjectMember, Viewer, TelemetryAdmin, TelemetryMember, TelemetryViewer, ReadDataAsset, DataObservabilityAdmin, DataObservabilityMember, DataObservabilityViewer",
          "DataAlert.dataStore reads DataStore.exposure for ProjectMember, Viewer, TelemetryAdmin, TelemetryMember, TelemetryViewer, ReadDataAsset, DataObservabilityAdmin, DataObservabilityMember, DataObservabilityViewer",
          "DataWarehouseJob.dataStore reads DataStore.riskScore for ProjectMember, Viewer, TelemetryAdmin, TelemetryMember, TelemetryViewer, ReadDataAsset, DataObservabilityAdmin, DataObservabilityMember, DataObservabilityViewer",
          "DataSecurityIssue.dataStore reads DataStore.cloudAccountNumber for ReadDataSecurityIssue",
          // The record of processing's, added since 17.1.0 (#10375).
          "DataAsset.dataStore reads DataStore.dataSubjects for ProjectMember, Viewer, TelemetryAdmin, TelemetryMember, TelemetryViewer, ReadDataAsset, DataObservabilityAdmin, DataObservabilityMember, DataObservabilityViewer",
          "DataSecurityIssue.dataStore reads DataStore.legalBasis for ReadDataSecurityIssue",
        ]),
      );
      /*
       * Each of the 44 - the 42 of 17.1.0, with the legal basis and the
       * people it is about - through each of the nine relations that reach
       * a store.
       */
      expect(unrecorded.length).toBe(44 * 9);
    } finally {
      for (const metadata of heldToOwnRead) {
        metadata.relationReaders = RelationReaders.ColumnReaders;
      }
    }

    expect(getUnrecordedWiderReads(WIDER_READS, WIDER_ON_PURPOSE)).toEqual([]);
  });

  test("a project's reseller license, which nobody reads, is no relation's either", () => {
    const project: Project = new Project();

    expect(
      Boolean(
        project.getTableColumnMetadata("resellerLicenseId")
          .canReadOnRelationQuery,
      ),
    ).toBe(false);
    expect(
      WIDER_READS.filter((read: WiderRelationRead): boolean => {
        return read.relatedModel === "Project" && !isTenantColumn(read);
      }),
    ).toEqual([]);
  });
});

describe("a monitor's steps are no relation's label (#10309)", () => {
  const steps: TableColumnMetadata = new Monitor().getTableColumnMetadata(
    "monitorSteps",
  );

  const stepsReads: (
    reads: ReadonlyArray<WiderRelationRead>,
  ) => Array<WiderRelationRead> = (
    reads: ReadonlyArray<WiderRelationRead>,
  ): Array<WiderRelationRead> => {
    return reads.filter((read: WiderRelationRead): boolean => {
      return read.relatedModel === "Monitor" && read.column === "monitorSteps";
    });
  };

  test("no relation reads what a monitor checks: its steps", () => {
    expect(Boolean(steps.canReadOnRelationQuery)).toBe(false);
    expect(stepsReads(WIDER_READS)).toEqual([]);
    expect(recordedColumns(WIDER_ON_PURPOSE).has("Monitor.monitorSteps")).toBe(
      false,
    );
  });

  test("planted back as a label, as 17.1.0 shipped it, the guard names it through every relation that reaches a monitor, with who reads it there", () => {
    steps.canReadOnRelationQuery = true;

    try {
      const reads: Array<WiderRelationRead> = findWiderRelationReads(
        ALL_MODELS,
        [Monitor],
      );
      const unrecorded: Array<string> = getUnrecordedWiderReads(
        reads,
        WIDER_ON_PURPOSE,
      );

      /*
       * The plant is weighed against today's roles: a product's levels
       * (#10289) read a data check, a network device and an SLO as the role
       * they follow does, and may not read monitors, so the steps would
       * reach them too. The relations are the 44 #10309 closed, no more.
       */
      expect(unrecorded).toEqual(
        expect.arrayContaining([
          "Incident.monitors reads Monitor.monitorSteps for IncidentAdmin, IncidentMember, IncidentViewer, ReadProjectIncident",
          "Alert.monitor reads Monitor.monitorSteps for AlertAdmin, AlertMember, AlertViewer, ReadAlert",
          "AlertGroupingRule.monitors reads Monitor.monitorSteps for AlertAdmin, AlertMember, AlertViewer, ReadAlertGroupingRule",
          "CallLog.monitor reads Monitor.monitorSteps for ReadCallLog",
          "ScheduledMaintenance.monitors reads Monitor.monitorSteps for ScheduledMaintenanceAdmin, ScheduledMaintenanceMember, ScheduledMaintenanceViewer, ReadProjectScheduledMaintenance",
          "StatusPageResource.monitor reads Monitor.monitorSteps for StatusPageAdmin, StatusPageMember, StatusPageViewer",
          "DataCheck.monitor reads Monitor.monitorSteps for TelemetryAdmin, TelemetryMember, TelemetryViewer, ReadDataAsset, DataObservabilityAdmin, DataObservabilityMember, DataObservabilityViewer",
          "NetworkDevice.monitor reads Monitor.monitorSteps for SettingsAdmin, SettingsMember, SettingsViewer, ReadNetworkDevice, NetworkAdmin, NetworkMember, NetworkViewer",
          "ServiceLevelObjective.monitors reads Monitor.monitorSteps for ReadServiceLevelObjective, SloAdmin, SloMember, SloViewer",
        ]),
      );
      // Each of the 44 relations it was read wider through, and nothing else.
      expect(stepsReads(reads)).toHaveLength(44);
      expect(unrecorded).toHaveLength(44);
      expect(
        unrecorded.every((read: string): boolean => {
          return read.includes(" reads Monitor.monitorSteps for ");
        }),
      ).toBe(true);
    } finally {
      delete steps.canReadOnRelationQuery;
    }

    expect(getUnrecordedWiderReads(WIDER_READS, WIDER_ON_PURPOSE)).toEqual([]);
  });

  test("written down again with a reason, it fails as a column the guard no longer finds wider", () => {
    expect(
      getRecordedButNotWider(WIDER_READS, [
        {
          reason:
            "Planted: a monitor's steps, written down as if every reader of an incident or an alert read them through it, as before #10309.",
          columns: { Monitor: ["monitorSteps"] },
        },
      ]),
    ).toEqual(["Monitor.monitorSteps"]);
  });
});

describe("a Security record's details are no relation's label (#10310)", () => {
  interface HeldRecord {
    model: BaseModel;
    // What says which record it is: read by every reader of a relation to it.
    labels: Array<string>;
    // How many of its columns a relation reads only for its own readers.
    heldCount: number;
  }

  const RECORDS: Array<HeldRecord> = [
    {
      model: new ThreatIntelFeed(),
      labels: ["feedType", "isEnabled", "name"],
      heldCount: 19,
    },
    {
      model: new SecurityEventConnection(),
      labels: ["isEnabled", "name", "provider"],
      heldCount: 8,
    },
    {
      model: new DataSecurityScan(),
      labels: ["kind"],
      // With the requests a configuration read sent the cloud (#12357).
      heldCount: 14,
    },
    {
      model: new SecurityCase(),
      labels: ["caseNumber", "caseNumberWithPrefix"],
      // With when an automatic response blocked its address, and how soon (#10350).
      heldCount: 21,
    },
    {
      model: new CloudConnection(),
      labels: ["isEnabled", "name", "provider"],
      heldCount: 7,
    },
    { model: new CloudAccount(), labels: ["name", "provider"], heldCount: 6 },
  ];

  const heldOf: (record: HeldRecord) => Array<TableColumnMetadata> = (
    record: HeldRecord,
  ): Array<TableColumnMetadata> => {
    return Object.values(getTableColumns(record.model)).filter(
      (metadata: TableColumnMetadata | undefined): boolean => {
        return RelationReadersUtil.isHeldToItsOwnRead(metadata);
      },
    ) as Array<TableColumnMetadata>;
  };

  test.each(
    RECORDS.map((record: HeldRecord): [string, HeldRecord] => {
      return [record.model.tableName!, record];
    }),
  )(
    "%s: every reader of a relation reads which record it is, and the rest only its own readers",
    (_name: string, record: HeldRecord) => {
      const columns: Dictionary<TableColumnMetadata> = getTableColumns(
        record.model,
      );
      const labels: Array<string> = Object.keys(columns).filter(
        (column: string): boolean => {
          return (
            !ALWAYS_SELECTABLE_COLUMNS.includes(column) &&
            column !== "projectId" &&
            RelationReadersUtil.isReadByEveryReaderOfTheRelation(
              columns[column],
            )
          );
        },
      );
      const held: Array<string> = Object.keys(columns).filter(
        (column: string): boolean => {
          return RelationReadersUtil.isHeldToItsOwnRead(columns[column]);
        },
      );

      expect(labels.sort()).toEqual(record.labels);
      expect(held).toHaveLength(record.heldCount);

      for (const column of held) {
        expect({
          column: column,
          readers: [
            ...(record.model.getColumnAccessControlFor(column)?.read || []),
          ].sort(),
        }).toEqual({
          column: column,
          readers: [...(record.model.readRecordPermissions || [])].sort(),
        });
      }

      // On the guard's list, only which record it is.
      expect(
        WIDER_ON_PURPOSE.flatMap((entry: WiderOnPurpose): Array<string> => {
          return entry.columns[record.model.tableName!] || [];
        }).sort(),
      ).toEqual(record.labels);
    },
  );

  test("as 17.1.0 shipped them, the guard names each detail through each relation that read it wider, and who read it", () => {
    const held: Array<TableColumnMetadata> = RECORDS.flatMap(heldOf);

    expect(held).toHaveLength(75);

    // The column metadata is the models' own: planted off, and put back.
    for (const metadata of held) {
      delete metadata.relationReaders;
    }

    try {
      const unrecorded: Array<string> = getUnrecordedWiderReads(
        findWiderRelationReads(
          ALL_MODELS,
          RECORDS.map((record: HeldRecord): ModelType => {
            return record.model.constructor as ModelType;
          }),
        ),
        WIDER_ON_PURPOSE,
      );

      expect(unrecorded).toEqual(
        expect.arrayContaining([
          "SecurityWatchlist.threatIntelFeed reads ThreatIntelFeed.listUrl for ReadProjectDetectionRule",
          "SecurityWatchlist.threatIntelFeed reads ThreatIntelFeed.apiRootUrl for ReadProjectDetectionRule",
          "SecurityWatchlist.threatIntelFeed reads ThreatIntelFeed.nextPageToken for ReadProjectDetectionRule",
          "ThreatIntelFeed.securityEventConnection reads SecurityEventConnection.cursor for ReadProjectThreatIntelFeed",
          "DataStoreFinding.lastScan reads DataSecurityScan.errorMessage for ReadDataStoreFinding",
          "DataSecurityIssue.securityCase reads SecurityCase.title for ReadDataSecurityIssue",
          "DataSecurityIssue.securityCase reads SecurityCase.verdict for ReadDataSecurityIssue",
          "DataStore.cloudConnection reads CloudConnection.config for SecurityAdmin, SecurityMember, SecurityViewer, ReadDataStore",
          "DataSecurityScan.cloudConnection reads CloudConnection.config for SecurityAdmin, SecurityMember, SecurityViewer, ReadDataSecurityScan",
          "DataStore.cloudAccount reads CloudAccount.accountId for SecurityAdmin, SecurityMember, SecurityViewer, ReadDataStore",
          /*
           * Weighed against today's models: a block names the case it was
           * made for (#10338), and App Platforms' levels read a cloud's
           * resources, not its connections (#10289).
           */
          "SecurityBlock.securityCase reads SecurityCase.title for ReadSecurityBlock",
          "CloudResource.cloudConnection reads CloudConnection.config for AppPlatformAdmin, AppPlatformMember, AppPlatformViewer",
          "CloudResource.cloudConnection reads CloudConnection.lastError for AppPlatformAdmin, AppPlatformMember, AppPlatformViewer",
          "CloudResource.cloudConnection reads CloudConnection.addedMetrics for AppPlatformAdmin, AppPlatformMember, AppPlatformViewer",
        ]),
      );
      /*
       * Each detail through each relation it was read wider through: a
       * case's through three (an issue's, a block's and what an automatic
       * response policy did about it, #10350), a cloud connection's
       * through four (a store's, a scan's, a cloud resource's and a cloud
       * WAF's, #10344).
       */
      expect(unrecorded).toHaveLength(19 + 8 + 14 + 21 * 3 + 7 * 4 + 6);
    } finally {
      for (const metadata of held) {
        metadata.relationReaders = RelationReaders.ColumnReaders;
      }
    }

    expect(getUnrecordedWiderReads(WIDER_READS, WIDER_ON_PURPOSE)).toEqual([]);
  });

  test("one detail planted back as a label fails the guard alone: a feed's list URL, which can carry a token", () => {
    const listUrl: TableColumnMetadata =
      new ThreatIntelFeed().getTableColumnMetadata("listUrl");

    delete listUrl.relationReaders;

    try {
      expect(
        getUnrecordedWiderReads(
          findWiderRelationReads(ALL_MODELS, [ThreatIntelFeed]),
          WIDER_ON_PURPOSE,
        ),
      ).toEqual([
        "SecurityWatchlist.threatIntelFeed reads ThreatIntelFeed.listUrl for ReadProjectDetectionRule",
      ]);
    } finally {
      listUrl.relationReaders = RelationReaders.ColumnReaders;
    }
  });

  test("the details written down again with the old reason fail as columns the guard no longer finds wider", () => {
    expect(
      getRecordedButNotWider(WIDER_READS, [
        {
          reason:
            "Planted: a feed's list URL and a cloud connection's configuration, written down as if every reader of a watchlist or a data store read them, as before #10310.",
          columns: {
            CloudConnection: ["config"],
            ThreatIntelFeed: ["listUrl"],
          },
        },
      ]),
    ).toEqual(["CloudConnection.config", "ThreatIntelFeed.listUrl"]);
  });
});

/*
 * The guard, on models planted here: a vault only the Security tiers read,
 * and a record every Viewer reads that names its vault.
 */
@TableMetadata({
  tableName: "PlantedVault",
  singularName: "Planted Vault",
  pluralName: "Planted Vaults",
  icon: IconProp.Lock,
  tableDescription: "A record only the Security tiers read.",
})
@TableAccessControl({
  create: [],
  read: [Permission.SecurityAdmin, Permission.SecurityViewer],
  update: [],
  delete: [],
})
class PlantedVault extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [Permission.SecurityAdmin, Permission.SecurityViewer],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Name",
  })
  public name?: string = undefined;

  // #10281's mistake: a security fact marked a label.
  @ColumnAccessControl({
    create: [],
    read: [Permission.SecurityAdmin, Permission.SecurityViewer],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Sensitivity",
  })
  public sensitivity?: string = undefined;

  // The fix: held to its own read through every relation.
  @ColumnAccessControl({
    create: [],
    read: [Permission.SecurityAdmin, Permission.SecurityViewer],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Exposure",
  })
  public exposure?: string = undefined;

  // No relation reads it at all.
  @ColumnAccessControl({
    create: [],
    read: [Permission.SecurityAdmin, Permission.SecurityViewer],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Data Types",
  })
  public dataTypes?: string = undefined;
}

@TableMetadata({
  tableName: "PlantedViewerRecord",
  singularName: "Planted Viewer Record",
  pluralName: "Planted Viewer Records",
  icon: IconProp.TableCells,
  tableDescription: "A record every Viewer reads, that names its vault.",
})
@TableAccessControl({
  create: [],
  read: [Permission.ProjectOwner, Permission.Viewer],
  update: [],
  delete: [],
})
class PlantedViewerRecord extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [Permission.ProjectOwner, Permission.Viewer],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Entity,
    modelType: PlantedVault,
    manyToOneRelationColumn: "vaultId",
    title: "Vault",
  })
  public vault?: PlantedVault = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.ProjectOwner, Permission.Viewer],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    canReadOnRelationQuery: true,
    title: "Vault ID",
  })
  public vaultId?: ObjectID = undefined;
}

// A record every member of the project reads, whatever their role.
@TableMetadata({
  tableName: "PlantedMemberRecord",
  singularName: "Planted Member Record",
  pluralName: "Planted Member Records",
  icon: IconProp.TableCells,
  tableDescription: "A record every member reads, that names its vault.",
})
@TableAccessControl({
  create: [],
  read: [Permission.ProjectUser],
  update: [],
  delete: [],
})
class PlantedMemberRecord extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [Permission.ProjectUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Entity,
    modelType: PlantedVault,
    manyToOneRelationColumn: "vaultId",
    title: "Vault",
  })
  public vault?: PlantedVault = undefined;
}

describe("the guard fails on a planted relation read wider than its column's own read", () => {
  const plantedReads: Array<WiderRelationRead> = findWiderRelationReads([
    PlantedViewerRecord,
  ]);

  test("a security fact marked a label is found, with who reads it through which relation", () => {
    expect(plantedReads).toEqual(
      expect.arrayContaining([
        {
          model: "PlantedViewerRecord",
          relation: "vault",
          relatedModel: "PlantedVault",
          column: "sensitivity",
          readers: [Permission.ProjectOwner, Permission.Viewer],
        },
      ]),
    );
    expect(getUnrecordedWiderReads(plantedReads, [])).toEqual([
      "PlantedViewerRecord.vault reads PlantedVault.name for ProjectOwner, Viewer",
      "PlantedViewerRecord.vault reads PlantedVault.sensitivity for ProjectOwner, Viewer",
    ]);
  });

  test("held to its own read, or kept off relations, a column is no wider read", () => {
    expect(
      plantedReads
        .map((read: WiderRelationRead): string => {
          return read.column;
        })
        .sort(),
    ).toEqual(["name", "sensitivity"]);
  });

  test("written down with its reason, a label passes, and only the one written down", () => {
    const recorded: Array<WiderOnPurpose> = [
      {
        reason:
          "Planted: which vault a record names, by its name, for every reader of the record that names it - the label the page draws.",
        columns: { PlantedVault: ["name"] },
      },
    ];

    expect(getUnrecordedWiderReads(plantedReads, recorded)).toEqual([
      "PlantedViewerRecord.vault reads PlantedVault.sensitivity for ProjectOwner, Viewer",
    ]);
  });

  test("a column written down that no relation reads wider fails too, until it comes off", () => {
    expect(
      getRecordedButNotWider(plantedReads, [
        {
          reason:
            "Planted: a column held to its own read, written down as if every reader of the record read it through the relation.",
          columns: { PlantedVault: ["name", "exposure"] },
        },
      ]),
    ).toEqual(["PlantedVault.exposure"]);
  });

  test("a record every member reads names its readers as any member", () => {
    expect(
      findWiderRelationReads([PlantedMemberRecord]).map(
        (read: WiderRelationRead): string => {
          return `${read.column}: ${read.readers.join(", ")}`;
        },
      ),
    ).toEqual([`name: ${ANY_MEMBER}`, `sensitivity: ${ANY_MEMBER}`]);
  });
});
