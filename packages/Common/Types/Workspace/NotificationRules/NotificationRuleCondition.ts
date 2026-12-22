import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import Label from "../../../Models/DatabaseModels/Label";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import ScheduledMaintenanceState from "../../../Models/DatabaseModels/ScheduledMaintenanceState";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import { DropdownOption } from "../../../UI/Components/Dropdown/Dropdown";
import DropdownUtil from "../../../UI/Utils/Dropdown";
import MonitorType from "../../Monitor/MonitorType";
import SecurityCasePriority from "../../../Models/DatabaseModels/SecurityCasePriority";
import SecurityCaseStatus from "../../../Models/DatabaseModels/SecurityCaseStatus";
import SecurityDetectionSource from "../../SecurityCase/SecurityDetectionSource";
import SecurityCasePriorities from "../../../Utils/SecurityCase/SecurityCasePriorities";
import SecurityCaseStatuses from "../../../Utils/SecurityCase/SecurityCaseStatuses";
import { isArchivedValue } from "../../../Utils/ArchivableValues";
import SloErrorBudgetPolicyChange, {
  SLO_ERROR_BUDGET_POLICY_CHANGES,
} from "../../ServiceLevelObjective/SloErrorBudgetPolicyChange";
import SloStatusChange, {
  SLO_STATUS_CHANGES,
} from "../../ServiceLevelObjective/SloStatusChange";
import WorkspaceType, { getWorkspaceTypeDisplayName } from "../WorkspaceType";
import BaseNotificationRule, {
  ExistingTeamChannels,
  getExistingTeamChannelGroups,
  splitExistingChannelNames,
} from "./BaseNotificationRule";
import NotificationRuleEventType from "./EventType";
import IncidentNotificationRule from "./NotificationRuleTypes/IncidentNotificationRule";

export enum NotificationRuleConditionCheckOn {
  MonitorName = "Monitor Name",
  IncidentTitle = "Incident Title",
  IncidentDescription = "Incident Description",
  IncidentSeverity = "Incident Severity",
  IncidentState = "Incident State",
  MonitorType = "Monitor Type",
  MonitorStatus = "Monitor Status",
  AlertTitle = "Alert Title",
  AlertDescription = "Alert Description",
  AlertSeverity = "Alert Severity",
  AlertState = "Alert State",
  AlertEpisodeTitle = "Alert Episode Title",
  AlertEpisodeDescription = "Alert Episode Description",
  AlertEpisodeSeverity = "Alert Episode Severity",
  AlertEpisodeState = "Alert Episode State",
  AlertEpisodeLabels = "Alert Episode Labels",
  IncidentEpisodeTitle = "Incident Episode Title",
  IncidentEpisodeDescription = "Incident Episode Description",
  IncidentEpisodeSeverity = "Incident Episode Severity",
  IncidentEpisodeState = "Incident Episode State",
  IncidentEpisodeLabels = "Incident Episode Labels",
  ScheduledMaintenanceTitle = "Scheduled Maintenance Title",
  ScheduledMaintenanceDescription = "Scheduled Maintenance Description",
  ScheduledMaintenanceState = "Scheduled Maintenance State",
  IncidentLabels = "Incident Labels",
  AlertLabels = "Alert Labels",
  MonitorLabels = "Monitor Labels",
  ScheduledMaintenanceLabels = "Scheduled Maintenance Labels",
  Monitors = "Monitors", // like monitor contains in the incident or scheduled event.

  // On Call Duty Policy
  OnCallDutyPolicyName = "On Call Duty Policy Name",
  OnCallDutyPolicyDescription = "On Call Duty Policy Description",
  OnCallDutyPolicyLabels = "On Call Duty Policy Labels",
  /*
   * The policy itself, picked from the project's and stored by its id
   * (#7554), as Monitors names monitors: a rule that names a policy keeps
   * matching when the policy is renamed. The name and description
   * conditions match words, for policies named alike.
   */
  OnCallDutyPolicies = "On-Call Policy",

  // Security Case
  SecurityCaseTitle = "Security Case Title",
  SecurityCaseDescription = "Security Case Description",
  SecurityCasePriority = "Security Case Priority",
  SecurityCaseStatus = "Security Case Status",
  SecurityCaseSource = "Security Case Source",
  SecurityCaseLabels = "Security Case Labels",

  // Security Hunt: the hunt whose scheduled run found events.
  SecurityHuntName = "Security Hunt Name",

  /*
   * Service Level Objective: the SLO whose error budget policy moved - by
   * its name, by the SLO itself, by its labels - and what moved
   * (SloErrorBudgetPolicyChange); or, for a rule that picks them, how its
   * status changed (SloStatusChange, #6596). Each change condition picks
   * the kind of change a rule posts (SloRuleChanges).
   */
  SloName = "SLO Name",
  Slos = "SLOs",
  SloLabels = "SLO Labels",
  SloErrorBudgetPolicyChange = "Error Budget Policy Change",
  SloStatusChange = "SLO Status Change",

  /*
   * WHO OWNS THE RECORD (#7554, #7583): the people and teams on its list of
   * owners, as they were added to it. The value is their ids, people's and
   * teams' in one list, and a record matches "is any of" when one of its
   * owner users or owner teams is picked. Owners are taken as recorded: a
   * member of an owning team is not an owner by being in the team, so
   * picking a person matches only what they own themselves. A record's
   * owners are read when it is posted about, so one added later is matched
   * from then on (an owner's arrival is posted, which checks the rules
   * again: createChannelsForRulesThatNowMatch).
   */
  IncidentOwners = "Incident Owner",
  AlertOwners = "Alert Owner",
  IncidentEpisodeOwners = "Incident Episode Owner",
  AlertEpisodeOwners = "Alert Episode Owner",
  ScheduledMaintenanceOwners = "Scheduled Maintenance Owner",
  MonitorOwners = "Monitor Owner",
  OnCallDutyPolicyOwners = "On-Call Policy Owner",
  SloOwners = "SLO Owner",
}

/*
 * What a record holds for each condition, by the field the condition checks:
 * its text, its ids, or undefined for a field the record does not have - a
 * condition on one never matches. A map lists every field, so a field added
 * here is one the matcher reads for every record (getValues fills the rest).
 */
export type NotificationRuleConditionValues = {
  [key in NotificationRuleConditionCheckOn]: string | Array<string> | undefined;
};

/*
 * The owners condition of each kind of record that has owners: the people
 * and teams on its list of owners. A security case and a hunt have none.
 */
export const OWNER_CHECK_ON_BY_EVENT_TYPE: Readonly<
  Partial<Record<NotificationRuleEventType, NotificationRuleConditionCheckOn>>
> = {
  [NotificationRuleEventType.Incident]:
    NotificationRuleConditionCheckOn.IncidentOwners,
  [NotificationRuleEventType.Alert]:
    NotificationRuleConditionCheckOn.AlertOwners,
  [NotificationRuleEventType.IncidentEpisode]:
    NotificationRuleConditionCheckOn.IncidentEpisodeOwners,
  [NotificationRuleEventType.AlertEpisode]:
    NotificationRuleConditionCheckOn.AlertEpisodeOwners,
  [NotificationRuleEventType.ScheduledMaintenance]:
    NotificationRuleConditionCheckOn.ScheduledMaintenanceOwners,
  [NotificationRuleEventType.Monitor]:
    NotificationRuleConditionCheckOn.MonitorOwners,
  [NotificationRuleEventType.OnCallDutyPolicy]:
    NotificationRuleConditionCheckOn.OnCallDutyPolicyOwners,
  [NotificationRuleEventType.ServiceLevelObjective]:
    NotificationRuleConditionCheckOn.SloOwners,
};

export const OWNER_CHECK_ONS: ReadonlyArray<NotificationRuleConditionCheckOn> =
  Object.values(
    OWNER_CHECK_ON_BY_EVENT_TYPE,
  ) as Array<NotificationRuleConditionCheckOn>;

/*
 * The fields picked from a fixed list every project shares, rather than
 * from the project's own records (isRecordValueField): a value of one is
 * never deleted.
 */
export const FIXED_LIST_CHECK_ONS: ReadonlyArray<NotificationRuleConditionCheckOn> =
  [
    NotificationRuleConditionCheckOn.MonitorType,
    NotificationRuleConditionCheckOn.SecurityCaseSource,
    NotificationRuleConditionCheckOn.SloErrorBudgetPolicyChange,
    NotificationRuleConditionCheckOn.SloStatusChange,
  ];

/*
 * The words a condition's field is shown with, where they differ from the
 * value stored in the rule. The on-call fields were named when the product
 * was "On Call Duty"; it is On-Call now (#6817), but a rule saved with
 * "On Call Duty Policy Name" must keep matching, so the value stays and only
 * what the Conditions step's dropdown and the rule's card say changes.
 */
export const CHECK_ON_LABELS: Readonly<
  Partial<Record<NotificationRuleConditionCheckOn, string>>
> = {
  [NotificationRuleConditionCheckOn.OnCallDutyPolicyName]:
    "On-Call Policy Name",
  [NotificationRuleConditionCheckOn.OnCallDutyPolicyDescription]:
    "On-Call Policy Description",
  [NotificationRuleConditionCheckOn.OnCallDutyPolicyLabels]:
    "On-Call Policy Labels",
};

// What a condition's field is called on screen, in English.
export function getCheckOnLabel(
  checkOn: NotificationRuleConditionCheckOn,
): string {
  return CHECK_ON_LABELS[checkOn] || checkOn;
}

export enum ConditionType {
  EqualTo = "Equal To",
  NotEqualTo = "Not Equal To",
  GreaterThan = "Greater Than",
  LessThan = "Less Than",
  GreaterThanOrEqualTo = "Greater Than Or Equal To",
  LessThanOrEqualTo = "Less Than Or Equal To",
  Contains = "Contains",
  ContainsAny = "Contains Any",
  NotContains = "Not Contains",
  StartsWith = "Starts With",
  EndsWith = "Ends With",
  IsEmpty = "Is Empty",
  IsNotEmpty = "Is Not Empty",
  True = "True",
  False = "False",
  ContainsAll = "Contains All",
}

export default interface NotificationRuleCondition {
  checkOn: NotificationRuleConditionCheckOn;
  conditionType: ConditionType | undefined;
  value: string | Array<string> | undefined;
}

export class NotificationRuleConditionUtil {
  /*
   * Why a rule cannot be saved, or null when it can: its conditions first,
   * then where it posts. The rule form asks the two on separate steps
   * (Conditions, then Destination), and each step checks its own half.
   */
  public static getValidationError(data: {
    notificationRule: IncidentNotificationRule;
    eventType: NotificationRuleEventType;
    workspaceType: WorkspaceType;
  }): string | null {
    return (
      NotificationRuleConditionUtil.getConditionsValidationError(data) ||
      NotificationRuleConditionUtil.getDestinationValidationError(data)
    );
  }

  // The rule's conditions: every one complete. No conditions at all is fine.
  public static getConditionsValidationError(data: {
    notificationRule: IncidentNotificationRule | undefined;
  }): string | null {
    for (const condition of data.notificationRule?.filters || []) {
      if (!condition.checkOn) {
        return "Check On is required";
      }

      if (!condition.conditionType) {
        return `Filter Condition is required for ${condition.checkOn}`;
      }

      if (!condition.value) {
        return `Value is required for ${condition.checkOn}`;
      }

      if (Array.isArray(condition.value) && condition.value.length === 0) {
        return `Value is required for ${condition.checkOn}`;
      }
    }

    return null;
  }

  /*
   * Where the rule posts: an event that can get a channel of its own needs
   * at least one destination, and every destination picked needs what it
   * posts to.
   */
  public static getDestinationValidationError(data: {
    notificationRule: IncidentNotificationRule | undefined;
    eventType: NotificationRuleEventType;
    workspaceType: WorkspaceType;
  }): string | null {
    const { eventType, workspaceType } = data;
    const notificationRule: Partial<IncidentNotificationRule> =
      data.notificationRule || {};

    if (
      eventType === NotificationRuleEventType.Incident ||
      eventType === NotificationRuleEventType.Alert ||
      eventType === NotificationRuleEventType.AlertEpisode ||
      eventType === NotificationRuleEventType.IncidentEpisode ||
      eventType === NotificationRuleEventType.ScheduledMaintenance
    ) {
      // either create a channel, post to an existing channel, or post to a chat.

      const workspaceDisplayName: string =
        getWorkspaceTypeDisplayName(workspaceType);

      if (
        !notificationRule.shouldCreateNewChannel &&
        !notificationRule.shouldPostToExistingChannel &&
        !notificationRule.shouldPostToExistingChat
      ) {
        return workspaceType === WorkspaceType.MicrosoftTeams
          ? `Please select a destination: create a ${workspaceDisplayName} channel, post to an existing ${workspaceDisplayName} channel, or post to an existing ${workspaceDisplayName} chat`
          : `Please select a destination: create a ${workspaceDisplayName} channel or post to an existing ${workspaceDisplayName} channel`;
      }

      if (notificationRule.shouldPostToExistingChannel) {
        const existingChannelError: string | null =
          this.getExistingChannelValidationError({
            notificationRule,
            workspaceType,
            workspaceDisplayName,
          });

        if (existingChannelError) {
          return existingChannelError;
        }
      }

      /*
       * A channel the rule creates needs no name: it is named after its
       * record (inc-42), and the rule's prefix, when it has one, goes in
       * front (WorkspaceChannelName).
       */
    }

    /*
     * A security case, a hunt and an SLO have no channel of their own, so
     * their rules post somewhere that exists: a channel, or (Microsoft
     * Teams) a chat.
     */
    if (
      eventType === NotificationRuleEventType.SecurityCase ||
      eventType === NotificationRuleEventType.SecurityHunt ||
      eventType === NotificationRuleEventType.ServiceLevelObjective
    ) {
      const workspaceDisplayName: string =
        getWorkspaceTypeDisplayName(workspaceType);

      if (
        !notificationRule.shouldPostToExistingChannel &&
        !notificationRule.shouldPostToExistingChat
      ) {
        return workspaceType === WorkspaceType.MicrosoftTeams
          ? `Please select a destination: post to an existing ${workspaceDisplayName} channel or to an existing ${workspaceDisplayName} chat`
          : `Please select a destination: post to an existing ${workspaceDisplayName} channel`;
      }

      if (notificationRule.shouldPostToExistingChannel) {
        const existingChannelError: string | null =
          this.getExistingChannelValidationError({
            notificationRule,
            workspaceType,
            workspaceDisplayName,
          });

        if (existingChannelError) {
          return existingChannelError;
        }
      }
    }

    if (notificationRule.shouldPostToExistingChat) {
      if (
        !notificationRule.existingChatIds ||
        notificationRule.existingChatIds.length === 0
      ) {
        const workspaceDisplayName: string =
          getWorkspaceTypeDisplayName(workspaceType);
        return `Please select at least one ${workspaceDisplayName} chat to post to. If no chats are listed, add the OneUptime app to a chat in ${workspaceDisplayName} first.`;
      }
    }

    return null;
  }

  private static getExistingChannelValidationError(data: {
    notificationRule: Partial<BaseNotificationRule>;
    workspaceType: WorkspaceType;
    workspaceDisplayName: string;
  }): string | null {
    const groups: Array<{
      teamId?: string | undefined;
      channelNames: Array<string>;
    }> = getExistingTeamChannelGroups(data.notificationRule);

    if (groups.length === 0) {
      return (
        "Existing " + data.workspaceDisplayName + " channel name is required"
      );
    }

    const additional: Array<ExistingTeamChannels> | undefined =
      data.notificationRule.additionalExistingTeamChannels;

    if (Array.isArray(additional) && additional.length > 0) {
      for (const entry of additional) {
        const teamId: string = entry?.teamId?.trim() || "";
        const channels: Array<string> = splitExistingChannelNames(
          entry?.channelNames,
        );

        if (data.workspaceType === WorkspaceType.MicrosoftTeams && !teamId) {
          return "Please select a Microsoft Teams team for every additional team row, or remove the empty row.";
        }

        if (channels.length === 0) {
          return (
            "Existing " +
            data.workspaceDisplayName +
            " channel name is required for every additional team row."
          );
        }
      }
    }

    return null;
  }

  /*
   * A condition with nothing in it yet - the row Add Condition draws, its
   * value "" - or one emptied again: no value, an empty list, or blank text.
   * A rule or summary is saved without such rows. A condition with text in
   * it ("Incident Title contains database") is not empty: the notification
   * rule table used to keep only conditions holding a list, so a rule saved
   * with a text condition lost it and fired for every event.
   */
  public static isEmptyCondition(
    condition: NotificationRuleCondition,
  ): boolean {
    const value: string | Array<string> | undefined = condition.value;

    if (!value) {
      return true;
    }

    if (Array.isArray(value)) {
      return value.length === 0;
    }

    if (typeof value === "string") {
      return value.trim().length === 0;
    }

    return false;
  }

  // The conditions with something in them, in their order.
  public static withoutEmptyConditions(
    conditions: Array<NotificationRuleCondition>,
  ): Array<NotificationRuleCondition> {
    return conditions.filter(
      (condition: NotificationRuleCondition): boolean => {
        return !NotificationRuleConditionUtil.isEmptyCondition(condition);
      },
    );
  }

  public static hasValueField(data: {
    checkOn: NotificationRuleConditionCheckOn;
    conditionType: ConditionType | undefined;
  }): boolean {
    switch (data.conditionType) {
      case ConditionType.IsEmpty:
      case ConditionType.IsNotEmpty:
      case ConditionType.True:
      case ConditionType.False:
        return false;
      default:
        return true;
    }
  }

  public static isDropdownValueField(data: {
    checkOn: NotificationRuleConditionCheckOn | undefined;
    conditionType: ConditionType | undefined;
  }): boolean {
    // incident state, alert state, monitor status, scheduled maintenance state, severit, labels, monitors are all dropdowns.

    if (!data.checkOn || !data.conditionType) {
      return false;
    }

    switch (data.checkOn) {
      case NotificationRuleConditionCheckOn.MonitorType:
      case NotificationRuleConditionCheckOn.IncidentState:
      case NotificationRuleConditionCheckOn.AlertState:
      case NotificationRuleConditionCheckOn.AlertEpisodeState:
      case NotificationRuleConditionCheckOn.IncidentEpisodeState:
      case NotificationRuleConditionCheckOn.MonitorStatus:
      case NotificationRuleConditionCheckOn.ScheduledMaintenanceState:
      case NotificationRuleConditionCheckOn.IncidentSeverity:
      case NotificationRuleConditionCheckOn.AlertSeverity:
      case NotificationRuleConditionCheckOn.AlertEpisodeSeverity:
      case NotificationRuleConditionCheckOn.IncidentEpisodeSeverity:
      case NotificationRuleConditionCheckOn.MonitorLabels:
      case NotificationRuleConditionCheckOn.IncidentLabels:
      case NotificationRuleConditionCheckOn.AlertLabels:
      case NotificationRuleConditionCheckOn.AlertEpisodeLabels:
      case NotificationRuleConditionCheckOn.IncidentEpisodeLabels:
      case NotificationRuleConditionCheckOn.ScheduledMaintenanceLabels:
      case NotificationRuleConditionCheckOn.OnCallDutyPolicyLabels:
      case NotificationRuleConditionCheckOn.OnCallDutyPolicies:
      case NotificationRuleConditionCheckOn.Monitors:
      case NotificationRuleConditionCheckOn.SecurityCasePriority:
      case NotificationRuleConditionCheckOn.SecurityCaseStatus:
      case NotificationRuleConditionCheckOn.SecurityCaseSource:
      case NotificationRuleConditionCheckOn.SecurityCaseLabels:
      case NotificationRuleConditionCheckOn.Slos:
      case NotificationRuleConditionCheckOn.SloLabels:
      case NotificationRuleConditionCheckOn.SloErrorBudgetPolicyChange:
      case NotificationRuleConditionCheckOn.SloStatusChange:
        return true;
      default:
        return false;
    }
  }

  /*
   * Whether a condition's value is people and teams, picked as owners are
   * (the people picker): an owners condition.
   */
  public static isPeopleValueField(data: {
    checkOn: NotificationRuleConditionCheckOn | undefined;
    conditionType: ConditionType | undefined;
  }): boolean {
    if (!data.checkOn || !data.conditionType) {
      return false;
    }

    return NotificationRuleConditionUtil.isOwnerCheckOn(data.checkOn);
  }

  // Whether a condition checks who owns the record (OWNER_CHECK_ONS).
  public static isOwnerCheckOn(
    checkOn: NotificationRuleConditionCheckOn | undefined,
  ): boolean {
    return Boolean(checkOn && OWNER_CHECK_ONS.includes(checkOn));
  }

  // Every field a record holds, each undefined unless `values` gives it.
  public static getValues(
    values: Partial<NotificationRuleConditionValues>,
  ): NotificationRuleConditionValues {
    const all: Partial<NotificationRuleConditionValues> = {};

    for (const checkOn of Object.values(NotificationRuleConditionCheckOn)) {
      all[checkOn] = undefined;
    }

    return { ...all, ...values } as NotificationRuleConditionValues;
  }

  /*
   * The fields a rule's conditions check: what a record has to be read for
   * before the rule is matched against it. A field no rule checks - who
   * owns the record, say - is not read at all.
   */
  public static getCheckOnsUsed(
    filters: Array<NotificationRuleCondition> | undefined | null,
  ): Set<NotificationRuleConditionCheckOn> {
    const used: Set<NotificationRuleConditionCheckOn> = new Set();

    for (const filter of filters || []) {
      if (filter?.checkOn) {
        used.add(filter.checkOn);
      }
    }

    return used;
  }

  /*
   * The ids a condition holds, as text: a list, or one id saved as text
   * before its field was a list. Blank entries are left out.
   */
  public static getValueIds(
    condition: NotificationRuleCondition | undefined | null,
  ): Array<string> {
    const value: unknown = condition?.value;
    const values: Array<unknown> = Array.isArray(value)
      ? value
      : value
        ? [value]
        : [];

    return values
      .map((item: unknown): string => {
        return item === undefined || item === null ? "" : String(item).trim();
      })
      .filter((item: string): boolean => {
        return item.length > 0;
      });
  }

  /*
   * Whether a condition's values are records of the project, held by their
   * ids - its states, severities, monitor statuses, labels, monitors, a
   * security case's priorities and statuses, SLOs and on-call policies -
   * rather than a fixed list every project shares (a monitor's type, what
   * raised a security case, what moved in an error budget policy). A
   * record can be deleted from under a condition; a fixed list's value
   * cannot.
   */
  public static isRecordValueField(
    checkOn: NotificationRuleConditionCheckOn | undefined,
  ): boolean {
    return (
      Boolean(checkOn) &&
      !FIXED_LIST_CHECK_ONS.includes(checkOn!) &&
      NotificationRuleConditionUtil.isDropdownValueField({
        checkOn: checkOn,
        conditionType: ConditionType.ContainsAny,
      })
    );
  }

  /*
   * The project's records a condition's values are picked from, by its
   * field (isRecordValueField): the same lists the value dropdown is built
   * from (getDropdownOptionsByCheckOn), archived ones among them. Undefined
   * for a field of a fixed list, and for a list the page could not read -
   * nothing is known to be gone from a list nobody read.
   */
  public static getRecordsByCheckOn(data: {
    checkOn: NotificationRuleConditionCheckOn | undefined;
    alertSeverities?: Array<AlertSeverity> | undefined;
    alertStates?: Array<AlertState> | undefined;
    incidentSeverities?: Array<IncidentSeverity> | undefined;
    monitorStatus?: Array<MonitorStatus> | undefined;
    incidentStates?: Array<IncidentState> | undefined;
    scheduledMaintenanceStates?: Array<ScheduledMaintenanceState> | undefined;
    labels?: Array<Label> | undefined;
    monitors?: Array<Monitor> | undefined;
    securityCasePriorities?: Array<SecurityCasePriority> | undefined;
    securityCaseStatuses?: Array<SecurityCaseStatus> | undefined;
    serviceLevelObjectives?: Array<ServiceLevelObjective> | undefined;
    onCallDutyPolicies?: Array<OnCallDutyPolicy> | undefined;
  }): Array<BaseModel> | undefined {
    switch (data.checkOn) {
      case NotificationRuleConditionCheckOn.IncidentSeverity:
      case NotificationRuleConditionCheckOn.IncidentEpisodeSeverity:
        return data.incidentSeverities;
      case NotificationRuleConditionCheckOn.AlertSeverity:
      case NotificationRuleConditionCheckOn.AlertEpisodeSeverity:
        return data.alertSeverities;
      case NotificationRuleConditionCheckOn.MonitorStatus:
        return data.monitorStatus;
      case NotificationRuleConditionCheckOn.IncidentState:
      case NotificationRuleConditionCheckOn.IncidentEpisodeState:
        return data.incidentStates;
      case NotificationRuleConditionCheckOn.AlertState:
      case NotificationRuleConditionCheckOn.AlertEpisodeState:
        return data.alertStates;
      case NotificationRuleConditionCheckOn.ScheduledMaintenanceState:
        return data.scheduledMaintenanceStates;
      case NotificationRuleConditionCheckOn.MonitorLabels:
      case NotificationRuleConditionCheckOn.IncidentLabels:
      case NotificationRuleConditionCheckOn.AlertLabels:
      case NotificationRuleConditionCheckOn.AlertEpisodeLabels:
      case NotificationRuleConditionCheckOn.IncidentEpisodeLabels:
      case NotificationRuleConditionCheckOn.ScheduledMaintenanceLabels:
      case NotificationRuleConditionCheckOn.OnCallDutyPolicyLabels:
      case NotificationRuleConditionCheckOn.SecurityCaseLabels:
      case NotificationRuleConditionCheckOn.SloLabels:
        return data.labels;
      case NotificationRuleConditionCheckOn.Monitors:
        return data.monitors;
      case NotificationRuleConditionCheckOn.SecurityCasePriority:
        return data.securityCasePriorities;
      case NotificationRuleConditionCheckOn.SecurityCaseStatus:
        return data.securityCaseStatuses;
      case NotificationRuleConditionCheckOn.Slos:
        return data.serviceLevelObjectives;
      case NotificationRuleConditionCheckOn.OnCallDutyPolicies:
        return data.onCallDutyPolicies;
      default:
        return undefined;
    }
  }

  /*
   * The ids a condition holds that name none of `records` - the project's
   * records its values are picked from - any more: a severity, a label, a
   * monitor or a policy since deleted (#7807). The rule still holds them
   * and matches nothing for them; its card and its Conditions step say so,
   * "No longer in this project", so it can be kept or taken out. Each once,
   * in the order the condition holds them. Undefined records - a list that
   * was not read - name nothing gone.
   */
  public static getIdsNotFound(data: {
    ids: Array<string>;
    records: Array<BaseModel> | undefined;
  }): Array<string> {
    if (!data.records) {
      return [];
    }

    const known: Set<string> = new Set(
      data.records.map((record: BaseModel): string => {
        return (record._id?.toString() || "").toLowerCase();
      }),
    );

    const notFound: Array<string> = [];
    const seen: Set<string> = new Set();

    for (const id of data.ids) {
      const key: string = id.toLowerCase();

      if (!known.has(key) && !seen.has(key)) {
        seen.add(key);
        notFound.push(id);
      }
    }

    return notFound;
  }

  /*
   * What a condition's value dropdown offers. States, severities, monitor
   * statuses and labels come with their colours (when the rows were fetched
   * with them), as they do in every other picker.
   *
   * An archived value (Common/Utils/ArchivableValues) - a severity, a
   * state, a label, or an archived monitor, SLO or on-call policy - is not
   * offered for a new pick (#7582): no record can get it any more, so a
   * condition that picked it would match fewer records every day. One the
   * condition holds already (`keptIds`) stays, marked Archived and closed
   * to a new pick, so it can be kept or taken out. It is the rule every
   * picker follows (UI/Utils/ArchivedValuePicker.getPickerOptions), written
   * out here because the server reads this module and loads none of the
   * UI's translations. Rows read without their archive switch are offered
   * as before.
   */
  public static getDropdownOptionsByCheckOn(data: {
    alertSeverities: Array<AlertSeverity>;
    alertStates: Array<AlertState>;
    incidentSeverities: Array<IncidentSeverity>;
    monitorStatus: Array<MonitorStatus>;
    incidentStates: Array<IncidentState>;
    scheduledMaintenanceStates: Array<ScheduledMaintenanceState>;
    labels: Array<Label>;
    monitors: Array<Monitor>;
    // The project's own case priorities and statuses, in their order.
    securityCasePriorities?: Array<SecurityCasePriority> | undefined;
    securityCaseStatuses?: Array<SecurityCaseStatus> | undefined;
    // The project's SLOs, for an SLO rule's SLOs condition.
    serviceLevelObjectives?: Array<ServiceLevelObjective> | undefined;
    // The project's on-call policies, for an on-call rule's policy condition.
    onCallDutyPolicies?: Array<OnCallDutyPolicy> | undefined;
    // The ids the condition holds now: archived ones among them stay listed.
    keptIds?: Array<string> | undefined;
    checkOn: NotificationRuleConditionCheckOn;
  }): Array<DropdownOption> {
    type ToOptionsFunction = (rows: Array<BaseModel>) => Array<DropdownOption>;

    const kept: Set<string> = new Set(
      (data.keptIds || []).map((id: string): string => {
        return id.toString().toLowerCase();
      }),
    );

    const toOptions: ToOptionsFunction = (
      rows: Array<BaseModel>,
    ): Array<DropdownOption> => {
      const archivedIds: Set<string> = new Set();

      for (const row of rows) {
        if (isArchivedValue(row) && row._id) {
          archivedIds.add(row._id.toString().toLowerCase());
        }
      }

      const options: Array<DropdownOption> = [];

      for (const option of DropdownUtil.getDropdownOptionsFromEntityArray({
        array: rows,
        labelField: "name",
        valueField: "_id",
      })) {
        const id: string = String(option.value).toLowerCase();

        if (!archivedIds.has(id)) {
          options.push(option);
          continue;
        }

        if (kept.has(id)) {
          options.push({ ...option, isArchived: true, isDisabled: true });
        }
      }

      return options;
    };

    if (
      data.checkOn === NotificationRuleConditionCheckOn.IncidentEpisodeSeverity
    ) {
      return toOptions(data.incidentSeverities);
    }

    if (
      data.checkOn === NotificationRuleConditionCheckOn.AlertSeverity ||
      data.checkOn === NotificationRuleConditionCheckOn.AlertEpisodeSeverity
    ) {
      return toOptions(data.alertSeverities);
    }

    if (data.checkOn === NotificationRuleConditionCheckOn.IncidentSeverity) {
      return toOptions(data.incidentSeverities);
    }

    if (data.checkOn === NotificationRuleConditionCheckOn.MonitorStatus) {
      return toOptions(data.monitorStatus);
    }

    if (
      data.checkOn === NotificationRuleConditionCheckOn.IncidentState ||
      data.checkOn === NotificationRuleConditionCheckOn.IncidentEpisodeState
    ) {
      return toOptions(data.incidentStates);
    }

    if (
      data.checkOn ===
      NotificationRuleConditionCheckOn.ScheduledMaintenanceState
    ) {
      return toOptions(data.scheduledMaintenanceStates);
    }

    if (
      data.checkOn === NotificationRuleConditionCheckOn.MonitorLabels ||
      data.checkOn === NotificationRuleConditionCheckOn.IncidentLabels ||
      data.checkOn === NotificationRuleConditionCheckOn.AlertLabels ||
      data.checkOn === NotificationRuleConditionCheckOn.AlertEpisodeLabels ||
      data.checkOn === NotificationRuleConditionCheckOn.IncidentEpisodeLabels ||
      data.checkOn ===
        NotificationRuleConditionCheckOn.ScheduledMaintenanceLabels ||
      data.checkOn ===
        NotificationRuleConditionCheckOn.OnCallDutyPolicyLabels ||
      data.checkOn === NotificationRuleConditionCheckOn.SecurityCaseLabels ||
      data.checkOn === NotificationRuleConditionCheckOn.SloLabels
    ) {
      return toOptions(data.labels);
    }

    // An SLO's name is the team's own, drawn as written in every language.
    if (data.checkOn === NotificationRuleConditionCheckOn.Slos) {
      return toOptions(data.serviceLevelObjectives || []).map(
        (option: DropdownOption): DropdownOption => {
          return { ...option, isUserContent: true };
        },
      );
    }

    /*
     * What moved in the SLO's error budget policy: a fixed list, in the
     * order a tier change reads - entered, recovered, left - then the deploy
     * gate. Each is shown as it is stored, in the reader's language where
     * the condition is drawn.
     */
    if (
      data.checkOn ===
      NotificationRuleConditionCheckOn.SloErrorBudgetPolicyChange
    ) {
      return SLO_ERROR_BUDGET_POLICY_CHANGES.map(
        (change: SloErrorBudgetPolicyChange): DropdownOption => {
          return { label: change, value: change };
        },
      );
    }

    /*
     * How the SLO's status changed (#6596): a fixed list - became At Risk,
     * its budget exhausted, healthy again - shown as it is stored, in the
     * reader's language where the condition is drawn.
     */
    if (data.checkOn === NotificationRuleConditionCheckOn.SloStatusChange) {
      return SLO_STATUS_CHANGES.map(
        (change: SloStatusChange): DropdownOption => {
          return { label: change, value: change };
        },
      );
    }

    if (data.checkOn === NotificationRuleConditionCheckOn.Monitors) {
      return toOptions(data.monitors);
    }

    // A policy's name is the team's own, drawn as written in every language.
    if (data.checkOn === NotificationRuleConditionCheckOn.OnCallDutyPolicies) {
      return toOptions(data.onCallDutyPolicies || []).map(
        (option: DropdownOption): DropdownOption => {
          return { ...option, isUserContent: true };
        },
      );
    }

    // alert states (also used for alert episodes)
    if (
      data.checkOn === NotificationRuleConditionCheckOn.AlertState ||
      data.checkOn === NotificationRuleConditionCheckOn.AlertEpisodeState
    ) {
      return toOptions(data.alertStates);
    }

    // if monitor type
    if (data.checkOn === NotificationRuleConditionCheckOn.MonitorType) {
      return DropdownUtil.getDropdownOptionsFromEnum(MonitorType);
    }

    /*
     * A security case's priority and status are the project's own, by id,
     * in their order whatever order they are handed in: most urgent priority
     * first, statuses as a case moves through them. Its source is a fixed
     * scale every project shares.
     */
    if (
      data.checkOn === NotificationRuleConditionCheckOn.SecurityCasePriority
    ) {
      return toOptions(
        SecurityCasePriorities.sort(data.securityCasePriorities || []),
      );
    }

    if (data.checkOn === NotificationRuleConditionCheckOn.SecurityCaseStatus) {
      return toOptions(
        SecurityCaseStatuses.sort(data.securityCaseStatuses || []),
      );
    }

    if (data.checkOn === NotificationRuleConditionCheckOn.SecurityCaseSource) {
      return DropdownUtil.getDropdownOptionsFromEnum(SecurityDetectionSource);
    }

    return [];
  }

  public static getCheckOnByEventType(
    eventType: NotificationRuleEventType,
  ): Array<NotificationRuleConditionCheckOn> {
    switch (eventType) {
      case NotificationRuleEventType.Incident:
        return [
          NotificationRuleConditionCheckOn.IncidentTitle,
          NotificationRuleConditionCheckOn.IncidentDescription,
          NotificationRuleConditionCheckOn.IncidentSeverity,
          NotificationRuleConditionCheckOn.IncidentState,
          NotificationRuleConditionCheckOn.IncidentLabels,
          NotificationRuleConditionCheckOn.IncidentOwners,
          NotificationRuleConditionCheckOn.MonitorLabels,
          NotificationRuleConditionCheckOn.Monitors,
        ];
      case NotificationRuleEventType.Alert:
        return [
          NotificationRuleConditionCheckOn.AlertTitle,
          NotificationRuleConditionCheckOn.AlertDescription,
          NotificationRuleConditionCheckOn.AlertSeverity,
          NotificationRuleConditionCheckOn.AlertState,
          NotificationRuleConditionCheckOn.AlertLabels,
          NotificationRuleConditionCheckOn.AlertOwners,
          NotificationRuleConditionCheckOn.MonitorLabels,
          NotificationRuleConditionCheckOn.Monitors,
        ];
      case NotificationRuleEventType.AlertEpisode:
        return [
          NotificationRuleConditionCheckOn.AlertEpisodeTitle,
          NotificationRuleConditionCheckOn.AlertEpisodeDescription,
          NotificationRuleConditionCheckOn.AlertEpisodeSeverity,
          NotificationRuleConditionCheckOn.AlertEpisodeState,
          NotificationRuleConditionCheckOn.AlertEpisodeLabels,
          NotificationRuleConditionCheckOn.AlertEpisodeOwners,
        ];
      case NotificationRuleEventType.IncidentEpisode:
        return [
          NotificationRuleConditionCheckOn.IncidentEpisodeTitle,
          NotificationRuleConditionCheckOn.IncidentEpisodeDescription,
          NotificationRuleConditionCheckOn.IncidentEpisodeSeverity,
          NotificationRuleConditionCheckOn.IncidentEpisodeState,
          NotificationRuleConditionCheckOn.IncidentEpisodeLabels,
          NotificationRuleConditionCheckOn.IncidentEpisodeOwners,
        ];
      case NotificationRuleEventType.Monitor:
        return [
          NotificationRuleConditionCheckOn.MonitorName,
          NotificationRuleConditionCheckOn.MonitorStatus,
          NotificationRuleConditionCheckOn.MonitorType,
          NotificationRuleConditionCheckOn.Monitors,
          NotificationRuleConditionCheckOn.MonitorLabels,
          NotificationRuleConditionCheckOn.MonitorOwners,
        ];
      case NotificationRuleEventType.ScheduledMaintenance:
        return [
          NotificationRuleConditionCheckOn.ScheduledMaintenanceTitle,
          NotificationRuleConditionCheckOn.ScheduledMaintenanceDescription,
          NotificationRuleConditionCheckOn.ScheduledMaintenanceState,
          NotificationRuleConditionCheckOn.ScheduledMaintenanceLabels,
          NotificationRuleConditionCheckOn.ScheduledMaintenanceOwners,
          NotificationRuleConditionCheckOn.MonitorLabels,
          NotificationRuleConditionCheckOn.Monitors,
        ];
      /*
       * Which policies a rule is for: picked from the project's - which a
       * new condition starts on, and which keeps matching a policy that is
       * renamed (#7554) - or by words in their name or description, for
       * policies named alike; by their labels, and by who owns them.
       */
      case NotificationRuleEventType.OnCallDutyPolicy:
        return [
          NotificationRuleConditionCheckOn.OnCallDutyPolicies,
          NotificationRuleConditionCheckOn.OnCallDutyPolicyName,
          NotificationRuleConditionCheckOn.OnCallDutyPolicyDescription,
          NotificationRuleConditionCheckOn.OnCallDutyPolicyLabels,
          NotificationRuleConditionCheckOn.OnCallDutyPolicyOwners,
        ];
      case NotificationRuleEventType.SecurityCase:
        return [
          NotificationRuleConditionCheckOn.SecurityCasePriority,
          NotificationRuleConditionCheckOn.SecurityCaseTitle,
          NotificationRuleConditionCheckOn.SecurityCaseDescription,
          NotificationRuleConditionCheckOn.SecurityCaseStatus,
          NotificationRuleConditionCheckOn.SecurityCaseSource,
          NotificationRuleConditionCheckOn.SecurityCaseLabels,
        ];
      /*
       * Which hunts' finds a rule posts: by the hunt's name ("starts with
       * IR -", "contains ransomware"). A rule with no condition posts every
       * hunt's.
       */
      case NotificationRuleEventType.SecurityHunt:
        return [NotificationRuleConditionCheckOn.SecurityHuntName];
      /*
       * Which SLOs a rule posts about - picked from the project's, which a
       * new condition starts on, or by their labels or name - and which of
       * their changes: of the error budget policy (entered a tier,
       * recovered, left every tier, deployments frozen or allowed again),
       * and of the status (became At Risk, budget exhausted, healthy
       * again), which a rule posts only when it picks them (#6596). A rule
       * with no condition posts every policy change of every SLO.
       */
      case NotificationRuleEventType.ServiceLevelObjective:
        return [
          NotificationRuleConditionCheckOn.Slos,
          NotificationRuleConditionCheckOn.SloLabels,
          NotificationRuleConditionCheckOn.SloName,
          NotificationRuleConditionCheckOn.SloErrorBudgetPolicyChange,
          NotificationRuleConditionCheckOn.SloStatusChange,
          NotificationRuleConditionCheckOn.SloOwners,
        ];
      default:
        return [];
    }
  }

  public static getConditionTypeByCheckOn(
    checkOn: NotificationRuleConditionCheckOn,
  ): Array<ConditionType> {
    switch (checkOn) {
      case NotificationRuleConditionCheckOn.MonitorName:
      case NotificationRuleConditionCheckOn.IncidentTitle:
      case NotificationRuleConditionCheckOn.IncidentDescription:
      case NotificationRuleConditionCheckOn.AlertTitle:
      case NotificationRuleConditionCheckOn.AlertDescription:
      case NotificationRuleConditionCheckOn.AlertEpisodeTitle:
      case NotificationRuleConditionCheckOn.AlertEpisodeDescription:
      case NotificationRuleConditionCheckOn.IncidentEpisodeTitle:
      case NotificationRuleConditionCheckOn.IncidentEpisodeDescription:
      case NotificationRuleConditionCheckOn.ScheduledMaintenanceTitle:
      case NotificationRuleConditionCheckOn.ScheduledMaintenanceDescription:
      case NotificationRuleConditionCheckOn.OnCallDutyPolicyName:
      case NotificationRuleConditionCheckOn.OnCallDutyPolicyDescription:
      case NotificationRuleConditionCheckOn.SecurityCaseTitle:
      case NotificationRuleConditionCheckOn.SecurityCaseDescription:
      case NotificationRuleConditionCheckOn.SecurityHuntName:
      case NotificationRuleConditionCheckOn.SloName:
        return [
          ConditionType.EqualTo,
          ConditionType.NotEqualTo,
          ConditionType.Contains,
          ConditionType.NotContains,
          ConditionType.StartsWith,
          ConditionType.EndsWith,
        ];
      case NotificationRuleConditionCheckOn.IncidentSeverity:
      case NotificationRuleConditionCheckOn.AlertSeverity:
      case NotificationRuleConditionCheckOn.AlertEpisodeSeverity:
      case NotificationRuleConditionCheckOn.IncidentEpisodeSeverity:
        return [ConditionType.ContainsAny, ConditionType.NotContains];
      case NotificationRuleConditionCheckOn.IncidentState:
      case NotificationRuleConditionCheckOn.AlertState:
      case NotificationRuleConditionCheckOn.AlertEpisodeState:
      case NotificationRuleConditionCheckOn.IncidentEpisodeState:
      case NotificationRuleConditionCheckOn.MonitorStatus:
      case NotificationRuleConditionCheckOn.ScheduledMaintenanceState:
        return [ConditionType.ContainsAny, ConditionType.NotContains];
      case NotificationRuleConditionCheckOn.MonitorType:
      case NotificationRuleConditionCheckOn.SecurityCasePriority:
      case NotificationRuleConditionCheckOn.SecurityCaseStatus:
      case NotificationRuleConditionCheckOn.SecurityCaseSource:
      case NotificationRuleConditionCheckOn.SloErrorBudgetPolicyChange:
      case NotificationRuleConditionCheckOn.SloStatusChange:
        return [ConditionType.ContainsAny, ConditionType.NotContains];
      // An SLO's rule names the SLOs it is for, by id, as a monitor's names monitors.
      case NotificationRuleConditionCheckOn.Slos:
        return [ConditionType.ContainsAny, ConditionType.NotContains];
      // An on-call rule names its policies by id the same way.
      case NotificationRuleConditionCheckOn.OnCallDutyPolicies:
        return [ConditionType.ContainsAny, ConditionType.NotContains];
      /*
       * Who owns the record: one of the people and teams picked is among
       * its owners, or none of them is.
       */
      case NotificationRuleConditionCheckOn.IncidentOwners:
      case NotificationRuleConditionCheckOn.AlertOwners:
      case NotificationRuleConditionCheckOn.IncidentEpisodeOwners:
      case NotificationRuleConditionCheckOn.AlertEpisodeOwners:
      case NotificationRuleConditionCheckOn.ScheduledMaintenanceOwners:
      case NotificationRuleConditionCheckOn.MonitorOwners:
      case NotificationRuleConditionCheckOn.OnCallDutyPolicyOwners:
      case NotificationRuleConditionCheckOn.SloOwners:
        return [ConditionType.ContainsAny, ConditionType.NotContains];
      case NotificationRuleConditionCheckOn.AlertLabels:
      case NotificationRuleConditionCheckOn.AlertEpisodeLabels:
      case NotificationRuleConditionCheckOn.IncidentEpisodeLabels:
      case NotificationRuleConditionCheckOn.IncidentLabels:
      case NotificationRuleConditionCheckOn.MonitorLabels:
      case NotificationRuleConditionCheckOn.ScheduledMaintenanceLabels:
      case NotificationRuleConditionCheckOn.OnCallDutyPolicyLabels:
      case NotificationRuleConditionCheckOn.SecurityCaseLabels:
      case NotificationRuleConditionCheckOn.SloLabels:
        return [
          ConditionType.ContainsAny,
          ConditionType.NotContains,
          ConditionType.ContainsAll,
        ];
      case NotificationRuleConditionCheckOn.Monitors:
        return [
          ConditionType.ContainsAny,
          ConditionType.NotContains,
          ConditionType.ContainsAll,
        ];
      default:
        return [];
    }
  }
}
