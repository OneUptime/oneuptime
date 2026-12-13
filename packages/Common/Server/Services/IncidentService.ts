import DatabaseConfig from "../DatabaseConfig";
import WorkspaceLiveMessageKey, {
  WorkspaceLiveMessageAnnouncementRecordType,
} from "../../Types/Workspace/WorkspaceLiveMessageKey";
import WorkspaceChannelTopic from "../Utils/Workspace/WorkspaceChannelTopic";
import MonitorOpenRecords from "../Utils/Monitor/MonitorOpenRecords";
import MonitorIncidentPause, {
  MonitorHeldStatus,
  MonitorIncidentPauseState,
} from "../Utils/Monitor/MonitorIncidentPause";
import MeasurementMetricWriter from "../Utils/Measurement/MeasurementMetricWriter";
import NumberPrefixUtil from "../../Utils/Project/NumberPrefix";
import IncidentMeasurementService from "./IncidentMeasurementService";
import CountBy from "../Types/Database/CountBy";
import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import FindBy from "../Types/Database/FindBy";
import { OnCreate, OnDelete, OnFind, OnUpdate } from "../Types/Database/Hooks";
import Query from "../Types/Database/Query";
import QueryHelper from "../Types/Database/QueryHelper";
import PublicNoteApprovalEngine, {
  PublicNoteApprovalDelete,
  PublicNoteKind,
} from "../Utils/Notes/PublicNoteApprovalEngine";
import ProjectReferencesService from "./ProjectReferencesService";
import IncidentCustomField from "../../Models/DatabaseModels/IncidentCustomField";
import CustomFieldMappingService from "./CustomFieldMappingService";
import IncidentCustomFieldService from "./IncidentCustomFieldService";
import { CustomFieldDefinition } from "../../Types/CustomField/CustomFieldDefinition";
import CustomFieldFeedChange from "../Utils/CustomField/CustomFieldFeedChange";
import { sortCustomFieldDefinitions } from "../../Types/CustomField/CustomFieldOrder";
import { mergeTemplateCustomFields } from "../../Types/CustomField/CustomFieldTemplateMerge";
import {
  CustomFieldValueValidationError,
  formatCustomFieldValueValidationErrors,
  validateCustomFieldValues,
} from "../../Types/CustomField/CustomFieldValueValidator";
import AIRunService from "./AIRunService";
import AIRunType from "../../Types/AI/AIRunType";
import AIRunStatus from "../../Types/AI/AIRunStatus";
import IncidentOwnerTeamService from "./IncidentOwnerTeamService";
import IncidentOwnerUserService from "./IncidentOwnerUserService";
import IncidentStateService from "./IncidentStateService";
import IncidentPostmortemStatusService from "./IncidentPostmortemStatusService";
import IncidentStateTimelineService from "./IncidentStateTimelineService";
import IncidentEpisodeService from "./IncidentEpisodeService";
import IncidentEpisodeMemberService from "./IncidentEpisodeMemberService";
import IncidentEpisodeMember from "../../Models/DatabaseModels/IncidentEpisodeMember";
import IncidentMeasurementValueService from "./IncidentMeasurementValueService";
import MonitorService from "./MonitorService";
import MonitorStatusService from "./MonitorStatusService";
import OnCallDutyPolicyService from "./OnCallDutyPolicyService";
import TeamMemberService from "./TeamMemberService";
import URL from "../../Types/API/URL";
import LinkedAffectedResources, {
  LinkedAffectedResource,
} from "../Utils/AffectedResources/LinkedAffectedResources";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import LIMIT_MAX, { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import BadDataException from "../../Types/Exception/BadDataException";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import PositiveNumber from "../../Types/PositiveNumber";
import { applyIncidentSelfPrivacyFilter } from "../Utils/Incident/IncidentPrivacyFilter";
import IncidentDeclaredByHandStartReader, {
  IncidentDeclaredByHandStartingState,
} from "../Utils/Incident/IncidentDeclaredByHandStartReader";
import IncidentOnCallPolicyRequirementReader from "../Utils/Incident/IncidentOnCallPolicyRequirementReader";
import { INCIDENT_DECLARED_BY_HAND_KEY } from "../../Types/Incident/IncidentDeclaredByHandStart";
import ProjectScopedReferenceValidator, {
  getWrittenRelationReferences,
  HeldRelationIds,
  ProjectScopedReference,
  ProjectScopedReferenceException,
  ProjectScopedRelation,
  resolveReferenceIds,
} from "../Utils/Database/ProjectScopedReferenceValidator";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import DatabaseRequestType from "../Types/BaseDatabase/DatabaseRequestType";
import ColumnWriteRefusedException from "../Types/Database/Permissions/ColumnWriteRefusedException";
import ReferenceChange from "../Utils/Database/ReferenceChange";
import EventFieldChange, {
  EventFieldSet,
  EventValuesBeforeUpdate,
} from "../Utils/EventFieldChange";
import EpisodeMembershipReference, {
  INCIDENT_EPISODE_REFERENCE,
} from "../Utils/Episode/EpisodeMembershipReference";
import {
  getAffectedResourceColumns,
  getAffectedResourceRelations,
} from "../Utils/Database/AffectedResourceRelations";
import SloRecordReferenceValidator from "../Utils/Slo/SloRecordReferenceValidator";
import UserNotificationEventType from "../../Types/UserNotification/UserNotificationEventType";
import StatusPageSubscriberNotificationStatus from "../../Types/StatusPage/StatusPageSubscriberNotificationStatus";
import IncidentCreatedRenotify from "../../Types/StatusPage/IncidentCreatedRenotify";
import IncidentCreatedResend from "../../Types/StatusPage/IncidentCreatedResend";
import IncidentPostmortemPublication, {
  IncidentPostmortemStoredState,
  PostmortemNotificationAction,
} from "../../Types/StatusPage/IncidentPostmortemPublication";
import PostmortemStatusUtil from "../../Utils/Incident/PostmortemStatus";
import WriteSource from "../../Types/BaseDatabase/WriteSource";
import PostmortemCollaboration from "../Utils/Realtime/PostmortemCollaboration";
import IncidentPostmortemStatus from "../../Models/DatabaseModels/IncidentPostmortemStatus";
import StatusPageVisibility from "../../Types/StatusPage/StatusPageVisibility";
import StatusPageVisibilityQuery from "../Utils/StatusPage/StatusPageVisibilityQuery";
import IncidentScopeAddedPagesNotification, {
  IncidentScopeAddedPagesNotificationAction,
  StatusPageScopeChange,
} from "../../Types/StatusPage/IncidentScopeAddedPagesNotification";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import StatusPage from "../../Models/DatabaseModels/StatusPage";
import StatusPageService from "./StatusPageService";
import StatusPageReadAccess from "../Utils/StatusPage/StatusPageReadAccess";
import SubscriberNotificationResendAccess from "../Utils/StatusPage/SubscriberNotificationResendAccess";
import Select from "../Types/Database/Select";
import PartialEntity from "../../Types/Database/PartialEntity";
import DockerHost from "../../Models/DatabaseModels/DockerHost";
import PodmanHost from "../../Models/DatabaseModels/PodmanHost";
import Host from "../../Models/DatabaseModels/Host";
import KubernetesCluster from "../../Models/DatabaseModels/KubernetesCluster";
import ServiceModel from "../../Models/DatabaseModels/Service";
import Model from "../../Models/DatabaseModels/Incident";
import { UpdateResult } from "typeorm";
import { QueryDeepPartialEntity } from "typeorm/query-builder/QueryPartialEntity";
import IncidentOwnerTeam from "../../Models/DatabaseModels/IncidentOwnerTeam";
import IncidentOwnerUser from "../../Models/DatabaseModels/IncidentOwnerUser";
import IncidentState from "../../Models/DatabaseModels/IncidentState";
import StateMoveCheck from "../Utils/StateMoveCheck";
import { StateMoveRecord } from "../../Utils/StateMove";
import IncidentStateTimeline from "../../Models/DatabaseModels/IncidentStateTimeline";
import Monitor from "../../Models/DatabaseModels/Monitor";
import ServiceLevelObjective from "../../Models/DatabaseModels/ServiceLevelObjective";
import MonitorStatus from "../../Models/DatabaseModels/MonitorStatus";
import User from "../../Models/DatabaseModels/User";
import { IsBillingEnabled } from "../EnvironmentConfig";
import MutableMetricService from "./MutableMetricService";
import GlobalConfigService from "./GlobalConfigService";
import GlobalConfig from "../../Models/DatabaseModels/GlobalConfig";
import IncidentMetricType from "../../Types/Incident/IncidentMetricType";
import MutableMetric from "../../Models/AnalyticsModels/MutableMetric";
import { MetricPointType } from "../../Models/AnalyticsModels/Metric";
import ServiceType from "../../Types/Telemetry/ServiceType";
import OneUptimeDate from "../../Types/Date";
import { getReminderIntervalInMinutes } from "../../Types/Reminder/ReminderInterval";
import TelemetryUtil from "../Utils/Telemetry/Telemetry";
import MetricResourceAttributeUtil from "../../Utils/Metrics/MetricResourceAttributeUtil";

import logger, { LogAttributes } from "../Utils/Logger";
import ProductAnalytics from "../Utils/ProductAnalytics";
import Semaphore, { SemaphoreMutex } from "../Infrastructure/Semaphore";
import IncidentFeedService from "./IncidentFeedService";
import IncidentSlaService from "./IncidentSlaService";
import IncidentReminderRuleService from "./IncidentReminderRuleService";
import IncidentReminderRule from "../../Models/DatabaseModels/IncidentReminderRule";
import { IncidentFeedEventType } from "../../Models/DatabaseModels/IncidentFeed";
import IncidentGroupingEngineService from "./IncidentGroupingEngineService";
import IncidentLabelRuleEngineService from "./IncidentLabelRuleEngineService";
import IncidentOnCallRuleEngineService from "./IncidentOnCallRuleEngineService";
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
import IncidentRulesOnChange, {
  IncidentRuleInputChange,
} from "../Utils/Incident/IncidentRulesOnChange";
import AiFirstResponder from "../Utils/AI/FirstResponder/AiFirstResponder";
import IncidentOwnerRuleEngineService from "./IncidentOwnerRuleEngineService";
import IncidentPrivacyRuleEngineService from "./IncidentPrivacyRuleEngineService";
import RunbookRuleEngineService from "./RunbookRuleEngineService";
import AutoRemediationRuleEngineService, {
  doesWriteRemediationLinks,
} from "./AutoRemediationRuleEngineService";
import { Blue500, Gray500, Red500 } from "../../Types/BrandColors";
import Label from "../../Models/DatabaseModels/Label";
import LabelService from "./LabelService";
import IncidentSeverity from "../../Models/DatabaseModels/IncidentSeverity";
import IncidentSeverityService from "./IncidentSeverityService";
import IncidentWorkspaceMessages from "../Utils/Workspace/WorkspaceMessages/Incident";
import WorkspaceCreatedCardLines, {
  WorkspaceCreatedCard,
} from "../Utils/Workspace/WorkspaceCreatedCardLines";
import ChannelMembersNotAddedNotice, {
  ChannelMembersNotAdded,
} from "../Utils/Workspace/LiveMessages/ChannelMembersNotAddedNotice";
import WorkspaceCreatedMessageFirst from "../Utils/Workspace/WorkspaceCreatedMessageFirst";
import WorkspaceRuleOwnersOnCreate from "../Utils/Workspace/WorkspaceRuleOwnersOnCreate";
import NotificationRuleEventType from "../../Types/Workspace/NotificationRules/EventType";
import VideoCallRuleExecutor from "../Utils/VideoCall/VideoCallRuleExecutor";
import WorkspaceType from "../../Types/Workspace/WorkspaceType";
import {
  MessageBlocksByWorkspaceType,
  WorkspaceChannelsCreated,
} from "./WorkspaceNotificationRuleService";
import NotificationRuleWorkspaceChannel from "../../Types/Workspace/NotificationRules/NotificationRuleWorkspaceChannel";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import MetricType from "../../Models/DatabaseModels/MetricType";
import UpdateBy from "../Types/Database/UpdateBy";
import OnCallDutyPolicy from "../../Models/DatabaseModels/OnCallDutyPolicy";
import Dictionary from "../../Types/Dictionary";
import ProjectService from "./ProjectService";
import IncidentTemplateService from "./IncidentTemplateService";
import IncidentTemplate from "../../Models/DatabaseModels/IncidentTemplate";
import AIService, { AILogResponse } from "./AIService";
import AIIncidentInvestigationRunner from "../Utils/AI/SRE/IncidentInvestigationRunner";
import InvestigationRuleWait from "../Utils/AI/SRE/InvestigationRuleWait";
import OwnerRuleAssignment, {
  OwnersAdded,
} from "../Utils/Rules/OwnerRuleAssignment";
import CreatedNotificationHold, {
  CreatedNotificationsDue,
  OwnersAddedBy,
} from "../Utils/Notification/CreatedNotificationHold";
import IncidentAIContextBuilder, {
  AIGenerationContext,
  IncidentContextData,
} from "../Utils/AI/IncidentAIContextBuilder";
import { AiContextActivity } from "../../Types/AI/AiContext";
import AiContextReader from "../Utils/AI/AiContext/AiContextReader";
import IncidentAlertService, {
  AcknowledgeDeclaredAlertsResult,
  AlertsToAcknowledgeOnDeclare,
  LinkAlertsToIncidentResult,
} from "./IncidentAlertService";
import {
  INCIDENT_ACKNOWLEDGE_ALERTS_TO_LINK_KEY,
  INCIDENT_ALERT_IDS_TO_LINK_KEY,
  INCIDENT_CARRY_OVER_ALERT_OWNERS_KEY,
  INCIDENT_DECLARED_BY_ALERT_INCIDENT_RULE_KEY,
} from "../../Types/Incident/IncidentAlertLink";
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
import FeedApiKeyActorUtil, {
  FeedApiKeyActor,
} from "../Utils/Feed/FeedApiKeyActor";
import FeedWorkspaceNotificationUtil from "../Utils/Feed/FeedWorkspaceNotification";
import { NotificationRuleUpdateKind } from "../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import StateChangeLogScreenshots from "../../Utils/Monitor/StateChangeLogScreenshots";
import { STATE_CHANGED_WITH_INCIDENT } from "../../Utils/Monitor/StatusChangeNotes";

/*
 * How an update changed an incident's status page scope, for its feed item.
 * notificationQueued: the update also queued the 'created' notification for
 * the added pages (IncidentScopeAddedPagesNotification).
 * notificationAlreadyQueued: that notification was Pending or being sent, so
 * the update left it alone; onUpdateSuccess checks it did not finish without
 * the added pages in the meantime.
 */
type StatusPageScopeCarryForward = StatusPageScopeChange & {
  isScoped: boolean;
  notificationQueued: boolean;
  notificationAlreadyQueued?: boolean | undefined;
};

/*
 * What adding status pages does to one matched incident's 'created'
 * notification, and the record of told pages to write if it is queued with
 * none (IncidentScopeAddedPagesNotification.getRecordToSeedOnQueue).
 */
interface AddedStatusPagesDecision {
  incidentId: string;
  action: IncidentScopeAddedPagesNotificationAction;
  recordToSeed: Array<string> | undefined;
}

// A custom field's definition, with its place on the Custom Fields card.
type CustomFieldDefinitionInOrder = CustomFieldDefinition & {
  sortOrder?: number | null | undefined;
};

// key is incidentId for this dictionary.
type UpdateCarryForward = Dictionary<{
  /*
   * The monitors the update takes off and puts on the incident. Both are
   * empty unless the update sends the monitor list.
   */
  monitorsRemoved: Array<Monitor>;
  monitorsAdded: Array<Monitor>;
  /*
   * Whether the incident was resolved before the update, which decides if
   * the monitors taken off it are restored. Read before the write, since the
   * same update may resolve or reopen it, and only when a monitor is taken
   * off (undefined otherwise).
   */
  isResolvedBeforeUpdate?: boolean | undefined;
  /*
   * Whether the incident held its monitors before the update
   * (Incident.holdsMonitors): false for one that never did, or gave them
   * back, so a monitor taken off it has nothing of the incident's to give
   * back. Null for an incident from before it was recorded.
   */
  holdsMonitorsBeforeUpdate?: boolean | null | undefined;
  // The monitor status the incident put its monitors in before the update.
  oldChangeMonitorStatusIdTo: ObjectID | undefined;
  // The monitor status the update writes; undefined when it writes none.
  newMonitorChangeStatusIdTo: ObjectID | undefined;
  /*
   * The update sets the incident's monitor status to nothing, so the
   * incident no longer puts its monitors, old or added, in any status.
   */
  isChangeMonitorStatusToCleared?: boolean | undefined;
  statusPageScopeChange?: StatusPageScopeCarryForward | undefined;
  /*
   * The severity the incident held before the update (null: none), read only
   * when the update writes one, so onUpdateSuccess runs the severity's side
   * effects for a real change only (recordStoredValuesBeforeUpdate).
   */
  severityIdBeforeUpdate?: string | null | undefined;
  /*
   * The incident's postmortem before the update - whether it was switched on
   * for the status page and its note, when the update writes either, and
   * where its subscriber notification stood - and, when the update may show
   * the incident, whether the status page showed it and why the
   * notification was settled (IncidentPostmortemPublication.isComparedBy).
   * So onUpdateSuccess tells subscribers once, when the update publishes the
   * postmortem or first shows it on status pages, and records a note that
   * really changed (recordStoredValuesBeforeUpdate).
   */
  postmortemBeforeUpdate?: IncidentPostmortemStoredState | undefined;
  /*
   * The postmortem's status before the update (null: none yet), read when
   * the update writes the status, the note or the Publish on Status Page
   * switch: so a status the update picks records itself in the feed only
   * when it changed, and so OneUptime moves the postmortem from where it was
   * (Common/Utils/Incident/PostmortemStatus) - only while it is still there.
   * Undefined when it was not read.
   */
  postmortemStatusIdBeforeUpdate?: string | null | undefined;
  /*
   * The title, root cause, description, remediation notes, labels and Send
   * reminders switch the incident held before the update - those the update
   * writes, and no others - so its feed item and its reminder refresh follow
   * a real change (recordStoredValuesBeforeUpdate, EventFieldChange).
   */
  valuesBeforeUpdate?: EventValuesBeforeUpdate | undefined;
  /*
   * The custom field values the incident held before the update - read only
   * when the update writes them - so its feed item names the fields that
   * really changed (CustomFieldFeedChange).
   */
  customFieldsBeforeUpdate?: JSONObject | null | undefined;
}>;

/*
 * What onBeforeCreate hands to onCreateSuccess: how far along the incident
 * starts (StartingStage), which decides what its create sets off, and the
 * alerts it is being declared from, if any. Null only for a success hook run
 * without one, which then sets off what a new incident always did.
 */
type IncidentCreateCarryForward =
  | (StartingStageCarryForward & {
      /*
       * Validated, deduplicated alert ids to link once the incident exists.
       * Empty unless the incident is being declared from alerts.
       */
      alertIdsToLink: Array<ObjectID>;
      /*
       * Acknowledge alerts once they are linked, as the declaring user
       * (INCIDENT_ACKNOWLEDGE_ALERTS_TO_LINK_KEY) - what stops their
       * escalation. When asked to: the project's Acknowledged alert state,
       * and the alerts not acknowledged yet, which the caller was checked
       * for. Null otherwise.
       */
      acknowledgedAlertStateId: ObjectID | null;
      alertIdsToAcknowledge: Array<ObjectID>;
      /*
       * The alert incident rule that declared the incident from its alert,
       * by name, for its "Declared from 1 alert" entry
       * (INCIDENT_DECLARED_BY_ALERT_INCIDENT_RULE_KEY). Null otherwise.
       */
      declaredByAlertIncidentRuleName: string | null;
      /*
       * Whether the owners of the alerts it is declared from become its
       * owners (INCIDENT_CARRY_OVER_ALERT_OWNERS_KEY): true for one
       * declared from alerts, unless the caller - the dashboard, whose
       * Owners field holds them already - said false. False without alerts.
       */
      carryOverAlertOwners: boolean;
      /*
       * The moment the incident's create began, taken before it is
       * written - so before anything about it can be: its creator made an
       * owner, the roles the Dashboard gives as the declarer lands on it,
       * its owners and its rules. Its "Incident Created" entry is filed at
       * it, and the alerts it was declared from a millisecond before, so
       * those are the first two lines of its feed, in that order, however
       * the steps that write them race the rest (#10911).
       */
      feedStartsAt: Date;
    })
  | null;

/*
 * The two names of each reference this service reads off a write itself, ID
 * column first. A write may name a reference under either, and the two must
 * agree (RelationIdUtil.readConsistent), so what the service checks and acts
 * on is what is stored.
 */
const CURRENT_STATE_KEYS: Array<string> = [
  "currentIncidentStateId",
  "currentIncidentState",
];
const SEVERITY_KEYS: Array<string> = ["incidentSeverityId", "incidentSeverity"];
const CHANGE_MONITOR_STATUS_KEYS: Array<string> = [
  "changeMonitorStatusToId",
  "changeMonitorStatusTo",
];
const TEMPLATE_KEYS: Array<string> = [
  "createdIncidentTemplateId",
  "createdIncidentTemplate",
];
const POSTMORTEM_STATUS_KEYS: Array<string> = [
  "postmortemStatusId",
  "postmortemStatus",
];

// Where an incident's postmortem notification stands, as read.
type PostmortemNotificationStatusRead = {
  status: StatusPageSubscriberNotificationStatus | null;
};

type IncidentUpdatePayload = {
  postmortemNote?: string | null;
  title?: string | null;
  rootCause?: string | null;
  description?: string | null;
  remediationNotes?: string | null;
  labels?: unknown;
  incidentSeverity?: unknown;
  [key: string]: unknown;
};

/*
 * What an incident's follow-up job keeps from its create
 * (RecordCreatedFollowUp, #12323), as its steps read it back.
 */
interface IncidentCreatedFollowUpContext {
  startingStage: StartingStage;
  feedStartsAt: Date | undefined;
  apiKeyActor: FeedApiKeyActor;
  // OneUptime's own create, which the job may act for.
  isCreatedAsRoot: boolean;
  // Its state and severity as it was declared, for "Incident Created".
  createdStateName: string;
  createdSeverityName: string;
  // For a take-over: the owners its first steps add from its create.
  declaredFromAlertIds: Array<ObjectID>;
  carriesOverAlertOwners: boolean;
  ownerUserIds: Array<ObjectID>;
  ownerTeamIds: Array<ObjectID>;
  notifyOwners: boolean;
  // And what the monitor that opened it handed over (MonitorCreateAdditions).
  monitorCreateAdditions: MonitorCreateAdditions | null;
}

export class Service extends ProjectReferencesService<Model> {
  // countBy applies the exact same applyIncidentSelfPrivacyFilter as onBeforeFind.
  public override supportsParallelListCount: boolean = true;
  /*
   * The creates that declare an incident from a template through
   * createFromTemplate, and the template each one names. Only that method
   * adds to it: a create from anywhere else - an API request, a workflow's
   * JSON - cannot name a template this way, and one that sends
   * createdIncidentTemplateId is refused by the column check, as that
   * column is OneUptime's to write.
   */
  private readonly templateDeclarations: WeakMap<CreateBy<Model>, ObjectID> =
    new WeakMap<CreateBy<Model>, ObjectID>();

  public constructor() {
    super(Model);
    if (IsBillingEnabled) {
      this.hardDeleteItemsOlderThanInDays("createdAt", 3 * 365); // 3 years
    }
  }

  /*
   * DECLARES AN INCIDENT FROM ONE OF THE PROJECT'S INCIDENT TEMPLATES, AS
   * `props`: a workflow's Create One Incident step with an Incident Template
   * picked (Types/Workflow/CreateFromTemplate).
   *
   * It is the declaration the dashboard makes from a template, made on the
   * server, by the code that applies a template anywhere on the server (the
   * template branch of onBeforeCreate):
   *
   *  - the template fills in every field `data` leaves out - the title,
   *    description, severity, initial state, monitor status, monitors and
   *    other resources, on-call policies, labels, status pages and custom
   *    field values - and a field `data` sets wins over the template's;
   *  - the template's owners become the incident's owners, added as the
   *    dashboard adds them;
   *  - the template is read as the caller: one in another project, one that
   *    does not exist, or one outside what they may read is refused alike;
   *    a caller who may not read templates at all, or whose plan does not
   *    include them, is told so, as the dashboard tells them;
   *  - everything the incident is written with, the template's values
   *    included, meets the caller's own permission and plan checks;
   *  - the incident records the template it was declared from
   *    (createdIncidentTemplateId), a value no caller may send for itself,
   *    written once every check on the caller has passed (onCreatePermitted).
   */
  @CaptureSpan()
  public override async createFromTemplate(data: {
    templateId: ObjectID;
    data: Model;
    props: DatabaseCommonInteractionProps;
    /*
     * What the create carries beside the incident: the owners a workflow's
     * Create One Incident names (Types/Workflow/OwnersOnCreateSetting),
     * asked about and added as a REST create's are, beside the template's.
     */
    miscDataProps?: JSONObject | undefined;
  }): Promise<Model> {
    const projectId: ObjectID | undefined =
      data.props.tenantId || data.data.projectId;

    if (!projectId) {
      throw new BadDataException(
        "An incident is declared from a template in a project. Please name the project.",
      );
    }

    // The template is applied by onBeforeCreate, which a hook-free create skips.
    if (data.props.ignoreHooks) {
      throw new BadDataException(
        "An incident cannot be declared from a template without its hooks.",
      );
    }

    /*
     * The template is named once, here. A create that also names one in
     * its data is refused, whoever makes it: there would be two templates.
     */
    if (
      RelationIdUtil.isPresent(
        data.data as unknown as Record<string, unknown>,
        TEMPLATE_KEYS,
      )
    ) {
      throw new ColumnWriteRefusedException({
        requestType: DatabaseRequestType.Create,
        columnName: "createdIncidentTemplateId",
        modelName: this.getModel().singularName,
      });
    }

    // A malformed id names no template: refused like a missing one.
    if (!ObjectID.isValidUUID(data.templateId.toString())) {
      throw this.getTemplateNotInProjectException(data.templateId);
    }

    /*
     * Everything else - the template and its owners - is read by
     * onBeforeCreate, once the caller has been checked: one who may not
     * create incidents reads nothing of the template.
     */
    const createBy: CreateBy<Model> = {
      data: data.data,
      props: data.props,
      ...(data.miscDataProps ? { miscDataProps: data.miscDataProps } : {}),
    };

    this.templateDeclarations.set(createBy, data.templateId);

    try {
      return await this.create(createBy);
    } finally {
      this.templateDeclarations.delete(createBy);
    }
  }

  // The template a create declares the incident from, through createFromTemplate.
  private getTemplateDeclaredFor(createBy: CreateBy<Model>): ObjectID | null {
    return this.templateDeclarations.get(createBy) || null;
  }

  /*
   * The owners of the template an incident is declared from through
   * createFromTemplate become the incident's owners, handed over as the
   * dashboard hands over the owners its declare form fills in from a
   * template: onCreateSuccess adds them before the incident's channels are
   * opened, so its notification rules match on them, quietly, as the caller
   * (a user's create never asks for its owners to be notified). Read as the
   * caller, once the template is known to be one they may declare from;
   * owners the create already hands over are kept, and each one is handed
   * over once.
   */
  private async handOverTemplateOwners(data: {
    createBy: CreateBy<Model>;
    incidentTemplateId: ObjectID;
    projectId: ObjectID;
  }): Promise<void> {
    const owners: { userIds: Array<ObjectID>; teamIds: Array<ObjectID> } =
      await IncidentTemplateService.getOwnerIds({
        incidentTemplateId: data.incidentTemplateId,
        projectId: data.projectId,
        props: data.createBy.props,
      });

    if (owners.userIds.length === 0 && owners.teamIds.length === 0) {
      return;
    }

    const miscDataProps: JSONObject = data.createBy.miscDataProps || {};

    const merge: (
      handedOver: unknown,
      fromTemplate: Array<ObjectID>,
    ) => Array<ObjectID> = (
      handedOver: unknown,
      fromTemplate: Array<ObjectID>,
    ): Array<ObjectID> => {
      const merged: Array<ObjectID> = Array.isArray(handedOver)
        ? [...(handedOver as Array<ObjectID>)]
        : [];
      const seen: Set<string> = new Set<string>(
        merged.map((id: ObjectID): string => {
          return id.toString();
        }),
      );

      for (const id of fromTemplate) {
        if (!seen.has(id.toString())) {
          seen.add(id.toString());
          merged.push(id);
        }
      }

      return merged;
    };

    if (owners.userIds.length > 0) {
      miscDataProps["ownerUsers"] = merge(
        miscDataProps["ownerUsers"],
        owners.userIds,
      );
    }

    if (owners.teamIds.length > 0) {
      miscDataProps["ownerTeams"] = merge(
        miscDataProps["ownerTeams"],
        owners.teamIds,
      );
    }

    data.createBy.miscDataProps = miscDataProps;
  }

  /*
   * A template that is not the project's - another project's, one that
   * does not exist, one the caller may not read - in the words every
   * reference check of the project answers with
   * (ProjectScopedReferenceValidator): which of these it is, is not the
   * caller's to learn.
   */
  private getTemplateNotInProjectException(
    templateId: ObjectID,
  ): ProjectScopedReferenceException {
    return new ProjectScopedReferenceException(
      ProjectScopedReferenceValidator.getRefusalMessage({
        subject: "incident",
        described: [`Incident Template "${templateId.toString()}"`],
      }),
    );
  }

  /*
   * An incident declared from a template through createFromTemplate
   * records the template: createdIncidentTemplateId. No caller may write
   * that column, so it is written here, once every check on the caller has
   * passed, rather than held against their column permissions.
   */
  @CaptureSpan()
  protected override async onCreatePermitted(
    onCreate: OnCreate<Model>,
  ): Promise<void> {
    const templateId: ObjectID | null = this.getTemplateDeclaredFor(
      onCreate.createBy,
    );

    if (templateId) {
      onCreate.createBy.data.createdIncidentTemplateId = templateId.toString();
    }
  }

  /*
   * The severity and the monitor status to switch to, the monitors, the
   * labels, the on-call policies, the status pages, the SLOs and the
   * affected-resource lists are checked by this service's own hooks below, with
   * ProjectScopedReferenceValidator and its own words. Everything else an
   * incident names - its episode, its state, the probe that opened it - is
   * checked by ProjectReferencesService.
   */
  protected override getRelationsCheckedByService(): Array<string> {
    return ["incidentSeverity", "changeMonitorStatusTo"];
  }

  protected override getListsCheckedByService(): Array<string> {
    return [
      "monitors",
      "labels",
      "onCallDutyPolicies",
      "statusPages",
      "serviceLevelObjectives",
      ...getAffectedResourceColumns(this.getModel()),
    ];
  }

  @CaptureSpan()
  protected override async onBeforeFind(
    findBy: FindBy<Model>,
  ): Promise<OnFind<Model>> {
    findBy.query = applyIncidentSelfPrivacyFilter(findBy.query, findBy.props);
    return { findBy, carryForward: null };
  }

  /*
   * The read hook keeps a private incident to its owners, by its private
   * switch (its owners are rows of their own). See DatabaseService.
   */
  public override getColumnsReadHooksNarrowBy(): Array<string> {
    return ["isPrivate"];
  }

  @CaptureSpan()
  public override async countBy(
    countBy: CountBy<Model>,
  ): Promise<PositiveNumber> {
    countBy.query = applyIncidentSelfPrivacyFilter(
      countBy.query,
      countBy.props,
    );
    return super.countBy(countBy);
  }

  /*
   * A grouped count of incidents (the Postmortems list's tiles, by
   * postmortem status) leaves out the private incidents the reader does not
   * own, as onBeforeFind and countBy above do (#12442).
   */
  protected override async narrowGroupedCountQuery(
    query: Query<Model>,
    props: DatabaseCommonInteractionProps,
  ): Promise<Query<Model>> {
    return applyIncidentSelfPrivacyFilter(query, props);
  }

  /*
   * Whether the incident is resolved: its state is at or below its
   * project's resolved state, or flagged resolved - the one rule
   * (Common/Utils/ResolvedState) that reminders, monitor edits, Slack and
   * Microsoft Teams, auto-remediation and everything else read.
   */
  @CaptureSpan()
  public async isIncidentResolved(data: {
    incidentId: ObjectID;
  }): Promise<boolean> {
    const incident: Model = await this.getIncidentWithState(data.incidentId);

    if (!incident.currentIncidentStateId) {
      return false;
    }

    return await IncidentStateService.isResolvedIncidentState({
      projectId: incident.projectId!,
      incidentStateId: incident.currentIncidentStateId,
    });
  }

  /*
   * Whether the incident is acknowledged or further along - resolved
   * included: what stops its on-call escalation and takes Acknowledge away.
   * Its state is at or below its project's acknowledged state, or flagged
   * acknowledged or resolved - the one rule (Common/Utils/AcknowledgedState)
   * that Slack and Microsoft Teams, the on-call workers and every
   * Acknowledge button read.
   */
  @CaptureSpan()
  public async isIncidentAcknowledged(data: {
    incidentId: ObjectID;
  }): Promise<boolean> {
    const incident: Model = await this.getIncidentWithState(data.incidentId);

    if (!incident.currentIncidentStateId) {
      return false;
    }

    return await IncidentStateService.isAcknowledgedIncidentState({
      projectId: incident.projectId!,
      incidentStateId: incident.currentIncidentStateId,
    });
  }

  // The incident's project and current state, as OneUptime.
  private async getIncidentWithState(incidentId: ObjectID): Promise<Model> {
    const incident: Model | null = await this.findOneBy({
      query: {
        _id: incidentId,
      },
      select: {
        projectId: true,
        currentIncidentStateId: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!incident) {
      throw new BadDataException("Incident not found");
    }

    if (!incident.projectId) {
      throw new BadDataException("Incident Project ID not found");
    }

    return incident;
  }

  /*
   * The row of an incident's state timeline it was first acknowledged with:
   * the first move into a state that counts as acknowledged
   * (AcknowledgedState) - the acknowledged state, a state after it, or a
   * resolved one.
   */
  private getFirstAcknowledgementRow(data: {
    incidentStates: Array<IncidentState>;
    incidentStateTimelines: Array<IncidentStateTimeline>;
  }): IncidentStateTimeline | undefined {
    return AcknowledgedStateUtil.getAcknowledgementRows({
      list: StateListType.IncidentState,
      states: data.incidentStates,
      timeline: data.incidentStateTimelines.map(
        (timeline: IncidentStateTimeline) => {
          return {
            stateId: timeline.incidentStateId,
            startsAt: timeline.startsAt,
            timeline: timeline,
          };
        },
      ),
    })[0]?.timeline;
  }

  /*
   * The row of an incident's state timeline it was first resolved with: the
   * first move into a state that counts as resolved (ResolvedState).
   */
  private getFirstResolutionRow(data: {
    incidentStates: Array<IncidentState>;
    incidentStateTimelines: Array<IncidentStateTimeline>;
  }): IncidentStateTimeline | undefined {
    return ResolvedStateUtil.getResolutionRows({
      list: StateListType.IncidentState,
      states: data.incidentStates,
      timeline: data.incidentStateTimelines.map(
        (timeline: IncidentStateTimeline) => {
          return {
            stateId: timeline.incidentStateId,
            startsAt: timeline.startsAt,
            timeline: timeline,
          };
        },
      ),
    })[0]?.timeline;
  }

  @CaptureSpan()
  public async refreshReminderSchedule(data: {
    incidentId: ObjectID;
    projectId: ObjectID;
  }): Promise<void> {
    const incident: Model | null = await this.findOneById({
      id: data.incidentId,
      select: {
        enableReminders: true,
        incidentSeverityId: true,
        labels: {
          _id: true,
        },
      },
      props: {
        isRoot: true,
      },
    });

    if (!incident) {
      return;
    }

    let nextReminderNotificationAt: Date | null = null;

    if (incident.enableReminders !== false) {
      const matchingRule: IncidentReminderRule | null =
        await IncidentReminderRuleService.findMatchingRule({
          projectId: data.projectId,
          incidentSeverityId: incident.incidentSeverityId,
          labelIds: incident.labels?.map((label: Label) => {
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
        !(await this.isIncidentResolved({ incidentId: data.incidentId }))
      ) {
        nextReminderNotificationAt = OneUptimeDate.addRemoveMinutes(
          OneUptimeDate.getCurrentDate(),
          intervalInMinutes,
        );
      }
    }

    await this.updateOneById({
      id: data.incidentId,
      data: {
        nextReminderNotificationAt: nextReminderNotificationAt,
      },
      props: {
        isRoot: true,
      },
    });
  }

  /*
   * Acknowledges the incident: moves it into its project's acknowledged
   * state - the first from the top flagged acknowledged. One that is
   * acknowledged already, or further along, is refused with a sentence that
   * says which (Common/Utils/AcknowledgedState) rather than moved back up
   * its list. The incident is read, and its state timeline row created,
   * with `props`: a person's props hold the acknowledge to their read of the
   * incident and their permission to create the row, and credit it to them;
   * root props credit `acknowledgedByUserId`.
   *
   * A person's acknowledge is the state timeline row created with their own
   * props: the dashboard creates it through the API, and Slack, Microsoft
   * Teams and OneUptime AI through WorkspaceMemberActions. What is left here
   * is OneUptime's own acknowledge, made once a responder has answered an
   * on-call page about the incident (UserOnCallLogTimelineService), which
   * says so by passing root props.
   */
  @CaptureSpan()
  public async acknowledgeIncident(data: {
    incidentId: ObjectID;
    acknowledgedByUserId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<Model> {
    const { incidentId, acknowledgedByUserId } = data;

    const incident: Model | null = await this.findOneById({
      id: incidentId,
      select: {
        projectId: true,
        incidentNumber: true,
        currentIncidentStateId: true,
      },
      props: data.props,
    });

    if (!incident || !incident.projectId) {
      throw new BadDataException("Incident not found.");
    }

    const incidentStates: Array<IncidentState> =
      await IncidentStateService.getAllIncidentStates({
        projectId: incident.projectId,
        props: {
          isRoot: true,
        },
      });

    const refusal: string | null = AcknowledgedStateUtil.getAcknowledgeRefusal({
      list: StateListType.IncidentState,
      states: incidentStates,
      stateId: incident.currentIncidentStateId,
      subject: "Incident",
    });

    if (refusal) {
      throw new BadDataException(refusal);
    }

    const incidentState: IncidentState | null =
      AcknowledgedStateUtil.getAcknowledgedState({
        list: StateListType.IncidentState,
        states: incidentStates,
      });

    if (!incidentState || !incidentState.id) {
      throw new BadDataException(
        "Acknowledged state not found for this project. Please add acknowledged state from settings.",
      );
    }

    const incidentStateTimeline: IncidentStateTimeline =
      new IncidentStateTimeline();
    incidentStateTimeline.projectId = incident.projectId;
    incidentStateTimeline.incidentId = incidentId;
    incidentStateTimeline.incidentStateId = incidentState.id;
    incidentStateTimeline.createdByUserId = acknowledgedByUserId;

    await IncidentStateTimelineService.create({
      data: incidentStateTimeline,
      props: data.props,
    });

    // store incident metric

    return incident;
  }

  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    /*
     * The incident's episode follows its episode membership: only
     * IncidentEpisodeMemberService moves it (EpisodeMembershipReference).
     */
    EpisodeMembershipReference.refuseWriteMadeInProject({
      payload: updateBy.data,
      props: updateBy.props,
      reference: INCIDENT_EPISODE_REFERENCE,
    });

    /*
     * Records which monitors the update takes off and puts on each incident,
     * the monitor status it writes, and whether the incident was resolved
     * before it, for onUpdateSuccess to decide what that does to the
     * monitors (updateMonitorsForIncidentEdit).
     */

    updateBy.query = applyIncidentSelfPrivacyFilter(
      updateBy.query,
      updateBy.props,
    );

    /*
     * Visible on Status Page and Private Incident as they are stored, and a
     * private incident hidden from status pages (StatusPageVisibility):
     * making an incident private switches Visible on Status Page off with
     * it, whoever writes it. Before anything below reads the update.
     */
    StatusPageVisibility.normalizeWrite(
      updateBy.data as unknown as Record<string, unknown>,
    );

    this.stripServiceOwnedScopeColumns(updateBy);

    /*
     * Before anything below adds values of its own to customFields (the
     * mapped values copied from monitors), so only what the caller wrote is
     * checked.
     */
    await this.validateCustomFieldValuesOnUpdate(updateBy);

    // Before the hooks below add a Pending of their own.
    const isCreatedNotificationResendRequested: boolean =
      this.isCreatedNotificationResendRequested(updateBy);

    await this.validateProjectScopedReferences(updateBy);

    /*
     * An update that writes the incident's state moves it, by the rule its
     * state timeline holds every move to (Common/Utils/StateMove): never
     * back up the project's list of incident states. Refused before anything is
     * written, with the timeline's own sentence - the state is recorded on
     * the timeline once the update is saved (onUpdateSuccess), and a write
     * the timeline then refused used to leave the record in a state its
     * timeline never held.
     */
    await StateMoveCheck.assertUpdateMovesAllowed({
      record: StateMoveRecord.Incident,
      updateBy: updateBy,
      stateKeys: CURRENT_STATE_KEYS,
      stateModelName: "Incident State",
      findRowsAndHold: (select: Select<Model>): Promise<Array<Model>> => {
        return this.findRowsAndHoldUpdateToThem(updateBy, select);
      },
      getProjectStates: (
        projectId: ObjectID,
      ): Promise<Array<IncidentState>> => {
        return IncidentStateService.getAllIncidentStates({
          projectId: projectId,
          props: {
            isRoot: true,
          },
        });
      },
    });

    const carryForward: UpdateCarryForward = {};

    const data: Dictionary<unknown> = updateBy.data as Dictionary<unknown>;

    /*
     * Only an update that sends the monitor list changes which monitors the
     * incident holds. One that sends just the monitor status (the API, the
     * CLI or a workflow) takes no monitor off: reading the missing list as
     * empty would restore every monitor, and walking it threw. A list set to
     * null is sent: TypeORM clears a many-to-many set to null, like [].
     */
    const isMonitorListUpdated: boolean = data["monitors"] !== undefined;

    if (
      isMonitorListUpdated ||
      updateBy.data.changeMonitorStatusTo ||
      updateBy.data.changeMonitorStatusToId
    ) {
      const incidentsToUpdate: Array<Model> =
        await this.findRowsAndHoldUpdateToThem(updateBy, {
          monitors: {
            _id: true,
          },
          projectId: true,
          changeMonitorStatusToId: true,
          holdsMonitors: true,
        });

      /*
       * The monitor status the update writes, in any shape the API accepts
       * (an id, a bare uuid string or a relation object), so the status an
       * update writes is never mistaken for one it leaves alone. Read under
       * both of its names, which must agree, so the status put on the
       * monitors is the one stored on the incident.
       */
      const newMonitorChangeStatusIdTo: ObjectID | undefined =
        RelationIdUtil.readConsistent(
          data,
          CHANGE_MONITOR_STATUS_KEYS,
          "Monitor Status",
        ) || undefined;

      const isChangeMonitorStatusToCleared: boolean =
        !newMonitorChangeStatusIdTo &&
        RelationIdUtil.isPresent(data, CHANGE_MONITOR_STATUS_KEYS);

      const monitorIdsAfterUpdate: Array<string> = isMonitorListUpdated
        ? this.getMonitorIdsInUpdate(data["monitors"])
        : [];

      for (const incident of incidentsToUpdate) {
        const storedMonitors: Array<Monitor> = incident.monitors || [];

        const storedMonitorIds: Array<string> = storedMonitors.map(
          (monitor: Monitor): string => {
            return this.getMonitorIdForComparison(monitor);
          },
        );

        const monitorsRemoved: Array<Monitor> = isMonitorListUpdated
          ? storedMonitors.filter((monitor: Monitor): boolean => {
              return !monitorIdsAfterUpdate.includes(
                this.getMonitorIdForComparison(monitor),
              );
            })
          : [];

        carryForward[incident.id!.toString()] = {
          monitorsRemoved: monitorsRemoved,
          /*
           * Read now, before the write: an update that resolves the incident
           * and takes a monitor off must still restore that monitor, and one
           * that reopens a resolved incident must not restore it twice.
           * After the write, the state no longer tells these cases apart.
           */
          isResolvedBeforeUpdate:
            monitorsRemoved.length > 0
              ? await this.isIncidentResolved({ incidentId: incident.id! })
              : undefined,
          holdsMonitorsBeforeUpdate: incident.holdsMonitors,
          monitorsAdded: monitorIdsAfterUpdate
            .filter((monitorId: string): boolean => {
              return !storedMonitorIds.includes(monitorId);
            })
            .map((monitorId: string): Monitor => {
              return new Monitor(new ObjectID(monitorId));
            }),
          oldChangeMonitorStatusIdTo: incident.changeMonitorStatusToId,
          newMonitorChangeStatusIdTo: newMonitorChangeStatusIdTo,
          isChangeMonitorStatusToCleared: isChangeMonitorStatusToCleared,
        };
      }
    }

    await this.recordStoredValuesBeforeUpdate(updateBy, carryForward);

    /*
     * Notifying subscribers that the incident was created
     * (shouldStatusPageSubscribersBeNotifiedOnIncidentCreated) is decided
     * when it is declared. An update that writes it - only root and master
     * admins can - leaves the 'created' message alone: re-sending the value
     * the incident holds used to send that message to every status page
     * again, and turning it on does not send a message the incident was
     * declared without. Turned off, a message still queued is skipped by
     * the job that would send it, which reads the flag. Retry, Resend and
     * the API's Pending are how the message is sent again.
     */

    await this.queueCreatedNotificationResendToAllStatusPagesIfRequested(
      updateBy,
    );

    /*
     * Retry or Resend - a user's Pending - over a notification that is
     * being sent would let a second run send it alongside, or be
     * overwritten when the send settles (SubscriberNotificationResendAccess).
     * 'Resend to all pages' above has refused that already, with its own
     * reason; the hooks below queue their own Pending only from a settled
     * state.
     */
    await SubscriberNotificationResendAccess.assertNotQueuedWhileBeingSent({
      modelType: Model,
      service: this,
      updateBy: updateBy,
      statusColumns: [
        "subscriberNotificationStatusOnIncidentCreated",
        "subscriberNotificationStatusOnPostmortemPublished",
      ],
    });

    await this.clearCreatedNotificationRecordOnResend({
      updateBy: updateBy,
      isResendRequested: isCreatedNotificationResendRequested,
    });

    await this.queueCreatedNotificationOnPublishIfRequested(updateBy);

    await this.applyStatusPageScopeToUpdate(updateBy, carryForward);

    /*
     * Re-apply mapped custom field values. Covers the Custom Fields modal
     * saving the whole bag back over a mapped value, and the incident's
     * monitors being added or removed — both change what a mapped field should
     * hold, and folding the answer into this payload keeps it one write with a
     * truthful audit entry.
     */
    await CustomFieldMappingService.applyMappingsToUpdate({
      definitionModelType: IncidentCustomField,
      updateBy: updateBy,
    });

    return {
      updateBy: updateBy,
      carryForward: carryForward,
    };
  }

  /*
   * The ids of the monitors an update's list holds, deduplicated and
   * lowercased like getMonitorIdForComparison. The list reaches the hook as
   * models, `{ _id }` objects, ObjectIDs or bare uuid strings (API update),
   * and comparing only `_id` read every bare id as a monitor taken off and
   * put back on again.
   */
  private getMonitorIdsInUpdate(monitors: unknown): Array<string> {
    const monitorIds: Array<string> = [];

    for (const monitorId of resolveReferenceIds(monitors)) {
      const normalizedMonitorId: string = monitorId
        .toString()
        .trim()
        .toLowerCase();

      if (!monitorIds.includes(normalizedMonitorId)) {
        monitorIds.push(normalizedMonitorId);
      }
    }

    return monitorIds;
  }

  // A monitor's id as getMonitorIdsInUpdate writes it, for comparing the two.
  private getMonitorIdForComparison(monitor: Monitor): string {
    return (monitor._id?.toString() || "").trim().toLowerCase();
  }

  /*
   * What onUpdateSuccess compares an update with: each incident it matches
   * as it is stored, read here, before the write, so a side effect follows a
   * real change only. Updates often write back what an incident holds - a
   * dashboard card sends every field it shows with each save, and an API
   * client or a workflow may write the whole incident. One read, of the
   * columns the update needs compared and no others, and only when it needs
   * any:
   *
   * - the severity, when the update writes one under either of its names. A
   *   severity change records itself in the incident feed, recalculates the
   *   SLA deadlines, re-matches the reminder rule and counts in the
   *   SeverityChange metric (ReferenceChange);
   * - the postmortem - its note, its Publish on Status Page switch and where
   *   its subscriber notification stands - when the update writes the note
   *   or the switch. Subscribers are told once, when an update publishes the
   *   postmortem, and the feed records a note that really changed
   *   (IncidentPostmortemPublication). The Edit Postmortem form sends the
   *   note with every save, so its being there is no news;
   * - the incident's Visible on Status Page and Private Incident, and where
   *   its postmortem's notification stands and why, when the update may show
   *   the incident (it switches Visible on Status Page on, or writes Private
   *   Incident off). A postmortem published while the incident was hidden
   *   was skipped for that reason, and showing the incident sends it then
   *   (IncidentPostmortemPublication.isShownByUpdate). The incident's
   *   Settings form sends both switches with every save, so only a hidden
   *   incident it shows counts. The postmortem's note is not read for this:
   *   the rare update that does show such an incident reads it once it is
   *   written;
   * - the title, root cause, description, remediation notes, labels and
   *   Send reminders switch the update writes. The "Incident updated" feed
   *   item records each one that really changed, and a labels change or the
   *   switch flipped matches the reminder rule again, which starts the
   *   reminder interval over (EventFieldChange). The Incident Details card
   *   sends the title, the severity and the labels with every save.
   */
  private async recordStoredValuesBeforeUpdate(
    updateBy: UpdateBy<Model>,
    carryForward: UpdateCarryForward,
  ): Promise<void> {
    const writtenSeverityId: ObjectID | null = RelationIdUtil.readConsistent(
      updateBy.data as unknown as Record<string, unknown>,
      SEVERITY_KEYS,
      "Incident Severity",
    );

    const isPostmortemWritten: boolean =
      IncidentPostmortemPublication.isWrittenBy(
        updateBy.data as unknown as Record<string, unknown>,
      );

    // Whether it may show the incident, and with it a postmortem that waits.
    const mayShowIncident: boolean =
      IncidentPostmortemPublication.mayShowIncident(
        updateBy.data as unknown as Record<string, unknown>,
      );

    // Either of the two, by the rule onUpdateSuccess acts on (isComparedBy).
    const isPostmortemCompared: boolean =
      IncidentPostmortemPublication.isComparedBy(
        updateBy.data as unknown as Record<string, unknown>,
      );

    const fieldsWritten: EventFieldSet = EventFieldChange.getFieldsWritten(
      updateBy.data as unknown as Record<string, unknown>,
    );

    const isFieldWritten: boolean = EventFieldChange.isAnySet(fieldsWritten);

    // The custom fields are one bag: it is read when the update writes it.
    const isCustomFieldsWritten: boolean =
      updateBy.data.customFields !== undefined;

    /*
     * The postmortem's status, when the update picks one (its feed line
     * follows a real change) or writes the note or the switch (OneUptime
     * moves the postmortem from where it was).
     */
    const isPostmortemStatusRead: boolean =
      isPostmortemWritten ||
      RelationIdUtil.isPresent(
        updateBy.data as unknown as Record<string, unknown>,
        POSTMORTEM_STATUS_KEYS,
      );

    if (
      !writtenSeverityId &&
      !isPostmortemCompared &&
      !isFieldWritten &&
      !isCustomFieldsWritten &&
      !isPostmortemStatusRead
    ) {
      return;
    }

    const select: Select<Model> = {
      _id: true,
      ...(writtenSeverityId
        ? {
            incidentSeverityId: true,
          }
        : {}),
      ...(isPostmortemWritten
        ? {
            postmortemNote: true,
            showPostmortemOnStatusPage: true,
          }
        : {}),
      ...(isPostmortemCompared
        ? {
            subscriberNotificationStatusOnPostmortemPublished: true,
          }
        : {}),
      ...(isPostmortemStatusRead
        ? {
            postmortemStatusId: true,
          }
        : {}),
      ...(mayShowIncident
        ? {
            isVisibleOnStatusPage: true,
            isPrivate: true,
            subscriberNotificationStatusMessageOnPostmortemPublished: true,
          }
        : {}),
      ...(EventFieldChange.getSelect(fieldsWritten) as Select<Model>),
      ...(isCustomFieldsWritten
        ? {
            customFields: true,
          }
        : {}),
    };

    const incidents: Array<Model> = await this.findIncidentsForUpdateHook({
      updateBy: updateBy,
      select: select,
    });

    for (const incident of incidents) {
      if (!incident.id) {
        continue;
      }

      const incidentId: string = incident.id.toString();

      carryForward[incidentId] = {
        monitorsRemoved: [],
        monitorsAdded: [],
        oldChangeMonitorStatusIdTo: undefined,
        newMonitorChangeStatusIdTo: undefined,
        ...carryForward[incidentId],
        ...(writtenSeverityId
          ? {
              severityIdBeforeUpdate: incident.incidentSeverityId
                ? incident.incidentSeverityId.toString()
                : null,
            }
          : {}),
        ...(isPostmortemStatusRead
          ? {
              postmortemStatusIdBeforeUpdate: incident.postmortemStatusId
                ? incident.postmortemStatusId.toString()
                : null,
            }
          : {}),
        ...(isPostmortemCompared
          ? {
              postmortemBeforeUpdate: {
                ...(isPostmortemWritten
                  ? {
                      showPostmortemOnStatusPage:
                        incident.showPostmortemOnStatusPage,
                      postmortemNote: incident.postmortemNote,
                    }
                  : {}),
                subscriberNotificationStatusOnPostmortemPublished:
                  incident.subscriberNotificationStatusOnPostmortemPublished,
                ...(mayShowIncident
                  ? {
                      isVisibleOnStatusPage: incident.isVisibleOnStatusPage,
                      isPrivate: incident.isPrivate,
                      subscriberNotificationStatusMessageOnPostmortemPublished:
                        incident.subscriberNotificationStatusMessageOnPostmortemPublished,
                    }
                  : {}),
              },
            }
          : {}),
        ...(isFieldWritten
          ? {
              valuesBeforeUpdate: EventFieldChange.getValuesBeforeUpdate({
                record: incident,
                fields: fieldsWritten,
              }),
            }
          : {}),
        ...(isCustomFieldsWritten
          ? {
              customFieldsBeforeUpdate:
                (incident.customFields as JSONObject | undefined) || null,
            }
          : {}),
      };
    }
  }

  /*
   * A private incident is hidden from every status page (StatusPageVisibility),
   * so an update that turns Visible on Status Page on and leaves Private
   * Incident as it is shows only the incidents that are not private - the
   * same as the incident's Settings form, which sends both switches with
   * every save, has always done. It holds whoever writes: the API,
   * Terraform, a workflow.
   *
   * Each incident is decided by itself, by the database, in its own row's
   * write (DatabaseService.getRowWriteSql): Visible on Status Page is stored
   * on only while the incident is not private as it is then, so no privacy
   * write landing at the same moment - a privacy rule, another editor -
   * leaves both on. What the write stored is what the workflow trigger, the
   * realtime event, the audit log and the incident's images are decided by.
   * No earlier read, and no other incident, decides it. Every status page
   * read and subscriber job leaves a private incident out whatever its
   * switch says.
   */
  protected override getRowWriteSql(
    data: PartialEntity<Model>,
  ): Dictionary<string> {
    return StatusPageVisibilityQuery.getRowWriteSql(
      data as unknown as Record<string, unknown>,
    );
  }

  /*
   * The incidents an update writes, as they are stored, for the hooks below
   * that decide what else joins the update - the ones its caller may write,
   * with the update held to them (findRowsAndHoldUpdateToThem), so no
   * incident is written that those hooks did not see.
   *
   * Read as root: the answer only decides which columns join this update, and
   * the update itself is still checked against the caller's permissions
   * afterwards. Reading with the caller's props would fail the whole edit for
   * a role that may edit incidents but not read these columns. The query
   * carries the caller's privacy filter (applyIncidentSelfPrivacyFilter), and
   * a request for another project's incident id reads nothing, so it is
   * answered with the usual "nothing updated" rather than that incident's
   * state.
   */
  private async findIncidentsForUpdateHook(data: {
    updateBy: UpdateBy<Model>;
    select: Select<Model>;
  }): Promise<Array<Model>> {
    return await this.findRowsAndHoldUpdateToThem(data.updateBy, data.select);
  }

  /*
   * CUSTOM FIELD VALUES must fit their fields: a Number field holds a number,
   * a Dropdown one of its options (CustomFieldValueValidator has the rules).
   *
   * Only for writes a user or an API key makes. Root writes - the server's
   * own, such as values copied from monitors or an incident template - are
   * trusted, and the mapped values are added after this runs, so they never
   * reach it. Only the keys a write changes are checked, so a value stored
   * before these checks, or a dropdown option removed since, does not stop
   * someone saving the rest of the card.
   *
   * "Required on create" is not enforced here: incidents created by
   * monitors, the API, Slack, Microsoft Teams or AI cannot fill in a form.
   */
  private async getCustomFieldDefinitionsForValidation(
    projectId: ObjectID,
  ): Promise<Array<CustomFieldDefinitionInOrder>> {
    const definitions: Array<IncidentCustomField> =
      await IncidentCustomFieldService.findBy({
        query: {
          projectId: projectId,
        },
        select: {
          name: true,
          customFieldType: true,
          dropdownOptions: true,
          // The order the Custom Fields card shows them in, for the feed.
          sortOrder: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    const result: Array<CustomFieldDefinitionInOrder> = [];

    for (const definition of definitions) {
      if (typeof definition.name !== "string") {
        continue;
      }

      result.push({
        name: definition.name,
        customFieldType: definition.customFieldType,
        dropdownOptions: definition.dropdownOptions,
        sortOrder: definition.sortOrder,
      });
    }

    return result;
  }

  /*
   * The "updated" feed item's lines for the custom fields an update changed
   * (CustomFieldFeedChange): against the bag the incident held before the
   * write, read when the update wrote one. Empty when it wrote none, or
   * changed none - or when the bag before it was not read (an incident the
   * read before the write did not see), so nothing is said that may not be
   * so.
   */
  private async getCustomFieldsFeedMarkdown(data: {
    projectId: ObjectID;
    written: unknown;
    carryForward: UpdateCarryForward[string] | undefined;
  }): Promise<MarkdownText> {
    if (
      data.written === undefined ||
      !data.carryForward ||
      data.carryForward.customFieldsBeforeUpdate === undefined
    ) {
      return FeedMarkdown.empty();
    }

    // In the Custom Fields card's order: the feed lists them as it does.
    const definitions: Array<CustomFieldDefinition> =
      sortCustomFieldDefinitions(
        await this.getCustomFieldDefinitionsForValidation(data.projectId),
      );

    return CustomFieldFeedChange.getFeedMarkdown({
      changes: CustomFieldFeedChange.getChanges({
        written: data.written,
        before: data.carryForward.customFieldsBeforeUpdate,
        definitions: definitions,
      }),
      definitions: definitions,
    });
  }

  private hasCustomFieldValuesToValidate(customFields: unknown): boolean {
    return (
      customFields !== null &&
      typeof customFields === "object" &&
      !Array.isArray(customFields) &&
      Object.keys(customFields as JSONObject).length > 0
    );
  }

  private throwIfCustomFieldValuesInvalid(
    errors: Array<CustomFieldValueValidationError>,
  ): void {
    if (errors.length > 0) {
      throw new BadDataException(
        formatCustomFieldValueValidationErrors(errors),
      );
    }
  }

  private async validateCustomFieldValuesOnCreate(data: {
    createBy: CreateBy<Model>;
    projectId: ObjectID;
  }): Promise<void> {
    const customFields: unknown = data.createBy.data.customFields;

    if (
      data.createBy.props.isRoot ||
      !data.projectId ||
      !this.hasCustomFieldValuesToValidate(customFields)
    ) {
      return;
    }

    this.throwIfCustomFieldValuesInvalid(
      validateCustomFieldValues({
        definitions: await this.getCustomFieldDefinitionsForValidation(
          data.projectId,
        ),
        customFields: customFields,
        storedCustomFields: {},
      }),
    );
  }

  /*
   * Checked against each incident the update writes, because what counts as
   * changed depends on what that incident already holds.
   */
  private async validateCustomFieldValuesOnUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    const customFields: unknown = updateBy.data.customFields;

    if (
      updateBy.props.isRoot ||
      !this.hasCustomFieldValuesToValidate(customFields)
    ) {
      return;
    }

    const incidents: Array<Model> = await this.findIncidentsForUpdateHook({
      updateBy: updateBy,
      select: {
        _id: true,
        projectId: true,
        customFields: true,
      },
    });

    const definitionsByProject: Map<
      string,
      Array<CustomFieldDefinition>
    > = new Map<string, Array<CustomFieldDefinition>>();

    for (const incident of incidents) {
      if (!incident.projectId) {
        continue;
      }

      const projectKey: string = incident.projectId.toString();

      if (!definitionsByProject.has(projectKey)) {
        definitionsByProject.set(
          projectKey,
          await this.getCustomFieldDefinitionsForValidation(incident.projectId),
        );
      }

      this.throwIfCustomFieldValuesInvalid(
        validateCustomFieldValues({
          definitions: definitionsByProject.get(projectKey)!,
          customFields: customFields,
          storedCustomFields: incident.customFields,
        }),
      );
    }
  }

  /*
   * isScopedToStatusPages and statusPagesNotifiedOnCreation are this
   * service's to write. A client value for either is dropped before any hook
   * runs, so what the hooks write is all that is written: the flag is derived
   * from statusPages (applyStatusPageScopeToUpdate), and the record is the
   * notification job's - a client must not be able to seed it and so keep
   * pages from ever hearing about the incident, or clear it and have them
   * told twice. Root (internal) callers keep the record they send.
   */
  private stripServiceOwnedScopeColumns(updateBy: UpdateBy<Model>): void {
    const data: Dictionary<unknown> = updateBy.data as Dictionary<unknown>;

    delete data["isScopedToStatusPages"];

    if (!updateBy.props.isRoot) {
      delete data["statusPagesNotifiedOnCreation"];
    }
  }

  /*
   * Whether an update itself asks for the 'created' notification to go out
   * again: it sets the status to Pending - the API route of resending it,
   * and the dashboard's Retry - or asks for it to be sent to every status
   * page again (IncidentCreatedResend, the dashboard's Resend). Read before
   * any hook adds a Pending of its own.
   *
   * Writing shouldStatusPageSubscribersBeNotifiedOnIncidentCreated is no
   * such request, whatever its value: a client writing the whole incident
   * back sends it as true, and that emptied the record of told pages and
   * sent the message to every page again.
   */
  private isCreatedNotificationResendRequested(
    updateBy: UpdateBy<Model>,
  ): boolean {
    return (
      updateBy.data.subscriberNotificationStatusOnIncidentCreated ===
        StatusPageSubscriberNotificationStatus.Pending ||
      IncidentCreatedResend.isRequested(updateBy.miscDataProps)
    );
  }

  /*
   * 'Resend to all pages' (see IncidentCreatedResend): the 'created'
   * notification goes back to Pending with a message saying so, and
   * clearCreatedNotificationRecordOnResend empties its record of told pages
   * in the same write, so the job sends it to every page the incident
   * reaches now - after a failure too, where a plain Retry would resume.
   *
   * Everything is written into the caller's own update, so it lands with the
   * rest of it or not at all, and the column check that runs after this hook
   * still decides whether the caller may write the status. That check is
   * also made here first, before the incidents are read: the refusals below
   * depend on the notification's state, and a caller who may not send it
   * again is told only that. The incidents are then read with the caller's
   * own permissions (and the privacy filter already on the query), so an
   * incident they cannot see never decides the answer; when they can see
   * none of those the update matches, nothing is queued.
   *
   * Refused - with the reason, rather than silently dropped, because asking
   * for it is the whole point of the request - when any matched incident's
   * notification did not go out (Skipped) or is on its way (Pending,
   * InProgress), and when the same update sets the status to anything but
   * Pending.
   */
  private async queueCreatedNotificationResendToAllStatusPagesIfRequested(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    if (!IncidentCreatedResend.isRequested(updateBy.miscDataProps)) {
      return;
    }

    const requestedStatus: unknown =
      updateBy.data.subscriberNotificationStatusOnIncidentCreated;

    if (
      requestedStatus !== undefined &&
      requestedStatus !== StatusPageSubscriberNotificationStatus.Pending
    ) {
      throw new BadDataException(
        IncidentCreatedResend.conflictingStatusMessage,
      );
    }

    SubscriberNotificationResendAccess.assertCallerMayUpdateColumns({
      modelType: Model,
      columns: {
        subscriberNotificationStatusOnIncidentCreated:
          StatusPageSubscriberNotificationStatus.Pending,
        subscriberNotificationStatusMessage:
          IncidentCreatedResend.queuedMessage,
        statusPagesNotifiedOnCreation: [],
      },
      props: updateBy.props,
      refusal: IncidentCreatedResend.noPermissionMessage,
    });

    const incidents: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
        subscriberNotificationStatusOnIncidentCreated: true,
      },
    );

    for (const incident of incidents) {
      const refusal: string | null = IncidentCreatedResend.getRefusalReason(
        incident.subscriberNotificationStatusOnIncidentCreated,
      );

      if (refusal) {
        throw new BadDataException(refusal);
      }
    }

    if (incidents.length === 0) {
      return;
    }

    updateBy.data.subscriberNotificationStatusOnIncidentCreated =
      StatusPageSubscriberNotificationStatus.Pending;

    if (updateBy.data.subscriberNotificationStatusMessage === undefined) {
      updateBy.data.subscriberNotificationStatusMessage =
        IncidentCreatedResend.queuedMessage;
    }
  }

  /*
   * A resend asked for by the update itself (see
   * isCreatedNotificationResendRequested) goes to every status page, as it
   * always did. The job skips the pages in its record of told pages
   * (Incident.statusPagesNotifiedOnCreation), so without this a resend of a
   * notification that went out would reach nobody: the record is emptied in
   * the same write.
   *
   * It is kept in three cases:
   * - Failed: Retry resumes where the failed send stopped, so the pages it
   *   told are not told twice - unless the update asks for it to go to every
   *   page again (IncidentCreatedResend), which is what that request is for;
   * - Pending or InProgress: the notification is on its way already, and its
   *   record is what keeps a send queued for added pages from reaching the
   *   pages told before (IncidentCreatedResend refuses these);
   * - a root caller that writes the record itself.
   *
   * An update matching several incidents empties the record when any of them
   * would otherwise be resent to nobody, because the write applies the same
   * data to all of them.
   */
  private async clearCreatedNotificationRecordOnResend(data: {
    updateBy: UpdateBy<Model>;
    isResendRequested: boolean;
  }): Promise<void> {
    const updateBy: UpdateBy<Model> = data.updateBy;

    if (!data.isResendRequested) {
      return;
    }

    if (
      (updateBy.data as Dictionary<unknown>)[
        "statusPagesNotifiedOnCreation"
      ] !== undefined
    ) {
      return;
    }

    if (IncidentCreatedResend.isRequested(updateBy.miscDataProps)) {
      /*
       * Queued for every page by
       * queueCreatedNotificationResendToAllStatusPagesIfRequested, which
       * left the status alone when the caller can see none of the incidents
       * the update matches: nothing to read to decide.
       */
      if (
        updateBy.data.subscriberNotificationStatusOnIncidentCreated ===
        StatusPageSubscriberNotificationStatus.Pending
      ) {
        updateBy.data.statusPagesNotifiedOnCreation = [];
      }

      return;
    }

    const incidents: Array<Model> = await this.findIncidentsForUpdateHook({
      updateBy: updateBy,
      select: {
        _id: true,
        subscriberNotificationStatusOnIncidentCreated: true,
      },
    });

    const someIncidentWouldReachNobody: boolean = incidents.some(
      (incident: Model): boolean => {
        return ![
          StatusPageSubscriberNotificationStatus.Failed,
          StatusPageSubscriberNotificationStatus.Pending,
          StatusPageSubscriberNotificationStatus.InProgress,
        ].includes(
          incident.subscriberNotificationStatusOnIncidentCreated as StatusPageSubscriberNotificationStatus,
        );
      },
    );

    if (someIncidentWouldReachNobody) {
      updateBy.data.statusPagesNotifiedOnCreation = [];
    }
  }

  /*
   * Publishing a hidden incident can announce it: when the editor turns
   * 'Visible on Status Page' on and ticks "Notify subscribers that this
   * incident was created" (see IncidentCreatedRenotify), the incident's
   * 'created' notification goes back to Pending, and the
   * Incident:SendNotificationToSubscribers job sends it now that the incident
   * is visible - to the pages its record of told pages does not list, so an
   * incident whose notification went out before it was hidden tells only the
   * pages added while it was hidden.
   *
   * It only ever re-queues a notification with someone left to tell, for an
   * incident that is hidden today, not private, and meant to notify on
   * creation, so a stray request cannot email subscribers twice or break a
   * deliberate "don't notify". The status is written into this same update,
   * so it lands together with the visibility change or not at all. The
   * column (and its message) are computed, but their update ACL lists the
   * incident roles, so a non-root edit still passes the column check that
   * runs after this hook.
   *
   * An update that sets the status itself - the API route of resetting it to
   * Pending - is left alone. Notifying on creation is read as the update
   * leaves it, so one that turns it off in the same write queues nothing.
   * An update that matches several incidents queues only when every one of
   * them qualifies, because the write applies the same data to all of them.
   */
  private async queueCreatedNotificationOnPublishIfRequested(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    if (!IncidentCreatedRenotify.isRequested(updateBy.miscDataProps)) {
      return;
    }

    if (updateBy.data.isVisibleOnStatusPage !== true) {
      return;
    }

    if (
      updateBy.data.subscriberNotificationStatusOnIncidentCreated !== undefined
    ) {
      return;
    }

    const incidents: Array<Model> = await this.findIncidentsForUpdateHook({
      updateBy: updateBy,
      select: {
        _id: true,
        isVisibleOnStatusPage: true,
        isPrivate: true,
        subscriberNotificationStatusOnIncidentCreated: true,
        shouldStatusPageSubscribersBeNotifiedOnIncidentCreated: true,
        statusPagesNotifiedOnCreation: true,
        statusPages: {
          _id: true,
        },
      },
    });

    if (incidents.length === 0) {
      return;
    }

    const everyIncidentQualifies: boolean = incidents.every(
      (incident: Model): boolean => {
        return IncidentCreatedRenotify.canRenotifyOnPublish({
          isVisibleOnStatusPage: incident.isVisibleOnStatusPage,
          isPrivate:
            updateBy.data.isPrivate !== undefined &&
            updateBy.data.isPrivate !== null
              ? (updateBy.data.isPrivate as boolean)
              : incident.isPrivate,
          subscriberNotificationStatusOnIncidentCreated:
            incident.subscriberNotificationStatusOnIncidentCreated,
          // As this update leaves it, like the privacy above.
          shouldStatusPageSubscribersBeNotifiedOnIncidentCreated:
            this.getValueAfterUpdate(
              updateBy.data
                .shouldStatusPageSubscribersBeNotifiedOnIncidentCreated,
              incident.shouldStatusPageSubscribersBeNotifiedOnIncidentCreated,
            ),
          // The pages it is limited to once this update is written.
          statusPages:
            updateBy.data.statusPages !== undefined
              ? updateBy.data.statusPages
              : incident.statusPages,
          statusPagesNotifiedOnCreation: incident.statusPagesNotifiedOnCreation,
        });
      },
    );

    if (!everyIncidentQualifies) {
      logger.debug(
        `Not re-queueing the incident created notification on publish: ${incidents.length} incident(s) matched and not all of them were hidden, set to notify subscribers and had subscribers left to tell.`,
      );
      return;
    }

    updateBy.data.subscriberNotificationStatusOnIncidentCreated =
      StatusPageSubscriberNotificationStatus.Pending;
    updateBy.data.subscriberNotificationStatusMessage =
      IncidentCreatedRenotify.queuedMessage;
  }

  /*
   * The status pages a new incident is limited to (Incident.statusPages), and
   * the two columns that follow from them.
   *
   * isScopedToStatusPages is derived from the list, whatever the caller sent
   * for it. Nobody may create the column, so a person's value is dropped
   * before the hooks run (#8907), but OneUptime's own creates and a server
   * admin's are not asked - and a scoped flag with no pages hides the
   * incident from every status page.
   *
   * statusPagesNotifiedOnCreation is the created-notification job's record of
   * the pages it told. A client must not be able to seed it and so keep pages
   * from ever hearing about the incident; only root (internal) callers keep
   * what they send.
   *
   * The pages a non-root caller picks must be pages they can read (see
   * StatusPageReadAccess), except the pages of an incident template they can
   * read: the dashboard fills a template's pages in for everyone who declares
   * from it, which is what the template is for. Pages copied from a template
   * on the server are not the caller's pick. That is checked once the pages
   * are known to be the project's (assertCallerCanPickStatusPagesOnCreate).
   *
   * `isScopedToNothingByTemplate`: declared through the API from a template
   * whose status pages were all deleted. The incident is scoped with no
   * pages - hidden from every status page - rather than unscoped.
   */
  private applyStatusPageScopeToCreate(data: {
    createBy: CreateBy<Model>;
    isScopedToNothingByTemplate?: boolean | undefined;
  }): void {
    const createBy: CreateBy<Model> = data.createBy;

    if (!createBy.props.isRoot) {
      delete createBy.data.statusPagesNotifiedOnCreation;
    }

    const statusPageIds: Array<string> =
      IncidentScopeAddedPagesNotification.normalizeStatusPageIds(
        createBy.data.statusPages,
      );

    if (
      createBy.data.statusPages !== undefined &&
      createBy.data.statusPages !== null
    ) {
      createBy.data.statusPages = this.toStatusPageStubs(statusPageIds);
    }

    createBy.data.isScopedToStatusPages =
      statusPageIds.length > 0 || data.isScopedToNothingByTemplate === true;
  }

  /*
   * The pages a non-root caller picks for a new incident must be pages they
   * can read (see applyStatusPageScopeToCreate). Runs after the project check,
   * so another project's page, or one that does not exist, is reported as
   * such rather than as a page the caller cannot read.
   */
  private async assertCallerCanPickStatusPagesOnCreate(data: {
    createBy: CreateBy<Model>;
    projectId: ObjectID;
    statusPagesFromCaller: boolean;
  }): Promise<void> {
    const createBy: CreateBy<Model> = data.createBy;

    const statusPageIds: Array<string> =
      IncidentScopeAddedPagesNotification.normalizeStatusPageIds(
        createBy.data.statusPages,
      );

    if (
      createBy.props.isRoot ||
      !data.statusPagesFromCaller ||
      statusPageIds.length === 0
    ) {
      return;
    }

    const readableStatusPageIds: Array<string> =
      await StatusPageReadAccess.getReadableStatusPageIds({
        statusPageIds: statusPageIds,
        props: createBy.props,
      });

    let unreadableStatusPageIds: Array<string> = statusPageIds.filter(
      (id: string): boolean => {
        return !readableStatusPageIds.includes(id);
      },
    );

    if (unreadableStatusPageIds.length > 0) {
      const templateStatusPageIds: Array<string> =
        await this.getStatusPageIdsOfTemplatesReadableByCaller({
          projectId: data.projectId,
          props: createBy.props,
        });

      unreadableStatusPageIds = unreadableStatusPageIds.filter(
        (id: string): boolean => {
          return !templateStatusPageIds.includes(id);
        },
      );
    }

    if (unreadableStatusPageIds.length > 0) {
      throw new NotAuthorizedException(
        StatusPageReadAccess.getRefusalMessage("incident"),
      );
    }
  }

  /*
   * The status pages the incident templates the caller can read are limited
   * to. Such a page may be picked for a new incident without reading it:
   * declaring from the template picks it anyway. The templates are read with
   * the caller's permissions (and labels); their pages as root. A caller who
   * cannot read templates at all gets none.
   */
  private async getStatusPageIdsOfTemplatesReadableByCaller(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<string>> {
    let templates: Array<IncidentTemplate> = [];

    try {
      templates = await IncidentTemplateService.findBy({
        query: {
          projectId: data.projectId,
        },
        select: {
          _id: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: data.props,
      });
    } catch (err) {
      // No access to templates (or not on a plan that has them): no pages.
      logger.debug(
        `Could not read the caller's incident templates while checking the status pages of a new incident: ${err}`,
      );
      return [];
    }

    if (templates.length === 0) {
      return [];
    }

    const templatesWithPages: Array<IncidentTemplate> =
      await IncidentTemplateService.findBy({
        query: {
          _id: QueryHelper.any(
            templates.map((template: IncidentTemplate): string => {
              return template.id!.toString();
            }),
          ),
          projectId: data.projectId,
        },
        select: {
          _id: true,
          statusPages: {
            _id: true,
          },
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    return IncidentScopeAddedPagesNotification.normalizeStatusPageIds(
      templatesWithPages.flatMap(
        (template: IncidentTemplate): Array<StatusPage> => {
          return template.statusPages || [];
        },
      ),
    );
  }

  /*
   * The status pages an incident is limited to, on update. Everything that
   * follows from a write to Incident.statusPages happens here, in the
   * caller's own update, so the list, the flag and a re-queued notification
   * land together or not at all:
   *
   * - isScopedToStatusPages is derived from the list the update writes (a
   *   value the caller sent for it was dropped by
   *   stripServiceOwnedScopeColumns). Nothing else ever sets it, and it is
   *   never recomputed when join rows disappear: deleting the only page an
   *   incident is scoped to leaves it scoped to nothing, hidden from every
   *   page, rather than widened to all of them;
   * - a non-root caller's list is topped up with the pages the incident is
   *   scoped to that the caller cannot read. Status pages are label-scoped,
   *   so an editor may see only some of an incident's pages, and a list write
   *   replaces the whole list (the dashboard sends back what the editor
   *   sees). Without this, saving the incident would silently drop every page
   *   the editor was not shown;
   * - the pages a non-root caller adds must be pages they can read (see
   *   StatusPageReadAccess);
   * - with IncidentScopeAddedPagesNotification requested, the 'created'
   *   notification is queued again for the pages the update adds;
   * - what was added and removed is carried forward for the feed item
   *   onUpdateSuccess writes, and so is whether the notification was on its
   *   way already, which onUpdateSuccess checks again once the pages are
   *   written.
   *
   * The flag and the notification columns are computed, but their update
   * access control lists every role that may edit statusPages, so a non-root
   * edit passes the column check that runs after this hook.
   */
  private async applyStatusPageScopeToUpdate(
    updateBy: UpdateBy<Model>,
    carryForward: UpdateCarryForward,
  ): Promise<void> {
    const data: Dictionary<unknown> = updateBy.data as Dictionary<unknown>;

    if (data["statusPages"] === undefined) {
      return;
    }

    const incidents: Array<Model> = await this.findIncidentsForUpdateHook({
      updateBy: updateBy,
      select: {
        _id: true,
        statusPages: {
          _id: true,
        },
        isVisibleOnStatusPage: true,
        isPrivate: true,
        subscriberNotificationStatusOnIncidentCreated: true,
        shouldStatusPageSubscribersBeNotifiedOnIncidentCreated: true,
        statusPagesNotifiedOnCreation: true,
      },
    });

    const requestedStatusPageIds: Array<string> =
      IncidentScopeAddedPagesNotification.normalizeStatusPageIds(
        data["statusPages"],
      );

    const hiddenStatusPageIds: Array<string> = updateBy.props.isRoot
      ? []
      : await this.getScopedStatusPageIdsHiddenFromCaller({
          incidents: incidents,
          props: updateBy.props,
        });

    const statusPageIds: Array<string> = [
      ...requestedStatusPageIds,
      ...hiddenStatusPageIds.filter((id: string) => {
        return !requestedStatusPageIds.includes(id);
      }),
    ];

    if (!updateBy.props.isRoot) {
      await StatusPageReadAccess.assertCallerCanPickStatusPages({
        statusPageIds: this.getStatusPageIdsAddedToAny({
          incidents: incidents,
          statusPageIds: statusPageIds,
        }),
        props: updateBy.props,
        subject: "incident",
      });
    }

    data["statusPages"] = this.toStatusPageStubs(statusPageIds);
    data["isScopedToStatusPages"] = statusPageIds.length > 0;

    const decisions: Array<AddedStatusPagesDecision> = [];

    for (const incident of incidents) {
      const incidentId: string = incident.id!.toString();

      const change: StatusPageScopeChange =
        IncidentScopeAddedPagesNotification.getScopeChange({
          before: incident.statusPages,
          after: statusPageIds,
        });

      const action: IncidentScopeAddedPagesNotificationAction =
        IncidentScopeAddedPagesNotification.getAction({
          addedStatusPageIds: change.addedStatusPageIds,
          incident: {
            subscriberNotificationStatusOnIncidentCreated:
              incident.subscriberNotificationStatusOnIncidentCreated,
            shouldStatusPageSubscribersBeNotifiedOnIncidentCreated:
              this.getValueAfterUpdate(
                updateBy.data
                  .shouldStatusPageSubscribersBeNotifiedOnIncidentCreated,
                incident.shouldStatusPageSubscribersBeNotifiedOnIncidentCreated,
              ),
            isVisibleOnStatusPage: this.getValueAfterUpdate(
              updateBy.data.isVisibleOnStatusPage,
              incident.isVisibleOnStatusPage,
            ),
            isPrivate: this.getValueAfterUpdate(
              updateBy.data.isPrivate,
              incident.isPrivate,
            ),
            statusPagesNotifiedOnCreation:
              incident.statusPagesNotifiedOnCreation,
          },
        });

      carryForward[incidentId] = {
        monitorsRemoved: [],
        monitorsAdded: [],
        oldChangeMonitorStatusIdTo: undefined,
        newMonitorChangeStatusIdTo: undefined,
        ...carryForward[incidentId],
        statusPageScopeChange: {
          ...change,
          isScoped: statusPageIds.length > 0,
          notificationQueued: false,
          /*
           * On its way already, and nothing in this update sets the status:
           * onUpdateSuccess makes sure the send did not finish without the
           * added pages in the meantime.
           */
          notificationAlreadyQueued:
            action ===
              IncidentScopeAddedPagesNotificationAction.AlreadyQueued &&
            updateBy.data.subscriberNotificationStatusOnIncidentCreated ===
              undefined,
        },
      };

      decisions.push({
        incidentId: incidentId,
        action: action,
        recordToSeed:
          action === IncidentScopeAddedPagesNotificationAction.Queue
            ? IncidentScopeAddedPagesNotification.getRecordToSeedOnQueue({
                statusPagesNotifiedOnCreation:
                  incident.statusPagesNotifiedOnCreation,
                statusPageIdsBeforeUpdate: incident.statusPages,
              })
            : undefined,
      });
    }

    this.queueCreatedNotificationForAddedStatusPagesIfRequested({
      updateBy: updateBy,
      decisions: decisions,
      carryForward: carryForward,
    });
  }

  /*
   * The pages an update writing `statusPageIds` adds to at least one of the
   * incidents it matches.
   */
  private getStatusPageIdsAddedToAny(data: {
    incidents: Array<Model>;
    statusPageIds: Array<string>;
  }): Array<string> {
    const added: Array<string> = [];

    for (const incident of data.incidents) {
      for (const id of IncidentScopeAddedPagesNotification.getScopeChange({
        before: incident.statusPages,
        after: data.statusPageIds,
      }).addedStatusPageIds) {
        if (!added.includes(id)) {
          added.push(id);
        }
      }
    }

    return added;
  }

  /*
   * Adding status pages to an incident's scope can tell them the incident was
   * created: with IncidentScopeAddedPagesNotification requested, the 'created'
   * notification goes back to Pending, and the job sends it to the pages it
   * has no record of telling (Incident.statusPagesNotifiedOnCreation). See
   * IncidentScopeAddedPagesNotification.getAction for when it applies.
   *
   * A notification that was never sent has no record yet, so the pages the
   * incident was limited to before are written in as the record in the same
   * write (getRecordToSeedOnQueue): the job then tells only the added pages.
   *
   * An update that sets the status itself - the API route of resetting it to
   * Pending, or publishing a hidden incident - is left alone. Notifying on
   * creation is read as the update leaves it, like the visibility and the
   * privacy. An update that matches several incidents queues only when it
   * may for every one of them, because the write applies the same data to
   * all. For the same reason it cannot write a record that differs between
   * them, or overwrite the record of an incident that has one, and is refused
   * instead.
   */
  private queueCreatedNotificationForAddedStatusPagesIfRequested(data: {
    updateBy: UpdateBy<Model>;
    decisions: Array<AddedStatusPagesDecision>;
    carryForward: UpdateCarryForward;
  }): void {
    const updateBy: UpdateBy<Model> = data.updateBy;

    if (
      !IncidentScopeAddedPagesNotification.isRequested(updateBy.miscDataProps)
    ) {
      return;
    }

    if (
      updateBy.data.subscriberNotificationStatusOnIncidentCreated !== undefined
    ) {
      return;
    }

    const actions: Array<IncidentScopeAddedPagesNotificationAction> =
      data.decisions.map(
        (
          decision: AddedStatusPagesDecision,
        ): IncidentScopeAddedPagesNotificationAction => {
          return decision.action;
        },
      );

    if (!actions.includes(IncidentScopeAddedPagesNotificationAction.Queue)) {
      return;
    }

    const everyIncidentMayQueue: boolean = actions.every(
      (action: IncidentScopeAddedPagesNotificationAction): boolean => {
        return (
          action === IncidentScopeAddedPagesNotificationAction.Queue ||
          action === IncidentScopeAddedPagesNotificationAction.AlreadyQueued
        );
      },
    );

    if (!everyIncidentMayQueue) {
      logger.debug(
        `Not queueing the incident created notification for added status pages: ${actions.length} incident(s) matched and not all of them gained status pages and may be announced.`,
      );
      return;
    }

    const recordsToSeed: Array<Array<string>> = data.decisions
      .map((decision: AddedStatusPagesDecision): Array<string> | undefined => {
        return decision.recordToSeed;
      })
      .filter((record: Array<string> | undefined): boolean => {
        return record !== undefined;
      }) as Array<Array<string>>;

    if (recordsToSeed.length > 0) {
      const recordToSeed: Array<string> = recordsToSeed[0]!;

      const everyIncidentTakesTheSameRecord: boolean =
        recordsToSeed.length === data.decisions.length &&
        recordsToSeed.every((record: Array<string>): boolean => {
          return (
            [...record].sort().join(",") === [...recordToSeed].sort().join(",")
          );
        });

      if (!everyIncidentTakesTheSameRecord) {
        throw new BadDataException(
          "These incidents cannot be sent the incident-created notification for their added status pages together: they were limited to different status pages, or not all of them were ever announced. Change them one at a time.",
        );
      }

      updateBy.data.statusPagesNotifiedOnCreation = recordToSeed;
    }

    updateBy.data.subscriberNotificationStatusOnIncidentCreated =
      StatusPageSubscriberNotificationStatus.Pending;
    updateBy.data.subscriberNotificationStatusMessage =
      IncidentScopeAddedPagesNotification.queuedMessage;

    for (const decision of data.decisions) {
      const scopeChange: StatusPageScopeCarryForward | undefined =
        data.carryForward[decision.incidentId]?.statusPageScopeChange;

      if (
        scopeChange &&
        decision.action === IncidentScopeAddedPagesNotificationAction.Queue
      ) {
        scopeChange.notificationQueued = true;
      }
    }
  }

  /*
   * An update that added pages while the 'created' notification was Pending
   * or being sent left the status alone: the queued send reads the scope when
   * it goes out, and a running send reads it again once it has finished (see
   * the Incident:SendNotificationToSubscribers job). One case slips between
   * the two: the whole send started after this update read the status and
   * finished before it wrote the pages. Once the pages are written, this
   * checks for exactly that - the send finished, and an added page is not in
   * its record - and queues the notification again for the pages it missed.
   *
   * Never throws: the update is already written.
   */
  private async requeueCreatedNotificationIfAddedPagesWereMissed(data: {
    incidentId: ObjectID;
    change: StatusPageScopeCarryForward | undefined;
  }): Promise<void> {
    if (
      !data.change?.notificationAlreadyQueued ||
      data.change.addedStatusPageIds.length === 0
    ) {
      return;
    }

    try {
      const incident: Model | null = await this.findOneById({
        id: data.incidentId,
        select: {
          subscriberNotificationStatusOnIncidentCreated: true,
          statusPagesNotifiedOnCreation: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (
        incident?.subscriberNotificationStatusOnIncidentCreated !==
        StatusPageSubscriberNotificationStatus.Success
      ) {
        // Still on its way (it will see the pages), or settled otherwise.
        return;
      }

      const recorded: Array<string> =
        IncidentScopeAddedPagesNotification.getRecordedStatusPageIds(
          incident.statusPagesNotifiedOnCreation,
        ) || [];

      const missed: boolean = data.change.addedStatusPageIds.some(
        (id: string): boolean => {
          return !recorded.includes(id);
        },
      );

      if (!missed) {
        return;
      }

      await this.updateOneById({
        id: data.incidentId,
        data: {
          subscriberNotificationStatusOnIncidentCreated:
            StatusPageSubscriberNotificationStatus.Pending,
          subscriberNotificationStatusMessage:
            IncidentScopeAddedPagesNotification.queuedMessage,
        },
        props: {
          isRoot: true,
          ignoreHooks: true,
        },
      });
    } catch (err) {
      logger.error(
        `Failed to check whether the incident created notification reached the status pages added to the incident: ${err}`,
        {
          incidentId: data.incidentId?.toString(),
        } as LogAttributes,
      );
    }
  }

  /*
   * The pages the matched incidents are scoped to that the caller cannot
   * read, which a list write from them must keep (see
   * applyStatusPageScopeToUpdate). A bulk update writes the same list onto
   * every incident it matches, so it can only keep them when every matched
   * incident holds the same hidden pages; otherwise it would scope some of
   * them to pages they were never scoped to, and it is refused.
   */
  private async getScopedStatusPageIdsHiddenFromCaller(data: {
    incidents: Array<Model>;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<string>> {
    const heldByIncident: Array<Array<string>> = data.incidents.map(
      (incident: Model) => {
        return IncidentScopeAddedPagesNotification.normalizeStatusPageIds(
          incident.statusPages,
        );
      },
    );

    const heldIds: Array<string> =
      IncidentScopeAddedPagesNotification.normalizeStatusPageIds(
        heldByIncident.flat(),
      );

    if (heldIds.length === 0) {
      return [];
    }

    const readableIds: Array<string> =
      await StatusPageReadAccess.getReadableStatusPageIds({
        statusPageIds: heldIds,
        props: data.props,
      });

    const hiddenByIncident: Array<Array<string>> = heldByIncident.map(
      (held: Array<string>) => {
        return held
          .filter((id: string) => {
            return !readableIds.includes(id);
          })
          .sort();
      },
    );

    const hiddenIds: Array<string> = hiddenByIncident[0] || [];

    const everyIncidentHidesTheSame: boolean = hiddenByIncident.every(
      (hidden: Array<string>) => {
        return hidden.join(",") === hiddenIds.join(",");
      },
    );

    if (!everyIncidentHidesTheSame) {
      throw new BadDataException(
        "These incidents are limited to different status pages that you do not have access to, so their status pages cannot be changed together. Change them one at a time.",
      );
    }

    return hiddenIds;
  }

  private toStatusPageStubs(statusPageIds: Array<string>): Array<StatusPage> {
    return statusPageIds.map((statusPageId: string) => {
      const statusPage: StatusPage = new StatusPage();
      statusPage._id = statusPageId;
      return statusPage;
    });
  }

  // A column's value once an update is written: the update's, else the stored.
  private getValueAfterUpdate<T>(
    updatedValue: unknown,
    storedValue: T | undefined,
  ): T | undefined {
    if (updatedValue !== undefined && updatedValue !== null) {
      return updatedValue as T;
    }

    return storedValue;
  }

  /*
   * An update can repoint an incident at another project's state, severity or
   * monitor status just as easily as a create can, and the result is the same:
   * the referenced project can no longer be deleted. Only the columns actually
   * being written are checked, so ordinary updates cost no extra queries.
   */
  private async validateProjectScopedReferences(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    /*
     * The state, the severity and the monitor status, each by both of its
     * names: the API takes the ID column and the relation alike, and every
     * name that holds an id is checked. Two names that disagree are refused
     * before anything is read.
     */
    const references: Array<ProjectScopedReference> = [
      ...getWrittenRelationReferences({
        payload: updateBy.data,
        idColumn: "currentIncidentStateId",
        relation: "currentIncidentState",
        modelName: "Incident State",
        service: IncidentStateService,
      }),
      ...getWrittenRelationReferences({
        payload: updateBy.data,
        idColumn: "incidentSeverityId",
        relation: "incidentSeverity",
        modelName: "Incident Severity",
        service: IncidentSeverityService,
      }),
      ...getWrittenRelationReferences({
        payload: updateBy.data,
        idColumn: "changeMonitorStatusToId",
        relation: "changeMonitorStatusTo",
        modelName: "Monitor Status",
        service: MonitorStatusService,
      }),
    ];

    /*
     * The SLOs this incident affects: a relation list the API accepts on
     * update. Checked for the same reason as on create; see
     * SloRecordReferenceValidator.
     */
    const hasServiceLevelObjectiveIds: boolean =
      SloRecordReferenceValidator.getReferencedIds(
        updateBy.data.serviceLevelObjectives,
      ).length > 0;

    /*
     * The monitors, on-call policies, labels and affected-resource lists,
     * when the update rewrites them. An empty list only removes rows and
     * needs no check.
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
     * The project of every incident the update writes: the request's
     * project for a teammate, whose update is kept to it, and each
     * incident's own project for OneUptime and a master admin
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
            subject: "incident",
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
        subject: "incident",
        references: referencesInProject,
      });
    }
  }

  /*
   * The many-to-many lists whose ids must belong to the incident's project.
   * Built per call rather than at module load: these services sit in an
   * import graph that loops back to this one, and a module-level table would
   * capture whichever of them had not finished loading yet as undefined.
   */
  private getProjectScopedRelations(): Array<ProjectScopedRelation> {
    return [
      {
        column: "monitors",
        modelName: "Monitor",
        service: MonitorService,
      },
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
      /*
       * The status pages the incident is limited to. Another project's page
       * here would put that project's page name into this incident's feed and
       * scope it to a page it can never show on.
       */
      {
        column: "statusPages",
        modelName: "Status Page",
        service: StatusPageService,
      },
      ...getAffectedResourceRelations(this.getModel()),
    ];
  }

  /*
   * A create: its creator is made an owner of the incident as it returns
   * (autoOwnerOnCreate), and the owners' "Incident Created" notification
   * held by onBeforeCreate waits for that too (CreatedNotificationHold) -
   * also when the create fails, which leaves nothing to wait for.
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
   * The next incident number of this project, with the project's prefix
   * for it: the one way an incident is numbered. A create takes it in
   * onBeforeCreate (RecordNumbersTakenInOnePlaceGuard).
   */
  @CaptureSpan()
  public async takeNextIncidentNumber(
    projectId: ObjectID,
  ): Promise<{ counter: number; prefix: string | undefined }> {
    return await ProjectService.incrementAndGetIncidentCounter(projectId);
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    /*
     * When the incident's feed starts (IncidentCreateCarryForward): now,
     * before the incident is written and so before any entry about it can
     * be.
     */
    const feedStartsAt: Date = OneUptimeDate.getCurrentDate();

    /*
     * The check that opened the incident, without a Synthetic monitor's
     * screenshots, as its state timeline keeps it: they are megabytes a row,
     * and nothing shows them - the incident's monitor summary is its own
     * copy, without them. See StateChangeLogScreenshots.
     */
    if (createBy.data.createdStateLog) {
      createBy.data.createdStateLog = StateChangeLogScreenshots.leaveOut(
        createBy.data.createdStateLog,
      );
    }

    /*
     * The owners the declarer picked in the form, as sent: asked about below,
     * once the incident is as it will be saved. A template's owners, handed
     * over below, are the template's to name, and are added once the
     * incident is saved, as they were.
     */
    const ownersPicked: JSONObject = OwnerRuleAssignment.getOwnersPicked(
      createBy.miscDataProps,
    );

    /*
     * A new incident is in no episode: it joins one through grouping or the
     * episode's members (EpisodeMembershipReference). Refused before the
     * incident number is taken.
     */
    EpisodeMembershipReference.refuseWriteMadeInProject({
      payload: createBy.data,
      props: createBy.props,
      reference: INCIDENT_EPISODE_REFERENCE,
    });

    if (!createBy.props.tenantId && !createBy.props.isRoot) {
      throw new BadDataException("ProjectId required to create incident.");
    }

    /*
     * A private incident is hidden from every status page
     * (StatusPageVisibility): created private, it is created with Visible on
     * Status Page off, and nobody is told it was created - whoever creates
     * it, with whatever the request says for either.
     */
    StatusPageVisibility.normalizeWrite(
      createBy.data as unknown as Record<string, unknown>,
    );

    if (StatusPageVisibility.isPrivate(createBy.data)) {
      createBy.data.shouldStatusPageSubscribersBeNotifiedOnIncidentCreated =
        false;
    }

    /*
     * An incident gets its owners after it is written: from
     * onCreateSuccess's chain (the owners handed over with the create - a
     * monitor's criteria's and those of the network device it watches, an
     * SLO rule's, among them - and the project's owner rules, before its
     * Slack / Microsoft Teams channels are opened), from its create as it
     * returns (its creator), and from any code that adds them once the
     * create returns. The owners' "Incident Created" notification is sent by a
     * job that runs every minute and takes every incident not yet marked as
     * notified: run in between, it would find no owners, tell the project's
     * owners instead, and mark the incident done, and its owners would hear
     * nothing of it ("owner added" is off by default). So every incident is
     * written as notified already, and is marked not notified once all of
     * its owners are in (CreatedNotificationHold,
     * releaseCreatedNotificationHeldForOwners): the job then tells them -
     * or, should it have no owner at all, the project's owners, as before.
     * When the hold began is written with it, so that a hold nobody lets go
     * - this process stopped - ends by itself (findCreatedNotificationsDue).
     * A create that says it was notified already is written as it says,
     * with no hold: only this hook writes one.
     */
    if (createBy.data.isOwnerNotifiedOfResourceCreation !== true) {
      createBy.data.isOwnerNotifiedOfResourceCreation = true;
      createBy.data.createdNotificationHeldAt = OneUptimeDate.getCurrentDate();
      CreatedNotificationHold.hold(createBy);
    } else {
      delete createBy.data.createdNotificationHeldAt;
    }

    const projectId: ObjectID =
      createBy.props.tenantId || createBy.data.projectId!;

    /*
     * The values the caller sent, before a template or a mapping adds any:
     * those are not the caller's to get wrong.
     */
    await this.validateCustomFieldValuesOnCreate({
      createBy: createBy,
      projectId: projectId,
    });

    /*
     * Status pages the caller picked, as opposed to ones copied from a
     * template below (see applyStatusPageScopeToCreate).
     */
    const statusPagesFromCaller: boolean =
      createBy.data.statusPages !== undefined &&
      createBy.data.statusPages !== null;

    /*
     * Declaring the incident from alerts. The alert ids are checked here,
     * before the incident number is taken and before anything is written, so
     * a bad id (a typo, another project's alert, an alert the caller cannot
     * see, too many alerts) rejects the whole request instead of leaving an
     * incident behind that is missing some of its alerts. The alerts are
     * linked in onCreateSuccess, once the incident exists.
     */
    const alertIdsToLink: unknown =
      createBy.miscDataProps?.[INCIDENT_ALERT_IDS_TO_LINK_KEY];

    const validatedAlertIds: Array<ObjectID> =
      alertIdsToLink !== undefined && alertIdsToLink !== null
        ? await IncidentAlertService.validateAlertIdsForNewIncident({
            projectId: projectId,
            alertIds: alertIdsToLink,
            props: createBy.props,
          })
        : [];

    /*
     * Asking to acknowledge the alerts is checked here too, with the alert
     * ids, so a request that cannot be honoured (no Acknowledged alert state,
     * or a caller who may not change these alerts' states) is refused before
     * the incident exists rather than leaving alerts that keep paging.
     */
    const alertsToAcknowledge: AlertsToAcknowledgeOnDeclare | null =
      await IncidentAlertService.validateAcknowledgeAlertsForNewIncident({
        projectId: projectId,
        acknowledgeAlerts:
          createBy.miscDataProps?.[INCIDENT_ACKNOWLEDGE_ALERTS_TO_LINK_KEY],
        alertIds: validatedAlertIds,
        props: createBy.props,
      });

    /*
     * And whether the alerts' owners become its owners, so a value that is
     * not true or false, or true without alerts, is refused here too.
     */
    const carryOverAlertOwners: boolean =
      IncidentAlertService.readCarryOverAlertOwnersForNewIncident({
        carryOverAlertOwners:
          createBy.miscDataProps?.[INCIDENT_CARRY_OVER_ALERT_OWNERS_KEY],
        alertIds: validatedAlertIds,
      });

    /*
     * Whether a person declared it in one of OneUptime's declare forms -
     * Declare Incident, or Slack's and Microsoft Teams' - which say so. Read
     * here, with the other things a declaration asks for, so a value that is
     * not true or false is refused before the incident number is taken.
     */
    const isDeclaredByHand: boolean =
      IncidentDeclaredByHandStartReader.readDeclaredByHand(
        createBy.miscDataProps?.[INCIDENT_DECLARED_BY_HAND_KEY],
      );

    if (!createBy.data.declaredAt) {
      createBy.data.declaredAt = OneUptimeDate.getCurrentDate();
    } else {
      createBy.data.declaredAt = OneUptimeDate.fromString(
        createBy.data.declaredAt as Date,
      );
    }

    /*
     * Normalize a blank incident severity to "not provided". A stored empty
     * ObjectID (`{"_type":"ObjectID","value":""}`) deserializes to a truthy
     * `new ObjectID("")`, which is NOT `=== undefined` and is a truthy object —
     * so it slips past the template fallback below AND
     * DatabaseService.checkRequiredFields, then serializes to "" → NULL on the
     * not-null `incidentSeverityId` column (Postgres 23502). Treating it as
     * undefined lets the template fallback fill it in when available, otherwise
     * the required-field check rejects with a clean "incidentSeverityId is
     * required" error instead of an opaque database failure.
     */
    if (
      createBy.data.incidentSeverityId &&
      !createBy.data.incidentSeverityId.toString()
    ) {
      delete createBy.data.incidentSeverityId;
    }

    // Determine the initial incident state
    let initialIncidentStateId: ObjectID | undefined = undefined;

    /*
     * Where the incident starts (StartingStage), read with the state it
     * starts in: one read of the project's states both places a picked
     * state, or a template's, and tells whether it is the project's own.
     * Open for the created state, where it starts when neither names one.
     */
    let startingStage: StartingStage = StartingStage.Open;

    // Whether that read found the state among the project's own.
    let isStatePlacedByStartingRead: boolean = false;

    // Declared from a template whose status pages were all deleted.
    let isScopedToNothingByTemplate: boolean = false;

    const createData: Record<string, unknown> =
      createBy.data as unknown as Record<string, unknown>;

    /*
     * A state the caller picked, under either of its names (the two must
     * agree), so a pick sent as the relation counts the same as one sent as
     * the ID. The template is read the same way below.
     */
    const pickedIncidentStateId: ObjectID | null =
      RelationIdUtil.readConsistent(
        createData,
        CURRENT_STATE_KEYS,
        "Incident State",
      );

    /*
     * The template the incident is declared from. Either one named through
     * createFromTemplate - a workflow's Create One Incident step - or
     * createdIncidentTemplateId, which only OneUptime itself sends (an
     * incident form), under either of its names.
     */
    const templateIdInData: ObjectID | null = RelationIdUtil.readConsistent(
      createData,
      TEMPLATE_KEYS,
      "Incident Template",
    );

    /*
     * createdIncidentTemplateId itself is OneUptime's to set: anyone else who
     * sends it is refused by the column check after these hooks, as for
     * every column no caller may write. A caller declares from a template
     * through createFromTemplate instead.
     */
    const declaredTemplateId: ObjectID | null =
      this.getTemplateDeclaredFor(createBy);

    const incidentTemplateId: ObjectID | null =
      declaredTemplateId || templateIdInData;

    /*
     * Declared from a template: pull every field it may give, and apply each
     * one only where the caller did not provide it. The dashboard pre-fills
     * these on the client, so in its flow this is a no-op; the gain is for a
     * workflow step or a form, which name the template and expect the server
     * to materialize the rest. `undefined` means "not set by the caller" - an
     * explicit empty array or empty string is treated as an intentional
     * override and left alone.
     *
     * A template named through createFromTemplate is read as the caller: one
     * they may not read, or whose plan does not include templates, is not
     * theirs to declare from, and one that is not the project's is refused
     * like a missing reference. One OneUptime names is read as OneUptime.
     */
    const incidentTemplate: IncidentTemplate | null = incidentTemplateId
      ? await IncidentTemplateService.findOneBy({
          query: {
            _id: incidentTemplateId.toString(),
            projectId: projectId,
          },
          select: {
            initialIncidentStateId: true,
            incidentSeverityId: true,
            changeMonitorStatusToId: true,
            title: true,
            description: true,
            monitors: { _id: true },
            hosts: { _id: true },
            kubernetesClusters: { _id: true },
            dockerHosts: { _id: true },
            podmanHosts: { _id: true },
            services: { _id: true },
            onCallDutyPolicies: { _id: true },
            labels: { _id: true },
            statusPages: { _id: true },
            isScopedToStatusPages: true,
            customFields: true,
          },
          props: declaredTemplateId
            ? createBy.props
            : {
                isRoot: true,
              },
        })
      : null;

    if (declaredTemplateId && !incidentTemplate) {
      throw this.getTemplateNotInProjectException(declaredTemplateId);
    }

    if (declaredTemplateId) {
      await this.handOverTemplateOwners({
        createBy: createBy,
        incidentTemplateId: declaredTemplateId,
        projectId: projectId,
      });
    }

    /*
     * A state the caller picked (manual selection) is where the incident
     * starts, over the template's like any other field - the rest of the
     * template still applies, as it does when a state is picked on the
     * dashboard's declare form.
     */
    if (pickedIncidentStateId) {
      initialIncidentStateId = pickedIncidentStateId;

      // It has to be one of the project's states.
      const pickedStart: StartingState | null =
        await IncidentStateService.getStartingState({
          projectId: projectId,
          incidentStateId: pickedIncidentStateId,
        });

      if (!pickedStart) {
        throw new BadDataException(
          "Invalid incident state provided. The state does not exist or does not belong to this project.",
        );
      }

      startingStage = pickedStart.stage;
      isStatePlacedByStartingRead = true;
    } else if (incidentTemplate?.initialIncidentStateId) {
      /*
       * The template's state, while it is one of the project's states.
       * One deleted since, or never the project's, leaves the incident to
       * start in the created state.
       */
      const templateStart: StartingState | null =
        await IncidentStateService.getStartingState({
          projectId: projectId,
          incidentStateId: incidentTemplate.initialIncidentStateId,
        });

      if (templateStart) {
        initialIncidentStateId = incidentTemplate.initialIncidentStateId;
        startingStage = templateStart.stage;
        isStatePlacedByStartingRead = true;
      }
    }

    if (incidentTemplate) {
      /*
       * A severity or a monitor status the caller sent, under either of
       * its names, wins over the template's. The template's is written
       * with stamp, so no other name is left beside it to be stored
       * instead.
       */
      if (
        !RelationIdUtil.readConsistent(
          createData,
          SEVERITY_KEYS,
          "Incident Severity",
        ) &&
        incidentTemplate.incidentSeverityId
      ) {
        RelationIdUtil.stamp(
          createData,
          SEVERITY_KEYS,
          incidentTemplate.incidentSeverityId,
        );
      }
      if (
        !RelationIdUtil.isPresent(createData, CHANGE_MONITOR_STATUS_KEYS) &&
        incidentTemplate.changeMonitorStatusToId
      ) {
        RelationIdUtil.stamp(
          createData,
          CHANGE_MONITOR_STATUS_KEYS,
          incidentTemplate.changeMonitorStatusToId,
        );
      }
      if (
        createBy.data.title === undefined &&
        typeof incidentTemplate.title === "string"
      ) {
        createBy.data.title = incidentTemplate.title;
      }
      if (
        createBy.data.description === undefined &&
        typeof incidentTemplate.description === "string"
      ) {
        createBy.data.description = incidentTemplate.description;
      }

      const stubBy: <T extends { _id?: string | undefined }>(
        ctor: new () => T,
        rows: Array<{ _id?: string | undefined }> | undefined,
      ) => Array<T> | undefined = <T extends { _id?: string | undefined }>(
        ctor: new () => T,
        rows: Array<{ _id?: string | undefined }> | undefined,
      ): Array<T> | undefined => {
        if (!rows) {
          return undefined;
        }
        return rows
          .filter((row: { _id?: string | undefined }): boolean => {
            return Boolean(row._id);
          })
          .map((row: { _id?: string | undefined }): T => {
            const stub: T = new ctor();
            stub._id = String(row._id);
            return stub;
          });
      };

      if (createBy.data.monitors === undefined) {
        const stubs: Array<Monitor> | undefined = stubBy(
          Monitor,
          incidentTemplate.monitors,
        );
        if (stubs && stubs.length > 0) {
          createBy.data.monitors = stubs;
        }
      }
      if (createBy.data.hosts === undefined) {
        const stubs: Array<Host> | undefined = stubBy(
          Host,
          incidentTemplate.hosts,
        );
        if (stubs && stubs.length > 0) {
          createBy.data.hosts = stubs;
        }
      }
      if (createBy.data.kubernetesClusters === undefined) {
        const stubs: Array<KubernetesCluster> | undefined = stubBy(
          KubernetesCluster,
          incidentTemplate.kubernetesClusters,
        );
        if (stubs && stubs.length > 0) {
          createBy.data.kubernetesClusters = stubs;
        }
      }
      if (createBy.data.dockerHosts === undefined) {
        const stubs: Array<DockerHost> | undefined = stubBy(
          DockerHost,
          incidentTemplate.dockerHosts,
        );
        if (stubs && stubs.length > 0) {
          createBy.data.dockerHosts = stubs;
        }
      }
      if (createBy.data.podmanHosts === undefined) {
        const stubs: Array<PodmanHost> | undefined = stubBy(
          PodmanHost,
          incidentTemplate.podmanHosts,
        );
        if (stubs && stubs.length > 0) {
          createBy.data.podmanHosts = stubs;
        }
      }
      if (createBy.data.services === undefined) {
        const stubs: Array<ServiceModel> | undefined = stubBy(
          ServiceModel,
          incidentTemplate.services,
        );
        if (stubs && stubs.length > 0) {
          createBy.data.services = stubs;
        }
      }
      if (createBy.data.onCallDutyPolicies === undefined) {
        const stubs: Array<OnCallDutyPolicy> | undefined = stubBy(
          OnCallDutyPolicy,
          incidentTemplate.onCallDutyPolicies,
        );
        if (stubs && stubs.length > 0) {
          createBy.data.onCallDutyPolicies = stubs;
        }
      }
      if (createBy.data.labels === undefined) {
        const stubs: Array<Label> | undefined = stubBy(
          Label,
          incidentTemplate.labels,
        );
        if (stubs && stubs.length > 0) {
          createBy.data.labels = stubs;
        }
      }
      // Applying a template that has status pages scopes the incident.
      if (createBy.data.statusPages === undefined) {
        const stubs: Array<StatusPage> | undefined = stubBy(
          StatusPage,
          incidentTemplate.statusPages,
        );
        if (stubs && stubs.length > 0) {
          createBy.data.statusPages = stubs;
        } else if (incidentTemplate.isScopedToStatusPages) {
          /*
           * A template limited to status pages that have all been deleted
           * since. Its incidents stay limited - to nothing - like an
           * incident whose pages were deleted, rather than reaching every
           * page that lists their monitors.
           */
          isScopedToNothingByTemplate = true;
        }
      }

      /*
       * The template's custom field values fill in the fields the caller
       * left out; a value the caller sent always wins. Merged, not
       * replaced, so the caller's own values are never dropped. They are
       * the template's, so the value check above (the caller's values
       * only) does not see them, and the mapping below still has the last
       * word on a mapped field.
       */
      const customFieldsWithTemplate: JSONObject | undefined =
        mergeTemplateCustomFields({
          templateCustomFields: incidentTemplate.customFields,
          customFields: createBy.data.customFields,
        });

      if (customFieldsWithTemplate) {
        createBy.data.customFields = customFieldsWithTemplate;
      }
    }

    this.applyStatusPageScopeToCreate({
      createBy: createBy,
      isScopedToNothingByTemplate: isScopedToNothingByTemplate,
    });

    /*
     * Declared by hand, starting open (pages on-call): enforce the project's
     * "Require an on-call policy when declaring an incident" setting (#11488,
     * IncidentOnCallPolicyRequirement). Runs after template defaults are
     * merged (so a template's policies count) and BEFORE
     * IncidentDeclaredByHandStartReader and the incident counter increment, so
     * a refused declare neither starts acknowledged instead nor burns an
     * incident number. Incidents starting acknowledged or resolved never page
     * anyone and stay exempt.
     */
    if (isDeclaredByHand) {
      await IncidentOnCallPolicyRequirementReader.assertOnCallPolicyIfRequired({
        projectId: projectId,
        startingStage: startingStage,
        onCallPolicies: createBy.data.onCallDutyPolicies,
      });
    }

    /*
     * Declared by hand, with no state picked and none from a template: where
     * the project starts incidents declared by hand (#11137,
     * IncidentDeclaredByHandStart). With its switch on, and no on-call policy
     * to page - none picked, none from the template, which the lines above
     * have added by now - that is its acknowledged state: whoever declared it
     * is on it, so it pages nobody, for the reason an incident declared
     * acknowledged on purpose does. Otherwise nothing is placed here, and it
     * starts in the created state below, as it always did.
     */
    if (!initialIncidentStateId && isDeclaredByHand) {
      const handStart: IncidentDeclaredByHandStartingState | null =
        await IncidentDeclaredByHandStartReader.getStartingState({
          projectId: projectId,
          onCallPolicies: createBy.data.onCallDutyPolicies,
        });

      if (handStart) {
        initialIncidentStateId = handStart.incidentStateId;
        startingStage = handStart.stage;
        isStatePlacedByStartingRead = true;
      }
    }

    /*
     * With no state picked, and none from a template, the incident starts in
     * the project's created state - as every incident a monitor declares
     * does - which is open (StartingStage) with no need to read the rest of
     * the project's states.
     */
    if (!initialIncidentStateId) {
      initialIncidentStateId =
        await IncidentStateService.getCreatedIncidentStateId(projectId);
    }

    /*
     * The severity and the monitor status to switch to can arrive from an API
     * caller, an incident template or a monitor criteria, and none of those
     * paths checked that the record belongs to this project. Persisting
     * another project's id leaves that project undeletable, so reject it here.
     *
     * The monitors, on-call policies and labels lists are checked for the same
     * reason and a worse one: onCreateSuccess changes the status of every
     * listed monitor and executes every listed on-call policy, so another
     * project's ids here would page that project's on-call and flip its
     * monitors for this project's incident. The affected-resource lists are
     * checked too (see getAffectedResourceRelations). Lists copied from the
     * template above are checked like any other payload.
     *
     * Runs before the counter increment so a rejected create does not burn an
     * incident number.
     */
    await ProjectScopedReferenceValidator.validateReferencesBelongToProject({
      projectId: projectId,
      subject: "incident",
      references: [
        /*
         * The state it starts in - unless the read of where it starts found
         * it among the project's states: a state picked or a template's.
         */
        ...(isStatePlacedByStartingRead
          ? []
          : [
              {
                modelName: "Incident State",
                id: initialIncidentStateId,
                service: IncidentStateService,
              },
            ]),
        ...getWrittenRelationReferences({
          payload: createBy.data,
          idColumn: "incidentSeverityId",
          relation: "incidentSeverity",
          modelName: "Incident Severity",
          service: IncidentSeverityService,
        }),
        ...getWrittenRelationReferences({
          payload: createBy.data,
          idColumn: "changeMonitorStatusToId",
          relation: "changeMonitorStatusTo",
          modelName: "Monitor Status",
          service: MonitorStatusService,
        }),
        ...ProjectScopedReferenceValidator.getRelationReferences({
          payload: createBy.data,
          relations: this.getProjectScopedRelations(),
        }),
      ],
    });

    /*
     * The SLOs this incident affects. The burn-rate worker links its own
     * same-project SLO as root, but the column is writable by API callers too.
     * Another project's SLO would put that SLO's name into this project's
     * feed, lists and metrics. Before the counter increment, like the check
     * above.
     */
    await SloRecordReferenceValidator.validateServiceLevelObjectivesBelongToProject(
      {
        projectId: projectId,
        subject: "incident",
        serviceLevelObjectives: createBy.data.serviceLevelObjectives,
      },
    );

    // Before the counter increment too, like the checks above.
    await this.assertCallerCanPickStatusPagesOnCreate({
      createBy: createBy,
      projectId: projectId,
      statusPagesFromCaller: statusPagesFromCaller,
    });

    /*
     * The owners the declarer picked, on the incident as it will be saved -
     * with a template's labels - and before the counter increment too: a
     * pick they may not add refuses the declare.
     */
    await OwnerRuleAssignment.checkOwnersPickedOnCreate({
      ownerUserService: IncidentOwnerUserService,
      ownerTeamService: IncidentOwnerTeamService,
      resourceIdColumn: "incidentId",
      resourceModelType: Model,
      resource: createBy.data,
      miscDataProps: ownersPicked,
      props: createBy.props,
    });

    /*
     * The monitors, status pages, on-call policies and the rest a template
     * filled in above are the declarer's to name as if they had picked them:
     * each must be one they may read, asked here, before the incident
     * number is taken, rather than once the hooks have run.
     */
    await this.checkRecordsNamedSoFar(createBy);

    /*
     * How far along it starts (StartingStage), as read with its state above,
     * is handed to onCreateSuccess, which decides on it what the create sets
     * off: an incident declared already acknowledged pages nobody, and one
     * declared resolved also sets off nothing that answers a live problem.
     *
     * The alerts to acknowledge are asked for only with alerts to link (the
     * validator refuses the request otherwise), so they are empty, and the
     * state null, for an incident declared from no alerts.
     */
    /*
     * Whether the incident holds its monitors (Incident.holdsMonitors),
     * whatever the write sent - it is OneUptime's to record. One declared
     * open holds them: it puts them in its monitor status and, declared by
     * hand, pauses their monitoring, and its resolve gives them back. One
     * declared already resolved does neither (onCreateSuccess), so it holds
     * nothing, and no resolve of it - after a reopen, say - gives anything
     * back.
     */
    createBy.data.holdsMonitors = StartingStageUtil.isOngoing(startingStage);

    const carryForward: IncidentCreateCarryForward = {
      startingStage: startingStage,
      alertIdsToLink: validatedAlertIds,
      acknowledgedAlertStateId:
        alertsToAcknowledge?.acknowledgedAlertStateId || null,
      alertIdsToAcknowledge: alertsToAcknowledge?.alertIdsToAcknowledge || [],
      declaredByAlertIncidentRuleName: this.getDeclaringAlertIncidentRuleName({
        createBy: createBy,
        alertIdsToLink: validatedAlertIds,
      }),
      carryOverAlertOwners: carryOverAlertOwners,
      feedStartsAt: feedStartsAt,
    };

    /*
     * Where its postmortem starts, when the create names no status (a
     * status it names is the caller's to pick: checked like every reference
     * above). Before the counter increment, like the reads above.
     */
    const startingPostmortemStatusId: ObjectID | null =
      await this.getStartingPostmortemStatusId({
        createBy: createBy,
        projectId: projectId,
      });

    const incidentCounterResult: {
      counter: number;
      prefix: string | undefined;
    } = await this.takeNextIncidentNumber(projectId);

    // The state it starts in, and no other name of it to be stored instead.
    RelationIdUtil.stamp(
      createData,
      CURRENT_STATE_KEYS,
      initialIncidentStateId,
    );

    if (startingPostmortemStatusId) {
      RelationIdUtil.stamp(
        createData,
        POSTMORTEM_STATUS_KEYS,
        startingPostmortemStatusId,
      );
    }
    createBy.data.incidentNumber = incidentCounterResult.counter;
    createBy.data.incidentNumberWithPrefix = NumberPrefixUtil.formatNumber(
      incidentCounterResult.prefix,
      incidentCounterResult.counter,
    );

    /*
     * The root cause is left as it was sent - none, until somebody writes
     * one. It used to default to "Incident created by <who declared it>",
     * which said who, not why: the record names its declarer itself
     * (createdByUser, the Declared tile, the feed's first entry), and the
     * line only stood where the cause belongs - in the What happened card,
     * the feed's "Root Cause", the first state's timeline row and the
     * monitors' status timeline (Utils/Incident/WhoOpenedItRootCause
     * reads the ones written before as none).
     */

    // Set notification status based on shouldStatusPageSubscribersBeNotifiedOnIncidentCreated
    if (
      createBy.data.shouldStatusPageSubscribersBeNotifiedOnIncidentCreated ===
      false
    ) {
      createBy.data.subscriberNotificationStatusOnIncidentCreated =
        StatusPageSubscriberNotificationStatus.Skipped;
      createBy.data.subscriberNotificationStatusMessage =
        "Notifications skipped as subscribers are not to be notified for this incident.";
    } else if (
      createBy.data.shouldStatusPageSubscribersBeNotifiedOnIncidentCreated ===
      true
    ) {
      createBy.data.subscriberNotificationStatusOnIncidentCreated =
        StatusPageSubscriberNotificationStatus.Pending;
    }

    /*
     * Last, because the incident template copy above can still be adding
     * monitors and mapped custom fields are resolved from the final set.
     *
     * In onBeforeCreate rather than onCreateSuccess because `customFields` is
     * a column on this row and the onCreateSuccess chain is un-awaited — a
     * value written there would be missing from the incident the caller gets
     * back. Written not to throw: a custom field failing to inherit must not
     * stop an incident from being declared.
     */
    await CustomFieldMappingService.applyMappingsToCreate({
      definitionModelType: IncidentCustomField,
      createBy: createBy,
    });

    return {
      createBy,
      carryForward: carryForward,
    };
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    // these should never be null.
    if (!createdItem.projectId) {
      throw new BadDataException("projectId is required");
    }

    if (!createdItem.id) {
      throw new BadDataException("id is required");
    }

    /*
     * An incident notifies people: counted for the platform's operator
     * (notification.trigger.count), with the type of the monitor that
     * opened it - the one monitor it names, when a monitor did.
     */
    NotificationDeliveryMetrics.recordTrigger({
      type: NotificationTriggerType.Incident,
      source: createdItem.isCreatedAutomatically
        ? NotificationTriggerSource.Automatic
        : NotificationTriggerSource.Manual,
      monitorType: createdItem.isCreatedAutomatically
        ? createdItem.monitors?.[0]?.monitorType
        : undefined,
    });

    /*
     * Activation event for marketing funnels. Only fires for human-declared
     * incidents (captureForUser skips when there is no user).
     */
    ProductAnalytics.captureForUser({
      userId: onCreate.createBy.props.userId || createdItem.createdByUserId,
      event: "server/incident_created",
      properties: {
        project_id: createdItem.projectId.toString(),
      },
    });

    /*
     * The owners' "Incident Created" notification onBeforeCreate held waits
     * for the owners the chain below adds - the ones handed over with the
     * create, and the owner rules' - as for everyone else's
     * (CreatedNotificationHold): the chain says they are in right after the
     * owner rules have run, or as soon as it stops short of them. Should the
     * incident not be read back, the chain never starts, and adds nobody.
     * It lets go of the hold that began when onBeforeCreate wrote it.
     */
    const createdNotificationHeldAt: Date | undefined =
      createdItem.createdNotificationHeldAt;

    CreatedNotificationHold.chainAddsOwners(onCreate.createBy, async () => {
      await this.releaseCreatedNotificationHeldForOwners({
        incident: createdItem,
        heldAt: createdNotificationHeldAt,
      });
    });

    let readBack: Model | null = null;

    try {
      // Get incident data for feed creation
      readBack = await this.findOneById({
        id: createdItem.id,
        select: {
          projectId: true,
          incidentNumber: true,
          incidentNumberWithPrefix: true,
          title: true,
          description: true,
          incidentSeverity: {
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
          currentIncidentState: {
            name: true,
          },
          labels: {
            name: true,
          },
          /*
           * The resources named under "Resources Affected" are read by the feed
           * builder itself (LinkedAffectedResources), one relation at a time.
           */
          // The created feed item names the status pages a scoped incident is limited to.
          isScopedToStatusPages: true,
        },
        props: {
          isRoot: true,
        },
      });
    } finally {
      if (!readBack) {
        void CreatedNotificationHold.ownersAreIn(
          onCreate.createBy,
          OwnersAddedBy.Chain,
        );
      }
    }

    const incident: Model | null = readBack;

    if (!incident) {
      throw new BadDataException("Incident not found");
    }

    /*
     * How far along the incident starts, as onBeforeCreate read it
     * (StartingStage). Declared already acknowledged, no on-call policy
     * runs. Declared resolved, it is over, and nothing below that answers a
     * live problem runs either: no channel, monitor status, paused
     * monitoring, runbook, grouping, SLA, AI investigation or remediation.
     * Its rules, its owners, its feed and its first state still happen.
     */
    const startingStage: StartingStage = StartingStageUtil.fromCarryForward(
      onCreate.carryForward,
    );
    const isOngoing: boolean = StartingStageUtil.isOngoing(startingStage);

    /*
     * What the incident's on-call rules page (OnCallRulePageAs): the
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
     * Apply privacy rules BEFORE workspace operations so the workspace
     * channel is created with the correct privacy setting. This may set
     * createdItem.isPrivate=true in memory. Kept as its own promise (it never
     * rejects) so declaring from alerts can wait for it before linking: the
     * links' feed entries leave out a private incident's title, so they must
     * see the privacy the rules settle on.
     */
    const privacyRulesApplied: Promise<void> = Promise.resolve().then(
      async () => {
        try {
          await IncidentPrivacyRuleEngineService.applyRulesToIncident(
            createdItem,
          );
        } catch (error) {
          logger.error(
            `Apply incident privacy rules failed in IncidentService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              incidentId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        }
      },
    );

    /*
     * When the incident's feed starts (IncidentCreateCarryForward): its
     * "Incident Created" entry is filed at it, and the alerts it was
     * declared from a moment before - the first two lines of its feed,
     * whenever the steps below write them (#10911).
     */
    const feedStartsAt: Date | undefined = this.getFeedStartsAt(onCreate);

    /*
     * The incident's Slack, Microsoft Teams and Mattermost messages. Its
     * rules are matched - its channels opened, its "Incident Created"
     * posted - once its owners and labels are in, so a rule that asks who
     * owns it or how it is labelled matches it (#11146): the owners of the
     * alerts it was declared from, those handed over with its create and
     * its owner rules', its label rules' labels, and the owners its creator
     * and the code that made it add. Every other message about it - the
     * alerts it was declared from, "Added team Platform to the Incident as
     * the owner" - waits for "Incident Created" until then, and follows it
     * in the order it was made (WorkspaceCreatedMessageFirst): its channels
     * hear of the incident first, then of what happened to it, then its
     * pages. Held on every App server since the incident was written
     * (DatabaseService.create, before even its creator is made its owner,
     * #11352), so before the create returns, and a message made on another
     * one waits too: the Incident Commander role the Dashboard gives the
     * declarer as the incident's page opens (#11198). This chain takes the
     * hold over here, and lets it go below.
     */
    await WorkspaceCreatedMessageFirst.hold({ incidentId: createdItem.id });

    /*
     * The incident's follow-up job (RecordCreatedFollowUp, #12323), queued
     * beside its first steps - nothing waits for it - before the create
     * returns. The steps after its first steps run in it, at a bounded rate
     * on each worker. Should this server stop before its first steps below
     * are done, the job takes them over - its pages among them. Without
     * Valkey there is none, and every step runs here, as it always did.
     */
    const followUp: RecordCreatedFollowUpHandle = RecordCreatedFollowUp.begin({
      recordType: CreatedRecordType.Incident,
      recordId: createdItem.id,
      projectId: createdItem.projectId,
      context: this.getCreatedFollowUpContext({
        onCreate: onCreate,
        incident: incident,
        startingStage: startingStage,
        feedStartsAt: feedStartsAt,
      }),
    });

    /*
     * The alerts it is declared from are linked once the privacy rules have
     * run (linkAlertsDeclaredWithIncident): waited for before this hook
     * returns, and by the first state of an incident declared already
     * acknowledged or resolved, which carries that state over to them.
     * Never rejects.
     */
    const alertsLinked: Promise<void> = this.linkAlertsDeclaredWithIncident(
      onCreate,
      createdItem,
      privacyRulesApplied,
    );

    // Execute operations sequentially with error handling
    const createChain: Promise<void> = privacyRulesApplied
      .then(async () => {
        /*
         * Declared from alerts: the alerts are announced once, here,
         * rather than once per alert as each link is written (see
         * linkAlertsDeclaredWithIncident). Declaring the incident from them
         * is what made it, so the entry is filed a moment before "Incident
         * Created": the first line of its feed (#10911), wherever the other
         * steps' entries land. Its message follows "Incident Created" in the
         * incident's channels, as every message about it made before that
         * does. Uses the validated ids, so it does not wait for the links.
         */
        try {
          const alertIds: Array<ObjectID> =
            this.getAlertIdsDeclaredWith(onCreate);

          if (alertIds.length > 0) {
            await IncidentAlertService.createDeclaredFromAlertsFeedItem({
              projectId: createdItem.projectId!,
              incidentId: createdItem.id!,
              alertIds: alertIds,
              actorUserId: this.getDeclaringUserId(onCreate, createdItem),
              apiKeyActor: FeedApiKeyActorUtil.fromProps(
                onCreate.createBy.props,
              ),
              declaredByRuleName:
                this.getAlertIncidentRuleNameDeclaredWith(onCreate),
              declaredByRuleId: createdItem.alertIncidentRuleId || undefined,
              ...(feedStartsAt
                ? { postedAt: this.getDeclaredFromAlertsAt(feedStartsAt) }
                : {}),
            });
          }
        } catch (error) {
          logger.error(
            `Announcing the alerts an incident was declared from failed in IncidentService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              incidentId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        }
      })
      .then(async () => {
        /*
         * Its first state, which its feed lists right under "Incident
         * Created", ahead of its owners. Not posted to Slack and Microsoft
         * Teams: "Incident Created" names it (WorkspaceStateChangePosting).
         * Declared already acknowledged or resolved, it carries that state
         * over to the alerts it was declared from
         * (IncidentAlertService.cascadeIncidentStateToLinkedAlerts), so it
         * waits for them to be linked - such an incident pages nobody.
         * Declared open, it carries nothing over, and its pages do not wait
         * for the links.
         */
        try {
          if (!StartingStageUtil.pagesOnCall(startingStage)) {
            await alertsLinked;
          }

          return await this.handleIncidentStateChangeAsync(
            createdItem,
            FeedApiKeyActorUtil.fromProps(onCreate.createBy.props),
          );
        } catch (error) {
          logger.error(
            `Handle incident state change failed in IncidentService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              incidentId: createdItem.id?.toString(),
              userId: createdItem.createdByUserId?.toString(),
            } as LogAttributes,
          );
          return Promise.resolve();
        }
      })
      .then(async () => {
        /*
         * An incident declared from alerts gets the alerts' owners as its
         * owners (#10867), private or not - unless the declaration said
         * otherwise: the dashboard's Owners field holds them already, as
         * the declarer left them (INCIDENT_CARRY_OVER_ALERT_OWNERS_KEY).
         * For a private one - private from the form or made private by a
         * privacy rule above - it is also what lets the people who could
         * see the alerts see the incident. Here rather than before the
         * request returns, and before its channels are opened and
         * "Incident Created" is posted: its rules match on them, the
         * channels' setup invites them, and their "owner added" messages
         * follow "Incident Created" (WorkspaceCreatedMessageFirst). And
         * before the owner rules and the release of the held "Incident
         * Created" notification below (CreatedNotificationHold), so they
         * are told of the incident once, by it, as every owner it starts
         * with is.
         */
        try {
          const alertIds: Array<ObjectID> =
            this.getAlertIdsDeclaredWith(onCreate);

          if (alertIds.length > 0 && this.carriesOverAlertOwners(onCreate)) {
            await IncidentAlertService.copyAlertOwnersToIncident({
              projectId: createdItem.projectId!,
              incidentId: createdItem.id!,
              alertIds: alertIds,
            });
          }
        } catch (error) {
          logger.error(
            `Adding the owners of the alerts an incident was declared from failed in IncidentService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              incidentId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        }
      })
      .then(async () => {
        /*
         * What the monitor that opened it handed over with the create
         * (MonitorCreateAdditions): what the rules on an OpenStack project
         * or domain add, who is to be told of it, and its criteria's member
         * roles. Ahead of the owners below, as the monitor added them, and
         * here, in its first steps, so that a server that stops before they
         * are in loses none of it: the follow-up job adds them then (#12533).
         */
        await this.addMonitorCreateAdditions({
          onCreate: onCreate,
          createdItem: createdItem,
          followUp: followUp,
        });
      })
      .then(async () => {
        /*
         * Owners handed over with the create: a template's owners, from the
         * dashboard's Declare Incident page or from an incident form, and
         * the owners a monitor's criteria name with those of the network
         * device it watches (MonitorIncident). Added here, in the chain -
         * before its channels are opened and "Incident Created" is posted,
         * so its rules match on them and the channels' setup invites them -
         * rather than by the caller once the create returns, when its
         * channels may be opening already, and when a server that stops
         * loses them (#12533).
         *
         * Whether they are notified is the caller's to say, but only an
         * internal (root) caller's: an incident form and a monitor ask for
         * theirs to be notified - they are the people the incident is meant
         * to reach. A user's request cannot: the dashboard's declare has
         * always added them quietly, and misc data is whatever the request
         * body says.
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
              (onCreate.createBy.miscDataProps[
                "ownerUsers"
              ] as Array<ObjectID>) || [],
              (onCreate.createBy.miscDataProps[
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
            `Add owners failed in IncidentService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              incidentId: createdItem.id?.toString(),
              userId: createdItem.createdByUserId?.toString(),
            } as LogAttributes,
          );
          return Promise.resolve();
        }
      })
      .then(async () => {
        // Apply owner rules: add matched owner users/teams to the incident.
        try {
          await IncidentOwnerRuleEngineService.applyRulesToIncident(
            createdItem,
          );
        } catch (error) {
          logger.error(
            `Apply incident owner rules failed in IncidentService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              incidentId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        }

        /*
         * Every owner this chain adds is in - or could not be added, and it
         * will not try again: the "Incident Created" notification may go
         * out once the others' are. Not waited for: paging the on-call
         * below never waits on it.
         */
        CreatedNotificationHold.ownersAreIn(
          onCreate.createBy,
          OwnersAddedBy.Chain,
        );
      })
      .then(async () => {
        /*
         * Apply label rules: attach matched labels (and optionally inherited
         * monitor / host labels) to the incident. Runs before the on-call
         * fan-out so notifications can include the inherited labels, and
         * before its channels are opened so its rules match on them.
         */
        try {
          await IncidentLabelRuleEngineService.applyRulesToIncident(
            createdItem,
          );
        } catch (error) {
          logger.error(
            `Apply incident label rules failed in IncidentService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              incidentId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        }
      })
      .then(async () => {
        /*
         * Paging comes first, once the owners and labels are in, before
         * this incident's channels are opened, its "Incident Created" is
         * posted and its monitors change status (#12324). Paging does not
         * need any of those, and a slow Slack, Microsoft Teams or
         * Mattermost, or an incident on a hundred monitors, must not hold
         * up a page. The people paged join the channels a rule opens below
         * (WorkspaceRecordPeople). The pages' own messages wait for
         * "Incident Created" and follow it, as every message about the
         * incident does (WorkspaceCreatedMessageFirst). Its on-call rules
         * match on its labels and monitors, never on its owners, so they
         * do not wait for the owners its notification rules wait for below.
         *
         * Apply on-call rules: match incident against IncidentOnCallRule rows
         * and merge their on-call policies into createdItem.onCallDutyPolicies
         * before the fan-out below picks up the merged list.
         */
        try {
          onCallRulesPaging =
            (await IncidentOnCallRuleEngineService.applyRulesToIncident(
              createdItem,
            )) || onCallRulesPaging;
        } catch (error) {
          logger.error(
            `Apply incident on-call rules failed in IncidentService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              incidentId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        }

        /*
         * What they page, told to the incident's follow-up job at once: a
         * job that takes its steps over from this server pages with it,
         * rather than working the rules out again once the policies they
         * added are on the incident - which would page a held one right
         * away, and write their entry twice (OnCallRulesPagingOfCreate,
         * #13626).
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
        // No runbook is started for an incident declared resolved.
        if (!isOngoing) {
          return;
        }

        try {
          await RunbookRuleEngineService.applyRulesToIncident(createdItem);
        } catch (error) {
          logger.error(
            `Apply runbook rules failed in IncidentService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              incidentId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        }
      })
      .then(async () => {
        try {
          /*
           * The incident's on-call policies, and those its on-call rules
           * page as observers (OnCallObserverPage): the fan-out pages them
           * when the incident starts open, and its feed says otherwise.
           * Their pages start at the incident's creation, its trigger
           * (OnCallPageTiming).
           */
          return await OnCallPageTiming.runAsRecordIsCreated(
            { recordCreatedAt: createdItem.createdAt },
            (): Promise<void> => {
              return this.executeOnCallDutyPoliciesAsync(
                createdItem,
                startingStage,
                onCallRulesPaging,
              );
            },
          );
        } catch (error) {
          logger.error(
            `On-call policy execution failed in IncidentService.onCreateSuccess, and is left to its follow-up job: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              incidentId: createdItem.id?.toString(),
              userId: createdItem.createdByUserId?.toString(),
            } as LogAttributes,
          );

          /*
           * Pages that fail here - an entry its feed must have that could
           * not be written, say - are left to the incident's follow-up job,
           * with what its on-call rules paged (PagingLeftToJob, #13595). The
           * job runs them again before the rest, paging only what has not
           * run, and writing only the entries its feed lacks. Only logged
           * before, they were lost on a server that kept running.
           */
          pagingLeftHere = PagingLeftToJob.toJSON(onCallRulesPaging);
          followUp.leaveToJob(PAGING_STEP, pagingLeftHere);
          return Promise.resolve();
        }
      })
      .then(async () => {
        /*
         * Process incident for grouping into episodes - unless it was
         * declared resolved: it is over. One declared already acknowledged
         * may join an episode that is open, but never opens or reopens one
         * (GroupingOptions): a new episode runs its own on-call policies, and
         * would page for the incident after all. So it runs with paging,
         * ahead of the channels below: an episode it opens pages without
         * waiting for this incident's Slack or Microsoft Teams (#12324).
         */
        if (!isOngoing) {
          return;
        }

        try {
          await IncidentGroupingEngineService.processIncident(createdItem, {
            mayOpenEpisode: StartingStageUtil.pagesOnCall(startingStage),
          });
        } catch (error) {
          logger.error(
            `Incident grouping failed in IncidentService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              incidentId: createdItem.id?.toString(),
              userId: createdItem.createdByUserId?.toString(),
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
         * with a rule that asks who owns an incident
         * (WorkspaceRuleOwnersOnCreate). Never throws.
         */
        await WorkspaceRuleOwnersOnCreate.waitForOwnersOfCreate({
          createBy: onCreate.createBy,
          projectId: createdItem.projectId!,
          eventType: NotificationRuleEventType.Incident,
          recordId: createdItem.id!,
        });
      })
      .then(async () => {
        /*
         * The rest - its channels, "Incident Created" and what waited for
         * it, video calls, its SLA, reminders, the AI investigation and
         * remediation - runs in the incident's follow-up job
         * (RecordCreatedFollowUp, #12323), out of this server and a bounded
         * number at a time on each worker, so a storm's Slack and Microsoft
         * Teams traffic never piles up here. Without the job it runs here,
         * in the order it always did (followUpCreated).
         */
        const handedOver: HandOverResult = await followUp.handOver();

        if (handedOver !== HandOverResult.RunHere) {
          /*
           * What waits for "Incident Created" waits where every server sees
           * it, for the job to let go wherever it runs. Never throws.
           */
          await WorkspaceCreatedMessageFirst.handOver({
            incidentId: createdItem.id!,
          });

          /*
           * Its monitors' status and their paused monitoring stay here:
           * they are done for whoever declared it, with their permissions,
           * and the job acts as OneUptime.
           */
          await this.changeMonitorsForCreatedIncident({
            createdItem: createdItem,
            onCreate: onCreate,
            isOngoing: isOngoing,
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
            incidentId: createdItem.id?.toString(),
          } as LogAttributes,
          attempt: (left: JSONObject): Promise<void> => {
            return this.pageLeftOfCreate({
              createdItem: createdItem,
              startingStage: startingStage,
              pagingLeft: left,
            });
          },
        });

        await this.followUpCreated({
          createdItem: createdItem,
          incident: incident,
          startingStage: startingStage,
          feedStartsAt: feedStartsAt,
          apiKeyActor: FeedApiKeyActorUtil.fromProps(onCreate.createBy.props),
          steps: CreatedFollowUpSteps.here(),
          monitorSteps: (): Promise<void> => {
            return this.changeMonitorsForCreatedIncident({
              createdItem: createdItem,
              onCreate: onCreate,
              isOngoing: isOngoing,
            });
          },
        });
      })
      .catch((error: Error) => {
        logger.error(
          `Critical error in IncidentService sequential operations: ${error}`,
          {
            projectId: createdItem.projectId?.toString(),
            incidentId: createdItem.id?.toString(),
            userId: createdItem.createdByUserId?.toString(),
          } as LogAttributes,
        );

        // Stopped short, maybe of its owner rules: it adds no more owners.
        CreatedNotificationHold.ownersAreIn(
          onCreate.createBy,
          OwnersAddedBy.Chain,
        );

        /*
         * Maybe of the hand-over too: the rest goes to the job now, which
         * opens its channels and posts "Incident Created", then lets go what
         * waited for it. With no job, what waited for "Incident Created"
         * goes out now, rather than once its hold runs out. Never throws.
         */
        void followUp
          .handOver()
          .then((handedOver: HandOverResult): Promise<void> => {
            if (handedOver !== HandOverResult.RunHere) {
              return WorkspaceCreatedMessageFirst.handOver({
                incidentId: createdItem.id!,
              });
            }

            return WorkspaceCreatedMessageFirst.postHeld({
              incidentId: createdItem.id!,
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
        type: NotificationTriggerType.Incident,
        id: createdItem.id,
        projectId: createdItem.projectId,
      },
      createChain,
    );

    // The page the declarer lands on lists the alerts it was declared from.
    await alertsLinked;

    return createdItem;
  }

  /*
   * THE REST OF A NEW INCIDENT'S STEPS, once its first steps - its rules,
   * owners and labels, its pages, grouping - are done: its channels,
   * "Incident Created" and the messages that waited for it, video calls, its
   * SLA, reminders, the AI investigation and remediation.
   *
   * Run by the incident's follow-up job (RecordCreatedFollowUp, #12323), or
   * where the incident was made when there is no job, in the order they
   * always ran. Each step catches what it throws, so one that fails never
   * stops the next. Each runs once (CreatedFollowUpSteps): a later run of the
   * job starts at the first step not done.
   *
   * `monitorSteps` changes its monitors' status and pauses their monitoring,
   * for whoever declared it. It is handed in only where the incident was
   * made; the job leaves both to that server
   * (changeMonitorsForCreatedIncident).
   */
  @CaptureSpan()
  public async followUpCreated(data: {
    // The incident, as its steps read it.
    createdItem: Model;
    // The incident, as its "Incident Created" entry describes it.
    incident: Model;
    startingStage: StartingStage;
    feedStartsAt: Date | undefined;
    // The API key that declared it, named on its feed's first entries.
    apiKeyActor: FeedApiKeyActor;
    steps: CreatedFollowUpSteps;
    monitorSteps?: (() => Promise<void>) | undefined;
    /*
     * False when its job found it resolved by the time it ran
     * (runCreatedFollowUpJob): it opens no channel then.
     */
    opensChannels?: boolean | undefined;
  }): Promise<void> {
    const createdItem: Model = data.createdItem;
    const startingStage: StartingStage = data.startingStage;
    const isOngoing: boolean = StartingStageUtil.isOngoing(startingStage);
    const steps: CreatedFollowUpSteps = data.steps;

    /*
     * Who could not be added to the incident's new Slack channels: set by
     * the channels step, told in those channels right after "Incident
     * Created" (ChannelMembersNotAddedNotice), so a channel opens on the
     * incident rather than on who is missing from it.
     */
    let membersNotAddedToNewChannels: Array<ChannelMembersNotAdded> = [];

    await steps.run("channels", async () => {
      /*
       * No channel is opened for an incident declared resolved, nor by a
       * job that found it resolved already. Its created feed entry still
       * goes to the channels the workspace rules name.
       */
      try {
        if (
          createdItem.projectId &&
          createdItem.id &&
          isOngoing &&
          data.opensChannels !== false
        ) {
          membersNotAddedToNewChannels =
            await this.handleIncidentWorkspaceOperationsAsync(createdItem);
        }
      } catch (error) {
        logger.error(
          `Workspace operations failed in IncidentService.followUpCreated: ${error}`,
          {
            projectId: createdItem.projectId?.toString(),
            incidentId: createdItem.id?.toString(),
            userId: createdItem.createdByUserId?.toString(),
          } as LogAttributes,
        );
      }
    });

    await steps.run("created feed", async () => {
      try {
        await this.createIncidentFeedAsync(
          data.incident,
          data.apiKeyActor,
          data.feedStartsAt,
        );
      } catch (error) {
        logger.error(
          `Create incident feed failed in IncidentService.followUpCreated: ${error}`,
          {
            projectId: createdItem.projectId?.toString(),
            incidentId: createdItem.id?.toString(),
            userId: createdItem.createdByUserId?.toString(),
          } as LogAttributes,
        );
      }
    });

    await steps.run("members not added", async () => {
      // Under "Incident Created": who could not be added to the new channels.
      await ChannelMembersNotAddedNotice.noteAll({
        projectId: createdItem.projectId,
        membersNotAdded: membersNotAddedToNewChannels,
      });
    });

    await steps.run("held messages", async () => {
      /*
       * Then what waited for "Incident Created", in the order it was made:
       * the alerts it was declared from, the owners added by its first steps
       * - "Added team Platform to the Incident as the owner" - and anything
       * else posted about the incident meanwhile. Never throws.
       */
      await WorkspaceCreatedMessageFirst.postHeld({
        incidentId: createdItem.id!,
      });
    });

    await steps.run("video calls", async () => {
      /*
       * The video calls the workspace rules ask for, posted after "Incident
       * Created" in the channels the rules just created. Not waited on: a
       * meeting provider that is slow to answer must never hold up the steps
       * below. No call for an incident declared resolved.
       */
      if (createdItem.projectId && createdItem.id && isOngoing) {
        VideoCallRuleExecutor.startCallsForIncident({
          projectId: createdItem.projectId,
          incidentId: createdItem.id,
        }).catch((error: unknown) => {
          logger.error(
            `Starting video calls failed in IncidentService.followUpCreated: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              incidentId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        });
      }
    });

    if (data.monitorSteps) {
      await steps.run("monitors", data.monitorSteps);
    }

    await steps.run("sla", async () => {
      /*
       * Create SLA record for incident if a matching rule exists. An incident
       * declared resolved has nothing left to respond to or resolve in time:
       * it starts none. One declared acknowledged was responded to when it
       * was declared, so its response deadline cannot be missed for it.
       */
      if (!isOngoing) {
        return;
      }

      try {
        if (createdItem.projectId && createdItem.id && createdItem.declaredAt) {
          await IncidentSlaService.createSlaForIncident({
            incidentId: createdItem.id,
            projectId: createdItem.projectId,
            declaredAt: createdItem.declaredAt,
            ...(startingStage === StartingStage.Acknowledged
              ? { respondedAt: createdItem.declaredAt }
              : {}),
          });
        }
      } catch (error) {
        logger.error(
          `SLA creation failed in IncidentService.followUpCreated: ${error}`,
          {
            projectId: createdItem.projectId?.toString(),
            incidentId: createdItem.id?.toString(),
            userId: createdItem.createdByUserId?.toString(),
          } as LogAttributes,
        );
      }
    });

    await steps.run("reminders", async () => {
      // Schedule reminder notifications for incident if a matching reminder rule exists
      try {
        if (createdItem.projectId && createdItem.id) {
          await this.refreshReminderSchedule({
            incidentId: createdItem.id,
            projectId: createdItem.projectId,
          });
        }
      } catch (error) {
        logger.error(
          `Reminder scheduling failed in IncidentService.followUpCreated: ${error}`,
          {
            projectId: createdItem.projectId?.toString(),
            incidentId: createdItem.id?.toString(),
            userId: createdItem.createdByUserId?.toString(),
          } as LogAttributes,
        );
      }
    });

    await steps.run("ai investigation", async () => {
      /*
       * AI (AI SRE): automatically investigate the new incident and post a
       * cited root cause analysis to the incident timeline + Slack/Teams.
       * Runs last so the workspace channels already exist, and is gated per
       * project (opt-in) + requires a configured LLM provider. Read-only.
       */
      try {
        if (createdItem.projectId && createdItem.id) {
          /*
           * An incident declared resolved was over before it was declared:
           * nothing to investigate. The runner records why on its AI card -
           * after what stops OneUptime AI for the whole project, such as AI
           * being off, which the card then names instead.
           */
          steps.set(
            "aiInvestigationEnqueued",
            await AIIncidentInvestigationRunner.investigateNewIncident({
              incidentId: createdItem.id,
              projectId: createdItem.projectId,
              createdResolved: !isOngoing,
            }),
          );
        }
      } catch (error) {
        logger.error(
          `AI incident investigation failed in IncidentService.followUpCreated: ${error}`,
          {
            projectId: createdItem.projectId?.toString(),
            incidentId: createdItem.id?.toString(),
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
      // Nothing is left to remediate for an incident declared resolved.
      if (!isOngoing) {
        return;
      }

      try {
        await AutoRemediationRuleEngineService.onIncidentCreated({
          incident: createdItem,
          isInvestigationQueued: steps.get("aiInvestigationEnqueued") === true,
        });
      } catch (error) {
        logger.error(
          `Apply AI rules failed in IncidentService.followUpCreated: ${error}`,
          {
            projectId: createdItem.projectId?.toString(),
            incidentId: createdItem.id?.toString(),
          } as LogAttributes,
        );
      }
    });
  }

  /*
   * A new incident's monitors take the status it was declared with, and
   * their monitoring pauses when it pauses monitoring. Both are done for
   * whoever declared it, with their permissions (`onCreate`), so they run
   * where the incident was made, never in the job, which acts as OneUptime.
   * Never throws.
   */
  private async changeMonitorsForCreatedIncident(data: {
    createdItem: Model;
    onCreate: OnCreate<Model>;
    isOngoing: boolean;
  }): Promise<void> {
    const createdItem: Model = data.createdItem;
    const isOngoing: boolean = data.isOngoing;

    /*
     * An incident declared resolved leaves its monitors' status alone: only
     * resolving puts them back, and it is resolved already, so nothing ever
     * would. In turn its first state - resolved - gives them nothing back
     * (handleIncidentStateChangeAsync), so a status a monitor holds for
     * another reason stays.
     */
    try {
      if (
        createdItem.changeMonitorStatusToId &&
        createdItem.projectId &&
        isOngoing
      ) {
        await this.handleMonitorStatusChangeAsync(createdItem, data.onCreate);
      }
    } catch (error) {
      logger.error(
        `Monitor status change failed in IncidentService.onCreateSuccess: ${error}`,
        {
          projectId: createdItem.projectId?.toString(),
          incidentId: createdItem.id?.toString(),
          userId: createdItem.createdByUserId?.toString(),
        } as LogAttributes,
      );
    }

    /*
     * Nor does it pause their monitoring: nothing would ever resume it, since
     * only resolving the incident does.
     */
    if (!isOngoing) {
      return;
    }

    try {
      await this.disableActiveMonitoringIfManualIncident(createdItem.id!);
    } catch (error) {
      logger.error(
        `Disable active monitoring failed in IncidentService.onCreateSuccess: ${error}`,
        {
          projectId: createdItem.projectId?.toString(),
          incidentId: createdItem.id?.toString(),
          userId: createdItem.createdByUserId?.toString(),
        } as LogAttributes,
      );
    }
  }

  /*
   * What the incident's follow-up job keeps from its create
   * (RecordCreatedFollowUp, #12323): what its steps need that the incident
   * itself does not keep. Read back by readCreatedFollowUpContext.
   */
  private getCreatedFollowUpContext(data: {
    onCreate: OnCreate<Model>;
    incident: Model;
    startingStage: StartingStage;
    feedStartsAt: Date | undefined;
  }): JSONObject {
    const props: DatabaseCommonInteractionProps = data.onCreate.createBy.props;
    const apiKeyActor: FeedApiKeyActor = FeedApiKeyActorUtil.fromProps(props);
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
      ...(apiKeyActor.apiKeyId
        ? {
            apiKeyId: apiKeyActor.apiKeyId.toString(),
            apiKeyName: apiKeyActor.apiKeyName || "",
          }
        : {}),
      // OneUptime's own create: the job may do for it what it did.
      isCreatedAsRoot: props.isRoot === true,
      // As it read when it was declared, for its "Incident Created" entry.
      createdStateName: data.incident.currentIncidentState?.name || "",
      createdSeverityName: data.incident.incidentSeverity?.name || "",
      // For a take-over: the owners its first steps add from its create.
      declaredFromAlertIds: this.getAlertIdsDeclaredWith(data.onCreate).map(
        (alertId: ObjectID): string => {
          return alertId.toString();
        },
      ),
      carriesOverAlertOwners: this.carriesOverAlertOwners(data.onCreate),
      ownerUserIds: idsOf(miscDataProps["ownerUsers"]),
      ownerTeamIds: idsOf(miscDataProps["ownerTeams"]),
      notifyOwners:
        props.isRoot === true && miscDataProps["notifyOwners"] === true,
      ...this.getMonitorCreateAdditionsForFollowUp(data.onCreate),
    };
  }

  /*
   * What the monitor that opened the incident handed over with its create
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
   * Adds what the monitor that opened the incident handed over with its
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
      incidentId: data.createdItem.id?.toString(),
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
        await MonitorCreateAdditionsUtil.applyToIncident({
          projectId: data.createdItem.projectId!,
          incidentId: data.createdItem.id!,
          additions: additions,
        });
      });
    } catch (error) {
      logger.error(
        `Adding what a monitor handed over with an incident's create failed in IncidentService.onCreateSuccess: ${error}`,
        logAttributes,
      );
    }
  }

  private readCreatedFollowUpContext(
    context: JSONObject,
  ): IncidentCreatedFollowUpContext {
    const text: (key: string) => string = (key: string): string => {
      return typeof context[key] === "string" ? (context[key] as string) : "";
    };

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

    const feedStartsAt: Date | undefined = text("feedStartsAt")
      ? new Date(text("feedStartsAt"))
      : undefined;

    return {
      startingStage: StartingStageUtil.fromCarryForward({
        startingStage: text("startingStage"),
      }),
      feedStartsAt:
        feedStartsAt && !isNaN(feedStartsAt.getTime())
          ? feedStartsAt
          : undefined,
      apiKeyActor: text("apiKeyId")
        ? {
            apiKeyId: new ObjectID(text("apiKeyId")),
            apiKeyName: text("apiKeyName") || undefined,
          }
        : {},
      isCreatedAsRoot: context["isCreatedAsRoot"] === true,
      createdStateName: text("createdStateName"),
      createdSeverityName: text("createdSeverityName"),
      declaredFromAlertIds: ids("declaredFromAlertIds"),
      carriesOverAlertOwners: context["carriesOverAlertOwners"] === true,
      ownerUserIds: ids("ownerUserIds"),
      ownerTeamIds: ids("ownerTeamIds"),
      notifyOwners: context["notifyOwners"] === true,
      monitorCreateAdditions: MonitorCreateAdditionsUtil.read(
        context["monitorCreateAdditions"],
      ),
    };
  }

  /*
   * The incident as its follow-up job's steps read it: every column its
   * rules match on, and what its steps write about it. Null when it is gone.
   */
  private async readCreatedIncidentForFollowUp(
    incidentId: ObjectID,
  ): Promise<Model | null> {
    return await this.findOneById({
      id: incidentId,
      select: {
        ...IncidentOwnerRuleEngineService.resourceSelectForRuleRun,
        onCallDutyPolicies: { _id: true },
        incidentNumber: true,
        incidentNumberWithPrefix: true,
        isPrivate: true,
        createdAt: true,
        declaredAt: true,
        currentIncidentStateId: true,
        changeMonitorStatusToId: true,
        rootCause: true,
        createdStateLog: true,
        shouldStatusPageSubscribersBeNotifiedOnIncidentCreated: true,
        createdNotificationHeldAt: true,
        isCreatedAutomatically: true,
      },
      props: {
        isRoot: true,
      },
    });
  }

  /*
   * The incident as its "Incident Created" entry describes it, as its create
   * read it back: its state and severity as it was declared with them.
   */
  private async readCreatedIncidentForFeed(
    incidentId: ObjectID,
    context: { createdStateName: string; createdSeverityName: string },
  ): Promise<Model | null> {
    const incident: Model | null = await this.findOneById({
      id: incidentId,
      select: {
        projectId: true,
        incidentNumber: true,
        incidentNumberWithPrefix: true,
        title: true,
        description: true,
        incidentSeverity: {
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
        currentIncidentState: {
          name: true,
        },
        labels: {
          name: true,
        },
        isScopedToStatusPages: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (incident && context.createdStateName) {
      const state: IncidentState = new IncidentState();
      state.name = context.createdStateName;
      incident.currentIncidentState = state;
    }

    if (incident && context.createdSeverityName) {
      const severity: IncidentSeverity = new IncidentSeverity();
      severity.name = context.createdSeverityName;
      incident.incidentSeverity = severity;
    }

    return incident;
  }

  /*
   * THE INCIDENT'S FOLLOW-UP JOB (RecordCreatedFollowUp, #12323), handed its
   * create's context.
   *
   * Normally the server that declared the incident ran its first steps and
   * handed the rest over: the job runs the rest (followUpCreated) - first
   * its pages, when that server left them to the job: they failed there
   * (PagingLeftToJob, #13595). When that server stopped first, the job takes
   * over every step (takeOverCreated). Throws when the incident cannot be
   * read, so the job runs again later. One that is gone needs nothing more.
   */
  @CaptureSpan()
  public async runCreatedFollowUpJob(data: {
    incidentId: ObjectID;
    context: JSONObject;
    isTakeOver: boolean;
    steps: CreatedFollowUpSteps;
  }): Promise<void> {
    const createdItem: Model | null = await this.readCreatedIncidentForFollowUp(
      data.incidentId,
    );

    if (!createdItem) {
      logger.info(
        `Incident ${data.incidentId.toString()} is gone, so its create's follow-up job has nothing left to do.`,
      );
      return;
    }

    /*
     * The job may run a while after the incident was declared - behind a
     * storm's jobs, or once its server stopped. One resolved by then gets
     * no channel of its own: its resolve archived the channels it had, and
     * one opened now would stay open.
     */
    const opensChannels: boolean = !(await this.isIncidentResolved({
      incidentId: data.incidentId,
    }));

    if (data.isTakeOver) {
      await this.takeOverCreated({
        createdItem: createdItem,
        context: data.context,
        steps: data.steps,
        opensChannels: opensChannels,
      });
      return;
    }

    const context: IncidentCreatedFollowUpContext =
      this.readCreatedFollowUpContext(data.context);
    const startingStage: StartingStage = context.startingStage;
    const steps: CreatedFollowUpSteps = data.steps;

    /*
     * Its pages, when the server that declared it left them to the job: they
     * failed there (PagingLeftToJob, #13595). Run first, as a take-over runs
     * them, with what its on-call rules paged there: only what has not run
     * is paged, and only the entries its feed lacks are written. A run of
     * them that fails throws, and the job runs again from them - but on its
     * last attempt, when the rest goes on without them (runLeft).
     */
    const pagingLeft: JSONObject | null = steps.getLeft(PAGING_STEP);

    if (pagingLeft) {
      await steps.runLeft(PAGING_STEP, async () => {
        await this.pageLeftOfCreate({
          createdItem: createdItem,
          startingStage: startingStage,
          pagingLeft: pagingLeft,
        });
      });
    }

    await this.followUpCreated({
      createdItem: createdItem,
      incident:
        (await this.readCreatedIncidentForFeed(data.incidentId, context)) ||
        createdItem,
      startingStage: startingStage,
      feedStartsAt: context.feedStartsAt,
      apiKeyActor: context.apiKeyActor,
      steps: steps,
      opensChannels: opensChannels,
    });
  }

  /*
   * A new incident's paging step that failed where it was declared, run
   * with what its on-call rules paged there (PagingLeftToJob): by its
   * follow-up job, or - without a job - again where it was declared
   * (PagingRetriedHere, #13628). Only what has not run is paged, and only
   * the entries its feed lacks are written. Throws when it fails again.
   */
  private async pageLeftOfCreate(data: {
    createdItem: Model;
    startingStage: StartingStage;
    pagingLeft: JSONObject;
  }): Promise<void> {
    const onCallRulesPaging: OnCallRulesPaging = PagingLeftToJob.fromJSON(
      data.pagingLeft,
    );

    await OnCallPageTiming.runAsRecordIsCreated(
      { recordCreatedAt: data.createdItem.createdAt },
      (): Promise<void> => {
        return this.executeOnCallDutyPoliciesAsync(
          data.createdItem,
          data.startingStage,
          onCallRulesPaging,
        );
      },
    );
  }

  /*
   * EVERY STEP OF A NEW INCIDENT, TAKEN OVER BY ITS FOLLOW-UP JOB (#12323):
   * the server that declared it stopped before its first steps were done,
   * and the job's lease ran out.
   *
   * Its first steps run again, as they ran there, and each may have run
   * already. None repeats itself:
   *
   *   - its rules add no owner or label it has, and change nothing they
   *     changed already;
   *   - its first state is written only when it has none;
   *   - what the monitor that opened it handed over adds no owner, member
   *     role or notice it has (MonitorCreateAdditions, #12533), and is
   *     skipped when that server told the job it was in;
   *   - runbooks start only when no rule started one for it;
   *   - its on-call rules page what they paged where it was made, when
   *     that server told the job (OnCallRulesPagingOfCreate, #13626):
   *     worked out again, they would find the policies they added on the
   *     incident already, page one they held right away, and write their
   *     entry twice. They are worked out only when nothing was kept, and
   *     what they page is kept for a later run;
   *   - its on-call policies were claimed before any was paged, so only
   *     those that have not run for it are paged (OnCallPoliciesStart). A
   *     failed paging step is not done: it throws, and the job runs again
   *     from it. The entry that says nobody was paged, for an incident
   *     declared already acknowledged or resolved, is written unless its
   *     feed has it, as one that failed throws too (#13554);
   *   - grouping leaves an incident that has an episode alone.
   *
   * What only its creator could do is left undone: the entry naming the
   * alerts it was declared from, which was the creator's to write, and its
   * monitors' status and paused monitoring when a person or an API key
   * declared it - the job never acts with their permissions.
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
  }): Promise<void> {
    const createdItem: Model = data.createdItem;
    const steps: CreatedFollowUpSteps = data.steps;
    const context: IncidentCreatedFollowUpContext =
      this.readCreatedFollowUpContext(data.context);
    const startingStage: StartingStage = context.startingStage;
    const isOngoing: boolean = StartingStageUtil.isOngoing(startingStage);
    const logAttributes: LogAttributes = {
      projectId: createdItem.projectId?.toString(),
      incidentId: createdItem.id?.toString(),
    } as LogAttributes;

    logger.warn(
      `Incident ${createdItem.id?.toString()}'s follow-up job is taking over its create's steps: the server that declared it stopped before they were done.`,
      logAttributes,
    );

    await steps.run("privacy", async () => {
      try {
        await IncidentPrivacyRuleEngineService.applyRulesToIncident(
          createdItem,
        );
      } catch (error) {
        logger.error(
          `Apply incident privacy rules failed in IncidentService.takeOverCreated: ${error}`,
          logAttributes,
        );
      }
    });

    await steps.run("first state", async () => {
      try {
        const states: PositiveNumber =
          await IncidentStateTimelineService.countBy({
            query: { incidentId: createdItem.id! },
            props: { isRoot: true },
          });

        if (states.toNumber() === 0) {
          await this.handleIncidentStateChangeAsync(
            createdItem,
            context.apiKeyActor,
          );
        }
      } catch (error) {
        logger.error(
          `Handle incident state change failed in IncidentService.takeOverCreated: ${error}`,
          logAttributes,
        );
      }
    });

    /*
     * What the monitor that opened it handed over with its create, unless
     * the server that declared it added that before it stopped
     * (addMonitorCreateAdditions told the job so).
     */
    await steps.run(MONITOR_ADDITIONS_STEP, async () => {
      if (!context.monitorCreateAdditions) {
        return;
      }

      await MonitorCreateAdditionsUtil.applyToIncident({
        projectId: createdItem.projectId!,
        incidentId: createdItem.id!,
        additions: context.monitorCreateAdditions,
      });
    });

    await steps.run("owners", async () => {
      try {
        if (
          context.declaredFromAlertIds.length > 0 &&
          context.carriesOverAlertOwners
        ) {
          await IncidentAlertService.copyAlertOwnersToIncident({
            projectId: createdItem.projectId!,
            incidentId: createdItem.id!,
            alertIds: context.declaredFromAlertIds,
          });
        }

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
          `Add owners failed in IncidentService.takeOverCreated: ${error}`,
          logAttributes,
        );
      }
    });

    await steps.run("owner rules", async () => {
      try {
        await IncidentOwnerRuleEngineService.applyRulesToIncident(createdItem);
      } catch (error) {
        logger.error(
          `Apply incident owner rules failed in IncidentService.takeOverCreated: ${error}`,
          logAttributes,
        );
      }

      // Its owners are in: their "Incident Created" notification may go out.
      await this.releaseCreatedNotificationHeldForOwners({
        incident: createdItem,
        heldAt: createdItem.createdNotificationHeldAt,
      });
    });

    await steps.run("label rules", async () => {
      try {
        await IncidentLabelRuleEngineService.applyRulesToIncident(createdItem);
      } catch (error) {
        logger.error(
          `Apply incident label rules failed in IncidentService.takeOverCreated: ${error}`,
          logAttributes,
        );
      }
    });

    await steps.run("runbooks", async () => {
      // No runbook is started for an incident declared resolved.
      if (!isOngoing) {
        return;
      }

      try {
        const started: PositiveNumber = await RunbookExecutionService.countBy({
          query: {
            incidentId: createdItem.id!,
            triggerType: RunbookTriggerType.Rule,
          },
          props: { isRoot: true },
        });

        if (started.toNumber() === 0) {
          await RunbookRuleEngineService.applyRulesToIncident(createdItem);
        }
      } catch (error) {
        logger.error(
          `Apply runbook rules failed in IncidentService.takeOverCreated: ${error}`,
          logAttributes,
        );
      }
    });

    /*
     * Its on-call rules first, which say what it pages, then the pages, as
     * where it was made, in one step. Not caught: a paging step that fails
     * throws, and the job runs again from it, paging only what has not run.
     *
     * What the rules page is what they paged where it was declared, when
     * that server got as far as them and told the job - or as an earlier run
     * of this job worked it out. Worked out again, they would find the
     * policies they added on the incident already: one they held until
     * working hours, or for OneUptime AI, would page right away, and their
     * entries would be written twice. So they are worked out only when
     * nothing was kept, and what they page is kept
     * (OnCallRulesPagingOfCreate, #13626).
     */
    await steps.run(PAGING_STEP, async () => {
      const onCallRulesPaging: OnCallRulesPaging =
        await OnCallRulesPagingOfCreate.getForTakeOver({
          steps: steps,
          record: createdItem,
          workOut: async (): Promise<OnCallRulesPaging> => {
            try {
              return (
                (await IncidentOnCallRuleEngineService.applyRulesToIncident(
                  createdItem,
                )) || getNoOnCallRulesPaging()
              );
            } catch (error) {
              logger.error(
                `Apply incident on-call rules failed in IncidentService.takeOverCreated: ${error}`,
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
          return this.executeOnCallDutyPoliciesAsync(
            createdItem,
            startingStage,
            onCallRulesPaging,
          );
        },
      );
    });

    await steps.run("grouping", async () => {
      if (!isOngoing) {
        return;
      }

      try {
        await IncidentGroupingEngineService.processIncident(createdItem, {
          mayOpenEpisode: StartingStageUtil.pagesOnCall(startingStage),
        });
      } catch (error) {
        logger.error(
          `Incident grouping failed in IncidentService.takeOverCreated: ${error}`,
          logAttributes,
        );
      }
    });

    await steps.run("monitors", async () => {
      if (!context.isCreatedAsRoot) {
        if (createdItem.changeMonitorStatusToId) {
          logger.warn(
            `Incident ${createdItem.id?.toString()}'s monitors were not given the status it was declared with: whoever declared it stopped before it did, and its follow-up job does not act for them.`,
            logAttributes,
          );
        }
        return;
      }

      await this.changeMonitorsForCreatedIncident({
        createdItem: createdItem,
        onCreate: {
          createBy: { data: createdItem, props: { isRoot: true } },
          carryForward: null,
        },
        isOngoing: isOngoing,
      });
    });

    await this.followUpCreated({
      createdItem: createdItem,
      incident:
        (await this.readCreatedIncidentForFeed(createdItem.id!, context)) ||
        createdItem,
      startingStage: startingStage,
      feedStartsAt: context.feedStartsAt,
      apiKeyActor: context.apiKeyActor,
      steps: steps,
      opensChannels: data.opensChannels,
    });
  }

  // When the incident's feed starts, as onBeforeCreate handed it over.
  private getFeedStartsAt(onCreate: OnCreate<Model>): Date | undefined {
    const carryForward: IncidentCreateCarryForward =
      (onCreate.carryForward as IncidentCreateCarryForward) || null;

    return carryForward?.feedStartsAt instanceof Date
      ? carryForward.feedStartsAt
      : undefined;
  }

  /*
   * When the entry naming the alerts an incident was declared from is filed:
   * a millisecond before its feed starts, where "Incident Created" is filed,
   * so it is the first line of the feed and "Incident Created" the second
   * (#10911).
   */
  private getDeclaredFromAlertsAt(feedStartsAt: Date): Date {
    return new Date(feedStartsAt.getTime() - 1);
  }

  /*
   * The name of the alert incident rule declaring the incident from its
   * alert (INCIDENT_DECLARED_BY_ALERT_INCIDENT_RULE_KEY): read only off a
   * root create that links alerts - OneUptime's own engine - so no API
   * request can put a rule's name on an incident. Null otherwise, and for a
   * name that is not text or is only spaces.
   */
  private getDeclaringAlertIncidentRuleName(data: {
    createBy: CreateBy<Model>;
    alertIdsToLink: Array<ObjectID>;
  }): string | null {
    if (!data.createBy.props.isRoot || data.alertIdsToLink.length === 0) {
      return null;
    }

    const name: unknown =
      data.createBy.miscDataProps?.[
        INCIDENT_DECLARED_BY_ALERT_INCIDENT_RULE_KEY
      ];

    if (typeof name !== "string" || !name.trim()) {
      return null;
    }

    return name.trim();
  }

  // The alert incident rule that declared the incident, by name, if one did.
  private getAlertIncidentRuleNameDeclaredWith(
    onCreate: OnCreate<Model>,
  ): string | undefined {
    const carryForward: IncidentCreateCarryForward =
      (onCreate.carryForward as IncidentCreateCarryForward) || null;

    return carryForward?.declaredByAlertIncidentRuleName || undefined;
  }

  // The validated alert ids an incident is being declared from, if any.
  private getAlertIdsDeclaredWith(onCreate: OnCreate<Model>): Array<ObjectID> {
    const carryForward: IncidentCreateCarryForward =
      (onCreate.carryForward as IncidentCreateCarryForward) || null;

    return carryForward?.alertIdsToLink || [];
  }

  /*
   * Whether the owners of the alerts the incident is declared from become
   * its owners: unless the declaration said false
   * (INCIDENT_CARRY_OVER_ALERT_OWNERS_KEY). Only ever asked with alerts.
   */
  private carriesOverAlertOwners(onCreate: OnCreate<Model>): boolean {
    const carryForward: IncidentCreateCarryForward =
      (onCreate.carryForward as IncidentCreateCarryForward) || null;

    return carryForward?.carryOverAlertOwners !== false;
  }

  /*
   * The alerts the declaration asked to acknowledge that were not
   * acknowledged yet when it was checked - the only ones the caller was
   * authorized for, so the only ones that may be written.
   */
  private getAlertIdsToAcknowledgeDeclaredWith(
    onCreate: OnCreate<Model>,
  ): Array<ObjectID> {
    const carryForward: IncidentCreateCarryForward =
      (onCreate.carryForward as IncidentCreateCarryForward) || null;

    if (!carryForward?.acknowledgedAlertStateId) {
      return [];
    }

    return carryForward.alertIdsToAcknowledge || [];
  }

  /*
   * Who declared the incident, as "Linked by" on the links and the actor of
   * their feed entries: the incident's creator, as DatabaseService decided
   * it (UserAttribution). A user is recorded as themselves and an API key or
   * a workflow as nobody; only OneUptime's own server code names a creator
   * itself.
   */
  private getDeclaringUserId(
    onCreate: OnCreate<Model>,
    createdItem: Model,
  ): ObjectID | undefined {
    if (onCreate.createBy.props.isRoot) {
      return createdItem.createdByUserId || undefined;
    }

    return onCreate.createBy.props.userId || undefined;
  }

  /*
   * The incident was declared from alerts (see onBeforeCreate): link them now
   * that it exists. Awaited, unlike the chain above, so the incident page the
   * user lands on already lists its alerts. Written as root because the
   * caller's right to link them was checked before the incident was created;
   * the user who declared the incident is recorded as the one who linked
   * them. The links write no incident-side feed entries: the chain above
   * posts one "Declared from N alerts" entry instead. A link that fails is
   * logged and never fails the incident.
   *
   * The privacy rules run first: each link's entry on its alert leaves out
   * the incident's title when the incident is private, and a rule can make
   * it private after it was saved. (The alerts' owners are added later in
   * the chain, before its workspace channels are opened.)
   *
   * When the declaration asked for it, the alerts are then acknowledged as
   * the declaring user, which stops their on-call escalation at the
   * workers' next run. That is not waited for: each acknowledgement is a
   * full state change (feed entry, Slack / Microsoft Teams post, owner
   * notification), up to one per alert, and the page the user lands on does
   * not show the alerts' states. It never fails the incident.
   */
  @CaptureSpan()
  private async linkAlertsDeclaredWithIncident(
    onCreate: OnCreate<Model>,
    createdItem: Model,
    privacyRulesApplied: Promise<void>,
  ): Promise<void> {
    const alertIds: Array<ObjectID> = this.getAlertIdsDeclaredWith(onCreate);

    if (alertIds.length === 0 || !createdItem.projectId || !createdItem.id) {
      return;
    }

    await privacyRulesApplied;

    let linkedAlertIds: Array<ObjectID> = [];

    try {
      const result: LinkAlertsToIncidentResult =
        await IncidentAlertService.linkAlertsToIncident({
          projectId: createdItem.projectId,
          incidentId: createdItem.id,
          alertIds: alertIds,
          createdByUserId: this.getDeclaringUserId(onCreate, createdItem),
          declaredWithIncident: true,
          props: {
            isRoot: true,
          },
        });

      linkedAlertIds = [
        ...result.linkedAlertIds,
        ...result.alreadyLinkedAlertIds,
      ];

      if (result.failed.length > 0) {
        logger.error(
          `${result.failed.length} of ${alertIds.length} alerts could not be linked to the incident they were declared with.`,
          {
            projectId: createdItem.projectId.toString(),
            incidentId: createdItem.id.toString(),
          } as LogAttributes,
        );
      }
    } catch (error) {
      logger.error(
        `Linking the alerts an incident was declared from failed in IncidentService.onCreateSuccess: ${error}`,
        {
          projectId: createdItem.projectId.toString(),
          incidentId: createdItem.id.toString(),
        } as LogAttributes,
      );
    }

    const alertIdsToAcknowledge: Array<ObjectID> =
      this.getAlertIdsToAcknowledgeDeclaredWith(onCreate);

    if (alertIdsToAcknowledge.length === 0) {
      return;
    }

    const projectId: ObjectID = createdItem.projectId;
    const incidentId: ObjectID = createdItem.id;

    IncidentAlertService.acknowledgeAlertsDeclaredWithIncident({
      projectId: projectId,
      incidentId: incidentId,
      alertIds: alertIdsToAcknowledge,
      linkedAlertIds: linkedAlertIds,
      acknowledgedByUserId: this.getDeclaringUserId(onCreate, createdItem),
    })
      .then((acknowledged: AcknowledgeDeclaredAlertsResult) => {
        if (acknowledged.failed.length > 0) {
          logger.error(
            `${acknowledged.failed.length} of ${alertIdsToAcknowledge.length} alerts could not be acknowledged when the incident was declared from them.`,
            {
              projectId: projectId.toString(),
              incidentId: incidentId.toString(),
            } as LogAttributes,
          );
        }
      })
      .catch((error: Error) => {
        logger.error(
          `Acknowledging the alerts an incident was declared from failed in IncidentService.onCreateSuccess: ${error}`,
          {
            projectId: projectId.toString(),
            incidentId: incidentId.toString(),
          } as LogAttributes,
        );
      });
  }

  /*
   * Lets go of the owners' "Incident Created" notification an incident's
   * create held (CreatedNotificationHold says when): marks the incident not
   * notified and ends its hold, so the job tells its owners - every owner
   * it has by then. One write that matches only while the incident still
   * holds the hold that began at `heldAt`: one the job took once its hold
   * ran out has had its owners told already, and is never let go again.
   * Without hooks, as every notification marker of an incident is written:
   * nothing they react to changed. It never throws: a failure is logged,
   * and the job takes the incident once its hold has run out.
   */
  private async releaseCreatedNotificationHeldForOwners(data: {
    incident: Model;
    heldAt: Date | undefined;
  }): Promise<void> {
    // Without the hold's time the write could match an incident the job took.
    if (!data.heldAt) {
      return;
    }

    try {
      await this.compareAndSetColumnsByIdWithoutHooks({
        id: data.incident.id!,
        data: {
          isOwnerNotifiedOfResourceCreation: false,
          createdNotificationHeldAt: null as unknown as Date,
        },
        expectedData: {
          isOwnerNotifiedOfResourceCreation: true,
          createdNotificationHeldAt: data.heldAt,
        },
      });
    } catch (error) {
      logger.error(
        `Releasing the Incident Created notification held for the owners failed in IncidentService.onCreateSuccess: ${error}. The owners are told once the hold has lasted ${CreatedNotificationHold.HELD_FOR_AT_MOST_MINUTES} minutes.`,
        {
          projectId: data.incident.projectId?.toString(),
          incidentId: data.incident.id?.toString(),
        } as LogAttributes,
      );
    }
  }

  /*
   * The incidents whose owners' "Incident Created" notification is due, for
   * the job that sends it (IncidentOwner:SendCreatedResourceEmail): read as
   * `select` says, with what takeCreatedNotification needs, each once.
   * Every incident let go - marked not notified - that was created long
   * enough ago for the owners a separate request adds right after the
   * create to be in too, and every incident whose hold nobody let go and
   * nobody will (CreatedNotificationHold.getDue).
   */
  @CaptureSpan()
  public async findCreatedNotificationsDue(data: {
    select: Select<Model>;
    now: Date;
  }): Promise<Array<Model>> {
    const select: Select<Model> = {
      ...data.select,
      isOwnerNotifiedOfResourceCreation: true,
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
   * What findCreatedNotificationsDue reads, run at `now`: the incidents let go
   * long enough ago, and those held too long (CreatedNotificationHold
   * .getDue). Also what the owner notification jobs' dispatcher looks for,
   * to run IncidentOwner:SendCreatedResourceEmail only when one is due (#12153).
   */
  public getCreatedNotificationsDueQueries(
    now: Date,
  ): [Query<Model>, Query<Model>] {
    const due: CreatedNotificationsDue = CreatedNotificationHold.getDue(now);

    return [
      {
        isOwnerNotifiedOfResourceCreation: false,
        createdAt: QueryHelper.lessThanEqualTo(due.createdBefore),
      },
      {
        createdNotificationHeldAt: QueryHelper.lessThanEqualTo(due.heldBefore),
      },
    ];
  }

  /*
   * Takes an incident findCreatedNotificationsDue read, for the job to tell
   * its owners that it was created: marks it notified and ends its hold, in
   * one write that matches only while the incident is still as it was
   * read. True when this call took it; false when it is no longer as read -
   * another run took it, or it was let go meanwhile, and the next run reads
   * it again. So an incident is taken once, and one the job took is never
   * let go after it: its owners are told once.
   */
  @CaptureSpan()
  public async takeCreatedNotification(incident: Model): Promise<boolean> {
    return await this.compareAndSetColumnsByIdWithoutHooks({
      id: incident.id!,
      data: {
        isOwnerNotifiedOfResourceCreation: true,
        createdNotificationHeldAt: null as unknown as Date,
      },
      expectedData: {
        isOwnerNotifiedOfResourceCreation:
          incident.isOwnerNotifiedOfResourceCreation === true,
        createdNotificationHeldAt: (incident.createdNotificationHeldAt ||
          null) as unknown as Date,
      },
    });
  }

  /*
   * Marks that the incident's on-call policies started (OnCallPoliciesStart,
   * #12323), in one write that sets onCallPoliciesStartedAt only while it is
   * empty: true when this call set it, false when an earlier run of the
   * incident's create steps had.
   */
  @CaptureSpan()
  public async claimOnCallPoliciesStart(
    incidentId: ObjectID,
  ): Promise<boolean> {
    return await this.compareAndSetColumnsByIdWithoutHooks({
      id: incidentId,
      data: {
        onCallPoliciesStartedAt: OneUptimeDate.getCurrentDate(),
      },
      expectedData: {
        onCallPoliciesStartedAt: null as unknown as Date,
      },
    });
  }

  /*
   * Creates the incident's own channels and adds its people to them. Hands
   * back who could not be added, for the channels to be told after
   * "Incident Created".
   */
  @CaptureSpan()
  private async handleIncidentWorkspaceOperationsAsync(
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
        await IncidentWorkspaceMessages.createChannelsAndInviteUsersToChannels({
          projectId: createdItem.projectId,
          incidentId: createdItem.id,
          incidentNumber: createdItem.incidentNumber!,
          ...(createdItem.incidentNumberWithPrefix
            ? {
                incidentNumberWithPrefix: createdItem.incidentNumberWithPrefix,
              }
            : {}),
          isPrivate: createdItem.isPrivate === true,
        });

      /*
       * The new channels are on the record already: the rule service stores
       * them before it invites anybody, so whoever joins the incident while
       * they are set up is invited too (WorkspaceNotificationRuleService
       * .createChannelsAndInviteUsersToChannelsBasedOnRules).
       */
      return workspaceResult?.membersNotAdded || [];
    } catch (error) {
      logger.error(
        `Error in handleIncidentWorkspaceOperationsAsync: ${error}`,
        {
          projectId: createdItem.projectId?.toString(),
          incidentId: createdItem.id?.toString(),
        } as LogAttributes,
      );
      throw error;
    }
  }

  /*
   * The status pages a scoped incident is limited to, as a Markdown list for
   * its created feed item. Read on their own rather than in onCreateSuccess's
   * select: a find that selects several many-to-many lists returns a row for
   * every combination of them.
   */
  private async getScopedStatusPagesMarkdown(incident: Model): Promise<string> {
    const incidentWithStatusPages: Model | null = await this.findOneById({
      id: incident.id!,
      select: {
        statusPages: {
          _id: true,
          name: true,
        },
      },
      props: {
        isRoot: true,
      },
    });

    const statusPages: Array<StatusPage> =
      incidentWithStatusPages?.statusPages || [];

    if (statusPages.length === 0) {
      // Scoped to pages that have all been deleted since: hidden everywhere.
      return `- None: the status pages it was limited to have been deleted, so it is not shown on any status page.\n`;
    }

    let markdown: string = "";

    for (const statusPage of statusPages) {
      // A page name is free text: kept from turning into a link or an image.
      markdown += mdText`- [${statusPage.name || "Untitled status page"}](${(await StatusPageService.getStatusPageLinkInDashboard(incident.projectId!, statusPage.id!)).toString()})\n`;
    }

    return markdown;
  }

  @CaptureSpan()
  public async startVideoCallsIfOngoing(data: {
    projectId: ObjectID;
    incidentId: ObjectID;
    /*
     * Whether the incident is resolved, when the caller has read it already
     * (an update's other steps share one read: onUpdateSuccess). Read here
     * otherwise.
     */
    isResolved?: (() => Promise<boolean>) | undefined;
  }): Promise<void> {
    try {
      const isResolved: boolean = data.isResolved
        ? await data.isResolved()
        : await this.isIncidentResolved({
            incidentId: data.incidentId,
          });

      if (isResolved) {
        return;
      }

      await VideoCallRuleExecutor.startCallsForIncident({
        projectId: data.projectId,
        incidentId: data.incidentId,
      });
    } catch (videoCallError: unknown) {
      logger.error(
        `Starting video calls failed in IncidentService.onUpdateSuccess: ${videoCallError}`,
        {
          projectId: data.projectId.toString(),
          incidentId: data.incidentId.toString(),
        } as LogAttributes,
      );
    }
  }

  /*
   * The incident's "Incident Created" entry, posted to its Slack, Microsoft
   * Teams and Mattermost channels as the message that announces it - ahead
   * of the messages its create held back until it
   * (WorkspaceCreatedMessageFirst). Filed at `postedAt` when given - when
   * the incident's feed starts - so it leads the feed whenever it is
   * written, after only the alerts it was declared from.
   */
  @CaptureSpan()
  private async createIncidentFeedAsync(
    incident: Model,
    // The API key that declared it, when one did (Utils/Feed/FeedApiKeyActor).
    apiKeyActor?: FeedApiKeyActor | undefined,
    postedAt?: Date | undefined,
  ): Promise<void> {
    try {
      const createdByUserId: ObjectID | undefined | null =
        incident.createdByUserId || incident.createdByUser?.id;

      const incidentNumberDisplay: string =
        incident.incidentNumberWithPrefix ||
        "#" + incident.incidentNumber?.toString();

      /*
       * The title is plain text - one line, typed by whoever declared the
       * incident, which is anyone holding an incident form's link - placed
       * into Markdown that is rendered without the viewer's safe mode and
       * posted to Slack and Teams. Escaped as MarkdownEscape says a title
       * must be, so "[Reset your password](...)" arrives as those
       * characters, "![](https://tracker...)" is not fetched and "<!here>"
       * is not a mention, while "Site 03 - payments (EU)" reads unchanged.
       * The description stays Markdown: that is what it is written in.
       *
       * The description, the root cause and the remediation notes count
       * only when they say something: one of nothing but spaces and line
       * breaks - which an API write can store - left a heading with nothing
       * under it ("Root Cause:") in the feed, Slack and Teams.
       */
      let feedInfoInMarkdown: string =
        mdText`#### 🚨 Incident ${incidentNumberDisplay} Created:
        
**${incident.title || "No title provided."}**:

${FeedMarkdown.asMarkdown(incident.description?.trim() ? incident.description : "No description provided.")}

`.toString();

      // The state and severity names are plain text, escaped as the title is.
      if (incident.currentIncidentState?.name) {
        feedInfoInMarkdown += mdText`🔴 **Incident State**: ${incident.currentIncidentState.name} \n\n`;
      }

      if (incident.incidentSeverity?.name) {
        feedInfoInMarkdown += mdText`⚠️ **Severity**: ${incident.incidentSeverity.name} \n\n`;
      }

      /*
       * Everything the incident's Affected Resources card lists: monitors,
       * the hosts, clusters and services it is attached to, then its SLOs. A
       * burn-rate incident carries no monitors on purpose, so its SLO is the
       * only resource there is to name - and the feed's only way back to the
       * objective that declared it.
       */
      const resources: Array<LinkedAffectedResource> =
        await LinkedAffectedResources.readForIncident({
          service: this,
          projectId: incident.projectId!,
          incidentId: incident.id!,
        });

      if (resources.length > 0) {
        feedInfoInMarkdown += `🌎 **Resources Affected**:\n`;

        for (const resourceLine of LinkedAffectedResources.getMarkdownLines({
          dashboardUrl: await DatabaseConfig.getDashboardUrl(),
          projectId: incident.projectId!,
          resources: resources,
        })) {
          feedInfoInMarkdown += mdText`${resourceLine}\n`;
        }

        feedInfoInMarkdown += `\n\n`;
      }

      if (incident.isScopedToStatusPages) {
        feedInfoInMarkdown += `📣 **Limited to Status Pages**:\n`;
        feedInfoInMarkdown += await this.getScopedStatusPagesMarkdown(incident);
        feedInfoInMarkdown += `\n\n`;
      }

      if (incident.rootCause?.trim()) {
        feedInfoInMarkdown += mdText`\n
📄 **Root Cause**:

${FeedMarkdown.asMarkdown(incident.rootCause || "No root cause provided.")}

`;
      }

      if (incident.remediationNotes?.trim()) {
        feedInfoInMarkdown += mdText`\n 
🎯 **Remediation Notes**:

${FeedMarkdown.asMarkdown(incident.remediationNotes || "No remediation notes provided.")}


`;
      }

      /*
       * Who is on it, in its channels only (#13787): who holds which role,
       * who owns it, the alerts linked to it and the alert incident rule
       * that declared it - read once, for the card's lines and for what
       * they say (createdCardFacts), so the messages that would say them
       * again right under it are not posted where it says them.
       */
      const card: WorkspaceCreatedCard = await WorkspaceCreatedCardLines.read({
        projectId: incident.projectId!,
        recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
        recordId: incident.id!,
      });

      const incidentCreateMessageBlocks: Array<MessageBlocksByWorkspaceType> =
        await IncidentWorkspaceMessages.getIncidentCreateMessageBlocks({
          incidentId: incident.id!,
          projectId: incident.projectId!,
          card: card,
        });

      await IncidentFeedService.createIncidentFeedItem({
        incidentId: incident.id!,
        projectId: incident.projectId!,
        incidentFeedEventType: IncidentFeedEventType.IncidentCreated,
        displayColor: Red500,
        feedInfoInMarkdown: feedInfoInMarkdown,
        userId: createdByUserId || undefined,
        apiKeyActor: apiKeyActor,
        ...(postedAt ? { postedAt: postedAt } : {}),
        workspaceNotification: {
          appendMessageBlocks: incidentCreateMessageBlocks,
          sendWorkspaceNotification: true,
          announcesRecord: true,
          keepPostsAs: WorkspaceLiveMessageKey.forRecordAnnouncement(
            WorkspaceLiveMessageAnnouncementRecordType.Incident,
            incident.id!,
          ),
          createdCardFacts: card.facts,
        },
      });
    } catch (error) {
      logger.error(`Error in createIncidentFeedAsync: ${error}`, {
        projectId: incident.projectId?.toString(),
        incidentId: incident.id?.toString(),
        userId: incident.createdByUserId?.toString(),
      } as LogAttributes);
      throw error;
    }
  }

  @CaptureSpan()
  private async handleIncidentStateChangeAsync(
    createdItem: Model,
    // The API key that declared it, named on its first state's feed item.
    apiKeyActor?: FeedApiKeyActor | undefined,
  ): Promise<void> {
    try {
      if (!createdItem.currentIncidentStateId) {
        throw new BadDataException("currentIncidentStateId is required");
      }

      if (!createdItem.projectId || !createdItem.id) {
        throw new BadDataException(
          "projectId and id are required for state change",
        );
      }

      await this.changeIncidentState({
        projectId: createdItem.projectId,
        incidentId: createdItem.id,
        incidentStateId: createdItem.currentIncidentStateId,
        shouldNotifyStatusPageSubscribers: Boolean(
          createdItem.shouldStatusPageSubscribersBeNotifiedOnIncidentCreated,
        ),
        isSubscribersNotified: Boolean(
          createdItem.shouldStatusPageSubscribersBeNotifiedOnIncidentCreated,
        ), // we dont want to notify subscribers when incident state changes because they are already notified when the incident is created.
        notifyOwners: false,
        rootCause: createdItem.rootCause,
        stateChangeLog: createdItem.createdStateLog,
        timelineStartsAt: createdItem.declaredAt,
        /*
         * Declared already resolved, the incident holds none of its monitors
         * (onBeforeCreate recorded holdsMonitors false), so its first state -
         * resolved - gives them nothing back (IncidentStateTimelineService).
         * OneUptime's write, carrying the key that declared it, if one did,
         * for that state's feed item.
         */
        props: {
          isRoot: true,
          ...FeedApiKeyActorUtil.toProps(apiKeyActor),
        },
      });
    } catch (error) {
      logger.error(`Error in handleIncidentStateChangeAsync: ${error}`, {
        projectId: createdItem.projectId?.toString(),
        incidentId: createdItem.id?.toString(),
      } as LogAttributes);
      throw error;
    }
  }

  /*
   * Runs the incident's on-call policies - the ones its create named,
   * inherited from a template, or added by its on-call rules - when it
   * starts open. Declared already acknowledged or resolved, somebody is on
   * it or it is over: none of them runs, and its feed says so instead,
   * naming them (OnCallNotRunOnCreate).
   *
   * A policy one of its on-call rules holds until working hours (the
   * paging's holds, by policy id) runs held: it waits, paging nobody, until
   * they begin (OnCallDutyPolicyRunWait). Every other policy pages now.
   *
   * The policies its on-call rules page as observers (OnCallObserverPage)
   * page with them, kept informed, under the same rule: an incident
   * declared already acknowledged or resolved pages no one, and its feed
   * names them with the rest.
   */
  @CaptureSpan()
  private async executeOnCallDutyPoliciesAsync(
    createdItem: Model,
    startingStage: StartingStage,
    paging: OnCallRulesPaging = getNoOnCallRulesPaging(),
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

      /*
       * Claimed before anything is paged (OnCallPoliciesStart, #12323): a
       * later run of the incident's create steps - the follow-up job taking
       * over from a server that stopped - pages only what has not run.
       */
      const started: OnCallPoliciesStarted = await OnCallPoliciesStart.claim({
        claim: (): Promise<boolean> => {
          return this.claimOnCallPoliciesStart(createdItem.id!);
        },
        record: { triggeredByIncidentId: createdItem.id! },
        logAttributes: {
          projectId: createdItem.projectId?.toString(),
          incidentId: createdItem.id?.toString(),
        },
      });

      if (!StartingStageUtil.pagesOnCall(startingStage)) {
        const notRunRecord: OnCallNotRunRecord = {
          incidentId: createdItem.id!,
        };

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
              triggeredByIncidentId: createdItem.id!,
              userNotificationEventType:
                UserNotificationEventType.IncidentCreated,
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
         * logged with the incident and the policy, and counted, rather
         * than lost without a trace (OnCallPolicyStartFailures).
         */
        OnCallPolicyStartFailures.reportSettled({
          projectId: createdItem.projectId,
          record: { triggeredByIncidentId: createdItem.id! },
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
          triggeredByIncidentId: createdItem.id!,
          userNotificationEventType: UserNotificationEventType.IncidentCreated,
        },
      });
    } catch (error) {
      logger.error(`Error in executeOnCallDutyPoliciesAsync: ${error}`, {
        projectId: createdItem.projectId?.toString(),
        incidentId: createdItem.id?.toString(),
      } as LogAttributes);
      throw error;
    }
  }

  @CaptureSpan()
  private async handleMonitorStatusChangeAsync(
    createdItem: Model,
    onCreate: OnCreate<Model>,
  ): Promise<void> {
    try {
      if (createdItem.changeMonitorStatusToId && createdItem.projectId) {
        /*
         * Every monitor the incident lists is put in its status, except one
         * that other incidents declared by hand, or maintenance events, hold
         * in a more severe status: a monitor several hold is in the most
         * severe of theirs (MonitorIncidentPause, #11432), and takes this
         * incident's once they let go. A minor incident declared on a
         * monitor in a major outage used to put it in the minor status
         * while the major outage was still open.
         */
        const monitorIds: Array<ObjectID> =
          await MonitorIncidentPause.getMonitorsTakingStatus({
            projectId: createdItem.projectId,
            monitorIds:
              createdItem.monitors?.map((monitor: Monitor) => {
                return new ObjectID(monitor._id || "");
              }) || [],
            monitorStatusId: createdItem.changeMonitorStatusToId,
            writer: { incidentId: createdItem.id || undefined },
          });

        await MonitorService.changeMonitorStatus(
          createdItem.projectId,
          monitorIds,
          createdItem.changeMonitorStatusToId,
          true, // notifyMonitorOwners
          createdItem.rootCause ||
            "Status was changed because Incident " +
              (createdItem.incidentNumberWithPrefix ||
                "#" + createdItem.incidentNumber?.toString()) +
              " was created.",
          createdItem.createdStateLog,
          onCreate.createBy.props,
          createdItem.declaredAt || undefined,
        );
      }
    } catch (error) {
      logger.error(`Error in handleMonitorStatusChangeAsync: ${error}`, {
        projectId: createdItem.projectId?.toString(),
        incidentId: createdItem.id?.toString(),
      } as LogAttributes);
      throw error;
    }
  }

  /*
   * Pauses the checks of the incident's monitors when the incident, declared
   * by hand, pauses monitoring - except monitors set to keep monitoring
   * during incidents - and resumes any it no longer pauses. Each monitor is
   * worked out from every open incident on it, not from this one alone
   * (MonitorIncidentPause), and its time is left out of uptime while the
   * incidents that pause it put it in no status. An incident OneUptime
   * declared pauses nothing, so its monitors are not read.
   *
   * And each is put in the most severe status of what pauses it, when it is
   * not in it (#11432): the incident stopped pausing it, its status was
   * taken away or made less severe, so the status of what still holds the
   * monitor shows - not the one this incident left behind.
   */
  @CaptureSpan()
  public async disableActiveMonitoringIfManualIncident(
    incidentId: ObjectID,
  ): Promise<void> {
    const incident: Model | null = await this.findOneById({
      id: incidentId,
      select: {
        projectId: true,
        monitors: {
          _id: true,
        },
        isCreatedAutomatically: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!incident) {
      throw new BadDataException("Incident not found");
    }

    if (incident.isCreatedAutomatically || !incident.projectId) {
      return;
    }

    await MonitorIncidentPause.syncMonitors({
      projectId: incident.projectId,
      monitorIds: (incident.monitors || [])
        .filter((monitor: Monitor): boolean => {
          return Boolean(monitor.id);
        })
        .map((monitor: Monitor): ObjectID => {
          return monitor.id!;
        }),
      putInHeldStatus: true,
    });
  }

  @CaptureSpan()
  public async getIncidentIdentifiedDate(incidentId: ObjectID): Promise<Date> {
    const timeline: IncidentStateTimeline | null =
      await IncidentStateTimelineService.findOneBy({
        query: {
          incidentId: incidentId,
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
     * The identified-state timeline is created asynchronously after the
     * incident is committed (see onCreateSuccess), so it may not exist yet, or
     * may be missing entirely if that step failed. Fall back to the incident's
     * creation date instead of throwing, otherwise the owner-notification cron
     * fails permanently for this incident and retries every minute forever.
     */
    const incident: Model | null = await this.findOneById({
      id: incidentId,
      select: {
        createdAt: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (incident && incident.createdAt) {
      return incident.createdAt;
    }

    throw new BadDataException("Incident identified date not found.");
  }

  @CaptureSpan()
  public async findOwners(incidentId: ObjectID): Promise<Array<User>> {
    if (!incidentId) {
      throw new BadDataException("incidentId is required");
    }

    const ownerUsers: Array<IncidentOwnerUser> =
      await IncidentOwnerUserService.findBy({
        query: {
          incidentId: incidentId,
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

    const ownerTeams: Array<IncidentOwnerTeam> =
      await IncidentOwnerTeamService.findBy({
        query: {
          incidentId: incidentId,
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
      ownerUsers.map((ownerUser: IncidentOwnerUser) => {
        return ownerUser.user!;
      }) || [];

    if (ownerTeams.length > 0) {
      const teamIds: Array<ObjectID> =
        ownerTeams.map((ownerTeam: IncidentOwnerTeam) => {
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
    incidentId: ObjectID,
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
     * Owners already on the incident are skipped, not added a second time.
     * Resolves to the owners added, and the ones skipped and why (#9933).
     */
    return await OwnerRuleAssignment.addOwners({
      ownerUserService: IncidentOwnerUserService,
      ownerTeamService: IncidentOwnerTeamService,
      resourceIdColumn: "incidentId",
      resourceId: incidentId,
      projectId: projectId,
      userIds: userIds,
      teamIds: teamIds,
      isOwnerNotified: !notifyOwners,
      props: props,
      onCreatorsBehalf: onCreatorsBehalf,
    });
  }

  /*
   * Where a new incident's postmortem starts when its create names no
   * status (Common/Utils/Incident/PostmortemStatus.getStartingStatus): the
   * project's not started status, or its draft status when the incident is
   * created with a note, its completed status when that note is published.
   * Null when the create names a status - it stands - or the project has
   * none yet (a project from before statuses, until its defaults are
   * added): the incident then starts with none, which reads as not
   * started. Written not to throw on a failed read: a postmortem status
   * must never stop an incident from being declared.
   */
  private async getStartingPostmortemStatusId(data: {
    createBy: CreateBy<Model>;
    projectId: ObjectID;
  }): Promise<ObjectID | null> {
    const pickedStatusId: ObjectID | null = RelationIdUtil.readConsistent(
      data.createBy.data as unknown as Record<string, unknown>,
      POSTMORTEM_STATUS_KEYS,
      "Postmortem Status",
    );

    if (pickedStatusId) {
      return null;
    }

    let statuses: Array<IncidentPostmortemStatus> = [];

    try {
      statuses = await IncidentPostmortemStatusService.getProjectStatuses(
        data.projectId,
      );
    } catch (error) {
      logger.error(
        `Reading the postmortem statuses failed in IncidentService.onBeforeCreate: ${error}`,
        {
          projectId: data.projectId.toString(),
        } as LogAttributes,
      );

      return null;
    }

    const startingStatus: IncidentPostmortemStatus | null =
      PostmortemStatusUtil.getStartingStatus({
        statuses: statuses,
        postmortem: {
          showPostmortemOnStatusPage:
            IncidentPostmortemPublication.isSwitchedOn(
              data.createBy.data.showPostmortemOnStatusPage,
            ),
          postmortemNote: data.createBy.data.postmortemNote,
        },
      });

    return startingStatus?.id || null;
  }

  /*
   * Moves the postmortem once an update that writes its note or its Publish
   * on Status Page switch is written: to the draft status for its first
   * note, to the completed status once published
   * (PostmortemStatusUtil.getAutomaticMove). A hook-free compare-and-set
   * from the status it was in, so a status someone picked meanwhile is
   * never written over. An incident the read before the write did not see
   * is read now, and counts as unwritten and unpublished before the update.
   */
  private async movePostmortemStatusAfterUpdate(data: {
    incidentId: ObjectID;
    projectId: ObjectID;
    written: Record<string, unknown>;
    carryForward: UpdateCarryForward[string] | undefined;
    statusesByProject: Map<string, Array<IncidentPostmortemStatus>>;
  }): Promise<void> {
    if (PostmortemStatusUtil.isStatusWrittenBy(data.written)) {
      return;
    }

    let statusIdBefore: string | null | undefined =
      data.carryForward?.postmortemStatusIdBeforeUpdate;

    if (statusIdBefore === undefined) {
      const current: Model | null = await this.findOneById({
        id: data.incidentId,
        select: {
          postmortemStatusId: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (!current) {
        return;
      }

      statusIdBefore = current.postmortemStatusId
        ? current.postmortemStatusId.toString()
        : null;
    }

    const projectKey: string = data.projectId.toString();

    let statuses: Array<IncidentPostmortemStatus> | undefined =
      data.statusesByProject.get(projectKey);

    if (!statuses) {
      statuses = await IncidentPostmortemStatusService.getProjectStatuses(
        data.projectId,
      );
      data.statusesByProject.set(projectKey, statuses);
    }

    const target: IncidentPostmortemStatus | null =
      PostmortemStatusUtil.getAutomaticMove({
        statuses: statuses,
        stored: data.carryForward?.postmortemBeforeUpdate,
        written: data.written,
        statusIdBefore: statusIdBefore,
      });

    if (!target || !target.id) {
      return;
    }

    // Only while it is still where it was: a null is matched as null.
    const move: Record<string, unknown> = {
      postmortemStatusId: target.id,
    };
    const expected: Record<string, unknown> = {
      postmortemStatusId: statusIdBefore ? new ObjectID(statusIdBefore) : null,
    };

    await this.compareAndSetColumnsByIdWithoutHooks({
      id: data.incidentId,
      data: move as unknown as PartialEntity<Model>,
      expectedData: expected as unknown as PartialEntity<Model>,
    });
  }

  /*
   * "Postmortem Note updated" (or "cleared") in the incident's feed and its
   * Slack and Microsoft Teams channels: once per update of the note, and
   * once per editing session of the postmortem editor, when it closes
   * (IncidentPostmortemDocumentService, #12071).
   *
   * One line and a link to the incident's Postmortem tab, never the note
   * itself (#13704, #13778): a postmortem runs to pages, and placed in the
   * feed it buried the incident's timeline, and in a channel it filled
   * screens with what chat shows badly - tables, long sections. The
   * Postmortem tab shows it as written, with its versions.
   */
  @CaptureSpan()
  public async writePostmortemNoteFeedItem(data: {
    incidentId: ObjectID;
    projectId: ObjectID;
    note: string;
    userId: ObjectID | undefined;
    apiKeyActor?: FeedApiKeyActor | undefined;
    // Worked out here when the caller does not have them.
    incidentLabel?: string | undefined;
    incidentLink?: URL | undefined;
  }): Promise<void> {
    let incidentLabel: string | undefined = data.incidentLabel;

    if (!incidentLabel) {
      const number: { number: number | null; numberWithPrefix: string | null } =
        await this.getIncidentNumber({ incidentId: data.incidentId });
      incidentLabel = `Incident ${number.numberWithPrefix || `#${number.number}`}`;
    }

    const incidentLink: URL =
      data.incidentLink ||
      (await this.getIncidentLinkInDashboard(data.projectId, data.incidentId));

    const postmortemFeedMarkdown: string =
      Service.getPostmortemNoteFeedMarkdown({
        hasNote: IncidentPostmortemPublication.hasNote(data.note),
        incidentLabel: incidentLabel,
        incidentLink: incidentLink,
      });

    await IncidentFeedService.createIncidentFeedItem({
      incidentId: data.incidentId,
      projectId: data.projectId,
      incidentFeedEventType: IncidentFeedEventType.PostmortemNote,
      displayColor: Blue500,
      feedInfoInMarkdown: postmortemFeedMarkdown,
      userId: data.userId,
      apiKeyActor: data.apiKeyActor,
      /*
       * Posted as it reads, opening with its heading: a name in front of
       * "Postmortem Note updated for Incident INC-18" is no sentence. The
       * feed names who wrote or cleared it.
       */
      workspaceNotification: {
        sendWorkspaceNotification: true,
      },
    });
  }

  /*
   * The words of a postmortem note's feed item: what happened to the note,
   * for which incident, and a link to the incident's Postmortem tab.
   */
  public static getPostmortemNoteFeedMarkdown(data: {
    hasNote: boolean;
    incidentLabel: string;
    incidentLink: URL;
  }): string {
    const incident: string = data.incidentLink.toString();
    const postmortemLink: string = URL.fromString(incident)
      .addRoute("/postmortem")
      .toString();

    return data.hasNote
      ? mdText`**📘 Postmortem Note updated for [${data.incidentLabel}](${incident})**\n\n[View postmortem](${postmortemLink})`.toString()
      : mdText`**📘 Postmortem Note cleared for [${data.incidentLabel}](${incident})**\n\nThe postmortem has no note now. [View postmortem](${postmortemLink})`.toString();
  }

  @CaptureSpan()
  public async getIncidentLinkInDashboard(
    projectId: ObjectID,
    incidentId: ObjectID,
  ): Promise<URL> {
    const dashboardUrl: URL = await DatabaseConfig.getDashboardUrl();

    return URL.fromString(dashboardUrl.toString()).addRoute(
      `/${projectId.toString()}/incidents/${incidentId.toString()}`,
    );
  }

  /*
   * What an update that writes the postmortem's note or its Publish on
   * Status Page switch, or switches the incident's Visible on Status Page
   * on, does to one incident, compared with the postmortem as it was before
   * the write (recordStoredValuesBeforeUpdate; see
   * IncidentPostmortemPublication):
   *
   * - a note that reads differently is recorded in the incident feed, and
   *   its Slack and Microsoft Teams channels, once: "Postmortem Note
   *   updated", or "cleared" when it was emptied. Writing back the note the
   *   incident holds - every save of the Edit Postmortem form does - records
   *   nothing. Neither does the postmortem editor writing back what people
   *   are writing together (WriteSource.PostmortemEditor): it records the
   *   update once their editing session closes (#12071);
   * - a note written anywhere but the postmortem editor - the API, a
   *   template, OneUptime AI - is merged into the document people may be
   *   editing together, and every open editor shows it
   *   (PostmortemCollaboration.onNoteWrittenElsewhere);
   * - an update that publishes the postmortem - the status page did not show
   *   it, and does now - queues its subscriber notification
   *   (getNotificationAction). Saving it again, editing it while it is
   *   published and taking it off the status page queue nothing; publishing
   *   it again after that does;
   * - an update that shows a hidden incident queues its postmortem's
   *   notification that was skipped because the incident was hidden - and
   *   only that one, and only while the incident and its postmortem are on
   *   the status page once the update is written: one that was sent, failed
   *   or skipped for another reason stays as it is.
   *
   * Called once the update is written, and after the note's inline images
   * were made public, so the notification never links to images the status
   * page cannot show yet.
   */
  private async applyPostmortemUpdate(data: {
    incidentId: ObjectID;
    projectId: ObjectID;
    incidentLabel: string;
    incidentLink: URL;
    userId: ObjectID | undefined;
    // The API key that made the change, when no person did.
    apiKeyActor?: FeedApiKeyActor | undefined;
    written: Record<string, unknown>;
    postmortemBeforeUpdate: IncidentPostmortemStoredState | undefined;
    // Written back by the postmortem editor (WriteSource.PostmortemEditor).
    isWrittenByPostmortemEditor: boolean;
  }): Promise<void> {
    const comparison: {
      stored: IncidentPostmortemStoredState | undefined;
      written: Record<string, unknown>;
    } = {
      stored: data.postmortemBeforeUpdate,
      written: data.written,
    };

    if (IncidentPostmortemPublication.isNoteChanged(comparison)) {
      const noteValue: string =
        typeof data.written["postmortemNote"] === "string"
          ? data.written["postmortemNote"]
          : "";

      if (!data.isWrittenByPostmortemEditor) {
        await this.writePostmortemNoteFeedItem({
          incidentId: data.incidentId,
          projectId: data.projectId,
          incidentLabel: data.incidentLabel,
          incidentLink: data.incidentLink,
          note: noteValue,
          userId: data.userId,
          apiKeyActor: data.apiKeyActor,
        });

        /*
         * Into the live document, for everyone editing it now and everyone
         * who opens it next. Never holds up the update: a document that
         * could not take it reads the note again when it is next opened.
         */
        PostmortemCollaboration.onNoteWrittenElsewhere({
          projectId: data.projectId,
          incidentId: data.incidentId,
          note: noteValue,
        }).catch((error: unknown): void => {
          logger.error(
            `Merging a postmortem note into its live document failed: ${error}`,
            {
              projectId: data.projectId.toString(),
              incidentId: data.incidentId.toString(),
            } as LogAttributes,
          );
        });
      }
    }

    const action: PostmortemNotificationAction =
      IncidentPostmortemPublication.getNotificationAction(comparison);

    if (action === PostmortemNotificationAction.Queue) {
      await this.queuePostmortemNotification({
        incidentId: data.incidentId,
        postmortemBeforeUpdate: data.postmortemBeforeUpdate,
      });
    }

    if (action === PostmortemNotificationAction.QueueIfSkippedMeanwhile) {
      /*
       * It was on its way when the update read it. The run holding it may
       * have read the postmortem before this update published it, and so
       * skip it as not shown: looked at again now that the update is
       * written, a notification skipped in the meantime is queued again.
       */
      const current: PostmortemNotificationStatusRead | null =
        await this.readPostmortemNotificationStatus(data.incidentId);

      if (
        current &&
        current.status === StatusPageSubscriberNotificationStatus.Skipped
      ) {
        await this.setPostmortemNotificationPending({
          incidentId: data.incidentId,
          expectedStatus: current.status,
        });
      }
    }

    if (action === PostmortemNotificationAction.QueueIfSkippedAsHidden) {
      /*
       * The update showed the incident. Its postmortem's notification was
       * skipped because the incident was hidden - or was on its way, and the
       * run holding it may have skipped it so from a read made before this
       * update. So the incident is read again now that the update is
       * written, and the notification goes back in the queue if it is due
       * (isDueOnceShown: skipped for that reason, with the incident and its
       * postmortem on the status page now) - only while it still stands at
       * that skip, which also keeps two updates that both show the incident
       * from queueing it twice. (The send job looks again after such a skip
       * too, for a skip settled after this.)
       */
      const current: Model | null = await this.findOneById({
        id: data.incidentId,
        select: {
          isVisibleOnStatusPage: true,
          isPrivate: true,
          showPostmortemOnStatusPage: true,
          postmortemNote: true,
          subscriberNotificationStatusOnPostmortemPublished: true,
          subscriberNotificationStatusMessageOnPostmortemPublished: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (IncidentPostmortemPublication.isDueOnceShown(current)) {
        await this.setPostmortemNotificationPending({
          incidentId: data.incidentId,
          expectedStatus: StatusPageSubscriberNotificationStatus.Skipped,
          expectedMessage: IncidentPostmortemPublication.hiddenIncidentMessage,
          message: IncidentPostmortemPublication.shownQueuedMessage,
        });
      }
    }
  }

  /*
   * Queues the postmortem's subscriber notification from where it stood
   * before the update. An incident the read before the write did not see
   * has no such record, so where it stands now is read instead, and a
   * notification on its way already is left to go.
   */
  private async queuePostmortemNotification(data: {
    incidentId: ObjectID;
    postmortemBeforeUpdate: IncidentPostmortemStoredState | undefined;
  }): Promise<void> {
    if (data.postmortemBeforeUpdate) {
      await this.setPostmortemNotificationPending({
        incidentId: data.incidentId,
        expectedStatus:
          data.postmortemBeforeUpdate
            .subscriberNotificationStatusOnPostmortemPublished ?? null,
      });
      return;
    }

    const current: PostmortemNotificationStatusRead | null =
      await this.readPostmortemNotificationStatus(data.incidentId);

    if (!current || IncidentPostmortemPublication.isOnItsWay(current.status)) {
      return;
    }

    await this.setPostmortemNotificationPending({
      incidentId: data.incidentId,
      expectedStatus: current.status,
    });
  }

  // Where the postmortem's subscriber notification stands; null when the incident is gone.
  private async readPostmortemNotificationStatus(
    incidentId: ObjectID,
  ): Promise<PostmortemNotificationStatusRead | null> {
    const incident: Model | null = await this.findOneById({
      id: incidentId,
      select: {
        subscriberNotificationStatusOnPostmortemPublished: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!incident) {
      return null;
    }

    return {
      status:
        incident.subscriberNotificationStatusOnPostmortemPublished ?? null,
    };
  }

  /*
   * Puts the postmortem's subscriber notification back to Pending, with a
   * message saying why (`message`, else that the postmortem was published),
   * for Incident:SendPostmortemNotificationToSubscribers to send it - only
   * while it still stands at `expectedStatus`, and with `expectedMessage`
   * when one is given, so a notification someone else queued again, a job
   * claimed, or a run settled for another reason in the meantime is left to
   * them. A hook-free write of those two columns, like the job's own claim
   * (SubscriberNotificationClaim).
   */
  private async setPostmortemNotificationPending(data: {
    incidentId: ObjectID;
    expectedStatus: StatusPageSubscriberNotificationStatus | null;
    expectedMessage?: string | null | undefined;
    message?: string | undefined;
  }): Promise<void> {
    const isQueued: boolean = await this.compareAndSetColumnsByIdWithoutHooks({
      id: data.incidentId,
      data: {
        subscriberNotificationStatusOnPostmortemPublished:
          StatusPageSubscriberNotificationStatus.Pending,
        subscriberNotificationStatusMessageOnPostmortemPublished:
          data.message || IncidentPostmortemPublication.queuedMessage,
      },
      // A null status or message is matched as null (IS NOT DISTINCT FROM).
      expectedData: {
        subscriberNotificationStatusOnPostmortemPublished: data.expectedStatus,
        ...(data.expectedMessage !== undefined
          ? {
              subscriberNotificationStatusMessageOnPostmortemPublished:
                data.expectedMessage,
            }
          : {}),
      } as unknown as PartialEntity<Model>,
    });

    if (!isQueued) {
      logger.debug(
        `Not queueing incident ${data.incidentId.toString()}'s postmortem notification: it changed since the update read it.`,
      );
    }
  }

  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: ObjectID[],
  ): Promise<OnUpdate<Model>> {
    /*
     * A new title or severity, in the topic of the incident's channels
     * (WorkspaceChannelTopic, #13788). Never throws.
     */
    WorkspaceChannelTopic.refreshAfterUpdate({
      recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
      recordIds: updatedItemIds,
      written: onUpdate.updateBy.data as unknown as Record<string, unknown>,
      severityKeys: ["incidentSeverityId", "incidentSeverity"],
    });

    CustomFieldMappingService.restampAfterMultiRowUpdate({
      definitionModelType: IncidentCustomField,
      updateBy: onUpdate.updateBy,
      updatedItemIds: updatedItemIds,
    });

    /*
     * Correcting a timestamp is the whole point of making these fields
     * editable, so the numbers derived from them have to move. Without this
     * the metric refresh fires only from the three state-timeline hooks, and
     * a corrected declaredAt leaves every derived value stale for good.
     */
    const anchorTimestampChanged: boolean = [
      "impactStartedAt",
      "declaredAt",
      "postmortemPostedAt",
    ].some((key: string) => {
      return Object.prototype.hasOwnProperty.call(onUpdate.updateBy.data, key);
    });

    if (anchorTimestampChanged) {
      for (const itemId of updatedItemIds) {
        this.refreshIncidentMetrics({ incidentId: itemId }).catch(
          (err: Error) => {
            logger.error(err);
          },
        );

        IncidentMeasurementValueService.recomputeForIncident({
          incidentId: itemId,
        }).catch((err: Error) => {
          logger.error(err);
        });
      }
    }

    /*
     * The state the update wrote, under either of its names: onBeforeUpdate
     * refused two that disagree, so this reads one value.
     */
    const updatedIncidentStateId: ObjectID | null =
      RelationIdUtil.readConsistent(
        onUpdate.updateBy.data as unknown as Record<string, unknown>,
        CURRENT_STATE_KEYS,
        "Incident State",
      );

    /*
     * A state written - a reopen among them - or monitors linked can make an
     * incident a monitor's criteria raised open for that monitor again:
     * what those monitors knew of their open incidents no longer counts, so
     * their next result reads them (MonitorOpenRecords; a guard holds every
     * other write of these out: MonitorOpenRecordsWrites.test.ts).
     */
    if (
      updatedIncidentStateId ||
      Object.prototype.hasOwnProperty.call(onUpdate.updateBy.data, "monitors")
    ) {
      await MonitorOpenRecords.forgetMonitorsOfIncidents(updatedItemIds);
    }

    /*
     * The severity the update wrote, under either of its names: the
     * dashboard's forms send the relation, the API, Terraform, workflows and
     * the AI tools the ID column, and onBeforeUpdate refused two that
     * disagree. Its feed entry, SLA recalculation, reminder refresh and
     * metric run for each incident whose severity this changed - compared
     * with the severity it held before the write
     * (recordStoredValuesBeforeUpdate) - so writing back the severity an
     * incident holds runs none of them.
     */
    const writtenIncidentSeverityId: ObjectID | null =
      RelationIdUtil.readConsistent(
        onUpdate.updateBy.data as unknown as Record<string, unknown>,
        SEVERITY_KEYS,
        "Incident Severity",
      );

    /*
     * Whether the update's state is recorded on each incident's timeline
     * (changeIncidentState, just below). A move to a state that is not
     * resolved starts the video calls of the workspace rules that then
     * match (IncidentStateTimelineService.startVideoCallsOnStateTransition),
     * so the update leaves starting them to it (startVideoCallsIfOngoing,
     * below).
     */
    const isStateRecordedByUpdate: boolean = Boolean(
      updatedIncidentStateId && onUpdate.updateBy.props.tenantId,
    );

    if (updatedIncidentStateId && isStateRecordedByUpdate) {
      for (const itemId of updatedItemIds) {
        await this.changeIncidentState({
          projectId: onUpdate.updateBy.props.tenantId as ObjectID,
          incidentId: itemId,
          incidentStateId: updatedIncidentStateId,
          notifyOwners: true,
          shouldNotifyStatusPageSubscribers: true,
          isSubscribersNotified: false,
          rootCause: STATE_CHANGED_WITH_INCIDENT,
          stateChangeLog: undefined,
          props: {
            isRoot: true,
            // The API key that changed it, if one did, for the feed item.
            ...FeedApiKeyActorUtil.toProps(
              FeedApiKeyActorUtil.fromProps(onUpdate.updateBy.props),
            ),
          },
        });
      }
    }

    /*
     * Whether the update writes the postmortem's note or its switch, or may
     * show the incident, and with it the postmortem for the first time: what
     * applyPostmortemUpdate looks at, by the same rule
     * recordStoredValuesBeforeUpdate read for.
     */
    const isPostmortemCompared: boolean =
      IncidentPostmortemPublication.isComparedBy(
        onUpdate.updateBy.data as unknown as Record<string, unknown>,
      );

    /*
     * The postmortem status the update picked, under either of its names:
     * its feed line follows a real change, against the status the incident
     * held before the write (recordStoredValuesBeforeUpdate).
     */
    const writtenPostmortemStatusId: ObjectID | null =
      RelationIdUtil.readConsistent(
        onUpdate.updateBy.data as unknown as Record<string, unknown>,
        POSTMORTEM_STATUS_KEYS,
        "Postmortem Status",
      );

    // Each project's postmortem statuses, read once for the whole update.
    const postmortemStatusesByProject: Map<
      string,
      Array<IncidentPostmortemStatus>
    > = new Map();

    if (updatedItemIds.length > 0) {
      const updatedIncidentData: IncidentUpdatePayload = (onUpdate.updateBy
        .data ?? {}) as IncidentUpdatePayload;

      /*
       * Whether the update links the incidents to a cluster, a resource or
       * a monitor (REMEDIATION_LINK_COLUMNS): OneUptime AI may then try a
       * fix again (onSubjectUpdated, below), even when nothing else changed.
       */
      const writesRemediationLinks: boolean =
        doesWriteRemediationLinks(updatedIncidentData);

      for (const incidentId of updatedItemIds) {
        const incidentCarryForward: UpdateCarryForward[string] | undefined = (
          onUpdate.carryForward as UpdateCarryForward | undefined
        )?.[incidentId.toString()];

        /*
         * An incident the read before the write did not see has no entry,
         * and counts as changed (ReferenceChange), so a real change is never
         * missed.
         */
        const isSeverityChanged: boolean = ReferenceChange.isChanged({
          writtenId: writtenIncidentSeverityId,
          idBeforeUpdate: incidentCarryForward?.severityIdBeforeUpdate,
        });

        /*
         * What the update changed of the title, root cause, description,
         * remediation notes, labels and Send reminders switch, against what
         * the incident held before the write (recordStoredValuesBeforeUpdate).
         * One the read did not see counts as changed.
         */
        const fieldChanges: EventFieldSet = EventFieldChange.getChanges({
          written: updatedIncidentData,
          valuesBeforeUpdate: incidentCarryForward?.valuesBeforeUpdate,
        });

        /*
         * Nothing below follows from this update for this incident: it wrote
         * the incident's state, say, which changeIncidentState above
         * recorded with every follow-on a state change needs - the timeline,
         * owners, subscribers, workspace messages. No feed entry, no
         * postmortem, monitor or status page change, no rule to match again
         * and no fix to try again, so the incident is not read for one.
         * Every state change comes here (StateChangeFollowOn), and a bulk
         * Resolve of thousands of incidents read each one again for nothing,
         * as alerts did before #5309.
         */
        if (
          !this.hasUpdateFollowOn({
            written: updatedIncidentData as Record<string, unknown>,
            carryForward: incidentCarryForward,
            isSeverityChanged: isSeverityChanged,
            fieldChanges: fieldChanges,
            writesRemediationLinks: writesRemediationLinks,
            writtenPostmortemStatusId: writtenPostmortemStatusId,
          })
        ) {
          continue;
        }

        const incident: Model | null = await this.findOneById({
          id: incidentId,
          select: {
            projectId: true,
            incidentNumber: true,
            incidentNumberWithPrefix: true,
          },
          props: {
            isRoot: true,
          },
        });

        const projectId: ObjectID = incident!.projectId!;
        const incidentNumber: number = incident!.incidentNumber!;
        const incidentNumberDisplay: string =
          incident!.incidentNumberWithPrefix || "#" + incidentNumber;
        const incidentLabel: string = `Incident ${incidentNumberDisplay}`;
        const incidentLink: URL = await this.getIncidentLinkInDashboard(
          projectId,
          incidentId,
        );

        /*
         * Linked to what it is about - a cluster, a host, a monitor - after
         * auto-remediation found nothing it could fix on it because it was
         * linked to nothing (#5293): OneUptime AI tries again, when the
         * engine finds it may (onSubjectUpdated). Not awaited: an edit
         * never waits for a fix to start.
         */
        AutoRemediationRuleEngineService.onSubjectUpdated({
          projectId: projectId,
          incidentId: incidentId,
          written: updatedIncidentData,
        }).catch((relinkError: unknown) => {
          logger.error(
            `Trying auto-remediation again failed in IncidentService.onUpdateSuccess: ${relinkError}`,
            {
              projectId: projectId?.toString(),
              incidentId: incidentId?.toString(),
            } as LogAttributes,
          );
        });

        const createdByUserId: ObjectID | undefined | null =
          onUpdate.updateBy.props.userId;

        /*
         * The postmortem's inline images are already public if it is shown
         * on the status page, private if not: DatabaseService made them so
         * as it wrote the update, before this hook (PublishedImages), so
         * the notification queued below never links to a private image.
         */
        if (isPostmortemCompared) {
          await this.applyPostmortemUpdate({
            incidentId: incidentId,
            projectId: projectId,
            incidentLabel: incidentLabel,
            incidentLink: incidentLink,
            userId: createdByUserId || undefined,
            apiKeyActor: FeedApiKeyActorUtil.fromProps(onUpdate.updateBy.props),
            written: updatedIncidentData as Record<string, unknown>,
            postmortemBeforeUpdate: (
              onUpdate.carryForward as UpdateCarryForward | undefined
            )?.[incidentId.toString()]?.postmortemBeforeUpdate,
            isWrittenByPostmortemEditor:
              onUpdate.updateBy.props.writeSource ===
              WriteSource.PostmortemEditor,
          });
        }

        /*
         * Writing the postmortem's first note moves it to the draft status,
         * publishing it on a status page to the completed status, unless the
         * update picked a status itself (Common/Utils/Incident/
         * PostmortemStatus).
         */
        if (
          IncidentPostmortemPublication.isWrittenBy(
            updatedIncidentData as Record<string, unknown>,
          )
        ) {
          try {
            await this.movePostmortemStatusAfterUpdate({
              incidentId: incidentId,
              projectId: projectId,
              written: updatedIncidentData as Record<string, unknown>,
              carryForward: (
                onUpdate.carryForward as UpdateCarryForward | undefined
              )?.[incidentId.toString()],
              statusesByProject: postmortemStatusesByProject,
            });
          } catch (postmortemStatusError) {
            logger.error(
              `Moving the postmortem's status failed in IncidentService.onUpdateSuccess: ${postmortemStatusError}`,
              {
                projectId: projectId?.toString(),
                incidentId: incidentId?.toString(),
              } as LogAttributes,
            );
          }
        }

        /*
         * The reminder rule is matched on the severity and the labels, and
         * reminders can be switched on or off. One refresh covers whatever
         * of those the update changed - clearing the labels included - and
         * none runs when it changed none of them: each refresh restarts the
         * interval, so writing back the labels the incident has must not.
         */
        const shouldRefreshReminders: boolean =
          isSeverityChanged ||
          fieldChanges.labels ||
          fieldChanges.enableReminders;

        // emit postmortem completion time metric when postmortemPostedAt is set
        if (
          Object.prototype.hasOwnProperty.call(
            updatedIncidentData,
            "postmortemPostedAt",
          ) &&
          updatedIncidentData["postmortemPostedAt"]
        ) {
          try {
            const postmortemPostedAt: Date = updatedIncidentData[
              "postmortemPostedAt"
            ] as Date;

            // find the resolved state timeline to calculate time from resolution to postmortem
            const resolvedStateId: ObjectID =
              await IncidentStateTimelineService.getResolvedStateIdForProject(
                projectId,
              );

            const resolvedTimeline: IncidentStateTimeline | null =
              await IncidentStateTimelineService.findOneBy({
                query: {
                  incidentId: incidentId,
                  incidentStateId: resolvedStateId,
                },
                select: {
                  startsAt: true,
                },
                sort: {
                  startsAt: SortOrder.Descending,
                },
                props: {
                  isRoot: true,
                },
              });

            // only emit if the incident has been resolved
            if (resolvedTimeline && resolvedTimeline.startsAt) {
              /*
               * Same dimension set as every other incident metric — including
               * oneuptime.label.* / oneuptime.customField.* — so a dashboard
               * grouped by a label does not silently lose this series.
               */
              const {
                baseMetricAttributes,
              }: { baseMetricAttributes: JSONObject } =
                await this.getIncidentMetricContext({
                  incidentId: incidentId,
                });

              const postmortemMetric: MutableMetric = new MutableMetric();
              postmortemMetric.projectId = projectId;
              postmortemMetric.primaryEntityId = incidentId;
              postmortemMetric.primaryEntityType = ServiceType.Incident;
              postmortemMetric.name =
                IncidentMetricType.PostmortemCompletionTime;
              postmortemMetric.metricPointId =
                IncidentMetricType.PostmortemCompletionTime;
              postmortemMetric.value = OneUptimeDate.getDifferenceInSeconds(
                postmortemPostedAt,
                resolvedTimeline.startsAt,
              );
              postmortemMetric.attributes = {
                ...baseMetricAttributes,
                incidentId: incidentId.toString(),
                projectId: projectId.toString(),
              };
              postmortemMetric.attributeKeys = TelemetryUtil.getAttributeKeys(
                postmortemMetric.attributes,
              );
              postmortemMetric.time = postmortemPostedAt;
              postmortemMetric.timeUnixNano = OneUptimeDate.toUnixNano(
                postmortemMetric.time,
              );
              postmortemMetric.metricPointType = MetricPointType.Sum;
              const postmortemRetentionDays: number =
                await this.getMetricRetentionDays();
              postmortemMetric.retentionDate =
                OneUptimeDate.addRemoveDurationInDays(
                  OneUptimeDate.getCurrentDate(),
                  postmortemRetentionDays,
                );

              await MutableMetricService.createMutableMetrics({
                metrics: [postmortemMetric],
              });

              const postmortemMetricType: MetricType = new MetricType();
              postmortemMetricType.name =
                IncidentMetricType.PostmortemCompletionTime;
              postmortemMetricType.description =
                "Time from incident resolution to postmortem publication";
              postmortemMetricType.unit = "seconds";

              TelemetryUtil.indexMetricNameServiceNameMap({
                metricNameServiceNameMap: {
                  [postmortemMetricType.name]: postmortemMetricType,
                },
                projectId: projectId,
              }).catch((err: Error) => {
                logger.error(err, {
                  projectId: projectId?.toString(),
                  incidentId: incidentId?.toString(),
                } as LogAttributes);
              });
            }
          } catch (metricError) {
            logger.error(
              `Failed to emit postmortem completion time metric: ${metricError}`,
              {
                projectId: projectId?.toString(),
                incidentId: incidentId?.toString(),
              } as LogAttributes,
            );
          }
        }

        let shouldAddIncidentFeed: boolean = false;
        /*
         * Which updates the entry is, for the rules that choose theirs
         * (NotificationRuleUpdates): a severity change, the postmortem's
         * status, and any other edit. A quiet channel that wants severity
         * changes hears of one even when the title changed with it.
         */
        const updateKinds: Array<NotificationRuleUpdateKind> = [];
        /*
         * Written to follow the name of whoever made the change - the
         * person or the API key the entry names, which its message opens
         * with: "Valeria Mustafaeva updated Incident INC-18." Read after a
         * name, "Incident INC-18 was updated." became "Valeria Mustafaeva
         * Incident INC-18 was updated." A change nobody made by hand (a
         * workflow, OneUptime) still reads "Incident INC-18 was updated."
         */
        let feedInfoInMarkdown: string = (
          FeedWorkspaceNotificationUtil.hasAuthor({
            userId: createdByUserId,
            apiKeyActor: FeedApiKeyActorUtil.fromProps(onUpdate.updateBy.props),
          })
            ? mdText`✏️ Updated [${incidentLabel}](${incidentLink.toString()}).`
            : mdText`**[${incidentLabel}](${incidentLink.toString()}) was updated.**`
        ).toString();

        /*
         * A line for each of the title, root cause, description, remediation
         * notes and labels the update really changed: writing back what the
         * incident holds - every save of a card sends its fields - adds none.
         */
        const fieldsMarkdown: MarkdownText =
          await EventFieldChange.getFeedMarkdown({
            written: updatedIncidentData,
            changes: fieldChanges,
            projectId: projectId,
            recordName: "Incident",
          });

        if (!fieldsMarkdown.isEmpty()) {
          feedInfoInMarkdown += fieldsMarkdown.toString();
          shouldAddIncidentFeed = true;
          updateKinds.push(NotificationRuleUpdateKind.Edits);
        }

        /*
         * The custom fields whose value the update really changed - set
         * from the Custom Fields card, Slack, Microsoft Teams or the API -
         * each with its new value, so the feed and the incident's channels
         * hear of it. Writing back the bag the incident holds adds none.
         * A box of its own on a rule's Updates step (issue #7937): an edit
         * of the custom fields alone is CustomFields, and one that changed
         * the title with them is an edit too.
         */
        const customFieldsMarkdown: MarkdownText =
          await this.getCustomFieldsFeedMarkdown({
            projectId: projectId,
            written: (updatedIncidentData as Record<string, unknown>)[
              "customFields"
            ],
            carryForward: (
              onUpdate.carryForward as UpdateCarryForward | undefined
            )?.[incidentId.toString()],
          });

        if (!customFieldsMarkdown.isEmpty()) {
          feedInfoInMarkdown += customFieldsMarkdown.toString();
          shouldAddIncidentFeed = true;
          updateKinds.push(NotificationRuleUpdateKind.CustomFields);
        }

        /*
         * The postmortem status someone picked - on the Postmortem page, the
         * Postmortems list or through the API - when it really changed.
         * OneUptime's own moves (a first note, a publish) are not lines of
         * their own: the note's feed item says what happened.
         */
        if (
          ReferenceChange.isChanged({
            writtenId: writtenPostmortemStatusId,
            idBeforeUpdate: (
              onUpdate.carryForward as UpdateCarryForward | undefined
            )?.[incidentId.toString()]?.postmortemStatusIdBeforeUpdate,
          }) &&
          writtenPostmortemStatusId
        ) {
          const postmortemStatus: IncidentPostmortemStatus | null =
            await IncidentPostmortemStatusService.findOneBy({
              query: {
                _id: writtenPostmortemStatusId,
                projectId: projectId,
              },
              select: {
                name: true,
              },
              props: {
                isRoot: true,
              },
            });

          if (postmortemStatus && postmortemStatus.name) {
            feedInfoInMarkdown += mdText`\n\n**📘 Postmortem Status**:
${postmortemStatus.name}
`;

            shouldAddIncidentFeed = true;
            updateKinds.push(NotificationRuleUpdateKind.Postmortem);
          }
        }

        if (isSeverityChanged && writtenIncidentSeverityId) {
          const incidentSeverity: IncidentSeverity | null =
            await IncidentSeverityService.findOneBy({
              query: {
                _id: writtenIncidentSeverityId,
              },
              select: {
                name: true,
              },
              props: {
                isRoot: true,
              },
            });

          if (incidentSeverity) {
            feedInfoInMarkdown += mdText`\n\n**⚠️ Incident Severity**:
${incidentSeverity.name}
`;

            shouldAddIncidentFeed = true;
            updateKinds.push(NotificationRuleUpdateKind.SeverityChanges);

            // Recalculate SLA deadlines when severity changes
            try {
              await IncidentSlaService.recalculateDeadlines({
                incidentId: incidentId,
              });
            } catch (slaError) {
              logger.error(
                `SLA recalculation failed in IncidentService.onUpdateSuccess: ${slaError}`,
                {
                  projectId: projectId?.toString(),
                  incidentId: incidentId?.toString(),
                } as LogAttributes,
              );
            }

            // emit severity change metric
            try {
              /*
               * Same dimension set as every other incident metric — including
               * oneuptime.label.* / oneuptime.customField.* — so "severity
               * churn by product" is answerable from the metric store.
               */
              const {
                baseMetricAttributes,
              }: { baseMetricAttributes: JSONObject } =
                await this.getIncidentMetricContext({
                  incidentId: incidentId,
                });

              const severityChangeMetric: MutableMetric = new MutableMetric();
              severityChangeMetric.projectId = projectId;
              severityChangeMetric.primaryEntityId = incidentId;
              severityChangeMetric.primaryEntityType = ServiceType.Incident;
              severityChangeMetric.name = IncidentMetricType.SeverityChange;
              severityChangeMetric.metricPointId = `severity-change:${ObjectID.generate().toString()}`;
              severityChangeMetric.value = 1;
              severityChangeMetric.attributes = {
                ...baseMetricAttributes,
                incidentId: incidentId.toString(),
                projectId: projectId.toString(),
                newIncidentSeverityId: incidentSeverity._id?.toString() || "",
                newIncidentSeverityName:
                  incidentSeverity.name?.toString() || "",
              };
              severityChangeMetric.attributeKeys =
                TelemetryUtil.getAttributeKeys(severityChangeMetric.attributes);
              severityChangeMetric.time = OneUptimeDate.getCurrentDate();
              severityChangeMetric.timeUnixNano = OneUptimeDate.toUnixNano(
                severityChangeMetric.time,
              );
              severityChangeMetric.metricPointType = MetricPointType.Sum;
              const severityRetentionDays: number =
                await this.getMetricRetentionDays();
              severityChangeMetric.retentionDate =
                OneUptimeDate.addRemoveDurationInDays(
                  OneUptimeDate.getCurrentDate(),
                  severityRetentionDays,
                );

              await MutableMetricService.createMutableMetrics({
                metrics: [severityChangeMetric],
              });

              const severityChangeMetricType: MetricType = new MetricType();
              severityChangeMetricType.name = IncidentMetricType.SeverityChange;
              severityChangeMetricType.description =
                "Count of incident severity changes";
              severityChangeMetricType.unit = "";

              TelemetryUtil.indexMetricNameServiceNameMap({
                metricNameServiceNameMap: {
                  [severityChangeMetricType.name]: severityChangeMetricType,
                },
                projectId: projectId,
              }).catch((err: Error) => {
                logger.error(err, {
                  projectId: projectId?.toString(),
                  incidentId: incidentId?.toString(),
                } as LogAttributes);
              });
            } catch (metricError) {
              logger.error(
                `Failed to emit severity change metric: ${metricError}`,
                {
                  projectId: projectId?.toString(),
                  incidentId: incidentId?.toString(),
                } as LogAttributes,
              );
            }
          }
        }

        if (shouldRefreshReminders) {
          try {
            await this.refreshReminderSchedule({
              incidentId: incidentId,
              projectId: projectId,
            });
          } catch (reminderError) {
            logger.error(
              `Reminder rescheduling failed in IncidentService.onUpdateSuccess: ${reminderError}`,
              {
                projectId: projectId?.toString(),
                incidentId: incidentId?.toString(),
              } as LogAttributes,
            );
          }
        }

        /*
         * While an investigation rule makes OneUptime AI wait before it
         * investigates the incident (issue #5074), the wait follows what
         * the rules read: its severity, labels, monitors, title and
         * description. A severity raised to one whose rule waits less
         * starts the investigation sooner. Never throws, and reads nothing
         * more when the update changed none of them.
         */
        const changedMonitors: UpdateCarryForward[string] | undefined = (
          onUpdate.carryForward as UpdateCarryForward | undefined
        )?.[incidentId.toString()];

        if (
          isSeverityChanged ||
          fieldChanges.labels ||
          fieldChanges.textColumns.includes("title") ||
          fieldChanges.textColumns.includes("description") ||
          (changedMonitors?.monitorsAdded?.length || 0) > 0 ||
          (changedMonitors?.monitorsRemoved?.length || 0) > 0
        ) {
          await InvestigationRuleWait.onSubjectChanged({
            lane: "Incident",
            projectId: projectId,
            subjectId: incidentId,
          });
        }

        const carryForward: UpdateCarryForward | undefined =
          onUpdate.carryForward;

        /*
         * Whether the incident is resolved, as the update left it: read
         * once, by the first step below that asks - the edit of its
         * monitors, the start of its video calls - and the same answer
         * handed to the other.
         */
        let resolvedAfterUpdate: Promise<boolean> | undefined = undefined;
        const isResolvedAfterUpdate: () => Promise<boolean> =
          (): Promise<boolean> => {
            if (!resolvedAfterUpdate) {
              resolvedAfterUpdate = this.isIncidentResolved({
                incidentId: incidentId,
              });
            }

            return resolvedAfterUpdate;
          };

        // Whether the edit of its monitors worked them out again already.
        let isMonitorPauseWorkedOut: boolean = false;

        if (carryForward) {
          const incidentCarryForward: UpdateCarryForward[string] | undefined =
            carryForward[incidentId.toString()];

          if (incidentCarryForward) {
            if (incidentCarryForward.monitorsRemoved.length > 0) {
              const monitorsRemoved: Array<Monitor> =
                await MonitorService.findBy({
                  query: {
                    _id: QueryHelper.any(
                      incidentCarryForward.monitorsRemoved.map(
                        (monitor: Monitor) => {
                          return new ObjectID(monitor._id?.toString() || "");
                        },
                      ),
                    ),
                  },
                  select: {
                    name: true,
                    _id: true,
                  },
                  limit: LIMIT_PER_PROJECT,
                  skip: 0,
                  props: {
                    isRoot: true,
                  },
                });

              feedInfoInMarkdown += `\n\n**🗑️ Monitors Removed**:\n`;

              // Each name is plain text inside its link's own text.
              for (const monitor of monitorsRemoved) {
                feedInfoInMarkdown += mdText`- [${monitor.name}](${(await MonitorService.getMonitorLinkInDashboard(projectId!, monitor.id!)).toString()})\n`;
              }

              shouldAddIncidentFeed = true;
              updateKinds.push(NotificationRuleUpdateKind.Edits);
            }

            if (incidentCarryForward.monitorsAdded.length > 0) {
              const monitorsAdded: Array<Monitor> = await MonitorService.findBy(
                {
                  query: {
                    _id: QueryHelper.any(
                      incidentCarryForward.monitorsAdded.map(
                        (monitor: Monitor) => {
                          return new ObjectID(monitor._id?.toString() || "");
                        },
                      ),
                    ),
                  },
                  select: {
                    name: true,
                    _id: true,
                  },
                  limit: LIMIT_PER_PROJECT,
                  skip: 0,
                  props: {
                    isRoot: true,
                  },
                },
              );

              feedInfoInMarkdown += `\n\n**🌎 Monitors Added**:\n`;

              for (const monitor of monitorsAdded) {
                feedInfoInMarkdown += mdText`- [${monitor.name}](${(await MonitorService.getMonitorLinkInDashboard(projectId!, monitor.id!)).toString()})\n`;
              }

              shouldAddIncidentFeed = true;
              updateKinds.push(NotificationRuleUpdateKind.Edits);
            }

            const statusPageScopeMarkdown: string =
              await this.getStatusPageScopeFeedMarkdown({
                projectId: projectId,
                incidentId: incidentId,
                change: incidentCarryForward.statusPageScopeChange,
              });

            if (statusPageScopeMarkdown) {
              feedInfoInMarkdown += statusPageScopeMarkdown;
              shouldAddIncidentFeed = true;
              updateKinds.push(NotificationRuleUpdateKind.Edits);
            }

            await this.requeueCreatedNotificationIfAddedPagesWereMissed({
              incidentId: incidentId,
              change: incidentCarryForward.statusPageScopeChange,
            });

            // Saving the status the incident already had changes nothing.
            if (
              incidentCarryForward.oldChangeMonitorStatusIdTo &&
              incidentCarryForward.newMonitorChangeStatusIdTo &&
              this.isMonitorStatusChangedByUpdate(incidentCarryForward)
            ) {
              const oldMonitorStatus: MonitorStatus | null =
                await MonitorStatusService.findOneBy({
                  query: {
                    _id: incidentCarryForward.oldChangeMonitorStatusIdTo,
                  },
                  select: {
                    name: true,
                  },
                  props: {
                    isRoot: true,
                  },
                });

              const newMonitorStatus: MonitorStatus | null =
                await MonitorStatusService.findOneBy({
                  query: {
                    _id: incidentCarryForward.newMonitorChangeStatusIdTo,
                  },
                  select: {
                    name: true,
                  },
                  props: {
                    isRoot: true,
                  },
                });

              if (oldMonitorStatus && newMonitorStatus) {
                feedInfoInMarkdown += mdText`\n\n**🔄 Monitor Status Changed**:\n- **From** ${oldMonitorStatus.name} to ${newMonitorStatus.name}`;
                shouldAddIncidentFeed = true;
                updateKinds.push(NotificationRuleUpdateKind.Edits);
              }
            }

            isMonitorPauseWorkedOut = await this.updateMonitorsForIncidentEdit({
              projectId: projectId,
              incidentId: incidentId,
              incidentNumberDisplay: incidentNumberDisplay,
              carryForward: incidentCarryForward,
              props: onUpdate.updateBy.props,
              isResolvedAfterUpdate: isResolvedAfterUpdate,
            });
          }
        }

        /*
         * Pause Monitoring switched (issue #11141), or the status the
         * incident puts its monitors in taken away: its monitors are paused
         * or resumed as their open incidents now say, and their time counted
         * or left out as they do (MonitorIncidentPause). An edit of the
         * monitors did that already.
         */
        const isMonitorStatusCleared: boolean =
          RelationIdUtil.isPresent(
            onUpdate.updateBy.data as Dictionary<unknown>,
            CHANGE_MONITOR_STATUS_KEYS,
          ) &&
          !RelationIdUtil.readConsistent(
            onUpdate.updateBy.data as Dictionary<unknown>,
            CHANGE_MONITOR_STATUS_KEYS,
            "Monitor Status",
          );

        if (
          !isMonitorPauseWorkedOut &&
          (onUpdate.updateBy.data.pauseMonitoring !== undefined ||
            isMonitorStatusCleared)
        ) {
          try {
            await this.disableActiveMonitoringIfManualIncident(incidentId);
          } catch (pauseError) {
            logger.error(
              `Pausing or resuming the incident's monitors failed in IncidentService.onUpdateSuccess: ${pauseError}`,
              {
                projectId: projectId?.toString(),
                incidentId: incidentId?.toString(),
              } as LogAttributes,
            );
          }
        }

        if (shouldAddIncidentFeed) {
          await IncidentFeedService.createIncidentFeedItem({
            incidentId: incidentId,
            projectId: onUpdate.updateBy.props.tenantId as ObjectID,
            incidentFeedEventType: IncidentFeedEventType.IncidentUpdated,
            displayColor: Gray500,
            feedInfoInMarkdown: feedInfoInMarkdown,
            userId: createdByUserId || undefined,
            apiKeyActor: FeedApiKeyActorUtil.fromProps(onUpdate.updateBy.props),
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
         * description and the monitors. An incident whose runs wait for
         * working hours, changed in one of those, may now match a rule that
         * pages right away: those runs start paging now - a SEV3 raised to
         * SEV1 at night pages at once (WaitingRunsOnRecordChange). Starting
         * a page must not fail the edit.
         */
        const monitorChangesOfIncident: UpdateCarryForward[string] | undefined =
          (onUpdate.carryForward as UpdateCarryForward | undefined)?.[
            incidentId.toString()
          ];

        if (
          WaitingRunsOnRecordChange.isRuleInputChanged({
            isSeverityChanged: isSeverityChanged,
            fieldChanges: fieldChanges,
            isMonitorChanged: Boolean(
              monitorChangesOfIncident &&
                (monitorChangesOfIncident.monitorsAdded.length > 0 ||
                  monitorChangesOfIncident.monitorsRemoved.length > 0),
            ),
          })
        ) {
          try {
            await WaitingRunsOnRecordChange.startForIncident(incidentId);

            // Raised to the highest severity, a page AI holds goes to people.
            if (isSeverityChanged && projectId) {
              await AiFirstResponder.onRecordChanged({
                projectId: projectId,
                incidentId: incidentId,
              });
            }
          } catch (waitingRunsError) {
            logger.error(
              `Starting waiting on-call runs failed in IncidentService.onUpdateSuccess: ${waitingRunsError}`,
              {
                projectId: projectId?.toString(),
                incidentId: incidentId?.toString(),
              } as LogAttributes,
            );
          }

          /*
           * Raised to Critical or re-labelled/re-titled/linked to a monitor:
           * start any video call whose workspace notification rule now matches
           * while the incident is still open, asked with the read of its
           * state the edit of its monitors made, when it made one. Existing
           * calls are deduplicated by VideoCallRuleExecutor.hasCallFor.
           *
           * An update whose state is recorded on the timeline leaves this to
           * the state change, which starts them unless the incident is
           * resolved (IncidentStateTimelineService
           * .startVideoCallsOnStateTransition): starting them here as well
           * read the state once more, and raced that start, each reading the
           * calls the incident had before either made one, to a second
           * meeting. One that writes the state the incident is in already
           * moves nothing, and so starts nothing: the dashboard changes the
           * state on its own, and Terraform sends only what changed, so only
           * an API call or a workflow sends a state with another change.
           */
          if (projectId && !isStateRecordedByUpdate) {
            void this.startVideoCallsIfOngoing({
              projectId: projectId,
              incidentId: incidentId,
              isResolved: isResolvedAfterUpdate,
            });
          }
        }

        /*
         * Raised to Sev 1, or labelled org-wide, the incident may now match
         * owner and on-call rules it did not: they run again, and what they
         * newly do is done - their owners added, their policies paged, as
         * responders or as observers (IncidentRulesOnChange). In the
         * background, one change of the incident at a time: the edit is not
         * held up by it, and never fails for it.
         */
        const ruleInputChange: IncidentRuleInputChange = {
          isSeverityChanged: isSeverityChanged,
          isLabelsChanged: fieldChanges.labels,
        };

        if (
          projectId &&
          IncidentRulesOnChange.isRuleRerunChange(ruleInputChange)
        ) {
          IncidentRulesOnChange.onIncidentChanged({
            incidentId: incidentId,
            projectId: projectId,
            change: ruleInputChange,
          }).catch((rulesError: Error) => {
            logger.error(
              `Running rules again failed in IncidentService.onUpdateSuccess: ${rulesError}`,
              {
                projectId: projectId?.toString(),
                incidentId: incidentId?.toString(),
              } as LogAttributes,
            );
          });
        }
      }
    }

    return onUpdate;
  }

  /*
   * Whether onUpdateSuccess has anything to do for one incident after the
   * state change: each of what follows below, by the same rule it is
   * decided by there, read from the update and what the incident held
   * before it (carryForward) - never from the incident itself, which is
   * read only when one of them holds:
   *
   * - a severity, a title, root cause, description, remediation notes,
   *   labels or Send reminders switch that really changed: the feed, the
   *   SLA, reminders, the investigation wait and the on-call rules;
   * - a link OneUptime AI can fix through (onSubjectUpdated);
   * - the postmortem: its note or switch, showing the incident, its posted
   *   time or a status picked that really changed;
   * - custom field values written (their feed lines);
   * - monitors put on or taken off, a monitor status that really changed,
   *   or a status page scope change (the feed, the monitors, the 'created'
   *   notification).
   */
  private hasUpdateFollowOn(data: {
    written: Record<string, unknown>;
    carryForward: UpdateCarryForward[string] | undefined;
    isSeverityChanged: boolean;
    fieldChanges: EventFieldSet;
    writesRemediationLinks: boolean;
    writtenPostmortemStatusId: ObjectID | null;
  }): boolean {
    if (
      data.isSeverityChanged ||
      EventFieldChange.isAnySet(data.fieldChanges) ||
      data.writesRemediationLinks
    ) {
      return true;
    }

    if (
      IncidentPostmortemPublication.isComparedBy(data.written) ||
      IncidentPostmortemPublication.isWrittenBy(data.written) ||
      Boolean(
        Object.prototype.hasOwnProperty.call(
          data.written,
          "postmortemPostedAt",
        ) && data.written["postmortemPostedAt"],
      )
    ) {
      return true;
    }

    if (
      data.writtenPostmortemStatusId &&
      ReferenceChange.isChanged({
        writtenId: data.writtenPostmortemStatusId,
        idBeforeUpdate: data.carryForward?.postmortemStatusIdBeforeUpdate,
      })
    ) {
      return true;
    }

    if (data.written["customFields"] !== undefined) {
      return true;
    }

    /*
     * Pause Monitoring written, or the monitor status taken away: the
     * incident's monitors are worked out again (#11141).
     */
    if (
      data.written["pauseMonitoring"] !== undefined ||
      (RelationIdUtil.isPresent(data.written, CHANGE_MONITOR_STATUS_KEYS) &&
        !RelationIdUtil.readConsistent(
          data.written,
          CHANGE_MONITOR_STATUS_KEYS,
          "Monitor Status",
        ))
    ) {
      return true;
    }

    const carryForward: UpdateCarryForward[string] | undefined =
      data.carryForward;

    return Boolean(
      carryForward &&
        (carryForward.monitorsAdded.length > 0 ||
          carryForward.monitorsRemoved.length > 0 ||
          carryForward.statusPageScopeChange ||
          this.isMonitorStatusChangedByUpdate(carryForward)),
    );
  }

  /*
   * Whether an update puts the incident's monitors in a different status
   * from the one it held: it writes a status, and not the same one again.
   */
  private isMonitorStatusChangedByUpdate(
    carryForward: UpdateCarryForward[string],
  ): boolean {
    if (!carryForward.newMonitorChangeStatusIdTo) {
      return false;
    }

    return (
      carryForward.newMonitorChangeStatusIdTo.toString().toLowerCase() !==
      (carryForward.oldChangeMonitorStatusIdTo?.toString() || "").toLowerCase()
    );
  }

  /*
   * What an edit of an incident's monitors, or of the status it puts them
   * in, does to the monitors themselves. The feed item records the edit
   * either way; this only decides which monitors change.
   *
   * The monitors taken off the incident are restored, unless another open
   * incident still holds them (markMonitorsActiveForMonitoring), when the
   * incident was open before the update and held its monitors
   * (Incident.holdsMonitors). That includes an update that resolves it as
   * well: resolving restores only the monitors it still holds
   * (IncidentStateTimelineService), so this is the only restore the ones
   * taken off get. A monitor taken off an incident that was resolved
   * already was restored when it resolved, and restoring it again could
   * overwrite a status set since (maintenance, or a manual monitor's status
   * set by hand) - as could restoring one of an incident that never held
   * its monitors (declared already resolved, and reopened since).
   *
   * A resolved incident, as it stands after the update, does nothing else
   * to its monitors. Nothing would clear what it did: an added monitor of a
   * manual incident would never be probed again, and the incident's status
   * would sit on its monitors as false downtime.
   *
   * An open incident:
   * - puts the monitors added in its status, and all of its monitors only
   *   when the edit changes that status. Every save used to put all of them
   *   in it again, overwriting a status a probe had set since;
   * - then pauses the monitors of an incident declared by hand that pauses
   *   monitoring, as declaring it did (disableActiveMonitoringIfManualIncident):
   *   after the status, so the time a pause left out of uptime counts again
   *   once the incident puts its monitors in a status;
   * - holds its monitors from then on (Incident.holdsMonitors), so its
   *   resolve gives them back - even one that held nothing before, as an
   *   incident declared already resolved and reopened since.
   *
   * Returns whether it worked the incident's monitors out again, so the
   * update does not do it twice.
   */
  private async updateMonitorsForIncidentEdit(data: {
    projectId: ObjectID;
    incidentId: ObjectID;
    incidentNumberDisplay: string;
    carryForward: UpdateCarryForward[string];
    props: DatabaseCommonInteractionProps;
    /*
     * Whether the incident is resolved after the write, read once for the
     * whole update (onUpdateSuccess). Read here when not given.
     */
    isResolvedAfterUpdate?: (() => Promise<boolean>) | undefined;
  }): Promise<boolean> {
    const carryForward: UpdateCarryForward[string] = data.carryForward;

    if (
      carryForward.monitorsRemoved.length > 0 &&
      !carryForward.isResolvedBeforeUpdate &&
      carryForward.holdsMonitorsBeforeUpdate !== false
    ) {
      // change these monitors back to operational state.
      await this.markMonitorsActiveForMonitoring(
        data.projectId,
        carryForward.monitorsRemoved,
      );
    }

    const isMonitorStatusChanged: boolean =
      this.isMonitorStatusChangedByUpdate(carryForward);

    if (carryForward.monitorsAdded.length === 0 && !isMonitorStatusChanged) {
      return false;
    }

    /*
     * Read after the update is written, so an edit that resolves the
     * incident as well counts as resolved: changing the state restored the
     * monitors it holds, the added ones included.
     */
    const isResolvedAfterUpdate: boolean = data.isResolvedAfterUpdate
      ? await data.isResolvedAfterUpdate()
      : await this.isIncidentResolved({ incidentId: data.incidentId });

    if (isResolvedAfterUpdate) {
      return false;
    }

    // What the edit does next, it does to monitors the incident then holds.
    if (carryForward.holdsMonitorsBeforeUpdate !== true) {
      await this.recordHoldsMonitors({
        incidentId: data.incidentId,
        holdsMonitors: true,
      });
    }

    await this.putMonitorsInStatusOfEdit({
      projectId: data.projectId,
      incidentId: data.incidentId,
      incidentNumberDisplay: data.incidentNumberDisplay,
      carryForward: carryForward,
      isMonitorStatusChanged: isMonitorStatusChanged,
      props: data.props,
    });

    await this.disableActiveMonitoringIfManualIncident(data.incidentId);

    return true;
  }

  /*
   * Puts the incident's monitors in the status it puts them in after an
   * edit (updateMonitorsForIncidentEdit): the monitors added, and all of
   * them when the edit changes the status.
   */
  private async putMonitorsInStatusOfEdit(data: {
    projectId: ObjectID;
    incidentId: ObjectID;
    incidentNumberDisplay: string;
    carryForward: UpdateCarryForward[string];
    isMonitorStatusChanged: boolean;
    props: DatabaseCommonInteractionProps;
  }): Promise<void> {
    const carryForward: UpdateCarryForward[string] = data.carryForward;
    const isMonitorStatusChanged: boolean = data.isMonitorStatusChanged;

    // The status the incident puts its monitors in after the update.
    const monitorStatusIdToApply: ObjectID | undefined =
      carryForward.isChangeMonitorStatusToCleared
        ? undefined
        : carryForward.newMonitorChangeStatusIdTo ||
          carryForward.oldChangeMonitorStatusIdTo;

    if (
      !monitorStatusIdToApply ||
      (!isMonitorStatusChanged && carryForward.monitorsAdded.length === 0)
    ) {
      return;
    }

    const addedMonitorIds: Array<string> = carryForward.monitorsAdded.map(
      (monitor: Monitor): string => {
        return this.getMonitorIdForComparison(monitor);
      },
    );

    /*
     * The monitors the incident holds now, so a status is only ever put on
     * a monitor the update left on it.
     */
    const incident: Model | null = await this.findOneById({
      id: data.incidentId,
      select: {
        monitors: {
          _id: true,
        },
      },
      props: {
        isRoot: true,
      },
    });

    /*
     * Not a monitor other pauses hold in a more severe status: it shows the
     * most severe of theirs (MonitorIncidentPause, #11432). One whose status
     * this edit made less severe, so another pause's is now the most
     * severe, is put in that one once the edit's pauses are worked out
     * (disableActiveMonitoringIfManualIncident).
     */
    const monitorIdsToChange: Array<ObjectID> =
      await MonitorIncidentPause.getMonitorsTakingStatus({
        projectId: data.projectId,
        monitorIds: (incident?.monitors || [])
          .filter((monitor: Monitor): boolean => {
            return (
              isMonitorStatusChanged ||
              addedMonitorIds.includes(this.getMonitorIdForComparison(monitor))
            );
          })
          .map((monitor: Monitor): ObjectID => {
            return new ObjectID(monitor._id?.toString() || "");
          }),
        monitorStatusId: monitorStatusIdToApply,
        writer: { incidentId: data.incidentId },
      });

    if (monitorIdsToChange.length === 0) {
      return;
    }

    await MonitorService.changeMonitorStatus(
      data.projectId,
      monitorIdsToChange,
      monitorStatusIdToApply,
      true, // notifyMonitorOwners
      "Status was changed because Incident " +
        data.incidentNumberDisplay +
        " was updated.",
      undefined,
      data.props,
    );
  }

  /*
   * The part of an update's feed item that records a change of the status
   * pages the incident is limited to: the pages added and removed, whether
   * the incident is now limited at all, and whether the added pages will be
   * sent the 'created' notification. Empty when the scope did not change.
   *
   * Page names are read as root, like the monitor names above. The pages were
   * validated as this project's when they were written, and the read is
   * filtered on the project anyway. Never throws: the update is already
   * written, and a missing line in the feed must not turn it into an error.
   */
  private async getStatusPageScopeFeedMarkdown(data: {
    projectId: ObjectID;
    incidentId: ObjectID;
    change: StatusPageScopeCarryForward | undefined;
  }): Promise<string> {
    const change: StatusPageScopeCarryForward | undefined = data.change;

    if (
      !change ||
      (change.addedStatusPageIds.length === 0 &&
        change.removedStatusPageIds.length === 0)
    ) {
      return "";
    }

    try {
      const statusPages: Array<StatusPage> = await StatusPageService.findBy({
        query: {
          _id: QueryHelper.any([
            ...change.addedStatusPageIds,
            ...change.removedStatusPageIds,
          ]),
          projectId: data.projectId,
        },
        select: {
          _id: true,
          name: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

      const statusPageLines: (
        ids: Array<string>,
      ) => Promise<MarkdownText> = async (
        ids: Array<string>,
      ): Promise<MarkdownText> => {
        const lines: Array<MarkdownText> = [];

        for (const id of ids) {
          const statusPage: StatusPage | undefined = statusPages.find(
            (page: StatusPage) => {
              return page.id?.toString().toLowerCase() === id;
            },
          );

          if (!statusPage) {
            // Deleted since: its name is gone with it.
            lines.push(mdText`- A deleted status page\n`);
            continue;
          }

          // A page name is free text: kept from turning into a link or an image.
          lines.push(
            mdText`- [${statusPage.name || "Untitled status page"}](${(await StatusPageService.getStatusPageLinkInDashboard(data.projectId, statusPage.id!)).toString()})\n`,
          );
        }

        return FeedMarkdown.join(lines, "");
      };

      let markdown: string = "";

      if (change.addedStatusPageIds.length > 0) {
        markdown += mdText`\n\n**📣 Status Pages Added**:\n${await statusPageLines(change.addedStatusPageIds)}`;
      }

      if (change.removedStatusPageIds.length > 0) {
        markdown += mdText`\n\n**🔕 Status Pages Removed**:\n${await statusPageLines(change.removedStatusPageIds)}`;
      }

      markdown += change.isScoped
        ? `\n\nThis incident is shown on, and notifies the subscribers of, only its selected status pages that list its monitors.\n`
        : `\n\nThis incident is no longer limited to specific status pages: it is shown on every status page that lists its monitors, except pages that only show incidents limited to them.\n`;

      if (change.notificationQueued) {
        markdown += `\nSubscribers of the added status pages will be sent the notification that this incident was created.\n`;
      }

      return markdown;
    } catch (err) {
      logger.error(
        `Failed to describe the status page scope change in the incident feed: ${err}`,
        {
          projectId: data.projectId?.toString(),
          incidentId: data.incidentId?.toString(),
        } as LogAttributes,
      );

      return "";
    }
  }

  // Whether any open incident lists the monitor (Common/Utils/ResolvedState).
  @CaptureSpan()
  public async doesMonitorHaveActiveIncidents(
    monitorId: ObjectID,
    projectId: ObjectID,
  ): Promise<boolean> {
    const incidentCount: PositiveNumber = await this.countBy({
      query: {
        projectId: projectId,
        monitors: QueryHelper.inRelationArray([monitorId]),
        currentIncidentStateId: QueryHelper.any(
          await IncidentStateService.getUnresolvedIncidentStateIds(projectId),
        ),
      },
      upTo: 1,
      props: {
        isRoot: true,
      },
    });

    return incidentCount.toNumber() > 0;
  }

  /*
   * Gives the monitors back once an incident lets go of them - resolved,
   * the monitors taken off it, or deleted. Each monitor is worked out from
   * what still pauses it (MonitorIncidentPause):
   *
   *   - one that other open incidents declared by hand, or scheduled
   *     maintenance events in progress, still hold in a status of theirs
   *     goes to the most severe of those statuses (putInHeldStatus, #11432).
   *     It used to keep the status of the incident that let go while
   *     another incident still held it - Degraded, say, while INC-1 still
   *     said Major Outage - and to go back to operational while maintenance
   *     with a status of its own still held it (#11301);
   *   - any other is returned to operational unless another incident is
   *     still open on it, and resumed unless something still pauses it -
   *     its checks then set its status.
   *
   * Only the incidents that pause a monitor keep it paused: open, declared
   * by hand, holding their monitors and pausing monitoring. A reopened
   * incident holds nothing, so it paused nothing - but it used to count as
   * one still holding the monitor, which then stayed paused for good, its
   * resolve giving back nothing (issue #11141).
   *
   * The time a monitor's pause left out of uptime is counted again from
   * when it resumes, or from the status written here - unless what still
   * pauses it sets no status, which leaves it out until that is over too
   * (MonitorIncidentPause).
   */
  @CaptureSpan()
  public async markMonitorsActiveForMonitoring(
    projectId: ObjectID,
    monitors: Array<Monitor>,
    startsAt?: Date | undefined,
  ): Promise<void> {
    const giveBackEachMonitor: () => Promise<void> = (): Promise<void> => {
      return this.giveBackEachMonitor(projectId, monitors, startsAt);
    };

    /*
     * Many monitors given back at once are followed up together once all
     * are: their network devices stamped at once, and each Slack and
     * Microsoft Teams channel told once of the monitors it would have heard
     * of (MonitorService.followUpStatusChangesTogether, #12330).
     */
    if (monitors.length > 1) {
      return await MonitorService.followUpStatusChangesTogether(
        giveBackEachMonitor,
      );
    }

    return await giveBackEachMonitor();
  }

  // Each monitor given back, one at a time (markMonitorsActiveForMonitoring).
  private async giveBackEachMonitor(
    projectId: ObjectID,
    monitors: Array<Monitor>,
    startsAt?: Date | undefined,
  ): Promise<void> {
    if (monitors.length === 0) {
      return;
    }

    /*
     * Resolve monitors back to the project's operational status. A project
     * can hold more than one operational state, so this lookup MUST be
     * deterministic: without an explicit sort findOneBy falls back to
     * `createdAt DESC` and would resolve monitors into whichever operational
     * status was created most recently (e.g. a user- or fixture-added one)
     * rather than the seeded default. Order by priority ascending (the
     * seeded default operational status is priority 0), tie-broken by the
     * oldest row, matching MonitorService.onBeforeCreate so a monitor's
     * operational status is the same canonical one throughout its lifecycle.
     */
    const resolvedMonitorState: MonitorStatus | null =
      await MonitorStatusService.findOneBy({
        query: {
          projectId: projectId!,
          isOperationalState: true,
        },
        sort: {
          priority: SortOrder.Ascending,
          createdAt: SortOrder.Ascending,
        },
        props: {
          isRoot: true,
        },
        select: {
          _id: true,
        },
      });

    for (const monitor of monitors) {
      /*
       * Per-monitor isolation: one monitor failing here (for example the
       * fail-closed status timeline lock, or a transient DB error) must not
       * abort the loop and strand the REMAINING monitors with
       * disableActiveMonitoringBecauseOfManualIncident still true - a
       * monitor left in that state is skipped by probes and sits in its
       * down status indefinitely, silently accruing downtime. So the
       * monitors are resumed whether or not the project has an operational
       * status to return them to.
       */
      try {
        const pause: MonitorIncidentPauseState | null =
          await MonitorIncidentPause.syncPause({
            projectId: projectId,
            monitorId: monitor.id!,
          });

        if (!pause) {
          continue;
        }

        /*
         * Other incidents declared by hand, or maintenance events, still
         * hold it in a status of theirs: it goes to the most severe of them,
         * whichever let go (#11432).
         */
        const heldStatus: MonitorHeldStatus | null =
          await MonitorIncidentPause.putInHeldStatus({
            state: pause,
            startsAt: startsAt,
          });

        if (heldStatus) {
          await MonitorIncidentPause.markUptime(pause);
          continue;
        }

        /*
         * Don't flip the monitor to operational while other incidents
         * are still open on it — e.g. a metric monitor with group-by
         * may have one incident per series, and resolving one series
         * shouldn't claim the whole monitor is healthy.
         */
        const hasOtherActiveIncidents: boolean =
          await this.doesMonitorHaveActiveIncidents(monitor.id!, projectId!);

        if (!hasOtherActiveIncidents && resolvedMonitorState) {
          /*
           * changeMonitorStatus performs the same latest-status dedupe check
           * this loop used to do inline, and additionally absorbs the two
           * recoverable error classes (status already set by a concurrent
           * writer, lock not acquired after retries) by skipping the write,
           * so the common failure modes never even reach the catch below.
           * notifyOwners is true to preserve the previous behavior here: the
           * created row had isOwnerNotified unset, so owners were notified.
           */
          await MonitorService.changeMonitorStatus(
            projectId!,
            [monitor.id!],
            resolvedMonitorState.id!,
            true, // notifyOwners - matches the pre-existing behavior of this loop.
            undefined,
            undefined,
            {
              isRoot: true,
            },
            startsAt,
          );
        }

        /*
         * After the status: a time left out ends with the operational status
         * written above, and only one that did not change - already
         * operational, or kept for another incident - needs a row of its own.
         */
        await MonitorIncidentPause.markUptime(pause);
      } catch (err) {
        logger.error(
          `IncidentService.markMonitorsActiveForMonitoring: failed for monitor ${monitor.id?.toString()}; continuing with the remaining monitors.`,
        );
        logger.error(err);
        continue;
      }
    }
  }

  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    deleteBy.query = applyIncidentSelfPrivacyFilter(
      deleteBy.query,
      deleteBy.props,
    );

    // The incidents the delete removes, and the delete held to them.
    const incidents: Array<Model> = await this.findRowsAndHoldDeleteToThem(
      deleteBy,
      {
        _id: true,
        projectId: true,
        incidentEpisodeId: true,
        monitors: {
          _id: true,
        },
        holdsMonitors: true,
      },
    );

    return {
      deleteBy,
      carryForward: {
        incidents: incidents,
        episodeIds: await this.findEpisodesOfIncidents(incidents),
        /*
         * The chat copies of the approval messages of their public notes,
         * which the database deletes with them: replaced once they are gone.
         */
        publicNoteApproval: await PublicNoteApprovalEngine.beforeRecordsDelete({
          kind: PublicNoteKind.Incident,
          records: incidents,
        }),
      },
    };
  }

  /*
   * The episodes the incidents are members of. The database takes the
   * incidents out of them as it deletes them, so each is counted again once
   * they are gone (onDeleteSuccess): an episode's count only goes up as
   * members are added (IncidentEpisodeService.countIncidentsAdded, #12325).
   * Read only for incidents in an episode - an incident names its latest
   * one.
   */
  private async findEpisodesOfIncidents(
    incidents: Array<Model>,
  ): Promise<Array<ObjectID>> {
    const incidentIdsInEpisodes: Array<ObjectID> = incidents
      .filter((incident: Model): boolean => {
        return Boolean(incident.id && incident.incidentEpisodeId);
      })
      .map((incident: Model): ObjectID => {
        return incident.id!;
      });

    if (incidentIdsInEpisodes.length === 0) {
      return [];
    }

    const members: Array<IncidentEpisodeMember> =
      await IncidentEpisodeMemberService.findBy({
        query: {
          incidentId: QueryHelper.any(incidentIdsInEpisodes),
        },
        select: {
          incidentEpisodeId: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    const episodeIds: Map<string, ObjectID> = new Map();

    for (const member of members) {
      if (member.incidentEpisodeId) {
        episodeIds.set(
          member.incidentEpisodeId.toString(),
          member.incidentEpisodeId,
        );
      }
    }

    return Array.from(episodeIds.values());
  }

  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    deletedIds: ObjectID[],
  ): Promise<OnDelete<Model>> {
    // Their public notes' approval messages say the notes were deleted.
    PublicNoteApprovalEngine.afterRecordsDelete({
      delete: (
        onDelete.carryForward as {
          publicNoteApproval?: PublicNoteApprovalDelete;
        } | null
      )?.publicNoteApproval,
      deletedIds: deletedIds,
    });

    if (onDelete.carryForward && onDelete.carryForward.incidents) {
      // The incidents the delete removed, of those onBeforeDelete read.
      for (const incident of Service.getRowsDeleted<Model>({
        rows: onDelete.carryForward.incidents,
        deletedIds: deletedIds,
      })) {
        /*
         * Deleting an incident gives back the monitors it holds - and those
         * of an incident from before that was recorded, which is how
         * monitors an older incident left offline are freed. One that holds
         * nothing (declared already resolved, or resolved since) has nothing
         * of theirs to give back.
         */
        if (
          incident.monitors &&
          incident.monitors.length > 0 &&
          incident.holdsMonitors !== false
        ) {
          await this.markMonitorsActiveForMonitoring(
            incident.projectId!,
            incident.monitors,
          );
        }

        if (incident.projectId && incident.id) {
          const metricRetentionDays: number =
            await this.getMetricRetentionDays();

          await MutableMetricService.tombstoneEntityMetrics({
            projectId: incident.projectId,
            primaryEntityId: incident.id,
            primaryEntityType: ServiceType.Incident,
            metricNames: Object.values(IncidentMetricType),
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
            await IncidentMeasurementService.getMetricNamesForProject(
              incident.projectId,
            );

          await MeasurementMetricWriter.tombstoneAll({
            projectId: incident.projectId,
            primaryEntityId: incident.id,
            primaryEntityType: ServiceType.Incident,
            allMeasurementMetricNames: measurementMetricNames,
          });
        }
      }
    }

    // Their episodes, counted again without them (findEpisodesOfIncidents).
    if (deletedIds.length > 0) {
      for (const episodeId of (onDelete.carryForward?.episodeIds ||
        []) as Array<ObjectID>) {
        try {
          await IncidentEpisodeService.updateIncidentCount(episodeId);
        } catch (error) {
          logger.error(
            `Counting the incidents of episode ${episodeId.toString()} again, after incidents in it were deleted, failed: ${error}`,
            {
              incidentEpisodeId: episodeId.toString(),
            } as LogAttributes,
          );
        }
      }
    }

    return onDelete;
  }

  /*
   * A hard delete - the purge of resolved incidents a project no longer
   * keeps (Utils/Retention/ResolvedRecordRetention, #6903) - runs no
   * onDeleteSuccess: the incidents it takes are resolved, so they hold no
   * monitor to give back, and the metrics they wrote stay until their own
   * retention, as the history the incident charts draw. The approval
   * messages of their public notes in Slack and Teams still say the notes
   * were deleted, as they do after a person's delete, so no one is left
   * approving a note that is gone.
   */
  @CaptureSpan()
  protected override async onHardDeleteSuccess(
    onDelete: OnDelete<Model>,
    itemIdsBeforeDelete: Array<ObjectID>,
  ): Promise<OnDelete<Model>> {
    PublicNoteApprovalEngine.afterRecordsDelete({
      delete: (
        onDelete.carryForward as {
          publicNoteApproval?: PublicNoteApprovalDelete;
        } | null
      )?.publicNoteApproval,
      deletedIds: itemIdsBeforeDelete,
    });

    return onDelete;
  }

  @CaptureSpan()
  public async changeIncidentState(data: {
    projectId: ObjectID;
    incidentId: ObjectID;
    incidentStateId: ObjectID;
    shouldNotifyStatusPageSubscribers: boolean;
    isSubscribersNotified: boolean;
    notifyOwners: boolean;
    rootCause: string | undefined;
    stateChangeLog: JSONObject | undefined;
    props: DatabaseCommonInteractionProps | undefined;
    timelineStartsAt?: Date | string | undefined;
  }): Promise<void> {
    const {
      projectId,
      incidentId,
      incidentStateId,
      shouldNotifyStatusPageSubscribers,
      isSubscribersNotified,
      notifyOwners,
      rootCause,
      stateChangeLog,
      props,
      timelineStartsAt,
    } = data;

    const declaredTimelineStart: Date | undefined = timelineStartsAt
      ? OneUptimeDate.fromString(timelineStartsAt as Date)
      : undefined;

    // get last monitor status timeline.
    const lastIncidentStatusTimeline: IncidentStateTimeline | null =
      await IncidentStateTimelineService.findOneBy({
        query: {
          incidentId: incidentId,
          projectId: projectId,
        },
        select: {
          _id: true,
          incidentStateId: true,
        },
        sort: {
          createdAt: SortOrder.Descending,
        },
        props: {
          isRoot: true,
        },
      });

    if (
      lastIncidentStatusTimeline &&
      lastIncidentStatusTimeline.incidentStateId &&
      lastIncidentStatusTimeline.incidentStateId.toString() ===
        incidentStateId.toString()
    ) {
      return;
    }

    const statusTimeline: IncidentStateTimeline = new IncidentStateTimeline();

    statusTimeline.incidentId = incidentId;
    statusTimeline.incidentStateId = incidentStateId;
    statusTimeline.projectId = projectId;
    statusTimeline.isOwnerNotified = !notifyOwners;
    statusTimeline.shouldStatusPageSubscribersBeNotified =
      shouldNotifyStatusPageSubscribers;

    if (!lastIncidentStatusTimeline && declaredTimelineStart) {
      statusTimeline.startsAt = declaredTimelineStart;
    }

    // Map boolean to enum value
    statusTimeline.subscriberNotificationStatus = isSubscribersNotified
      ? StatusPageSubscriberNotificationStatus.Success
      : StatusPageSubscriberNotificationStatus.Pending;

    if (stateChangeLog) {
      statusTimeline.stateChangeLog = stateChangeLog;
    }
    if (rootCause) {
      statusTimeline.rootCause = rootCause;
    }

    await IncidentStateTimelineService.create({
      data: statusTimeline,
      props: props || {},
    });
  }

  /*
   * Records whether the incident holds its monitors (Incident.holdsMonitors):
   * OneUptime's own bookkeeping, written as root and without the update
   * hooks - it changes nothing anyone sees, and nothing to tell anyone.
   */
  @CaptureSpan()
  public async recordHoldsMonitors(data: {
    incidentId: ObjectID;
    holdsMonitors: boolean;
  }): Promise<void> {
    await this.updateOneById({
      id: data.incidentId,
      data: {
        holdsMonitors: data.holdsMonitors,
      },
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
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

  /*
   * Load the incident + its owners and build the attribute set shared by
   * every incident metric (all values strings for ClickHouse
   * Map(String, String) storage; arrays joined comma-separated). Factored
   * out of refreshIncidentMetrics so one-off metric writers — e.g. the
   * AI time-to-rca metric recorded when an investigation posts its
   * analysis — record the exact same attribute shape.
   */
  @CaptureSpan()
  public async getIncidentMetricContext(data: {
    incidentId: ObjectID;
  }): Promise<{ incident: Model; baseMetricAttributes: JSONObject }> {
    const incident: Model | null = await this.findOneById({
      id: data.incidentId,
      select: {
        projectId: true,
        createdAt: true,
        declaredAt: true,
        postmortemPostedAt: true,
        monitors: {
          _id: true,
          name: true,
        },
        /*
         * The SLOs this incident affects, stamped below so an SLO's Metrics
         * page can chart the incidents that hit it. Only _id and name, which
         * the SLO model allows on relation reads.
         */
        serviceLevelObjectives: {
          _id: true,
          name: true,
        },
        incidentSeverity: {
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

    if (!incident) {
      throw new BadDataException("Incident not found");
    }

    if (!incident.projectId) {
      throw new BadDataException("Incident Project ID not found");
    }

    // fetch owner users and teams for metric attributes
    const ownerUsers: Array<IncidentOwnerUser> =
      await IncidentOwnerUserService.findBy({
        query: {
          incidentId: data.incidentId,
        },
        select: {
          _id: true,
          user: {
            _id: true,
            name: true,
          },
        },
        props: {
          isRoot: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
      });

    const ownerTeams: Array<IncidentOwnerTeam> =
      await IncidentOwnerTeamService.findBy({
        query: {
          incidentId: data.incidentId,
        },
        select: {
          _id: true,
          team: {
            _id: true,
            name: true,
          },
        },
        props: {
          isRoot: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
      });

    const ownerUserIds: Array<string> = ownerUsers
      .map((ownerUser: IncidentOwnerUser) => {
        return ownerUser.user?._id?.toString();
      })
      .filter((id: string | undefined) => {
        return Boolean(id);
      }) as Array<string>;

    const ownerUserNames: Array<string> = ownerUsers
      .map((ownerUser: IncidentOwnerUser) => {
        return ownerUser.user?.name?.toString();
      })
      .filter((name: string | undefined) => {
        return Boolean(name);
      }) as Array<string>;

    const ownerTeamIds: Array<string> = ownerTeams
      .map((ownerTeam: IncidentOwnerTeam) => {
        return ownerTeam.team?._id?.toString();
      })
      .filter((id: string | undefined) => {
        return Boolean(id);
      }) as Array<string>;

    const ownerTeamNames: Array<string> = ownerTeams
      .map((ownerTeam: IncidentOwnerTeam) => {
        return ownerTeam.team?.name?.toString();
      })
      .filter((name: string | undefined) => {
        return Boolean(name);
      }) as Array<string>;

    /*
     * common attributes shared by all incident metrics
     * All values must be strings for ClickHouse Map(String, String) storage.
     * Arrays are joined as comma-separated strings.
     */
    const baseMetricAttributes: JSONObject = {
      incidentId: data.incidentId.toString(),
      projectId: incident.projectId.toString(),
      monitorIds: (
        incident.monitors
          ?.map((monitor: Monitor) => {
            return monitor._id?.toString();
          })
          .filter(Boolean) || []
      ).join(", "),
      monitorNames: (
        incident.monitors
          ?.map((monitor: Monitor) => {
            return monitor.name?.toString();
          })
          .filter(Boolean) || []
      ).join(", "),
      /*
       * Comma-joined like monitorIds: one incident can affect several SLOs.
       * The SLO Metrics page filters its Incident tab on
       * serviceLevelObjectiveIds (SERVICE_LEVEL_OBJECTIVE_IDS_METRIC_ATTRIBUTE
       * in Common/Utils/Slo/SloMetricType), so the key must not be renamed.
       */
      serviceLevelObjectiveIds: (
        incident.serviceLevelObjectives
          ?.map((serviceLevelObjective: ServiceLevelObjective) => {
            return serviceLevelObjective._id?.toString();
          })
          .filter(Boolean) || []
      ).join(", "),
      serviceLevelObjectiveNames: (
        incident.serviceLevelObjectives
          ?.map((serviceLevelObjective: ServiceLevelObjective) => {
            return serviceLevelObjective.name?.toString();
          })
          .filter(Boolean) || []
      ).join(", "),
      incidentSeverityId: incident.incidentSeverity?._id?.toString(),
      incidentSeverityName: incident.incidentSeverity?.name?.toString(),
      ownerUserIds: ownerUserIds.join(", "),
      ownerUserNames: ownerUserNames.join(", "),
      ownerTeamIds: ownerTeamIds.join(", "),
      ownerTeamNames: ownerTeamNames.join(", "),
      /*
       * oneuptime.label.* / oneuptime.customField.* — namespaced, so they can
       * never collide with the unprefixed dimensions above.
       */
      ...MetricResourceAttributeUtil.getResourceAttributes({
        labels: incident.labels,
        customFields: incident.customFields,
      }),
    };

    return { incident, baseMetricAttributes };
  }

  /*
   * AI measurement layer: record how long the incident waited for its
   * AI root-cause analysis — seconds from incident creation to now, written
   * once from IncidentInvestigationRunner.postAnalysis. Deliberately NOT
   * part of refreshIncidentMetrics: the refresh's replace-list excludes
   * this metric name, so refreshes never tombstone it.
   */
  @CaptureSpan()
  public async recordTimeToRootCausePostedMetric(data: {
    incidentId: ObjectID;
  }): Promise<void> {
    const {
      incident,
      baseMetricAttributes,
    }: { incident: Model; baseMetricAttributes: JSONObject } =
      await this.getIncidentMetricContext({ incidentId: data.incidentId });

    const now: Date = OneUptimeDate.getCurrentDate();
    const incidentCreatedAt: Date =
      incident.createdAt || incident.declaredAt || now;

    const metricRetentionDays: number = await this.getMetricRetentionDays();
    const retentionDate: Date = OneUptimeDate.addRemoveDurationInDays(
      OneUptimeDate.getCurrentDate(),
      metricRetentionDays,
    );

    const timeToRcaMetric: MutableMetric = new MutableMetric();

    timeToRcaMetric.projectId = incident.projectId!;
    timeToRcaMetric.primaryEntityId = incident.id!;
    timeToRcaMetric.primaryEntityType = ServiceType.Incident;
    timeToRcaMetric.name = IncidentMetricType.TimeToRootCausePosted;
    timeToRcaMetric.metricPointId = IncidentMetricType.TimeToRootCausePosted;
    timeToRcaMetric.value = OneUptimeDate.getDifferenceInSeconds(
      now,
      incidentCreatedAt,
    );
    timeToRcaMetric.attributes = {
      ...baseMetricAttributes,
      // Every time-to-rca point is AI-posted by construction.
      aiInvestigated: "true",
    };
    timeToRcaMetric.attributeKeys = TelemetryUtil.getAttributeKeys(
      timeToRcaMetric.attributes,
    );
    timeToRcaMetric.time = now;
    timeToRcaMetric.timeUnixNano = OneUptimeDate.toUnixNano(now);
    timeToRcaMetric.metricPointType = MetricPointType.Sum;
    timeToRcaMetric.retentionDate = retentionDate;

    await MutableMetricService.createMutableMetrics({
      metrics: [timeToRcaMetric],
    });

    // Register the metric type so it shows up in the type catalog.
    const metricType: MetricType = new MetricType();
    metricType.name = IncidentMetricType.TimeToRootCausePosted;
    metricType.description =
      "Time from incident creation to the AI investigation's posted root-cause analysis";
    metricType.unit = "seconds";

    TelemetryUtil.indexMetricNameServiceNameMap({
      metricNameServiceNameMap: {
        [IncidentMetricType.TimeToRootCausePosted]: metricType,
      },
      projectId: incident.projectId!,
    }).catch((err: Error) => {
      logger.error(err, {
        projectId: incident.projectId?.toString(),
        incidentId: incident.id?.toString(),
      } as LogAttributes);
    });
  }

  @CaptureSpan()
  public async refreshIncidentMetrics(data: {
    incidentId: ObjectID;
  }): Promise<void> {
    const {
      incident,
      baseMetricAttributes,
    }: { incident: Model; baseMetricAttributes: JSONObject } =
      await this.getIncidentMetricContext({ incidentId: data.incidentId });

    // getIncidentMetricContext guarantees this; re-checked for TS narrowing.
    if (!incident.projectId) {
      throw new BadDataException("Incident Project ID not found");
    }

    /*
     * aiInvestigated dimension for MTTA/MTTR (AI measurement layer):
     * did a completed AI investigation run for this incident? One
     * indexed countBy per metric refresh (triggeredByIncidentId is indexed)
     * — acceptable at refresh frequency. Failure must never break metric
     * recording, so this is best-effort false.
     */
    let aiInvestigated: boolean = false;
    try {
      const completedInvestigationCount: PositiveNumber =
        await AIRunService.countBy({
          query: {
            runType: AIRunType.Investigation,
            status: AIRunStatus.Completed,
            triggeredByIncidentId: data.incidentId,
          },
          props: {
            isRoot: true,
          },
        });

      aiInvestigated = completedInvestigationCount.toNumber() > 0;
    } catch (err) {
      logger.error(
        err as Error,
        {
          projectId: incident.projectId?.toString(),
          incidentId: incident.id?.toString(),
        } as LogAttributes,
      );
    }

    // get incident state timeline

    const incidentStateTimelines: Array<IncidentStateTimeline> =
      await IncidentStateTimelineService.findBy({
        query: {
          incidentId: data.incidentId,
        },
        select: {
          _id: true,
          projectId: true,
          incidentStateId: true,
          incidentState: {
            name: true,
            isCreatedState: true,
          },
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
    const incidentStates: Array<IncidentState> =
      await IncidentStateService.getAllIncidentStates({
        projectId: incident.projectId,
        props: {
          isRoot: true,
        },
      });

    const firstIncidentStateTimeline: IncidentStateTimeline | undefined =
      incidentStateTimelines[0];

    /*
     * Serialize concurrent refreshes for this incident across pods. Mutable
     * metrics are versioned inserts, but the replace operation also tombstones
     * stale metric-point identities. The lock keeps that read+insert cycle
     * ordered for each incident.
     */
    let metricRefreshMutex: SemaphoreMutex | null = null;
    try {
      metricRefreshMutex = await Semaphore.lock({
        key: data.incidentId.toString(),
        namespace: "IncidentService.refreshIncidentMetrics",
        lockTimeout: 30000,
      });
    } catch (err) {
      logger.error(
        err as Error,
        {
          projectId: incident.projectId?.toString(),
          incidentId: incident.id?.toString(),
        } as LogAttributes,
      );
    }

    try {
      const itemsToSave: Array<MutableMetric> = [];

      const metricRetentionDays: number = await this.getMetricRetentionDays();
      const incidentMetricRetentionDate: Date =
        OneUptimeDate.addRemoveDurationInDays(
          OneUptimeDate.getCurrentDate(),
          metricRetentionDays,
        );

      // now we need to create new metrics for this incident - TimeToAcknowledge, TimeToResolve, IncidentCount, IncidentDuration

      const incidentStartsAt: Date =
        firstIncidentStateTimeline?.startsAt ||
        incident.declaredAt ||
        incident.createdAt ||
        OneUptimeDate.getCurrentDate();

      const metricTypesMap: Dictionary<MetricType> = {};

      const incidentCountMetric: MutableMetric = new MutableMetric();

      incidentCountMetric.projectId = incident.projectId;
      incidentCountMetric.primaryEntityId = incident.id!;
      incidentCountMetric.primaryEntityType = ServiceType.Incident;
      incidentCountMetric.name = IncidentMetricType.IncidentCount;
      incidentCountMetric.metricPointId = IncidentMetricType.IncidentCount;
      incidentCountMetric.value = 1;
      incidentCountMetric.attributes = { ...baseMetricAttributes };
      incidentCountMetric.attributeKeys = TelemetryUtil.getAttributeKeys(
        incidentCountMetric.attributes,
      );

      incidentCountMetric.time = incidentStartsAt;
      incidentCountMetric.timeUnixNano = OneUptimeDate.toUnixNano(
        incidentCountMetric.time,
      );
      incidentCountMetric.metricPointType = MetricPointType.Sum;
      incidentCountMetric.retentionDate = incidentMetricRetentionDate;

      itemsToSave.push(incidentCountMetric);

      // Always register the metric type so it shows up in the type catalog.
      const metricType: MetricType = new MetricType();
      metricType.name = IncidentMetricType.IncidentCount;
      metricType.description = "Number of incidents created";
      metricType.unit = "";
      metricType.services = [];

      metricTypesMap[IncidentMetricType.IncidentCount] = metricType;

      /*
       * Time to acknowledge: until the incident first moved into a state
       * that counts as acknowledged (Common/Utils/AcknowledgedState) - the
       * project's acknowledged state, one placed after it, or a resolved
       * one - as the incident's overview and the workspace summaries count
       * it.
       */
      const ackIncidentStateTimeline: IncidentStateTimeline | undefined =
        this.getFirstAcknowledgementRow({
          incidentStates: incidentStates,
          incidentStateTimelines: incidentStateTimelines,
        });

      if (ackIncidentStateTimeline) {
        // register the metric type so the catalog stays complete across refreshes.
        const metricType: MetricType = new MetricType();
        metricType.name = IncidentMetricType.TimeToAcknowledge;
        metricType.description = "Time taken to acknowledge the incident";
        metricType.unit = "seconds";
        metricTypesMap[IncidentMetricType.TimeToAcknowledge] = metricType;

        const timeToAcknowledgeMetric: MutableMetric = new MutableMetric();

        timeToAcknowledgeMetric.projectId = incident.projectId;
        timeToAcknowledgeMetric.primaryEntityId = incident.id!;
        timeToAcknowledgeMetric.primaryEntityType = ServiceType.Incident;
        timeToAcknowledgeMetric.name = IncidentMetricType.TimeToAcknowledge;
        timeToAcknowledgeMetric.metricPointId =
          IncidentMetricType.TimeToAcknowledge;
        timeToAcknowledgeMetric.value = OneUptimeDate.getDifferenceInSeconds(
          ackIncidentStateTimeline?.startsAt || OneUptimeDate.getCurrentDate(),
          incidentStartsAt,
        );
        // aiInvestigated: the MTTA with/without-AI dimension.
        timeToAcknowledgeMetric.attributes = {
          ...baseMetricAttributes,
          aiInvestigated: aiInvestigated.toString(),
        };
        timeToAcknowledgeMetric.attributeKeys = TelemetryUtil.getAttributeKeys(
          timeToAcknowledgeMetric.attributes,
        );

        timeToAcknowledgeMetric.time =
          ackIncidentStateTimeline?.startsAt ||
          incident.declaredAt ||
          incident.createdAt ||
          OneUptimeDate.getCurrentDate();
        timeToAcknowledgeMetric.timeUnixNano = OneUptimeDate.toUnixNano(
          timeToAcknowledgeMetric.time,
        );
        timeToAcknowledgeMetric.metricPointType = MetricPointType.Sum;
        timeToAcknowledgeMetric.retentionDate = incidentMetricRetentionDate;

        itemsToSave.push(timeToAcknowledgeMetric);
      }

      /*
       * Time to resolve: until the incident first moved into a state that
       * counts as resolved (Common/Utils/ResolvedState) - the project's
       * resolved state, or one placed after it.
       */
      const resolvedIncidentStateTimeline: IncidentStateTimeline | undefined =
        this.getFirstResolutionRow({
          incidentStates: incidentStates,
          incidentStateTimelines: incidentStateTimelines,
        });

      const isIncidentResolved: boolean = Boolean(
        resolvedIncidentStateTimeline,
      );

      if (isIncidentResolved && resolvedIncidentStateTimeline) {
        // register the metric type so the catalog stays complete across refreshes.
        const metricType: MetricType = new MetricType();
        metricType.name = IncidentMetricType.TimeToResolve;
        metricType.description = "Time taken to resolve the incident";
        metricType.unit = "seconds";
        metricTypesMap[IncidentMetricType.TimeToResolve] = metricType;

        const timeToResolveMetric: MutableMetric = new MutableMetric();

        timeToResolveMetric.projectId = incident.projectId;
        timeToResolveMetric.primaryEntityId = incident.id!;
        timeToResolveMetric.primaryEntityType = ServiceType.Incident;
        timeToResolveMetric.name = IncidentMetricType.TimeToResolve;
        timeToResolveMetric.metricPointId = IncidentMetricType.TimeToResolve;
        timeToResolveMetric.value = OneUptimeDate.getDifferenceInSeconds(
          resolvedIncidentStateTimeline?.startsAt ||
            OneUptimeDate.getCurrentDate(),
          incidentStartsAt,
        );
        // aiInvestigated: the MTTR with/without-AI dimension.
        timeToResolveMetric.attributes = {
          ...baseMetricAttributes,
          aiInvestigated: aiInvestigated.toString(),
        };
        timeToResolveMetric.attributeKeys = TelemetryUtil.getAttributeKeys(
          timeToResolveMetric.attributes,
        );

        timeToResolveMetric.time =
          resolvedIncidentStateTimeline?.startsAt ||
          incident.declaredAt ||
          incident.createdAt ||
          OneUptimeDate.getCurrentDate();
        timeToResolveMetric.timeUnixNano = OneUptimeDate.toUnixNano(
          timeToResolveMetric.time,
        );
        timeToResolveMetric.metricPointType = MetricPointType.Sum;
        timeToResolveMetric.retentionDate = incidentMetricRetentionDate;

        itemsToSave.push(timeToResolveMetric);
      }

      if (isIncidentResolved && resolvedIncidentStateTimeline) {
        // register the metric type so the catalog stays complete across refreshes.
        const metricType: MetricType = new MetricType();
        metricType.name = IncidentMetricType.IncidentDuration;
        metricType.description = "Duration of the incident";
        metricType.unit = "seconds";
        metricTypesMap[IncidentMetricType.IncidentDuration] = metricType;

        const incidentEndsAt: Date =
          resolvedIncidentStateTimeline.startsAt ||
          OneUptimeDate.getCurrentDate();

        const incidentDurationMetric: MutableMetric = new MutableMetric();

        incidentDurationMetric.projectId = incident.projectId;
        incidentDurationMetric.primaryEntityId = incident.id!;
        incidentDurationMetric.primaryEntityType = ServiceType.Incident;
        incidentDurationMetric.name = IncidentMetricType.IncidentDuration;
        incidentDurationMetric.metricPointId =
          IncidentMetricType.IncidentDuration;
        incidentDurationMetric.value = OneUptimeDate.getDifferenceInSeconds(
          incidentEndsAt,
          incidentStartsAt,
        );
        incidentDurationMetric.attributes = { ...baseMetricAttributes };
        incidentDurationMetric.attributeKeys = TelemetryUtil.getAttributeKeys(
          incidentDurationMetric.attributes,
        );

        incidentDurationMetric.time = incidentEndsAt;
        incidentDurationMetric.timeUnixNano = OneUptimeDate.toUnixNano(
          incidentDurationMetric.time,
        );
        incidentDurationMetric.metricPointType = MetricPointType.Sum;
        incidentDurationMetric.retentionDate = incidentMetricRetentionDate;

        itemsToSave.push(incidentDurationMetric);

        if (incident.postmortemPostedAt) {
          const postmortemMetricType: MetricType = new MetricType();
          postmortemMetricType.name =
            IncidentMetricType.PostmortemCompletionTime;
          postmortemMetricType.description =
            "Time from incident resolution to postmortem publication";
          postmortemMetricType.unit = "seconds";
          metricTypesMap[IncidentMetricType.PostmortemCompletionTime] =
            postmortemMetricType;

          const postmortemMetric: MutableMetric = new MutableMetric();

          postmortemMetric.projectId = incident.projectId;
          postmortemMetric.primaryEntityId = incident.id!;
          postmortemMetric.primaryEntityType = ServiceType.Incident;
          postmortemMetric.name = IncidentMetricType.PostmortemCompletionTime;
          postmortemMetric.metricPointId =
            IncidentMetricType.PostmortemCompletionTime;
          postmortemMetric.value = OneUptimeDate.getDifferenceInSeconds(
            incident.postmortemPostedAt,
            incidentEndsAt,
          );
          postmortemMetric.attributes = { ...baseMetricAttributes };
          postmortemMetric.attributeKeys = TelemetryUtil.getAttributeKeys(
            postmortemMetric.attributes,
          );
          postmortemMetric.time = incident.postmortemPostedAt;
          postmortemMetric.timeUnixNano = OneUptimeDate.toUnixNano(
            postmortemMetric.time,
          );
          postmortemMetric.metricPointType = MetricPointType.Sum;
          postmortemMetric.retentionDate = incidentMetricRetentionDate;

          itemsToSave.push(postmortemMetric);
        }
      }

      // time-in-state metrics — emit one metric per state transition that has a completed duration
      for (const timeline of incidentStateTimelines) {
        if (!timeline.startsAt || !timeline.endsAt) {
          continue;
        }

        const stateName: string =
          timeline.incidentState?.name?.toString() || "Unknown";

        const timeInStateMetric: MutableMetric = new MutableMetric();

        timeInStateMetric.projectId = incident.projectId;
        timeInStateMetric.primaryEntityId = incident.id!;
        timeInStateMetric.primaryEntityType = ServiceType.Incident;
        timeInStateMetric.name = IncidentMetricType.TimeInState;
        timeInStateMetric.metricPointId = `time-in-state:${timeline.id!.toString()}`;
        timeInStateMetric.value = OneUptimeDate.getDifferenceInSeconds(
          timeline.endsAt,
          timeline.startsAt,
        );
        timeInStateMetric.attributes = {
          ...baseMetricAttributes,
          incidentStateName: stateName,
          incidentStateId: timeline.incidentStateId?.toString(),
          isCreatedState:
            timeline.incidentState?.isCreatedState?.toString() || "false",
          /*
           * Whether the state is in the acknowledged stage - acknowledged
           * (the acknowledged state or one placed after it) but not resolved
           * - and whether it counts as resolved, as everywhere else.
           */
          isAcknowledgedState: AcknowledgedStateUtil.isAcknowledgedUnresolved({
            list: StateListType.IncidentState,
            states: incidentStates,
            stateId: timeline.incidentStateId,
          }).toString(),
          isResolvedState: ResolvedStateUtil.isResolved({
            list: StateListType.IncidentState,
            states: incidentStates,
            stateId: timeline.incidentStateId,
          }).toString(),
        };
        timeInStateMetric.attributeKeys = TelemetryUtil.getAttributeKeys(
          timeInStateMetric.attributes,
        );

        timeInStateMetric.time = timeline.startsAt;
        timeInStateMetric.timeUnixNano = OneUptimeDate.toUnixNano(
          timeInStateMetric.time,
        );
        timeInStateMetric.metricPointType = MetricPointType.Sum;
        timeInStateMetric.retentionDate = incidentMetricRetentionDate;

        itemsToSave.push(timeInStateMetric);
      }

      // add metric type for time-in-state to map (only once)
      if (
        incidentStateTimelines.some((t: IncidentStateTimeline) => {
          return t.startsAt && t.endsAt;
        })
      ) {
        const timeInStateMetricType: MetricType = new MetricType();
        timeInStateMetricType.name = IncidentMetricType.TimeInState;
        timeInStateMetricType.description =
          "Time spent in each incident state (e.g. Created, Investigating, Acknowledged)";
        timeInStateMetricType.unit = "seconds";
        metricTypesMap[timeInStateMetricType.name] = timeInStateMetricType;
      }

      await MutableMetricService.replaceEntityMetrics({
        projectId: incident.projectId,
        primaryEntityId: incident.id!,
        primaryEntityType: ServiceType.Incident,
        metricNames: [
          IncidentMetricType.IncidentCount,
          IncidentMetricType.TimeToAcknowledge,
          IncidentMetricType.TimeToResolve,
          IncidentMetricType.IncidentDuration,
          IncidentMetricType.TimeInState,
          IncidentMetricType.PostmortemCompletionTime,
        ],
        metrics: itemsToSave,
        retentionDate: incidentMetricRetentionDate,
      });

      TelemetryUtil.indexMetricNameServiceNameMap({
        metricNameServiceNameMap: metricTypesMap,
        projectId: incident.projectId,
      }).catch((err: Error) => {
        logger.error(err, {
          projectId: incident.projectId?.toString(),
          incidentId: incident.id?.toString(),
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
              projectId: incident.projectId?.toString(),
              incidentId: incident.id?.toString(),
            } as LogAttributes,
          );
        }
      }
    }
  }

  @CaptureSpan()
  public async getWorkspaceChannelForIncident(data: {
    incidentId: ObjectID;
    workspaceType?: WorkspaceType | null;
  }): Promise<Array<NotificationRuleWorkspaceChannel>> {
    const incident: Model | null = await this.findOneById({
      id: data.incidentId,
      select: {
        postUpdatesToWorkspaceChannels: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!incident) {
      throw new BadDataException("Incident not found.");
    }

    return (incident.postUpdatesToWorkspaceChannels || []).filter(
      (channel: NotificationRuleWorkspaceChannel) => {
        if (!data.workspaceType) {
          return true;
        }

        return channel.workspaceType === data.workspaceType;
      },
    );
  }

  @CaptureSpan()
  public async getIncidentNumber(data: { incidentId: ObjectID }): Promise<{
    number: number | null;
    numberWithPrefix: string | null;
  }> {
    const incident: Model | null = await this.findOneById({
      id: data.incidentId,
      select: {
        incidentNumber: true,
        incidentNumberWithPrefix: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!incident) {
      throw new BadDataException("Incident not found.");
    }

    return {
      number: incident.incidentNumber ? Number(incident.incidentNumber) : null,
      numberWithPrefix: incident.incidentNumberWithPrefix || null,
    };
  }

  /**
   * Ensures the currentIncidentStateId of the incident matches the latest timeline entry.
   */
  public async refreshIncidentCurrentStatus(
    incidentId: ObjectID,
  ): Promise<void> {
    const incident: Model | null = await this.findOneById({
      id: incidentId,
      select: {
        _id: true,
        projectId: true,
        currentIncidentStateId: true,
      },
      props: { isRoot: true },
    });
    if (!incident || !incident.projectId) {
      return;
    }
    const latestTimeline: IncidentStateTimeline | null =
      await IncidentStateTimelineService.findOneBy({
        query: {
          incidentId: incident.id!,
          projectId: incident.projectId,
        },
        sort: {
          startsAt: SortOrder.Descending,
        },
        select: {
          incidentStateId: true,
        },
        props: {
          isRoot: true,
        },
      });
    if (
      latestTimeline &&
      latestTimeline.incidentStateId &&
      incident.currentIncidentStateId?.toString() !==
        latestTimeline.incidentStateId.toString()
    ) {
      await this.updateOneBy({
        query: { _id: incident.id!.toString() },
        data: {
          currentIncidentStateId: latestTimeline.incidentStateId,
        },
        props: { isRoot: true },
      });
      logger.info(
        `Updated Incident ${incident.id} current state to ${latestTimeline.incidentStateId}`,
        {
          projectId: incident.projectId?.toString(),
          incidentId: incident.id?.toString(),
        } as LogAttributes,
      );
    }
  }

  @CaptureSpan()
  public async generatePostmortemFromAI(data: {
    incidentId: ObjectID;
    template?: string;
    /*
     * The LLM provider a postmortem rule picks for an automatic draft
     * (AIIncidentPostmortemRunner). Left out - Generate with AI - the
     * project's provider.
     */
    llmProviderId?: ObjectID | undefined;
    /*
     * What the draft reads of the project's AI context (Types/AI/AiContext):
     * read by the caller when it says what the draft was written from (the
     * automatic draft's feed item), null for none. Left out, it is read here.
     */
    aiContext?: AiContextActivity | null | undefined;
  }): Promise<string> {
    // Get the incident to verify it exists and get the project ID
    const incident: Model | null = await this.findOneById({
      id: data.incidentId,
      select: {
        _id: true,
        projectId: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!incident || !incident.projectId) {
      throw new BadDataException("Incident not found");
    }

    /*
     * The project's AI kill switch, at the service layer rather than only on
     * the HTTP handler above it. This method is public and has a second
     * caller (IncidentPostmortemRunner), so gating the route alone would
     * leave the switch true for one entry point and false for the other.
     * Checking here also refuses BEFORE the context builder below, which
     * reads the whole incident dossier — private notes, workspace messages —
     * to assemble a prompt this project has said it does not want sent.
     */
    await AIService.assertProjectAIEnabled(incident.projectId);

    // Build incident context - always include workspace messages
    const contextData: IncidentContextData =
      await IncidentAIContextBuilder.buildIncidentContext({
        incidentId: data.incidentId,
        includeWorkspaceMessages: true,
        workspaceMessageLimit: 500,
        // What was said on the incident's calls, cause marked confirmed or not.
        includeCalls: true,
      });

    // The project's AI context: the team's notes on its systems.
    const projectAiContext: AiContextActivity | null =
      data.aiContext !== undefined
        ? data.aiContext
        : await AiContextReader.read({ projectId: incident.projectId });

    // Format context for postmortem generation
    const aiContext: AIGenerationContext =
      IncidentAIContextBuilder.formatIncidentContextForPostmortem(
        contextData,
        data.template,
        projectAiContext,
      );

    /*
     * Route through AIService so the call is metered, billed and budget-
     * checked like every other AI feature — the previous direct
     * LLMService.getCompletion bypassed LlmLog and cloud billing entirely.
     * Previews stay off: the prompt embeds incident context (including
     * private notes and workspace messages) whose read ACLs are narrower
     * than LlmLog's (G8).
     */
    const response: AILogResponse = await AIService.executeWithLogging({
      projectId: incident.projectId,
      feature: "Incident Postmortem",
      incidentId: data.incidentId,
      llmProviderId: data.llmProviderId,
      messages: aiContext.messages,
      temperature: 0.2,
      storeContentPreviews: false,
    });

    return response.content;
  }

  /*
   * The automatic postmortem draft waits for what the incident's calls said
   * (AIIncidentPostmortemRunner): from when, kept on the incident. Written
   * past the incident's hooks - it is OneUptime's bookkeeping, not an edit
   * anyone made.
   */
  @CaptureSpan()
  public async startPostmortemDraftWait(data: {
    incidentId: ObjectID;
    waitingSince: Date;
  }): Promise<void> {
    await this.updateOneById({
      id: data.incidentId,
      data: { postmortemDraftWaitingSince: data.waitingSince },
      props: { isRoot: true, ignoreHooks: true },
    });
  }

  /*
   * Ends the wait of a postmortem draft, so that whoever ends it - a reading
   * that finished, the job that looks again, a resolve that drafts at once -
   * is the one to write the draft: one UPDATE that clears the wait only while
   * it still holds the time the caller read. 1 when the caller ended it, 0
   * when another caller did first.
   */
  @CaptureSpan()
  public async endPostmortemDraftWait(data: {
    incidentId: ObjectID;
    waitingSince: Date;
  }): Promise<number> {
    const result: UpdateResult = await this.getRepository()
      .createQueryBuilder()
      .update(Model)
      .set({
        postmortemDraftWaitingSince: null,
      } as unknown as QueryDeepPartialEntity<Model>)
      .where('"_id" = :id', { id: data.incidentId.toString() })
      .andWhere('"postmortemDraftWaitingSince" = :waitingSince', {
        waitingSince: data.waitingSince,
      })
      .andWhere('"deletedAt" IS NULL')
      .execute();

    return result.affected || 0;
  }
}

export default new Service();
