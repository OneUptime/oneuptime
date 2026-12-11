import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import { OnCreate, OnDelete, OnFind, OnUpdate } from "../Types/Database/Hooks";
import UpdateBy from "../Types/Database/UpdateBy";
import QueryHelper from "../Types/Database/QueryHelper";
import ProjectReferencesService from "./ProjectReferencesService";
import IncidentStateService from "./IncidentStateService";
import UserService from "./UserService";
import CreatedByUser from "../Utils/Database/CreatedByUser";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../Types/Date";
import BadDataException from "../../Types/Exception/BadDataException";
import {
  ONLY_STATE_DELETE_MESSAGES,
  StateTimelineRecord,
} from "../../Utils/StateTimeline/StateTimelineRowDelete";
import ObjectID from "../../Types/ObjectID";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import PositiveNumber from "../../Types/PositiveNumber";
import IncidentState from "../../Models/DatabaseModels/IncidentState";
import IncidentEpisode from "../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeStateTimeline from "../../Models/DatabaseModels/IncidentEpisodeStateTimeline";
import { IsBillingEnabled } from "../EnvironmentConfig";
import StateTimelineRowsKept from "../Utils/Database/StateTimelineRowsKept";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import SubscriberNotificationResendAccess from "../Utils/StatusPage/SubscriberNotificationResendAccess";
import logger, { LogAttributes } from "../Utils/Logger";
import IncidentEpisodeFeedService from "./IncidentEpisodeFeedService";
import WorkspaceStateChangePosting from "../Utils/Workspace/WorkspaceStateChangePosting";
import { WorkspaceLiveMessageAnnouncementRecordType } from "../../Types/Workspace/WorkspaceLiveMessageKey";
import WorkspaceRecordAnnouncementCard from "../Utils/Workspace/LiveMessages/WorkspaceRecordAnnouncementCard";
import WorkspaceChannelTopic from "../Utils/Workspace/WorkspaceChannelTopic";
import NotificationRuleUpdates, {
  NotificationRuleUpdateKind,
} from "../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import IncidentStatesChange, {
  IncidentMovedTogether,
} from "../Utils/Incident/IncidentStatesChange";
import { IncidentEpisodeFeedEventType } from "../../Models/DatabaseModels/IncidentEpisodeFeed";
import { SemaphoreMutex } from "../Infrastructure/Semaphore";
import StateChangeLock from "../Utils/StateChangeLock";
import StateChangeFollowOn from "../Utils/StateChangeFollowOn";
import Exception from "../../Types/Exception/Exception";
import IncidentEpisodeService, {
  MemberIncidentsMoved,
} from "./IncidentEpisodeService";
import { LinkedAlertsMoved } from "./IncidentAlertService";
import IncidentEpisodeInternalNote from "../../Models/DatabaseModels/IncidentEpisodeInternalNote";
import IncidentEpisodeInternalNoteService from "./IncidentEpisodeInternalNoteService";
import { JSONObject } from "../../Types/JSON";
import StateChangeNote from "../Utils/StateChangeNote";
import StateChangeFeedEmoji from "../Utils/StateChangeFeedEmoji";
import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "../../Utils/Markdown/FeedMarkdown";
import StateMoveCheck from "../Utils/StateMoveCheck";
import WorkspaceNotificationRuleService from "./WorkspaceNotificationRuleService";
import { StateMoveRecord, StateMoveState } from "../../Utils/StateMove";
import OnCallAcknowledgementTimeout from "../Utils/OnCall/OnCallAcknowledgementTimeout";
import FindBy from "../Types/Database/FindBy";
import CountBy from "../Types/Database/CountBy";
import { applyIncidentEpisodeRelatedRecordPrivacyFilter } from "../Utils/IncidentEpisode/IncidentEpisodePrivacyFilter";

export class Service extends ProjectReferencesService<IncidentEpisodeStateTimeline> {
  // countBy rewrites the query as onBeforeFind does: list and count run at once.
  public override supportsParallelListCount: boolean = true;

  /*
   * The creates that reopen a recently resolved episode for its grouping
   * rule's reopen window (createReopen): OneUptime's own move, and the one
   * move back up the project's list of states the state move rule allows
   * (Common/Utils/StateMove). Only createReopen adds to it, so nothing a
   * person sends - from the dashboard, a chat or the API - can ask for it.
   */
  private readonly groupingRuleReopens: WeakSet<
    CreateBy<IncidentEpisodeStateTimeline>
  > = new WeakSet<CreateBy<IncidentEpisodeStateTimeline>>();

  public constructor() {
    super(IncidentEpisodeStateTimeline);
    if (IsBillingEnabled) {
      this.hardDeleteItemsOlderThanInDays("createdAt", 3 * 365); // 3 years
    }

    /*
     * A delete by query - a workflow's Delete Many, a retention purge,
     * the purge above - never takes an incident episode's current state, so a
     * status page never shows it without one. One entry deleted by its id
     * is onBeforeDelete's to judge.
     */
    this.keepRowsOnDeleteByQuery(
      StateTimelineRowsKept.forTable("IncidentEpisodeStateTimeline"),
    );
  }

  /*
   * The state timeline of a private incident episode are read only by those who see the
   * incident episode: its owners - the people named on it and the members of the
   * teams named on it - and the project's owners and admins
   * (applyIncidentEpisodeRelatedRecordPrivacyFilter), as every other part of one is
   * (PrivateRecordParts.test). Changing or deleting them follows
   * the private record rule (PrivateRecordPermission).
   */
  @CaptureSpan()
  protected override async onBeforeFind(
    findBy: FindBy<IncidentEpisodeStateTimeline>,
  ): Promise<OnFind<IncidentEpisodeStateTimeline>> {
    findBy.query = applyIncidentEpisodeRelatedRecordPrivacyFilter(
      findBy.query,
      findBy.props,
    );
    return { findBy, carryForward: null };
  }

  @CaptureSpan()
  public override async countBy(
    countBy: CountBy<IncidentEpisodeStateTimeline>,
  ): Promise<PositiveNumber> {
    countBy.query = applyIncidentEpisodeRelatedRecordPrivacyFilter(
      countBy.query,
      countBy.props,
    );
    return super.countBy(countBy);
  }

  /*
   * Reopens a recently resolved episode for its grouping rule's reopen
   * window: the row that moves it back into an open state, written as any
   * other state change but allowed back up the list. Used by the episode
   * service's reopenEpisode alone.
   */
  @CaptureSpan()
  public async createReopen(
    createBy: CreateBy<IncidentEpisodeStateTimeline>,
  ): Promise<IncidentEpisodeStateTimeline> {
    this.groupingRuleReopens.add(createBy);

    try {
      return await this.create(createBy);
    } finally {
      this.groupingRuleReopens.delete(createBy);
    }
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<IncidentEpisodeStateTimeline>,
  ): Promise<OnCreate<IncidentEpisodeStateTimeline>> {
    await super.onBeforeCreate(createBy);

    if (!createBy.data.incidentEpisodeId) {
      throw new BadDataException("incidentEpisodeId is null");
    }

    let mutex: SemaphoreMutex | null = null;

    try {
      if (!createBy.data.startsAt) {
        createBy.data.startsAt = OneUptimeDate.getCurrentDate();
      }

      /*
       * The private note that comes with the change, if any (a blank one is
       * none). It is posted once the change is saved (onCreateSuccess), as
       * the person changing the state, so that it comes after the change in
       * the episode's feed and a change that fails leaves no note behind.
       * Whether they may post it is asked now, before the change takes its
       * lock or reads the timeline, with the check the note's own create
       * runs: a change whose note they may not post is refused whole, with
       * one plain message, rather than saved and then answered with an
       * error (StateChangeNote).
       */
      const privateNotesToPost: Array<IncidentEpisodeInternalNote> =
        StateChangeNote.preparePrivateNotes({
          noteModelType: IncidentEpisodeInternalNote,
          stateChange: createBy.data,
          eventColumn: "incidentEpisodeId",
          miscDataProps: createBy.miscDataProps as JSONObject | undefined,
          props: createBy.props,
        });

      // The episode's lock: given back in onCreateSuccess or onCreateError.
      mutex = await StateChangeLock.take({
        namespace: "IncidentEpisodeStateTimeline.create",
        eventId: createBy.data.incidentEpisodeId,
        logAttributes: {
          projectId: createBy.data.projectId?.toString(),
          incidentEpisodeId: createBy.data.incidentEpisodeId?.toString(),
        } as LogAttributes,
      });

      // Who made the change, under either name of it: see CreatedByUser.
      const changedByUserId: ObjectID | null = CreatedByUser.getId(
        createBy.data,
        createBy.props,
      );

      if (changedByUserId && !createBy.data.rootCause) {
        createBy.data.rootCause =
          mdText`Episode state created by ${await UserService.getUserMarkdownString(
            {
              userId: changedByUserId,
              projectId: createBy.data.projectId || createBy.props.tenantId!,
            },
          )}`.toString();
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

      const stateBeforeThis: IncidentEpisodeStateTimeline | null =
        await this.findOneBy({
          query: {
            incidentEpisodeId: createBy.data.incidentEpisodeId,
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
              order: true,
              name: true,
            },
            startsAt: true,
            endsAt: true,
          },
        });

      logger.debug("State Before this", {
        projectId: createBy.data.projectId?.toString(),
        incidentEpisodeId: createBy.data.incidentEpisodeId?.toString(),
      } as LogAttributes);
      logger.debug(stateBeforeThis, {
        projectId: createBy.data.projectId?.toString(),
        incidentEpisodeId: createBy.data.incidentEpisodeId?.toString(),
      } as LogAttributes);

      // If this is the first state, then do not notify the owner.
      if (!stateBeforeThis) {
        // since this is the first status, do not notify the owner.
        createBy.data.isOwnerNotified = true;
      }

      const stateAfterThis: IncidentEpisodeStateTimeline | null =
        await this.findOneBy({
          query: {
            incidentEpisodeId: createBy.data.incidentEpisodeId,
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
        });

      /*
       * Where the episode may move, by the rule its incidents move by - the
       * one every state timeline asks (Common/Utils/StateMove): not into the
       * state it is in, not back up the project's list of incident states,
       * and not into the state of the row after a back-dated one. The one
       * move back up is OneUptime's reopen for a grouping rule's reopen
       * window (createReopen).
       */
      await StateMoveCheck.assertTimelineRowAllowed({
        record: StateMoveRecord.IncidentEpisode,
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
        isGroupingRuleReopen: this.groupingRuleReopens.has(createBy),
      });

      // compute ends at. It's the start of the next status.
      if (stateAfterThis && stateAfterThis.startsAt) {
        createBy.data.endsAt = stateAfterThis.startsAt;
      }

      logger.debug("State After this", {
        projectId: createBy.data.projectId?.toString(),
        incidentEpisodeId: createBy.data.incidentEpisodeId?.toString(),
      } as LogAttributes);
      logger.debug(stateAfterThis, {
        projectId: createBy.data.projectId?.toString(),
        incidentEpisodeId: createBy.data.incidentEpisodeId?.toString(),
      } as LogAttributes);

      return {
        createBy,
        carryForward: {
          statusTimelineBeforeThisStatus: stateBeforeThis || null,
          statusTimelineAfterThisStatus: stateAfterThis || null,
          privateNotesToPost: privateNotesToPost,
          mutex: mutex,
        },
      };
    } catch (error) {
      /*
       * Refused by this hook, once the lock is taken: no create follows
       * to give it back.
       */
      await StateChangeLock.giveBack(mutex, {
        projectId: createBy.data.projectId?.toString(),
        incidentEpisodeId: createBy.data.incidentEpisodeId?.toString(),
      } as LogAttributes);

      throw error;
    }
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    onCreate: OnCreate<IncidentEpisodeStateTimeline>,
    createdItem: IncidentEpisodeStateTimeline,
  ): Promise<IncidentEpisodeStateTimeline> {
    if (!createdItem.incidentEpisodeId) {
      throw new BadDataException("incidentEpisodeId is null");
    }

    if (!createdItem.incidentStateId) {
      throw new BadDataException("incidentStateId is null");
    }

    logger.debug("Status Timeline Before this", {
      projectId: createdItem.projectId?.toString(),
      incidentEpisodeId: createdItem.incidentEpisodeId?.toString(),
    } as LogAttributes);
    logger.debug(onCreate.carryForward.statusTimelineBeforeThisStatus, {
      projectId: createdItem.projectId?.toString(),
      incidentEpisodeId: createdItem.incidentEpisodeId?.toString(),
    } as LogAttributes);

    logger.debug("Status Timeline After this", {
      projectId: createdItem.projectId?.toString(),
      incidentEpisodeId: createdItem.incidentEpisodeId?.toString(),
    } as LogAttributes);
    logger.debug(onCreate.carryForward.statusTimelineAfterThisStatus, {
      projectId: createdItem.projectId?.toString(),
      incidentEpisodeId: createdItem.incidentEpisodeId?.toString(),
    } as LogAttributes);

    logger.debug("Created Item", {
      projectId: createdItem.projectId?.toString(),
      incidentEpisodeId: createdItem.incidentEpisodeId?.toString(),
    } as LogAttributes);
    logger.debug(createdItem, {
      projectId: createdItem.projectId?.toString(),
      incidentEpisodeId: createdItem.incidentEpisodeId?.toString(),
    } as LogAttributes);

    // Handle timeline updates
    if (!onCreate.carryForward.statusTimelineBeforeThisStatus) {
      // This is the first status, no need to update previous status.
      logger.debug("This is the first status.", {
        projectId: createdItem.projectId?.toString(),
        incidentEpisodeId: createdItem.incidentEpisodeId?.toString(),
      } as LogAttributes);
    } else if (!onCreate.carryForward.statusTimelineAfterThisStatus) {
      // This is the last status. Update the previous status to end at the start of this status.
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
        incidentEpisodeId: createdItem.incidentEpisodeId?.toString(),
      } as LogAttributes);
    } else {
      // This is in the middle. Update the previous status to end at the start of this status.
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
        incidentEpisodeId: createdItem.incidentEpisodeId?.toString(),
      } as LogAttributes);
    }

    /*
     * Whether the episode is resolved in this state, by the one rule
     * (Common/Utils/ResolvedState): the project's resolved state, or a state
     * placed after it, flagged or not.
     */
    const isResolvedState: boolean =
      await IncidentStateService.isResolvedIncidentState({
        projectId: createdItem.projectId!,
        incidentStateId: createdItem.incidentStateId,
      });

    /*
     * Its incidents that moved with it: its own change says how many, once,
     * wherever it is posted (#12683), and the channels their rules name that
     * do not hear of it are told of them after it (#12717).
     */
    let incidentsMoved: MemberIncidentsMoved = {
      count: 0,
      together: [],
      linkedAlertsMoved: Promise.resolve([]),
    };

    // Update episode's current state if this is the latest timeline entry
    if (!createdItem.endsAt) {
      const updateData: {
        currentIncidentStateId: ObjectID;
        resolvedAt?: Date | null;
      } = {
        currentIncidentStateId: createdItem.incidentStateId,
      };

      /*
       * resolvedAt is when the episode was resolved: stamped when it moves
       * into a resolved state, kept while it moves on from one resolved
       * state to another ("Resolved" to "Closed"), and cleared when it is
       * reopened into one that is not. The Active episode lists, grouping
       * and auto-resolve read it.
       */
      if (isResolvedState) {
        const episode: IncidentEpisode | null =
          await IncidentEpisodeService.findOneById({
            id: createdItem.incidentEpisodeId,
            select: {
              resolvedAt: true,
            },
            props: {
              isRoot: true,
            },
          });

        if (!episode?.resolvedAt) {
          updateData.resolvedAt = OneUptimeDate.getCurrentDate();
        }
      } else {
        updateData.resolvedAt = null;
      }

      /*
       * As OneUptime's own write, derived from the timeline: the permission
       * to create the change is the permission to change the episode's state
       * (StateChangeFollowOn).
       */
      await IncidentEpisodeService.updateOneBy({
        query: {
          _id: createdItem.incidentEpisodeId?.toString(),
        },
        data: updateData,
        props: StateChangeFollowOn.getEventWriteProps(onCreate.createBy.props),
      });

      /*
       * Its incidents move with it, together, as OneUptime
       * (IncidentStatesChange, #12683): a few statements a few hundred of
       * them, so the episode's lock is held for that, and what else each
       * move does runs once the change is answered.
       */
      if (createdItem.projectId) {
        try {
          incidentsMoved =
            await IncidentEpisodeService.cascadeStateToMemberIncidents({
              projectId: createdItem.projectId,
              episodeId: createdItem.incidentEpisodeId,
              incidentStateId: createdItem.incidentStateId,
            });
        } catch (error) {
          logger.error(
            `Failed to cascade state change to member incidents: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              incidentEpisodeId: createdItem.incidentEpisodeId?.toString(),
            } as LogAttributes,
          );
        }
      }
    }

    await StateChangeLock.giveBackFor(onCreate, {
      projectId: createdItem.projectId?.toString(),
      incidentEpisodeId: createdItem.incidentEpisodeId?.toString(),
    } as LogAttributes);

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

    /*
     * Acknowledged by the one rule (Common/Utils/AcknowledgedState): the
     * acknowledged state, a state placed after it, or a resolved one.
     */
    const isAcknowledged: boolean =
      await IncidentStateService.isAcknowledgedIncidentState({
        projectId: createdItem.projectId!,
        incidentStateId: createdItem.incidentStateId,
      });

    /*
     * The state's name is plain text, placed into the feed item's Markdown
     * (posted to Slack and Teams too) as text (mdText), so it reads as typed.
     */
    const stateName: string = incidentState?.name || "";
    const stateEmoji: string = StateChangeFeedEmoji.get({
      isResolved: isResolvedState,
      isAcknowledged: isAcknowledged,
      isCreatedState: Boolean(incidentState?.isCreatedState),
    });

    const episode: IncidentEpisode | null =
      await IncidentEpisodeService.findOneById({
        id: createdItem.incidentEpisodeId,
        select: {
          episodeNumber: true,
          episodeNumberWithPrefix: true,
        },
        props: {
          isRoot: true,
        },
      });

    const episodeDisplayNumber: string =
      episode?.episodeNumberWithPrefix || "#" + (episode?.episodeNumber || 0);

    // Whether the episode was resolved in the state before this one.
    const previousIncidentStateId: ObjectID | undefined =
      onCreate.carryForward.statusTimelineBeforeThisStatus?.incidentStateId;
    const wasResolved: boolean = previousIncidentStateId
      ? await IncidentStateService.isResolvedIncidentState({
          projectId: createdItem.projectId!,
          incidentStateId: previousIncidentStateId,
        })
      : false;

    await IncidentEpisodeFeedService.createIncidentEpisodeFeedItem({
      incidentEpisodeId: createdItem.incidentEpisodeId!,
      projectId: createdItem.projectId!,
      incidentEpisodeFeedEventType:
        IncidentEpisodeFeedEventType.EpisodeStateChanged,
      displayColor: incidentState?.color,
      feedInfoInMarkdown: this.getStateChangeFeedInfo({
        stateEmoji: stateEmoji,
        episodeDisplayNumber: episodeDisplayNumber,
        stateName: stateName,
        incidentsMoved: incidentsMoved.count,
      }),
      moreInformationInMarkdown: createdItem.rootCause
        ? mdText`**Cause:** \n${FeedMarkdown.asMarkdown(createdItem.rootCause)}`.toString()
        : undefined,
      userId: createdItem.createdByUserId || onCreate.createBy.props.userId,
      workspaceNotification: {
        /*
         * Not posted to Slack and Microsoft Teams for the record's first
         * state: the message that announced the record names it already
         * (WorkspaceStateChangePosting). The feed keeps the entry.
         */
        sendWorkspaceNotification: WorkspaceStateChangePosting.postsToWorkspace(
          {
            stateBeforeThis:
              onCreate.carryForward.statusTimelineBeforeThisStatus,
            stateAfterThis: onCreate.carryForward.statusTimelineAfterThisStatus,
          },
        ),
        leadWithAuthor: true,
        /*
         * Resolving it, or reopening it, is an update of its own for the
         * rules that choose their updates: a quiet channel hears of it.
         */
        updateKinds: [
          NotificationRuleUpdates.getStateChangeKind({
            isResolved: isResolvedState,
            wasResolved: wasResolved,
          }),
        ],
      },
    });

    /*
     * The channels its incidents' rules name that do not hear of the
     * episode - #incidents, with no episode rule - told once of the
     * incidents it moved (#12717). In the background: it never delays or
     * fails the change.
     */
    if (incidentsMoved.together.length > 0 && createdItem.projectId) {
      this.tellIncidentsSharedChannelsInBackground({
        projectId: createdItem.projectId,
        episodeId: createdItem.incidentEpisodeId,
        incidentStateId: createdItem.incidentStateId,
        incidents: incidentsMoved.together,
        linkedAlertsMoved: incidentsMoved.linkedAlertsMoved,
        episodeDisplayNumber: episodeDisplayNumber,
        isPosted: WorkspaceStateChangePosting.postsToWorkspace({
          stateBeforeThis: onCreate.carryForward.statusTimelineBeforeThisStatus,
          stateAfterThis: onCreate.carryForward.statusTimelineAfterThisStatus,
        }),
        updateKinds: [
          NotificationRuleUpdates.getStateChangeKind({
            isResolved: isResolvedState,
            wasResolved: wasResolved,
          }),
        ],
      });
    }

    if (
      !createdItem.endsAt &&
      onCreate.carryForward.statusTimelineBeforeThisStatus &&
      createdItem.projectId &&
      createdItem.incidentEpisodeId
    ) {
      WorkspaceRecordAnnouncementCard.refreshInBackground({
        projectId: createdItem.projectId,
        recordType: WorkspaceLiveMessageAnnouncementRecordType.IncidentEpisode,
        recordId: createdItem.incidentEpisodeId,
        stateName: stateName,
        stateEmoji: stateEmoji,
        isAcknowledged: isAcknowledged,
        isResolved: isResolvedState,
      });

      // And what its channels' topic says (WorkspaceChannelTopic, #13788).
      WorkspaceChannelTopic.refreshInBackground({
        recordType: WorkspaceLiveMessageAnnouncementRecordType.IncidentEpisode,
        recordId: createdItem.incidentEpisodeId,
      });
    }

    /*
     * The private notes that came with the change, which onBeforeCreate built
     * and made sure may be posted: posted now, after the change, at the time
     * the change was saved with, as the person who changed the state.
     */
    await StateChangeNote.postPrivateNotes({
      notes: onCreate.carryForward.privateNotesToPost,
      noteService: IncidentEpisodeInternalNoteService,
      savedStateChange: createdItem,
      props: onCreate.createBy.props,
    });

    /*
     * An on-call policy that pages again when an acknowledged episode is not
     * resolved in time: its clock starts at a new acknowledgement and stops
     * at a resolve (OnCallAcknowledgementTimeout). The episode's current
     * state only - a back-dated row changes neither. Never throws.
     */
    if (!createdItem.endsAt && createdItem.projectId) {
      await OnCallAcknowledgementTimeout.onRecordStateChanged({
        kind: "incident episode",
        recordId: createdItem.incidentEpisodeId,
        projectId: createdItem.projectId,
        stateId: createdItem.incidentStateId,
        previousStateId:
          onCreate.carryForward.statusTimelineBeforeThisStatus?.incidentStateId,
        /*
         * Who changed it: somebody paged about the episode by a policy a
         * person started by hand (OnCallPolicyStartedByHand), or as an
         * observer, answers their page by acknowledging it
         * (OnCallPersonPageAnswer).
         */
        changedByUserId:
          createdItem.createdByUserId || onCreate.createBy.props.userId,
      });
    }

    /*
     * Resolved: the episode's channels whose rule says to archive them when
     * the episode is resolved are archived, as an incident's are. The rule
     * form offered it for episodes, and nothing archived them.
     */
    if (isResolvedState && !createdItem.endsAt && createdItem.projectId) {
      WorkspaceNotificationRuleService.archiveWorkspaceChannels({
        projectId: createdItem.projectId,
        notificationFor: {
          incidentEpisodeId: createdItem.incidentEpisodeId,
        },
        sendMessageBeforeArchiving: {
          _type: "WorkspacePayloadMarkdown",
          text: mdText`**[Episode ${episodeDisplayNumber}](${(
            await IncidentEpisodeService.getEpisodeLinkInDashboard(
              createdItem.projectId,
              createdItem.incidentEpisodeId!,
            )
          ).toString()})** is resolved. Archiving channel.`.toString(),
        },
      }).catch((error: Error) => {
        logger.error(`Error while archiving workspace channels:`, {
          projectId: createdItem.projectId?.toString(),
          incidentEpisodeId: createdItem.incidentEpisodeId?.toString(),
        } as LogAttributes);
        logger.error(error, {
          projectId: createdItem.projectId?.toString(),
          incidentEpisodeId: createdItem.incidentEpisodeId?.toString(),
        } as LogAttributes);
      });
    }

    return createdItem;
  }

  /*
   * The channels the episode's incidents' rules name that do not hear the
   * episode's own change - which counts the incidents - told of the
   * incidents it moved together (IncidentStatesChange.tellSharedChannels,
   * #12717); then the channels the rules of the alerts linked to them name,
   * of every incident's alerts at once (tellLinkedAlertsSharedChannels,
   * #12738). In the background, after the change is saved and posted: it
   * never delays or fails it, and what fails is logged.
   */
  private tellIncidentsSharedChannelsInBackground(data: {
    projectId: ObjectID;
    episodeId: ObjectID;
    incidentStateId: ObjectID;
    incidents: Array<IncidentMovedTogether>;
    // The alerts linked to them, once those have moved too (#12738).
    linkedAlertsMoved: Promise<Array<LinkedAlertsMoved>>;
    episodeDisplayNumber: string;
    // Whether the episode's change is posted, and as which updates.
    isPosted: boolean;
    updateKinds: Array<NotificationRuleUpdateKind>;
  }): void {
    const tell: () => Promise<void> = async (): Promise<void> => {
      const link: string = (
        await IncidentEpisodeService.getEpisodeLinkInDashboard(
          data.projectId,
          data.episodeId,
        )
      ).toString();

      await IncidentStatesChange.tellSharedChannels({
        projectId: data.projectId,
        incidentStateId: data.incidentStateId,
        incidents: data.incidents,
        movedWith: {
          notificationFor: { incidentEpisodeId: data.episodeId },
          displayName: `Episode ${data.episodeDisplayNumber}`,
          link: link,
          postedAs: data.isPosted ? { updateKinds: data.updateKinds } : null,
        },
      });

      /*
       * Then the channels that hear of the alerts linked to them, once for
       * every incident's alerts, once those have moved (#12738). The
       * episode's own post counts its incidents, not their alerts: no
       * channel is left out for it.
       */
      await IncidentStatesChange.tellLinkedAlertsSharedChannels({
        projectId: data.projectId,
        linkedAlertsMoved: await data.linkedAlertsMoved,
        movedWith: {
          notificationFor: { incidentEpisodeId: data.episodeId },
          displayName: `Episode ${data.episodeDisplayNumber}`,
          link: link,
          postedAs: null,
        },
      });
    };

    tell().catch((error: Error) => {
      logger.error(
        `Could not tell the channels that hear of the incidents episode ${data.episodeId.toString()} moved: ${error}`,
        {
          projectId: data.projectId.toString(),
          incidentEpisodeId: data.episodeId.toString(),
        } as LogAttributes,
      );
    });
  }

  /*
   * An episode's state change, as its feed and its channels read it: the
   * state it moved into and - when it moved any - how many of its incidents
   * moved with it (#12683). A channel that hears of the episode and of its
   * incidents hears of them all in this one line: each incident's move is
   * posted only to its own channels (IncidentStatesChange).
   *
   *   ✅ Changed **Episode #12 State** to **Resolved**. **40 incidents** in
   *   it moved to **Resolved** too.
   */
  public getStateChangeFeedInfo(data: {
    stateEmoji: string;
    episodeDisplayNumber: string;
    stateName: string;
    incidentsMoved: number;
  }): string {
    const change: MarkdownText = mdText`${data.stateEmoji} Changed **Episode ${data.episodeDisplayNumber} State** to **${data.stateName}**`;

    if (data.incidentsMoved <= 0) {
      return change.toString();
    }

    return mdText`${change}. **${data.incidentsMoved} ${
      data.incidentsMoved === 1 ? "incident" : "incidents"
    }** in it moved to **${data.stateName}** too.`.toString();
  }

  /*
   * A change refused or failed once onBeforeCreate took the episode's lock -
   * by a check DatabaseService.create runs after the hook, at the INSERT,
   * or in onCreateSuccess before it gave the lock back - gives it back
   * here (StateChangeLock). Left held, every later change to the episode
   * would wait out the lock and then go ahead without it.
   */
  @CaptureSpan()
  protected override async onCreateError(
    error: Exception,
    onCreate?: OnCreate<IncidentEpisodeStateTimeline> | undefined,
  ): Promise<Exception> {
    await StateChangeLock.giveBackFor(onCreate, {
      projectId: onCreate?.createBy.data.projectId?.toString(),
      incidentEpisodeId: onCreate?.createBy.data.incidentEpisodeId?.toString(),
    } as LogAttributes);

    return error;
  }

  /*
   * Sending a state change notification again while it is being sent would
   * let a second run send it alongside, or be overwritten when the send
   * settles (SubscriberNotificationResendAccess). No user role may write its
   * status (update: []), so this only ever stops a master admin; it is here
   * so the rule holds for every notification the same way.
   */
  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<IncidentEpisodeStateTimeline>,
  ): Promise<OnUpdate<IncidentEpisodeStateTimeline>> {
    await super.onBeforeUpdate(updateBy);

    await SubscriberNotificationResendAccess.assertNotQueuedWhileBeingSent({
      modelType: IncidentEpisodeStateTimeline,
      service: this,
      updateBy: updateBy,
      statusColumns: ["subscriberNotificationStatus"],
    });

    return {
      updateBy: updateBy,
      carryForward: null,
    };
  }

  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<IncidentEpisodeStateTimeline>,
  ): Promise<OnDelete<IncidentEpisodeStateTimeline>> {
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
      row: IncidentEpisodeStateTimeline | null;
      deletesMore: boolean;
    } = await this.findOneRowAndHoldDeleteToIt(deleteBy, {
      incidentEpisodeId: true,
      startsAt: true,
      endsAt: true,
    });

    if (toBeDeleted.deletesMore) {
      return { deleteBy, carryForward: null };
    }

    if (toBeDeleted.row) {
      const episodeStateTimelineToBeDeleted: IncidentEpisodeStateTimeline | null =
        toBeDeleted.row;

      const episodeId: ObjectID | undefined =
        episodeStateTimelineToBeDeleted?.incidentEpisodeId;

      if (episodeId) {
        const episodeStateTimeline: PositiveNumber = await this.countBy({
          query: {
            incidentEpisodeId: episodeId,
          },
          props: {
            isRoot: true,
          },
        });

        if (!episodeStateTimelineToBeDeleted) {
          throw new BadDataException("Episode state timeline not found.");
        }

        if (episodeStateTimeline.isOne()) {
          throw new BadDataException(
            ONLY_STATE_DELETE_MESSAGES[StateTimelineRecord.IncidentEpisode],
          );
        }

        // Handle timeline adjustments
        const stateBeforeThis: IncidentEpisodeStateTimeline | null =
          await this.findOneBy({
            query: {
              _id: QueryHelper.notEquals(
                episodeStateTimelineToBeDeleted.id!.toString(),
              ),
              incidentEpisodeId: episodeId,
              startsAt: QueryHelper.lessThanEqualTo(
                episodeStateTimelineToBeDeleted.startsAt!,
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

        const stateAfterThis: IncidentEpisodeStateTimeline | null =
          await this.findOneBy({
            query: {
              incidentEpisodeId: episodeId,
              startsAt: QueryHelper.greaterThan(
                episodeStateTimelineToBeDeleted.startsAt!,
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
            incidentEpisodeId: episodeId?.toString(),
          } as LogAttributes);
        } else if (!stateAfterThis) {
          // This is the last state. Update the previous state to end at the end of this state.
          await this.updateOneById({
            id: stateBeforeThis.id!,
            data: {
              endsAt: episodeStateTimelineToBeDeleted.endsAt!,
            },
            props: {
              isRoot: true,
            },
          });
          logger.debug("This is the last state.", {
            incidentEpisodeId: episodeId?.toString(),
          } as LogAttributes);
        } else {
          // This state is in the middle. Update the previous state to end at the start of the next state.
          await this.updateOneById({
            id: stateBeforeThis.id!,
            data: {
              endsAt: stateAfterThis.startsAt!,
            },
            props: {
              isRoot: true,
            },
          });

          /*
           * The state after it keeps its start: it is when that state really
           * began. Moving it back to this one's start as well made the two
           * cover this state's time twice (StateTimelineRowDelete).
           */
          logger.debug("This state is in the middle.", {
            incidentEpisodeId: episodeId?.toString(),
          } as LogAttributes);
        }
      }

      return { deleteBy, carryForward: episodeId };
    }

    return { deleteBy, carryForward: null };
  }

  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<IncidentEpisodeStateTimeline>,
    _itemIdsBeforeDelete: ObjectID[],
  ): Promise<OnDelete<IncidentEpisodeStateTimeline>> {
    if (onDelete.carryForward) {
      const episodeId: ObjectID = onDelete.carryForward as ObjectID;

      // Get last status of this episode.
      const episodeStateTimeline: IncidentEpisodeStateTimeline | null =
        await this.findOneBy({
          query: {
            incidentEpisodeId: episodeId,
          },
          sort: {
            startsAt: SortOrder.Descending,
          },
          props: {
            isRoot: true,
          },
          select: {
            _id: true,
            projectId: true,
            incidentStateId: true,
            startsAt: true,
          },
        });

      if (
        episodeStateTimeline &&
        episodeStateTimeline.incidentStateId &&
        episodeStateTimeline.projectId
      ) {
        /*
         * Deleting a row of a timeline is how a state set by mistake is put
         * right, for an episode as for an incident or an alert: the episode
         * is where its latest row now puts it. Deleting the row that
         * resolved it reopens it, so resolvedAt - what the unresolved
         * episode lists, grouping and auto-resolve read - is cleared, as
         * any move out of a resolved state clears it (the one rule,
         * Common/Utils/ResolvedState). One still resolved keeps the time it
         * was resolved at; one resolved again by the delete (its reopen
         * undone) takes the time its latest row started.
         */
        const isResolved: boolean =
          await IncidentStateService.isResolvedIncidentState({
            projectId: episodeStateTimeline.projectId,
            incidentStateId: episodeStateTimeline.incidentStateId,
          });

        const updateData: {
          currentIncidentStateId: ObjectID;
          resolvedAt?: Date | null;
        } = {
          currentIncidentStateId: episodeStateTimeline.incidentStateId,
        };

        if (!isResolved) {
          updateData.resolvedAt = null;
        } else {
          const episode: IncidentEpisode | null =
            await IncidentEpisodeService.findOneById({
              id: episodeId,
              select: {
                resolvedAt: true,
              },
              props: {
                isRoot: true,
              },
            });

          if (!episode?.resolvedAt) {
            updateData.resolvedAt =
              episodeStateTimeline.startsAt || OneUptimeDate.getCurrentDate();
          }
        }

        await IncidentEpisodeService.updateOneBy({
          query: {
            _id: episodeId.toString(),
          },
          data: updateData,
          props: {
            isRoot: true,
          },
        });
      }
    }

    return onDelete;
  }
}

export default new Service();
