import { RuleCriteriaOperator } from "./RuleCriteria";

/**
 * The complete API allowlist for configurable rule criteria.
 *
 * Keep this registry in lockstep with the dashboard forms and runtime
 * evaluators. The source-contract suite checks both sides so a newly exposed
 * action field can never become a match predicate by accident.
 */
export const RULE_CRITERIA_FIELDS_BY_MODEL: Readonly<
  Record<string, ReadonlyArray<string>>
> = {
  /*
   * Which resolved incidents OneUptime AI drafts a postmortem for: an AI
   * rule's incident share, read by the same matcher.
   */
  AIPostmortemRule: [
    "monitors",
    "incidentSeverities",
    "labels",
    "monitorLabels",
    "titlePattern",
    "descriptionPattern",
  ],
  AlertEpisodeLabelRule: [
    "alertSeverities",
    "episodeLabels",
    "episodeTitlePattern",
    "episodeDescriptionPattern",
  ],
  AlertEpisodeOnCallRule: [
    "alertSeverities",
    "episodeLabels",
    "episodeTitlePattern",
    "episodeDescriptionPattern",
  ],
  AlertEpisodeOwnerRule: [
    "alertSeverities",
    "episodeLabels",
    "episodeTitlePattern",
    "episodeDescriptionPattern",
  ],
  AlertEpisodePrivacyRule: [
    "alertSeverities",
    "episodeLabels",
    "episodeTitlePattern",
    "episodeDescriptionPattern",
  ],
  AlertGroupingRule: [
    "monitors",
    "alertSeverities",
    "alertLabels",
    "monitorLabels",
    "monitorType",
    "alertTitlePattern",
    "alertDescriptionPattern",
    "monitorNamePattern",
    "monitorDescriptionPattern",
  ],
  /*
   * Which alerts have an incident declared from them: the first enabled
   * rule that matches decides (AlertIncidentRuleEngineService).
   */
  AlertIncidentRule: [
    "monitors",
    "alertSeverities",
    "alertLabels",
    "monitorLabels",
    "alertTitlePattern",
    "alertDescriptionPattern",
    "monitorNamePattern",
    "monitorDescriptionPattern",
  ],
  AlertLabelRule: [
    "monitors",
    "alertSeverities",
    "alertLabels",
    "monitorLabels",
    "monitorType",
    "alertTitlePattern",
    "alertDescriptionPattern",
    "monitorNamePattern",
    "monitorDescriptionPattern",
  ],
  AlertOnCallRule: [
    "monitors",
    "alertSeverities",
    "alertLabels",
    "monitorLabels",
    "alertTitlePattern",
    "alertDescriptionPattern",
    "monitorNamePattern",
    "monitorDescriptionPattern",
  ],
  AlertOwnerRule: [
    "monitors",
    "alertSeverities",
    "alertLabels",
    "monitorLabels",
    "monitorType",
    "alertTitlePattern",
    "alertDescriptionPattern",
    "monitorNamePattern",
    "monitorDescriptionPattern",
  ],
  AlertPrivacyRule: [
    "monitors",
    "alertSeverities",
    "alertLabels",
    "monitorLabels",
    "monitorType",
    "alertTitlePattern",
    "alertDescriptionPattern",
    "monitorNamePattern",
    "monitorDescriptionPattern",
  ],
  AlertReminderRule: ["alertSeverities", "labels"],
  /*
   * The AI rules of incidents and alerts (investigation rules merged in),
   * of the telemetry products - profile AI rules match the service the
   * slow code is in - of Data Security, which match an issue by its
   * check, its store and its data, and of savings (#11010), which match a
   * saving by its kind of change, its resource's environment and its cloud
   * (Types/AI/AiRuleCriteria holds each kind to its share).
   */
  AutoRemediationRule: [
    "monitors",
    "incidentSeverities",
    "alertSeverities",
    "labels",
    "monitorLabels",
    "titlePattern",
    "descriptionPattern",
    "services",
    "serviceLabels",
    "serviceNamePattern",
    "dataSecurityChecks",
    "dataSecurityCheckGroups",
    "dataSecuritySeverities",
    "dataStoreSensitivities",
    "dataStoreKinds",
    "dataStoreProviders",
    "dataStoreEnvironments",
    "dataStoreLabels",
    "dataCategories",
    "cloudSavingActionGroups",
    "cloudSavingEnvironments",
    "cloudSavingProviders",
  ],
  CephClusterLabelRule: [
    "cephClusterLabels",
    "cephClusterNamePattern",
    "cephClusterDescriptionPattern",
  ],
  CephClusterOwnerRule: [
    "cephClusterLabels",
    "cephClusterNamePattern",
    "cephClusterDescriptionPattern",
  ],
  CloudResourceLabelRule: [
    "matchLabels",
    "nameRegexPattern",
    "descriptionRegexPattern",
    "cloudTagPattern",
  ],
  CloudResourceOwnerRule: [
    "matchLabels",
    "nameRegexPattern",
    "descriptionRegexPattern",
    "cloudTagPattern",
  ],
  DashboardLabelRule: [
    "dashboardLabels",
    "dashboardNamePattern",
    "dashboardDescriptionPattern",
  ],
  DashboardOwnerRule: [
    "dashboardLabels",
    "dashboardNamePattern",
    "dashboardDescriptionPattern",
  ],
  // A table's labels, its name, the database it is in and its schema.
  DataAssetLabelRule: [
    "matchLabels",
    "nameRegexPattern",
    "databaseRegexPattern",
    "schemaRegexPattern",
  ],
  DataAssetOwnerRule: [
    "matchLabels",
    "nameRegexPattern",
    "databaseRegexPattern",
    "schemaRegexPattern",
  ],
  // A pipeline's name and its namespace: a pipeline has no labels (#9527).
  DataPipelineOwnerRule: ["nameRegexPattern", "namespaceRegexPattern"],
  // A data store's labels, its name and description, and its cloud tags.
  DataStoreLabelRule: [
    "matchLabels",
    "nameRegexPattern",
    "descriptionRegexPattern",
    "cloudTagPattern",
  ],
  DataStoreOwnerRule: [
    "matchLabels",
    "nameRegexPattern",
    "descriptionRegexPattern",
    "cloudTagPattern",
  ],
  DatabaseServerLabelRule: [
    "databaseServerLabels",
    "databaseServerNamePattern",
    "databaseServerDescriptionPattern",
  ],
  DatabaseServerOwnerRule: [
    "databaseServerLabels",
    "databaseServerNamePattern",
    "databaseServerDescriptionPattern",
  ],
  DockerHostLabelRule: [
    "dockerHostLabels",
    "dockerHostNamePattern",
    "dockerHostDescriptionPattern",
  ],
  DockerHostOwnerRule: [
    "dockerHostLabels",
    "dockerHostNamePattern",
    "dockerHostDescriptionPattern",
  ],
  DockerSwarmClusterLabelRule: [
    "dockerSwarmClusterLabels",
    "dockerSwarmClusterNamePattern",
    "dockerSwarmClusterDescriptionPattern",
  ],
  DockerSwarmClusterOwnerRule: [
    "dockerSwarmClusterLabels",
    "dockerSwarmClusterNamePattern",
    "dockerSwarmClusterDescriptionPattern",
  ],
  HostLabelRule: ["hostLabels", "hostNamePattern", "hostDescriptionPattern"],
  HostOwnerRule: ["hostLabels", "hostNamePattern", "hostDescriptionPattern"],
  IncidentEpisodeLabelRule: [
    "incidentSeverities",
    "episodeLabels",
    "episodeTitlePattern",
    "episodeDescriptionPattern",
  ],
  IncidentEpisodeOnCallRule: [
    "incidentSeverities",
    "episodeLabels",
    "episodeTitlePattern",
    "episodeDescriptionPattern",
  ],
  IncidentEpisodeOwnerRule: [
    "incidentSeverities",
    "episodeLabels",
    "episodeTitlePattern",
    "episodeDescriptionPattern",
  ],
  IncidentEpisodePrivacyRule: [
    "incidentSeverities",
    "episodeLabels",
    "episodeTitlePattern",
    "episodeDescriptionPattern",
  ],
  IncidentGroupingRule: [
    "monitors",
    "incidentSeverities",
    "incidentLabels",
    "monitorLabels",
    "incidentTitlePattern",
    "incidentDescriptionPattern",
    "monitorNamePattern",
    "monitorDescriptionPattern",
  ],
  IncidentLabelRule: [
    "monitors",
    "incidentSeverities",
    "incidentLabels",
    "monitorLabels",
    "monitorType",
    "incidentTitlePattern",
    "incidentDescriptionPattern",
    "monitorNamePattern",
    "monitorDescriptionPattern",
  ],
  IncidentOnCallRule: [
    "monitors",
    "incidentSeverities",
    "incidentLabels",
    "monitorLabels",
    "incidentTitlePattern",
    "incidentDescriptionPattern",
    "monitorNamePattern",
    "monitorDescriptionPattern",
  ],
  IncidentOwnerRule: [
    "monitors",
    "incidentSeverities",
    "incidentLabels",
    "monitorLabels",
    "monitorType",
    "incidentTitlePattern",
    "incidentDescriptionPattern",
    "monitorNamePattern",
    "monitorDescriptionPattern",
  ],
  IncidentPrivacyRule: [
    "monitors",
    "incidentSeverities",
    "incidentLabels",
    "monitorLabels",
    "monitorType",
    "incidentTitlePattern",
    "incidentDescriptionPattern",
    "monitorNamePattern",
    "monitorDescriptionPattern",
  ],
  IncidentReminderRule: ["incidentSeverities", "labels"],
  IncidentSlaRule: [
    "monitors",
    "incidentSeverities",
    "incidentLabels",
    "monitorLabels",
    "incidentTitlePattern",
    "incidentDescriptionPattern",
  ],
  IncomingCallPolicyLabelRule: [
    "incomingCallPolicyLabels",
    "incomingCallPolicyNamePattern",
    "incomingCallPolicyDescriptionPattern",
  ],
  IncomingCallPolicyOwnerRule: [
    "incomingCallPolicyLabels",
    "incomingCallPolicyNamePattern",
    "incomingCallPolicyDescriptionPattern",
  ],
  IoTFleetLabelRule: [
    "iotFleetLabels",
    "iotFleetNamePattern",
    "iotFleetDescriptionPattern",
  ],
  IoTFleetOwnerRule: [
    "iotFleetLabels",
    "iotFleetNamePattern",
    "iotFleetDescriptionPattern",
  ],
  KubernetesClusterLabelRule: [
    "kubernetesClusterLabels",
    "kubernetesClusterNamePattern",
    "kubernetesClusterDescriptionPattern",
  ],
  KubernetesClusterOwnerRule: [
    "kubernetesClusterLabels",
    "kubernetesClusterNamePattern",
    "kubernetesClusterDescriptionPattern",
  ],
  MessageQueueLabelRule: [
    "messageQueueLabels",
    "messageQueueNamePattern",
    "messageQueueDescriptionPattern",
    "messageQueueSystemPattern",
  ],
  MessageQueueOwnerRule: [
    "messageQueueLabels",
    "messageQueueNamePattern",
    "messageQueueDescriptionPattern",
    "messageQueueSystemPattern",
  ],
  MonitorLabelRule: [
    "monitorLabels",
    "monitorNamePattern",
    "monitorDescriptionPattern",
  ],
  MonitorOwnerRule: [
    "monitorLabels",
    "monitorNamePattern",
    "monitorDescriptionPattern",
  ],
  NetworkDeviceAutoImportRule: [
    "ipMatchTarget",
    "sysNamePattern",
    "sysDescrPattern",
    "sysObjectIdPattern",
  ],
  /*
   * Which devices a naming rule names (issue #6619): read by
   * NamingRuleMatcher, on the facts the naming engine gathers for a device
   * being imported or already in the project.
   */
  NetworkDeviceNamingRule: [
    "ipMatchTarget",
    "discoveredNamePattern",
    "macAddressPattern",
    "vendorPattern",
    "sites",
  ],
  NetworkDeviceLabelRule: [
    "networkDeviceLabels",
    "networkDeviceNamePattern",
    "networkDeviceDescriptionPattern",
  ],
  NetworkDeviceOwnerRule: [
    "networkDeviceLabels",
    "networkDeviceNamePattern",
    "networkDeviceDescriptionPattern",
  ],
  NetworkSiteAssignmentRule: ["subnetCidr", "hostnamePattern"],
  OnCallDutyPolicyLabelRule: [
    "onCallDutyPolicyLabels",
    "onCallDutyPolicyNamePattern",
    "onCallDutyPolicyDescriptionPattern",
  ],
  OnCallDutyPolicyOwnerRule: [
    "onCallDutyPolicyLabels",
    "onCallDutyPolicyNamePattern",
    "onCallDutyPolicyDescriptionPattern",
  ],
  OnCallDutyPolicyScheduleLabelRule: [
    "onCallDutyPolicyScheduleLabels",
    "onCallDutyPolicyScheduleNamePattern",
    "onCallDutyPolicyScheduleDescriptionPattern",
  ],
  OnCallDutyPolicyScheduleOwnerRule: [
    "onCallDutyPolicyScheduleLabels",
    "onCallDutyPolicyScheduleNamePattern",
    "onCallDutyPolicyScheduleDescriptionPattern",
  ],
  PodmanHostLabelRule: [
    "podmanHostLabels",
    "podmanHostNamePattern",
    "podmanHostDescriptionPattern",
  ],
  PodmanHostOwnerRule: [
    "podmanHostLabels",
    "podmanHostNamePattern",
    "podmanHostDescriptionPattern",
  ],
  ProxmoxClusterLabelRule: [
    "proxmoxClusterLabels",
    "proxmoxClusterNamePattern",
    "proxmoxClusterDescriptionPattern",
  ],
  OpenStackCloudLabelRule: [
    "openStackCloudLabels",
    "openStackCloudNamePattern",
    "openStackCloudDescriptionPattern",
  ],
  ProxmoxClusterOwnerRule: [
    "proxmoxClusterLabels",
    "proxmoxClusterNamePattern",
    "proxmoxClusterDescriptionPattern",
  ],
  OpenStackCloudOwnerRule: [
    "openStackCloudLabels",
    "openStackCloudNamePattern",
    "openStackCloudDescriptionPattern",
  ],
  RumApplicationLabelRule: [
    "matchLabels",
    "nameRegexPattern",
    "descriptionRegexPattern",
  ],
  RumApplicationOwnerRule: [
    "matchLabels",
    "nameRegexPattern",
    "descriptionRegexPattern",
  ],
  RunbookLabelRule: [
    "runbookLabels",
    "runbookNamePattern",
    "runbookDescriptionPattern",
  ],
  RunbookOwnerRule: [
    "runbookLabels",
    "runbookNamePattern",
    "runbookDescriptionPattern",
  ],
  /*
   * One table for incident, alert and scheduled maintenance runbook rules:
   * the union of what the three match on. Each rule may only use its own
   * trigger's share (Types/Runbook/RunbookRuleCriteria). titlePattern stays
   * the first pattern field: it is the column the legacy shadow writes.
   */
  RunbookRule: [
    "monitors",
    "incidentSeverities",
    "alertSeverities",
    "labels",
    "monitorLabels",
    "titlePattern",
    "descriptionPattern",
    "monitorNamePattern",
    "monitorDescriptionPattern",
  ],
  ScheduledMaintenanceLabelRule: [
    "monitors",
    "scheduledMaintenanceLabels",
    "monitorLabels",
    "titlePattern",
    "descriptionPattern",
    "monitorNamePattern",
    "monitorDescriptionPattern",
  ],
  ScheduledMaintenanceOwnerRule: [
    "monitors",
    "scheduledMaintenanceLabels",
    "monitorLabels",
    "titlePattern",
    "descriptionPattern",
    "monitorNamePattern",
    "monitorDescriptionPattern",
  ],
  ScheduledMaintenanceReminderRule: ["labels"],
  ServerlessFunctionLabelRule: [
    "matchLabels",
    "nameRegexPattern",
    "descriptionRegexPattern",
  ],
  ServerlessFunctionOwnerRule: [
    "matchLabels",
    "nameRegexPattern",
    "descriptionRegexPattern",
  ],
  ServiceLabelRule: [
    "serviceLabels",
    "serviceNamePattern",
    "serviceDescriptionPattern",
  ],
  ServiceLevelObjectiveLabelRule: [
    "serviceLevelObjectiveLabels",
    "serviceLevelObjectiveNamePattern",
    "serviceLevelObjectiveDescriptionPattern",
  ],
  ServiceLevelObjectiveMonitorRule: [
    "monitorLabels",
    "monitorType",
    "monitorNamePattern",
    "monitorDescriptionPattern",
  ],
  ServiceLevelObjectiveOwnerRule: [
    "serviceLevelObjectiveLabels",
    "serviceLevelObjectiveNamePattern",
    "serviceLevelObjectiveDescriptionPattern",
  ],
  ServiceOwnerRule: [
    "serviceLabels",
    "serviceNamePattern",
    "serviceDescriptionPattern",
  ],
  StatusPageLabelRule: [
    "statusPageLabels",
    "statusPageNamePattern",
    "statusPageDescriptionPattern",
  ],
  StatusPageMonitorGroupRule: ["monitorGroupLabels", "monitorGroupNamePattern"],
  StatusPageMonitorRule: [
    "monitorLabels",
    "monitorNamePattern",
    "monitorDescriptionPattern",
  ],
  StatusPageOwnerRule: [
    "statusPageLabels",
    "statusPageNamePattern",
    "statusPageDescriptionPattern",
  ],
  StorageArrayLabelRule: [
    "storageArrayLabels",
    "storageArrayNamePattern",
    "storageArrayDescriptionPattern",
  ],
  StorageArrayOwnerRule: [
    "storageArrayLabels",
    "storageArrayNamePattern",
    "storageArrayDescriptionPattern",
  ],
  VMwareVCenterLabelRule: [
    "vmwareVCenterLabels",
    "vmwareVCenterNamePattern",
    "vmwareVCenterDescriptionPattern",
  ],
  VMwareVCenterOwnerRule: [
    "vmwareVCenterLabels",
    "vmwareVCenterNamePattern",
    "vmwareVCenterDescriptionPattern",
  ],
  WorkflowLabelRule: [
    "workflowLabels",
    "workflowNamePattern",
    "workflowDescriptionPattern",
  ],
  WorkflowOwnerRule: [
    "workflowLabels",
    "workflowNamePattern",
    "workflowDescriptionPattern",
  ],
  XcpNgPoolLabelRule: [
    "xcpNgPoolLabels",
    "xcpNgPoolNamePattern",
    "xcpNgPoolDescriptionPattern",
  ],
  XcpNgPoolOwnerRule: [
    "xcpNgPoolLabels",
    "xcpNgPoolNamePattern",
    "xcpNgPoolDescriptionPattern",
  ],
} as const;

export type RegisteredRuleCriteriaModelName =
  keyof typeof RULE_CRITERIA_FIELDS_BY_MODEL;

/**
 * WHO OWNS THE RECORD (#9353): conditions on the people and teams on a
 * record's list of owners, which no column of the rule holds. Every field
 * above is one of the rule's own columns, matched the way the column was
 * before conditions existed; these live only in the rule's criteria.
 *
 * A filter's value is the ids of the people and teams picked, in one list,
 * compared with "Has any of" or "Has none of". The record's owners are read
 * when the rule is matched, as they are recorded - a member of an owning
 * team is not an owner by being in it - so an owner added later counts from
 * then on. It is the same matching as a workspace rule's owner condition
 * (#7583).
 */
export const RULE_CRITERIA_OWNER_FIELDS_BY_MODEL: Readonly<
  Record<string, ReadonlyArray<string>>
> = {
  AlertOnCallRule: ["alertOwners"],
} as const;

// How an owner condition compares: one of the picks is an owner, or none is.
export const RULE_CRITERIA_OWNER_OPERATORS: ReadonlyArray<RuleCriteriaOperator> =
  [RuleCriteriaOperator.HasAnyOf, RuleCriteriaOperator.HasNoneOf];

const RULE_CRITERIA_OWNER_FIELD_LOOKUP: Readonly<
  Record<string, ReadonlyArray<string>>
> = RULE_CRITERIA_OWNER_FIELDS_BY_MODEL;

// The owner fields of a kind of rule, or none.
export function getRuleCriteriaOwnerFieldsForModel(
  modelName: string,
): ReadonlyArray<string> {
  if (
    !Object.prototype.hasOwnProperty.call(
      RULE_CRITERIA_OWNER_FIELD_LOOKUP,
      modelName,
    )
  ) {
    return [];
  }

  return RULE_CRITERIA_OWNER_FIELD_LOOKUP[modelName] || [];
}

// Whether a field of a kind of rule is an owner condition.
export function isRuleCriteriaOwnerField(
  modelName: string,
  field: string,
): boolean {
  return getRuleCriteriaOwnerFieldsForModel(modelName).includes(field);
}

/**
 * The rule kinds that match nothing until they have a condition, so their
 * services refuse to save one with an empty condition list. Every other rule
 * kind reads "no conditions" as "match everything".
 *
 * The dashboard reads this to word the empty condition builder and the rule
 * summary, and to ask for a condition before the form is sent; the contract
 * test holds it to the services that refuse the empty list.
 */
export const RULE_CRITERIA_MODELS_REQUIRING_A_CONDITION: ReadonlyArray<RegisteredRuleCriteriaModelName> =
  [
    "NetworkDeviceAutoImportRule",
    "NetworkSiteAssignmentRule",
    "ServiceLevelObjectiveMonitorRule",
    "StatusPageMonitorGroupRule",
    "StatusPageMonitorRule",
  ];

export function isRuleCriteriaConditionRequired(
  modelName: string | null | undefined,
): boolean {
  if (!modelName) {
    return false;
  }

  return (
    RULE_CRITERIA_MODELS_REQUIRING_A_CONDITION as ReadonlyArray<string>
  ).includes(modelName);
}

const RULE_CRITERIA_FIELD_LOOKUP: Readonly<
  Record<string, ReadonlyArray<string>>
> = RULE_CRITERIA_FIELDS_BY_MODEL;

export function getRuleCriteriaFieldsForModel(
  modelName: string,
): ReadonlyArray<string> | undefined {
  /*
   * Own properties only: a plain index would answer inherited
   * Object.prototype members ("constructor", "toString", "__proto__") with
   * a function or object instead of undefined, turning an unregistered name
   * into a non-array allowlist that callers then call .includes() on.
   */
  if (
    !Object.prototype.hasOwnProperty.call(RULE_CRITERIA_FIELD_LOOKUP, modelName)
  ) {
    return undefined;
  }

  return RULE_CRITERIA_FIELD_LOOKUP[modelName];
}

export default RULE_CRITERIA_FIELDS_BY_MODEL;
