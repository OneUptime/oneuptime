import DatabaseConfig from "../DatabaseConfig";
import WorkspaceLiveMessageKey, {
  WorkspaceLiveMessageAnnouncementRecordType,
} from "../../Types/Workspace/WorkspaceLiveMessageKey";
import WorkspaceChannelTopic from "../Utils/Workspace/WorkspaceChannelTopic";
import MonitorOpenRecords from "../Utils/Monitor/MonitorOpenRecords";
import DataCheckHealthSync from "../Utils/DataObservability/DataCheckHealthSync";
import MeasurementMetricWriter from "../Utils/Measurement/MeasurementMetricWriter";
import NumberPrefixUtil from "../../Utils/Project/NumberPrefix";
import AlertMeasurementService from "./AlertMeasurementService";
import CountBy from "../Types/Database/CountBy";
import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import FindBy from "../Types/Database/FindBy";
import { OnCreate, OnDelete, OnFind, OnUpdate } from "../Types/Database/Hooks";
import Query from "../Types/Database/Query";
import QueryHelper from "../Types/Database/QueryHelper";
import UpdateBy from "../Types/Database/UpdateBy";
import { applyAlertSelfPrivacyFilter } from "../Utils/Alert/AlertPrivacyFilter";
import ProjectReferencesService from "./ProjectReferencesService";
import AlertCustomField from "../../Models/DatabaseModels/AlertCustomField";
import CustomFieldMappingService from "./CustomFieldMappingService";
import AlertCustomFieldService from "./AlertCustomFieldService";
import { CustomFieldDefinition } from "../../Types/CustomField/CustomFieldDefinition";
import CustomFieldFeedChange from "../Utils/CustomField/CustomFieldFeedChange";
import AlertOwnerTeamService from "./AlertOwnerTeamService";
import AlertOwnerUserService from "./AlertOwnerUserService";
import AlertStateService from "./AlertStateService";
import AlertStateTimelineService from "./AlertStateTimelineService";
import AlertEpisodeService from "./AlertEpisodeService";
import AlertEpisodeMemberService from "./AlertEpisodeMemberService";
import AlertEpisodeMember from "../../Models/DatabaseModels/AlertEpisodeMember";
import AlertGroupingRule from "../../Models/DatabaseModels/AlertGroupingRule";
import OnCallDutyPolicyService from "./OnCallDutyPolicyService";
import TeamMemberService from "./TeamMemberService";
import URL from "../../Types/API/URL";
import LinkedAffectedResources, {
  LinkedAffectedResource,
} from "../Utils/AffectedResources/LinkedAffectedResources";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import BadDataException from "../../Types/Exception/BadDataException";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import PositiveNumber from "../../Types/PositiveNumber";
import UserNotificationEventType from "../../Types/UserNotification/UserNotificationEventType";
import Model from "../../Models/DatabaseModels/Alert";
import AlertOwnerTeam from "../../Models/DatabaseModels/AlertOwnerTeam";
import AlertOwnerUser from "../../Models/DatabaseModels/AlertOwnerUser";
import AlertState from "../../Models/DatabaseModels/AlertState";
import StateMoveCheck from "../Utils/StateMoveCheck";
import { StateMoveRecord } from "../../Utils/StateMove";
import Monitor from "../../Models/DatabaseModels/Monitor";
import MonitorStatusService from "./MonitorStatusService";
import ProjectScopedReferenceValidator, {
  getWrittenRelationReferences,
  HeldRelationIds,
  ProjectScopedReference,
  ProjectScopedRelation,
  resolveReferenceIds,
} from "../Utils/Database/ProjectScopedReferenceValidator";
import {
  getAffectedResourceColumns,
  getAffectedResourceRelations,
} from "../Utils/Database/AffectedResourceRelations";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import ReferenceChange from "../Utils/Database/ReferenceChange";
import EventFieldChange, {
  EventFieldSet,
  EventValuesBeforeUpdate,
} from "../Utils/EventFieldChange";
import EpisodeMembershipReference, {
  ALERT_EPISODE_REFERENCE,
} from "../Utils/Episode/EpisodeMembershipReference";
import Select from "../Types/Database/Select";
import SloRecordReferenceValidator from "../Utils/Slo/SloRecordReferenceValidator";
import AlertStateTimeline from "../../Models/DatabaseModels/AlertStateTimeline";
import User from "../../Models/DatabaseModels/User";
import { IsBillingEnabled } from "../EnvironmentConfig";
import logger, { LogAttributes } from "../Utils/Logger";
import Semaphore, { SemaphoreMutex } from "../Infrastructure/Semaphore";
import TelemetryUtil from "../Utils/Telemetry/Telemetry";
import MetricResourceAttributeUtil from "../../Utils/Metrics/MetricResourceAttributeUtil";
import MutableMetricService from "./MutableMetricService";
import GlobalConfigService from "./GlobalConfigService";
import GlobalConfig from "../../Models/DatabaseModels/GlobalConfig";
import OneUptimeDate from "../../Types/Date";
import { getReminderIntervalInMinutes } from "../../Types/Reminder/ReminderInterval";
import MutableMetric from "../../Models/AnalyticsModels/MutableMetric";
import { MetricPointType } from "../../Models/AnalyticsModels/Metric";
import ServiceType from "../../Types/Telemetry/ServiceType";
import AlertMetricType from "../../Types/Alerts/AlertMetricType";
import AlertMeasurementValueService from "./AlertMeasurementValueService";
import AlertFeedService from "./AlertFeedService";
import { AlertFeedEventType } from "../../Models/DatabaseModels/AlertFeed";
import { Gray500, Red500 } from "../../Types/BrandColors";
import Label from "../../Models/DatabaseModels/Label";
import LabelService from "./LabelService";
import AlertSeverity from "../../Models/DatabaseModels/AlertSeverity";
import AlertSeverityService from "./AlertSeverityService";
import AlertReminderRuleService from "./AlertReminderRuleService";
import AlertReminderRule from "../../Models/DatabaseModels/AlertReminderRule";
import WorkspaceType from "../../Types/Workspace/WorkspaceType";
import NotificationRuleWorkspaceChannel from "../../Types/Workspace/NotificationRules/NotificationRuleWorkspaceChannel";
import AlertWorkspaceMessages from "../Utils/Workspace/WorkspaceMessages/Alert";
import WorkspaceCreatedCardLines, {
  WorkspaceCreatedCard,
} from "../Utils/Workspace/WorkspaceCreatedCardLines";
import VideoCallRuleExecutor from "../Utils/VideoCall/VideoCallRuleExecutor";
import ServiceLevelObjective from "../../Models/DatabaseModels/ServiceLevelObjective";
import MonitorService from "./MonitorService";
import {
  MessageBlocksByWorkspaceType,
  WorkspaceChannelsCreated,
} from "./WorkspaceNotificationRuleService";
import ChannelMembersNotAddedNotice, {
  ChannelMembersNotAdded,
} from "../Utils/Workspace/LiveMessages/ChannelMembersNotAddedNotice";
import WorkspaceCreatedMessageFirst from "../Utils/Workspace/WorkspaceCreatedMessageFirst";
import WorkspaceRuleOwnersOnCreate from "../Utils/Workspace/WorkspaceRuleOwnersOnCreate";
import NotificationRuleEventType from "../../Types/Workspace/NotificationRules/EventType";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import MetricType from "../../Models/DatabaseModels/MetricType";
import Dictionary from "../../Types/Dictionary";
import OnCallDutyPolicy from "../../Models/DatabaseModels/OnCallDutyPolicy";
import AlertGroupingEngineService, {
  GroupingResult,
} from "./AlertGroupingEngineService";
import AlertLabelRuleEngineService from "./AlertLabelRuleEngineService";
import AlertOnCallRuleEngineService from "./AlertOnCallRuleEngineService";
import AlertIncidentRuleEngineService from "./AlertIncidentRuleEngineService";
import IncidentAlertService from "./IncidentAlertService";
import IncidentAlert from "../../Models/DatabaseModels/IncidentAlert";
import WaitingRunsOnRecordChange from "../Utils/OnCall/WaitingRunsOnRecordChange";
import OnCallPageTiming from "../Utils/OnCall/OnCallPageTiming";
import NotificationDeliveryMetrics, {
  NotificationTriggerSource,
  NotificationTriggerType,
} from "../Utils/Telemetry/NotificationDeliveryMetrics";
import { OnCallRulePagingHold } from "../Utils/OnCall/OnCallRulePagingHold";
import {
  OnCallRulesPaging,
  getNoOnCallRulesPaging,
} from "../Utils/OnCall/OnCallRulePageAs";
import OnCallObserverPaging from "../Utils/OnCall/OnCallObserverPaging";
import OnCallPolicyStartFailures from "../Utils/OnCall/OnCallPolicyStartFailures";
import CreateChainsInFlight from "../Utils/CreateChainsInFlight";
import AiFirstResponder from "../Utils/AI/FirstResponder/AiFirstResponder";
import AlertOwnerRuleEngineService from "./AlertOwnerRuleEngineService";
import AlertOnCallRulesOnOwnerChange from "../Utils/Alert/AlertOnCallRulesOnOwnerChange";
import RunbookRuleEngineService from "./RunbookRuleEngineService";
import AutoRemediationRuleEngineService, {
  doesWriteRemediationLinks,
} from "./AutoRemediationRuleEngineService";
import AIAlertInvestigationRunner from "../Utils/AI/SRE/AlertInvestigationRunner";
import InvestigationRuleWait from "../Utils/AI/SRE/InvestigationRuleWait";
import IncidentFollowUpCheck from "../Utils/AI/SRE/IncidentFollowUpCheck";
import OwnerRuleAssignment, {
  OwnersAdded,
} from "../Utils/Rules/OwnerRuleAssignment";
import CreatedNotificationHold, {
  CreatedNotificationsDue,
  OwnersAddedBy,
} from "../Utils/Notification/CreatedNotificationHold";
import AlertPrivacyRuleEngineService from "./AlertPrivacyRuleEngineService";
import ProjectService from "./ProjectService";
import OnCallNotRunOnCreate, {
  OnCallNotRunRecord,
} from "../Utils/OnCall/OnCallNotRunOnCreate";
import OnCallPoliciesStart, {
  OnCallPoliciesStarted,
} from "../Utils/OnCall/OnCallPoliciesStart";
import RecordCreatedFollowUp, {
  CreatedRecordType,
  HandOverResult,
  RecordCreatedFollowUpHandle,
} from "../Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import CreatedFollowUpSteps, {
  CreatedFollowUpProgress,
} from "../Utils/RecordCreatedFollowUp/CreatedFollowUpSteps";
import PagingRetriedHere from "../Utils/RecordCreatedFollowUp/PagingRetriedHere";
import PagingLeftToJob, {
  PAGING_STEP,
} from "../Utils/RecordCreatedFollowUp/PagingLeftToJob";
import OnCallRulesPagingOfCreate from "../Utils/RecordCreatedFollowUp/OnCallRulesPagingOfCreate";
import MonitorCreateAdditionsUtil, {
  MONITOR_ADDITIONS_STEP,
  MonitorCreateAdditions,
} from "../Utils/Monitor/MonitorCreateAdditions";
import RunbookExecutionService from "./RunbookExecutionService";
import RunbookTriggerType from "../../Types/Runbook/RunbookTriggerType";
import StartingStageUtil, {
  StartingStage,
  StartingStageCarryForward,
  StartingState,
} from "../../Utils/StartingStage";
import ResolvedStateUtil from "../../Utils/ResolvedState";
import AcknowledgedStateUtil from "../../Utils/AcknowledgedState";

import { StateListType } from "../../Utils/StateOrder";
import FeedMarkdown, {
  mdText,
  MarkdownText,
} from "../../Utils/Markdown/FeedMarkdown";
import FeedWorkspaceNotificationUtil from "../Utils/Feed/FeedWorkspaceNotification";
import { NotificationRuleUpdateKind } from "../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import StateChangeLogScreenshots from "../../Utils/Monitor/StateChangeLogScreenshots";
import { STATE_CHANGED_WITH_ALERT } from "../../Utils/Monitor/StatusChangeNotes";

/*
 * The two spellings a write of an alert's monitor arrives under: the FK
 * column from the API and server code, the relation object from the
 * dashboard's forms (see RelationIdUtil).
 */
const ALERT_MONITOR_KEYS: Array<string> = ["monitorId", "monitor"];

/*
 * The two names of the other references this service reads off a write
 * itself, ID column first. A write may name a reference under either, and
 * the two must agree (RelationIdUtil.readConsistent), so what the service
 * checks and acts on is what is stored.
 */
const ALERT_STATE_KEYS: Array<string> = [
  "currentAlertStateId",
  "currentAlertState",
];
const ALERT_SEVERITY_KEYS: Array<string> = ["alertSeverityId", "alertSeverity"];

/*
 * The title of the entry an alert's feed gets when a grouping rule set to
 * notify on the episode instead of each alert skipped its pages (#13248):
 * written by its paging, and what a later run of its paging looks for, so
 * the entry is written once however often that runs (#13540).
 */
const NOTIFICATIONS_SUPPRESSED_FEED_TITLE: string =
  "Alert notifications suppressed";

/*
 * What an update does to one alert's monitor: sets it, moves it or clears
 * it. An alert whose monitor the update leaves as it was has none.
 */
interface AlertMonitorChange {
  oldMonitorId: ObjectID | null;
  newMonitorId: ObjectID | null;
}

/*
 * Handed from onBeforeUpdate to onUpdateSuccess. Once the update has run the
 * row holds what the update wrote, so what it held before is only known from
 * the reads made before the write.
 */
interface AlertUpdateCarryForward {
  // Keyed by alert id.
  monitorChanges: Dictionary<AlertMonitorChange>;
  /*
   * The severity each alert held before the update (null: none), keyed by
   * alert id, read only when the update writes one
   * (recordStoredValuesBeforeUpdate).
   */
  severityIdsBeforeUpdate: Dictionary<string | null>;
  /*
   * The title, root cause, description, remediation notes, labels and Send
   * reminders switch each alert held before the update - those the update
   * writes, and no others - keyed by alert id, so its feed item and its
   * reminder refresh follow a real change (recordStoredValuesBeforeUpdate,
   * EventFieldChange). Empty when the update writes none of them.
   */
  valuesBeforeUpdate?: Dictionary<EventValuesBeforeUpdate> | undefined;
  /*
   * The custom field values each alert held before the update (null: none),
   * keyed by alert id, read only when the update writes them, so its feed
   * item names the fields that really changed (CustomFieldFeedChange).
   */
  customFieldsBeforeUpdate?: Dictionary<JSONObject | null> | undefined;
}

// What the one read before an update holds, keyed by alert id.
interface AlertStoredValues {
  severityIdsBeforeUpdate: Dictionary<string | null>;
  valuesBeforeUpdate: Dictionary<EventValuesBeforeUpdate>;
  customFieldsBeforeUpdate: Dictionary<JSONObject | null>;
}

/*
 * What onBeforeCreate hands to onCreateSuccess: how far along the alert
 * starts (StartingStage), which decides what its create sets off, and when
 * its feed starts.
 */
type AlertCreateCarryForward = StartingStageCarryForward & {
  /*
   * The moment the alert's create began, taken before it is written - so
   * before anything about it can be. Its "Alert Created" entry is filed at
   * it, whenever the step that writes it runs: the first line of its feed,
   * ahead of its owners, its first state and whatever else its create
   * writes (#10911, #11146).
   */
  feedStartsAt: Date;
};

/*
 * What an alert's follow-up job keeps from its create
 * (RecordCreatedFollowUp, #12323), as its steps read it back.
 */
interface AlertCreatedFollowUpContext {
  startingStage: StartingStage;
  feedStartsAt: Date | undefined;
  // For a take-over: the owners picked on its create.
  ownerUserIds: Array<ObjectID>;
  ownerTeamIds: Array<ObjectID>;
  notifyOwners: boolean;
  // And what the monitor that raised it handed over (MonitorCreateAdditions).
  monitorCreateAdditions: MonitorCreateAdditions | null;
}

export class Service extends ProjectReferencesService<Model> {
  // countBy applies the exact same applyAlertSelfPrivacyFilter as onBeforeFind.
  public override supportsParallelListCount: boolean = true;
  public constructor() {
    super(Model);
    if (IsBillingEnabled) {
      this.hardDeleteItemsOlderThanInDays("createdAt", 3 * 365); // 3 years
    }
  }

  /*
   * The severity, the monitor status and the monitor, the on-call
   * policies, the labels, the SLOs and the affected-resource lists are checked
   * by this service's own hooks below, with ProjectScopedReferenceValidator and
   * its own words. Everything else an alert names - its episode, its state, the
   * probe that opened it - is checked by ProjectReferencesService.
   */
  protected override getRelationsCheckedByService(): Array<string> {
    return ["alertSeverity", "monitorStatusWhenThisAlertWasCreated", "monitor"];
  }

  protected override getListsCheckedByService(): Array<string> {
    return [
      "labels",
      "onCallDutyPolicies",
      "serviceLevelObjectives",
      ...getAffectedResourceColumns(this.getModel()),
    ];
  }

  /*
   * Whether the alert is acknowledged or further along - resolved included:
   * what stops its on-call escalation and takes Acknowledge away. Its state
   * is at or below its project's acknowledged state, or flagged acknowledged
   * or resolved - the one rule (Common/Utils/AcknowledgedState) that Slack
   * and Microsoft Teams, the on-call workers and every Acknowledge button
   * read.
   */
  @CaptureSpan()
  public async isAlertAcknowledged(data: {
    alertId: ObjectID;
  }): Promise<boolean> {
    const alert: Model = await this.getAlertWithState(data.alertId);

    if (!alert.currentAlertStateId) {
      return false;
    }

    return await AlertStateService.isAcknowledgedAlertState({
      projectId: alert.projectId!,
      alertStateId: alert.currentAlertStateId,
    });
  }

  // The alert's project and current state, as OneUptime.
  private async getAlertWithState(alertId: ObjectID): Promise<Model> {
    const alert: Model | null = await this.findOneBy({
      query: {
        _id: alertId,
      },
      select: {
        projectId: true,
        currentAlertStateId: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!alert) {
      throw new BadDataException("Alert not found");
    }

    if (!alert.projectId) {
      throw new BadDataException("Alert Project ID not found");
    }

    return alert;
  }

  @CaptureSpan()
  public async refreshReminderSchedule(data: {
    alertId: ObjectID;
    projectId: ObjectID;
  }): Promise<void> {
    const alert: Model | null = await this.findOneById({
      id: data.alertId,
      select: {
        enableReminders: true,
        alertSeverityId: true,
        labels: {
          _id: true,
        },
      },
      props: {
        isRoot: true,
      },
    });

    if (!alert) {
      return;
    }

    let nextReminderNotificationAt: Date | null = null;

    if (alert.enableReminders !== false) {
      const matchingRule: AlertReminderRule | null =
        await AlertReminderRuleService.findMatchingRule({
          projectId: data.projectId,
          alertSeverityId: alert.alertSeverityId,
          labelIds: alert.labels?.map((label: Label) => {
            return label.id!;
          }),
        });

      // A rule with no interval a reminder can follow reminds nobody.
      const intervalInMinutes: number | null = getReminderIntervalInMinutes(
        matchingRule?.reminderIntervalInMinutes,
      );

      if (
        matchingRule &&
        intervalInMinutes !== null &&
        !(await this.isAlertResolved({ alertId: data.alertId }))
      ) {
        nextReminderNotificationAt = OneUptimeDate.addRemoveMinutes(
          OneUptimeDate.getCurrentDate(),
          intervalInMinutes,
        );
      }
    }

    await this.updateOneById({
      id: data.alertId,
      data: {
        nextReminderNotificationAt: nextReminderNotificationAt,
      },
      props: {
        isRoot: true,
      },
    });
  }

  /*
   * Acknowledges the alert: moves it into its project's acknowledged state
   * - the first from the top flagged acknowledged. One that is acknowledged
   * already, or further along, is refused with a sentence that says which
   * (Common/Utils/AcknowledgedState) rather than moved back up its list.
   * The alert is read, and its state timeline row created, with `props`: a
   * person's props hold the acknowledge to their read of the alert and
   * their permission to create the row, and credit it to them; root props
   * credit `acknowledgedByUserId`.
   *
   * A person's acknowledge is the state timeline row created with their own
   * props: the dashboard creates it through the API, and Slack, Microsoft
   * Teams and OneUptime AI through WorkspaceMemberActions. What is left here
   * is OneUptime's own acknowledge, made once a responder has answered an
   * on-call page about the alert (UserOnCallLogTimelineService), which says
   * so by passing root props.
   */
  @CaptureSpan()
  public async acknowledgeAlert(data: {
    alertId: ObjectID;
    acknowledgedByUserId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<void> {
    const { alertId, acknowledgedByUserId } = data;

    const alert: Model | null = await this.findOneById({
      id: alertId,
      select: {
        projectId: true,
        currentAlertStateId: true,
      },
      props: data.props,
    });

    if (!alert || !alert.projectId) {
      throw new BadDataException("Alert not found.");
    }

    const alertStates: Array<AlertState> =
      await AlertStateService.getAllAlertStates({
        projectId: alert.projectId,
        props: {
          isRoot: true,
        },
      });

    const refusal: string | null = AcknowledgedStateUtil.getAcknowledgeRefusal({
      list: StateListType.AlertState,
      states: alertStates,
      stateId: alert.currentAlertStateId,
      subject: "Alert",
    });

    if (refusal) {
      throw new BadDataException(refusal);
    }

    const alertState: AlertState | null =
      AcknowledgedStateUtil.getAcknowledgedState({
        list: StateListType.AlertState,
        states: alertStates,
      });

    if (!alertState || !alertState.id) {
      throw new BadDataException(
        "Acknowledged state not found for this project. Please add acknowledged state from settings.",
      );
    }

    const alertStateTimeline: AlertStateTimeline = new AlertStateTimeline();
    alertStateTimeline.projectId = alert.projectId;
    alertStateTimeline.alertId = alertId;
    alertStateTimeline.alertStateId = alertState.id;
    alertStateTimeline.createdByUserId = acknowledgedByUserId;

    await AlertStateTimelineService.create({
      data: alertStateTimeline,
      props: data.props,
    });
  }

  @CaptureSpan()
  protected override async onBeforeFind(
    findBy: FindBy<Model>,
  ): Promise<OnFind<Model>> {
    findBy.query = applyAlertSelfPrivacyFilter(findBy.query, findBy.props);
    return { findBy, carryForward: null };
  }

  /*
   * The read hook keeps a private alert to its owners, by its private
   * switch (its owners are rows of their own). See DatabaseService.
   */
  public override getColumnsReadHooksNarrowBy(): Array<string> {
    return ["isPrivate"];
  }

  @CaptureSpan()
  public override async countBy(
    countBy: CountBy<Model>,
  ): Promise<PositiveNumber> {
    countBy.query = applyAlertSelfPrivacyFilter(countBy.query, countBy.props);
    return super.countBy(countBy);
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    /*
     * The alert's episode follows its episode membership: only
     * AlertEpisodeMemberService moves it (EpisodeMembershipReference).
     */
    EpisodeMembershipReference.refuseWriteMadeInProject({
      payload: updateBy.data,
      props: updateBy.props,
      reference: ALERT_EPISODE_REFERENCE,
    });

    updateBy.query = applyAlertSelfPrivacyFilter(
      updateBy.query,
      updateBy.props,
    );

    const monitorChanges: Dictionary<AlertMonitorChange> =
      await this.getMonitorChangesForUpdate(updateBy);

    await this.validateProjectScopedReferences(updateBy);

    /*
     * An update that writes the alert's state moves it, by the rule its
     * state timeline holds every move to (Common/Utils/StateMove): never
     * back up the project's list of alert states. Refused before anything is
     * written, with the timeline's own sentence - the state is recorded on
     * the timeline once the update is saved (onUpdateSuccess), and a write
     * the timeline then refused used to leave the record in a state its
     * timeline never held.
     */
    await StateMoveCheck.assertUpdateMovesAllowed({
      record: StateMoveRecord.Alert,
      updateBy: updateBy,
      stateKeys: ALERT_STATE_KEYS,
      stateModelName: "Alert State",
      findRowsAndHold: (select: Select<Model>): Promise<Array<Model>> => {
        return this.findRowsAndHoldUpdateToThem(updateBy, select);
      },
      getProjectStates: (projectId: ObjectID): Promise<Array<AlertState>> => {
        return AlertStateService.getAllAlertStates({
          projectId: projectId,
          props: {
            isRoot: true,
          },
        });
      },
    });

    /*
     * Two cases, one call. The Custom Fields modal saves the WHOLE bag back
     * (it has no server-side merge), so a mapped value would be clobbered by
     * any manual edit of a neighbouring field; and re-pointing the alert at
     * another monitor changes what the mapped fields should hold. Both are
     * folded into this payload so the row is written once, with an audit entry,
     * workflow payload and realtime event that carry the value that was
     * actually stored.
     */
    await CustomFieldMappingService.applyMappingsToUpdate({
      definitionModelType: AlertCustomField,
      updateBy: updateBy,
    });

    const storedValues: AlertStoredValues =
      await this.recordStoredValuesBeforeUpdate(updateBy);

    const carryForward: AlertUpdateCarryForward = {
      monitorChanges: monitorChanges,
      severityIdsBeforeUpdate: storedValues.severityIdsBeforeUpdate,
      valuesBeforeUpdate: storedValues.valuesBeforeUpdate,
      customFieldsBeforeUpdate: storedValues.customFieldsBeforeUpdate,
    };

    return { updateBy, carryForward: carryForward };
  }

  /*
   * What onUpdateSuccess compares an update with: each alert it matches as
   * it is stored, read here, before the write, so a side effect follows a
   * real change only. Updates often write back what an alert holds - the
   * dashboard's cards send every field they show with each save, and an API
   * client or a workflow may write the whole alert. One read, of the
   * columns the update needs compared and no others, and only when it needs
   * any:
   *
   * - the severity, when the update writes one under either of its names. A
   *   severity change records itself in the alert feed and re-matches the
   *   reminder rule (ReferenceChange);
   * - the title, root cause, description, remediation notes, labels and
   *   Send reminders switch the update writes. The "Alert updated" feed item
   *   records each one that really changed, and a labels change or the
   *   switch flipped matches the reminder rule again, which starts the
   *   reminder interval over (EventFieldChange);
   * - the custom field values, when the update writes them: the feed item
   *   names each field whose value really changed, as an incident's does
   *   (CustomFieldFeedChange, issue #7937). The bag compared is the one the
   *   update stores, the fields mapped from the alert's monitor folded in
   *   (applyMappingsToUpdate, above).
   */
  private async recordStoredValuesBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<AlertStoredValues> {
    const storedValues: AlertStoredValues = {
      severityIdsBeforeUpdate: {},
      valuesBeforeUpdate: {},
      customFieldsBeforeUpdate: {},
    };

    const writtenSeverityId: ObjectID | null = RelationIdUtil.readConsistent(
      updateBy.data as unknown as Record<string, unknown>,
      ALERT_SEVERITY_KEYS,
      "Alert Severity",
    );

    const fieldsWritten: EventFieldSet = EventFieldChange.getFieldsWritten(
      updateBy.data as unknown as Record<string, unknown>,
    );

    const isFieldWritten: boolean = EventFieldChange.isAnySet(fieldsWritten);

    const isCustomFieldsWritten: boolean =
      updateBy.data.customFields !== undefined;

    if (!writtenSeverityId && !isFieldWritten && !isCustomFieldsWritten) {
      return storedValues;
    }

    const alerts: Array<Model> = await this.findAlertsForUpdateHook({
      updateBy: updateBy,
      select: {
        _id: true,
        ...(writtenSeverityId
          ? {
              alertSeverityId: true,
            }
          : {}),
        ...(EventFieldChange.getSelect(fieldsWritten) as Select<Model>),
        ...(isCustomFieldsWritten
          ? {
              customFields: true,
            }
          : {}),
      },
    });

    for (const alert of alerts) {
      if (!alert.id) {
        continue;
      }

      const alertId: string = alert.id.toString();

      if (writtenSeverityId) {
        storedValues.severityIdsBeforeUpdate[alertId] = alert.alertSeverityId
          ? alert.alertSeverityId.toString()
          : null;
      }

      if (isFieldWritten) {
        storedValues.valuesBeforeUpdate[alertId] =
          EventFieldChange.getValuesBeforeUpdate({
            record: alert,
            fields: fieldsWritten,
          });
      }

      if (isCustomFieldsWritten) {
        storedValues.customFieldsBeforeUpdate[alertId] =
          (alert.customFields as JSONObject | undefined) || null;
      }
    }

    return storedValues;
  }

  /*
   * The "Alert updated" feed item's lines for the custom fields an update
   * changed (CustomFieldFeedChange), in the order the Custom Fields card
   * lists them (as it reads them: no order of their own): against the bag
   * the alert held before the write, read when the update wrote one. Empty
   * when it wrote none, or changed none - or when the bag before it was not
   * read (an alert the read before the write did not see), so nothing is
   * said that may not be so.
   */
  private async getCustomFieldsFeedMarkdown(data: {
    projectId: ObjectID;
    written: unknown;
    before: JSONObject | null | undefined;
  }): Promise<MarkdownText> {
    if (data.written === undefined || data.before === undefined) {
      return FeedMarkdown.empty();
    }

    const definitions: Array<CustomFieldDefinition> = (
      await AlertCustomFieldService.findBy({
        query: {
          projectId: data.projectId,
        },
        select: {
          name: true,
          customFieldType: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      })
    )
      .filter((definition: AlertCustomField): boolean => {
        return typeof definition.name === "string";
      })
      .map((definition: AlertCustomField): CustomFieldDefinition => {
        return {
          name: definition.name as string,
          customFieldType: definition.customFieldType,
        };
      });

    return CustomFieldFeedChange.getFeedMarkdown({
      changes: CustomFieldFeedChange.getChanges({
        written: data.written,
        before: data.before,
        definitions: definitions,
      }),
      definitions: definitions,
    });
  }

  /*
   * A manual alert's monitor can be set, changed or cleared after the alert
   * is created. An alert raised automatically keeps the monitor it was raised
   * with:
   *
   *   - Raised by a monitor, it keeps that one. The monitor finds its open
   *     alerts by monitor (MonitorAlert): it dedupes each new breach against
   *     them and resolves them when it recovers. Moved to another monitor, or
   *     cleared, the alert would never be resolved automatically, and the
   *     monitor it came from would raise a duplicate on its next breach.
   *   - Raised without one (an SLO burn-rate or security-event alert), or left
   *     without one when its monitor was deleted, it gets none. A monitor
   *     attached to it would find it among its own open alerts though it
   *     never raised it, and the rule above would then lock the alert to that
   *     monitor for good.
   *
   * Every caller is checked, root included - a person, an API key, a
   * workflow's "Update Alert" step - and no server code moves an alert's
   * monitor on update.
   *
   * Returns what the update does to each matched alert's monitor, for the
   * feed and the metrics in onUpdateSuccess. An update that does not write
   * the monitor reads nothing.
   */
  private async getMonitorChangesForUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<Dictionary<AlertMonitorChange>> {
    const data: Record<string, unknown> = updateBy.data as Record<
      string,
      unknown
    >;

    /*
     * An explicit null clears the monitor, so it is a write. An undefined
     * value is not: TypeORM leaves such a column as it is.
     */
    const isMonitorWritten: boolean = ALERT_MONITOR_KEYS.some(
      (key: string): boolean => {
        return (
          Object.prototype.hasOwnProperty.call(data, key) &&
          data[key] !== undefined
        );
      },
    );

    if (!isMonitorWritten) {
      return {};
    }

    /*
     * readConsistent, not read: when a payload spells the monitor both ways
     * and they disagree, TypeORM writes whichever one it prefers, so the
     * payload is refused rather than judged on the spelling read first.
     */
    const newMonitorId: ObjectID | null = RelationIdUtil.readConsistent(
      data,
      ALERT_MONITOR_KEYS,
      "Monitor",
    );

    const alerts: Array<Model> = await this.findAlertsForUpdateHook({
      updateBy: updateBy,
      select: {
        _id: true,
        isCreatedAutomatically: true,
        monitorId: true,
      },
    });

    const monitorChanges: Dictionary<AlertMonitorChange> = {};

    for (const alert of alerts) {
      const oldMonitorId: ObjectID | null = alert.monitorId || null;

      if (this.isSameMonitorId(oldMonitorId, newMonitorId)) {
        continue;
      }

      /*
       * Only a real change gets here. Re-saving what the alert already has
       * passes, including the null of an automatic alert with no monitor:
       * the dashboard hides the Monitor field for such an alert, but
       * ModelForm still submits the value it loaded.
       *
       * The message for an alert with no monitor says only that it has none,
       * not that it was raised without one: a monitor's alert whose monitor
       * was deleted reaches it too.
       */
      if (alert.isCreatedAutomatically) {
        throw new BadDataException(
          oldMonitorId
            ? "This alert was raised automatically by its monitor, so its monitor cannot be changed or removed. That monitor resolves the alert when it recovers: moved to another monitor, the alert would stay open, and the monitor would raise a duplicate alert on its next breach."
            : "This alert was raised automatically and has no monitor, so a monitor cannot be attached to it. An alert raised automatically cannot be given a monitor after it is raised.",
        );
      }

      monitorChanges[alert.id!.toString()] = {
        oldMonitorId: oldMonitorId,
        newMonitorId: newMonitorId,
      };
    }

    return monitorChanges;
  }

  /*
   * Postgres answers a uuid in lower case, and an API caller may send the
   * same id in upper case, so re-saving the monitor an alert already has must
   * not read as a change.
   */
  private isSameMonitorId(
    first: ObjectID | null,
    second: ObjectID | null,
  ): boolean {
    return (
      (first?.toString() || "").toLowerCase() ===
      (second?.toString() || "").toLowerCase()
    );
  }

  /*
   * The alerts an update writes, as they are stored, for the checks above -
   * the ones its caller may write, with the update held to them
   * (findRowsAndHoldUpdateToThem), so no alert is written that a check did
   * not see.
   *
   * Read as root: the answer only decides whether the update may go ahead,
   * and the update itself is still checked against the caller's permissions
   * afterwards. Reading with the caller's props would fail the whole edit for
   * a role that may edit alerts but not read these columns. The query
   * carries the caller's privacy filter (applyAlertSelfPrivacyFilter), and a
   * request for another project's alert id reads nothing, so it is answered
   * with the usual "nothing updated" rather than that alert's state.
   */
  private async findAlertsForUpdateHook(data: {
    updateBy: UpdateBy<Model>;
    select: Select<Model>;
  }): Promise<Array<Model>> {
    return await this.findRowsAndHoldUpdateToThem(data.updateBy, data.select);
  }

  /*
   * An update can repoint an alert at another project's state, severity or
   * monitor status just as easily as a create can, and the result is the same:
   * the referenced project can no longer be deleted. Only the columns actually
   * being written are checked, so ordinary updates cost no extra queries.
   */
  private async validateProjectScopedReferences(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    /*
     * The state, the severity, the monitor status and the monitor, each by
     * both of its names: the API takes the ID column and the relation alike,
     * and every name that holds an id is checked. Two names that disagree
     * are refused before anything is read.
     */
    const references: Array<ProjectScopedReference> = this.getWrittenReferences(
      updateBy.data,
    );

    /*
     * The SLOs this alert affects: a relation list the API accepts on update.
     * Checked for the same reason as on create; see
     * SloRecordReferenceValidator.
     */
    const hasServiceLevelObjectiveIds: boolean =
      SloRecordReferenceValidator.getReferencedIds(
        updateBy.data.serviceLevelObjectives,
      ).length > 0;

    /*
     * The on-call policies, labels and affected-resource lists, when the
     * update rewrites them. An empty list only removes rows and needs no
     * check.
     */
    const relations: Array<ProjectScopedRelation> =
      this.getProjectScopedRelations().filter(
        (relation: ProjectScopedRelation) => {
          return (
            resolveReferenceIds(
              (updateBy.data as Dictionary<unknown>)[relation.column],
            ).length > 0
          );
        },
      );

    if (
      references.length === 0 &&
      !hasServiceLevelObjectiveIds &&
      relations.length === 0
    ) {
      return;
    }

    /*
     * The project of every alert the update writes: the request's
     * project for a teammate, whose update is kept to it, and each
     * alert's own project for OneUptime and a master admin
     * (findProjectsToCheckUpdateIn).
     */
    const projectIds: Array<ObjectID> =
      await this.findProjectsToCheckUpdateIn(updateBy);

    const heldIds: HeldRelationIds | undefined =
      relations.length > 0
        ? await ProjectScopedReferenceValidator.getHeldRelationIds({
            service: this,
            updateBy: updateBy,
            columns: relations.map((relation: ProjectScopedRelation) => {
              return relation.column;
            }),
          })
        : undefined;

    for (const projectId of projectIds) {
      if (hasServiceLevelObjectiveIds) {
        await SloRecordReferenceValidator.validateServiceLevelObjectivesBelongToProject(
          {
            projectId: projectId,
            subject: "alert",
            serviceLevelObjectives: updateBy.data.serviceLevelObjectives,
          },
        );
      }

      const referencesInProject: Array<ProjectScopedReference> = [
        ...references,
        ...ProjectScopedReferenceValidator.getRelationReferences({
          payload: updateBy.data,
          relations: relations,
          projectId: projectId,
          heldIds: heldIds,
        }),
      ];

      if (referencesInProject.length === 0) {
        continue;
      }

      await ProjectScopedReferenceValidator.validateReferencesBelongToProject({
        projectId: projectId,
        subject: "alert",
        references: referencesInProject,
      });
    }
  }

  /*
   * The state, the severity, the monitor status and the monitor an alert
   * write names, each by both of its names (getWrittenRelationReferences):
   * every name that holds an id is a reference to check, and two names that
   * disagree are refused. On a create, the state is the one the write
   * picked, if any, and only when where it starts did not already find it
   * among the project's states (onBeforeCreate).
   */
  private getWrittenReferences(
    data: unknown,
    options: { withState: boolean } = { withState: true },
  ): Array<ProjectScopedReference> {
    return [
      ...(options.withState
        ? getWrittenRelationReferences({
            payload: data,
            idColumn: "currentAlertStateId",
            relation: "currentAlertState",
            modelName: "Alert State",
            service: AlertStateService,
          })
        : []),
      ...getWrittenRelationReferences({
        payload: data,
        idColumn: "alertSeverityId",
        relation: "alertSeverity",
        modelName: "Alert Severity",
        service: AlertSeverityService,
      }),
      ...getWrittenRelationReferences({
        payload: data,
        idColumn: "monitorStatusWhenThisAlertWasCreatedId",
        relation: "monitorStatusWhenThisAlertWasCreated",
        modelName: "Monitor Status",
        service: MonitorStatusService,
      }),
      ...getWrittenRelationReferences({
        payload: data,
        idColumn: "monitorId",
        relation: "monitor",
        modelName: "Monitor",
        service: MonitorService,
      }),
    ];
  }

  /*
   * The many-to-many lists whose ids must belong to the alert's project.
   * Built per call rather than at module load: these services sit in an
   * import graph that loops back to this one, and a module-level table would
   * capture whichever of them had not finished loading yet as undefined.
   */
  private getProjectScopedRelations(): Array<ProjectScopedRelation> {
    return [
      {
        column: "labels",
        modelName: "Label",
        service: LabelService,
      },
      {
        column: "onCallDutyPolicies",
        modelName: "On-Call Policy",
        service: OnCallDutyPolicyService,
      },
      ...getAffectedResourceRelations(this.getModel()),
    ];
  }

  /*
   * A create: its creator is made an owner of the alert as it returns
   * (autoOwnerOnCreate), and the owners' "Alert Created" notification held
   * by onBeforeCreate waits for that too (CreatedNotificationHold) - also
   * when the create fails, which leaves nothing to wait for.
   */
  @CaptureSpan()
  public override async create(createBy: CreateBy<Model>): Promise<Model> {
    CreatedNotificationHold.willAddOwners(createBy, OwnersAddedBy.Create);

    try {
      return await super.create(createBy);
    } finally {
      await CreatedNotificationHold.ownersAreIn(createBy, OwnersAddedBy.Create);
    }
  }

  /*
   * The next alert number of this project, with the project's prefix for
   * it: the one way an alert is numbered. A create takes it in
   * onBeforeCreate (RecordNumbersTakenInOnePlaceGuard).
   */
  @CaptureSpan()
  public async takeNextAlertNumber(
    projectId: ObjectID,
  ): Promise<{ counter: number; prefix: string | undefined }> {
    return await ProjectService.incrementAndGetAlertCounter(projectId);
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    /*
     * When the alert's feed starts (AlertCreateCarryForward): now, before
     * the alert is written and so before any entry about it can be.
     */
    const feedStartsAt: Date = OneUptimeDate.getCurrentDate();

    /*
     * The check that opened the alert, without a Synthetic monitor's
     * screenshots, as its state timeline keeps it: they are megabytes a row,
     * and nothing shows them - the alert's monitor summary is its own copy,
     * without them. See StateChangeLogScreenshots.
     */
    if (createBy.data.createdStateLog) {
      createBy.data.createdStateLog = StateChangeLogScreenshots.leaveOut(
        createBy.data.createdStateLog,
      );
    }

    /*
     * An alert gets its owners after it is written: from onCreateSuccess's
     * chain (the owners picked on its create form or handed over by what
     * raised it - a monitor's criteria's, the network device's, a data
     * asset's, an SLO rule's, a network site's - and the project's owner
     * rules), from its create as it returns (its creator), and from any
     * code that adds them once the create returns. The owners' "Alert
     * Created" notification is sent by a job that runs every minute and
     * takes every alert not yet marked as notified: run in between, it would
     * find no owners and tell the project's owners instead, and the alert's
     * owners would hear nothing of it. So every alert is written as notified
     * already, and is marked not notified once all of its owners are in
     * (CreatedNotificationHold, releaseCreatedNotificationHeldForOwners):
     * the job then tells them - or, should it have no owner at all, the
     * project's owners, as before. When the hold began is written with it,
     * so that a hold nobody lets go - this process stopped - ends by itself
     * (findCreatedNotificationsDue). A create that says it was notified
     * already is written as it says, with no hold: only this hook writes
     * one.
     */
    if (createBy.data.isOwnerNotifiedOfAlertCreation !== true) {
      createBy.data.isOwnerNotifiedOfAlertCreation = true;
      createBy.data.createdNotificationHeldAt = OneUptimeDate.getCurrentDate();
      CreatedNotificationHold.hold(createBy);
    } else {
      delete createBy.data.createdNotificationHeldAt;
    }

    // The owners picked in the form are asked about now, before anything is saved.
    await OwnerRuleAssignment.checkOwnersPickedOnCreate({
      ownerUserService: AlertOwnerUserService,
      ownerTeamService: AlertOwnerTeamService,
      resourceIdColumn: "alertId",
      resourceModelType: Model,
      resource: createBy.data,
      miscDataProps: createBy.miscDataProps,
      props: createBy.props,
    });

    /*
     * A new alert is in no episode: it joins one through grouping or the
     * episode's members (EpisodeMembershipReference). Refused before the
     * alert number is taken.
     */
    EpisodeMembershipReference.refuseWriteMadeInProject({
      payload: createBy.data,
      props: createBy.props,
      reference: ALERT_EPISODE_REFERENCE,
    });

    if (!createBy.props.tenantId && !createBy.props.isRoot) {
      throw new BadDataException("ProjectId required to create alert.");
    }

    const projectId: ObjectID =
      createBy.props.tenantId || createBy.data.projectId!;

    const createData: Record<string, unknown> =
      createBy.data as unknown as Record<string, unknown>;

    /*
     * The state the alert starts in, when the write picks one: the Create
     * Alert form's Initial State sends the relation, the API, Terraform and
     * workflows the ID column. Either name, and the two must agree. The pick
     * is checked against the project below, and a state of another project
     * is refused like any of the alert's other references. With none
     * picked, the alert starts in the project's created state, where every
     * alert a monitor raises starts.
     */
    const pickedAlertStateId: ObjectID | null = RelationIdUtil.readConsistent(
      createData,
      ALERT_STATE_KEYS,
      "Alert State",
    );

    /*
     * Where it starts (StartingStage), read once, here, and handed to
     * onCreateSuccess, which decides on it what the create sets off: an
     * alert recorded already acknowledged pages nobody, and one recorded
     * resolved also sets off nothing that answers a live problem. The read
     * holds only the project's own states, so it also checks the state
     * picked: one it finds needs no other check below. With none picked the
     * alert starts in the created state - open, as every alert a monitor
     * raises - and there is nothing to read.
     */
    const pickedStart: StartingState | null = pickedAlertStateId
      ? await AlertStateService.getStartingState({
          projectId: projectId,
          alertStateId: pickedAlertStateId,
        })
      : null;

    const startingStage: StartingStage =
      pickedStart?.stage || StartingStage.Open;

    /*
     * The state picked, the severity and the monitor status stamped on the
     * alert come from the create form, the monitor criteria or the API
     * caller, none of which checked that the record belongs to this project.
     * Persisting another project's id leaves that project undeletable, so
     * reject it here.
     *
     * The monitor, on-call policies and labels are checked too, for a worse
     * reason: onCreateSuccess executes every listed on-call policy, so
     * another project's policy here would page that project's on-call for
     * this project's alert, and the alert's feed (read as root) would name
     * another project's monitor. The affected-resource lists likewise: see
     * getAffectedResourceRelations.
     *
     * Runs before the counter increment so a rejected create does not burn an
     * alert number.
     */
    await ProjectScopedReferenceValidator.validateReferencesBelongToProject({
      projectId: projectId,
      subject: "alert",
      references: [
        /*
         * The state as the write picked it, unless the read above found it
         * among the project's states: one it did not find is refused here,
         * with the alert's other references and in the same words. The
         * created state stamped below is the project's own and needs no
         * check.
         */
        ...this.getWrittenReferences(createBy.data, {
          withState: !pickedStart,
        }),
        ...ProjectScopedReferenceValidator.getRelationReferences({
          payload: createBy.data,
          relations: this.getProjectScopedRelations(),
        }),
      ],
    });

    /*
     * The SLOs this alert affects. The burn-rate worker links its own
     * same-project SLO as root, but the column is writable by API callers too.
     * Another project's SLO would put that SLO's name into this project's
     * feed, lists and metrics. Before the counter increment, like the check
     * above.
     */
    await SloRecordReferenceValidator.validateServiceLevelObjectivesBelongToProject(
      {
        projectId: projectId,
        subject: "alert",
        serviceLevelObjectives: createBy.data.serviceLevelObjectives,
      },
    );

    /*
     * The state it starts in, under the ID column alone: stamp leaves no
     * other name of it to be stored instead, so the state checked above is
     * the state stored - and the state onCreateSuccess writes the alert's
     * first timeline row in. The created state is looked up only when the
     * write picked none.
     */
    RelationIdUtil.stamp(
      createData,
      ALERT_STATE_KEYS,
      pickedAlertStateId ||
        (await AlertStateService.getCreatedAlertStateId(projectId)),
    );

    /*
     * Custom fields configured to inherit from the alert's monitor are stamped
     * here rather than in onCreateSuccess: `customFields` is a column on this
     * very row, and the onCreateSuccess chain below is un-awaited and runs
     * after the API response, so a value written there would be missing from
     * the alert the caller is handed back. Before the counter increment, for
     * the reason given above — although applyMappingsToCreate is written not
     * to throw, because a custom field failing to inherit must never stop an
     * alert from being opened.
     */
    await CustomFieldMappingService.applyMappingsToCreate({
      definitionModelType: AlertCustomField,
      createBy: createBy,
    });

    const alertCounterResult: {
      counter: number;
      prefix: string | undefined;
    } = await this.takeNextAlertNumber(projectId);

    createBy.data.alertNumber = alertCounterResult.counter;
    createBy.data.alertNumberWithPrefix = NumberPrefixUtil.formatNumber(
      alertCounterResult.prefix,
      alertCounterResult.counter,
    );

    /*
     * The root cause is left as it was sent - none, until somebody writes
     * one. It used to default to "Alert created by <who raised it>", which
     * said who, not why: the alert names whoever raised it itself
     * (createdByUser, the Created tile, the feed's first entry)
     * (Utils/Incident/WhoOpenedItRootCause reads the ones written before
     * as none).
     */

    const carryForward: AlertCreateCarryForward = {
      startingStage: startingStage,
      feedStartsAt: feedStartsAt,
    };

    return { createBy, carryForward: carryForward };
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    if (!createdItem.projectId) {
      throw new BadDataException("projectId is required");
    }

    if (!createdItem.id) {
      throw new BadDataException("id is required");
    }

    if (!createdItem.currentAlertStateId) {
      throw new BadDataException("currentAlertStateId is required");
    }

    /*
     * An alert notifies people: counted for the platform's operator
     * (notification.trigger.count), with the type of the monitor that
     * raised it.
     */
    NotificationDeliveryMetrics.recordTrigger({
      type: NotificationTriggerType.Alert,
      source: createdItem.isCreatedAutomatically
        ? NotificationTriggerSource.Automatic
        : NotificationTriggerSource.Manual,
      monitorType: createdItem.isCreatedAutomatically
        ? createdItem.monitor?.monitorType
        : undefined,
    });

    /*
     * How far along the alert starts, as onBeforeCreate read it
     * (StartingStage). Created already acknowledged, no on-call policy runs;
     * created resolved, it is over, and nothing below that answers a live
     * problem runs either: no channel, runbook, grouping, AI investigation
     * or remediation. Its rules, its owners, its feed and its first state
     * still happen.
     */
    const startingStage: StartingStage = StartingStageUtil.fromCarryForward(
      onCreate.carryForward,
    );
    const isOngoing: boolean = StartingStageUtil.isOngoing(startingStage);

    /*
     * What the alert's on-call rules page (OnCallRulePageAs): the
     * responder policies they added, the policies they page as observers,
     * and the holds of those that may not page yet - a rule that pages only
     * during working hours, matched outside them (OnCallRulePagingHold): set
     * by the on-call rules step, read by the on-call step after it.
     */
    let onCallRulesPaging: OnCallRulesPaging = getNoOnCallRulesPaging();

    /*
     * The paging step's hand-over values when it failed here, kept for the
     * RunHere branch: without a job it runs again before the rest
     * (PagingRetriedHere, #13628).
     */
    let pagingLeftHere: JSONObject | null = null;

    /*
     * The owners' "Alert Created" notification onBeforeCreate held waits
     * for the owners this chain adds - the ones picked on its create form,
     * and the owner rules' - as for everyone else's
     * (CreatedNotificationHold): the chain says they are in right after the
     * owner rules have run, or as soon as it stops short of them. It lets go
     * of the hold that began when onBeforeCreate wrote it.
     */
    const createdNotificationHeldAt: Date | undefined =
      createdItem.createdNotificationHeldAt;

    let suppressAlertNotifications: boolean = false;
    let suppressedByRuleName: string | undefined = undefined;

    CreatedNotificationHold.chainAddsOwners(onCreate.createBy, async () => {
      await this.releaseCreatedNotificationHeldForOwners({
        alert: createdItem,
        heldAt: createdNotificationHeldAt,
        suppressNotification: suppressAlertNotifications,
      });
    });

    /*
     * The owners this chain adds - picked on the form, or by owner rules -
     * are in before the on-call rules below run, which see them: they run
     * nothing again on their own (AlertOnCallRulesOnOwnerChange) until the
     * on-call rules have.
     */
    AlertOnCallRulesOnOwnerChange.startCreating(createdItem.id);

    /*
     * When the alert's feed starts (AlertCreateCarryForward): its "Alert
     * Created" entry is filed at it, whenever the step below writes it.
     */
    const feedStartsAt: Date | undefined = this.getFeedStartsAt(onCreate);

    /*
     * The alert's Slack, Microsoft Teams and Mattermost messages. Its rules
     * are matched - its channels opened, its "Alert Created" posted - once
     * its owners and labels are in, so a rule that asks who owns it or how
     * it is labelled matches it (#11146): its owners picked on create and
     * its owner rules', its label rules' labels, and the owners its creator
     * and the code that made it add. Every other message about it - "Added
     * team Platform to the Alert as the owner" - waits for "Alert Created"
     * until then, and follows it in the order it was made
     * (WorkspaceCreatedMessageFirst): its channels hear of the alert first,
     * then of what happened to it, then its pages. Held on every App server
     * since the alert was written (DatabaseService.create, before even its
     * creator is made its owner, #11352), so before the create returns, and
     * a message made on another one - by a page opened on the alert, the
     * API, a probe - waits too (#11198). This chain takes the hold over
     * here, and lets it go below.
     */
    await WorkspaceCreatedMessageFirst.hold({ alertId: createdItem.id });

    /*
     * The alert's follow-up job (RecordCreatedFollowUp, #12323), queued
     * beside its first steps - nothing waits for it - before the create
     * returns. The steps after its first steps run in it, at a bounded rate
     * on each worker. Should this server stop before its first steps below
     * are done, the job takes them over - its pages among them. Without
     * Valkey there is none, and every step runs here, as it always did.
     */
    const followUp: RecordCreatedFollowUpHandle = RecordCreatedFollowUp.begin({
      recordType: CreatedRecordType.Alert,
      recordId: createdItem.id,
      projectId: createdItem.projectId,
      context: this.getCreatedFollowUpContext({
        onCreate: onCreate,
        startingStage: startingStage,
        feedStartsAt: feedStartsAt,
      }),
    });

    // Execute operations sequentially with error handling
    const createChain: Promise<void> = Promise.resolve()
      .then(async () => {
        /*
         * Apply privacy rules BEFORE workspace operations so the workspace
         * channel is created with the correct privacy setting. This may set
         * createdItem.isPrivate=true in memory.
         */
        try {
          await AlertPrivacyRuleEngineService.applyRulesToAlert(createdItem);
        } catch (error) {
          logger.error(
            `Apply alert privacy rules failed in AlertService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              alertId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        }
      })
      .then(async () => {
        /*
         * Its first state, which its feed lists right under "Alert
         * Created", ahead of its owners. Not posted to Slack and Microsoft
         * Teams: "Alert Created" names it (WorkspaceStateChangePosting).
         */
        try {
          return await this.handleAlertStateChangeAsync(createdItem);
        } catch (error) {
          logger.error(
            `Handle alert state change failed in AlertService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              alertId: createdItem.id?.toString(),
            } as LogAttributes,
          );
          return Promise.resolve(); // Continue chain even on error
        }
      })
      .then(async () => {
        /*
         * What the monitor that raised it handed over with the create
         * (MonitorCreateAdditions): what the rules on an OpenStack project
         * or domain add, and what a data alert is about. Ahead of the owners
         * below, as the monitor added them, and here, in its first steps, so
         * that a server that stops before they are in loses none of it: the
         * follow-up job adds them then (#12533).
         */
        await this.addMonitorCreateAdditions({
          onCreate: onCreate,
          createdItem: createdItem,
          followUp: followUp,
        });
      })
      .then(async () => {
        /*
         * The owners picked on its create - the form's, a workflow's, the
         * API's, and those a monitor's criteria name with those of the
         * network device it watches (MonitorAlert) - before its channels are
         * opened and "Alert Created" is posted: its rules match on them, and
         * the channels' setup invites them. Their "owner added" messages
         * wait for "Alert Created". Here rather than added by the monitor
         * once the create returns, when a server that stops loses them
         * (#12533).
         *
         * Whether they are notified is the caller's to say, but only an
         * internal (root) caller's: a monitor asks for its owners to be
         * notified - they are the people the alert is meant to reach. A
         * user's request cannot: misc data is whatever the request body
         * says.
         */
        try {
          if (
            onCreate.createBy.miscDataProps &&
            (onCreate.createBy.miscDataProps["ownerTeams"] ||
              onCreate.createBy.miscDataProps["ownerUsers"])
          ) {
            const notifyOwners: boolean =
              onCreate.createBy.props.isRoot === true &&
              onCreate.createBy.miscDataProps["notifyOwners"] === true;

            return await this.addOwners(
              createdItem.projectId!,
              createdItem.id!,
              (onCreate.createBy.miscDataProps![
                "ownerUsers"
              ] as Array<ObjectID>) || [],
              (onCreate.createBy.miscDataProps![
                "ownerTeams"
              ] as Array<ObjectID>) || [],
              notifyOwners,
              onCreate.createBy.props,
              true,
            );
          }
          return Promise.resolve();
        } catch (error) {
          logger.error(
            `Add owners failed in AlertService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              alertId: createdItem.id?.toString(),
            } as LogAttributes,
          );
          return Promise.resolve(); // Continue chain even on error
        }
      })
      .then(async () => {
        // Apply owner rules: add matched owner users/teams to the alert.
        try {
          await AlertOwnerRuleEngineService.applyRulesToAlert(createdItem);
        } catch (error) {
          logger.error(
            `Apply alert owner rules failed in AlertService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              alertId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        }
      })
      .then(async () => {
        // Apply label rules: attach matched (and inherited monitor) labels.
        try {
          await AlertLabelRuleEngineService.applyRulesToAlert(createdItem);
        } catch (error) {
          logger.error(
            `Apply alert label rules failed in AlertService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              alertId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        }
      })
      .then(async () => {
        /*
         * Paging comes first, once the owners and labels are in, before
         * this alert's channels are opened and "Alert Created" is posted
         * (#12324). Paging does not need either, and a slow Slack,
         * Microsoft Teams or Mattermost must not hold up a page. The people
         * paged join the channels a rule opens below (WorkspaceRecordPeople).
         * The pages' own messages wait for "Alert Created" and follow it, as
         * every message about the alert does (WorkspaceCreatedMessageFirst).
         * The owners its on-call rules match on are waited for right here.
         *
         * Apply on-call rules: match alert against AlertOnCallRule rows and
         * merge their on-call policies into createdItem.onCallDutyPolicies
         * before the fan-out below picks up the merged list.
         */
        try {
          /*
           * A rule with an Alert Owner condition matches on the alert's
           * owners: those its creator and any code that made it add once
           * the create returns are waited for a moment first
           * (AlertOnCallRulesOnOwnerChange). Those handed over with the
           * create - a monitor's criteria's, the network device's, an SLO
           * rule's, a network site's - are in already.
           */
          await AlertOnCallRulesOnOwnerChange.waitForOwnersOfCreate({
            createBy: onCreate.createBy,
            alertId: createdItem.id!,
            projectId: createdItem.projectId!,
          });

          onCallRulesPaging =
            (await AlertOnCallRuleEngineService.applyRulesToAlert(
              createdItem,
            )) || onCallRulesPaging;
        } catch (error) {
          logger.error(
            `Apply alert on-call rules failed in AlertService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              alertId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        } finally {
          // An owner changed from now on runs the on-call rules again.
          AlertOnCallRulesOnOwnerChange.finishCreating(createdItem.id);
        }

        /*
         * What they page, told to the alert's follow-up job at once: a job
         * that takes its steps over from this server pages with it, rather
         * than working the rules out again once the policies they added are
         * on the alert - which would page a held one right away, and write
         * their entry twice (OnCallRulesPagingOfCreate, #13626).
         */
        OnCallRulesPagingOfCreate.tellJob({
          followUp: followUp,
          paging: onCallRulesPaging,
        });

        /*
         * Many records opening at once look like an outage: people take
         * every page OneUptime AI holds in the project (AiFirstResponder).
         * One created resolved was over before it was recorded.
         */
        if (createdItem.projectId && isOngoing) {
          await AiFirstResponder.onRecordCreated({
            projectId: createdItem.projectId,
          });
        }
      })
      .then(async () => {
        // No runbook is started for an alert created resolved.
        if (!isOngoing) {
          return;
        }

        try {
          await RunbookRuleEngineService.applyRulesToAlert(createdItem);
        } catch (error) {
          logger.error(
            `Apply runbook rules failed in AlertService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              alertId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        }
      })
      .then(async () => {
        /*
         * Process alert for grouping into episodes before individual alert
         * paging so a rule with "Notify on episode instead of each alert"
         * (suppressAlertNotifications) can suppress duplicate per-alert pages,
         * owner emails, and workspace chat posts (issue #13248). One created
         * resolved is over and not grouped; one created already acknowledged
         * may join an open episode but never opens or reopens one.
         */
        if (!isOngoing) {
          return;
        }

        try {
          const groupingResult: GroupingResult =
            await AlertGroupingEngineService.processAlert(createdItem, {
              mayOpenEpisode: StartingStageUtil.pagesOnCall(startingStage),
            });

          if (
            groupingResult.grouped &&
            groupingResult.suppressAlertNotifications
          ) {
            suppressAlertNotifications = true;
            suppressedByRuleName = groupingResult.matchedRuleName;
          }
        } catch (error) {
          logger.error(
            `Alert grouping failed in AlertService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              alertId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        }
      })
      .then(() => {
        /*
         * Owners are in and grouping has decided whether individual alert
         * notifications are suppressed: release or suppress the held
         * "Alert Created" owner notification.
         */
        CreatedNotificationHold.ownersAreIn(
          onCreate.createBy,
          OwnersAddedBy.Chain,
        );
      })
      .then(async () => {
        /*
         * The alert's on-call policies, and those its on-call rules page as
         * observers (OnCallObserverPage): the fan-out pages them when the
         * alert starts open, and its feed says otherwise. Skipped when the
         * matching grouping rule suppresses individual alert notifications.
         * Their pages start at the alert's creation, its trigger
         * (OnCallPageTiming).
         *
         * Pages that fail here - an entry its feed must have that could not
         * be written, say - are left to the alert's follow-up job, with what
         * its on-call rules paged (PagingLeftToJob, #13595). The job runs
         * them again before the rest, paging only what has not run, and
         * writing only the entries its feed lacks. Only logged before, they
         * were lost on a server that kept running.
         */
        try {
          return await OnCallPageTiming.runAsRecordIsCreated(
            { recordCreatedAt: createdItem.createdAt },
            (): Promise<void> => {
              return this.executeAlertOnCallDutyPoliciesAsync(
                createdItem,
                startingStage,
                onCallRulesPaging,
                suppressAlertNotifications
                  ? {
                      suppress: true,
                      ruleName: suppressedByRuleName,
                    }
                  : undefined,
              );
            },
          );
        } catch (error) {
          logger.error(
            `On-call policy execution failed in AlertService.onCreateSuccess, and is left to its follow-up job: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              alertId: createdItem.id?.toString(),
            } as LogAttributes,
          );

          pagingLeftHere = PagingLeftToJob.toJSON(onCallRulesPaging);
          followUp.leaveToJob(PAGING_STEP, pagingLeftHere);
          return Promise.resolve();
        }
      })
      .then(async () => {
        /*
         * Alert incident rules: the first that matches declares an incident
         * from the alert, now or once its wait is up
         * (AlertIncidentRuleEngineService). After the alert's own rules, so
         * they match - and the incident takes - its labels and privacy as
         * they end up, and after its on-call policies, so declaring never
         * holds up the alert's own pages. None for an alert created
         * resolved: it is over. The incident also takes its owners, so in
         * a project with a rule the owners added outside this chain are
         * waited for first (waitForOwnersAnIncidentTakes).
         */
        if (!isOngoing) {
          return;
        }

        try {
          await AlertIncidentRuleEngineService.applyRulesToAlert(createdItem, {
            beforeMatching: (): Promise<void> => {
              return this.waitForOwnersAnIncidentTakes({
                createBy: onCreate.createBy,
                alert: createdItem,
              });
            },
          });
        } catch (error) {
          logger.error(
            `Apply alert incident rules failed in AlertService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              alertId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        }
      })
      .then(async () => {
        /*
         * Its rules are matched from here on, on what it ends up with: the
         * owners and labels this chain adds are in - those handed over with
         * the create among them. Those its creator and any code that made it
         * add once the create returns are waited for a moment, in a project
         * with a rule that asks who owns an alert
         * (WorkspaceRuleOwnersOnCreate). Never throws.
         */
        await WorkspaceRuleOwnersOnCreate.waitForOwnersOfCreate({
          createBy: onCreate.createBy,
          projectId: createdItem.projectId!,
          eventType: NotificationRuleEventType.Alert,
          recordId: createdItem.id!,
        });
      })
      .then(async () => {
        /*
         * The rest - its channels, "Alert Created" and what waited for it,
         * video calls, reminders, the AI investigation, remediation and the
         * check of an open incident - runs in the alert's follow-up job
         * (RecordCreatedFollowUp, #12323), out of this server and a bounded
         * number at a time on each worker, so a storm's Slack and Microsoft
         * Teams traffic never piles up here. Without the job it runs here,
         * in the order it always did (followUpCreated).
         */
        if ((await followUp.handOver()) !== HandOverResult.RunHere) {
          /*
           * What waits for "Alert Created" waits where every server sees
           * it, for the job to let go wherever it runs. Never throws.
           */
          await WorkspaceCreatedMessageFirst.handOver({
            alertId: createdItem.id!,
          });
          return;
        }

        /*
         * No job to leave a failed paging step to: it runs again here,
         * before the rest (#13628).
         */
        await PagingRetriedHere.run({
          left: pagingLeftHere,
          name: PAGING_STEP,
          logAttributes: {
            projectId: createdItem.projectId?.toString(),
            alertId: createdItem.id?.toString(),
          } as LogAttributes,
          attempt: (left: JSONObject): Promise<void> => {
            return this.pageLeftOfCreate({
              createdItem: createdItem,
              startingStage: startingStage,
              pagingLeft: left,
              suppression: suppressAlertNotifications
                ? { suppress: true, ruleName: suppressedByRuleName }
                : undefined,
            });
          },
        });

        await this.followUpCreated({
          createdItem: createdItem,
          startingStage: startingStage,
          feedStartsAt: feedStartsAt,
          steps: CreatedFollowUpSteps.here(),
          suppressNotifications: suppressAlertNotifications,
        });
      })
      .catch((error: Error) => {
        logger.error(
          `Critical error in AlertService sequential operations: ${error}`,
          {
            projectId: createdItem.projectId?.toString(),
            alertId: createdItem.id?.toString(),
          } as LogAttributes,
        );

        // Stopped short, maybe of its owner rules: it adds no more owners.
        CreatedNotificationHold.ownersAreIn(
          onCreate.createBy,
          OwnersAddedBy.Chain,
        );

        /*
         * Maybe of the hand-over too: the rest goes to the job now, which
         * opens its channels and posts "Alert Created", then lets go what
         * waited for it. With no job, what waited for "Alert Created" goes
         * out now, rather than once its hold runs out. Never throws.
         */
        void followUp
          .handOver()
          .then((handedOver: HandOverResult): Promise<void> => {
            if (handedOver !== HandOverResult.RunHere) {
              return WorkspaceCreatedMessageFirst.handOver({
                alertId: createdItem.id!,
              });
            }

            return WorkspaceCreatedMessageFirst.postHeld({
              alertId: createdItem.id!,
            });
          });
      });

    /*
     * The create answers before the chain has run, so a server shutting
     * down waits for it, its pages among it, before it closes the database
     * (CreateChainsInFlight).
     */
    CreateChainsInFlight.track(
      {
        type: NotificationTriggerType.Alert,
        id: createdItem.id,
        projectId: createdItem.projectId,
      },
      createChain,
    );

    return createdItem;
  }

  /*
   * THE REST OF A NEW ALERT'S STEPS, once its first steps - its rules,
   * owners and labels, its pages, its incident rules, grouping - are done:
   * its channels, "Alert Created" and the messages that waited for it, video
   * calls, reminders, the AI investigation, remediation, and the check of an
   * open incident.
   *
   * Run by the alert's follow-up job (RecordCreatedFollowUp, #12323), or
   * where the alert was made when there is no job, in the order they always
   * ran. Each step catches what it throws, so one that fails never stops the
   * next. Each runs once (CreatedFollowUpSteps): a later run of the job
   * starts at the first step not done.
   */
  @CaptureSpan()
  public async followUpCreated(data: {
    // The alert, as its steps read it.
    createdItem: Model;
    startingStage: StartingStage;
    feedStartsAt: Date | undefined;
    steps: CreatedFollowUpSteps;
    /*
     * False when its job found it resolved by the time it ran
     * (runCreatedFollowUpJob): it opens no channel then.
     */
    opensChannels?: boolean | undefined;
    /*
     * True when a grouping rule set to notify on the episode instead of each
     * alert grouped it (issue #13248): skips workspace channels, chat
     * broadcasts, video calls, and reminder schedules, as its pages were
     * skipped. Not when it joined such a rule's episode another way - by a
     * person, an API key or a workflow (#13540).
     */
    suppressNotifications: boolean;
  }): Promise<void> {
    const createdItem: Model = data.createdItem;
    const isOngoing: boolean = StartingStageUtil.isOngoing(data.startingStage);
    const steps: CreatedFollowUpSteps = data.steps;
    const suppressNotifications: boolean = data.suppressNotifications;

    /*
     * Who could not be added to the alert's new Slack channels: set by the
     * channels step, told in those channels right after "Alert Created"
     * (ChannelMembersNotAddedNotice).
     */
    let membersNotAddedToNewChannels: Array<ChannelMembersNotAdded> = [];

    await steps.run("channels", async () => {
      /*
       * No channel is opened for an alert created resolved, nor by a job
       * that found it resolved already, nor when its grouping rule suppresses
       * individual alert notifications.
       */
      if (
        createdItem.projectId &&
        createdItem.id &&
        isOngoing &&
        data.opensChannels !== false &&
        !suppressNotifications
      ) {
        try {
          membersNotAddedToNewChannels =
            await this.handleAlertWorkspaceOperationsAsync(createdItem);
        } catch (error) {
          logger.error(
            `Workspace operations failed in AlertService.followUpCreated: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              alertId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        }
      }
    });

    await steps.run("created feed", async () => {
      try {
        if (suppressNotifications) {
          await this.createAlertFeedAsync(
            createdItem.id!,
            data.feedStartsAt,
            true,
          );
        } else {
          await this.createAlertFeedAsync(createdItem.id!, data.feedStartsAt);
        }
      } catch (error) {
        logger.error(
          `Create alert feed failed in AlertService.followUpCreated: ${error}`,
          {
            projectId: createdItem.projectId?.toString(),
            alertId: createdItem.id?.toString(),
          } as LogAttributes,
        );
      }
    });

    await steps.run("members not added", async () => {
      // Under "Alert Created": who could not be added to the new channels.
      await ChannelMembersNotAddedNotice.noteAll({
        projectId: createdItem.projectId,
        membersNotAdded: membersNotAddedToNewChannels,
      });
    });

    await steps.run("held messages", async () => {
      /*
       * Then what waited for "Alert Created", in the order it was made: the
       * owners added by its first steps - "Added team Platform to the Alert
       * as the owner" - and anything else posted about the alert meanwhile.
       * Never throws.
       */
      await WorkspaceCreatedMessageFirst.postHeld({
        alertId: createdItem.id!,
      });
    });

    await steps.run("video calls", async () => {
      /*
       * The video calls the workspace rules ask for, posted after "Alert
       * Created" in the channels the rules just created. Not waited on: a
       * meeting provider that is slow to answer must never hold up the steps
       * below. No call for an alert created resolved or with suppressed alert
       * notifications.
       */
      if (createdItem.projectId && createdItem.id && isOngoing) {
        if (!suppressNotifications) {
          VideoCallRuleExecutor.startCallsForAlert({
            projectId: createdItem.projectId,
            alertId: createdItem.id,
          }).catch((error: unknown) => {
            logger.error(
              `Starting video calls failed in AlertService.followUpCreated: ${error}`,
              {
                projectId: createdItem.projectId?.toString(),
                alertId: createdItem.id?.toString(),
              } as LogAttributes,
            );
          });
        }
      }
    });

    await steps.run("reminders", async () => {
      // Schedule reminder notifications for alert if a matching reminder rule exists
      try {
        if (createdItem.projectId && createdItem.id && !suppressNotifications) {
          await this.refreshReminderSchedule({
            alertId: createdItem.id,
            projectId: createdItem.projectId,
          });
        }
      } catch (error) {
        logger.error(
          `Reminder scheduling failed in AlertService.followUpCreated: ${error}`,
          {
            projectId: createdItem.projectId?.toString(),
            alertId: createdItem.id?.toString(),
          } as LogAttributes,
        );
      }
    });

    await steps.run("ai investigation", async () => {
      /*
       * AI (AI SRE): automatically investigate the new alert and post a cited
       * root cause analysis to the alert timeline + Slack/Teams. Runs last,
       * is gated per project (opt-in) + requires an LLM provider, and is
       * read-only.
       */
      try {
        if (createdItem.projectId && createdItem.id) {
          /*
           * An alert created resolved was over before it was recorded:
           * nothing to investigate. The runner records why on its AI card -
           * after what stops OneUptime AI for the whole project, such as AI
           * being off, which the card then names instead.
           */
          steps.set(
            "aiInvestigationEnqueued",
            await AIAlertInvestigationRunner.investigateNewAlert({
              alertId: createdItem.id,
              projectId: createdItem.projectId,
              createdResolved: !isOngoing,
            }),
          );
        }
      } catch (error) {
        logger.error(
          `AI alert investigation failed in AlertService.followUpCreated: ${error}`,
          {
            projectId: createdItem.projectId?.toString(),
            alertId: createdItem.id?.toString(),
          } as LogAttributes,
        );
      }
    });

    await steps.run("remediation", async () => {
      /*
       * Auto-remediation runs LAST — and only when NO AI investigation was
       * enqueued above. RCA-first ordering: when an investigation is in
       * flight, remediation is deferred until that run settles
       * (RemediationHandoff releases it on any terminal outcome), so the
       * remediation planner always has the posted root cause analysis as
       * input instead of racing it. Without an investigation (opt-out,
       * gates, budget) remediation fires here immediately — it must never
       * silently depend on the AI lane being enabled. Deferred, the
       * Remediation card says it waits for the analysis
       * (AutoRemediationRuleEngineService.onIncidentCreated/onAlertCreated).
       */
      // Nothing is left to remediate for an alert created resolved.
      if (!isOngoing) {
        return;
      }

      try {
        await AutoRemediationRuleEngineService.onAlertCreated({
          alert: createdItem,
          isInvestigationQueued: steps.get("aiInvestigationEnqueued") === true,
        });
      } catch (error) {
        logger.error(
          `Apply AI rules failed in AlertService.followUpCreated: ${error}`,
          {
            projectId: createdItem.projectId?.toString(),
            alertId: createdItem.id?.toString(),
          } as LogAttributes,
        );
      }
    });

    await steps.run("incident follow-up check", async () => {
      /*
       * An open incident on the same infrastructure that OneUptime AI
       * already investigated without this alert is checked again, once,
       * with it in hand (IncidentFollowUpCheck). Last, so it delays nothing
       * above; never throws. An alert created resolved is over and checks
       * nothing again.
       */
      if (!isOngoing) {
        return;
      }

      await IncidentFollowUpCheck.onAlertOpened({
        projectId: createdItem.projectId!,
        alertId: createdItem.id!,
      });
    });
  }

  /*
   * What the alert's follow-up job keeps from its create
   * (RecordCreatedFollowUp, #12323): what its steps need that the alert
   * itself does not keep. Read back by readCreatedFollowUpContext.
   */
  private getCreatedFollowUpContext(data: {
    onCreate: OnCreate<Model>;
    startingStage: StartingStage;
    feedStartsAt: Date | undefined;
  }): JSONObject {
    const miscDataProps: JSONObject =
      (data.onCreate.createBy.miscDataProps as JSONObject | undefined) || {};

    const idsOf: (value: unknown) => Array<string> = (
      value: unknown,
    ): Array<string> => {
      return (Array.isArray(value) ? value : [])
        .map((id: unknown): string => {
          return id ? String(id) : "";
        })
        .filter((id: string): boolean => {
          return Boolean(id);
        });
    };

    return {
      startingStage: data.startingStage,
      ...(data.feedStartsAt
        ? { feedStartsAt: data.feedStartsAt.toISOString() }
        : {}),
      // For a take-over: the owners picked on its create.
      ownerUserIds: idsOf(miscDataProps["ownerUsers"]),
      ownerTeamIds: idsOf(miscDataProps["ownerTeams"]),
      notifyOwners:
        data.onCreate.createBy.props.isRoot === true &&
        miscDataProps["notifyOwners"] === true,
      ...this.getMonitorCreateAdditionsForFollowUp(data.onCreate),
    };
  }

  /*
   * What the monitor that raised the alert handed over with its create
   * (MonitorCreateAdditions): kept with its follow-up job, for a take-over.
   */
  private getMonitorCreateAdditionsForFollowUp(
    onCreate: OnCreate<Model>,
  ): JSONObject {
    const additions: MonitorCreateAdditions | null =
      MonitorCreateAdditionsUtil.fromCreate({
        miscDataProps: onCreate.createBy.miscDataProps,
        props: onCreate.createBy.props,
      });

    return additions
      ? { monitorCreateAdditions: additions as unknown as JSONObject }
      : {};
  }

  /*
   * Adds what the monitor that raised the alert handed over with its
   * create, as one of its first steps here. Once that is done, its follow-up
   * job is told, so a job that takes over from this server adds none of it a
   * second time; until then, the job adds it (takeOverCreated). Never
   * throws.
   */
  private async addMonitorCreateAdditions(data: {
    onCreate: OnCreate<Model>;
    createdItem: Model;
    followUp: RecordCreatedFollowUpHandle;
  }): Promise<void> {
    const logAttributes: LogAttributes = {
      projectId: data.createdItem.projectId?.toString(),
      alertId: data.createdItem.id?.toString(),
    } as LogAttributes;

    try {
      const additions: MonitorCreateAdditions | null =
        MonitorCreateAdditionsUtil.fromCreate({
          miscDataProps: data.onCreate.createBy.miscDataProps,
          props: data.onCreate.createBy.props,
        });

      if (!additions) {
        return;
      }

      const steps: CreatedFollowUpSteps = new CreatedFollowUpSteps({
        save: async (progress: CreatedFollowUpProgress): Promise<void> => {
          await data.followUp.saveFirstStepsProgress(progress);
        },
        logAttributes: logAttributes,
      });

      await steps.run(MONITOR_ADDITIONS_STEP, async () => {
        await MonitorCreateAdditionsUtil.applyToAlert({
          projectId: data.createdItem.projectId!,
          alertId: data.createdItem.id!,
          additions: additions,
        });
      });
    } catch (error) {
      logger.error(
        `Adding what a monitor handed over with an alert's create failed in AlertService.onCreateSuccess: ${error}`,
        logAttributes,
      );
    }
  }

  private readCreatedFollowUpContext(
    context: JSONObject,
  ): AlertCreatedFollowUpContext {
    const ids: (key: string) => Array<ObjectID> = (
      key: string,
    ): Array<ObjectID> => {
      const value: unknown = context[key];

      return (Array.isArray(value) ? value : [])
        .filter((id: unknown): id is string => {
          return typeof id === "string" && Boolean(id);
        })
        .map((id: string): ObjectID => {
          return new ObjectID(id);
        });
    };

    const feedStartsAt: Date | undefined =
      typeof context["feedStartsAt"] === "string"
        ? new Date(context["feedStartsAt"] as string)
        : undefined;

    return {
      startingStage: StartingStageUtil.fromCarryForward({
        startingStage: context["startingStage"],
      }),
      feedStartsAt:
        feedStartsAt && !isNaN(feedStartsAt.getTime())
          ? feedStartsAt
          : undefined,
      ownerUserIds: ids("ownerUserIds"),
      ownerTeamIds: ids("ownerTeamIds"),
      notifyOwners: context["notifyOwners"] === true,
      monitorCreateAdditions: MonitorCreateAdditionsUtil.read(
        context["monitorCreateAdditions"],
      ),
    };
  }

  /*
   * The alert as its follow-up job's steps read it: every column its rules
   * match on, and what its steps write about it. Null when it is gone.
   */
  private async readCreatedAlertForFollowUp(
    alertId: ObjectID,
  ): Promise<Model | null> {
    return await this.findOneById({
      id: alertId,
      select: {
        ...AlertOwnerRuleEngineService.resourceSelectForRuleRun,
        onCallDutyPolicies: { _id: true },
        alertNumber: true,
        alertNumberWithPrefix: true,
        isPrivate: true,
        createdAt: true,
        currentAlertStateId: true,
        rootCause: true,
        createdStateLog: true,
        createdNotificationHeldAt: true,
        isCreatedAutomatically: true,
        /*
         * Its episode, if it is in one: grouping groups it into no other,
         * and the job reads how it joined (runCreatedFollowUpJob, #13540).
         */
        alertEpisodeId: true,
      },
      props: {
        isRoot: true,
      },
    });
  }

  /*
   * The grouping rule that put the alert in its episode and notifies on the
   * episode instead of each alert, as the alert's follow-up job reads it
   * (AlertEpisodeMemberService.findSuppressingGroupingRule): the alert's own
   * pages and notifications are skipped then, and its feed names the rule
   * (#13248, #13529). Read from how it joined its episode, never from the
   * episode alone: one a person, an API key or a workflow put in such a
   * rule's episode was not grouped by the rule, and the server that made it
   * paged it (#13540). An alert in no episode was put in none.
   */
  private async readSuppressingGroupingRule(
    createdItem: Model,
  ): Promise<AlertGroupingRule | null> {
    if (!createdItem.alertEpisodeId) {
      return null;
    }

    return await AlertEpisodeMemberService.findSuppressingGroupingRule({
      projectId: createdItem.projectId!,
      alertId: createdItem.id!,
    });
  }

  /*
   * THE ALERT'S FOLLOW-UP JOB (RecordCreatedFollowUp, #12323), handed its
   * create's context.
   *
   * Normally the server that made the alert ran its first steps and handed
   * the rest over: the job runs the rest (followUpCreated) - first its
   * pages, when that server left them to the job: they failed there
   * (PagingLeftToJob, #13595). When that server stopped first, the job takes
   * over every step (takeOverCreated). Throws when the alert, or how it
   * joined its episode, cannot be read, so the job runs again later. One
   * that is gone needs nothing more.
   */
  @CaptureSpan()
  public async runCreatedFollowUpJob(data: {
    alertId: ObjectID;
    context: JSONObject;
    isTakeOver: boolean;
    steps: CreatedFollowUpSteps;
  }): Promise<void> {
    const createdItem: Model | null = await this.readCreatedAlertForFollowUp(
      data.alertId,
    );

    if (!createdItem) {
      logger.info(
        `Alert ${data.alertId.toString()} is gone, so its create's follow-up job has nothing left to do.`,
      );
      return;
    }

    /*
     * The job may run a while after the alert was made - behind a storm's
     * jobs, or once its server stopped. One resolved by then gets no
     * channel of its own: its resolve archived the channels it had, and one
     * opened now would stay open.
     */
    const opensChannels: boolean = !(await this.isAlertResolved({
      alertId: data.alertId,
    }));

    /*
     * Whether a grouping rule set to notify on the episode instead of each
     * alert grouped it before this run - where it was made, or in an earlier
     * run of this job - and skipped its own pages and notifications. Not
     * when it joined such a rule's episode another way: the server that
     * made it paged it then, and the job pages it too (#13540).
     */
    const suppressingGroupingRule: AlertGroupingRule | null =
      await this.readSuppressingGroupingRule(createdItem);

    if (data.isTakeOver) {
      await this.takeOverCreated({
        createdItem: createdItem,
        context: data.context,
        steps: data.steps,
        opensChannels: opensChannels,
        suppressingGroupingRule: suppressingGroupingRule,
      });
      return;
    }

    const context: AlertCreatedFollowUpContext =
      this.readCreatedFollowUpContext(data.context);
    const startingStage: StartingStage = context.startingStage;
    const steps: CreatedFollowUpSteps = data.steps;

    /*
     * Its pages, when the server that made it left them to the job: they
     * failed there (PagingLeftToJob, #13595). Run first, as a take-over runs
     * them, with what its on-call rules paged there, skipped as grouping
     * decided: only what has not run is paged, and only the entries its feed
     * lacks are written. A run of them that fails throws, and the job runs
     * again from them - but on its last attempt, when the rest goes on
     * without them (runLeft).
     */
    const pagingLeft: JSONObject | null = steps.getLeft(PAGING_STEP);

    if (pagingLeft) {
      await steps.runLeft(PAGING_STEP, async () => {
        await this.pageLeftOfCreate({
          createdItem: createdItem,
          startingStage: startingStage,
          pagingLeft: pagingLeft,
          suppression: suppressingGroupingRule
            ? {
                suppress: true,
                ruleName: suppressingGroupingRule.name || undefined,
              }
            : undefined,
        });
      });
    }

    await this.followUpCreated({
      createdItem: createdItem,
      startingStage: startingStage,
      feedStartsAt: context.feedStartsAt,
      steps: steps,
      opensChannels: opensChannels,
      suppressNotifications: Boolean(suppressingGroupingRule),
    });
  }

  /*
   * A new alert's paging step that failed where it was made, run with what
   * its on-call rules paged there (PagingLeftToJob): by its follow-up job,
   * or - without a job - again where it was made (PagingRetriedHere,
   * #13628). Only what has not run is paged, and only the entries its feed
   * lacks are written. Throws when it fails again.
   */
  private async pageLeftOfCreate(data: {
    createdItem: Model;
    startingStage: StartingStage;
    pagingLeft: JSONObject;
    suppression?:
      | { suppress: boolean; ruleName?: string | undefined }
      | undefined;
  }): Promise<void> {
    const onCallRulesPaging: OnCallRulesPaging = PagingLeftToJob.fromJSON(
      data.pagingLeft,
    );

    await OnCallPageTiming.runAsRecordIsCreated(
      { recordCreatedAt: data.createdItem.createdAt },
      (): Promise<void> => {
        return this.executeAlertOnCallDutyPoliciesAsync(
          data.createdItem,
          data.startingStage,
          onCallRulesPaging,
          data.suppression,
        );
      },
    );
  }

  /*
   * EVERY STEP OF A NEW ALERT, TAKEN OVER BY ITS FOLLOW-UP JOB (#12323): the
   * server that made it stopped before its first steps were done, and the
   * job's lease ran out.
   *
   * Its first steps run again, as they ran there, and each may have run
   * already. None repeats itself:
   *
   *   - its rules add no owner or label it has, and change nothing they
   *     changed already;
   *   - its first state is written only when it has none;
   *   - what the monitor that raised it handed over adds no owner or
   *     upstream cause it has (MonitorCreateAdditions, #12533), and is
   *     skipped when that server told the job it was in;
   *   - runbooks start only when no rule started one for it;
   *   - its on-call rules page what they paged where it was made, when
   *     that server told the job (OnCallRulesPagingOfCreate, #13626):
   *     worked out again, they would find the policies they added on the
   *     alert already, page one they held right away, and write their
   *     entry twice. They are worked out only when nothing was kept, and
   *     what they page is kept for a later run;
   *   - its on-call policies were claimed before any was paged, so only
   *     those that have not run for it are paged (OnCallPoliciesStart). A
   *     failed paging step is not done: it throws, and the job runs again
   *     from it. The entry that says a grouping rule skipped its pages is
   *     written unless its feed has it, as one that failed throws too
   *     (#13540) - and so is the one that says nobody was paged, for an
   *     alert created already acknowledged or resolved (#13554);
   *   - its incident rules leave an alert linked to an incident alone, and
   *     grouping one that has an episode. Whether the rule that grouped it
   *     skips the alert's own pages, and the rule's name its feed gives
   *     then, are read with the alert (#13529) - from how it joined its
   *     episode, which grouping alone names the rule of (#13540).
   *
   * Then the rest of its steps, as the job always runs them.
   */
  @CaptureSpan()
  public async takeOverCreated(data: {
    createdItem: Model;
    context: JSONObject;
    steps: CreatedFollowUpSteps;
    // False when it was resolved by the time the job ran: no channel then.
    opensChannels?: boolean | undefined;
    /*
     * The grouping rule that grouped it before this run and notifies on the
     * episode instead of each alert (readSuppressingGroupingRule): null when
     * none did, though a person, an API key or a workflow may have put it
     * in such a rule's episode (#13540).
     */
    suppressingGroupingRule: AlertGroupingRule | null;
  }): Promise<void> {
    const createdItem: Model = data.createdItem;
    const steps: CreatedFollowUpSteps = data.steps;
    const context: AlertCreatedFollowUpContext =
      this.readCreatedFollowUpContext(data.context);
    const startingStage: StartingStage = context.startingStage;
    const isOngoing: boolean = StartingStageUtil.isOngoing(startingStage);
    const logAttributes: LogAttributes = {
      projectId: createdItem.projectId?.toString(),
      alertId: createdItem.id?.toString(),
    } as LogAttributes;

    logger.warn(
      `Alert ${createdItem.id?.toString()}'s follow-up job is taking over its create's steps: the server that made it stopped before they were done.`,
      logAttributes,
    );

    await steps.run("privacy", async () => {
      try {
        await AlertPrivacyRuleEngineService.applyRulesToAlert(createdItem);
      } catch (error) {
        logger.error(
          `Apply alert privacy rules failed in AlertService.takeOverCreated: ${error}`,
          logAttributes,
        );
      }
    });

    await steps.run("first state", async () => {
      try {
        const states: PositiveNumber = await AlertStateTimelineService.countBy({
          query: { alertId: createdItem.id! },
          props: { isRoot: true },
        });

        if (states.toNumber() === 0) {
          await this.handleAlertStateChangeAsync(createdItem);
        }
      } catch (error) {
        logger.error(
          `Handle alert state change failed in AlertService.takeOverCreated: ${error}`,
          logAttributes,
        );
      }
    });

    /*
     * What the monitor that raised it handed over with its create, unless
     * the server that made it added that before it stopped
     * (addMonitorCreateAdditions told the job so).
     */
    await steps.run(MONITOR_ADDITIONS_STEP, async () => {
      if (!context.monitorCreateAdditions) {
        return;
      }

      await MonitorCreateAdditionsUtil.applyToAlert({
        projectId: createdItem.projectId!,
        alertId: createdItem.id!,
        additions: context.monitorCreateAdditions,
      });
    });

    await steps.run("owners", async () => {
      try {
        if (
          context.ownerUserIds.length > 0 ||
          context.ownerTeamIds.length > 0
        ) {
          await this.addOwners(
            createdItem.projectId!,
            createdItem.id!,
            context.ownerUserIds,
            context.ownerTeamIds,
            context.notifyOwners,
            { isRoot: true },
            true,
          );
        }
      } catch (error) {
        logger.error(
          `Add owners failed in AlertService.takeOverCreated: ${error}`,
          logAttributes,
        );
      }
    });

    await steps.run("owner rules", async () => {
      try {
        await AlertOwnerRuleEngineService.applyRulesToAlert(createdItem);
      } catch (error) {
        logger.error(
          `Apply alert owner rules failed in AlertService.takeOverCreated: ${error}`,
          logAttributes,
        );
      }
    });

    await steps.run("label rules", async () => {
      try {
        await AlertLabelRuleEngineService.applyRulesToAlert(createdItem);
      } catch (error) {
        logger.error(
          `Apply alert label rules failed in AlertService.takeOverCreated: ${error}`,
          logAttributes,
        );
      }
    });

    await steps.run("runbooks", async () => {
      // No runbook is started for an alert created resolved.
      if (!isOngoing) {
        return;
      }

      try {
        const started: PositiveNumber = await RunbookExecutionService.countBy({
          query: {
            alertId: createdItem.id!,
            triggerType: RunbookTriggerType.Rule,
          },
          props: { isRoot: true },
        });

        if (started.toNumber() === 0) {
          await RunbookRuleEngineService.applyRulesToAlert(createdItem);
        }
      } catch (error) {
        logger.error(
          `Apply runbook rules failed in AlertService.takeOverCreated: ${error}`,
          logAttributes,
        );
      }
    });

    /*
     * Grouped before this run - by the server that made it, which stopped
     * before its pages, or by an earlier run of this job - the alert gets no
     * answer from grouping now: the step below is done, or finds it in its
     * episode. What grouping kept says what it decided: the membership it
     * made names the rule it matched, so whether that rule notifies on the
     * episode instead of each alert, and its name for the feed entry that
     * says why the alert's pages were skipped, are read from it (#13529).
     * An alert a person, an API key or a workflow put in such a rule's
     * episode before grouping got to it was not grouped by the rule: grouping
     * finds it in its episode and skips nothing, where it was made as here
     * (#13540).
     */
    let suppressAlertNotifications: boolean = Boolean(
      data.suppressingGroupingRule,
    );
    let suppressedByRuleName: string | undefined =
      data.suppressingGroupingRule?.name || undefined;

    await steps.run("grouping", async () => {
      if (isOngoing) {
        try {
          const groupingResult: GroupingResult =
            await AlertGroupingEngineService.processAlert(createdItem, {
              mayOpenEpisode: StartingStageUtil.pagesOnCall(startingStage),
            });

          if (
            groupingResult.grouped &&
            groupingResult.suppressAlertNotifications
          ) {
            suppressAlertNotifications = true;
            suppressedByRuleName = groupingResult.matchedRuleName;
          }
        } catch (error) {
          logger.error(
            `Alert grouping failed in AlertService.takeOverCreated: ${error}`,
            logAttributes,
          );
        }
      }

      // Its owners are in and grouping has decided suppression.
      await this.releaseCreatedNotificationHeldForOwners({
        alert: createdItem,
        heldAt: createdItem.createdNotificationHeldAt,
        suppressNotification: suppressAlertNotifications,
      });
    });

    /*
     * Its on-call rules first, which say what it pages, then the pages, as
     * where it was made, in one step. Not caught: a paging step that fails
     * throws, and the job runs again from it, paging only what has not run.
     *
     * What the rules page is what they paged where it was made, when that
     * server got as far as them and told the job - or as an earlier run of
     * this job worked it out. Worked out again, they would find the policies
     * they added on the alert already: one they held until working hours, or
     * for OneUptime AI, would page right away, and their entries would be
     * written twice. So they are worked out only when nothing was kept, and
     * what they page is kept (OnCallRulesPagingOfCreate, #13626).
     */
    await steps.run(PAGING_STEP, async () => {
      const onCallRulesPaging: OnCallRulesPaging =
        await OnCallRulesPagingOfCreate.getForTakeOver({
          steps: steps,
          record: createdItem,
          workOut: async (): Promise<OnCallRulesPaging> => {
            try {
              return (
                (await AlertOnCallRuleEngineService.applyRulesToAlert(
                  createdItem,
                )) || getNoOnCallRulesPaging()
              );
            } catch (error) {
              logger.error(
                `Apply alert on-call rules failed in AlertService.takeOverCreated: ${error}`,
                logAttributes,
              );

              return getNoOnCallRulesPaging();
            }
          },
        });

      // Many records opening at once look like an outage (AiFirstResponder).
      if (createdItem.projectId && isOngoing) {
        await AiFirstResponder.onRecordCreated({
          projectId: createdItem.projectId,
        });
      }

      await OnCallPageTiming.runAsRecordIsCreated(
        { recordCreatedAt: createdItem.createdAt },
        (): Promise<void> => {
          return this.executeAlertOnCallDutyPoliciesAsync(
            createdItem,
            startingStage,
            onCallRulesPaging,
            suppressAlertNotifications
              ? {
                  suppress: true,
                  ruleName: suppressedByRuleName,
                }
              : undefined,
          );
        },
      );
    });

    await steps.run("incident rules", async () => {
      // None for an alert created resolved: it is over.
      if (!isOngoing) {
        return;
      }

      try {
        await AlertIncidentRuleEngineService.applyRulesToAlert(createdItem);
      } catch (error) {
        logger.error(
          `Apply alert incident rules failed in AlertService.takeOverCreated: ${error}`,
          logAttributes,
        );
      }
    });

    await this.followUpCreated({
      createdItem: createdItem,
      startingStage: startingStage,
      feedStartsAt: context.feedStartsAt,
      steps: steps,
      opensChannels: data.opensChannels,
      suppressNotifications: suppressAlertNotifications,
    });
  }

  // When the alert's feed starts, as onBeforeCreate handed it over.
  private getFeedStartsAt(onCreate: OnCreate<Model>): Date | undefined {
    const carryForward: Partial<AlertCreateCarryForward> | null =
      (onCreate.carryForward as Partial<AlertCreateCarryForward> | null) ||
      null;

    return carryForward?.feedStartsAt instanceof Date
      ? carryForward.feedStartsAt
      : undefined;
  }

  /*
   * Run before a new alert's incident rules are matched, in a project that
   * has one. The incident a rule declares takes the alert's owners
   * (IncidentAlertService.copyAlertOwnersToIncident), so this waits a moment
   * for the owners the alert's creator and any code that made it add once
   * the create returns. Those owners are nearly always in by now, because
   * the rules run after the alert's pages; the ones handed over with the
   * create - a monitor's criteria's, the network device's, an SLO rule's, a
   * network site's - are in already (#12533, #12642).
   * Waits OWNERS_WAITED_FOR_AT_MOST_MS at most, and never throws.
   */
  private async waitForOwnersAnIncidentTakes(data: {
    createBy: CreateBy<Model>;
    alert: Model;
  }): Promise<void> {
    const areIn: boolean = await CreatedNotificationHold.whenOwnersAreIn(
      data.createBy,
      [OwnersAddedBy.Create, OwnersAddedBy.Caller],
      AlertOnCallRulesOnOwnerChange.OWNERS_WAITED_FOR_AT_MOST_MS,
    );

    if (!areIn) {
      logger.warn(
        `Alert ${data.alert.id?.toString()}'s owners were not all in after ${AlertOnCallRulesOnOwnerChange.OWNERS_WAITED_FOR_AT_MOST_MS}\u00A0ms: its incident rules run without them, and an incident they declare from it now starts without them.`,
        {
          projectId: data.alert.projectId?.toString(),
          alertId: data.alert.id?.toString(),
        } as LogAttributes,
      );
    }
  }

  /*
   * Lets go of the owners' "Alert Created" notification an alert's create
   * held (CreatedNotificationHold says when): marks the alert not notified
   * and ends its hold, so the job tells its owners - every owner it has by
   * then. One write that matches only while the alert still holds the hold
   * that began at `heldAt`: one the job took once its hold ran out has had
   * its owners told already, and is never let go again. Without hooks, as
   * every notification marker of an alert is written: nothing they react
   * to changed. It never throws: a failure is logged, and the job takes the
   * alert once its hold has run out.
   */
  private async releaseCreatedNotificationHeldForOwners(data: {
    alert: Model;
    heldAt: Date | undefined;
    suppressNotification?: boolean | undefined;
  }): Promise<void> {
    // Without the hold's time the write could match an alert the job took.
    if (!data.heldAt) {
      return;
    }

    try {
      await this.compareAndSetColumnsByIdWithoutHooks({
        id: data.alert.id!,
        data: {
          isOwnerNotifiedOfAlertCreation: Boolean(data.suppressNotification),
          createdNotificationHeldAt: null as unknown as Date,
        },
        expectedData: {
          isOwnerNotifiedOfAlertCreation: true,
          createdNotificationHeldAt: data.heldAt,
        },
      });
    } catch (error) {
      logger.error(
        `Releasing the Alert Created notification held for the owners failed in AlertService.onCreateSuccess: ${error}. The owners are told once the hold has lasted ${CreatedNotificationHold.HELD_FOR_AT_MOST_MINUTES} minutes.`,
        {
          projectId: data.alert.projectId?.toString(),
          alertId: data.alert.id?.toString(),
        } as LogAttributes,
      );
    }
  }

  /*
   * The alerts whose owners' "Alert Created" notification is due, for the
   * job that sends it (AlertOwner:SendCreatedResourceEmail): read as
   * `select` says, with what takeCreatedNotification needs, each once.
   * Every alert let go - marked not notified - that was created long
   * enough ago for the owners a separate request adds right after the
   * create to be in too, and every alert whose hold nobody let go and
   * nobody will (CreatedNotificationHold.getDue).
   */
  @CaptureSpan()
  public async findCreatedNotificationsDue(data: {
    select: Select<Model>;
    now: Date;
  }): Promise<Array<Model>> {
    const select: Select<Model> = {
      ...data.select,
      isOwnerNotifiedOfAlertCreation: true,
      createdNotificationHeldAt: true,
    };

    const [letGoQuery, heldTooLongQuery]: [Query<Model>, Query<Model>] =
      this.getCreatedNotificationsDueQueries(data.now);

    const letGo: Array<Model> = await this.findAllBy({
      query: letGoQuery,
      select: select,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    const heldTooLong: Array<Model> = await this.findAllBy({
      query: heldTooLongQuery,
      select: select,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    return CreatedNotificationHold.oncePerRecord([...letGo, ...heldTooLong]);
  }

  /*
   * What findCreatedNotificationsDue reads, run at `now`: the alerts let go
   * long enough ago, and those held too long (CreatedNotificationHold
   * .getDue). Also what the owner notification jobs' dispatcher looks for,
   * to run AlertOwner:SendCreatedResourceEmail only when one is due (#12153).
   */
  public getCreatedNotificationsDueQueries(
    now: Date,
  ): [Query<Model>, Query<Model>] {
    const due: CreatedNotificationsDue = CreatedNotificationHold.getDue(now);

    return [
      {
        isOwnerNotifiedOfAlertCreation: false,
        createdAt: QueryHelper.lessThanEqualTo(due.createdBefore),
      },
      {
        createdNotificationHeldAt: QueryHelper.lessThanEqualTo(due.heldBefore),
      },
    ];
  }

  /*
   * Takes an alert findCreatedNotificationsDue read, for the job to tell its
   * owners that it was created: marks it notified and ends its hold, in one
   * write that matches only while the alert is still as it was read. True
   * when this call took it; false when it is no longer as read - another
   * run took it, or it was let go meanwhile, and the next run reads it
   * again. So an alert is taken once, and one the job took is never let go
   * after it: its owners are told once.
   */
  @CaptureSpan()
  public async takeCreatedNotification(alert: Model): Promise<boolean> {
    return await this.compareAndSetColumnsByIdWithoutHooks({
      id: alert.id!,
      data: {
        isOwnerNotifiedOfAlertCreation: true,
        createdNotificationHeldAt: null as unknown as Date,
      },
      expectedData: {
        isOwnerNotifiedOfAlertCreation:
          alert.isOwnerNotifiedOfAlertCreation === true,
        createdNotificationHeldAt: (alert.createdNotificationHeldAt ||
          null) as unknown as Date,
      },
    });
  }

  /*
   * Marks that the alert's on-call policies started (OnCallPoliciesStart,
   * #12323), in one write that sets onCallPoliciesStartedAt only while it is
   * empty: true when this call set it, false when an earlier run of the
   * alert's create steps had.
   */
  @CaptureSpan()
  public async claimOnCallPoliciesStart(alertId: ObjectID): Promise<boolean> {
    return await this.compareAndSetColumnsByIdWithoutHooks({
      id: alertId,
      data: {
        onCallPoliciesStartedAt: OneUptimeDate.getCurrentDate(),
      },
      expectedData: {
        onCallPoliciesStartedAt: null as unknown as Date,
      },
    });
  }

  /*
   * Whether the alert's feed says already that a grouping rule skipped its
   * pages: asked by a run of its paging that finds its on-call start
   * claimed by an earlier one, which may have stopped - or failed to write
   * the entry - between the two (#13540). Its own on-call entries are read,
   * by the entry's title. Throws on a failed read: the follow-up job runs
   * the step again.
   */
  private async hasNotificationsSuppressedFeedItem(
    alert: Model,
  ): Promise<boolean> {
    return Boolean(
      await AlertFeedService.findOneBy({
        query: {
          alertId: alert.id!,
          projectId: alert.projectId!,
          alertFeedEventType: AlertFeedEventType.OnCallPolicy,
          feedInfoInMarkdown: QueryHelper.search(
            NOTIFICATIONS_SUPPRESSED_FEED_TITLE,
          ),
        },
        select: {
          _id: true,
        },
        props: {
          isRoot: true,
        },
      }),
    );
  }

  /*
   * Creates the alert's own channels and adds its people to them. Hands back
   * who could not be added, for the channels to be told after "Alert
   * Created".
   */
  @CaptureSpan()
  private async handleAlertWorkspaceOperationsAsync(
    createdItem: Model,
  ): Promise<Array<ChannelMembersNotAdded>> {
    try {
      if (!createdItem.projectId || !createdItem.id) {
        throw new BadDataException(
          "projectId and id are required for workspace operations",
        );
      }

      // send message to workspaces - slack, teams, etc.
      const workspaceResult: WorkspaceChannelsCreated | null =
        await AlertWorkspaceMessages.createChannelsAndInviteUsersToChannels({
          projectId: createdItem.projectId,
          alertId: createdItem.id,
          alertNumber: createdItem.alertNumber!,
          ...(createdItem.alertNumberWithPrefix
            ? { alertNumberWithPrefix: createdItem.alertNumberWithPrefix }
            : {}),
          isPrivate: createdItem.isPrivate === true,
        });

      logger.debug("Alert created. Workspace result:", {
        projectId: createdItem.projectId?.toString(),
        alertId: createdItem.id?.toString(),
      } as LogAttributes);
      logger.debug(workspaceResult, {
        projectId: createdItem.projectId?.toString(),
        alertId: createdItem.id?.toString(),
      } as LogAttributes);

      /*
       * The new channels are on the record already: the rule service stores
       * them before it invites anybody, so whoever joins the alert while
       * they are set up is invited too (WorkspaceNotificationRuleService
       * .createChannelsAndInviteUsersToChannelsBasedOnRules).
       */
      return workspaceResult?.membersNotAdded || [];
    } catch (error) {
      logger.error(`Error in handleAlertWorkspaceOperationsAsync: ${error}`, {
        projectId: createdItem.projectId?.toString(),
        alertId: createdItem.id?.toString(),
      } as LogAttributes);
      throw error;
    }
  }

  /*
   * The alert's "Alert Created" entry, posted to its Slack, Microsoft Teams
   * and Mattermost channels as the message that announces it - ahead of the
   * messages its create held back until it (WorkspaceCreatedMessageFirst).
   * Filed at `postedAt` when given - when the alert's feed starts - so it is
   * the first line of the feed whenever it is written. Posted to none when
   * `suppressWorkspaceNotification` says a grouping rule set to notify on
   * the episode instead of each alert grouped it (followUpCreated): not
   * whenever its episode's rule is set so, as a person, an API key or a
   * workflow may have put it there (#13540).
   */
  @CaptureSpan()
  private async createAlertFeedAsync(
    alertId: ObjectID,
    postedAt?: Date | undefined,
    suppressWorkspaceNotification?: boolean | undefined,
  ): Promise<void> {
    try {
      // Get alert data for feed creation
      const alert: Model | null = await this.findOneById({
        id: alertId,
        select: {
          projectId: true,
          alertNumber: true,
          alertNumberWithPrefix: true,
          title: true,
          description: true,
          alertSeverity: {
            name: true,
          },
          rootCause: true,
          createdByUserId: true,
          createdByUser: {
            _id: true,
            name: true,
            email: true,
          },
          remediationNotes: true,
          currentAlertState: {
            name: true,
          },
          labels: {
            name: true,
          },
        },
        props: {
          isRoot: true,
        },
      });

      if (!alert) {
        throw new BadDataException("Alert not found");
      }

      const createdByUserId: ObjectID | undefined | null =
        alert.createdByUserId || alert.createdByUser?.id;

      /*
       * The title is plain text, and often not typed by a person at all: a
       * monitor fills it in from what it watched - the subject and sender of
       * an incoming email, a field of an incoming request, a response body.
       * It is placed into Markdown that the dashboard renders without its
       * safe mode and that is posted to Slack and Teams, so it is escaped as
       * MarkdownEscape says a title must be (as the incident's "Incident
       * Created" item escapes its title): "[Reset your password](...)"
       * arrives as those characters, "![](https://tracker...)" is not
       * fetched and "<!here>" or "<@U123>" mentions nobody, while "Site 03 -
       * payments (EU)" reads unchanged. The state and severity names are
       * plain text too. The description stays Markdown: that is what it is
       * written in.
       *
       * The description, the root cause and the remediation notes count
       * only when they say something, as for the incident's item: one of
       * nothing but spaces and line breaks left a heading with nothing under
       * it ("Root Cause:") in the feed, Slack and Teams.
       */
      let feedInfoInMarkdown: string =
        mdText`#### 🚨 Alert ${alert.alertNumberWithPrefix || "#" + alert.alertNumber?.toString()} Created:
           
**${alert.title || "No title provided."}**:
     
${FeedMarkdown.asMarkdown(alert.description?.trim() ? alert.description : "No description provided.")}
     
`.toString();

      if (alert.currentAlertState?.name) {
        feedInfoInMarkdown += mdText`🔴 **Alert State**: ${alert.currentAlertState.name} \n\n`;
      }

      if (alert.alertSeverity?.name) {
        feedInfoInMarkdown += mdText`⚠️ **Severity**: ${alert.alertSeverity.name} \n\n`;
      }

      /*
       * Everything the alert's Affected Resources card lists: its monitor,
       * the hosts, clusters and services it is attached to, then its SLOs. A
       * burn-rate alert has no monitor, so its SLO is the only resource there
       * is to name - and the feed's only way back to the objective that
       * raised it.
       */
      const resources: Array<LinkedAffectedResource> =
        await LinkedAffectedResources.readForAlert({
          service: this,
          projectId: alert.projectId!,
          alertId: alert.id!,
        });

      if (resources.length > 0) {
        feedInfoInMarkdown += `🌎 **Resources Affected**:\n`;

        for (const resourceLine of LinkedAffectedResources.getMarkdownLines({
          dashboardUrl: await DatabaseConfig.getDashboardUrl(),
          projectId: alert.projectId!,
          resources: resources,
        })) {
          feedInfoInMarkdown += mdText`${resourceLine}\n`;
        }

        feedInfoInMarkdown += `\n\n`;
      }

      if (alert.rootCause?.trim()) {
        feedInfoInMarkdown += mdText`\n
📄 **Root Cause**:
     
${FeedMarkdown.asMarkdown(alert.rootCause || "No root cause provided.")}
     
`;
      }

      if (alert.remediationNotes?.trim()) {
        feedInfoInMarkdown += mdText`\n 
🎯 **Remediation Notes**:
     
${FeedMarkdown.asMarkdown(alert.remediationNotes || "No remediation notes provided.")}
     
     
     `;
      }

      const shouldSuppressWorkspaceNotification: boolean =
        suppressWorkspaceNotification === true;

      /*
       * Who owns it, in its channels only (#13787): read once, for the
       * card's line and for what it says (createdCardFacts), so "Added
       * team Platform to the Alert as the owner" is not posted right under
       * a card that says it.
       */
      const card: WorkspaceCreatedCard | null =
        shouldSuppressWorkspaceNotification
          ? null
          : await WorkspaceCreatedCardLines.read({
              projectId: alert.projectId!,
              recordType: WorkspaceLiveMessageAnnouncementRecordType.Alert,
              recordId: alert.id!,
            });

      const alertCreateMessageBlocks: Array<MessageBlocksByWorkspaceType> =
        shouldSuppressWorkspaceNotification
          ? []
          : await AlertWorkspaceMessages.getAlertCreateMessageBlocks({
              alertId: alert.id!,
              projectId: alert.projectId!,
              card: card,
            });

      await AlertFeedService.createAlertFeedItem({
        alertId: alert.id!,
        projectId: alert.projectId!,
        alertFeedEventType: AlertFeedEventType.AlertCreated,
        displayColor: Red500,
        feedInfoInMarkdown: feedInfoInMarkdown,
        userId: createdByUserId || undefined,
        ...(postedAt ? { postedAt: postedAt } : {}),
        ...(shouldSuppressWorkspaceNotification
          ? {}
          : {
              workspaceNotification: {
                appendMessageBlocks: alertCreateMessageBlocks,
                sendWorkspaceNotification: true,
                announcesRecord: true,
                keepPostsAs: WorkspaceLiveMessageKey.forRecordAnnouncement(
                  WorkspaceLiveMessageAnnouncementRecordType.Alert,
                  alert.id!,
                ),
                createdCardFacts: card?.facts || [],
              },
            }),
      });
    } catch (error) {
      logger.error(`Error in createAlertFeedAsync: ${error}`, {
        alertId: alertId?.toString(),
      } as LogAttributes);
      throw error;
    }
  }

  @CaptureSpan()
  private async handleAlertStateChangeAsync(createdItem: Model): Promise<void> {
    try {
      if (!createdItem.projectId || !createdItem.id) {
        throw new BadDataException(
          "projectId and id are required for state change",
        );
      }

      await this.changeAlertState({
        projectId: createdItem.projectId,
        alertId: createdItem.id,
        alertStateId: createdItem.currentAlertStateId!,
        notifyOwners: false,
        rootCause: createdItem.rootCause,
        stateChangeLog: createdItem.createdStateLog,
        props: {
          isRoot: true,
        },
      });
    } catch (error) {
      logger.error(`Error in handleAlertStateChangeAsync: ${error}`, {
        projectId: createdItem.projectId?.toString(),
        alertId: createdItem.id?.toString(),
      } as LogAttributes);
      throw error;
    }
  }

  /*
   * Runs the alert's on-call policies - the ones its create named and the
   * ones its on-call rules added - when it starts open. Created already
   * acknowledged or resolved, somebody is on it or it is over: none of them
   * runs, and its feed says so instead, naming them (OnCallNotRunOnCreate).
   *
   * A policy one of its on-call rules holds until working hours
   * (`pagingHolds`, by policy id) runs held: it waits, paging nobody, until
   * they begin (OnCallDutyPolicyRunWait). Every other policy pages now.
   *
   * The start is claimed before anything is paged (OnCallPoliciesStart,
   * #12323): a later run of the alert's create steps - the follow-up job
   * taking over from a server that stopped - pages only the policies that
   * have not run for it.
   */
  @CaptureSpan()
  private async executeAlertOnCallDutyPoliciesAsync(
    createdItem: Model,
    startingStage: StartingStage,
    paging: OnCallRulesPaging = getNoOnCallRulesPaging(),
    suppression?: {
      suppress: boolean;
      ruleName?: string | undefined;
    },
  ): Promise<void> {
    const pagingHolds: Map<string, OnCallRulePagingHold> = paging.holds;

    try {
      const responderPolicies: Array<OnCallDutyPolicy> =
        createdItem.onCallDutyPolicies || [];

      if (
        responderPolicies.length === 0 &&
        paging.observerPolicyIds.length === 0
      ) {
        return;
      }

      const started: OnCallPoliciesStarted = await OnCallPoliciesStart.claim({
        claim: (): Promise<boolean> => {
          return this.claimOnCallPoliciesStart(createdItem.id!);
        },
        record: { triggeredByAlertId: createdItem.id! },
        logAttributes: {
          projectId: createdItem.projectId?.toString(),
          alertId: createdItem.id?.toString(),
        },
      });

      if (!StartingStageUtil.pagesOnCall(startingStage)) {
        const notRunRecord: OnCallNotRunRecord = { alertId: createdItem.id! };

        /*
         * Its feed says so, once (#13554). The start is claimed before the
         * line is written, so a run that finds it claimed comes after one
         * that may have stopped - or failed to write the line - in
         * between: it writes the line unless the feed has it. A write that
         * fails throws, and the follow-up job runs this step again.
         */
        if (
          !started.startedBefore ||
          !(await OnCallNotRunOnCreate.hasFeedItem({
            record: notRunRecord,
            projectId: createdItem.projectId!,
          }))
        ) {
          await OnCallNotRunOnCreate.createFeedItem({
            record: notRunRecord,
            projectId: createdItem.projectId!,
            stage: startingStage,
            policies: [
              ...responderPolicies,
              ...OnCallObserverPaging.toPolicies(paging.observerPolicyIds),
            ],
          });
        }
        return;
      }

      if (suppression?.suppress) {
        /*
         * Its feed says why nobody was paged, once (#13540). The start is
         * claimed before the entry is written, so a run that finds it
         * claimed comes after one that may have stopped - or failed to
         * write the entry - in between: it writes the entry unless the feed
         * has it. A write that fails throws, and the follow-up job runs this
         * step again.
         */
        if (
          !started.startedBefore ||
          !(await this.hasNotificationsSuppressedFeedItem(createdItem))
        ) {
          const ruleLabel: string =
            suppression.ruleName || "Alert Grouping Rule";
          await AlertFeedService.createAlertFeedItem({
            alertId: createdItem.id!,
            projectId: createdItem.projectId!,
            alertFeedEventType: AlertFeedEventType.OnCallPolicy,
            displayColor: Gray500,
            feedInfoInMarkdown:
              mdText`🔕 **${NOTIFICATIONS_SUPPRESSED_FEED_TITLE}** — On-call paging and individual alert notifications were skipped because grouping rule **${ruleLabel}** grouped this alert into an episode.`.toString(),
            throwIfNotWritten: true,
          });
        }
        return;
      }

      if (
        createdItem.onCallDutyPolicies?.length &&
        createdItem.onCallDutyPolicies?.length > 0
      ) {
        /*
         * Not the ones an earlier start of this record already ran
         * (OnCallPoliciesStart); the results below line up with these ids.
         */
        const policyIds: Array<ObjectID> = createdItem.onCallDutyPolicies
          .filter((policy: OnCallDutyPolicy): boolean => {
            return !OnCallPoliciesStart.hasRun(
              started,
              policy["_id"] as string,
            );
          })
          .map((policy: OnCallDutyPolicy): ObjectID => {
            return new ObjectID(policy["_id"] as string);
          });

        // Execute all on-call policies in parallel
        const policyPromises: Promise<void>[] = policyIds.map(
          (policyId: ObjectID) => {
            const hold: OnCallRulePagingHold | undefined = pagingHolds?.get(
              policyId.toString(),
            );

            return OnCallDutyPolicyService.executePolicy(policyId, {
              triggeredByAlertId: createdItem.id!,
              userNotificationEventType: UserNotificationEventType.AlertCreated,
              ...(hold
                ? {
                    pagingStartsAt: hold.pagingStartsAt,
                    waitingStatusMessage: hold.waitingStatusMessage,
                    isAiHold: hold.isAiHold,
                  }
                : {}),
            });
          },
        );

        /*
         * A start that failed wrote no run, so its policy paged nobody:
         * logged with the alert and the policy, and counted, rather than
         * lost without a trace (OnCallPolicyStartFailures).
         */
        OnCallPolicyStartFailures.reportSettled({
          projectId: createdItem.projectId,
          record: { triggeredByAlertId: createdItem.id! },
          policyIds: policyIds,
          results: await Promise.allSettled(policyPromises),
        });
      }

      // Then those paged as observers, kept informed. Never throws.
      await OnCallObserverPaging.pagePolicies({
        projectId: createdItem.projectId!,
        policyIds: paging.observerPolicyIds.filter(
          (policyId: string): boolean => {
            return !OnCallPoliciesStart.hasRun(started, policyId);
          },
        ),
        holds: pagingHolds,
        record: {
          triggeredByAlertId: createdItem.id!,
          userNotificationEventType: UserNotificationEventType.AlertCreated,
        },
      });
    } catch (error) {
      logger.error(`Error in executeAlertOnCallDutyPoliciesAsync: ${error}`, {
        projectId: createdItem.projectId?.toString(),
        alertId: createdItem.id?.toString(),
      } as LogAttributes);
      throw error;
    }
  }

  @CaptureSpan()
  public async getWorkspaceChannelForAlert(data: {
    alertId: ObjectID;
    workspaceType?: WorkspaceType | null;
  }): Promise<Array<NotificationRuleWorkspaceChannel>> {
    const alert: Model | null = await this.findOneById({
      id: data.alertId,
      select: {
        postUpdatesToWorkspaceChannels: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!alert) {
      throw new BadDataException("Alert not found.");
    }

    return (alert.postUpdatesToWorkspaceChannels || []).filter(
      (channel: NotificationRuleWorkspaceChannel) => {
        if (!data.workspaceType) {
          return true;
        }

        return channel.workspaceType === data.workspaceType;
      },
    );
  }

  @CaptureSpan()
  public async getAlertIdentifiedDate(alertId: ObjectID): Promise<Date> {
    const timeline: AlertStateTimeline | null =
      await AlertStateTimelineService.findOneBy({
        query: {
          alertId: alertId,
        },
        select: {
          startsAt: true,
        },
        sort: {
          startsAt: SortOrder.Ascending,
        },
        props: {
          isRoot: true,
        },
      });

    if (timeline && timeline.startsAt) {
      return timeline.startsAt;
    }

    /*
     * The identified-state timeline is created asynchronously after the alert
     * is committed (see onCreateSuccess), so it may not exist yet, or may be
     * missing entirely if that step failed. Fall back to the alert's creation
     * date instead of throwing, otherwise the owner-notification cron fails
     * permanently for this alert and retries every minute forever.
     */
    const alert: Model | null = await this.findOneById({
      id: alertId,
      select: {
        createdAt: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (alert && alert.createdAt) {
      return alert.createdAt;
    }

    throw new BadDataException("Alert identified date not found.");
  }

  @CaptureSpan()
  public async findOwners(alertId: ObjectID): Promise<Array<User>> {
    if (!alertId) {
      throw new BadDataException("alertId is required");
    }

    const ownerUsers: Array<AlertOwnerUser> =
      await AlertOwnerUserService.findBy({
        query: {
          alertId: alertId,
        },
        select: {
          _id: true,
          projectId: true,
          user: {
            _id: true,
            email: true,
            name: true,
            timezone: true,
            clockFormat: true,
          },
        },
        props: {
          isRoot: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
      });

    const ownerTeams: Array<AlertOwnerTeam> =
      await AlertOwnerTeamService.findBy({
        query: {
          alertId: alertId,
        },
        select: {
          _id: true,
          projectId: true,
          teamId: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });

    const users: Array<User> =
      ownerUsers.map((ownerUser: AlertOwnerUser) => {
        return ownerUser.user!;
      }) || [];

    if (ownerTeams.length > 0) {
      const teamIds: Array<ObjectID> =
        ownerTeams.map((ownerTeam: AlertOwnerTeam) => {
          return ownerTeam.teamId!;
        }) || [];

      const teamUsers: Array<User> =
        await TeamMemberService.getUsersInTeams(teamIds);

      for (const teamUser of teamUsers) {
        //check if the user is already added.
        const isUserAlreadyAdded: User | undefined = users.find(
          (user: User) => {
            return user.id!.toString() === teamUser.id!.toString();
          },
        );

        if (!isUserAlreadyAdded) {
          users.push(teamUser);
        }
      }
    }

    const projectId: ObjectID | undefined =
      ownerUsers[0]?.projectId || ownerTeams[0]?.projectId;

    if (!projectId) {
      return [];
    }

    // Owners who left the project are not notified, nor listed as notified.
    return await TeamMemberService.filterUsersToProjectMembers({
      projectId: projectId,
      users: users,
    });
  }

  @CaptureSpan()
  public async addOwners(
    projectId: ObjectID,
    alertId: ObjectID,
    userIds: Array<ObjectID>,
    teamIds: Array<ObjectID>,
    notifyOwners: boolean,
    props: DatabaseCommonInteractionProps,
    /*
     * True for the owners picked in the form that created the resource:
     * written for its creator when their own permissions do not reach the
     * new resource (OwnerRuleAssignment.createOwner).
     */
    onCreatorsBehalf: boolean = false,
  ): Promise<OwnersAdded> {
    /*
     * Owners already on the alert are skipped, not added a second time.
     * Resolves to the owners added, and the ones skipped and why (#9933).
     */
    return await OwnerRuleAssignment.addOwners({
      ownerUserService: AlertOwnerUserService,
      ownerTeamService: AlertOwnerTeamService,
      resourceIdColumn: "alertId",
      resourceId: alertId,
      projectId: projectId,
      userIds: userIds,
      teamIds: teamIds,
      isOwnerNotified: !notifyOwners,
      props: props,
      onCreatorsBehalf: onCreatorsBehalf,
    });
  }

  @CaptureSpan()
  public async getAlertLinkInDashboard(
    projectId: ObjectID,
    alertId: ObjectID,
  ): Promise<URL> {
    const dashboardUrl: URL = await DatabaseConfig.getDashboardUrl();

    return URL.fromString(dashboardUrl.toString()).addRoute(
      `/${projectId.toString()}/alerts/${alertId.toString()}`,
    );
  }

  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: ObjectID[],
  ): Promise<OnUpdate<Model>> {
    /*
     * A new title or severity, in the topic of the alert's channels
     * (WorkspaceChannelTopic, #13788). Never throws.
     */
    WorkspaceChannelTopic.refreshAfterUpdate({
      recordType: WorkspaceLiveMessageAnnouncementRecordType.Alert,
      recordIds: updatedItemIds,
      written: onUpdate.updateBy.data as unknown as Record<string, unknown>,
      severityKeys: ["alertSeverityId", "alertSeverity"],
    });

    CustomFieldMappingService.restampAfterMultiRowUpdate({
      definitionModelType: AlertCustomField,
      updateBy: onUpdate.updateBy,
      updatedItemIds: updatedItemIds,
    });

    /*
     * Correcting a timestamp is the whole point of making these fields
     * editable, so the numbers derived from them have to move. Without this
     * the metric refresh fires only from the state-timeline hooks, and a
     * corrected impactStartedAt leaves every derived value stale for good.
     */
    const anchorTimestampChanged: boolean = ["impactStartedAt"].some(
      (key: string) => {
        return Object.prototype.hasOwnProperty.call(
          onUpdate.updateBy.data,
          key,
        );
      },
    );

    /*
     * A state written - a reopen among them - or a monitor set can make an
     * alert a monitor's criteria raised open for that monitor again: what
     * that monitor knew of its open alerts no longer counts, so its next
     * result reads them (MonitorOpenRecords; a guard holds every other write
     * of these out: MonitorOpenRecordsWrites.test.ts).
     */
    if (
      [...ALERT_STATE_KEYS, ...ALERT_MONITOR_KEYS].some((key: string) => {
        return Object.prototype.hasOwnProperty.call(
          onUpdate.updateBy.data,
          key,
        );
      })
    ) {
      await MonitorOpenRecords.forgetMonitorsOfAlerts(updatedItemIds);

      /*
       * A data check whose monitor raised one of them is failing while it is
       * open, and passing once it resolves: kept on the check, so Checks
       * lists the failing ones first (DataCheckHealthSync, #6554). One
       * indexed read for an alert of any other monitor; never awaited, and
       * never a reason the state change fails.
       */
      DataCheckHealthSync.refreshForAlerts(updatedItemIds).catch(
        (error: unknown) => {
          logger.error(error);
        },
      );
    }

    // Only the alerts whose monitor this update actually set, moved or cleared.
    const monitorChanges: Dictionary<AlertMonitorChange> =
      (onUpdate.carryForward as AlertUpdateCarryForward | null | undefined)
        ?.monitorChanges || {};

    // What each alert held before the write, when the update writes a severity.
    const severityIdsBeforeUpdate: Dictionary<string | null> =
      (onUpdate.carryForward as AlertUpdateCarryForward | null | undefined)
        ?.severityIdsBeforeUpdate || {};

    /*
     * The title, root cause, description, remediation notes, labels and Send
     * reminders switch each alert held before the write, for those the
     * update writes.
     */
    const valuesBeforeUpdate: Dictionary<EventValuesBeforeUpdate> =
      (onUpdate.carryForward as AlertUpdateCarryForward | null | undefined)
        ?.valuesBeforeUpdate || {};

    const customFieldsBeforeUpdate: Dictionary<JSONObject | null> =
      (onUpdate.carryForward as AlertUpdateCarryForward | null | undefined)
        ?.customFieldsBeforeUpdate || {};

    // The custom fields the update stores: the same bag for every alert.
    const writtenCustomFields: unknown = (
      onUpdate.updateBy.data as unknown as Record<string, unknown>
    )["customFields"];

    for (const itemId of updatedItemIds) {
      /*
       * Every alert metric and measurement point is stamped with the alert's
       * monitor id and name, so an alert whose monitor moved is stamped
       * again.
       */
      if (!anchorTimestampChanged && !monitorChanges[itemId.toString()]) {
        continue;
      }

      /*
       * Side by side, not one in the other's failure handler: the
       * measurement values hang off the same anchors and carry the same
       * monitor, so they are recomputed whether or not the refresh works.
       * Neither is awaited; a derived number must not fail the edit.
       */
      this.refreshAlertMetrics({ alertId: itemId }).catch((err: Error) => {
        logger.error(err);
      });

      AlertMeasurementValueService.recomputeForAlert({
        alertId: itemId,
      }).catch((err: Error) => {
        logger.error(err);
      });
    }

    /*
     * The state the update wrote, under either of its names: onBeforeUpdate
     * refused two that disagree, so this reads one value.
     */
    const updatedAlertStateId: ObjectID | null = RelationIdUtil.readConsistent(
      onUpdate.updateBy.data as unknown as Record<string, unknown>,
      ALERT_STATE_KEYS,
      "Alert State",
    );

    /*
     * The severity the update wrote, under either of its names: the
     * dashboard's forms send the relation, the API, Terraform, workflows and
     * the AI tools the ID column, and onBeforeUpdate refused two that
     * disagree. Its feed entry and reminder refresh run for each alert whose
     * severity this changed - compared with the severity it held before the
     * write (recordStoredValuesBeforeUpdate) - so writing back the severity an
     * alert holds runs neither.
     */
    const writtenAlertSeverityId: ObjectID | null =
      RelationIdUtil.readConsistent(
        onUpdate.updateBy.data as unknown as Record<string, unknown>,
        ALERT_SEVERITY_KEYS,
        "Alert Severity",
      );

    if (updatedAlertStateId && onUpdate.updateBy.props.tenantId) {
      for (const itemId of updatedItemIds) {
        await this.changeAlertState({
          projectId: onUpdate.updateBy.props.tenantId as ObjectID,
          alertId: itemId,
          alertStateId: updatedAlertStateId,
          notifyOwners: true,
          rootCause: STATE_CHANGED_WITH_ALERT,
          stateChangeLog: undefined,
          props: {
            isRoot: true,
          },
        });
      }
    }

    if (updatedItemIds.length > 0) {
      const monitorsById: Dictionary<Monitor> =
        await this.getMonitorsForFeed(monitorChanges);

      /*
       * Whether the update links the alerts to a cluster, a host or a
       * monitor (REMEDIATION_LINK_COLUMNS): OneUptime AI may then try a fix
       * again (onSubjectUpdated, below), even when nothing else changed.
       */
      const writesRemediationLinks: boolean = doesWriteRemediationLinks(
        onUpdate.updateBy.data,
      );

      for (const alertId of updatedItemIds) {
        let shouldAddAlertFeed: boolean = false;
        /*
         * Which updates the entry is, for the rules that choose theirs
         * (NotificationRuleUpdates): a severity change, and any other edit.
         */
        const updateKinds: Array<NotificationRuleUpdateKind> = [];

        /*
         * An alert the read before the write did not see has no entry, and
         * counts as changed (ReferenceChange), so a real change is never
         * missed.
         */
        const isSeverityChanged: boolean = ReferenceChange.isChanged({
          writtenId: writtenAlertSeverityId,
          idBeforeUpdate: severityIdsBeforeUpdate[alertId.toString()],
        });

        /*
         * What the update changed of the title, root cause, description,
         * remediation notes, labels and Send reminders switch, against what
         * the alert held before the write (recordStoredValuesBeforeUpdate).
         * An alert the read did not see counts as changed.
         */
        const fieldChanges: EventFieldSet = EventFieldChange.getChanges({
          written: onUpdate.updateBy.data as unknown as Record<string, unknown>,
          valuesBeforeUpdate: valuesBeforeUpdate[alertId.toString()],
        });

        const monitorChange: AlertMonitorChange | undefined =
          monitorChanges[alertId.toString()];

        /*
         * The custom field values the alert held before the update, when the
         * update wrote them and the read before it saw this alert: what its
         * feed item compares the bag the update stored with.
         */
        const customFieldsBefore: JSONObject | null | undefined =
          writtenCustomFields !== undefined &&
          Object.prototype.hasOwnProperty.call(
            customFieldsBeforeUpdate,
            alertId.toString(),
          )
            ? customFieldsBeforeUpdate[alertId.toString()]
            : undefined;

        /*
         * Nothing below follows from this update for this alert: it changed
         * no text, label or reminders switch, no severity, no monitor and no
         * custom field, and linked it to nothing OneUptime AI can fix - it
         * wrote the alert's state, say, which the alert's own timeline
         * records. No feed entry, no reminder, investigation or on-call rule
         * to match again and no fix to try again, so the alert is not read
         * for one. Every state change comes here (StateChangeFollowOn), and
         * a bulk Resolve of thousands of alerts used to read each one again
         * for nothing.
         */
        if (
          !isSeverityChanged &&
          !monitorChange &&
          !writesRemediationLinks &&
          !EventFieldChange.isAnySet(fieldChanges) &&
          (customFieldsBefore === undefined ||
            CustomFieldFeedChange.getChanges({
              written: writtenCustomFields,
              before: customFieldsBefore,
              definitions: [],
            }).length === 0)
        ) {
          continue;
        }

        const alert: Model | null = await this.findOneById({
          id: alertId,
          select: {
            projectId: true,
            alertNumber: true,
            alertNumberWithPrefix: true,
          },
          props: {
            isRoot: true,
          },
        });

        const projectId: ObjectID = alert!.projectId!;
        const alertNumber: number = alert!.alertNumber!;
        const alertNumberWithPrefix: string | undefined =
          alert!.alertNumberWithPrefix || undefined;

        /*
         * Linked to what it is about - a cluster, a host, its monitor -
         * after auto-remediation found nothing it could fix on it because
         * it was linked to nothing (#5293): OneUptime AI tries again, when
         * the engine finds it may (onSubjectUpdated). Not awaited: an edit
         * never waits for a fix to start.
         */
        AutoRemediationRuleEngineService.onSubjectUpdated({
          projectId: projectId,
          alertId: alertId,
          written: onUpdate.updateBy.data,
        }).catch((relinkError: unknown) => {
          logger.error(
            `Trying auto-remediation again failed in AlertService.onUpdateSuccess: ${relinkError}`,
            {
              projectId: projectId?.toString(),
              alertId: alertId?.toString(),
            } as LogAttributes,
          );
        });

        const createdByUserId: ObjectID | undefined | null =
          onUpdate.updateBy.props.userId;

        const alertMarkdownLink: MarkdownText = mdText`[Alert ${alertNumberWithPrefix || "#" + alertNumber}](${(await this.getAlertLinkInDashboard(projectId!, alertId!)).toString()})`;

        /*
         * Written to follow the name of whoever made the change, which its
         * message opens with: "Valeria Mustafaeva updated Alert ALR-12."
         * Read after a name, "Alert ALR-12 was updated." became "Valeria
         * Mustafaeva Alert ALR-12 was updated." A change nobody made by
         * hand still reads "Alert ALR-12 was updated."
         */
        let feedInfoInMarkdown: string = (
          FeedWorkspaceNotificationUtil.hasAuthor({ userId: createdByUserId })
            ? mdText`✏️ Updated ${alertMarkdownLink}.`
            : mdText`**${alertMarkdownLink} was updated.**`
        ).toString();

        /*
         * A line for each of the title, root cause, description, remediation
         * notes and labels the update really changed: writing back what the
         * alert holds - every save of a card sends its fields - adds none.
         */
        const fieldsMarkdown: MarkdownText =
          await EventFieldChange.getFeedMarkdown({
            written: onUpdate.updateBy.data as unknown as Record<
              string,
              unknown
            >,
            changes: fieldChanges,
            projectId: projectId,
            recordName: "Alert",
          });

        if (!fieldsMarkdown.isEmpty()) {
          feedInfoInMarkdown += fieldsMarkdown.toString();
          shouldAddAlertFeed = true;
          updateKinds.push(NotificationRuleUpdateKind.Edits);
        }

        /*
         * The custom fields whose value the update really changed - set
         * from the Custom Fields card, a workflow or the API - each with
         * its new value, so the feed and the alert's channels hear of it,
         * as an incident's do (issue #7937). Writing back the bag the alert
         * holds adds none. A box of its own on a rule's Updates step: an
         * edit of the custom fields alone is CustomFields, and one that
         * changed the title with them is an edit too.
         */
        const customFieldsMarkdown: MarkdownText =
          await this.getCustomFieldsFeedMarkdown({
            projectId: projectId,
            written: writtenCustomFields,
            before: customFieldsBefore,
          });

        if (!customFieldsMarkdown.isEmpty()) {
          feedInfoInMarkdown += customFieldsMarkdown.toString();
          shouldAddAlertFeed = true;
          updateKinds.push(NotificationRuleUpdateKind.CustomFields);
        }

        if (isSeverityChanged && writtenAlertSeverityId) {
          const alertSeverity: AlertSeverity | null =
            await AlertSeverityService.findOneBy({
              query: {
                _id: writtenAlertSeverityId,
              },
              select: {
                name: true,
              },
              props: {
                isRoot: true,
              },
            });

          if (alertSeverity) {
            feedInfoInMarkdown += mdText`\n\n**⚠️ Alert Severity**:
${alertSeverity.name}
`;

            shouldAddAlertFeed = true;
            updateKinds.push(NotificationRuleUpdateKind.SeverityChanges);
          }
        }

        if (monitorChange) {
          feedInfoInMarkdown += await this.getMonitorChangeFeedMarkdown({
            projectId: projectId,
            monitorChange: monitorChange,
            monitorsById: monitorsById,
          });

          shouldAddAlertFeed = true;
          updateKinds.push(NotificationRuleUpdateKind.Edits);
        }

        /*
         * The reminder rule is matched on the severity and the labels, and
         * reminders can be switched on or off. One refresh covers whatever
         * of those the update changed - clearing the labels included - and
         * none runs when it changed none of them: each refresh restarts the
         * interval, so writing back the labels the alert has must not.
         */
        if (
          isSeverityChanged ||
          fieldChanges.labels ||
          fieldChanges.enableReminders
        ) {
          try {
            await this.refreshReminderSchedule({
              alertId: alertId,
              projectId: projectId,
            });
          } catch (reminderError) {
            logger.error(
              `Reminder rescheduling failed in AlertService.onUpdateSuccess: ${reminderError}`,
              {
                projectId: projectId?.toString(),
                alertId: alertId?.toString(),
              } as LogAttributes,
            );
          }
        }

        /*
         * While an investigation rule makes OneUptime AI wait before it
         * investigates the alert (issue #5074), the wait follows what the
         * rules read: its severity, labels, monitor, title and description.
         * A severity raised to one whose rule waits less starts the
         * investigation sooner. Never throws, and reads nothing more when
         * the update changed none of them.
         */
        if (
          isSeverityChanged ||
          fieldChanges.labels ||
          fieldChanges.textColumns.includes("title") ||
          fieldChanges.textColumns.includes("description") ||
          monitorChange
        ) {
          await InvestigationRuleWait.onSubjectChanged({
            lane: "Alert",
            projectId: projectId,
            subjectId: alertId,
          });
        }

        if (shouldAddAlertFeed) {
          await AlertFeedService.createAlertFeedItem({
            alertId: alertId,
            projectId: onUpdate.updateBy.props.tenantId as ObjectID,
            alertFeedEventType: AlertFeedEventType.AlertUpdated,
            displayColor: Gray500,
            feedInfoInMarkdown: feedInfoInMarkdown,
            userId: createdByUserId || undefined,
            workspaceNotification: {
              sendWorkspaceNotification: true,
              // Who changed it - the title, the labels - as the feed names them.
              leadWithAuthor: true,
              updateKinds: Array.from(new Set(updateKinds)),
            },
          });
        }

        /*
         * The on-call rules match the severity, the labels, the title, the
         * description and the monitor. An alert whose runs wait for working
         * hours, changed in one of those, may now match a rule that pages
         * right away: those runs start paging now - a P3 raised to P1 at
         * night pages at once (WaitingRunsOnRecordChange). Starting a page
         * must not fail the edit.
         */
        if (
          WaitingRunsOnRecordChange.isRuleInputChanged({
            isSeverityChanged: isSeverityChanged,
            fieldChanges: fieldChanges,
            isMonitorChanged: Boolean(monitorChange),
          })
        ) {
          try {
            await WaitingRunsOnRecordChange.startForAlert(alertId);

            // Raised to the highest severity, a page AI holds goes to people.
            if (isSeverityChanged && projectId) {
              await AiFirstResponder.onRecordChanged({
                projectId: projectId,
                alertId: alertId,
              });
            }
          } catch (waitingRunsError) {
            logger.error(
              `Starting waiting on-call runs failed in AlertService.onUpdateSuccess: ${waitingRunsError}`,
              {
                projectId: projectId?.toString(),
                alertId: alertId?.toString(),
              } as LogAttributes,
            );
          }
        }
      }
    }

    return onUpdate;
  }

  /*
   * The monitors an update moved alerts from or to, by lower-cased id, read
   * once for every alert it wrote. As root and by id alone: the new monitor
   * was checked against the alert's project before the write, and the old one
   * was the alert's own.
   */
  private async getMonitorsForFeed(
    monitorChanges: Dictionary<AlertMonitorChange>,
  ): Promise<Dictionary<Monitor>> {
    const monitorIds: Dictionary<ObjectID> = {};

    for (const monitorChange of Object.values(monitorChanges)) {
      for (const monitorId of [
        monitorChange.oldMonitorId,
        monitorChange.newMonitorId,
      ]) {
        if (monitorId) {
          monitorIds[monitorId.toString().toLowerCase()] = monitorId;
        }
      }
    }

    if (Object.keys(monitorIds).length === 0) {
      return {};
    }

    const monitors: Array<Monitor> = await MonitorService.findBy({
      query: {
        _id: QueryHelper.any(Object.values(monitorIds)),
      },
      select: {
        _id: true,
        name: true,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    const monitorsById: Dictionary<Monitor> = {};

    for (const monitor of monitors) {
      if (monitor.id) {
        monitorsById[monitor.id.toString().toLowerCase()] = monitor;
      }
    }

    return monitorsById;
  }

  /*
   * The "Alert updated" feed line for a monitor the edit set, moved or
   * cleared, each monitor linked to its dashboard page.
   */
  private async getMonitorChangeFeedMarkdown(data: {
    projectId: ObjectID;
    monitorChange: AlertMonitorChange;
    monitorsById: Dictionary<Monitor>;
  }): Promise<MarkdownText> {
    const oldMonitor: MarkdownText | null = await this.getMonitorFeedLink({
      projectId: data.projectId,
      monitorId: data.monitorChange.oldMonitorId,
      monitorsById: data.monitorsById,
    });

    const newMonitor: MarkdownText | null = await this.getMonitorFeedLink({
      projectId: data.projectId,
      monitorId: data.monitorChange.newMonitorId,
      monitorsById: data.monitorsById,
    });

    if (oldMonitor && newMonitor) {
      return mdText`\n\n**🌎 Monitor**: changed from ${oldMonitor} to ${newMonitor}\n`;
    }

    if (newMonitor) {
      return mdText`\n\n**🌎 Monitor**: set to ${newMonitor}\n`;
    }

    if (oldMonitor) {
      return mdText`\n\n**🗑️ Monitor**: ${oldMonitor} removed\n`;
    }

    return FeedMarkdown.empty();
  }

  private async getMonitorFeedLink(data: {
    projectId: ObjectID;
    monitorId: ObjectID | null;
    monitorsById: Dictionary<Monitor>;
  }): Promise<MarkdownText | null> {
    if (!data.monitorId) {
      return null;
    }

    const monitor: Monitor | undefined =
      data.monitorsById[data.monitorId.toString().toLowerCase()];

    /*
     * Deleted between the write and this read. There is no page left to link
     * to, but the line still says the monitor changed.
     */
    if (!monitor) {
      return mdText`an unknown monitor`;
    }

    // The name is plain text inside the link's own text.
    return mdText`[${monitor.name}](${(await MonitorService.getMonitorLinkInDashboard(data.projectId, data.monitorId)).toString()})`;
  }

  // Whether another open alert raised by hand is still on the monitor.
  @CaptureSpan()
  public async doesMonitorHasMoreActiveManualAlerts(
    monitorId: ObjectID,
    proojectId: ObjectID,
  ): Promise<boolean> {
    const alertCount: PositiveNumber = await this.countBy({
      query: {
        projectId: proojectId,
        monitorId: monitorId,
        currentAlertStateId: QueryHelper.any(
          await AlertStateService.getUnresolvedAlertStateIds(proojectId),
        ),
        isCreatedAutomatically: false,
      },
      upTo: 1,
      props: {
        isRoot: true,
      },
    });

    return alertCount.toNumber() > 0;
  }

  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    deleteBy.query = applyAlertSelfPrivacyFilter(
      deleteBy.query,
      deleteBy.props,
    );

    // The alerts the delete removes, and the delete held to them.
    const alerts: Array<Model> = await this.findRowsAndHoldDeleteToThem(
      deleteBy,
      {
        _id: true,
        projectId: true,
        alertEpisodeId: true,
        monitor: {
          _id: true,
        },
      },
    );

    return {
      deleteBy,
      carryForward: {
        alerts: alerts,
        episodeIds: await this.findEpisodesOfAlerts(alerts),
        linkedIncidents: await this.findLinkedIncidentsOfAlerts(alerts),
      },
    };
  }

  private async findLinkedIncidentsOfAlerts(
    alerts: Array<Model>,
  ): Promise<Array<{ projectId: ObjectID; incidentId: ObjectID }>> {
    const alertIds: Array<ObjectID> = alerts
      .filter((alert: Model): boolean => {
        return Boolean(alert.id);
      })
      .map((alert: Model): ObjectID => {
        return alert.id!;
      });

    if (alertIds.length === 0) {
      return [];
    }

    try {
      const links: Array<IncidentAlert> = await IncidentAlertService.findBy({
        query: {
          alertId: QueryHelper.any(alertIds),
        },
        select: {
          projectId: true,
          incidentId: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

      const byIncident: Map<
        string,
        { projectId: ObjectID; incidentId: ObjectID }
      > = new Map();

      for (const link of links) {
        if (link.projectId && link.incidentId) {
          byIncident.set(link.incidentId.toString(), {
            projectId: link.projectId,
            incidentId: link.incidentId,
          });
        }
      }

      return Array.from(byIncident.values());
    } catch (error) {
      logger.error(
        `Finding incidents linked to alerts being deleted failed: ${error}`,
      );
      return [];
    }
  }

  /*
   * The episodes the alerts are members of. The database takes the alerts
   * out of them as it deletes them, so each is counted again once they are
   * gone (onDeleteSuccess): an episode's count only goes up as members are
   * added (AlertEpisodeService.countAlertsAdded, #12325). Read only for
   * alerts in an episode - an alert names its latest one.
   */
  private async findEpisodesOfAlerts(
    alerts: Array<Model>,
  ): Promise<Array<ObjectID>> {
    const alertIdsInEpisodes: Array<ObjectID> = alerts
      .filter((alert: Model): boolean => {
        return Boolean(alert.id && alert.alertEpisodeId);
      })
      .map((alert: Model): ObjectID => {
        return alert.id!;
      });

    if (alertIdsInEpisodes.length === 0) {
      return [];
    }

    const members: Array<AlertEpisodeMember> =
      await AlertEpisodeMemberService.findBy({
        query: {
          alertId: QueryHelper.any(alertIdsInEpisodes),
        },
        select: {
          alertEpisodeId: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    const episodeIds: Map<string, ObjectID> = new Map();

    for (const member of members) {
      if (member.alertEpisodeId) {
        episodeIds.set(member.alertEpisodeId.toString(), member.alertEpisodeId);
      }
    }

    return Array.from(episodeIds.values());
  }

  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    deletedIds: ObjectID[],
  ): Promise<OnDelete<Model>> {
    if (onDelete.carryForward && onDelete.carryForward.alerts) {
      // The alerts the delete removed, of those onBeforeDelete read.
      for (const alert of Service.getRowsDeleted<Model>({
        rows: onDelete.carryForward.alerts,
        deletedIds: deletedIds,
      })) {
        if (alert.projectId && alert.id) {
          const metricRetentionDays: number =
            await this.getMetricRetentionDays();

          await MutableMetricService.tombstoneEntityMetrics({
            projectId: alert.projectId,
            primaryEntityId: alert.id,
            primaryEntityType: ServiceType.Alert,
            metricNames: Object.values(AlertMetricType),
            retentionDate: OneUptimeDate.addRemoveDurationInDays(
              OneUptimeDate.getCurrentDate(),
              metricRetentionDays,
            ),
          });

          /*
           * Measurement points carry project-defined names, so they are not
           * in the enum above and would otherwise linger in every chart
           * until their retention date -- for an entity that no longer
           * exists.
           */
          const measurementMetricNames: Array<string> =
            await AlertMeasurementService.getMetricNamesForProject(
              alert.projectId,
            );

          await MeasurementMetricWriter.tombstoneAll({
            projectId: alert.projectId,
            primaryEntityId: alert.id,
            primaryEntityType: ServiceType.Alert,
            allMeasurementMetricNames: measurementMetricNames,
          });

          /*
           * A deleted alert is open no more: a data check its monitor
           * alerts for stands as it does without it (DataCheckHealthSync,
           * #6554). Never awaited, and never a reason the delete fails.
           */
          if (alert.monitor?.id) {
            DataCheckHealthSync.refreshForMonitors({
              projectId: alert.projectId,
              monitorIds: [alert.monitor.id],
            }).catch((error: unknown) => {
              logger.error(error);
            });
          }
        }
      }
    }

    // Their episodes, counted again without them (findEpisodesOfAlerts).
    if (deletedIds.length > 0) {
      for (const episodeId of (onDelete.carryForward?.episodeIds ||
        []) as Array<ObjectID>) {
        try {
          await AlertEpisodeService.updateAlertCount(episodeId);
        } catch (error) {
          logger.error(
            `Counting the alerts of episode ${episodeId.toString()} again, after alerts in it were deleted, failed: ${error}`,
            {
              alertEpisodeId: episodeId.toString(),
            } as LogAttributes,
          );
        }
      }

      for (const linkedIncident of (onDelete.carryForward?.linkedIncidents ||
        []) as Array<{ projectId: ObjectID; incidentId: ObjectID }>) {
        await IncidentAlertService.refreshLinkedAlertCount(linkedIncident);
      }
    }

    return onDelete;
  }

  @CaptureSpan()
  public async changeAlertState(data: {
    projectId: ObjectID;
    alertId: ObjectID;
    alertStateId: ObjectID;
    notifyOwners: boolean;
    rootCause: string | undefined;
    stateChangeLog: JSONObject | undefined;
    /*
     * The user the change is credited to (the alert's feed names them), for
     * a change a user asked for that is written on their behalf. Unset for
     * changes the system makes on its own.
     */
    createdByUserId?: ObjectID | undefined;
    props: DatabaseCommonInteractionProps | undefined;
  }): Promise<void> {
    const {
      projectId,
      alertId,
      alertStateId,
      notifyOwners,
      rootCause,
      stateChangeLog,
      createdByUserId,
      props,
    } = data;

    // get last monitor status timeline.
    const lastAlertStatusTimeline: AlertStateTimeline | null =
      await AlertStateTimelineService.findOneBy({
        query: {
          alertId: alertId,
          projectId: projectId,
        },
        select: {
          _id: true,
          alertStateId: true,
        },
        sort: {
          createdAt: SortOrder.Descending,
        },
        props: {
          isRoot: true,
        },
      });

    if (
      lastAlertStatusTimeline &&
      lastAlertStatusTimeline.alertStateId &&
      lastAlertStatusTimeline.alertStateId.toString() ===
        alertStateId.toString()
    ) {
      return;
    }

    const statusTimeline: AlertStateTimeline = new AlertStateTimeline();

    statusTimeline.alertId = alertId;
    statusTimeline.alertStateId = alertStateId;
    statusTimeline.projectId = projectId;
    statusTimeline.isOwnerNotified = !notifyOwners;

    if (stateChangeLog) {
      statusTimeline.stateChangeLog = stateChangeLog;
    }
    if (rootCause) {
      statusTimeline.rootCause = rootCause;
    }

    if (createdByUserId) {
      statusTimeline.createdByUserId = createdByUserId;
    }

    await AlertStateTimelineService.create({
      data: statusTimeline,
      props: props || {},
    });
  }

  private static readonly DEFAULT_METRIC_RETENTION_DAYS: number = 180;

  private async getMetricRetentionDays(): Promise<number> {
    try {
      const globalConfig: GlobalConfig | null =
        await GlobalConfigService.findOneBy({
          query: {
            _id: ObjectID.getZeroObjectID().toString(),
          },
          props: {
            isRoot: true,
          },
          select: {
            monitorMetricRetentionInDays: true,
          },
        });

      if (
        globalConfig &&
        globalConfig.monitorMetricRetentionInDays !== undefined &&
        globalConfig.monitorMetricRetentionInDays !== null &&
        globalConfig.monitorMetricRetentionInDays > 0
      ) {
        return globalConfig.monitorMetricRetentionInDays;
      }
    } catch (error) {
      logger.error("Error fetching metric retention config, using default:");
      logger.error(error);
    }

    return Service.DEFAULT_METRIC_RETENTION_DAYS;
  }

  @CaptureSpan()
  public async refreshAlertMetrics(data: { alertId: ObjectID }): Promise<void> {
    const alert: Model | null = await this.findOneById({
      id: data.alertId,
      select: {
        projectId: true,
        monitor: {
          _id: true,
          name: true,
        },
        /*
         * The SLOs this alert affects, stamped below so an SLO's Metrics page
         * can chart the alerts raised against it. Only _id and name, which
         * the SLO model allows on relation reads.
         */
        serviceLevelObjectives: {
          _id: true,
          name: true,
        },
        alertSeverity: {
          _id: true,
          name: true,
        },
        /*
         * A project's own taxonomy. Both become metric attributes below so
         * dashboards can group MTTA/MTTR by the dimensions the project
         * actually thinks in.
         */
        labels: {
          _id: true,
          name: true,
        },
        customFields: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!alert) {
      throw new BadDataException("Alert not found");
    }

    if (!alert.projectId) {
      throw new BadDataException("Alert Project ID not found");
    }

    // get alert state timeline
    const alertStateTimelines: Array<AlertStateTimeline> =
      await AlertStateTimelineService.findBy({
        query: {
          alertId: data.alertId,
        },
        select: {
          projectId: true,
          alertStateId: true,
          startsAt: true,
          endsAt: true,
        },
        sort: {
          startsAt: SortOrder.Ascending,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });

    /*
     * Which of them count as resolved (Common/Utils/ResolvedState) and as
     * acknowledged (Common/Utils/AcknowledgedState).
     */
    const alertStates: Array<AlertState> =
      await AlertStateService.getAllAlertStates({
        projectId: alert.projectId,
        props: {
          isRoot: true,
        },
      });

    const firstAlertStateTimeline: AlertStateTimeline | undefined =
      alertStateTimelines[0];

    /*
     * Serialize concurrent refreshes for this alert across pods. Mutable
     * metrics are versioned inserts, but the replace operation also tombstones
     * stale metric-point identities. The lock keeps that read+insert cycle
     * ordered for each alert.
     */
    let metricRefreshMutex: SemaphoreMutex | null = null;
    try {
      metricRefreshMutex = await Semaphore.lock({
        key: data.alertId.toString(),
        namespace: "AlertService.refreshAlertMetrics",
        lockTimeout: 30000,
      });
    } catch (err) {
      logger.error(
        err as Error,
        {
          projectId: alert.projectId?.toString(),
          alertId: alert.id?.toString(),
        } as LogAttributes,
      );
    }

    try {
      const itemsToSave: Array<MutableMetric> = [];
      const metricTypesMap: Dictionary<MetricType> = {};

      const metricRetentionDays: number = await this.getMetricRetentionDays();
      const alertMetricRetentionDate: Date =
        OneUptimeDate.addRemoveDurationInDays(
          OneUptimeDate.getCurrentDate(),
          metricRetentionDays,
        );

      /*
       * Dimensions shared by every alert metric. Built once so all four
       * metrics below record the identical attribute set — a dashboard that
       * groups by oneuptime.label.product must not find the dimension on
       * AlertCount but missing from TimeToResolve.
       */
      const baseMetricAttributes: JSONObject = {
        alertId: data.alertId.toString(),
        projectId: alert.projectId.toString(),
        monitorId: alert.monitor?._id?.toString(),
        monitorName: alert.monitor?.name?.toString(),
        /*
         * Plural and comma-joined, unlike monitorId: an alert can affect
         * several SLOs. The SLO Metrics page filters its Alert tab on
         * serviceLevelObjectiveIds (SERVICE_LEVEL_OBJECTIVE_IDS_METRIC_ATTRIBUTE
         * in Common/Utils/Slo/SloMetricType), so the key must not be renamed.
         */
        serviceLevelObjectiveIds: (
          alert.serviceLevelObjectives
            ?.map((serviceLevelObjective: ServiceLevelObjective) => {
              return serviceLevelObjective._id?.toString();
            })
            .filter(Boolean) || []
        ).join(", "),
        serviceLevelObjectiveNames: (
          alert.serviceLevelObjectives
            ?.map((serviceLevelObjective: ServiceLevelObjective) => {
              return serviceLevelObjective.name?.toString();
            })
            .filter(Boolean) || []
        ).join(", "),
        alertSeverityId: alert.alertSeverity?._id?.toString(),
        alertSeverityName: alert.alertSeverity?.name?.toString(),
        /*
         * oneuptime.label.* / oneuptime.customField.* — namespaced, so they can
         * never collide with the unprefixed dimensions above.
         */
        ...MetricResourceAttributeUtil.getResourceAttributes({
          labels: alert.labels,
          customFields: alert.customFields,
        }),
      };

      // now we need to create new metrics for this alert - TimeToAcknowledge, TimeToResolve, AlertCount, AlertDuration
      const alertStartsAt: Date =
        firstAlertStateTimeline?.startsAt ||
        alert.createdAt ||
        OneUptimeDate.getCurrentDate();

      // register the metric type so the catalog stays complete across refreshes.
      const alertCountMetricType: MetricType = new MetricType();
      alertCountMetricType.name = AlertMetricType.AlertCount;
      alertCountMetricType.description = "Number of alerts created";
      alertCountMetricType.unit = "";
      alertCountMetricType.services = [];
      metricTypesMap[AlertMetricType.AlertCount] = alertCountMetricType;

      const alertCountMetric: MutableMetric = new MutableMetric();

      alertCountMetric.projectId = alert.projectId;
      alertCountMetric.primaryEntityId = alert.id!;
      alertCountMetric.primaryEntityType = ServiceType.Alert;
      alertCountMetric.name = AlertMetricType.AlertCount;
      alertCountMetric.metricPointId = AlertMetricType.AlertCount;
      alertCountMetric.value = 1;
      alertCountMetric.attributes = { ...baseMetricAttributes };
      alertCountMetric.attributeKeys = TelemetryUtil.getAttributeKeys(
        alertCountMetric.attributes,
      );

      alertCountMetric.time = alertStartsAt;
      alertCountMetric.timeUnixNano = OneUptimeDate.toUnixNano(
        alertCountMetric.time,
      );
      alertCountMetric.metricPointType = MetricPointType.Sum;
      alertCountMetric.retentionDate = alertMetricRetentionDate;

      itemsToSave.push(alertCountMetric);

      /*
       * Time to acknowledge: until the alert first moved into a state that
       * counts as acknowledged (Common/Utils/AcknowledgedState) - the
       * project's acknowledged state, one placed after it, or a resolved
       * one.
       */
      const ackAlertStateTimeline: AlertStateTimeline | undefined =
        AcknowledgedStateUtil.getAcknowledgementRows({
          list: StateListType.AlertState,
          states: alertStates,
          timeline: alertStateTimelines.map((timeline: AlertStateTimeline) => {
            return {
              stateId: timeline.alertStateId,
              startsAt: timeline.startsAt,
              timeline: timeline,
            };
          }),
        })[0]?.timeline;

      if (ackAlertStateTimeline) {
        // register the metric type so the catalog stays complete across refreshes.
        const metricType: MetricType = new MetricType();
        metricType.name = AlertMetricType.TimeToAcknowledge;
        metricType.description = "Time taken to acknowledge the alert";
        metricType.unit = "seconds";
        metricTypesMap[AlertMetricType.TimeToAcknowledge] = metricType;

        const timeToAcknowledgeMetric: MutableMetric = new MutableMetric();

        timeToAcknowledgeMetric.projectId = alert.projectId;
        timeToAcknowledgeMetric.primaryEntityId = alert.id!;
        timeToAcknowledgeMetric.primaryEntityType = ServiceType.Alert;
        timeToAcknowledgeMetric.name = AlertMetricType.TimeToAcknowledge;
        timeToAcknowledgeMetric.metricPointId =
          AlertMetricType.TimeToAcknowledge;
        timeToAcknowledgeMetric.value = OneUptimeDate.getDifferenceInSeconds(
          ackAlertStateTimeline?.startsAt || OneUptimeDate.getCurrentDate(),
          alertStartsAt,
        );
        timeToAcknowledgeMetric.attributes = { ...baseMetricAttributes };
        timeToAcknowledgeMetric.attributeKeys = TelemetryUtil.getAttributeKeys(
          timeToAcknowledgeMetric.attributes,
        );

        timeToAcknowledgeMetric.time =
          ackAlertStateTimeline?.startsAt ||
          alert.createdAt ||
          OneUptimeDate.getCurrentDate();
        timeToAcknowledgeMetric.timeUnixNano = OneUptimeDate.toUnixNano(
          timeToAcknowledgeMetric.time,
        );
        timeToAcknowledgeMetric.metricPointType = MetricPointType.Sum;
        timeToAcknowledgeMetric.retentionDate = alertMetricRetentionDate;

        itemsToSave.push(timeToAcknowledgeMetric);
      }

      /*
       * Time to resolve: until the alert first moved into a state that
       * counts as resolved (Common/Utils/ResolvedState) - the project's
       * resolved state, or one placed after it.
       */
      const resolvedAlertStateTimeline: AlertStateTimeline | undefined =
        ResolvedStateUtil.getResolutionRows({
          list: StateListType.AlertState,
          states: alertStates,
          timeline: alertStateTimelines.map((timeline: AlertStateTimeline) => {
            return {
              stateId: timeline.alertStateId,
              startsAt: timeline.startsAt,
              timeline: timeline,
            };
          }),
        })[0]?.timeline;

      const isAlertResolved: boolean = Boolean(resolvedAlertStateTimeline);

      if (isAlertResolved && resolvedAlertStateTimeline) {
        // register the metric type so the catalog stays complete across refreshes.
        const metricType: MetricType = new MetricType();
        metricType.name = AlertMetricType.TimeToResolve;
        metricType.description = "Time taken to resolve the alert";
        metricType.unit = "seconds";
        metricTypesMap[AlertMetricType.TimeToResolve] = metricType;

        const timeToResolveMetric: MutableMetric = new MutableMetric();

        timeToResolveMetric.projectId = alert.projectId;
        timeToResolveMetric.primaryEntityId = alert.id!;
        timeToResolveMetric.primaryEntityType = ServiceType.Alert;
        timeToResolveMetric.name = AlertMetricType.TimeToResolve;
        timeToResolveMetric.metricPointId = AlertMetricType.TimeToResolve;
        timeToResolveMetric.value = OneUptimeDate.getDifferenceInSeconds(
          resolvedAlertStateTimeline?.startsAt ||
            OneUptimeDate.getCurrentDate(),
          alertStartsAt,
        );
        timeToResolveMetric.attributes = { ...baseMetricAttributes };
        timeToResolveMetric.attributeKeys = TelemetryUtil.getAttributeKeys(
          timeToResolveMetric.attributes,
        );

        timeToResolveMetric.time =
          resolvedAlertStateTimeline?.startsAt ||
          alert.createdAt ||
          OneUptimeDate.getCurrentDate();
        timeToResolveMetric.timeUnixNano = OneUptimeDate.toUnixNano(
          timeToResolveMetric.time,
        );
        timeToResolveMetric.metricPointType = MetricPointType.Sum;
        timeToResolveMetric.retentionDate = alertMetricRetentionDate;

        itemsToSave.push(timeToResolveMetric);
      }

      if (isAlertResolved && resolvedAlertStateTimeline) {
        // register the metric type so the catalog stays complete across refreshes.
        const metricType: MetricType = new MetricType();
        metricType.name = AlertMetricType.AlertDuration;
        metricType.description = "Duration of the alert";
        metricType.unit = "seconds";
        metricTypesMap[AlertMetricType.AlertDuration] = metricType;

        const alertEndsAt: Date =
          resolvedAlertStateTimeline.startsAt || OneUptimeDate.getCurrentDate();

        const alertDurationMetric: MutableMetric = new MutableMetric();

        alertDurationMetric.projectId = alert.projectId;
        alertDurationMetric.primaryEntityId = alert.id!;
        alertDurationMetric.primaryEntityType = ServiceType.Alert;
        alertDurationMetric.name = AlertMetricType.AlertDuration;
        alertDurationMetric.metricPointId = AlertMetricType.AlertDuration;
        alertDurationMetric.value = OneUptimeDate.getDifferenceInSeconds(
          alertEndsAt,
          alertStartsAt,
        );
        alertDurationMetric.attributes = { ...baseMetricAttributes };
        alertDurationMetric.attributeKeys = TelemetryUtil.getAttributeKeys(
          alertDurationMetric.attributes,
        );

        alertDurationMetric.time = alertEndsAt;
        alertDurationMetric.timeUnixNano = OneUptimeDate.toUnixNano(
          alertDurationMetric.time,
        );
        alertDurationMetric.metricPointType = MetricPointType.Sum;
        alertDurationMetric.retentionDate = alertMetricRetentionDate;

        itemsToSave.push(alertDurationMetric);
      }

      await MutableMetricService.replaceEntityMetrics({
        projectId: alert.projectId,
        primaryEntityId: alert.id!,
        primaryEntityType: ServiceType.Alert,
        metricNames: Object.values(AlertMetricType),
        metrics: itemsToSave,
        retentionDate: alertMetricRetentionDate,
      });

      TelemetryUtil.indexMetricNameServiceNameMap({
        metricNameServiceNameMap: metricTypesMap,
        projectId: alert.projectId,
      }).catch((err: Error) => {
        logger.error(err, {
          projectId: alert.projectId?.toString(),
          alertId: alert.id?.toString(),
        } as LogAttributes);
      });
    } finally {
      if (metricRefreshMutex) {
        try {
          await Semaphore.release(metricRefreshMutex);
        } catch (err) {
          logger.error(
            err as Error,
            {
              projectId: alert.projectId?.toString(),
              alertId: alert.id?.toString(),
            } as LogAttributes,
          );
        }
      }
    }
  }

  /*
   * Whether the alert is resolved: its state is at or below its project's
   * resolved state, or flagged resolved - the one rule
   * (Common/Utils/ResolvedState) that reminders, Slack, Microsoft Teams,
   * auto-remediation and everything else read.
   */
  @CaptureSpan()
  public async isAlertResolved(data: { alertId: ObjectID }): Promise<boolean> {
    const alert: Model = await this.getAlertWithState(data.alertId);

    if (!alert.currentAlertStateId) {
      return false;
    }

    return await AlertStateService.isResolvedAlertState({
      projectId: alert.projectId!,
      alertStateId: alert.currentAlertStateId,
    });
  }

  @CaptureSpan()
  public async getAlertNumber(data: { alertId: ObjectID }): Promise<{
    number: number | null;
    numberWithPrefix: string | null;
  }> {
    const alert: Model | null = await this.findOneById({
      id: data.alertId,
      select: {
        alertNumber: true,
        alertNumberWithPrefix: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!alert) {
      throw new BadDataException("Alert not found.");
    }

    return {
      number: alert.alertNumber ? Number(alert.alertNumber) : null,
      numberWithPrefix: alert.alertNumberWithPrefix || null,
    };
  }

  /**
   * Ensures the currentAlertStateId of the alert matches the latest timeline entry.
   */
  public async refreshAlertCurrentStatus(alertId: ObjectID): Promise<void> {
    const alert: Model | null = await this.findOneById({
      id: alertId,
      select: {
        _id: true,
        projectId: true,
        currentAlertStateId: true,
      },
      props: { isRoot: true },
    });
    if (!alert || !alert.projectId) {
      return;
    }
    const latestTimeline: AlertStateTimeline | null =
      await AlertStateTimelineService.findOneBy({
        query: {
          alertId: alert.id!,
          projectId: alert.projectId,
        },
        sort: {
          startsAt: SortOrder.Descending,
        },
        select: {
          alertStateId: true,
        },
        props: {
          isRoot: true,
        },
      });
    if (
      latestTimeline &&
      latestTimeline.alertStateId &&
      alert.currentAlertStateId?.toString() !==
        latestTimeline.alertStateId.toString()
    ) {
      await this.updateOneBy({
        query: { _id: alert.id!.toString() },
        data: {
          currentAlertStateId: latestTimeline.alertStateId,
        },
        props: { isRoot: true },
      });
      logger.info(
        `Updated Alert ${alert.id} current state to ${latestTimeline.alertStateId}`,
        {
          projectId: alert.projectId?.toString(),
          alertId: alert.id?.toString(),
        } as LogAttributes,
      );
    }
  }
}
export default new Service();
