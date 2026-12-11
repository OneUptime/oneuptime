import ProjectMilestoneService from "./ProjectMilestoneService";
import ActivationMilestone from "../../Types/Analytics/ActivationMilestone";
import { WorkspaceLiveMessageAnnouncementRecordType } from "../../Types/Workspace/WorkspaceLiveMessageKey";
import WorkspaceRecordAnnouncementCard from "../Utils/Workspace/LiveMessages/WorkspaceRecordAnnouncementCard";
import WorkspaceChannelTopic from "../Utils/Workspace/WorkspaceChannelTopic";
import FormFollowUp from "../Utils/Form/FormFollowUp";
import FormTargetType from "../../Types/Form/FormTargetType";
import CreateBy from "../Types/Database/CreateBy";
import IncidentMeasurementValueService from "./IncidentMeasurementValueService";
import DeleteBy from "../Types/Database/DeleteBy";
import { OnCreate, OnDelete, OnFind, OnUpdate } from "../Types/Database/Hooks";
import QueryHelper from "../Types/Database/QueryHelper";
import UpdateBy from "../Types/Database/UpdateBy";
import ProjectReferencesService from "./ProjectReferencesService";
import IncidentPublicNoteService from "./IncidentPublicNoteService";
import IncidentInternalNoteService from "./IncidentInternalNoteService";
import IncidentService from "./IncidentService";
import IncidentSlaService from "./IncidentSlaService";
import IncidentStateService from "./IncidentStateService";
import UserService from "./UserService";
import CreatedByUser from "../Utils/Database/CreatedByUser";
import IncidentMemberService from "./IncidentMemberService";
import IncidentRoleService from "./IncidentRoleService";
import TeamMemberService from "./TeamMemberService";
import OnCallPolicyIncidentRole from "../Utils/OnCall/OnCallPolicyIncidentRole";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../Types/Date";
import BadDataException from "../../Types/Exception/BadDataException";
import {
  ONLY_STATE_DELETE_MESSAGES,
  StateTimelineRecord,
} from "../../Utils/StateTimeline/StateTimelineRowDelete";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import PositiveNumber from "../../Types/PositiveNumber";
import StateChangeSubscriberNotification from "../../Types/StatusPage/StateChangeSubscriberNotification";
import Incident from "../../Models/DatabaseModels/Incident";
import IncidentPublicNote from "../../Models/DatabaseModels/IncidentPublicNote";
import IncidentInternalNote from "../../Models/DatabaseModels/IncidentInternalNote";
import IncidentState from "../../Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "../../Models/DatabaseModels/IncidentStateTimeline";
import IncidentMember from "../../Models/DatabaseModels/IncidentMember";
import IncidentRole from "../../Models/DatabaseModels/IncidentRole";
import { IsBillingEnabled } from "../EnvironmentConfig";
import StateTimelineRowsKept from "../Utils/Database/StateTimelineRowsKept";
import ProjectScopedReferenceValidator from "../Utils/Database/ProjectScopedReferenceValidator";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import logger, { LogAttributes } from "../Utils/Logger";
import IncidentFeedService from "./IncidentFeedService";
import WorkspaceStateChangePosting from "../Utils/Workspace/WorkspaceStateChangePosting";
import NotificationRuleUpdates from "../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import AIIncidentPostmortemRunner from "../Utils/AI/SRE/IncidentPostmortemRunner";
import InvestigationGrader from "../Utils/AI/SRE/InvestigationGrader";
import StateChangeRootCause from "../Utils/StateChangeRootCause";
import { IncidentFeedEventType } from "../../Models/DatabaseModels/IncidentFeed";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import SubscriberNotificationResendAccess from "../Utils/StatusPage/SubscriberNotificationResendAccess";
import StateChangePublicNote from "../Utils/StatusPage/StateChangePublicNote";
import StateChangeNote from "../Utils/StateChangeNote";
import PrivateRecordPublicNoteRule from "../Utils/Notes/PrivateRecordPublicNoteRule";
import { PrivateRecordKind } from "../../Types/StatusPage/PrivateRecordPublicNotes";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import WorkspaceNotificationRuleService from "./WorkspaceNotificationRuleService";
import VideoCallRuleExecutor from "../Utils/VideoCall/VideoCallRuleExecutor";
import { SemaphoreMutex } from "../Infrastructure/Semaphore";
import StateChangeLock from "../Utils/StateChangeLock";
import StateChangeFollowOn from "../Utils/StateChangeFollowOn";
import Exception from "../../Types/Exception/Exception";
import IncidentAlertService from "./IncidentAlertService";
import ResolvedStateUtil from "../../Utils/ResolvedState";
import AcknowledgedStateUtil from "../../Utils/AcknowledgedState";
import EpisodeAutoAcknowledge from "../Utils/Episode/EpisodeAutoAcknowledge";
import { STATE_CHANGED_BY_EPISODE } from "../../Utils/Monitor/StatusChangeNotes";
import { StateListType } from "../../Utils/StateOrder";
import StateChangeLogScreenshots from "../../Utils/Monitor/StateChangeLogScreenshots";
import StateChangeFeedEmoji from "../Utils/StateChangeFeedEmoji";
import FeedMarkdown, { mdText } from "../../Utils/Markdown/FeedMarkdown";
import StateMoveCheck from "../Utils/StateMoveCheck";
import { StateMoveRecord, StateMoveState } from "../../Utils/StateMove";
import FeedApiKeyActorUtil from "../Utils/Feed/FeedApiKeyActor";
import RecordStateChangeFollowUp from "../Utils/RecordCreatedFollowUp/RecordStateChangeFollowUp";
import StateChangePostJSON, {
  StateChangePost,
} from "../Utils/RecordCreatedFollowUp/StateChangePost";
import { CreatedRecordType } from "../Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import OnCallAcknowledgementTimeout from "../Utils/OnCall/OnCallAcknowledgementTimeout";
import IncidentRoleFeedText from "../Utils/Incident/IncidentRoleFeedText";
import FindBy from "../Types/Database/FindBy";
import CountBy from "../Types/Database/CountBy";
import { applyIncidentRelatedRecordPrivacyFilter } from "../Utils/Incident/IncidentPrivacyFilter";
import PublicNoteApprovalPolicy from "../Utils/Notes/PublicNoteApprovalPolicy";
import { PublicNoteApprovalEventType } from "../../Types/StatusPage/PublicNoteApproval";
import { WorkflowEventOfRow } from "./DatabaseService";

/*
 * Why a state change that does not notify the status page's subscribers
 * notified none, as its row says (StateChangeSubscriberNotification): one
 * made through the timeline's create, and the incidents an episode moves
 * together (IncidentStatesChange).
 */
export const INCIDENT_STATE_CHANGE_SUBSCRIBERS_SKIPPED_MESSAGE: string =
  "Notifications skipped as subscribers are not to be notified for this incident state change.";

export class Service extends ProjectReferencesService<IncidentStateTimeline> {
  // countBy rewrites the query as onBeforeFind does: list and count run at once.
  public override supportsParallelListCount: boolean = true;

  public constructor() {
    super(IncidentStateTimeline);
    if (IsBillingEnabled) {
      this.hardDeleteItemsOlderThanInDays("startsAt", 3 * 365); // 3 years
    }

    /*
     * A delete by query - a workflow's Delete Many, a retention purge,
     * the purge above - never takes an incident's current state, so a
     * status page never shows it without one. One entry deleted by its id
     * is onBeforeDelete's to judge.
     */
    this.keepRowsOnDeleteByQuery(
      StateTimelineRowsKept.forTable("IncidentStateTimeline"),
    );
  }

  /*
   * The state timeline of a private incident are read only by those who see the
   * incident: its owners - the people named on it and the members of the
   * teams named on it - and the project's owners and admins
   * (applyIncidentRelatedRecordPrivacyFilter), as every other part of one is
   * (PrivateRecordParts.test). Changing or deleting them follows
   * the private record rule (PrivateRecordPermission).
   */
  @CaptureSpan()
  protected override async onBeforeFind(
    findBy: FindBy<IncidentStateTimeline>,
  ): Promise<OnFind<IncidentStateTimeline>> {
    findBy.query = applyIncidentRelatedRecordPrivacyFilter(
      findBy.query,
      findBy.props,
    );
    return { findBy, carryForward: null };
  }

  @CaptureSpan()
  public override async countBy(
    countBy: CountBy<IncidentStateTimeline>,
  ): Promise<PositiveNumber> {
    countBy.query = applyIncidentRelatedRecordPrivacyFilter(
      countBy.query,
      countBy.props,
    );
    return super.countBy(countBy);
  }

  /*
   * The project's resolved state, which resolving an incident moves it
   * into: the first from the top flagged resolved.
   */
  @CaptureSpan()
  public async getResolvedStateIdForProject(
    projectId: ObjectID,
  ): Promise<ObjectID> {
    let resolvedState: IncidentState | null = null;

    try {
      resolvedState = await IncidentStateService.getResolvedIncidentState({
        projectId: projectId,
        props: {
          isRoot: true,
        },
      });
    } catch {
      resolvedState = null;
    }

    if (!resolvedState || !resolvedState.id) {
      throw new BadDataException("No resolved state found for the project");
    }

    return resolvedState.id;
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<IncidentStateTimeline>,
  ): Promise<OnCreate<IncidentStateTimeline>> {
    await super.onBeforeCreate(createBy);

    /*
     * The check that caused the change, without a Synthetic monitor's
     * screenshots: the log is read as JSON text, and they are megabytes a
     * row. See StateChangeLogScreenshots.
     */
    if (createBy.data.stateChangeLog) {
      createBy.data.stateChangeLog = StateChangeLogScreenshots.leaveOut(
        createBy.data.stateChangeLog,
      );
    }

    /*
     * The private note that can come with the change (`privateNote`): what a
     * private incident's state change dialog offers in place of the public
     * one - a private incident takes no public notes - and what the Change
     * State bulk action sends for the private incidents it moves. Built and
     * checked now, as its sender, before the incident is even locked, and
     * posted once the change is saved: the rule every state timeline holds
     * its private note to (StateChangeNote).
     */
    const privateNotesToPost: Array<IncidentInternalNote> =
      StateChangeNote.preparePrivateNotes({
        noteModelType: IncidentInternalNote,
        stateChange: createBy.data,
        eventColumn: "incidentId",
        miscDataProps: createBy.miscDataProps as JSONObject | undefined,
        props: createBy.props,
      });

    let mutex: SemaphoreMutex | null = null;

    try {
      if (!createBy.data.incidentId) {
        throw new BadDataException("incidentId is null");
      }

      /*
       * The root cause that can come with the change - the Resolve dialog's
       * "Add the root cause", under writtenRootCause (#7765). It becomes the
       * incident's root cause once the change is saved, written as the
       * person changing the state, and whether they may write it is asked
       * now, before the incident is locked, with the incident's own update
       * check: a change whose root cause they may not write is refused
       * whole (StateChangeRootCause).
       */
      const writtenRootCause: string | undefined =
        StateChangeRootCause.getRootCause(
          createBy.miscDataProps as JSONObject | undefined,
        );

      if (writtenRootCause) {
        await StateChangeRootCause.assertCallerMayWrite({
          modelType: Incident,
          recordId: createBy.data.incidentId,
          rootCause: writtenRootCause,
          props: createBy.props,
        });
      }

      // The incident's lock: given back in onCreateSuccess or onCreateError.
      mutex = await StateChangeLock.take({
        namespace: "IncidentStateTimeline.create",
        eventId: createBy.data.incidentId,
        logAttributes: {
          projectId: createBy.data.projectId?.toString(),
          incidentId: createBy.data.incidentId?.toString(),
        } as LogAttributes,
      });

      if (!createBy.data.startsAt) {
        createBy.data.startsAt = OneUptimeDate.getCurrentDate();
      }

      // Under either of its names; the two must agree.
      const incidentStateId: ObjectID | null = RelationIdUtil.readConsistent(
        createBy.data as unknown as Record<string, unknown>,
        ["incidentStateId", "incidentState"],
        "Incident State",
      );

      if (!incidentStateId) {
        throw new BadDataException("incidentStateId is null");
      }

      // The public note that comes with the change, if any (a blank one is none).
      const publicNote: string | undefined =
        StateChangeSubscriberNotification.getPublicNote(
          createBy.miscDataProps as JSONObject | undefined,
        );

      /*
       * The note is posted once the change is saved (onCreateSuccess), as
       * the person changing the state, so that it comes after the change in
       * the incident feed and in Slack. With Notify on it is the one message
       * subscribers get about the change, which is recorded as sent by it.
       * So whether they may post it is asked now, before anything is read or
       * written, with the check the note's own create runs: a change whose
       * note they may not post is refused whole, rather than saved with
       * nobody told (StateChangePublicNote).
       *
       * It notifies exactly when the change was asked to: a change that does
       * not say keeps its column defaults and notifies itself, and its note
       * stays quiet - one message, not two.
       */
      let publicNoteToPost: IncidentPublicNote | undefined = undefined;

      if (publicNote) {
        publicNoteToPost = new IncidentPublicNote();
        publicNoteToPost.incidentId = createBy.data.incidentId;
        publicNoteToPost.note = publicNote;
        publicNoteToPost.postedAt = createBy.data.startsAt;
        publicNoteToPost.createdAt = createBy.data.startsAt;

        const noteProjectId: ObjectID | undefined =
          createBy.data.projectId || createBy.props.tenantId;

        if (noteProjectId) {
          publicNoteToPost.projectId = noteProjectId;
        }

        publicNoteToPost.shouldStatusPageSubscribersBeNotifiedOnNoteCreated =
          Boolean(createBy.data.shouldStatusPageSubscribersBeNotified);

        // Its messages name the state the incident moves to.
        StateChangePublicNote.markPostedWith(publicNoteToPost, incidentStateId);

        StateChangePublicNote.assertCallerMayPost({
          noteModelType: IncidentPublicNote,
          note: publicNoteToPost,
          props: createBy.props,
        });

        /*
         * A private incident takes no public notes
         * (PrivateRecordPublicNoteRule): the change that comes with one is
         * refused whole, with what to send instead, before anything of it
         * is written - never saved with a note that is then refused.
         */
        await PrivateRecordPublicNoteRule.assertStateChangeMayPostPublicNote({
          kind: PrivateRecordKind.Incident,
          recordId: createBy.data.incidentId,
          projectId: noteProjectId,
        });
      }

      // Who made the change, under either name of it: see CreatedByUser.
      const changedByUserId: ObjectID | null = CreatedByUser.getId(
        createBy.data,
        createBy.props,
      );

      if (changedByUserId && !createBy.data.rootCause) {
        createBy.data.rootCause =
          mdText`Incident state created by ${await UserService.getUserMarkdownString(
            {
              userId: changedByUserId,
              projectId: createBy.data.projectId || createBy.props.tenantId!,
            },
          )}`.toString();
      }

      /*
       * Same guard, same reason, as MonitorStatusTimelineService: an id that
       * exists nowhere (or belongs to another project) used to reach Postgres
       * and come back as a raw foreign key violation. The ordering check below
       * does look the state up, but only when there IS a preceding row with an
       * order, so the first timeline row for an incident went through unchecked.
       */
      await ProjectScopedReferenceValidator.validateReferencesBelongToProject({
        projectId: createBy.props.tenantId || createBy.data.projectId,
        subject: "incident state timeline",
        references: [
          {
            modelName: "Incident State",
            id: incidentStateId,
            service: IncidentStateService,
          },
        ],
      });

      // Execute queries for before and after states in parallel for better performance
      const [stateBeforeThis, stateAfterThis] = await Promise.all([
        this.findOneBy({
          query: {
            incidentId: createBy.data.incidentId,
            startsAt: QueryHelper.lessThanEqualTo(createBy.data.startsAt),
          },
          sort: {
            startsAt: SortOrder.Descending,
          },
          props: {
            isRoot: true,
          },
          select: {
            incidentStateId: true,
            incidentState: {
              _id: true,
              order: true,
              name: true,
            },
            startsAt: true,
            endsAt: true,
          },
        }),
        this.findOneBy({
          query: {
            incidentId: createBy.data.incidentId,
            startsAt: QueryHelper.greaterThan(createBy.data.startsAt),
          },
          sort: {
            startsAt: SortOrder.Ascending,
          },
          props: {
            isRoot: true,
          },
          select: {
            incidentStateId: true,
            startsAt: true,
            endsAt: true,
          },
        }),
      ]);

      logger.debug("State Before this", {
        projectId: createBy.data.projectId?.toString(),
        incidentId: createBy.data.incidentId?.toString(),
      } as LogAttributes);
      logger.debug(stateBeforeThis, {
        projectId: createBy.data.projectId?.toString(),
        incidentId: createBy.data.incidentId?.toString(),
      } as LogAttributes);

      // If this is the first state, then do not notify the owner.
      if (!stateBeforeThis) {
        // since this is the first status, do not notify the owner.
        createBy.data.isOwnerNotified = true;
      }

      /*
       * Where the incident may move, by the one rule every state timeline
       * asks (Common/Utils/StateMove): not into the state it is in, not
       * back up the project's list of states, and not into the state of the
       * row after a back-dated one.
       */
      await StateMoveCheck.assertTimelineRowAllowed({
        record: StateMoveRecord.Incident,
        previousState: stateBeforeThis
          ? {
              id: stateBeforeThis.incidentStateId,
              name: stateBeforeThis.incidentState?.name,
              order: stateBeforeThis.incidentState?.order,
            }
          : null,
        newStateId: incidentStateId,
        nextStateId: stateAfterThis?.incidentStateId,
        readNewState: async (): Promise<StateMoveState | null> => {
          return await IncidentStateService.findOneBy({
            query: {
              _id: incidentStateId,
            },
            select: {
              order: true,
              name: true,
            },
            props: {
              isRoot: true,
            },
          });
        },
      });

      // compute ends at. It's the start of the next status.
      if (stateAfterThis && stateAfterThis.startsAt) {
        createBy.data.endsAt = stateAfterThis.startsAt;
      }

      logger.debug("State After this", {
        projectId: createBy.data.projectId?.toString(),
        incidentId: createBy.data.incidentId?.toString(),
      } as LogAttributes);
      logger.debug(stateAfterThis, {
        projectId: createBy.data.projectId?.toString(),
        incidentId: createBy.data.incidentId?.toString(),
      } as LogAttributes);

      /*
       * The change's own notification, decided once: when it notifies
       * subscribers and a note comes with it, the note is the one message
       * they get (StateChangeSubscriberNotification) - unless the note
       * waits for approval. A held note tells nobody until it is approved,
       * and never if it is rejected, so the change tells subscribers
       * itself, now, and the note follows once it is published
       * (PublicNoteApproval).
       */
      const noteTellsSubscribers: boolean =
        Boolean(publicNote) &&
        !(await StateChangeSubscriberNotification.isPublicNoteHeldForApproval({
          projectId: createBy.data.projectId || createBy.props.tenantId,
          isApprovalRequired: (query: {
            projectId: ObjectID;
            eventType: PublicNoteApprovalEventType;
          }): Promise<boolean> => {
            return PublicNoteApprovalPolicy.isRequired(query);
          },
          eventType: PublicNoteApprovalEventType.Incident,
        }));

      StateChangeSubscriberNotification.applyToStateChange({
        stateChange: createBy.data,
        hasPublicNote: noteTellsSubscribers,
        skippedMessage: INCIDENT_STATE_CHANGE_SUBSCRIBERS_SKIPPED_MESSAGE,
      });

      return {
        createBy,
        carryForward: {
          statusTimelineBeforeThisStatus: stateBeforeThis || null,
          statusTimelineAfterThisStatus: stateAfterThis || null,
          publicNote: publicNote,
          publicNoteToPost: publicNoteToPost,
          privateNotesToPost: privateNotesToPost,
          writtenRootCause: writtenRootCause,
          mutex: mutex,
        },
      };
    } catch (err) {
      /*
       * Refused by this hook, once the lock is taken: no create follows
       * to give it back.
       */
      await StateChangeLock.giveBack(mutex, {
        projectId: createBy.data.projectId?.toString(),
        incidentId: createBy.data.incidentId?.toString(),
      } as LogAttributes);

      throw err;
    }
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    onCreate: OnCreate<IncidentStateTimeline>,
    createdItem: IncidentStateTimeline,
  ): Promise<IncidentStateTimeline> {
    if (!createdItem.incidentId) {
      throw new BadDataException("incidentId is null");
    }

    if (!createdItem.incidentStateId) {
      throw new BadDataException("incidentStateId is null");
    }
    // update the last status as ended.

    logger.debug("Status Timeline Before this", {
      projectId: createdItem.projectId?.toString(),
      incidentId: createdItem.incidentId?.toString(),
    } as LogAttributes);
    logger.debug(onCreate.carryForward.statusTimelineBeforeThisStatus, {
      projectId: createdItem.projectId?.toString(),
      incidentId: createdItem.incidentId?.toString(),
    } as LogAttributes);

    logger.debug("Status Timeline After this", {
      projectId: createdItem.projectId?.toString(),
      incidentId: createdItem.incidentId?.toString(),
    } as LogAttributes);
    logger.debug(onCreate.carryForward.statusTimelineAfterThisStatus, {
      projectId: createdItem.projectId?.toString(),
      incidentId: createdItem.incidentId?.toString(),
    } as LogAttributes);

    logger.debug("Created Item", {
      projectId: createdItem.projectId?.toString(),
      incidentId: createdItem.incidentId?.toString(),
    } as LogAttributes);
    logger.debug(createdItem, {
      projectId: createdItem.projectId?.toString(),
      incidentId: createdItem.incidentId?.toString(),
    } as LogAttributes);

    /*
     * now there are three cases.
     * 1. This is the first status OR there's no status after this.
     *
     * Moving a neighbour is an update of this table, and that update's own
     * hook (onUpdateSuccess) refreshes the incident's metrics and
     * measurements - once the new row and the neighbour are both saved,
     * which is all they read of the change. A change that moved one does not
     * refresh them a second time below.
     */
    const movedANeighbour: boolean = Boolean(
      onCreate.carryForward.statusTimelineBeforeThisStatus,
    );

    if (!onCreate.carryForward.statusTimelineBeforeThisStatus) {
      // This is the first status, no need to update previous status.
      logger.debug("This is the first status.", {
        projectId: createdItem.projectId?.toString(),
        incidentId: createdItem.incidentId?.toString(),
      } as LogAttributes);
    } else if (!onCreate.carryForward.statusTimelineAfterThisStatus) {
      /*
       * 2. This is the last status.
       * Update the previous status to end at the start of this status.
       */
      await this.updateOneById({
        id: onCreate.carryForward.statusTimelineBeforeThisStatus.id!,
        data: {
          endsAt: createdItem.startsAt!,
        },
        props: {
          isRoot: true,
        },
      });
      logger.debug("This is the last status.", {
        projectId: createdItem.projectId?.toString(),
        incidentId: createdItem.incidentId?.toString(),
      } as LogAttributes);
    } else {
      /*
       * 3. This is in the middle.
       * Update the previous status to end at the start of this status.
       */
      await this.updateOneById({
        id: onCreate.carryForward.statusTimelineBeforeThisStatus.id!,
        data: {
          endsAt: createdItem.startsAt!,
        },
        props: {
          isRoot: true,
        },
      });

      // Update the next status to start at the end of this status.
      await this.updateOneById({
        id: onCreate.carryForward.statusTimelineAfterThisStatus.id!,
        data: {
          startsAt: createdItem.endsAt!,
        },
        props: {
          isRoot: true,
        },
      });
      logger.debug("This status is in the middle.", {
        projectId: createdItem.projectId?.toString(),
        incidentId: createdItem.incidentId?.toString(),
      } as LogAttributes);
    }

    /*
     * The incident's current state follows its timeline, as OneUptime's own
     * write: the permission to create the change is the permission to change
     * the incident's state (StateChangeFollowOn).
     */
    if (!createdItem.endsAt) {
      await IncidentService.updateOneBy({
        query: {
          _id: createdItem.incidentId?.toString(),
        },
        data: {
          currentIncidentStateId: createdItem.incidentStateId,
        },
        props: StateChangeFollowOn.getEventWriteProps(onCreate.createBy.props),
      });
    }

    const incidentState: IncidentState | null =
      await IncidentStateService.findOneBy({
        query: {
          _id: createdItem.incidentStateId.toString()!,
        },
        props: {
          isRoot: true,
        },
        select: {
          _id: true,
          isCreatedState: true,
          color: true,
          name: true,
        },
      });

    await StateChangeLock.giveBackFor(onCreate, {
      projectId: createdItem.projectId?.toString(),
      incidentId: createdItem.incidentId?.toString(),
    } as LogAttributes);

    /*
     * Whether the incident is resolved in this state, and was in the state
     * before it, by the one rule (Common/Utils/ResolvedState): the project's
     * resolved state, or a state placed after it, flagged or not.
     */
    const incidentStates: Array<IncidentState> =
      await IncidentStateService.getAllIncidentStates({
        projectId: createdItem.projectId!,
        props: {
          isRoot: true,
        },
      });

    const isResolved: boolean = ResolvedStateUtil.isResolved({
      list: StateListType.IncidentState,
      states: incidentStates,
      stateId: createdItem.incidentStateId,
    });

    const previousStateWasResolved: boolean = ResolvedStateUtil.isResolved({
      list: StateListType.IncidentState,
      states: incidentStates,
      stateId:
        onCreate.carryForward.statusTimelineBeforeThisStatus?.incidentStateId,
    });

    /*
     * Whether the incident is acknowledged in this state - the project's
     * acknowledged state, a state placed after it, or a resolved one - by
     * the one rule (Common/Utils/AcknowledgedState): what marks the feed
     * line and the SLA as responded.
     */
    const isAcknowledged: boolean = AcknowledgedStateUtil.isAcknowledged({
      list: StateListType.IncidentState,
      states: incidentStates,
      stateId: createdItem.incidentStateId,
    });
    const previousStateWasAcknowledged: boolean =
      AcknowledgedStateUtil.isAcknowledged({
        list: StateListType.IncidentState,
        states: incidentStates,
        stateId:
          onCreate.carryForward.statusTimelineBeforeThisStatus?.incidentStateId,
      });

    /*
     * The project's first incident or alert a person answered (issue
     * #6830): acknowledged by the rule above, on a row a person made - in
     * the Dashboard, Slack, Microsoft Teams, or by answering an on-call page
     * (acknowledgedByUserId). Not a monitor or a workflow moving it.
     */
    if (
      isAcknowledged &&
      (createdItem.createdByUserId || onCreate.createBy.props.userId)
    ) {
      ProjectMilestoneService.reachInBackground({
        projectId: createdItem.projectId,
        milestone: ActivationMilestone.FirstIncidentOrAlertAcknowledged,
      });
    }

    /*
     * This change resolves the incident: it moves the incident's current
     * state - not a row dated before it - from a state that is not resolved,
     * or from none, into one that is. Moving on from one resolved state to
     * another ("Resolved" to "Closed") is no new resolve.
     */
    const resolvesIncident: boolean =
      !createdItem.endsAt && isResolved && !previousStateWasResolved;

    /*
     * The state's name is plain text, placed into the feed item's Markdown
     * (posted to Slack and Teams too) as text (mdText), so it reads as typed.
     */
    const stateName: string = incidentState?.name || "";
    const stateEmoji: string = StateChangeFeedEmoji.get({
      isResolved: isResolved,
      isAcknowledged: isAcknowledged,
      isCreatedState: Boolean(incidentState?.isCreatedState),
    });

    const incidentNumberResult: {
      number: number | null;
      numberWithPrefix: string | null;
    } = await IncidentService.getIncidentNumber({
      incidentId: createdItem.incidentId,
    });
    const incidentNumberDisplay: string =
      this.getIncidentNumberDisplay(incidentNumberResult);

    const projectId: ObjectID = createdItem.projectId!;
    const incidentId: ObjectID = createdItem.incidentId!;

    const incidentLink: string = (
      await IncidentService.getIncidentLinkInDashboard(projectId, incidentId)
    ).toString();

    // The incident's last state archives its channels.
    const isLastIncidentState: boolean = await this.isLastIncidentState({
      projectId: projectId,
      incidentStateId: createdItem.incidentStateId,
    });

    /*
     * What the change posts (StateChangePost): its feed entry, which the
     * project's rules post to Slack, Microsoft Teams and Mattermost, and -
     * for the incident's last state - the message its channels get before
     * they are archived.
     */
    const stateChangePost: StateChangePost = {
      ...this.getStateChangeFeedText({
        stateEmoji: stateEmoji,
        incidentNumberDisplay: incidentNumberDisplay,
        incidentLink: incidentLink,
        stateName: stateName,
        rootCause: createdItem.rootCause,
      }),
      displayColor: incidentState?.color,
      userId: createdItem.createdByUserId || onCreate.createBy.props.userId,
      apiKeyActor: FeedApiKeyActorUtil.fromProps(onCreate.createBy.props),
      postedAt: OneUptimeDate.getCurrentDate(),
      /*
       * Not posted to Slack and Microsoft Teams for the record's first
       * state: the message that announced the record names it already
       * (WorkspaceStateChangePosting). The feed keeps the entry.
       */
      sendWorkspaceNotification: WorkspaceStateChangePosting.postsToWorkspace({
        stateBeforeThis: onCreate.carryForward.statusTimelineBeforeThisStatus,
        stateAfterThis: onCreate.carryForward.statusTimelineAfterThisStatus,
      }),
      /*
       * Resolving it, or reopening it, is an update of its own for the
       * rules that choose their updates: a quiet channel hears of it.
       */
      updateKinds: [
        NotificationRuleUpdates.getStateChangeKind({
          isResolved: isResolved,
          wasResolved: previousStateWasResolved,
        }),
      ],
      archiveMessageInMarkdown: isLastIncidentState
        ? this.getArchiveMessage({
            incidentNumberDisplay: incidentNumberDisplay,
            incidentLink: incidentLink,
          })
        : undefined,
    };

    /*
     * Carry the incident's new state over to its linked alerts, when the
     * project's linked alert switches say so (acknowledge and/or resolve them
     * with the incident; both are on for new projects). Only for the
     * incident's current state - a back-dated row has an endsAt - and after
     * the mutex is released, since it writes alert timelines. Fire-and-forget:
     * it never fails or delays the state change. Once they have moved, the
     * incident's feed says how many did, posted as this change is posted
     * (#12682).
     */
    if (!createdItem.endsAt && createdItem.projectId) {
      IncidentAlertService.cascadeIncidentStateToLinkedAlerts({
        projectId: createdItem.projectId,
        incidentId: createdItem.incidentId,
        incidentStateId: createdItem.incidentStateId,
        stateChangePosting: {
          sendWorkspaceNotification: stateChangePost.sendWorkspaceNotification,
          updateKinds: stateChangePost.updateKinds,
        },
      }).catch((error: Error) => {
        logger.error(
          `Error while carrying the incident state over to linked alerts: ${error}`,
          {
            projectId: createdItem.projectId?.toString(),
            incidentId: createdItem.incidentId?.toString(),
          } as LogAttributes,
        );
      });
    }

    /*
     * Roll up acknowledgement to any open incident episodes containing this
     * incident (#13511): once every incident in an episode is acknowledged (or
     * resolved), acknowledge the episode immediately so its on-call policy
     * stops paging. Fire-and-forget: never blocks or fails the state change.
     */
    if (
      !createdItem.endsAt &&
      isAcknowledged &&
      !previousStateWasAcknowledged &&
      createdItem.rootCause !== STATE_CHANGED_BY_EPISODE
    ) {
      EpisodeAutoAcknowledge.acknowledgeIncidentEpisodesIfAllIncidentsAcknowledged(
        {
          projectId: projectId,
          incidentIds: [incidentId],
        },
      ).catch((error: Error) => {
        logger.error(
          `Auto-acknowledging incident episodes after incident acknowledged failed: ${error}`,
          {
            projectId: projectId.toString(),
            incidentId: incidentId.toString(),
          } as LogAttributes,
        );
      });
    }

    /*
     * Made while a monitor's result is evaluated, the monitor's evaluation
     * lock is still held: what the change posts waits in the incident's
     * line for its follow-up job (RecordStateChangeFollowUp), so the
     * monitor's next result need not wait for Slack or Teams (#12321). So
     * does a change made elsewhere while that line has some waiting, to
     * stay in order behind them. Otherwise - or when Valkey or the queue
     * cannot take it - it is posted here, as it always was.
     */
    const isPostQueued: boolean = createdItem.id
      ? await RecordStateChangeFollowUp.queue({
          recordType: CreatedRecordType.Incident,
          recordId: incidentId,
          projectId: projectId,
          stateChangeId: createdItem.id,
          startsAt: createdItem.startsAt,
          postsToWorkspace: stateChangePost.sendWorkspaceNotification,
          post: StateChangePostJSON.toJSON(stateChangePost),
        })
      : false;

    if (!isPostQueued) {
      await IncidentFeedService.createIncidentFeedItem(
        this.getStateChangeFeedItem({
          incidentId: incidentId,
          projectId: projectId,
          post: stateChangePost,
          isPostedLater: false,
        }),
      );
    }

    if (
      !createdItem.endsAt &&
      onCreate.carryForward.statusTimelineBeforeThisStatus &&
      createdItem.projectId &&
      createdItem.incidentId
    ) {
      WorkspaceRecordAnnouncementCard.refreshInBackground({
        projectId: createdItem.projectId,
        recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
        recordId: createdItem.incidentId,
        stateName: stateName,
        stateEmoji: stateEmoji,
        isAcknowledged: isAcknowledged,
        isResolved: isResolved,
      });

      // And what its channels' topic says (WorkspaceChannelTopic, #13788).
      WorkspaceChannelTopic.refreshInBackground({
        recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
        recordId: createdItem.incidentId,
      });

      /*
       * The people following the request a form submission declared this
       * incident from are emailed its new state (FormFollowUp), for the
       * same move of its current state - never its first state.
       */
      FormFollowUp.tellOfStateChangeInBackground({
        recordType: FormTargetType.Incident,
        recordId: createdItem.incidentId,
        projectId: createdItem.projectId,
        stateId: createdItem.incidentStateId,
      });

      /*
       * A workspace rule conditioned on a later state (for example,
       * Acknowledged) may now match: start its video call while the incident
       * is still open. Existing calls are deduplicated by VideoCallRuleExecutor.
       */
      this.startVideoCallsOnStateTransition({
        createdItem: createdItem,
        hasPreviousStatusTimeline: true,
        isResolved: isResolved,
      });
    }

    // Auto-assign Incident Commander if not already assigned
    const stateChangeUserId: ObjectID | undefined =
      createdItem.createdByUserId || onCreate.createBy.props.userId;

    if (stateChangeUserId) {
      this.autoAssignIncidentCommander({
        incidentId: createdItem.incidentId!,
        projectId: createdItem.projectId!,
        userId: stateChangeUserId,
        stateName: stateName,
      }).catch((error: Error) => {
        logger.error(`Error while auto-assigning incident commander:`, {
          projectId: createdItem.projectId?.toString(),
          incidentId: createdItem.incidentId?.toString(),
        } as LogAttributes);
        logger.error(error, {
          projectId: createdItem.projectId?.toString(),
          incidentId: createdItem.incidentId?.toString(),
        } as LogAttributes);
      });
    }

    /*
     * The root cause that came with the change (#7765): the incident's own
     * now, written as the person who changed the state, so the incident's
     * feed says who changed its root cause, as for any edit of it - before
     * the resolve below grades the investigation against it. Never fails
     * the change, which is saved (StateChangeRootCause.save).
     */
    const writtenRootCause: string | undefined =
      onCreate.carryForward.writtenRootCause;
    const isRootCauseWritten: boolean = writtenRootCause
      ? await StateChangeRootCause.save({
          write: (): Promise<unknown> => {
            return IncidentService.updateOneById({
              id: createdItem.incidentId!,
              data: {
                rootCause: writtenRootCause,
              },
              props: onCreate.createBy.props,
            });
          },
          logAttributes: {
            projectId: createdItem.projectId?.toString(),
            incidentId: createdItem.incidentId?.toString(),
          } as LogAttributes,
        })
      : false;

    if (resolvesIncident) {
      const incident: Incident | null = await IncidentService.findOneBy({
        query: {
          _id: createdItem.incidentId.toString(),
        },
        select: {
          _id: true,
          projectId: true,
          monitors: {
            _id: true,
          },
          holdsMonitors: true,
        },
        props: {
          isRoot: true,
        },
      });

      /*
       * Resolving gives back the monitors the incident holds
       * (Incident.holdsMonitors): their monitoring resumes and their status
       * returns to operational, and from then on it holds nothing. An
       * incident that holds nothing - declared already resolved, or resolved
       * once already and reopened since - gives nothing back, so a status a
       * monitor holds for another reason stays. One from before this was
       * recorded gives its monitors back, as it always did.
       */
      if (incident && incident.holdsMonitors !== false) {
        await IncidentService.markMonitorsActiveForMonitoring(
          incident.projectId!,
          incident.monitors || [],
          createdItem.startsAt || undefined,
        );

        await IncidentService.recordHoldsMonitors({
          incidentId: createdItem.incidentId,
          holdsMonitors: false,
        });
      }

      /*
       * AI: auto-draft a postmortem now that the incident is resolved
       * (gated per project; never overwrites an existing postmortem).
       */
      AIIncidentPostmortemRunner.draftPostmortemOnResolve({
        incidentId: createdItem.incidentId!,
        projectId: createdItem.projectId!,
      }).catch((error: Error) => {
        logger.error(`AI auto-postmortem failed on resolve:`, {
          projectId: createdItem.projectId?.toString(),
          incidentId: createdItem.incidentId?.toString(),
        } as LogAttributes);
        logger.error(error, {
          projectId: createdItem.projectId?.toString(),
          incidentId: createdItem.incidentId?.toString(),
        } as LogAttributes);
      });

      /*
       * AI measurement layer: grade the completed investigation (if
       * any) against the root cause people wrote - the one written with
       * this resolve, or the one a person-declared incident holds.
       * Fire-and-forget like the postmortem draft above — must never block
       * or fail the resolve.
       */
      InvestigationGrader.gradeInvestigationOnResolve({
        incidentId: createdItem.incidentId!,
        projectId: createdItem.projectId!,
        writtenRootCause: isRootCauseWritten ? writtenRootCause : undefined,
      }).catch((error: Error) => {
        logger.error(`AI investigation grading failed on resolve:`, {
          projectId: createdItem.projectId?.toString(),
          incidentId: createdItem.incidentId?.toString(),
        } as LogAttributes);
        logger.error(error, {
          projectId: createdItem.projectId?.toString(),
          incidentId: createdItem.incidentId?.toString(),
        } as LogAttributes);
      });
    }

    /*
     * The note that came with the change, which onBeforeCreate built and
     * made sure may be posted: posted now, after the change, on the incident
     * and at the time the change was saved with, as the person who changed
     * the state.
     */
    if (onCreate.carryForward.publicNoteToPost) {
      const incidentPublicNote: IncidentPublicNote =
        onCreate.carryForward.publicNoteToPost;
      incidentPublicNote.postedAt = createdItem.startsAt!;
      incidentPublicNote.createdAt = createdItem.startsAt!;
      incidentPublicNote.projectId = createdItem.projectId!;

      await IncidentPublicNoteService.create({
        data: incidentPublicNote,
        props: onCreate.createBy.props,
      });
    }

    // And the private note, the same way (StateChangeNote).
    await StateChangeNote.postPrivateNotes({
      notes: onCreate.carryForward.privateNotesToPost,
      noteService: IncidentInternalNoteService,
      savedStateChange: createdItem,
      props: onCreate.createBy.props,
    });

    /*
     * A new timeline row moves every anchor that resolves against it, so the
     * metrics and the derived measurements have to be worked out again -
     * here for an incident's first row, and by the neighbour's update above
     * for every other (movedANeighbour). Fire-and-forget: the state change
     * itself is the user-visible write and must not fail because a derived
     * number could not be recalculated.
     */
    if (!movedANeighbour) {
      IncidentService.refreshIncidentMetrics({
        incidentId: createdItem.incidentId,
      }).catch((error: Error) => {
        logger.error(`Error while refreshing incident metrics:`, {
          projectId: createdItem.projectId?.toString(),
          incidentId: createdItem.incidentId?.toString(),
        } as LogAttributes);
        logger.error(error, {
          projectId: createdItem.projectId?.toString(),
          incidentId: createdItem.incidentId?.toString(),
        } as LogAttributes);
      });

      IncidentMeasurementValueService.recomputeForIncident({
        incidentId: createdItem.incidentId!,
      }).catch((error: Error) => {
        logger.error(`Error while recomputing incident measurements:`, {
          incidentId: createdItem.incidentId?.toString(),
        } as LogAttributes);
        logger.error(error);
      });
    }

    /*
     * An on-call policy that pages again when an acknowledged incident is
     * not resolved in time: its clock starts at a new acknowledgement and
     * stops at a resolve (OnCallAcknowledgementTimeout). The incident's
     * current state only - a back-dated row changes neither. Never throws.
     */
    if (!createdItem.endsAt) {
      await OnCallAcknowledgementTimeout.onRecordStateChanged({
        kind: "incident",
        recordId: createdItem.incidentId,
        projectId: createdItem.projectId!,
        stateId: createdItem.incidentStateId,
        previousStateId:
          onCreate.carryForward.statusTimelineBeforeThisStatus?.incidentStateId,
        /*
         * Who changed it: a person paged about the incident by a page a
         * person asked for who acknowledges it answers their page
         * (OnCallPersonPageAnswer).
         */
        changedByUserId:
          createdItem.createdByUserId || onCreate.createBy.props.userId,
      });
    }

    // Track SLA response/resolution times
    this.trackSlaStateChange({
      incidentId: createdItem.incidentId,
      projectId: createdItem.projectId!,
      isAcknowledged: isAcknowledged,
      isResolved: isResolved,
      stateChangedAt: createdItem.startsAt || OneUptimeDate.getCurrentDate(),
      previousStateWasResolved: previousStateWasResolved,
    }).catch((error: Error) => {
      logger.error(`Error while tracking SLA state change:`, {
        projectId: createdItem.projectId?.toString(),
        incidentId: createdItem.incidentId?.toString(),
      } as LogAttributes);
      logger.error(error, {
        projectId: createdItem.projectId?.toString(),
        incidentId: createdItem.incidentId?.toString(),
      } as LogAttributes);
    });

    /*
     * The incident's last state archives its channels, once the change was
     * posted in them: here, or by the incident's follow-up job right after
     * it posts the change, when the post waits in its line
     * (postWaitingStateChange).
     */
    if (stateChangePost.archiveMessageInMarkdown && !isPostQueued) {
      void this.archiveChannels({
        projectId: projectId,
        incidentId: incidentId,
        messageInMarkdown: stateChangePost.archiveMessageInMarkdown,
      });
    }

    return createdItem;
  }

  /*
   * Posts a state change that waited in its incident's line
   * (RecordStateChangeFollowUp, #12321) as it would have been posted where
   * it was made: its feed entry, filed when the change was made, then - for
   * the incident's last state - the message its channels get, and their
   * archive. The incident's follow-up job calls it, one state change at a
   * time, earliest first.
   */
  @CaptureSpan()
  public async postWaitingStateChange(data: {
    incidentId: ObjectID;
    projectId: ObjectID;
    post: JSONObject;
  }): Promise<void> {
    const post: StateChangePost | null = StateChangePostJSON.fromJSON(
      data.post,
    );

    if (!post) {
      logger.error(
        `Incident ${data.incidentId.toString()}: a state change waiting to be posted does not say what to post, so it is not posted.`,
        {
          projectId: data.projectId.toString(),
          incidentId: data.incidentId.toString(),
        } as LogAttributes,
      );
      return;
    }

    await IncidentFeedService.createIncidentFeedItem(
      this.getStateChangeFeedItem({
        incidentId: data.incidentId,
        projectId: data.projectId,
        post: post,
        isPostedLater: true,
      }),
    );

    if (post.archiveMessageInMarkdown) {
      await this.archiveChannels({
        projectId: data.projectId,
        incidentId: data.incidentId,
        messageInMarkdown: post.archiveMessageInMarkdown,
      });
    }
  }

  /*
   * The feed entry a state change posts. Posted later by the incident's
   * follow-up job, it is filed when the change was made.
   */
  private getStateChangeFeedItem(data: {
    incidentId: ObjectID;
    projectId: ObjectID;
    post: StateChangePost;
    isPostedLater: boolean;
  }): Parameters<typeof IncidentFeedService.createIncidentFeedItem>[0] {
    return {
      incidentId: data.incidentId,
      projectId: data.projectId,
      incidentFeedEventType: IncidentFeedEventType.IncidentStateChanged,
      displayColor: data.post.displayColor,
      feedInfoInMarkdown: data.post.feedInfoInMarkdown,
      moreInformationInMarkdown: data.post.moreInformationInMarkdown,
      userId: data.post.userId,
      apiKeyActor: data.post.apiKeyActor,
      ...(data.isPostedLater ? { postedAt: data.post.postedAt } : {}),
      workspaceNotification: {
        sendWorkspaceNotification: data.post.sendWorkspaceNotification,
        leadWithAuthor: true,
        updateKinds: data.post.updateKinds,
      },
    };
  }

  /*
   * How a state change names its incident: its number with the project's
   * prefix, or "#" and its number.
   */
  public getIncidentNumberDisplay(incidentNumber: {
    number: number | null;
    numberWithPrefix: string | null;
  }): string {
    return incidentNumber.numberWithPrefix || "#" + incidentNumber.number;
  }

  /*
   * A state change's feed entry, as the incident's feed shows it and Slack
   * and Microsoft Teams are posted it: the incident moved into its new
   * state, and why. The one wording for an incident moved on its own
   * (onCreateSuccess) and for incidents moved together
   * (IncidentStatesChange, #12683).
   */
  public getStateChangeFeedText(data: {
    stateEmoji: string;
    incidentNumberDisplay: string;
    incidentLink: string;
    stateName: string;
    rootCause: string | undefined;
  }): {
    feedInfoInMarkdown: string;
    moreInformationInMarkdown: string | undefined;
  } {
    return {
      feedInfoInMarkdown:
        mdText`${data.stateEmoji} Changed **[Incident ${data.incidentNumberDisplay}](${data.incidentLink}) State** to **${data.stateName}**`.toString(),
      /*
       * The cause, when one was given. Without one the entry has no details:
       * a "Cause:" with nothing after it opened an empty box in the feed.
       */
      moreInformationInMarkdown: data.rootCause
        ? mdText`**Cause:**
${FeedMarkdown.asMarkdown(data.rootCause)}`.toString()
        : undefined,
    };
  }

  // What the incident's own channels are told at its last state, before they are archived.
  public getArchiveMessage(data: {
    incidentNumberDisplay: string;
    incidentLink: string;
  }): string {
    return mdText`**[Incident ${data.incidentNumberDisplay}](${data.incidentLink})** is resolved. Archiving channel.`.toString();
  }

  /*
   * ROWS OF MANY INCIDENTS' TIMELINES, WRITTEN AT ONCE BY ONEUPTIME
   * (IncidentStatesChange, #12683): one INSERT for every few hundred, and
   * each row's On Create workflow event, as a create of one posts it. Their
   * hooks do not run - IncidentStatesChange does for the whole set what
   * they would do for each, under each incident's own lock - so nothing
   * else may call this.
   */
  @CaptureSpan()
  public async createRowsOfStatesChange(
    rows: Array<IncidentStateTimeline>,
  ): Promise<Array<IncidentStateTimeline>> {
    const created: Array<IncidentStateTimeline> = await this.createMany({
      items: rows,
      props: {
        isRoot: true,
      },
    });

    if (this.getModel().enableWorkflowOn?.create) {
      const written: Array<{ id: ObjectID; projectId: ObjectID }> = [];

      for (const row of created) {
        if (row.id && row.projectId) {
          written.push({ id: row.id, projectId: row.projectId });
        }
      }

      // Whether a workflow listens, asked once for them all.
      const events: Map<string, WorkflowEventOfRow> =
        await this.getWorkflowEventsOfRows({
          rows: written,
          triggerType: "on-create",
        });

      for (const row of written) {
        await this.triggerWorkflowAfterWrite({
          id: row.id,
          projectId: row.projectId,
          triggerType: "on-create",
          event: events.get(row.id.toString().toLowerCase()),
        });
      }
    }

    return created;
  }

  /*
   * Archives the incident's channels, posting `messageInMarkdown` in them
   * first. Never throws: a failure is logged.
   */
  private async archiveChannels(data: {
    projectId: ObjectID;
    incidentId: ObjectID;
    messageInMarkdown: string;
  }): Promise<void> {
    try {
      await WorkspaceNotificationRuleService.archiveWorkspaceChannels({
        projectId: data.projectId,
        notificationFor: {
          incidentId: data.incidentId,
        },
        sendMessageBeforeArchiving: {
          _type: "WorkspacePayloadMarkdown",
          text: data.messageInMarkdown,
        },
      });
    } catch (error) {
      logger.error(`Error while archiving workspace channels:`, {
        projectId: data.projectId.toString(),
        incidentId: data.incidentId.toString(),
      } as LogAttributes);
      logger.error(
        error as Error,
        {
          projectId: data.projectId.toString(),
          incidentId: data.incidentId.toString(),
        } as LogAttributes,
      );
    }
  }

  /*
   * A change refused or failed once onBeforeCreate took the incident's lock -
   * by a check DatabaseService.create runs after the hook, at the INSERT,
   * or in onCreateSuccess before it gave the lock back - gives it back
   * here (StateChangeLock). Left held, every later change to the incident
   * would wait out the lock and then go ahead without it.
   */
  @CaptureSpan()
  protected override async onCreateError(
    error: Exception,
    onCreate?: OnCreate<IncidentStateTimeline> | undefined,
  ): Promise<Exception> {
    await StateChangeLock.giveBackFor(onCreate, {
      projectId: onCreate?.createBy.data.projectId?.toString(),
      incidentId: onCreate?.createBy.data.incidentId?.toString(),
    } as LogAttributes);

    return error;
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<IncidentStateTimeline>,
  ): Promise<OnUpdate<IncidentStateTimeline>> {
    await super.onBeforeUpdate(updateBy);

    /*
     * Retry - a user's Pending - over a state change notification that is
     * being sent would let a second run send it alongside, or be overwritten
     * when the send settles (SubscriberNotificationResendAccess).
     */
    await SubscriberNotificationResendAccess.assertNotQueuedWhileBeingSent({
      modelType: IncidentStateTimeline,
      service: this,
      updateBy: updateBy,
      statusColumns: ["subscriberNotificationStatus"],
    });

    const incidentIds: Array<ObjectID> =
      await this.getIncidentIdsForTimelineQuery(updateBy);

    return {
      updateBy,
      carryForward: incidentIds,
    };
  }

  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<IncidentStateTimeline>,
    updatedItemIds: ObjectID[],
  ): Promise<OnUpdate<IncidentStateTimeline>> {
    const incidentIds: Array<ObjectID> = [
      ...(Array.isArray(onUpdate.carryForward)
        ? (onUpdate.carryForward as Array<ObjectID>)
        : []),
    ];

    if (updatedItemIds.length > 0) {
      const updatedTimelines: Array<IncidentStateTimeline> = await this.findBy({
        query: {
          _id: QueryHelper.any(updatedItemIds),
        },
        select: {
          incidentId: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
          ignoreHooks: true,
        },
      });

      incidentIds.push(...this.getIncidentIdsFromTimelines(updatedTimelines));
    }

    this.refreshIncidentMetricsForIncidentIds(incidentIds);
    this.recomputeMeasurementsForIncidentIds(incidentIds);

    return onUpdate;
  }

  private async getIncidentIdsForTimelineQuery(
    updateBy: UpdateBy<IncidentStateTimeline>,
  ): Promise<Array<ObjectID>> {
    const timelines: Array<IncidentStateTimeline> =
      await this.findRowsAndHoldUpdateToThem(updateBy, {
        incidentId: true,
      });

    return this.getIncidentIdsFromTimelines(timelines);
  }

  private getIncidentIdsFromTimelines(
    timelines: Array<IncidentStateTimeline>,
  ): Array<ObjectID> {
    const incidentIds: Map<string, ObjectID> = new Map<string, ObjectID>();

    for (const timeline of timelines) {
      if (timeline.incidentId) {
        incidentIds.set(timeline.incidentId.toString(), timeline.incidentId);
      }
    }

    return Array.from(incidentIds.values());
  }

  /*
   * Recomputes measurements for each affected entity exactly once. The
   * caller may hand the same id in twice -- an update can match the same
   * row before and after -- and a recompute is a whole-entity operation.
   */
  private recomputeMeasurementsForIncidentIds(ids: Array<ObjectID>): void {
    const uniqueIds: Map<string, ObjectID> = new Map<string, ObjectID>();

    for (const id of ids) {
      uniqueIds.set(id.toString(), id);
    }

    for (const id of uniqueIds.values()) {
      IncidentMeasurementValueService.recomputeForIncident({
        incidentId: id,
      }).catch((error: Error) => {
        logger.error(`Error while recomputing incident measurements:`, {
          incidentId: id.toString(),
        } as LogAttributes);
        logger.error(error);
      });
    }
  }

  /*
   * Refreshes the metrics of each affected incident once. Its measurements
   * are recomputed beside it, by recomputeMeasurementsForIncidentIds - this
   * used to recompute them as well, so every update recomputed them twice.
   */
  private refreshIncidentMetricsForIncidentIds(
    incidentIds: Array<ObjectID>,
  ): void {
    const uniqueIncidentIds: Map<string, ObjectID> = new Map<
      string,
      ObjectID
    >();

    for (const incidentId of incidentIds) {
      uniqueIncidentIds.set(incidentId.toString(), incidentId);
    }

    for (const incidentId of uniqueIncidentIds.values()) {
      IncidentService.refreshIncidentMetrics({
        incidentId: incidentId,
      }).catch((error: Error) => {
        logger.error(`Error while refreshing incident metrics:`, {
          incidentId: incidentId.toString(),
        } as LogAttributes);
        logger.error(error, {
          incidentId: incidentId.toString(),
        } as LogAttributes);
      });
    }
  }

  private async isLastIncidentState(data: {
    projectId: ObjectID;
    incidentStateId: ObjectID;
  }): Promise<boolean> {
    // find all the states for this project and sort it by order. Then, check if this is the last state.
    const incidentStates: IncidentState[] = await IncidentStateService.findBy({
      query: {
        projectId: data.projectId,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      sort: {
        order: SortOrder.Ascending,
      },
      props: {
        isRoot: true,
      },
    });

    const incidentState: IncidentState | null =
      incidentStates.find((incidentState: IncidentState) => {
        return incidentState.id?.toString() === data.incidentStateId.toString();
      }) || null;

    if (!incidentState) {
      throw new BadDataException("Incident state not found.");
    }

    const lastIncidentState: IncidentState | undefined =
      incidentStates[incidentStates.length - 1];

    if (lastIncidentState && lastIncidentState.id) {
      return lastIncidentState.id.toString() === incidentState.id?.toString();
    }

    return false;
  }

  @CaptureSpan()
  private async autoAssignIncidentCommander(data: {
    incidentId: ObjectID;
    projectId: ObjectID;
    userId: ObjectID;
    // The state they changed it to, which the feed entry names.
    stateName: string;
  }): Promise<void> {
    // Find the primary role (Incident Commander) for this project
    const primaryRole: IncidentRole | null =
      await IncidentRoleService.findOneBy({
        query: {
          projectId: data.projectId,
          isPrimaryRole: true,
        },
        select: {
          _id: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (!primaryRole || !primaryRole.id) {
      // No primary role found for this project
      return;
    }

    // Check if there's already an Incident Commander assigned to this incident
    const existingCommander: IncidentMember | null =
      await IncidentMemberService.findOneBy({
        query: {
          incidentId: data.incidentId,
          incidentRoleId: primaryRole.id,
        },
        select: {
          _id: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (existingCommander) {
      // Already has an Incident Commander, don't assign another one
      return;
    }

    /*
     * Somebody who holds a role on the incident already keeps it, and is
     * not made its commander too: a Scribe who resolves it stays its Scribe.
     * Except a role an on-call policy gave them when it paged them about it
     * (OnCallPolicyIncidentRole): being paged is not taking a part, so the
     * Responder their page made them who acknowledges first takes command,
     * as anybody who acknowledges first does.
     */
    const existingMemberships: Array<IncidentMember> =
      await IncidentMemberService.findBy({
        query: {
          incidentId: data.incidentId,
          userId: data.userId,
        },
        select: {
          _id: true,
          incidentRoleId: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });

    if (existingMemberships.length > 0) {
      const roleIdsGivenByPages: Set<string> =
        await OnCallPolicyIncidentRole.getRoleIdsGivenByPages({
          projectId: data.projectId,
          incidentId: data.incidentId,
          userId: data.userId,
        });

      const holdsRoleOfTheirOwn: boolean = existingMemberships.some(
        (membership: IncidentMember): boolean => {
          return !roleIdsGivenByPages.has(
            membership.incidentRoleId?.toString().toLowerCase() || "",
          );
        },
      );

      if (holdsRoleOfTheirOwn) {
        return;
      }
    }

    /*
     * Whoever changed the state is not necessarily a member: a master admin,
     * or someone acting on a link or session from before they left the
     * project. Only a member can be the commander.
     */
    if (
      !(await TeamMemberService.isUserMemberOfProject({
        projectId: data.projectId,
        userId: data.userId,
      }))
    ) {
      return;
    }

    // Assign the user as Incident Commander
    const incidentMember: IncidentMember = new IncidentMember();
    incidentMember.incidentId = data.incidentId;
    incidentMember.projectId = data.projectId;
    incidentMember.userId = data.userId;
    incidentMember.incidentRoleId = primaryRole.id;

    /*
     * OneUptime gives the role, not the person: the entry says why - "Deane
     * Looi became the Incident Commander of Incident INC-18 when they
     * changed its state to Acknowledged" - and has no author
     * (IncidentRoleFeedText).
     */
    await IncidentMemberService.create({
      data: incidentMember,
      miscDataProps: IncidentRoleFeedText.toMiscDataProps({
        kind: "stateChange",
        stateName: data.stateName,
      }),
      props: {
        isRoot: true,
      },
    });

    logger.debug(
      `Auto-assigned user ${data.userId.toString()} as Incident Commander for incident ${data.incidentId.toString()}`,
      {
        projectId: data.projectId?.toString(),
        incidentId: data.incidentId?.toString(),
      } as LogAttributes,
    );
  }

  /*
   * The incident's SLA as a move of its state leaves it: responded,
   * resolved, or a new one for a reopen. For a change made here
   * (onCreateSuccess), and for the incidents an episode moves together
   * (IncidentStatesChange). What fails is logged, and thrown to the caller.
   */
  @CaptureSpan()
  public async trackSlaStateChange(data: {
    incidentId: ObjectID;
    projectId: ObjectID;
    // The new state counts as acknowledged (Common/Utils/AcknowledgedState).
    isAcknowledged: boolean;
    isResolved: boolean;
    stateChangedAt: Date;
    previousStateWasResolved: boolean;
  }): Promise<void> {
    try {
      /*
       * Reopened: from a resolved state into one that is not (the one rule,
       * Common/Utils/ResolvedState). A state placed after Resolved is no
       * reopen.
       */
      if (data.previousStateWasResolved && !data.isResolved) {
        // Incident is being reopened - create a new SLA record
        const incident: Incident | null = await IncidentService.findOneById({
          id: data.incidentId,
          select: {
            declaredAt: true,
          },
          props: {
            isRoot: true,
          },
        });

        if (incident && incident.declaredAt) {
          // Create a new SLA record starting from the reopen time
          await IncidentSlaService.createSlaForIncident({
            incidentId: data.incidentId,
            projectId: data.projectId,
            declaredAt: data.stateChangedAt, // Use reopen time as SLA start time
          });

          logger.info(
            `Created new SLA record for reopened incident ${data.incidentId}`,
            {
              projectId: data.projectId?.toString(),
              incidentId: data.incidentId?.toString(),
            } as LogAttributes,
          );
        }

        return;
      }

      /*
       * Responded: the incident is acknowledged in its new state - the
       * acknowledged state, a state placed after it ("Investigating") or a
       * resolved one. Only an SLA not marked responded yet takes the time,
       * so moving on through such states keeps the first.
       */
      if (data.isAcknowledged) {
        await IncidentSlaService.markResponded({
          incidentId: data.incidentId,
          respondedAt: data.stateChangedAt,
        });
      }

      /*
       * Track the resolve: the move into a resolved state. Moving on from
       * one resolved state to another closes nothing more.
       */
      if (data.isResolved && !data.previousStateWasResolved) {
        await IncidentSlaService.markResolved({
          incidentId: data.incidentId,
          resolvedAt: data.stateChangedAt,
        });
      }
    } catch (error) {
      logger.error(`Error in trackSlaStateChange: ${error}`, {
        projectId: data.projectId?.toString(),
        incidentId: data.incidentId?.toString(),
      } as LogAttributes);
      throw error;
    }
  }

  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<IncidentStateTimeline>,
  ): Promise<OnDelete<IncidentStateTimeline>> {
    /*
     * OneUptime's own deletes of entries - a retention purge, a cleanup -
     * move no neighbour unless they name one entry by its id.
     */
    if (deleteBy.props.isRoot && !Service.getOneRowIdNamedBy(deleteBy.query)) {
      return { deleteBy, carryForward: null };
    }

    /*
     * The one entry the delete removes, and the delete held to it: its
     * neighbours close the gap it leaves. A delete of several entries - a
     * workflow's delete of many, say - has no one gap to close: it is left
     * as it is, and moves no neighbour.
     */
    const toBeDeleted: {
      row: IncidentStateTimeline | null;
      deletesMore: boolean;
    } = await this.findOneRowAndHoldDeleteToIt(deleteBy, {
      incidentId: true,
      startsAt: true,
      endsAt: true,
    });

    if (toBeDeleted.deletesMore) {
      return { deleteBy, carryForward: null };
    }

    if (toBeDeleted.row) {
      const incidentStateTimelineToBeDeleted: IncidentStateTimeline | null =
        toBeDeleted.row;

      const incidentId: ObjectID | undefined =
        incidentStateTimelineToBeDeleted?.incidentId;

      if (incidentId) {
        const incidentStateTimeline: PositiveNumber = await this.countBy({
          query: {
            incidentId: incidentId,
          },
          props: {
            isRoot: true,
          },
        });

        if (!incidentStateTimelineToBeDeleted) {
          throw new BadDataException("Incident state timeline not found.");
        }

        if (incidentStateTimeline.isOne()) {
          throw new BadDataException(
            ONLY_STATE_DELETE_MESSAGES[StateTimelineRecord.Incident],
          );
        }

        /*
         * There are three cases.
         * 1. This is the first state.
         * 2. This is the last state.
         * 3. This is in the middle.
         */

        const stateBeforeThis: IncidentStateTimeline | null =
          await this.findOneBy({
            query: {
              _id: QueryHelper.notEquals(
                incidentStateTimelineToBeDeleted.id!.toString(),
              ),
              incidentId: incidentId,
              startsAt: QueryHelper.lessThanEqualTo(
                incidentStateTimelineToBeDeleted.startsAt!,
              ),
            },
            sort: {
              startsAt: SortOrder.Descending,
            },
            props: {
              isRoot: true,
            },
            select: {
              incidentStateId: true,
              startsAt: true,
              endsAt: true,
            },
          });

        const stateAfterThis: IncidentStateTimeline | null =
          await this.findOneBy({
            query: {
              incidentId: incidentId,
              startsAt: QueryHelper.greaterThan(
                incidentStateTimelineToBeDeleted.startsAt!,
              ),
            },
            sort: {
              startsAt: SortOrder.Ascending,
            },
            props: {
              isRoot: true,
            },
            select: {
              incidentStateId: true,
              startsAt: true,
              endsAt: true,
            },
          });

        if (!stateBeforeThis) {
          // This is the first state, no need to update previous state.
          logger.debug("This is the first state.", {
            incidentId: incidentId?.toString(),
          } as LogAttributes);
        } else if (!stateAfterThis) {
          /*
           * This is the last state.
           * Update the previous state to end at the end of this state.
           */
          await this.updateOneById({
            id: stateBeforeThis.id!,
            data: {
              endsAt: incidentStateTimelineToBeDeleted.endsAt!,
            },
            props: {
              isRoot: true,
              /*
               * Its own hooks would work out the incident's metrics and
               * measurements now, with the entry still there: the delete
               * works them out once it is gone (onDeleteSuccess).
               */
              ignoreHooks: true,
            },
          });
          logger.debug("This is the last state.", {
            incidentId: incidentId?.toString(),
          } as LogAttributes);
        } else {
          /*
           * This state is in the middle.
           * Update the previous state to end at the start of the next state.
           */
          await this.updateOneById({
            id: stateBeforeThis.id!,
            data: {
              endsAt: stateAfterThis.startsAt!,
            },
            props: {
              isRoot: true,
              // Worked out once the entry is gone, as above.
              ignoreHooks: true,
            },
          });

          /*
           * The state after it keeps its start: it is when that state really
           * began. Moving it back to this one's start as well made the two
           * cover this state's time twice (StateTimelineRowDelete).
           */
          logger.debug("This state is in the middle.", {
            incidentId: incidentId?.toString(),
          } as LogAttributes);
        }
      }

      return { deleteBy, carryForward: incidentId };
    }

    return { deleteBy, carryForward: null };
  }

  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<IncidentStateTimeline>,
    _itemIdsBeforeDelete: ObjectID[],
  ): Promise<OnDelete<IncidentStateTimeline>> {
    if (onDelete.carryForward) {
      // this is incidentId.
      const incidentId: ObjectID = onDelete.carryForward as ObjectID;

      // get last status of this incident.
      const incidentStateTimeline: IncidentStateTimeline | null =
        await this.findOneBy({
          query: {
            incidentId: incidentId,
          },
          sort: {
            startsAt: SortOrder.Descending,
          },
          props: {
            isRoot: true,
          },
          select: {
            _id: true,
            incidentStateId: true,
          },
        });

      if (incidentStateTimeline && incidentStateTimeline.incidentStateId) {
        await IncidentService.updateOneBy({
          query: {
            _id: incidentId.toString(),
          },
          data: {
            currentIncidentStateId: incidentStateTimeline.incidentStateId,
          },
          props: {
            isRoot: true,
          },
        });
      }

      IncidentService.refreshIncidentMetrics({
        incidentId: incidentId,
      }).catch((error: Error) => {
        logger.error(`Error while refreshing incident metrics:`, {
          incidentId: incidentId?.toString(),
        } as LogAttributes);
        logger.error(error, {
          incidentId: incidentId?.toString(),
        } as LogAttributes);
      });

      /*
       * A deleted entry removes the point some measurement anchors resolved
       * to - time to acknowledge, time to resolve. Worked out once, from
       * what is left: the neighbour that closed the gap was moved without
       * its hooks (onBeforeDelete), and deleting the first entry moves none.
       */
      this.recomputeMeasurementsForIncidentIds([incidentId]);
    }

    return onDelete;
  }

  public startVideoCallsOnStateTransition(data: {
    createdItem: IncidentStateTimeline;
    hasPreviousStatusTimeline: boolean;
    isResolved: boolean;
  }): void {
    if (
      data.createdItem.endsAt ||
      !data.hasPreviousStatusTimeline ||
      data.isResolved ||
      !data.createdItem.projectId ||
      !data.createdItem.incidentId
    ) {
      return;
    }

    VideoCallRuleExecutor.startCallsForIncident({
      projectId: data.createdItem.projectId,
      incidentId: data.createdItem.incidentId,
    }).catch((videoCallError: unknown) => {
      logger.error(
        `Starting video calls failed in IncidentStateTimelineService.onCreateSuccess: ${videoCallError}`,
        {
          projectId: data.createdItem.projectId?.toString(),
          incidentId: data.createdItem.incidentId?.toString(),
        } as LogAttributes,
      );
    });
  }
}

export default new Service();
