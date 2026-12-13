import CountBy from "../Types/Database/CountBy";
import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import FindBy from "../Types/Database/FindBy";
import UpdateBy from "../Types/Database/UpdateBy";
import { OnCreate, OnDelete, OnFind, OnUpdate } from "../Types/Database/Hooks";
import { applyIncidentEpisodeSelfPrivacyFilter } from "../Utils/IncidentEpisode/IncidentEpisodePrivacyFilter";
import PublicNoteApprovalEngine, {
  PublicNoteApprovalDelete,
  PublicNoteKind,
} from "../Utils/Notes/PublicNoteApprovalEngine";
import ProjectReferencesService from "./ProjectReferencesService";
import IncidentStateService from "./IncidentStateService";
import BadDataException from "../../Types/Exception/BadDataException";
import ObjectID from "../../Types/ObjectID";
import PositiveNumber from "../../Types/PositiveNumber";
import Model from "../../Models/DatabaseModels/IncidentEpisode";
import IncidentState from "../../Models/DatabaseModels/IncidentState";
import IncidentSeverity from "../../Models/DatabaseModels/IncidentSeverity";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import NumberPrefixUtil from "../../Utils/Project/NumberPrefix";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import {
  clearPlaceholders,
  fitEpisodeTitle,
} from "../Utils/Rules/GroupingRuleEpisodeTemplate";
import SubscriberNotificationResendAccess from "../Utils/StatusPage/SubscriberNotificationResendAccess";
import logger, { LogAttributes } from "../Utils/Logger";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import IncidentEpisodeStateTimeline from "../../Models/DatabaseModels/IncidentEpisodeStateTimeline";
import IncidentEpisodeStateTimelineService from "./IncidentEpisodeStateTimelineService";
import StatusPageSubscriberNotificationStatus from "../../Types/StatusPage/StatusPageSubscriberNotificationStatus";
import { IsBillingEnabled } from "../EnvironmentConfig";
import OneUptimeDate from "../../Types/Date";
import IncidentEpisodeFeedService from "./IncidentEpisodeFeedService";
import { IncidentEpisodeFeedEventType } from "../../Models/DatabaseModels/IncidentEpisodeFeed";
import { Red500, Yellow500 } from "../../Types/BrandColors";
import URL from "../../Types/API/URL";
import WorkspaceLiveMessageKey, {
  WorkspaceLiveMessageAnnouncementRecordType,
} from "../../Types/Workspace/WorkspaceLiveMessageKey";
import WorkspaceChannelTopic from "../Utils/Workspace/WorkspaceChannelTopic";
import DatabaseConfig from "../DatabaseConfig";
import IncidentSeverityService from "./IncidentSeverityService";
import ProjectScopedReferenceValidator, {
  getWrittenRelationReferences,
} from "../Utils/Database/ProjectScopedReferenceValidator";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import IncidentEpisodeMemberService, {
  IncidentsForNewEpisode,
} from "./IncidentEpisodeMemberService";
import { INCIDENT_IDS_TO_ADD_KEY } from "../../Types/Episode/EpisodeMembersAdd";
import FeedApiKeyActorUtil from "../Utils/Feed/FeedApiKeyActor";
import IncidentEpisodeOwnerUserService from "./IncidentEpisodeOwnerUserService";
import IncidentEpisodeOwnerTeamService from "./IncidentEpisodeOwnerTeamService";
import TeamMemberService from "./TeamMemberService";
import IncidentEpisodeOwnerUser from "../../Models/DatabaseModels/IncidentEpisodeOwnerUser";
import IncidentEpisodeOwnerTeam from "../../Models/DatabaseModels/IncidentEpisodeOwnerTeam";
import IncidentEpisodeMember from "../../Models/DatabaseModels/IncidentEpisodeMember";
import User from "../../Models/DatabaseModels/User";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import StatusPageVisibility from "../../Types/StatusPage/StatusPageVisibility";
import StatusPageVisibilityQuery from "../Utils/StatusPage/StatusPageVisibilityQuery";
import Dictionary from "../../Types/Dictionary";
import PartialEntity from "../../Types/Database/PartialEntity";
import NotificationRuleWorkspaceChannel from "../../Types/Workspace/NotificationRules/NotificationRuleWorkspaceChannel";
import WorkspaceType from "../../Types/Workspace/WorkspaceType";
import IncidentEpisodeWorkspaceMessages from "../Utils/Workspace/WorkspaceMessages/IncidentEpisode";
import WorkspaceCreatedCardLines, {
  WorkspaceCreatedCard,
} from "../Utils/Workspace/WorkspaceCreatedCardLines";
import OwnerRuleAssignment, {
  OwnersAdded,
} from "../Utils/Rules/OwnerRuleAssignment";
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
import IncidentService from "./IncidentService";
import OnCallDutyPolicyService from "./OnCallDutyPolicyService";
import OnCallDutyPolicy from "../../Models/DatabaseModels/OnCallDutyPolicy";
import UserNotificationEventType from "../../Types/UserNotification/UserNotificationEventType";
import IncidentGroupingRuleService from "./IncidentGroupingRuleService";
import ProjectService from "./ProjectService";
import IncidentGroupingRule from "../../Models/DatabaseModels/IncidentGroupingRule";
import IncidentEpisodeLabelRuleEngineService from "./IncidentEpisodeLabelRuleEngineService";
import IncidentEpisodeOnCallRuleEngineService from "./IncidentEpisodeOnCallRuleEngineService";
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
import OnCallPoliciesStart, {
  OnCallPoliciesStarted,
} from "../Utils/OnCall/OnCallPoliciesStart";
import CreateChainsInFlight from "../Utils/CreateChainsInFlight";
import RecordCreatedFollowUp, {
  CreatedRecordType,
  HandOverResult,
  RecordCreatedFollowUpHandle,
} from "../Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import CreatedFollowUpSteps, {
  CreatedFollowUpProgress,
} from "../Utils/RecordCreatedFollowUp/CreatedFollowUpSteps";
import EpisodeCreatedFollowUp, {
  EpisodeCreatedFollowUpContext,
  EpisodeCreatedStep,
} from "../Utils/Episode/EpisodeCreatedFollowUp";
import EpisodeMembershipLock, {
  EpisodeMembershipLockKind,
} from "../Utils/Episode/EpisodeMembershipLock";
import EpisodeSeverityRaise, {
  EpisodeSeverityAsRead,
} from "../Utils/Episode/EpisodeSeverityRaise";
import EpisodeTextsSync, {
  EpisodeTemplateGuard,
  EpisodeTemplatedTexts,
  EpisodeTextsAsRead,
  EpisodeTextsToWrite,
} from "../Utils/Episode/EpisodeTextsSync";
import GroupingRuleEpisodeAdditionsUtil, {
  GroupingRuleEpisodeAdditions,
} from "../Utils/Episode/GroupingRuleEpisodeAdditions";
import { JSONObject } from "../../Types/JSON";
import IncidentEpisodeOwnerRuleEngineService from "./IncidentEpisodeOwnerRuleEngineService";
import IncidentEpisodePrivacyRuleEngineService from "./IncidentEpisodePrivacyRuleEngineService";
import OnCallNotRunOnCreate, {
  OnCallNotRunRecord,
} from "../Utils/OnCall/OnCallNotRunOnCreate";
import OnCallPoliciesExecutedEntry, {
  OnCallPoliciesExecutedRecord,
} from "../Utils/OnCall/OnCallPoliciesExecutedEntry";
import PagingLeftToJob from "../Utils/RecordCreatedFollowUp/PagingLeftToJob";
import PagingRetriedHere from "../Utils/RecordCreatedFollowUp/PagingRetriedHere";
import OnCallRulesPagingOfCreate from "../Utils/RecordCreatedFollowUp/OnCallRulesPagingOfCreate";
import StartingStageUtil, {
  StartingStage,
  StartingStageCarryForward,
  StartingState,
} from "../../Utils/StartingStage";
import AcknowledgedStateUtil from "../../Utils/AcknowledgedState";
import { StateListType } from "../../Utils/StateOrder";
import FeedMarkdown, { mdText } from "../../Utils/Markdown/FeedMarkdown";
import QueryHelper from "../Types/Database/QueryHelper";
import Select from "../Types/Database/Select";
import Incident from "../../Models/DatabaseModels/Incident";
import StateMoveCheck from "../Utils/StateMoveCheck";
import StateMoveUtil, { StateMoveRecord } from "../../Utils/StateMove";
import {
  EPISODE_ACKNOWLEDGED_BY_USER,
  EPISODE_ACKNOWLEDGED_VIA_API,
  EPISODE_REOPENED_BY_USER,
  EPISODE_REOPENED_VIA_API,
  EPISODE_RESOLVED_BY_USER,
  EPISODE_RESOLVED_VIA_API,
  STATE_CHANGED_BY_EPISODE,
  STATE_CHANGED_WITH_EPISODE,
} from "../../Utils/Monitor/StatusChangeNotes";
import IncidentStatesChange, {
  IncidentMovedTogether,
  IncidentStatesChangeResult,
} from "../Utils/Incident/IncidentStatesChange";
import { LinkedAlertsMoved } from "./IncidentAlertService";

/*
 * The incidents an episode's state change moved
 * (cascadeStateToMemberIncidents): how many, together or on their own, and
 * those moved together.
 */
export interface MemberIncidentsMoved {
  count: number;
  together: Array<IncidentMovedTogether>;
  /*
   * The alerts linked to those moved together, as their moves took them,
   * every page's: once they have all moved. Never failing (#12738).
   */
  linkedAlertsMoved: Promise<Array<LinkedAlertsMoved>>;
}

/*
 * The two names of each reference this service reads off a write itself, ID
 * column first. A write may name a reference under either, and the two must
 * agree (RelationIdUtil.readConsistent), so what the service acts on is what
 * is stored.
 */
const INCIDENT_STATE_KEYS: Array<string> = [
  "currentIncidentStateId",
  "currentIncidentState",
];
const GROUPING_RULE_KEYS: Array<string> = [
  "incidentGroupingRuleId",
  "incidentGroupingRule",
];

/*
 * What onBeforeCreate hands to onCreateSuccess: how far along the episode
 * starts (StartingStage), the incidents it is being created with, checked
 * and each once - empty unless it is created with incidents - and when its
 * feed starts.
 */
type IncidentEpisodeCreateCarryForward = StartingStageCarryForward & {
  incidentIdsToAdd: Array<ObjectID>;
  /*
   * The moment the episode's create began, taken before it is written - so
   * before anything about it can be. Its "Episode Created" entry is filed
   * at it, whenever the step that writes it runs: the first line of its
   * feed, ahead of its first state, the incidents it was created with and
   * its owners, which its create now writes first (#11188).
   */
  feedStartsAt: Date;
};

/*
 * Why an episode's first timeline row sends status page subscribers
 * nothing: the episode's created notification is the one message about it.
 */
export const EPISODE_FIRST_STATE_SUBSCRIBER_MESSAGE: string =
  "The episode's first state is part of its created notification, so it is not sent to subscribers on its own.";

export class Service extends ProjectReferencesService<Model> {
  // countBy applies the exact same applyIncidentEpisodeSelfPrivacyFilter as onBeforeFind.
  public override supportsParallelListCount: boolean = true;
  public constructor() {
    super(Model);
    if (IsBillingEnabled) {
      this.hardDeleteItemsOlderThanInDays("createdAt", 3 * 365); // 3 years
    }
  }

  /*
   * The severity is checked by this service's own hooks below. Everything
   * else an episode names - its state, its assignee, its on-call policies and
   * labels, the grouping rule that opened it - is checked by
   * ProjectReferencesService.
   */
  protected override getRelationsCheckedByService(): Array<string> {
    return ["incidentSeverity"];
  }

  @CaptureSpan()
  protected override async onBeforeFind(
    findBy: FindBy<Model>,
  ): Promise<OnFind<Model>> {
    findBy.query = applyIncidentEpisodeSelfPrivacyFilter(
      findBy.query,
      findBy.props,
    );
    return { findBy, carryForward: null };
  }

  /*
   * The read hook keeps a private episode to its owners, by its private
   * switch (its owners are rows of their own). See DatabaseService.
   */
  public override getColumnsReadHooksNarrowBy(): Array<string> {
    return ["isPrivate"];
  }

  @CaptureSpan()
  public override async countBy(
    countBy: CountBy<Model>,
  ): Promise<PositiveNumber> {
    countBy.query = applyIncidentEpisodeSelfPrivacyFilter(
      countBy.query,
      countBy.props,
    );
    return super.countBy(countBy);
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    updateBy.query = applyIncidentEpisodeSelfPrivacyFilter(
      updateBy.query,
      updateBy.props,
    );

    /*
     * Visible on Status Page and Private as they are stored, and a private
     * episode hidden from status pages (StatusPageVisibility): making an
     * episode private switches Visible on Status Page off with it, whoever
     * writes it - a privacy rule, the API, Terraform, a workflow.
     */
    StatusPageVisibility.normalizeWrite(
      updateBy.data as unknown as Record<string, unknown>,
    );

    /*
     * Sending the episode's created notification again while it is being
     * sent would let a second run send it alongside, or be overwritten when
     * the send settles (SubscriberNotificationResendAccess). No user role may
     * write its status (update: []), so this only ever stops a master admin;
     * it is here so the rule holds for every notification the same way.
     */
    await SubscriberNotificationResendAccess.assertNotQueuedWhileBeingSent({
      modelType: Model,
      service: this,
      updateBy: updateBy,
      statusColumns: ["subscriberNotificationStatusOnEpisodeCreated"],
    });

    /*
     * An episode carries the same project-scoped state and severity an
     * incident does, on FKs that are equally ON DELETE NO ACTION, so an id
     * from another project here leaves that project undeletable in exactly
     * the same way. onBeforeCreate checks both on a create, and an update
     * can write either. Each by both of its names: every name that holds an
     * id is checked, and two that disagree are refused - against the project
     * of every episode the update changes, the request's or, for an update
     * with none on it, each episode's own (where an id the episodes already
     * hold is left alone).
     */
    await ProjectScopedReferenceValidator.validateUpdateReferences({
      service: this,
      updateBy: updateBy,
      subject: "incident episode",
      relations: [
        {
          idColumn: "currentIncidentStateId",
          relation: "currentIncidentState",
          modelName: "Incident State",
          service: IncidentStateService,
        },
        {
          idColumn: "incidentSeverityId",
          relation: "incidentSeverity",
          modelName: "Incident Severity",
          service: IncidentSeverityService,
        },
      ],
    });

    /*
     * An update that writes the episode's state moves it, by the rule its
     * state timeline holds every move to (Common/Utils/StateMove): never
     * back up the project's list of incident states. Refused before
     * anything is written, with the timeline's own sentence.
     */
    await StateMoveCheck.assertUpdateMovesAllowed({
      record: StateMoveRecord.IncidentEpisode,
      updateBy: updateBy,
      stateKeys: INCIDENT_STATE_KEYS,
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

    return { updateBy, carryForward: null };
  }

  /*
   * A state an update wrote is a change of the episode's state, recorded on
   * its state timeline like any other - as an alert episode's, an
   * incident's and an alert's are - so the episode's feed, its owners and
   * its incidents hear of it, and its header and its timeline agree.
   * onBeforeUpdate held the move to the state move rule; writing the state
   * an episode is in already records nothing (changeEpisodeState). The
   * episode's own state follow-ons - OneUptime's writes that carry the
   * timeline over, with no project on them - record nothing either.
   */
  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    /*
     * A new title or severity, in the topic of the episode's channels
     * (WorkspaceChannelTopic, #13788). Never throws.
     */
    WorkspaceChannelTopic.refreshAfterUpdate({
      recordType: WorkspaceLiveMessageAnnouncementRecordType.IncidentEpisode,
      recordIds: updatedItemIds,
      written: onUpdate.updateBy.data as unknown as Record<string, unknown>,
      severityKeys: ["incidentSeverityId", "incidentSeverity"],
    });

    const updatedIncidentStateId: ObjectID | null =
      RelationIdUtil.readConsistent(
        onUpdate.updateBy.data as unknown as Record<string, unknown>,
        INCIDENT_STATE_KEYS,
        "Incident State",
      );

    if (updatedIncidentStateId && onUpdate.updateBy.props.tenantId) {
      for (const itemId of updatedItemIds) {
        await this.changeEpisodeState({
          projectId: onUpdate.updateBy.props.tenantId as ObjectID,
          episodeId: itemId,
          incidentStateId: updatedIncidentStateId,
          notifyOwners: true,
          rootCause: STATE_CHANGED_WITH_EPISODE,
          props: {
            isRoot: true,
          },
        });
      }
    }

    /*
     * The episode on-call rules match the severity, the labels, the title
     * and the description. An episode whose runs wait for working hours,
     * written one of those, may now match a rule that pages right away:
     * those runs start paging now - an episode whose severity rises at
     * night with a new member pages at once (WaitingRunsOnRecordChange).
     * Starting a page must not fail the update.
     */
    if (
      WaitingRunsOnRecordChange.isRuleInputWritten({
        written: onUpdate.updateBy.data as unknown as Record<string, unknown>,
        severityKeys: ["incidentSeverityId", "incidentSeverity"],
      })
    ) {
      for (const itemId of updatedItemIds) {
        try {
          await WaitingRunsOnRecordChange.startForIncidentEpisode(itemId);
        } catch (waitingRunsError) {
          logger.error(
            `Starting waiting on-call runs failed in IncidentEpisodeService.onUpdateSuccess: ${waitingRunsError}`,
            {
              projectId: onUpdate.updateBy.props.tenantId?.toString(),
              episodeId: itemId.toString(),
            } as LogAttributes,
          );
        }
      }
    }

    return onUpdate;
  }

  /*
   * A private episode is hidden from every status page (StatusPageVisibility),
   * so an update that turns Visible on Status Page on and leaves Private as
   * it is - the episode's Status Pages switch, the API, Terraform, a
   * workflow - shows only the episodes that are not private.
   *
   * Each episode is decided by itself, by the database, in its own row's
   * write (DatabaseService.getRowWriteSql): the switch is stored on only
   * while the episode is not private as it is then, so no privacy write
   * landing at the same moment leaves both on. What the write stored is
   * what the workflow trigger, the realtime event and the audit log are
   * told. No earlier read, and no other episode, decides it.
   */
  protected override getRowWriteSql(
    data: PartialEntity<Model>,
  ): Dictionary<string> {
    return StatusPageVisibilityQuery.getRowWriteSql(
      data as unknown as Record<string, unknown>,
    );
  }

  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    deleteBy.query = applyIncidentEpisodeSelfPrivacyFilter(
      deleteBy.query,
      deleteBy.props,
    );

    // The episodes the delete removes, and the delete held to them.
    const episodes: Array<Model> = await this.findRowsAndHoldDeleteToThem(
      deleteBy,
      {
        _id: true,
        projectId: true,
      },
    );

    return {
      deleteBy,
      carryForward: {
        /*
         * The chat copies of the approval messages of their public notes,
         * which the database deletes with them: replaced once they are gone.
         */
        publicNoteApproval: await PublicNoteApprovalEngine.beforeRecordsDelete({
          kind: PublicNoteKind.IncidentEpisode,
          records: episodes,
        }),
      },
    };
  }

  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    deletedIds: Array<ObjectID>,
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

    return onDelete;
  }

  /*
   * A hard delete - the purge of resolved episodes a project no longer
   * keeps (Utils/Retention/ResolvedRecordRetention, #6903) - runs no
   * onDeleteSuccess; what it does is the same, so it runs here.
   */
  @CaptureSpan()
  protected override async onHardDeleteSuccess(
    onDelete: OnDelete<Model>,
    itemIdsBeforeDelete: Array<ObjectID>,
  ): Promise<OnDelete<Model>> {
    return await this.onDeleteSuccess(onDelete, itemIdsBeforeDelete);
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    /*
     * When the episode's feed starts (IncidentEpisodeCreateCarryForward):
     * now, before the episode is written and so before any entry about it
     * can be.
     */
    const feedStartsAt: Date = OneUptimeDate.getCurrentDate();

    if (!createBy.props.tenantId && !createBy.props.isRoot) {
      throw new BadDataException(
        "ProjectId required to create incident episode.",
      );
    }

    const projectId: ObjectID =
      createBy.props.tenantId || createBy.data.projectId!;

    const createData: Record<string, unknown> =
      createBy.data as unknown as Record<string, unknown>;

    /*
     * Created with the incidents it is for (EpisodeMembersAdd): the
     * incidents lists' Add to New Episode, or the API. The ids are checked
     * here, before the episode number is taken and before anything is
     * written, so an incident the caller cannot see - or a caller who may
     * not add incidents to episodes - refuses the whole create instead of
     * leaving an episode without some of the incidents it was created for.
     * They are added in onCreateSuccess, once the episode exists. An episode
     * created with incidents and no severity takes the most severe of
     * theirs.
     */
    const incidentIdsToAdd: unknown =
      createBy.miscDataProps?.[INCIDENT_IDS_TO_ADD_KEY];

    const incidentsToAdd: IncidentsForNewEpisode | null =
      incidentIdsToAdd !== undefined && incidentIdsToAdd !== null
        ? await IncidentEpisodeMemberService.validateIncidentsForNewEpisode({
            projectId: projectId,
            incidentIds: incidentIdsToAdd,
            props: createBy.props,
            labels: createBy.data.labels,
          })
        : null;

    if (
      incidentsToAdd?.mostSevereIncidentSeverityId &&
      !RelationIdUtil.readConsistent(
        createData,
        ["incidentSeverityId", "incidentSeverity"],
        "Incident Severity",
      )
    ) {
      RelationIdUtil.stamp(
        createData,
        ["incidentSeverityId", "incidentSeverity"],
        incidentsToAdd.mostSevereIncidentSeverityId,
      );
    }

    /*
     * The state the episode starts in, when the write picks one: the Create
     * Incident Episode form's Initial State sends the relation, the API,
     * Terraform and workflows the ID column. Either name, and the two must
     * agree. With none picked, the episode starts in the project's created
     * state, where every episode a grouping rule opens starts.
     */
    const pickedIncidentStateId: ObjectID | null =
      RelationIdUtil.readConsistent(
        createData,
        INCIDENT_STATE_KEYS,
        "Incident State",
      );

    /*
     * Where it starts (StartingStage), read once, here, and handed to
     * onCreateSuccess, which decides on it what the create sets off: an
     * episode recorded already acknowledged pages nobody, and one recorded
     * resolved opens no channel either. The read holds only the project's
     * own states, so it also checks the state picked. With none picked the
     * episode starts in the created state - open, as every episode a
     * grouping rule opens - and there is nothing to read.
     */
    const pickedStart: StartingState | null = pickedIncidentStateId
      ? await IncidentStateService.getStartingState({
          projectId: projectId,
          incidentStateId: pickedIncidentStateId,
        })
      : null;

    const startingStage: StartingStage =
      pickedStart?.stage || StartingStage.Open;

    /*
     * The state picked, unless the read above found it, and the severity: a
     * state or a severity of another project is refused, with the same
     * words as one that does not exist, before a number is used.
     */
    await ProjectScopedReferenceValidator.validateReferencesBelongToProject({
      projectId: projectId,
      subject: "incident episode",
      references: [
        ...(pickedStart
          ? []
          : getWrittenRelationReferences({
              payload: createBy.data,
              idColumn: "currentIncidentStateId",
              relation: "currentIncidentState",
              modelName: "Incident State",
              service: IncidentStateService,
            })),
        ...getWrittenRelationReferences({
          payload: createBy.data,
          idColumn: "incidentSeverityId",
          relation: "incidentSeverity",
          modelName: "Incident Severity",
          service: IncidentSeverityService,
        }),
      ],
    });

    /*
     * The owners picked on the Create Incident Episode form (misc data's
     * ownerUsers and ownerTeams), on the episode as it will be saved, and
     * before its number is taken: a pick the creator may not add refuses
     * the create. They are added once it exists (onCreateSuccess).
     */
    await OwnerRuleAssignment.checkOwnersPickedOnCreate({
      ownerUserService: IncidentEpisodeOwnerUserService,
      ownerTeamService: IncidentEpisodeOwnerTeamService,
      resourceIdColumn: "incidentEpisodeId",
      resourceModelType: Model,
      resource: createBy.data,
      miscDataProps: createBy.miscDataProps,
      props: createBy.props,
    });

    /*
     * The state it starts in, under the ID column alone: stamp leaves no
     * other name of it to be stored instead, so the state checked above is
     * the state stored - and the state onCreateSuccess writes the episode's
     * first timeline row in. The created state is looked up only when the
     * write picked none.
     */
    RelationIdUtil.stamp(
      createData,
      INCIDENT_STATE_KEYS,
      pickedIncidentStateId ||
        (await IncidentStateService.getCreatedIncidentStateId(projectId)),
    );

    /*
     * resolvedAt follows the state the episode starts in, by the one rule
     * (Common/Utils/ResolvedState) its first timeline row reads too
     * (IncidentEpisodeStateTimelineService): set for a state that counts as
     * resolved - the project's resolved state, or one placed after it. One
     * recorded as already resolved is resolved from the moment it exists:
     * grouping, auto-resolve and the Active episode lists read resolvedAt,
     * which the first timeline row would otherwise set only once
     * onCreateSuccess reaches it, after the workspace channels; that row
     * keeps it. Any other episode has none yet, whatever the write sent: the
     * first timeline row would clear it anyway.
     */
    if (pickedStart?.stage === StartingStage.Resolved) {
      createBy.data.resolvedAt = OneUptimeDate.getCurrentDate();
    } else {
      delete createData["resolvedAt"];
    }

    // Auto-generate episode number
    const episodeCounterResult: {
      counter: number;
      prefix: string | undefined;
    } = await ProjectService.incrementAndGetIncidentEpisodeCounter(projectId);

    createBy.data.episodeNumber = episodeCounterResult.counter;
    createBy.data.episodeNumberWithPrefix = NumberPrefixUtil.formatNumber(
      episodeCounterResult.prefix,
      episodeCounterResult.counter,
    );

    // Set initial lastIncidentAddedAt
    if (!createBy.data.lastIncidentAddedAt) {
      createBy.data.lastIncidentAddedAt = OneUptimeDate.getCurrentDate();
    }

    // Set declaredAt if not provided
    if (!createBy.data.declaredAt) {
      createBy.data.declaredAt = OneUptimeDate.getCurrentDate();
    }

    /*
     * Copy showEpisodeOnStatusPage from the grouping rule that opened it, named
     * under either of its names (the two must agree).
     */
    const incidentGroupingRuleId: ObjectID | null =
      RelationIdUtil.readConsistent(
        createBy.data as unknown as Record<string, unknown>,
        GROUPING_RULE_KEYS,
        "Incident Grouping Rule",
      );

    if (incidentGroupingRuleId) {
      const groupingRule: IncidentGroupingRule | null =
        await IncidentGroupingRuleService.findOneById({
          id: incidentGroupingRuleId,
          select: {
            showEpisodeOnStatusPage: true,
          },
          props: {
            isRoot: true,
          },
        });

      if (groupingRule) {
        createBy.data.isVisibleOnStatusPage =
          groupingRule.showEpisodeOnStatusPage ?? true;
      }
    }

    /*
     * A private episode is hidden from every status page
     * (StatusPageVisibility): created private, it is created with Visible on
     * Status Page off, whatever the request or the grouping rule says for it,
     * and nobody is told it was created - as an incident created private.
     * Last, after everything above that sets the switch.
     */
    StatusPageVisibility.normalizeWrite(createData);

    if (StatusPageVisibility.isPrivate(createBy.data)) {
      createBy.data.shouldStatusPageSubscribersBeNotifiedOnEpisodeCreated =
        false;
    }

    const carryForward: IncidentEpisodeCreateCarryForward = {
      startingStage: startingStage,
      incidentIdsToAdd: incidentsToAdd?.incidentIds || [],
      feedStartsAt: feedStartsAt,
    };

    return { createBy, carryForward: carryForward };
  }

  // When the episode's feed starts, as onBeforeCreate handed it over.
  private getFeedStartsAt(onCreate: OnCreate<Model>): Date | undefined {
    const carryForward: Partial<IncidentEpisodeCreateCarryForward> | null =
      (onCreate.carryForward as Partial<IncidentEpisodeCreateCarryForward> | null) ||
      null;

    return carryForward?.feedStartsAt instanceof Date
      ? carryForward.feedStartsAt
      : undefined;
  }

  // The validated incident ids an episode is being created with, if any.
  private getIncidentIdsCreatedWith(
    onCreate: OnCreate<Model>,
  ): Array<ObjectID> {
    const carryForward: IncidentEpisodeCreateCarryForward | null =
      (onCreate.carryForward as IncidentEpisodeCreateCarryForward | null) ||
      null;

    return carryForward?.incidentIdsToAdd || [];
  }

  /*
   * Who created the episode, as the one who added the incidents it was
   * created with: the person making the request, as DatabaseService stamped
   * them - nobody for an API key or a workflow. OneUptime's own writes name
   * the creator themselves.
   */
  private getCreatingUserId(
    onCreate: OnCreate<Model>,
    createdItem: Model,
  ): ObjectID | undefined {
    if (onCreate.createBy.props.isRoot) {
      return createdItem.createdByUserId || undefined;
    }

    return onCreate.createBy.props.userId || undefined;
  }

  /*
   * The episode was created with incidents (see onBeforeCreate): add them
   * now that it exists - after its privacy rules have run, since each
   * incident's own feed entry leaves out a private episode's title. Awaited,
   * unlike the chain in onCreateSuccess, so the episode the person lands on
   * already lists its incidents. Written as OneUptime's writes, because the
   * caller's right to add them was checked before the episode was created;
   * the API key that created it, when no person did, is named on each
   * incident's entry. Never rejects: an incident that cannot be added is
   * logged. Hands back the ids added.
   */
  @CaptureSpan()
  private async addIncidentsCreatedWith(
    onCreate: OnCreate<Model>,
    createdItem: Model,
    privacyRulesApplied: Promise<void>,
  ): Promise<Array<ObjectID>> {
    const incidentIds: Array<ObjectID> =
      this.getIncidentIdsCreatedWith(onCreate);

    if (incidentIds.length === 0 || !createdItem.projectId || !createdItem.id) {
      return [];
    }

    await privacyRulesApplied;

    try {
      return await IncidentEpisodeMemberService.addIncidentsToNewEpisode({
        projectId: createdItem.projectId,
        incidentEpisodeId: createdItem.id,
        incidentIds: incidentIds,
        addedByUserId: this.getCreatingUserId(onCreate, createdItem),
        apiKeyActor: FeedApiKeyActorUtil.fromProps(onCreate.createBy.props),
      });
    } catch (error) {
      logger.error(
        `Adding the incidents an episode was created with failed in IncidentEpisodeService.onCreateSuccess: ${error}`,
        {
          projectId: createdItem.projectId.toString(),
          incidentEpisodeId: createdItem.id.toString(),
        } as LogAttributes,
      );

      return [];
    }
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

    if (!createdItem.currentIncidentStateId) {
      throw new BadDataException("currentIncidentStateId is required");
    }

    /*
     * An episode notifies people: counted for the platform's operator
     * (notification.trigger.count). A grouping rule opens most of them.
     */
    NotificationDeliveryMetrics.recordTrigger({
      type: NotificationTriggerType.IncidentEpisode,
      source: createdItem.isManuallyCreated
        ? NotificationTriggerSource.Manual
        : NotificationTriggerSource.Automatic,
    });

    /*
     * How far along the episode starts, as onBeforeCreate read it
     * (StartingStage). Created already acknowledged, no on-call policy runs;
     * created resolved, no channel is opened for it either. Its rules, its
     * feed and its first state still happen.
     */
    const startingStage: StartingStage = StartingStageUtil.fromCarryForward(
      onCreate.carryForward,
    );

    /*
     * When the episode's feed starts (IncidentEpisodeCreateCarryForward): its
     * "Episode Created" entry is filed at it, whenever the step that writes it
     * runs - here, or in its follow-up job.
     */
    const feedStartsAt: Date | undefined = this.getFeedStartsAt(onCreate);

    const logAttributes: LogAttributes = {
      projectId: createdItem.projectId.toString(),
      incidentEpisodeId: createdItem.id.toString(),
    };

    /*
     * The episode's follow-up job (RecordCreatedFollowUp, #12531), queued
     * beside its first steps - nothing waits for it - before the create
     * returns. Its channels and "Episode Created" run in it, a bounded
     * number at a time on each worker, so a storm's episodes never pile
     * their Slack and Microsoft Teams traffic up here. Should this server
     * stop before its first steps below are done, the job takes them over -
     * its pages among them. Without Valkey there is none, and every step
     * runs here, as it always did.
     */
    const followUp: RecordCreatedFollowUpHandle = RecordCreatedFollowUp.begin({
      recordType: CreatedRecordType.IncidentEpisode,
      recordId: createdItem.id,
      projectId: createdItem.projectId,
      context: EpisodeCreatedFollowUp.toJSON({
        startingStage: startingStage,
        feedStartsAt: feedStartsAt,
        creatingUserId: this.getCreatingUserId(onCreate, createdItem),
        memberIds: this.getIncidentIdsCreatedWith(onCreate),
        miscDataProps: onCreate.createBy.miscDataProps,
        props: onCreate.createBy.props,
      }),
    });

    /*
     * Its first steps, each told to the job once it is done
     * (saveFirstStepsProgress): a job that takes them over from this server
     * does none of them again - no second entry naming the incidents it was
     * created with.
     */
    const firstSteps: CreatedFollowUpSteps = new CreatedFollowUpSteps({
      save: (progress: CreatedFollowUpProgress): Promise<void> => {
        return followUp.saveFirstStepsProgress(progress);
      },
      logAttributes: logAttributes,
    });

    /*
     * What the episode's on-call rules page (OnCallRulePageAs): the
     * responder policies they added, the policies they page as observers,
     * and the holds of those that may not page yet - a rule that pages only
     * during working hours, matched outside them (OnCallRulePagingHold): set
     * by the on-call rules, read by the on-call fan-out after them.
     */
    let onCallRulesPaging: OnCallRulesPaging = getNoOnCallRulesPaging();

    /*
     * The paging step's hand-over values when it failed here, kept for the
     * RunHere branch: without a job it runs again before the rest
     * (PagingRetriedHere, #13628).
     */
    let pagingLeftHere: JSONObject | null = null;

    /*
     * For an episode a grouping rule opened, its rule inputs (title,
     * description, severity, labels, privacy and policies) are read back
     * once under its membership lock before its rules match (#13653), so
     * its rules see the severity its founding incidents raised it to and any
     * rename from #13624 (and nothing runs when the rule took it out because
     * no incident joined it, #13596). A manually created episode starts
     * ready without taking the lock.
     */
    const ruleInputs: {
      ensureReady: () => Promise<boolean>;
      isGone: () => boolean;
    } = this.createRuleInputsLoader({
      episode: createdItem,
      logAttributes: logAttributes,
    });

    /*
     * Apply privacy rules BEFORE workspace operations so the workspace
     * channel is created with the correct privacy setting. This may set
     * createdItem.isPrivate=true in memory. Kept as its own promise (it never
     * rejects) so the incidents the episode is created with are added once
     * the rules have settled its privacy: each incident's own feed entry
     * leaves out a private episode's title. Started once the hold below is
     * taken over, as every step of the chain is.
     *
     * When reading a grouping-rule episode back under its membership lock
     * fails, this step is not marked done and is left to its follow-up job
     * (leaveToJob, #13595, #13653) rather than matching the stale in-memory
     * record.
     */
    const privacyRulesApplied: Promise<void> = Promise.resolve().then(
      async (): Promise<void> => {
        try {
          await firstSteps.run(EpisodeCreatedStep.Privacy, async () => {
            if (!(await ruleInputs.ensureReady())) {
              return;
            }

            try {
              await IncidentEpisodePrivacyRuleEngineService.applyRulesToEpisode(
                createdItem,
              );
            } catch (error) {
              logger.error(
                `Apply incident episode privacy rules failed in IncidentEpisodeService.onCreateSuccess: ${error}`,
                logAttributes,
              );
            }
          });
        } catch (error) {
          logger.error(
            `Reading incident episode for privacy rules failed in IncidentEpisodeService.onCreateSuccess, and is left to its follow-up job: ${error}`,
            logAttributes,
          );

          followUp.leaveToJob(EpisodeCreatedStep.Privacy);
        }
      },
    );

    // The incidents it was created with, if any (never rejects).
    const incidentsAdded: Promise<Array<ObjectID>> =
      this.addIncidentsCreatedWith(onCreate, createdItem, privacyRulesApplied);

    /*
     * The episode's Slack, Microsoft Teams and Mattermost messages. Its rules
     * are matched - its channels opened, its "Episode Created" posted - once
     * its owners and labels are in, so a rule that asks who owns it or how it
     * is labelled matches it (#11188): the owners handed over with its
     * create - picked on its form, or its grouping rule's Episode Owners
     * (#12693) - and its owner rules', and its label rules' labels. Every other
     * message about it - the incidents it was created with, "Added team
     * Platform to the Episode as the owner" - waits for "Episode Created"
     * until then, on every App server, and follows it in the order it was
     * made (WorkspaceCreatedMessageFirst): its channels hear of the episode
     * first, then of what happened to it, then its pages. Held since the
     * episode was written (DatabaseService.create, before even its creator
     * is made its owner, #11352): this chain takes the hold over here, and
     * lets it go below - or hands it to the follow-up job, which lets it go
     * wherever it runs.
     */
    await WorkspaceCreatedMessageFirst.hold({
      incidentEpisodeId: createdItem.id,
    });

    const createChain: Promise<void> = privacyRulesApplied
      .then(async () => {
        if (ruleInputs.isGone()) {
          return;
        }

        /*
         * Its first state, which its feed lists right under "Episode
         * Created", ahead of its owners. Not posted to Slack and Microsoft
         * Teams: "Episode Created" names it (WorkspaceStateChangePosting).
         */
        await firstSteps.run(EpisodeCreatedStep.FirstState, async () => {
          try {
            await this.changeEpisodeState({
              projectId: createdItem.projectId!,
              episodeId: createdItem.id!,
              incidentStateId: createdItem.currentIncidentStateId!,
              notifyOwners: false,
              rootCause: undefined,
              // Told with the episode's created notification, if at all.
              isFirstState: true,
              props: {
                isRoot: true,
              },
            });
          } catch (error) {
            logger.error(
              `Handle episode state change failed in IncidentEpisodeService.onCreateSuccess: ${error}`,
              logAttributes,
            );
          }
        });
      })
      .then(async () => {
        if (ruleInputs.isGone()) {
          return;
        }

        /*
         * Created with incidents: name them once, here, rather than once per
         * incident as each is added. Its message waits for "Episode Created"
         * and follows it, ahead of the owners'.
         */
        await firstSteps.run(EpisodeCreatedStep.MembersAdded, async () => {
          const addedIncidentIds: Array<ObjectID> = await incidentsAdded;

          if (addedIncidentIds.length > 0) {
            await IncidentEpisodeMemberService.createIncidentsAddedFeedItem({
              projectId: createdItem.projectId!,
              incidentEpisodeId: createdItem.id!,
              incidentIds: addedIncidentIds,
              addedByUserId: this.getCreatingUserId(onCreate, createdItem),
            });
          }
        });
      })
      .then(async () => {
        if (ruleInputs.isGone()) {
          return;
        }

        /*
         * The owners handed over with the create - picked on the form, or
         * the grouping rule's Episode Owners, told they were added
         * (HandedOverOwners) - before its channels are opened and "Episode
         * Created" is posted: its rules match on them, and the channels'
         * setup invites them. Their "owner added" messages wait for
         * "Episode Created". A form's were asked about before the episode
         * was saved (onBeforeCreate).
         */
        await firstSteps.run(EpisodeCreatedStep.Owners, async () => {
          try {
            await OwnerRuleAssignment.addOwnersPickedOnCreate({
              ownerUserService: IncidentEpisodeOwnerUserService,
              ownerTeamService: IncidentEpisodeOwnerTeamService,
              resourceIdColumn: "incidentEpisodeId",
              resourceId: createdItem.id!,
              projectId: createdItem.projectId!,
              miscDataProps: onCreate.createBy.miscDataProps,
              props: onCreate.createBy.props,
              notifyOwners: EpisodeCreatedFollowUp.notifiesOwners({
                miscDataProps: onCreate.createBy.miscDataProps,
                props: onCreate.createBy.props,
              }),
            });
          } catch (error) {
            logger.error(
              `Add owners failed in IncidentEpisodeService.onCreateSuccess: ${error}`,
              logAttributes,
            );
          }
        });
      })
      .then(async () => {
        if (ruleInputs.isGone()) {
          return;
        }

        /*
         * What the grouping rule that opened it adds - its member roles and
         * its "Episode Created by grouping rule" entry - handed over with
         * the create, so a server that stops right after it loses neither
         * (#12693). Never throws.
         */
        const ruleAdditions: GroupingRuleEpisodeAdditions | null =
          GroupingRuleEpisodeAdditionsUtil.fromCreate({
            miscDataProps: onCreate.createBy.miscDataProps,
            props: onCreate.createBy.props,
          });

        if (ruleAdditions) {
          await firstSteps.run(
            EpisodeCreatedStep.GroupingRuleAdditions,
            async () => {
              await GroupingRuleEpisodeAdditionsUtil.applyToIncidentEpisode({
                projectId: createdItem.projectId!,
                incidentEpisodeId: createdItem.id!,
                additions: ruleAdditions,
              });
            },
          );
        }
      })
      .then(async () => {
        // Apply owner rules: add matched owner users/teams to the episode.
        try {
          await firstSteps.run(EpisodeCreatedStep.OwnerRules, async () => {
            if (!(await ruleInputs.ensureReady())) {
              return;
            }

            try {
              await IncidentEpisodeOwnerRuleEngineService.applyRulesToEpisode(
                createdItem,
              );
            } catch (error) {
              logger.error(
                `Apply incident episode owner rules failed in IncidentEpisodeService.onCreateSuccess: ${error}`,
                logAttributes,
              );
            }
          });
        } catch (error) {
          logger.error(
            `Reading incident episode for owner rules failed in IncidentEpisodeService.onCreateSuccess, and is left to its follow-up job: ${error}`,
            logAttributes,
          );

          followUp.leaveToJob(EpisodeCreatedStep.OwnerRules);
        }
      })
      .then(async () => {
        /*
         * Apply label rules: attach matched labels to the episode, before
         * its channels are opened so its rules match on them.
         */
        try {
          await firstSteps.run(EpisodeCreatedStep.LabelRules, async () => {
            if (!(await ruleInputs.ensureReady())) {
              return;
            }

            try {
              await IncidentEpisodeLabelRuleEngineService.applyRulesToEpisode(
                createdItem,
              );
            } catch (error) {
              logger.error(
                `Apply incident episode label rules failed in IncidentEpisodeService.onCreateSuccess: ${error}`,
                logAttributes,
              );
            }
          });
        } catch (error) {
          logger.error(
            `Reading incident episode for label rules failed in IncidentEpisodeService.onCreateSuccess, and is left to its follow-up job: ${error}`,
            logAttributes,
          );

          followUp.leaveToJob(EpisodeCreatedStep.LabelRules);
        }
      })
      .then(async () => {
        /*
         * Paging comes first, once the owners and labels are in, before
         * the episode's channels are opened and "Episode Created" is posted
         * (#12324). Paging does not need either, and a slow Slack,
         * Microsoft Teams or Mattermost must not hold up a page. The people
         * paged join the channels a rule opens below (WorkspaceRecordPeople).
         * The pages' own messages wait for "Episode Created" and follow it,
         * as every message about the episode does
         * (WorkspaceCreatedMessageFirst). Its on-call rules never match on
         * its owners, so they do not wait for the owners its notification
         * rules wait for below.
         *
         * Its on-call rules merge the policies they match into the episode's
         * onCallDutyPolicies, then the fan-out runs them: the episode's, and
         * those its on-call rules page as observers (OnCallObserverPage),
         * when it starts open. Their pages start at the episode's creation,
         * its trigger (OnCallPageTiming). One step: a job that takes it over
         * works the rules' paging out again.
         *
         * A paging step that fails here - an entry its feed must have that
         * could not be written, say, or reading a grouping-rule episode's
         * rule inputs under its membership lock (#13653) - is not done, and
         * not told done: it is left to the episode's follow-up job, with
         * what its on-call rules paged (PagingLeftToJob, #13595) or marked
         * for the job to run its on-call rules first when it failed before
         * them. The job runs it again before the rest, paging only what has
         * not run, and writing only the entries its feed lacks. Only logged
         * before, it was lost on a server that kept running.
         */
        let didOnCallRulesRun: boolean = false;

        try {
          await firstSteps.run(EpisodeCreatedStep.Paging, async () => {
            if (!(await ruleInputs.ensureReady())) {
              return;
            }

            try {
              onCallRulesPaging =
                (await IncidentEpisodeOnCallRuleEngineService.applyRulesToEpisode(
                  createdItem,
                )) || onCallRulesPaging;
            } catch (error) {
              logger.error(
                `Apply incident episode on-call rules failed in IncidentEpisodeService.onCreateSuccess: ${error}`,
                logAttributes,
              );
            }

            didOnCallRulesRun = true;

            /*
             * What they page, told to the episode's follow-up job before any
             * page: a job that takes this step over from this server pages
             * with it, rather than working the rules out again once the
             * policies they added are on the episode - which would page a
             * held one right away, and write their entry twice
             * (OnCallRulesPagingOfCreate, #13626).
             */
            OnCallRulesPagingOfCreate.tellJob({
              followUp: followUp,
              paging: onCallRulesPaging,
            });

            await OnCallPageTiming.runAsRecordIsCreated(
              { recordCreatedAt: createdItem.createdAt },
              (): Promise<void> => {
                return this.executeEpisodeOnCallDutyPoliciesAsync(
                  createdItem,
                  startingStage,
                  onCallRulesPaging,
                );
              },
            );
          });
        } catch (error) {
          logger.error(
            `On-call policy execution failed in IncidentEpisodeService.onCreateSuccess, and is left to its follow-up job: ${error}`,
            logAttributes,
          );

          const pagingLeft: JSONObject = didOnCallRulesRun
            ? PagingLeftToJob.toJSON(onCallRulesPaging)
            : PagingLeftToJob.withOnCallRulesToRun();

          /*
           * Run again here, without a job, only when the on-call rules had
           * run: otherwise the episode was never read back under its
           * membership lock, which the job does before it works them out.
           */
          if (didOnCallRulesRun) {
            pagingLeftHere = pagingLeft;
          }

          followUp.leaveToJob(EpisodeCreatedStep.Paging, pagingLeft);
        }
      })
      .then(async () => {
        if (ruleInputs.isGone()) {
          return;
        }

        /*
         * Its rules are matched from here on, on what it ends up with: the
         * owners and labels this chain adds are in - a grouping rule's
         * Episode Owners among them, handed over with the create (#12693).
         * Its creator, made its owner as the create returns, is waited for
         * a moment, in a project with a rule that asks who owns an incident
         * episode (WorkspaceRuleOwnersOnCreate). Never throws.
         */
        await WorkspaceRuleOwnersOnCreate.waitForOwnersOfCreate({
          createBy: onCreate.createBy,
          projectId: createdItem.projectId!,
          eventType: NotificationRuleEventType.IncidentEpisode,
          recordId: createdItem.id!,
        });
      })
      .then(async () => {
        /*
         * The rest - its channels, "Episode Created" and what waited for
         * it - runs in the episode's follow-up job (RecordCreatedFollowUp,
         * #12531), out of this server and a bounded number at a time on
         * each worker. Without the job it runs here, in the order it always
         * did (followUpCreated).
         */
        const handedOver: HandOverResult = await followUp.handOver();

        if (ruleInputs.isGone()) {
          await WorkspaceCreatedMessageFirst.postHeld({
            incidentEpisodeId: createdItem.id!,
          });
          return;
        }

        if (handedOver !== HandOverResult.RunHere) {
          /*
           * What waits for "Episode Created" waits where every server sees
           * it, for the job to let go wherever it runs. Never throws.
           */
          await WorkspaceCreatedMessageFirst.handOver({
            incidentEpisodeId: createdItem.id!,
          });
          return;
        }

        /*
         * No job to leave a failed paging step to: it runs again here,
         * before the rest (#13628).
         */
        await PagingRetriedHere.run({
          left: pagingLeftHere,
          name: EpisodeCreatedStep.Paging,
          logAttributes: logAttributes,
          attempt: (
            left: JSONObject,
            retrySteps: CreatedFollowUpSteps,
          ): Promise<void> => {
            return this.pageLeftOfCreate({
              createdItem: createdItem,
              startingStage: startingStage,
              pagingLeft: left,
              steps: retrySteps,
              logAttributes: logAttributes,
            });
          },
        });

        await this.followUpCreated({
          createdItem: createdItem,
          startingStage: startingStage,
          feedStartsAt: feedStartsAt,
          steps: CreatedFollowUpSteps.here(),
        });
      })
      .catch((error: Error) => {
        logger.error(
          `Critical error in IncidentEpisodeService.onCreateSuccess: ${error}`,
          logAttributes,
        );

        /*
         * Stopped short, maybe of the hand-over too: the rest goes to the
         * job now, which opens its channels and posts "Episode Created",
         * then lets go what waited for it. With no job, what waited for
         * "Episode Created" goes out now, rather than once its hold runs
         * out. Never throws.
         */
        void followUp
          .handOver()
          .then((handedOver: HandOverResult): Promise<void> => {
            if (handedOver !== HandOverResult.RunHere) {
              return WorkspaceCreatedMessageFirst.handOver({
                incidentEpisodeId: createdItem.id!,
              });
            }

            return WorkspaceCreatedMessageFirst.postHeld({
              incidentEpisodeId: createdItem.id!,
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
        type: NotificationTriggerType.IncidentEpisode,
        id: createdItem.id,
        projectId: createdItem.projectId,
      },
      createChain,
    );

    /*
     * The episode's incidents are in it before the create answers, so the
     * episode the person opens next already lists them.
     */
    await incidentsAdded;

    return createdItem;
  }

  /*
   * THE REST OF A NEW EPISODE'S STEPS, once its first steps - its rules,
   * owners and labels, its pages - are done: its channels, "Episode
   * Created" and the messages that waited for it.
   *
   * Run by the episode's follow-up job (RecordCreatedFollowUp, #12531), or
   * where the episode was made when there is no job, in the order they
   * always ran. Each step catches what it throws, so one that fails never
   * stops the next. Each runs once (CreatedFollowUpSteps): a later run of the
   * job starts at the first step not done.
   */
  @CaptureSpan()
  public async followUpCreated(data: {
    createdItem: Model;
    startingStage: StartingStage;
    feedStartsAt: Date | undefined;
    steps: CreatedFollowUpSteps;
    /*
     * False when its job found it resolved by the time it ran
     * (runCreatedFollowUpJob): it opens no channel then.
     */
    opensChannels?: boolean | undefined;
  }): Promise<void> {
    const createdItem: Model = data.createdItem;
    const isOngoing: boolean = StartingStageUtil.isOngoing(data.startingStage);
    const steps: CreatedFollowUpSteps = data.steps;
    const logAttributes: LogAttributes = {
      projectId: createdItem.projectId?.toString(),
      incidentEpisodeId: createdItem.id?.toString(),
    };

    /*
     * Who could not be added to the episode's new Slack channels: set by the
     * channels step, told in those channels right after "Episode Created"
     * (ChannelMembersNotAddedNotice).
     */
    let membersNotAddedToNewChannels: Array<ChannelMembersNotAdded> = [];

    await steps.run(EpisodeCreatedStep.Channels, async () => {
      /*
       * No channel is opened for an episode created resolved, nor by a job
       * that found it resolved already. Its created feed entry still goes to
       * the channels the workspace rules name.
       */
      try {
        if (
          createdItem.projectId &&
          createdItem.id &&
          isOngoing &&
          data.opensChannels !== false
        ) {
          membersNotAddedToNewChannels =
            await this.handleEpisodeWorkspaceOperationsAsync(createdItem);
        }
      } catch (error) {
        logger.error(
          `Workspace operations failed in IncidentEpisodeService.followUpCreated: ${error}`,
          logAttributes,
        );
      }
    });

    await steps.run(EpisodeCreatedStep.CreatedFeed, async () => {
      try {
        await this.createEpisodeCreatedFeed(createdItem, data.feedStartsAt);
      } catch (error) {
        logger.error(
          `Create episode feed failed in IncidentEpisodeService.followUpCreated: ${error}`,
          logAttributes,
        );
      }
    });

    await steps.run(EpisodeCreatedStep.MembersNotAdded, async () => {
      // Under the episode's created message: who could not be added.
      await ChannelMembersNotAddedNotice.noteAll({
        projectId: createdItem.projectId,
        membersNotAdded: membersNotAddedToNewChannels,
      });
    });

    await steps.run(EpisodeCreatedStep.HeldMessages, async () => {
      /*
       * Then what waited for "Episode Created", in the order it was made:
       * the incidents it was created with, the owners added by its first
       * steps, and anything else posted about the episode meanwhile, on any
       * App server. Never throws.
       */
      await WorkspaceCreatedMessageFirst.postHeld({
        incidentEpisodeId: createdItem.id!,
      });
    });
  }

  /*
   * THE EPISODE'S FOLLOW-UP JOB (RecordCreatedFollowUp, #12531), handed its
   * create's context.
   *
   * Normally the server that made the episode ran its first steps and
   * handed the rest over: the job runs the rest (followUpCreated) - first
   * its paging step, when that server left it to the job: it failed there
   * (PagingLeftToJob, #13595). When that server stopped first, the job takes
   * over every step (takeOverCreated). Throws when the episode cannot be
   * read, so the job runs again later. One that is gone needs nothing more.
   */
  @CaptureSpan()
  public async runCreatedFollowUpJob(data: {
    incidentEpisodeId: ObjectID;
    context: JSONObject;
    isTakeOver: boolean;
    steps: CreatedFollowUpSteps;
  }): Promise<void> {
    const createdItem: Model | null = await this.readCreatedEpisodeForFollowUp(
      data.incidentEpisodeId,
    );

    if (!createdItem) {
      logger.info(
        `Incident episode ${data.incidentEpisodeId.toString()} is gone, so its create's follow-up job has nothing left to do.`,
      );
      return;
    }

    /*
     * The job may run a while after the episode was made - behind a storm's
     * jobs, or once its server stopped. One resolved by then gets no channel
     * of its own: its resolve archived the channels it had, and one opened
     * now would stay open.
     */
    const opensChannels: boolean = !(await this.isEpisodeResolved(createdItem));

    if (data.isTakeOver) {
      await this.takeOverCreated({
        createdItem: createdItem,
        context: data.context,
        steps: data.steps,
        opensChannels: opensChannels,
      });
      return;
    }

    const context: EpisodeCreatedFollowUpContext =
      EpisodeCreatedFollowUp.fromJSON(data.context);
    const startingStage: StartingStage = context.startingStage;
    const steps: CreatedFollowUpSteps = data.steps;
    const logAttributes: LogAttributes = {
      projectId: createdItem.projectId?.toString(),
      incidentEpisodeId: createdItem.id?.toString(),
    };

    /*
     * Any rule step left to the job when reading a grouping-rule episode's
     * rule inputs under its membership lock failed where it was made
     * (#13653): run in order, before its paging and before its channels and
     * "Episode Created" entry.
     */
    if (steps.getLeft(EpisodeCreatedStep.Privacy)) {
      await steps.runLeft(EpisodeCreatedStep.Privacy, async () => {
        try {
          await IncidentEpisodePrivacyRuleEngineService.applyRulesToEpisode(
            createdItem,
          );
        } catch (error) {
          logger.error(
            `Apply incident episode privacy rules failed in IncidentEpisodeService.runCreatedFollowUpJob: ${error}`,
            logAttributes,
          );
        }
      });
    }

    if (steps.getLeft(EpisodeCreatedStep.OwnerRules)) {
      await steps.runLeft(EpisodeCreatedStep.OwnerRules, async () => {
        try {
          await IncidentEpisodeOwnerRuleEngineService.applyRulesToEpisode(
            createdItem,
          );
        } catch (error) {
          logger.error(
            `Apply incident episode owner rules failed in IncidentEpisodeService.runCreatedFollowUpJob: ${error}`,
            logAttributes,
          );
        }
      });
    }

    if (steps.getLeft(EpisodeCreatedStep.LabelRules)) {
      await steps.runLeft(EpisodeCreatedStep.LabelRules, async () => {
        try {
          await IncidentEpisodeLabelRuleEngineService.applyRulesToEpisode(
            createdItem,
          );
        } catch (error) {
          logger.error(
            `Apply incident episode label rules failed in IncidentEpisodeService.runCreatedFollowUpJob: ${error}`,
            logAttributes,
          );
        }
      });
    }

    /*
     * Its paging step, when the server that made it left it to the job: it
     * failed there (PagingLeftToJob, #13595, #13653). Run first, as a
     * take-over runs it, with what its on-call rules paged there - or
     * working them out once first (OnCallRulesPagingOfCreate.getForTakeOver)
     * when it failed before they could run: only what has not run is paged,
     * and only the entries its feed lacks are written. One that fails
     * throws, and the job runs again from it - but on its last attempt,
     * when the rest goes on without it (runLeft).
     */
    const pagingLeft: JSONObject | null = steps.getLeft(
      EpisodeCreatedStep.Paging,
    );

    if (pagingLeft) {
      await steps.runLeft(EpisodeCreatedStep.Paging, async () => {
        await this.pageLeftOfCreate({
          createdItem: createdItem,
          startingStage: startingStage,
          pagingLeft: pagingLeft,
          steps: steps,
          logAttributes: logAttributes,
        });
      });
    }

    await this.followUpCreated({
      createdItem: createdItem,
      startingStage: startingStage,
      feedStartsAt: context.feedStartsAt,
      steps: steps,
      opensChannels: opensChannels,
    });
  }

  /*
   * A new incident episode's paging step that failed where it was made, run with
   * what its on-call rules paged there - or working them out once first
   * (OnCallRulesPagingOfCreate.getForTakeOver) when it failed before they
   * could run (PagingLeftToJob, #13653): by its follow-up job, or - without
   * a job - again where it was made (PagingRetriedHere, #13628). Only what
   * has not run is paged, and only the entries its feed lacks are written.
   * Throws when it fails again.
   */
  private async pageLeftOfCreate(data: {
    createdItem: Model;
    startingStage: StartingStage;
    pagingLeft: JSONObject;
    steps: CreatedFollowUpSteps;
    logAttributes: LogAttributes;
  }): Promise<void> {
    const onCallRulesPaging: OnCallRulesPaging =
      PagingLeftToJob.needsOnCallRules(data.pagingLeft)
        ? await OnCallRulesPagingOfCreate.getForTakeOver({
            steps: data.steps,
            record: data.createdItem,
            workOut: async (): Promise<OnCallRulesPaging> => {
              try {
                return (
                  (await IncidentEpisodeOnCallRuleEngineService.applyRulesToEpisode(
                    data.createdItem,
                  )) || getNoOnCallRulesPaging()
                );
              } catch (error) {
                logger.error(
                  `Apply incident episode on-call rules failed in IncidentEpisodeService.runCreatedFollowUpJob: ${error}`,
                  data.logAttributes,
                );

                return getNoOnCallRulesPaging();
              }
            },
          })
        : PagingLeftToJob.fromJSON(data.pagingLeft);

    await OnCallPageTiming.runAsRecordIsCreated(
      { recordCreatedAt: data.createdItem.createdAt },
      (): Promise<void> => {
        return this.executeEpisodeOnCallDutyPoliciesAsync(
          data.createdItem,
          data.startingStage,
          onCallRulesPaging,
        );
      },
    );
  }

  /*
   * EVERY STEP OF A NEW EPISODE, TAKEN OVER BY ITS FOLLOW-UP JOB (#12531):
   * the server that made it stopped before its first steps were done, and
   * the job's lease ran out.
   *
   * Its first steps run again, as they ran there, skipping those that
   * server told the job were done. A step it was part-way through may have
   * run already, and none repeats itself:
   *
   *   - its rules add no owner or label it has, and change nothing they
   *     changed already, and the owners picked on its form are added only
   *     when it does not have them;
   *   - its first state is written only when it has none;
   *   - the entry naming the incidents it was created with names those of
   *     them that are in it;
   *   - its on-call rules page what they paged where it was made, when
   *     that server told the job (OnCallRulesPagingOfCreate, #13626):
   *     worked out again, they would find the policies they added on the
   *     episode already, page one they held right away, and write their
   *     entry twice. They are worked out only when nothing was kept, and
   *     what they page is kept for a later run;
   *   - its on-call policies were claimed before any was paged, so only
   *     those that have not run for it are paged (OnCallPoliciesStart). A
   *     failed paging step is not done: it throws, and the job runs again
   *     from it. The entry that says nobody was paged, for an episode
   *     created already acknowledged or resolved, is written unless its
   *     feed has it, as one that failed throws too (#13554) - and so is its
   *     "On-Call Policy Executed" entry, naming every policy that paged
   *     (#13595).
   *
   * What a grouping rule gives it - its Episode Owners, told they were
   * added, and its member roles and "Episode Created by grouping rule"
   * entry - came with its create (#12693), and is added here as its first
   * steps add it, none twice. Then the rest of its steps, as the job always
   * runs them.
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
    const context: EpisodeCreatedFollowUpContext =
      EpisodeCreatedFollowUp.fromJSON(data.context);
    const startingStage: StartingStage = context.startingStage;
    const logAttributes: LogAttributes = {
      projectId: createdItem.projectId?.toString(),
      incidentEpisodeId: createdItem.id?.toString(),
    };

    logger.warn(
      `Incident episode ${createdItem.id?.toString()}'s follow-up job is taking over its create's steps: the server that made it stopped before they were done.`,
      logAttributes,
    );

    await steps.run(EpisodeCreatedStep.Privacy, async () => {
      try {
        await IncidentEpisodePrivacyRuleEngineService.applyRulesToEpisode(
          createdItem,
        );
      } catch (error) {
        logger.error(
          `Apply incident episode privacy rules failed in IncidentEpisodeService.takeOverCreated: ${error}`,
          logAttributes,
        );
      }
    });

    await steps.run(EpisodeCreatedStep.FirstState, async () => {
      try {
        const states: PositiveNumber =
          await IncidentEpisodeStateTimelineService.countBy({
            query: { incidentEpisodeId: createdItem.id! },
            props: { isRoot: true },
          });

        if (states.toNumber() === 0) {
          await this.changeEpisodeState({
            projectId: createdItem.projectId!,
            episodeId: createdItem.id!,
            incidentStateId: createdItem.currentIncidentStateId!,
            notifyOwners: false,
            rootCause: undefined,
            isFirstState: true,
            props: {
              isRoot: true,
            },
          });
        }
      } catch (error) {
        logger.error(
          `Handle episode state change failed in IncidentEpisodeService.takeOverCreated: ${error}`,
          logAttributes,
        );
      }
    });

    await steps.run(EpisodeCreatedStep.MembersAdded, async () => {
      if (context.memberIds.length === 0) {
        return;
      }

      // Those of the incidents it was created with that are in it.
      const members: Array<IncidentEpisodeMember> =
        await IncidentEpisodeMemberService.findBy({
          query: {
            incidentEpisodeId: createdItem.id!,
            incidentId: QueryHelper.any(context.memberIds),
          },
          select: {
            incidentId: true,
          },
          skip: 0,
          limit: context.memberIds.length,
          props: {
            isRoot: true,
          },
        });

      const memberIds: Set<string> = new Set<string>(
        members.map((member: IncidentEpisodeMember): string => {
          return member.incidentId?.toString() || "";
        }),
      );

      const addedIncidentIds: Array<ObjectID> = context.memberIds.filter(
        (incidentId: ObjectID): boolean => {
          return memberIds.has(incidentId.toString());
        },
      );

      if (addedIncidentIds.length > 0) {
        await IncidentEpisodeMemberService.createIncidentsAddedFeedItem({
          projectId: createdItem.projectId!,
          incidentEpisodeId: createdItem.id!,
          incidentIds: addedIncidentIds,
          addedByUserId: context.creatingUserId,
        });
      }
    });

    await steps.run(EpisodeCreatedStep.Owners, async () => {
      /*
       * As OneUptime: whether its creator may add them was asked before it
       * was saved (checkOwnersPickedOnCreate). A grouping rule's are told
       * they were added, as its create asked (notifyOwners).
       */
      try {
        await OwnerRuleAssignment.addOwnersPickedOnCreate({
          ownerUserService: IncidentEpisodeOwnerUserService,
          ownerTeamService: IncidentEpisodeOwnerTeamService,
          resourceIdColumn: "incidentEpisodeId",
          resourceId: createdItem.id!,
          projectId: createdItem.projectId!,
          miscDataProps: EpisodeCreatedFollowUp.ownersPicked(context),
          props: { isRoot: true },
          notifyOwners: context.notifyOwners,
        });
      } catch (error) {
        logger.error(
          `Add owners failed in IncidentEpisodeService.takeOverCreated: ${error}`,
          logAttributes,
        );
      }
    });

    // What its grouping rule adds: its member roles and its entry (#12693).
    const ruleAdditions: GroupingRuleEpisodeAdditions | null =
      context.groupingRuleAdditions;

    if (ruleAdditions) {
      await steps.run(EpisodeCreatedStep.GroupingRuleAdditions, async () => {
        await GroupingRuleEpisodeAdditionsUtil.applyToIncidentEpisode({
          projectId: createdItem.projectId!,
          incidentEpisodeId: createdItem.id!,
          additions: ruleAdditions,
        });
      });
    }

    await steps.run(EpisodeCreatedStep.OwnerRules, async () => {
      try {
        await IncidentEpisodeOwnerRuleEngineService.applyRulesToEpisode(
          createdItem,
        );
      } catch (error) {
        logger.error(
          `Apply incident episode owner rules failed in IncidentEpisodeService.takeOverCreated: ${error}`,
          logAttributes,
        );
      }
    });

    await steps.run(EpisodeCreatedStep.LabelRules, async () => {
      try {
        await IncidentEpisodeLabelRuleEngineService.applyRulesToEpisode(
          createdItem,
        );
      } catch (error) {
        logger.error(
          `Apply incident episode label rules failed in IncidentEpisodeService.takeOverCreated: ${error}`,
          logAttributes,
        );
      }
    });

    /*
     * Its on-call rules first, which say what it pages, then the pages, as
     * where it was made, in one step. The pages are not caught: a paging
     * step that fails throws, and the job runs again from it, paging only
     * what has not run.
     *
     * What the rules page is what they paged where it was made, when that
     * server got as far as them and told the job - or as an earlier run of
     * this job worked it out. Worked out again, they would find the policies
     * they added on the episode already: one they held until working hours
     * would page right away, and their entry would be written twice. So they
     * are worked out only when nothing was kept, and what they page is kept
     * (OnCallRulesPagingOfCreate, #13626).
     */
    await steps.run(EpisodeCreatedStep.Paging, async () => {
      const onCallRulesPaging: OnCallRulesPaging =
        await OnCallRulesPagingOfCreate.getForTakeOver({
          steps: steps,
          record: createdItem,
          workOut: async (): Promise<OnCallRulesPaging> => {
            try {
              return (
                (await IncidentEpisodeOnCallRuleEngineService.applyRulesToEpisode(
                  createdItem,
                )) || getNoOnCallRulesPaging()
              );
            } catch (error) {
              logger.error(
                `Apply incident episode on-call rules failed in IncidentEpisodeService.takeOverCreated: ${error}`,
                logAttributes,
              );

              return getNoOnCallRulesPaging();
            }
          },
        });

      await OnCallPageTiming.runAsRecordIsCreated(
        { recordCreatedAt: createdItem.createdAt },
        (): Promise<void> => {
          return this.executeEpisodeOnCallDutyPoliciesAsync(
            createdItem,
            startingStage,
            onCallRulesPaging,
          );
        },
      );
    });

    await this.followUpCreated({
      createdItem: createdItem,
      startingStage: startingStage,
      feedStartsAt: context.feedStartsAt,
      steps: steps,
      opensChannels: data.opensChannels,
    });
  }

  /*
   * One loader for an episode's create chain (onCreateSuccess): reads a
   * grouping-rule episode's rule inputs once under its membership lock and
   * remembers whether it is ready, gone or failed (#13653).
   */
  private createRuleInputsLoader(data: {
    episode: Model;
    logAttributes: LogAttributes;
  }): {
    ensureReady: () => Promise<boolean>;
    isGone: () => boolean;
  } {
    let state: "unread" | "ready" | "gone" | "failed" = data.episode
      .incidentGroupingRuleId
      ? "unread"
      : "ready";
    let readError: unknown = null;

    return {
      ensureReady: async (): Promise<boolean> => {
        if (state === "ready") {
          return true;
        }

        if (state === "gone") {
          return false;
        }

        if (state === "failed") {
          throw readError;
        }

        try {
          const refreshed: Model | null = await this.readEpisodeForRules(
            data.episode,
          );

          if (!refreshed) {
            state = "gone";
            logger.debug(
              `Incident episode ${data.episode.id?.toString()} is gone: its create chain skips its rules and paging.`,
              data.logAttributes,
            );
            return false;
          }

          state = "ready";
          return true;
        } catch (error) {
          state = "failed";
          readError = error;
          throw error;
        }
      },
      isGone: (): boolean => {
        return state === "gone";
      },
    };
  }

  /*
   * The episode as its rules match on it: every column its privacy, owner,
   * label and on-call rules inspect, read back under its membership lock
   * (EpisodeMembershipLock) when a grouping rule opened it (#13653).
   *
   * A rule that waits for more incidents opens the episode with the oldest
   * waiting incident, then adds its founding incidents under the membership
   * lock, raising its severity to the most severe of them and, when that
   * oldest incident went into another episode meanwhile, renaming it
   * (#13624) - or taking it out again when none could join it (#13596).
   * Reading it back under the lock lets every rule see it as its grouping
   * rule left it, and returns null when the rule took it out. A manually
   * created episode has no grouping rule filling it and is matched in memory
   * without taking the lock.
   */
  private async readEpisodeForRules(episode: Model): Promise<Model | null> {
    if (!episode.incidentGroupingRuleId || !episode.id) {
      return episode;
    }

    const episodeId: ObjectID = episode.id;

    const stored: Model | null = await EpisodeMembershipLock.run({
      kind: EpisodeMembershipLockKind.Incident,
      episodeId: episodeId,
      work: (): Promise<Model | null> => {
        return this.findOneById({
          id: episodeId,
          select: {
            ...IncidentEpisodeOwnerRuleEngineService.resourceSelectForRuleRun,
            ...IncidentEpisodePrivacyRuleEngineService.resourceSelectForRuleRun,
            ...IncidentEpisodeLabelRuleEngineService.resourceSelectForRuleRun,
            onCallDutyPolicies: { _id: true },
          },
          props: {
            isRoot: true,
          },
        });
      },
    });

    if (!stored) {
      return null;
    }

    if (stored.title !== undefined) {
      episode.title = stored.title;
    } else {
      delete episode.title;
    }

    if (stored.description !== undefined) {
      episode.description = stored.description;
    } else {
      delete episode.description;
    }

    if (stored.incidentSeverityId !== undefined) {
      episode.incidentSeverityId = stored.incidentSeverityId;
    } else {
      delete episode.incidentSeverityId;
    }

    if (stored.labels !== undefined) {
      episode.labels = stored.labels;
    }

    if (stored.isPrivate !== undefined) {
      episode.isPrivate = stored.isPrivate;
    }

    if (stored.onCallDutyPolicies !== undefined) {
      episode.onCallDutyPolicies = stored.onCallDutyPolicies;
    }

    return episode;
  }

  /*
   * The episode as its follow-up job's steps read it: every column its
   * rules match on, and what its steps write about it. Null when it is gone.
   *
   * An episode a grouping rule opened is read again under its membership
   * lock (EpisodeMembershipLock, #13653) so a follow-up job that runs while
   * the rule is still putting its founding incidents in it - raising its
   * severity, renaming it (#13624), or taking it out (#13596) - sees it as
   * the rule left it, matching the creating server.
   */
  private async readCreatedEpisodeForFollowUp(
    incidentEpisodeId: ObjectID,
  ): Promise<Model | null> {
    const readEpisode: () => Promise<Model | null> =
      (): Promise<Model | null> => {
        return this.findOneById({
          id: incidentEpisodeId,
          select: {
            ...IncidentEpisodeOwnerRuleEngineService.resourceSelectForRuleRun,
            ...IncidentEpisodePrivacyRuleEngineService.resourceSelectForRuleRun,
            ...IncidentEpisodeLabelRuleEngineService.resourceSelectForRuleRun,
            onCallDutyPolicies: { _id: true },
            episodeNumber: true,
            episodeNumberWithPrefix: true,
            isManuallyCreated: true,
            // Its rules and paging wait for the grouping rule that opened it (#13596, #13653).
            incidentGroupingRuleId: true,
            createdByUserId: true,
            createdAt: true,
            currentIncidentStateId: true,
          },
          props: {
            isRoot: true,
          },
        });
      };

    const episode: Model | null = await readEpisode();

    if (!episode || !episode.incidentGroupingRuleId) {
      return episode;
    }

    return await EpisodeMembershipLock.run({
      kind: EpisodeMembershipLockKind.Incident,
      episodeId: incidentEpisodeId,
      work: readEpisode,
    });
  }

  /*
   * Whether the episode is in a state that counts as resolved, by the one
   * rule its state service reads (isResolvedIncidentState).
   */
  private async isEpisodeResolved(episode: Model): Promise<boolean> {
    if (!episode.projectId || !episode.currentIncidentStateId) {
      return false;
    }

    return await IncidentStateService.isResolvedIncidentState({
      projectId: episode.projectId,
      incidentStateId: episode.currentIncidentStateId,
    });
  }

  /*
   * Marks that the episode's on-call policies started (OnCallPoliciesStart,
   * #12531), in one write that sets onCallPoliciesStartedAt only while it
   * is empty: true when this call set it, false when an earlier run of the
   * episode's create steps had.
   */
  @CaptureSpan()
  public async claimOnCallPoliciesStart(
    incidentEpisodeId: ObjectID,
  ): Promise<boolean> {
    return await this.compareAndSetColumnsByIdWithoutHooks({
      id: incidentEpisodeId,
      data: {
        onCallPoliciesStartedAt: OneUptimeDate.getCurrentDate(),
      },
      expectedData: {
        onCallPoliciesStartedAt: null as unknown as Date,
      },
    });
  }

  /*
   * Creates the episode's own channels and adds its people to them. Hands
   * back who could not be added, for the channels to be told after the
   * episode's created message.
   */
  @CaptureSpan()
  private async handleEpisodeWorkspaceOperationsAsync(
    createdItem: Model,
  ): Promise<Array<ChannelMembersNotAdded>> {
    try {
      if (!createdItem.projectId || !createdItem.id) {
        throw new BadDataException(
          "projectId and id are required for workspace operations",
        );
      }

      const workspaceResult: WorkspaceChannelsCreated | null =
        await IncidentEpisodeWorkspaceMessages.createChannelsAndInviteUsersToChannels(
          {
            projectId: createdItem.projectId,
            incidentEpisodeId: createdItem.id,
            episodeNumber: createdItem.episodeNumber || 0,
            ...(createdItem.episodeNumberWithPrefix
              ? {
                  episodeNumberWithPrefix: createdItem.episodeNumberWithPrefix,
                }
              : {}),
            isPrivate: createdItem.isPrivate === true,
          },
        );

      /*
       * The new channels are on the record already: the rule service stores
       * them before it invites anybody, so whoever joins the episode while
       * they are set up is invited too (WorkspaceNotificationRuleService
       * .createChannelsAndInviteUsersToChannelsBasedOnRules).
       */
      return workspaceResult?.membersNotAdded || [];
    } catch (error) {
      logger.error(`Error in handleEpisodeWorkspaceOperationsAsync: ${error}`, {
        projectId: createdItem.projectId?.toString(),
        incidentEpisodeId: createdItem.id?.toString(),
      } as LogAttributes);
      throw error;
    }
  }

  /*
   * The episode's "Episode Created" entry, posted to its Slack, Microsoft
   * Teams and Mattermost channels as the message that announces it - ahead
   * of the messages its create held back until it
   * (WorkspaceCreatedMessageFirst). Filed at `postedAt` when given - when
   * the episode's feed starts - so it is the first line of the feed whenever
   * it is written.
   */
  @CaptureSpan()
  private async createEpisodeCreatedFeed(
    episode: Model,
    postedAt?: Date | undefined,
  ): Promise<void> {
    if (!episode.id || !episode.projectId) {
      return;
    }

    /*
     * The title is plain text, often copied from the episode's first
     * incident - whose title anyone holding an incident form's link may
     * have typed - placed into Markdown the dashboard renders without its
     * safe mode and posts to Slack and Teams. Escaped as MarkdownEscape
     * says a title must be, so it cannot become an image, raw HTML or a
     * link that hides where it goes. The description stays Markdown.
     */
    let feedInfoInMarkdown: string =
      mdText`#### Episode ${episode.episodeNumberWithPrefix || "#" + episode.episodeNumber?.toString()} Created

**${episode.title || "No title provided."}**

`.toString();

    if (episode.description) {
      feedInfoInMarkdown += mdText`${FeedMarkdown.asMarkdown(episode.description)}\n\n`;
    }

    if (episode.isManuallyCreated) {
      feedInfoInMarkdown += `This episode was manually created.\n\n`;
    }

    /*
     * The episode's state and severity, as an incident's created entry
     * names them: its first state is not posted to Slack and Microsoft
     * Teams on its own (WorkspaceStateChangePosting), so this is where a
     * channel reads it. Names are plain text. A read that fails leaves
     * them out: the created entry still goes out.
     */
    let episodeWithState: Model | null = null;

    try {
      episodeWithState = await this.findOneById({
        id: episode.id,
        select: {
          currentIncidentState: {
            name: true,
          },
          incidentSeverity: {
            name: true,
          },
        },
        props: {
          isRoot: true,
        },
      });
    } catch (error) {
      logger.error(
        `Reading the state of a new incident episode for its created entry failed: ${error}`,
        {
          projectId: episode.projectId?.toString(),
          incidentEpisodeId: episode.id?.toString(),
        } as LogAttributes,
      );
    }

    if (episodeWithState?.currentIncidentState?.name) {
      feedInfoInMarkdown += mdText`🔴 **Episode State**: ${episodeWithState.currentIncidentState.name} \n\n`;
    }

    if (episodeWithState?.incidentSeverity?.name) {
      feedInfoInMarkdown += mdText`⚠️ **Severity**: ${episodeWithState.incidentSeverity.name} \n\n`;
    }

    /*
     * Who owns it, in its channels only (#13787): read once, for the card's
     * line and for what it says (createdCardFacts), so the owners it starts
     * with are not posted again right under it.
     */
    const card: WorkspaceCreatedCard = await WorkspaceCreatedCardLines.read({
      projectId: episode.projectId,
      recordType: WorkspaceLiveMessageAnnouncementRecordType.IncidentEpisode,
      recordId: episode.id,
    });

    const episodeCreateMessageBlocks: Array<MessageBlocksByWorkspaceType> =
      await IncidentEpisodeWorkspaceMessages.getIncidentEpisodeCreateMessageBlocks(
        {
          incidentEpisodeId: episode.id,
          projectId: episode.projectId,
          card: card,
        },
      );

    await IncidentEpisodeFeedService.createIncidentEpisodeFeedItem({
      incidentEpisodeId: episode.id,
      projectId: episode.projectId,
      incidentEpisodeFeedEventType: IncidentEpisodeFeedEventType.EpisodeCreated,
      displayColor: Red500,
      feedInfoInMarkdown: feedInfoInMarkdown,
      userId: episode.createdByUserId || undefined,
      ...(postedAt ? { postedAt: postedAt } : {}),
      workspaceNotification: {
        appendMessageBlocks: episodeCreateMessageBlocks,
        sendWorkspaceNotification: true,
        announcesRecord: true,
        keepPostsAs: WorkspaceLiveMessageKey.forRecordAnnouncement(
          WorkspaceLiveMessageAnnouncementRecordType.IncidentEpisode,
          episode.id,
        ),
        createdCardFacts: card.facts,
      },
    });
  }

  /*
   * Runs the episode's on-call policies - the ones its create named and the
   * ones its on-call rules added - when it starts open. Created already
   * acknowledged or resolved, somebody is on it or it is over: none of them
   * runs, and its feed says so instead, naming them (OnCallNotRunOnCreate).
   *
   * A policy one of its on-call rules holds until working hours (the
   * paging's holds, by policy id) runs held: it waits, paging nobody, until
   * they begin (OnCallDutyPolicyRunWait), and the feed says so beside it.
   * Every other policy pages now.
   *
   * The policies its on-call rules page as observers (OnCallObserverPage)
   * page after them, kept informed, under the same rule: an episode
   * created already acknowledged or resolved pages no one, and its feed
   * names them with the rest.
   *
   * Its create's steps can run twice - its follow-up job takes them over
   * from a server that stopped part-way (RecordCreatedFollowUp, #12531) - so
   * the start is claimed before any policy runs (OnCallPoliciesStart): a
   * later run pages only the policies that have not run for it. Its feed's
   * "On-Call Policy Executed" entry is written once
   * (OnCallPoliciesExecutedEntry, #13595): a later run writes it, for every
   * policy that paged, unless the feed has it - the run before it may have
   * stopped, or failed to write it, after its pages - and names only those
   * it pages itself when the feed has it. A write that fails throws, as
   * every other failure here does, and the step is run again.
   */
  @CaptureSpan()
  private async executeEpisodeOnCallDutyPoliciesAsync(
    createdItem: Model,
    startingStage: StartingStage,
    paging: OnCallRulesPaging = getNoOnCallRulesPaging(),
  ): Promise<void> {
    if (!createdItem.id || !createdItem.projectId) {
      return;
    }

    try {
      const episodeId: ObjectID = createdItem.id;

      // Fetch the episode with on-call duty policies since they may not be loaded
      const readEpisodeWithPolicies: () => Promise<Model | null> =
        (): Promise<Model | null> => {
          return this.findOneById({
            id: episodeId,
            select: {
              onCallDutyPolicies: {
                _id: true,
                name: true,
              },
            },
            props: {
              isRoot: true,
            },
          });
        };

      /*
       * A grouping rule that opens an episode holds its membership lock
       * (EpisodeMembershipLock) until the incidents it opens it with are in
       * it, and takes it out again when none could join it
       * (IncidentGroupingEngineService, #13596). One a rule opened is read
       * under that lock, so as its rule left it. One that is gone pages
       * nobody, nor the observers its on-call rules page.
       */
      const episodeWithPolicies: Model | null =
        createdItem.incidentGroupingRuleId
          ? await EpisodeMembershipLock.run({
              kind: EpisodeMembershipLockKind.Incident,
              episodeId: episodeId,
              work: readEpisodeWithPolicies,
            })
          : await readEpisodeWithPolicies();

      if (!episodeWithPolicies) {
        logger.debug(
          `Incident episode ${episodeId.toString()} is gone: its on-call policies page nobody.`,
          {
            projectId: createdItem.projectId.toString(),
            incidentEpisodeId: episodeId.toString(),
          } as LogAttributes,
        );
        return;
      }

      const responderPolicies: Array<OnCallDutyPolicy> =
        episodeWithPolicies.onCallDutyPolicies || [];

      if (
        responderPolicies.length === 0 &&
        paging.observerPolicyIds.length === 0
      ) {
        return;
      }

      /*
       * Claimed before anything is paged (OnCallPoliciesStart, #12531): a
       * later run of the episode's create steps - the follow-up job taking
       * over from a server that stopped - pages only what has not run.
       */
      const started: OnCallPoliciesStarted = await OnCallPoliciesStart.claim({
        claim: (): Promise<boolean> => {
          return this.claimOnCallPoliciesStart(createdItem.id!);
        },
        record: { triggeredByIncidentEpisodeId: createdItem.id },
        logAttributes: {
          projectId: createdItem.projectId.toString(),
          incidentEpisodeId: createdItem.id.toString(),
        },
      });

      if (!StartingStageUtil.pagesOnCall(startingStage)) {
        const notRunRecord: OnCallNotRunRecord = {
          incidentEpisodeId: createdItem.id,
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
            projectId: createdItem.projectId,
          }))
        ) {
          await OnCallNotRunOnCreate.createFeedItem({
            record: notRunRecord,
            projectId: createdItem.projectId,
            stage: startingStage,
            policies: [
              ...responderPolicies,
              ...OnCallObserverPaging.toPolicies(paging.observerPolicyIds),
            ],
          });
        }
        return;
      }

      /*
       * Not the ones an earlier start of this episode already ran
       * (OnCallPoliciesStart): the pages and their results are of these.
       */
      const policiesToRun: Array<OnCallDutyPolicy> = responderPolicies.filter(
        (policy: OnCallDutyPolicy): boolean => {
          return !OnCallPoliciesStart.hasRun(started, policy._id as string);
        },
      );

      if (policiesToRun.length > 0) {
        const policyIds: Array<ObjectID> = policiesToRun.map(
          (policy: OnCallDutyPolicy): ObjectID => {
            return new ObjectID(policy._id as string);
          },
        );

        // Execute all on-call policies in parallel
        const policyPromises: Promise<void>[] = policyIds.map(
          (policyId: ObjectID) => {
            const hold: OnCallRulePagingHold | undefined = paging.holds.get(
              policyId.toString(),
            );

            return OnCallDutyPolicyService.executePolicy(policyId, {
              triggeredByIncidentEpisodeId: createdItem.id!,
              userNotificationEventType:
                UserNotificationEventType.IncidentEpisodeCreated,
              ...(hold
                ? {
                    pagingStartsAt: hold.pagingStartsAt,
                    waitingStatusMessage: hold.waitingStatusMessage,
                  }
                : {}),
            });
          },
        );

        /*
         * A start that failed wrote no run, so its policy paged nobody:
         * logged with the episode and the policy, and counted, rather than
         * lost without a trace (OnCallPolicyStartFailures).
         */
        OnCallPolicyStartFailures.reportSettled({
          projectId: createdItem.projectId,
          record: { triggeredByIncidentEpisodeId: createdItem.id },
          policyIds: policyIds,
          results: await Promise.allSettled(policyPromises),
        });
      }

      // Then those paged as observers, kept informed. Never throws.
      await OnCallObserverPaging.pagePolicies({
        projectId: createdItem.projectId,
        policyIds: paging.observerPolicyIds.filter(
          (policyId: string): boolean => {
            return !OnCallPoliciesStart.hasRun(started, policyId);
          },
        ),
        holds: paging.holds,
        record: {
          triggeredByIncidentEpisodeId: createdItem.id,
          userNotificationEventType:
            UserNotificationEventType.IncidentEpisodeCreated,
        },
      });

      const executedRecord: OnCallPoliciesExecutedRecord = {
        incidentEpisodeId: createdItem.id,
      };

      /*
       * Last, once every page is out - a write that fails holds none back -
       * its "On-Call Policy Executed" entry names the policies that paged
       * for it, once (#13595). The start is claimed before they are paged
       * and the entry written after, so a run that finds the start claimed
       * comes after one that may have stopped - or failed to write the
       * entry - in between. Unless its feed has the entry, it names every
       * one of the episode's policies: each ran before, as its execution
       * logs say (OnCallPoliciesStart), or pages now. When the feed has it,
       * it names those that page now, if any, as a later run always did. A
       * first run asks nothing: it pages them all.
       */
      const policiesExecuted: Array<OnCallDutyPolicy> =
        started.startedBefore &&
        !(await OnCallPoliciesExecutedEntry.hasFeedItem({
          record: executedRecord,
          projectId: createdItem.projectId,
        }))
          ? responderPolicies
          : policiesToRun;

      if (policiesExecuted.length > 0) {
        // Update the flag to indicate on-call policy has been executed
        await this.updateOneById({
          id: createdItem.id,
          data: {
            isOnCallPolicyExecuted: true,
          },
          props: {
            isRoot: true,
          },
        });

        /*
         * A policy held until working hours says so after its name: it is
         * not paging yet. A write that fails throws, and the follow-up job
         * runs this step again.
         */
        await OnCallPoliciesExecutedEntry.createFeedItem({
          record: executedRecord,
          projectId: createdItem.projectId,
          policies: policiesExecuted,
          holds: paging.holds,
        });
      }
    } catch (error) {
      logger.error(`Error in executeEpisodeOnCallDutyPoliciesAsync: ${error}`, {
        projectId: createdItem.projectId?.toString(),
        incidentEpisodeId: createdItem.id?.toString(),
      } as LogAttributes);
      throw error;
    }
  }

  @CaptureSpan()
  public async changeEpisodeState(data: {
    projectId: ObjectID;
    episodeId: ObjectID;
    incidentStateId: ObjectID;
    notifyOwners: boolean;
    rootCause: string | undefined;
    props: DatabaseCommonInteractionProps;
    /*
     * The episode's first state, written when it is created. It is part of
     * the episode's created notification - which tells subscribers about the
     * episode, or skips it - and is never sent to them on its own, whichever
     * state the episode starts in: the row is written as Skipped, saying
     * why, instead of being queued. Left out, the row is queued for
     * subscribers like any state change.
     */
    isFirstState?: boolean | undefined;
    /*
     * OneUptime's reopen of a recently resolved episode for its grouping
     * rule's reopen window (reopenEpisode): the one move back up the list of
     * states the state move rule allows, written through the timeline's own
     * reopen (IncidentEpisodeStateTimelineService.createReopen).
     */
    isGroupingRuleReopen?: boolean | undefined;
  }): Promise<void> {
    const {
      projectId,
      episodeId,
      incidentStateId,
      notifyOwners,
      rootCause,
      props,
      isFirstState,
      isGroupingRuleReopen,
    } = data;

    // Get last episode state timeline
    const lastEpisodeStateTimeline: IncidentEpisodeStateTimeline | null =
      await IncidentEpisodeStateTimelineService.findOneBy({
        query: {
          incidentEpisodeId: episodeId,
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
      lastEpisodeStateTimeline &&
      lastEpisodeStateTimeline.incidentStateId &&
      lastEpisodeStateTimeline.incidentStateId.toString() ===
        incidentStateId.toString()
    ) {
      return;
    }

    const stateTimeline: IncidentEpisodeStateTimeline =
      new IncidentEpisodeStateTimeline();

    stateTimeline.incidentEpisodeId = episodeId;
    stateTimeline.incidentStateId = incidentStateId;
    stateTimeline.projectId = projectId;
    stateTimeline.isOwnerNotified = !notifyOwners;

    if (isFirstState) {
      stateTimeline.shouldStatusPageSubscribersBeNotified = false;
      stateTimeline.subscriberNotificationStatus =
        StatusPageSubscriberNotificationStatus.Skipped;
      stateTimeline.subscriberNotificationStatusMessage =
        EPISODE_FIRST_STATE_SUBSCRIBER_MESSAGE;
    }

    if (rootCause) {
      stateTimeline.rootCause = rootCause;
    }

    if (isGroupingRuleReopen) {
      await IncidentEpisodeStateTimelineService.createReopen({
        data: stateTimeline,
        props: props || {},
      });
    } else {
      await IncidentEpisodeStateTimelineService.create({
        data: stateTimeline,
        props: props || {},
      });
    }

    /*
     * Note: resolvedAt is updated by IncidentEpisodeStateTimelineService.onCreateSuccess()
     * to avoid duplicate updates. So is the move of the episode's incidents
     * (cascadeStateToMemberIncidents), for every change that is its latest:
     * moving them a second time here found them all moved already (#12329).
     */
  }

  /*
   * Moves the episode's incidents into the state the episode moved into,
   * each by the rule its own state timeline holds it to
   * (Common/Utils/StateMove): an incident in that state already, or past it
   * in the project's list of incident states - one resolved on its own, or
   * a resolved incident of an episode its grouping rule reopened - is left
   * where it is, rather than sent a move its timeline would refuse. An
   * episode never reopens its incidents. Its members are read a page at a
   * time, every one of them (#12329), and the incidents of each page that
   * move are moved together, as OneUptime (IncidentStatesChange, #12683): a
   * few statements for a few hundred incidents, each with a row of its
   * timeline and an entry in its feed, its move posted to its own channels
   * only, and what else its move does done for it afterwards. An incident,
   * or a page of them, that cannot be moved is logged, and the others go
   * on.
   *
   * How many moved - together or on their own - is what it returns: the
   * episode's own change says so, once, wherever it is posted. With the
   * incidents moved together, every page of them: the channels their rules
   * name that do not hear of the episode are told of them once, when every
   * page has moved (IncidentStatesChange.tellSharedChannels, #12717). One
   * moved on its own told them itself.
   */
  @CaptureSpan()
  public async cascadeStateToMemberIncidents(data: {
    projectId: ObjectID;
    episodeId: ObjectID;
    incidentStateId: ObjectID;
  }): Promise<MemberIncidentsMoved> {
    const { projectId, episodeId } = data;

    // The project's list the incidents walk down, read once.
    let incidentStates: Array<IncidentState> | null = null;

    const moved: MemberIncidentsMoved = {
      count: 0,
      together: [],
      linkedAlertsMoved: Promise.resolve([]),
    };

    // Each page's linked alerts, moved once its follow-up has moved them.
    const linkedAlertsOfPages: Array<Promise<Array<LinkedAlertsMoved>>> = [];

    await IncidentEpisodeMemberService.forEachBatchByKeyset({
      query: {
        incidentEpisodeId: episodeId,
        projectId: projectId,
      },
      select: {
        incidentId: true,
      },
      props: {
        isRoot: true,
      },
      onBatch: async (members: Array<IncidentEpisodeMember>): Promise<void> => {
        const memberIncidentIds: Array<ObjectID> = [];

        for (const member of members) {
          if (member.incidentId) {
            memberIncidentIds.push(member.incidentId);
          }
        }

        if (memberIncidentIds.length === 0) {
          return;
        }

        incidentStates =
          incidentStates ||
          (await IncidentStateService.getAllIncidentStates({
            projectId: projectId,
            props: {
              isRoot: true,
            },
          }));

        const page: MemberIncidentsMoved = await this.moveMemberIncidents({
          ...data,
          incidentIds: memberIncidentIds,
          incidentStates: incidentStates,
        });

        moved.count += page.count;
        moved.together.push(...page.together);
        linkedAlertsOfPages.push(page.linkedAlertsMoved);
      },
    });

    moved.linkedAlertsMoved = Promise.all(linkedAlertsOfPages).then(
      (pages: Array<Array<LinkedAlertsMoved>>): Array<LinkedAlertsMoved> => {
        return pages.flat();
      },
    );

    return moved;
  }

  /*
   * A page of the episode's incidents moved into its state
   * (cascadeStateToMemberIncidents): how many moved, and those moved
   * together. None when the page could not be moved, which is logged.
   */
  private async moveMemberIncidents(data: {
    projectId: ObjectID;
    episodeId: ObjectID;
    incidentStateId: ObjectID;
    incidentIds: Array<ObjectID>;
    incidentStates: Array<IncidentState>;
  }): Promise<MemberIncidentsMoved> {
    const { projectId, episodeId, incidentStateId } = data;

    try {
      // Where each incident is now.
      const memberIncidents: Array<Incident> = await IncidentService.findBy({
        query: {
          _id: QueryHelper.any(data.incidentIds),
          projectId: projectId,
        },
        select: {
          _id: true,
          currentIncidentStateId: true,
        },
        props: {
          isRoot: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
      });

      // Each member incident its own rule lets move there.
      const toMove: Array<ObjectID> = [];

      for (const memberIncident of memberIncidents) {
        if (!memberIncident.id) {
          continue;
        }

        if (
          !StateMoveUtil.isMoveAllowed({
            list: StateMoveUtil.getList(StateMoveRecord.Incident),
            states: data.incidentStates,
            fromStateId: memberIncident.currentIncidentStateId,
            toStateId: incidentStateId,
          })
        ) {
          logger.debug(
            `Incident ${memberIncident.id.toString()} of episode ${episodeId.toString()} is in that state or past it already, so the episode leaves it where it is.`,
            {
              projectId: projectId.toString(),
              incidentEpisodeId: episodeId.toString(),
              incidentId: memberIncident.id.toString(),
            } as LogAttributes,
          );
          continue;
        }

        toMove.push(memberIncident.id);
      }

      if (toMove.length === 0) {
        return {
          count: 0,
          together: [],
          linkedAlertsMoved: Promise.resolve([]),
        };
      }

      /*
       * Held to the rule again under each incident's lock, against its own
       * timeline. What follows each move - its monitors given back, its
       * linked alerts, its SLA, its own channels - runs on its own.
       */
      const result: IncidentStatesChangeResult =
        await IncidentStatesChange.change({
          projectId: projectId,
          incidentStateId: incidentStateId,
          incidentIds: toMove,
          rootCause: STATE_CHANGED_BY_EPISODE,
        });

      return {
        count:
          result.movedIncidentIds.length + result.movedAloneIncidentIds.length,
        together: result.movedIncidents,
        linkedAlertsMoved: result.linkedAlertsMoved,
      };
    } catch (error) {
      logger.error(
        `Failed to cascade the state change of episode ${episodeId.toString()} to ${data.incidentIds.length} of its incidents: ${error}`,
        {
          projectId: projectId.toString(),
          incidentEpisodeId: episodeId.toString(),
        } as LogAttributes,
      );

      return {
        count: 0,
        together: [],
        linkedAlertsMoved: Promise.resolve([]),
      };
    }
  }

  /*
   * Acknowledges the episode - and, unless told not to, the incidents in it -
   * as the user: moves it into its project's acknowledged state, the first
   * from the top flagged acknowledged. One that is acknowledged already, or
   * further along, is refused with a sentence that says which
   * (Common/Utils/AcknowledgedState) rather than moved back up its list, or
   * logged as acknowledged a second time.
   */
  @CaptureSpan()
  public async acknowledgeEpisode(
    episodeId: ObjectID,
    acknowledgedByUserId?: ObjectID,
    /*
     * Kept for its callers. The episode's incidents move with it whatever
     * this says: its timeline moves them for every change that is its
     * latest (IncidentEpisodeStateTimelineService), which is all this ever
     * asked for (#12329).
     */
    _cascadeToIncidents: boolean = true,
    rootCause?: string | undefined,
  ): Promise<void> {
    const episode: Model | null = await this.findOneById({
      id: episodeId,
      select: {
        projectId: true,
        currentIncidentStateId: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!episode || !episode.projectId) {
      throw new BadDataException("Episode not found.");
    }

    const incidentStates: Array<IncidentState> =
      await IncidentStateService.getAllIncidentStates({
        projectId: episode.projectId,
        props: {
          isRoot: true,
        },
      });

    const refusal: string | null = AcknowledgedStateUtil.getAcknowledgeRefusal({
      list: StateListType.IncidentState,
      states: incidentStates,
      stateId: episode.currentIncidentStateId,
      subject: "Episode",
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
        "Acknowledged incident state not found for this project.",
      );
    }

    await this.changeEpisodeState({
      projectId: episode.projectId,
      episodeId: episodeId,
      incidentStateId: incidentState.id,
      notifyOwners: true,
      rootCause:
        rootCause ||
        (acknowledgedByUserId
          ? EPISODE_ACKNOWLEDGED_BY_USER
          : EPISODE_ACKNOWLEDGED_VIA_API),
      props: {
        isRoot: true,
        userId: acknowledgedByUserId,
      },
    });
  }

  /*
   * `rootCause`: why OneUptime resolved it itself - every incident in it
   * resolved, none joined it within its inactivity timeout - so its State
   * Timeline never says a person or the API did (StatusChangeNotes).
   */
  @CaptureSpan()
  public async resolveEpisode(
    episodeId: ObjectID,
    resolvedByUserId?: ObjectID,
    /*
     * Kept for its callers. The episode's incidents move with it whatever
     * this says: its timeline moves them for every change that is its
     * latest (IncidentEpisodeStateTimelineService), which is all this ever
     * asked for (#12329).
     */
    _cascadeToIncidents: boolean = true,
    rootCause?: string | undefined,
  ): Promise<void> {
    const episode: Model | null = await this.findOneById({
      id: episodeId,
      select: {
        projectId: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!episode || !episode.projectId) {
      throw new BadDataException("Episode not found.");
    }

    // The project's resolved state: the first from the top flagged resolved.
    const incidentState: IncidentState =
      await IncidentStateService.getResolvedIncidentState({
        projectId: episode.projectId,
        props: {
          isRoot: true,
        },
      });

    if (!incidentState.id) {
      throw new BadDataException(
        "Resolved incident state not found for this project.",
      );
    }

    await this.changeEpisodeState({
      projectId: episode.projectId,
      episodeId: episodeId,
      incidentStateId: incidentState.id,
      notifyOwners: true,
      rootCause:
        rootCause ||
        (resolvedByUserId
          ? EPISODE_RESOLVED_BY_USER
          : EPISODE_RESOLVED_VIA_API),
      props: {
        isRoot: true,
        userId: resolvedByUserId,
      },
    });
  }

  /*
   * `rootCause`: why OneUptime reopened it itself - a new incident joined it
   * within its grouping rule's reopen window (StatusChangeNotes).
   */
  @CaptureSpan()
  public async reopenEpisode(
    episodeId: ObjectID,
    reopenedByUserId?: ObjectID,
    /*
     * Kept for its callers. The episode's incidents move with it whatever
     * this says: its timeline moves them for every change that is its
     * latest (IncidentEpisodeStateTimelineService), which is all this ever
     * asked for (#12329).
     */
    _cascadeToIncidents: boolean = true,
    rootCause?: string | undefined,
  ): Promise<void> {
    const episode: Model | null = await this.findOneById({
      id: episodeId,
      select: {
        projectId: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!episode || !episode.projectId) {
      throw new BadDataException("Episode not found.");
    }

    // The project's created state: the topmost, as a new episode starts in.
    const createdIncidentStateId: ObjectID =
      await IncidentStateService.getCreatedIncidentStateId(episode.projectId);

    await this.changeEpisodeState({
      projectId: episode.projectId,
      episodeId: episodeId,
      incidentStateId: createdIncidentStateId,
      notifyOwners: true,
      rootCause:
        rootCause ||
        (reopenedByUserId
          ? EPISODE_REOPENED_BY_USER
          : EPISODE_REOPENED_VIA_API),
      props: {
        isRoot: true,
        userId: reopenedByUserId,
      },
      isGroupingRuleReopen: true,
    });

    // Clear resolved timestamp and allIncidentsResolvedAt when episode is reopened
    await this.updateOneById({
      id: episodeId,
      data: {
        resolvedAt: null,
        allIncidentsResolvedAt: null,
      },
      props: {
        isRoot: true,
      },
    });
  }

  /*
   * The episode's severity, and an entry in its feed naming the severity it
   * changed to. With onlyIfHigher - how an episode's severity follows the
   * incidents that join it - written only when it is the more severe, and
   * only over the severity it was compared with, so two incidents joining at
   * the same moment leave the episode at the more severe of them, with an
   * entry for each severity written (EpisodeSeverityRaise, #13647). Written
   * through the episode's own update: a write that lands starts the
   * episode's runs waiting for working hours (onUpdateSuccess), and a raise
   * that writes nothing starts nothing and adds no entry. Each entry is filed
   * at the `updatedAt` the write itself stored (`onUpdatedAt`), so two writes
   * whose post-update hooks finish out of order still appear in the feed in
   * the order the database committed them (#13666).
   */
  @CaptureSpan()
  public async updateEpisodeSeverity(
    episodeId: ObjectID,
    severityId: ObjectID,
    onlyIfHigher: boolean = false,
  ): Promise<void> {
    // The episode's project, as last read: its entry is filed under it.
    const episodeAsRead: { projectId?: ObjectID | undefined } = {};
    // When this call's write of the severity landed, from the UPDATE itself.
    let severityWrittenAt: Date | undefined = undefined;

    const readEpisode: () => Promise<EpisodeSeverityAsRead | null> =
      async (): Promise<EpisodeSeverityAsRead | null> => {
        const episode: Model | null = await this.findOneById({
          id: episodeId,
          select: {
            projectId: true,
            version: true,
            incidentSeverity: {
              order: true,
            },
          },
          props: {
            isRoot: true,
          },
        });

        if (!episode || !episode.projectId) {
          return null;
        }

        episodeAsRead.projectId = episode.projectId;

        return {
          severityOrder:
            typeof episode.incidentSeverity?.order === "number"
              ? episode.incidentSeverity.order
              : null,
          version: episode.version,
        };
      };

    if (onlyIfHigher) {
      const isRaised: boolean = await EpisodeSeverityRaise.raise({
        episodeId: episodeId,
        readEpisode: readEpisode,
        readNewSeverityOrder: async (): Promise<number | null> => {
          const newSeverity: IncidentSeverity | null =
            await IncidentSeverityService.findOneById({
              id: severityId,
              select: {
                order: true,
              },
              props: {
                isRoot: true,
              },
            });

          return typeof newSeverity?.order === "number"
            ? newSeverity.order
            : null;
        },
        writeAtVersion: async (version: number): Promise<boolean> => {
          severityWrittenAt = undefined;

          const written: number = await this.updateOneBy({
            query: {
              _id: episodeId.toString(),
              version: version,
            },
            data: {
              incidentSeverityId: severityId,
            },
            onUpdatedAt: (updatedAt: Date): void => {
              severityWrittenAt = updatedAt;
            },
            props: {
              isRoot: true,
            },
          });

          return written > 0;
        },
      });

      // As severe already, or made so meanwhile: nothing changed to say.
      if (!isRaised) {
        return;
      }
    } else {
      if (!(await readEpisode())) {
        throw new BadDataException("Episode not found.");
      }

      await this.updateOneById({
        id: episodeId,
        data: {
          incidentSeverityId: severityId,
        },
        onUpdatedAt: (updatedAt: Date): void => {
          severityWrittenAt = updatedAt;
        },
        props: {
          isRoot: true,
        },
      });
    }

    // Create feed entry for severity change
    const newSeverity: IncidentSeverity | null =
      await IncidentSeverityService.findOneById({
        id: severityId,
        select: {
          name: true,
          color: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (newSeverity && episodeAsRead.projectId) {
      await IncidentEpisodeFeedService.createIncidentEpisodeFeedItem({
        incidentEpisodeId: episodeId,
        projectId: episodeAsRead.projectId,
        incidentEpisodeFeedEventType:
          IncidentEpisodeFeedEventType.SeverityChanged,
        displayColor: newSeverity.color || Yellow500,
        feedInfoInMarkdown:
          mdText`Episode severity changed to **${newSeverity.name || "Unknown"}**`.toString(),
        ...(severityWrittenAt ? { postedAt: severityWrittenAt } : {}),
      });
    }
  }

  /*
   * The episode's count as its members now are - a count of them - and a
   * title or description written from it: where members go (a member
   * removed, an incident deleted, retention), which also puts right a count
   * left behind. Members added count up instead (countIncidentsAdded).
   */
  @CaptureSpan()
  public async updateIncidentCount(episodeId: ObjectID): Promise<void> {
    const count: PositiveNumber = await IncidentEpisodeMemberService.countBy({
      query: {
        incidentEpisodeId: episodeId,
      },
      props: {
        isRoot: true,
      },
    });

    const incidentCount: number = count.toNumber();

    // Get the episode to check for templates
    const episode: Model | null = await this.findOneById({
      id: episodeId,
      select: {
        titleTemplate: true,
        descriptionTemplate: true,
        title: true,
        description: true,
      },
      props: {
        isRoot: true,
      },
    });

    await this.updateOneById({
      id: episodeId,
      data: {
        incidentCount: incidentCount,
        ...this.getTextsForCount(episode, incidentCount),
      },
      props: {
        isRoot: true,
      },
    });
  }

  /*
   * Incidents added to the episode (#12325): its count goes up by as many,
   * in one statement that also writes its last-added time - so adds made at
   * the same moment each count once, and none recounts the episode's
   * members on the way in. A title or description written from a template
   * then follows the count, written only while the count is still the one
   * this add left (compare-and-set): when adds cross, the last one's title
   * stands. Members going recount instead (updateIncidentCount): a member
   * removed, an incident deleted, retention. Throws when the count cannot
   * be written.
   */
  @CaptureSpan()
  public async countIncidentsAdded(data: {
    episodeId: ObjectID;
    added: number;
  }): Promise<void> {
    if (data.added <= 0) {
      return;
    }

    const counted: Partial<Record<keyof Model, number>> | null =
      await this.atomicAddToColumnsByIdAndGetValuesWithoutHooks({
        id: data.episodeId,
        add: {
          incidentCount: data.added,
        },
        set: {
          lastIncidentAddedAt: OneUptimeDate.getCurrentDate(),
        },
        keepUpdatedAtMonotonic: true,
      });

    // Deleted meanwhile: nothing left to count.
    if (!counted || counted.incidentCount === undefined) {
      return;
    }

    const incidentCount: number = counted.incidentCount;

    const episode: Model | null = await this.findOneById({
      id: data.episodeId,
      select: {
        titleTemplate: true,
        descriptionTemplate: true,
        title: true,
        description: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!episode) {
      return;
    }

    // Only what the count changes: a title without one stays as it is.
    const toWrite: EpisodeTextsToWrite | null =
      EpisodeTextsSync.getChangesToWrite({
        episode: episode,
        rendered: this.getTextsForCount(episode, incidentCount),
      });

    if (!toWrite) {
      return;
    }

    const isWritten: boolean = await this.compareAndSetColumnsByIdWithoutHooks({
      id: data.episodeId,
      data: toWrite.texts,
      expectedData: {
        incidentCount: incidentCount,
        ...toWrite.expectedTemplates,
      },
    });

    // Another add moved the count on, or a rename replaced the template.
    if (!isWritten) {
      return;
    }

    /*
     * The episode on-call rules read its title and description, as an
     * update of them starts its waiting runs (onUpdateSuccess). Starting a
     * page must not fail the add.
     */
    try {
      await WaitingRunsOnRecordChange.startForIncidentEpisode(data.episodeId);
    } catch (waitingRunsError) {
      logger.error(
        `Starting waiting on-call runs failed in IncidentEpisodeService.countIncidentsAdded: ${waitingRunsError}`,
        {
          episodeId: data.episodeId.toString(),
        } as LogAttributes,
      );
    }
  }

  /*
   * Re-renders the episode's templated title and description at whatever
   * count the episode holds now (EpisodeTextsSync, #13665): used once a
   * grouping rule has named a new episode after the incidents that joined
   * it (nameEpisodeAfterIncidentsThatJoined), in case an incident joined on
   * its own between the rename's read and its write. Written only while
   * that count and the template(s) rendered from still hold
   * (compare-and-set), retrying if another add moves the count on
   * meanwhile.
   */
  @CaptureSpan()
  public async syncTextsToIncidentCount(episodeId: ObjectID): Promise<void> {
    const isWritten: boolean = await EpisodeTextsSync.sync({
      episodeId: episodeId,
      readEpisode: async (): Promise<EpisodeTextsAsRead | null> => {
        const episode: Model | null = await this.findOneById({
          id: episodeId,
          select: {
            titleTemplate: true,
            descriptionTemplate: true,
            title: true,
            description: true,
            incidentCount: true,
          },
          props: {
            isRoot: true,
          },
        });

        if (!episode) {
          return null;
        }

        return {
          count: episode.incidentCount,
          title: episode.title,
          description: episode.description,
          titleTemplate: episode.titleTemplate,
          descriptionTemplate: episode.descriptionTemplate,
        };
      },
      renderForCount: (
        episode: EpisodeTextsAsRead,
        incidentCount: number,
      ): EpisodeTemplatedTexts => {
        return this.getTextsForCount(episode, incidentCount);
      },
      writeIfUnchanged: async (input: {
        texts: EpisodeTemplatedTexts;
        expectedCount: number;
        expectedTemplates: EpisodeTemplateGuard;
      }): Promise<boolean> => {
        return await this.compareAndSetColumnsByIdWithoutHooks({
          id: episodeId,
          data: input.texts,
          expectedData: {
            incidentCount: input.expectedCount,
            ...input.expectedTemplates,
          },
        });
      },
    });

    if (!isWritten) {
      return;
    }

    /*
     * The episode on-call rules read its title and description, as an
     * update of them starts its waiting runs (onUpdateSuccess). Starting a
     * page must not fail the refresh.
     */
    try {
      await WaitingRunsOnRecordChange.startForIncidentEpisode(episodeId);
    } catch (waitingRunsError) {
      logger.error(
        `Starting waiting on-call runs failed in IncidentEpisodeService.syncTextsToIncidentCount: ${waitingRunsError}`,
        {
          episodeId: episodeId.toString(),
        } as LogAttributes,
      );
    }
  }

  /*
   * The title and description an episode written from a template has at a
   * count of its incidents - the title named as the grouping engine names
   * an episode whose title template comes out empty, and held to the length
   * a title holds, as the engine holds it (fitEpisodeTitle): the template
   * was filled in with the first record's values, which can come to more.
   * Only those it has a template for.
   */
  private getTextsForCount(
    episode: Pick<
      EpisodeTextsAsRead,
      "titleTemplate" | "descriptionTemplate"
    > | null,
    incidentCount: number,
  ): EpisodeTemplatedTexts {
    const texts: EpisodeTemplatedTexts = {};

    if (episode?.titleTemplate) {
      texts.title = fitEpisodeTitle(
        this.renderTemplateWithDynamicValues(
          episode.titleTemplate,
          incidentCount,
        ) || "Untitled Episode",
      );
    }

    if (episode?.descriptionTemplate) {
      texts.description = this.renderTemplateWithDynamicValues(
        episode.descriptionTemplate,
        incidentCount,
      );
    }

    return texts;
  }

  private renderTemplateWithDynamicValues(
    template: string,
    incidentCount: number,
  ): string {
    let result: string = template;

    // Replace dynamic variables
    result = result.replace(/\{\{incidentCount\}\}/g, incidentCount.toString());

    /*
     * Clear anything else left in braces, as the grouping engine does when it
     * first writes the title and description. The engine now stores only
     * the count as a placeholder, but an episode opened before then can
     * still hold "{{monitorName}}" and the like for a value its first
     * incident did not have - which came back into its title each time
     * another incident joined.
     */
    result = clearPlaceholders(result);

    return result;
  }

  @CaptureSpan()
  public async findOwners(episodeId: ObjectID): Promise<Array<User>> {
    // Get direct user owners
    const userOwners: Array<IncidentEpisodeOwnerUser> =
      await IncidentEpisodeOwnerUserService.findBy({
        query: {
          incidentEpisodeId: episodeId,
        },
        select: {
          projectId: true,
          userId: true,
          user: {
            _id: true,
            email: true,
            name: true,
          },
        },
        props: {
          isRoot: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
      });

    // Get team owners
    const teamOwners: Array<IncidentEpisodeOwnerTeam> =
      await IncidentEpisodeOwnerTeamService.findBy({
        query: {
          incidentEpisodeId: episodeId,
        },
        select: {
          projectId: true,
          teamId: true,
        },
        props: {
          isRoot: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
      });

    // Collect all unique users
    const usersMap: Map<string, User> = new Map();

    // Add direct user owners
    for (const owner of userOwners) {
      if (owner.user && owner.userId) {
        usersMap.set(owner.userId.toString(), owner.user);
      }
    }

    // Add users from teams
    for (const teamOwner of teamOwners) {
      if (teamOwner.teamId) {
        const teamMembers: Array<User> = await TeamMemberService.getUsersInTeam(
          teamOwner.teamId,
        );
        for (const user of teamMembers) {
          if (user.id) {
            usersMap.set(user.id.toString(), user);
          }
        }
      }
    }

    const projectId: ObjectID | undefined =
      userOwners[0]?.projectId || teamOwners[0]?.projectId;

    if (!projectId) {
      return [];
    }

    // Owners who left the project are not notified, nor listed as notified.
    return await TeamMemberService.filterUsersToProjectMembers({
      projectId: projectId,
      users: Array.from(usersMap.values()),
    });
  }

  @CaptureSpan()
  public async addOwners(data: {
    episodeId: ObjectID;
    projectId: ObjectID;
    userIds?: Array<ObjectID>;
    teamIds?: Array<ObjectID>;
    createdByUserId?: ObjectID;
    /*
     * What the owner rows are written with: OneUptime's own (root) unless
     * the caller writes them for someone - an owner rule's Run now, on the
     * behalf of whoever ran it (RuleRunWriteProps).
     */
    props?: DatabaseCommonInteractionProps | undefined;
  }): Promise<OwnersAdded> {
    const { episodeId, projectId, userIds, teamIds, createdByUserId } = data;

    /*
     * Owners already on the episode are skipped, not added a second time.
     * Resolves to the owners added, and the ones skipped and why (#9933).
     */
    return await OwnerRuleAssignment.addOwners({
      ownerUserService: IncidentEpisodeOwnerUserService,
      ownerTeamService: IncidentEpisodeOwnerTeamService,
      resourceIdColumn: "incidentEpisodeId",
      resourceId: episodeId,
      projectId: projectId,
      userIds: userIds || [],
      teamIds: teamIds || [],
      createdByUserId: createdByUserId,
      props: data.props || {
        isRoot: true,
      },
    });
  }

  @CaptureSpan()
  public async getWorkspaceChannelForEpisode(data: {
    episodeId: ObjectID;
    workspaceType?: WorkspaceType | null;
  }): Promise<Array<NotificationRuleWorkspaceChannel>> {
    const episode: Model | null = await this.findOneById({
      id: data.episodeId,
      select: {
        postUpdatesToWorkspaceChannels: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!episode) {
      throw new BadDataException("Incident Episode not found.");
    }

    return (episode.postUpdatesToWorkspaceChannels || []).filter(
      (channel: NotificationRuleWorkspaceChannel) => {
        if (!data.workspaceType) {
          return true;
        }
        return channel.workspaceType === data.workspaceType;
      },
    );
  }

  /*
   * Whether the episode is acknowledged or further along - resolved
   * included: what stops its on-call escalation and takes Acknowledge away
   * (Common/Utils/AcknowledgedState).
   */
  @CaptureSpan()
  public async isEpisodeAcknowledged(data: {
    episodeId: ObjectID;
  }): Promise<boolean> {
    const episode: Model = await this.getEpisodeWithState(data.episodeId);

    if (!episode.currentIncidentStateId) {
      return false;
    }

    return await IncidentStateService.isAcknowledgedIncidentState({
      projectId: episode.projectId!,
      incidentStateId: episode.currentIncidentStateId,
    });
  }

  // The episode's project and current state, as OneUptime.
  private async getEpisodeWithState(episodeId: ObjectID): Promise<Model> {
    const episode: Model | null = await this.findOneById({
      id: episodeId,
      select: {
        projectId: true,
        currentIncidentStateId: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!episode || !episode.projectId) {
      throw new BadDataException("Episode not found.");
    }

    return episode;
  }

  @CaptureSpan()
  public async getEpisodeLinkInDashboard(
    projectId: ObjectID,
    episodeId: ObjectID,
  ): Promise<URL> {
    const dashboardUrl: URL = await DatabaseConfig.getDashboardUrl();

    return URL.fromString(dashboardUrl.toString()).addRoute(
      `/${projectId.toString()}/incidents/episodes/${episodeId.toString()}`,
    );
  }

  @CaptureSpan()
  public async getEpisodeNumber(data: { episodeId: ObjectID }): Promise<{
    number: number | null;
    numberWithPrefix: string | null;
  }> {
    const episode: Model | null = await this.findOneById({
      id: data.episodeId,
      select: {
        episodeNumber: true,
        episodeNumberWithPrefix: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!episode) {
      throw new BadDataException("Episode not found.");
    }

    return {
      number: episode.episodeNumber ? Number(episode.episodeNumber) : null,
      numberWithPrefix: episode.episodeNumberWithPrefix || null,
    };
  }
}

export default new Service();
