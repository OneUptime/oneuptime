import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import { OnCreate, OnDelete, OnFind } from "../Types/Database/Hooks";
import QueryHelper from "../Types/Database/QueryHelper";
import ProjectReferencesService from "./ProjectReferencesService";
import AlertStateService from "./AlertStateService";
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
import AlertState from "../../Models/DatabaseModels/AlertState";
import AlertEpisode from "../../Models/DatabaseModels/AlertEpisode";
import AlertEpisodeStateTimeline from "../../Models/DatabaseModels/AlertEpisodeStateTimeline";
import { IsBillingEnabled } from "../EnvironmentConfig";
import StateTimelineRowsKept from "../Utils/Database/StateTimelineRowsKept";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import logger, { LogAttributes } from "../Utils/Logger";
import AlertEpisodeFeedService from "./AlertEpisodeFeedService";
import { Green500 } from "../../Types/BrandColors";
import WorkspaceStateChangePosting from "../Utils/Workspace/WorkspaceStateChangePosting";
import { WorkspaceLiveMessageAnnouncementRecordType } from "../../Types/Workspace/WorkspaceLiveMessageKey";
import WorkspaceRecordAnnouncementCard from "../Utils/Workspace/LiveMessages/WorkspaceRecordAnnouncementCard";
import WorkspaceChannelTopic from "../Utils/Workspace/WorkspaceChannelTopic";
import NotificationRuleUpdates, {
  NotificationRuleUpdateKind,
} from "../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import AlertStatesChange, {
  AlertMovedTogether,
} from "../Utils/Alert/AlertStatesChange";
import { AlertEpisodeFeedEventType } from "../../Models/DatabaseModels/AlertEpisodeFeed";
import { SemaphoreMutex } from "../Infrastructure/Semaphore";
import StateChangeLock from "../Utils/StateChangeLock";
import StateChangeFollowOn from "../Utils/StateChangeFollowOn";
import Exception from "../../Types/Exception/Exception";
import AlertEpisodeService, { MemberAlertsMoved } from "./AlertEpisodeService";
import AlertEpisodeInternalNote from "../../Models/DatabaseModels/AlertEpisodeInternalNote";
import AlertEpisodeInternalNoteService from "./AlertEpisodeInternalNoteService";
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
import { applyAlertEpisodeRelatedRecordPrivacyFilter } from "../Utils/AlertEpisode/AlertEpisodePrivacyFilter";

export class Service extends ProjectReferencesService<AlertEpisodeStateTimeline> {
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
    CreateBy<AlertEpisodeStateTimeline>
  > = new WeakSet<CreateBy<AlertEpisodeStateTimeline>>();

  public constructor() {
    super(AlertEpisodeStateTimeline);
    if (IsBillingEnabled) {
      this.hardDeleteItemsOlderThanInDays("createdAt", 3 * 365); // 3 years
    }

    /*
     * A delete by query - a workflow's Delete Many, a retention purge,
     * the purge above - never takes an alert episode's current state. One entry
     * deleted by its id is onBeforeDelete's to judge.
     */
    this.keepRowsOnDeleteByQuery(
      StateTimelineRowsKept.forTable("AlertEpisodeStateTimeline"),
    );
  }

  /*
   * The state timeline of a private alert episode are read only by those who see the
   * alert episode: its owners - the people named on it and the members of the
   * teams named on it - and the project's owners and admins
   * (applyAlertEpisodeRelatedRecordPrivacyFilter), as every other part of one is
   * (PrivateRecordParts.test). Changing or deleting them follows
   * the private record rule (PrivateRecordPermission).
   */
  @CaptureSpan()
  protected override async onBeforeFind(
    findBy: FindBy<AlertEpisodeStateTimeline>,
  ): Promise<OnFind<AlertEpisodeStateTimeline>> {
    findBy.query = applyAlertEpisodeRelatedRecordPrivacyFilter(
      findBy.query,
      findBy.props,
    );
    return { findBy, carryForward: null };
  }

  @CaptureSpan()
  public override async countBy(
    countBy: CountBy<AlertEpisodeStateTimeline>,
  ): Promise<PositiveNumber> {
    countBy.query = applyAlertEpisodeRelatedRecordPrivacyFilter(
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
    createBy: CreateBy<AlertEpisodeStateTimeline>,
  ): Promise<AlertEpisodeStateTimeline> {
    this.groupingRuleReopens.add(createBy);

    try {
      return await this.create(createBy);
    } finally {
      this.groupingRuleReopens.delete(createBy);
    }
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<AlertEpisodeStateTimeline>,
  ): Promise<OnCreate<AlertEpisodeStateTimeline>> {
    await super.onBeforeCreate(createBy);

    if (!createBy.data.alertEpisodeId) {
      throw new BadDataException("alertEpisodeId is null");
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
      const privateNotesToPost: Array<AlertEpisodeInternalNote> =
        StateChangeNote.preparePrivateNotes({
          noteModelType: AlertEpisodeInternalNote,
          stateChange: createBy.data,
          eventColumn: "alertEpisodeId",
          miscDataProps: createBy.miscDataProps as JSONObject | undefined,
          props: createBy.props,
        });

      // The episode's lock: given back in onCreateSuccess or onCreateError.
      mutex = await StateChangeLock.take({
        namespace: "AlertEpisodeStateTimeline.create",
        eventId: createBy.data.alertEpisodeId,
        logAttributes: {
          projectId: createBy.data.projectId?.toString(),
          alertEpisodeId: createBy.data.alertEpisodeId?.toString(),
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
      const alertStateId: ObjectID | null = RelationIdUtil.readConsistent(
        createBy.data as unknown as Record<string, unknown>,
        ["alertStateId", "alertState"],
        "Alert State",
      );

      if (!alertStateId) {
        throw new BadDataException("alertStateId is null");
      }

      const stateBeforeThis: AlertEpisodeStateTimeline | null =
        await this.findOneBy({
          query: {
            alertEpisodeId: createBy.data.alertEpisodeId,
            startsAt: QueryHelper.lessThanEqualTo(createBy.data.startsAt),
          },
          sort: {
            startsAt: SortOrder.Descending,
          },
          props: {
            isRoot: true,
          },
          select: {
            alertStateId: true,
            alertState: {
              order: true,
              name: true,
            },
            startsAt: true,
            endsAt: true,
          },
        });

      logger.debug("State Before this", {
        projectId: createBy.data.projectId?.toString(),
        alertEpisodeId: createBy.data.alertEpisodeId?.toString(),
      } as LogAttributes);
      logger.debug(stateBeforeThis, {
        projectId: createBy.data.projectId?.toString(),
        alertEpisodeId: createBy.data.alertEpisodeId?.toString(),
      } as LogAttributes);

      // If this is the first state, then do not notify the owner.
      if (!stateBeforeThis) {
        // since this is the first status, do not notify the owner.
        createBy.data.isOwnerNotified = true;
      }

      const stateAfterThis: AlertEpisodeStateTimeline | null =
        await this.findOneBy({
          query: {
            alertEpisodeId: createBy.data.alertEpisodeId,
            startsAt: QueryHelper.greaterThan(createBy.data.startsAt),
          },
          sort: {
            startsAt: SortOrder.Ascending,
          },
          props: {
            isRoot: true,
          },
          select: {
            alertStateId: true,
            startsAt: true,
            endsAt: true,
          },
        });

      /*
       * Where the episode may move, by the rule its alerts move by - the one
       * every state timeline asks (Common/Utils/StateMove): not into the
       * state it is in, not back up the project's list of alert states, and
       * not into the state of the row after a back-dated one. The one move
       * back up is OneUptime's reopen for a grouping rule's reopen window
       * (createReopen).
       */
      await StateMoveCheck.assertTimelineRowAllowed({
        record: StateMoveRecord.AlertEpisode,
        previousState: stateBeforeThis
          ? {
              id: stateBeforeThis.alertStateId,
              name: stateBeforeThis.alertState?.name,
              order: stateBeforeThis.alertState?.order,
            }
          : null,
        newStateId: alertStateId,
        nextStateId: stateAfterThis?.alertStateId,
        readNewState: async (): Promise<StateMoveState | null> => {
          return await AlertStateService.findOneBy({
            query: {
              _id: alertStateId,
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
        alertEpisodeId: createBy.data.alertEpisodeId?.toString(),
      } as LogAttributes);
      logger.debug(stateAfterThis, {
        projectId: createBy.data.projectId?.toString(),
        alertEpisodeId: createBy.data.alertEpisodeId?.toString(),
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
        alertEpisodeId: createBy.data.alertEpisodeId?.toString(),
      } as LogAttributes);

      throw error;
    }
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    onCreate: OnCreate<AlertEpisodeStateTimeline>,
    createdItem: AlertEpisodeStateTimeline,
  ): Promise<AlertEpisodeStateTimeline> {
    if (!createdItem.alertEpisodeId) {
      throw new BadDataException("alertEpisodeId is null");
    }

    if (!createdItem.alertStateId) {
      throw new BadDataException("alertStateId is null");
    }

    logger.debug("Status Timeline Before this", {
      projectId: createdItem.projectId?.toString(),
      alertEpisodeId: createdItem.alertEpisodeId?.toString(),
    } as LogAttributes);
    logger.debug(onCreate.carryForward.statusTimelineBeforeThisStatus, {
      projectId: createdItem.projectId?.toString(),
      alertEpisodeId: createdItem.alertEpisodeId?.toString(),
    } as LogAttributes);

    logger.debug("Status Timeline After this", {
      projectId: createdItem.projectId?.toString(),
      alertEpisodeId: createdItem.alertEpisodeId?.toString(),
    } as LogAttributes);
    logger.debug(onCreate.carryForward.statusTimelineAfterThisStatus, {
      projectId: createdItem.projectId?.toString(),
      alertEpisodeId: createdItem.alertEpisodeId?.toString(),
    } as LogAttributes);

    logger.debug("Created Item", {
      projectId: createdItem.projectId?.toString(),
      alertEpisodeId: createdItem.alertEpisodeId?.toString(),
    } as LogAttributes);
    logger.debug(createdItem, {
      projectId: createdItem.projectId?.toString(),
      alertEpisodeId: createdItem.alertEpisodeId?.toString(),
    } as LogAttributes);

    // Handle timeline updates
    if (!onCreate.carryForward.statusTimelineBeforeThisStatus) {
      // This is the first status, no need to update previous status.
      logger.debug("This is the first status.", {
        projectId: createdItem.projectId?.toString(),
        alertEpisodeId: createdItem.alertEpisodeId?.toString(),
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
        alertEpisodeId: createdItem.alertEpisodeId?.toString(),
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
        alertEpisodeId: createdItem.alertEpisodeId?.toString(),
      } as LogAttributes);
    }

    /*
     * Whether the episode is resolved in this state, by the one rule
     * (Common/Utils/ResolvedState): the project's resolved state, or a state
     * placed after it, flagged or not.
     */
    const isResolvedState: boolean =
      await AlertStateService.isResolvedAlertState({
        projectId: createdItem.projectId!,
        alertStateId: createdItem.alertStateId,
      });

    /*
     * Its alerts that moved with it: its own change says how many, once,
     * wherever it is posted (#12682), and the channels their rules name
     * that do not hear of it are told of them after it (#12717).
     */
    let alertsMoved: MemberAlertsMoved = { count: 0, together: [] };
    let clearedFlapping: boolean = false;

    // Update episode's current state if this is the latest timeline entry
    if (!createdItem.endsAt) {
      const updateData: {
        currentAlertStateId: ObjectID;
        resolvedAt?: Date | null;
        isFlapping?: boolean;
        flappingResolvedAt?: Date | null;
      } = {
        currentAlertStateId: createdItem.alertStateId,
      };

      /*
       * resolvedAt is when the episode was resolved: stamped when it moves
       * into a resolved state, kept while it moves on from one resolved
       * state to another ("Resolved" to "Closed"), and cleared when it is
       * reopened into one that is not. The Active episode lists, grouping
       * and auto-resolve read it.
       */
      if (isResolvedState) {
        const episode: AlertEpisode | null =
          await AlertEpisodeService.findOneById({
            id: createdItem.alertEpisodeId,
            select: {
              resolvedAt: true,
              isFlapping: true,
            },
            props: {
              isRoot: true,
            },
          });

        if (!episode?.resolvedAt) {
          updateData.resolvedAt = OneUptimeDate.getCurrentDate();
        }

        if (episode?.isFlapping === true) {
          updateData.isFlapping = false;
          updateData.flappingResolvedAt = OneUptimeDate.getCurrentDate();
          clearedFlapping = true;
        }
      } else {
        updateData.resolvedAt = null;
      }

      /*
       * As OneUptime's own write, derived from the timeline: the permission
       * to create the change is the permission to change the episode's state
       * (StateChangeFollowOn).
       */
      await AlertEpisodeService.updateOneBy({
        query: {
          _id: createdItem.alertEpisodeId?.toString(),
        },
        data: updateData,
        props: StateChangeFollowOn.getEventWriteProps(onCreate.createBy.props),
      });

      /*
       * Its alerts move with it, together, as OneUptime
       * (AlertStatesChange, #12329).
       */
      if (createdItem.projectId) {
        try {
          alertsMoved = await AlertEpisodeService.cascadeStateToMemberAlerts({
            projectId: createdItem.projectId,
            episodeId: createdItem.alertEpisodeId,
            alertStateId: createdItem.alertStateId,
          });
        } catch (error) {
          logger.error(
            `Failed to cascade state change to member alerts: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              alertEpisodeId: createdItem.alertEpisodeId?.toString(),
            } as LogAttributes,
          );
        }
      }
    }

    await StateChangeLock.giveBackFor(onCreate, {
      projectId: createdItem.projectId?.toString(),
      alertEpisodeId: createdItem.alertEpisodeId?.toString(),
    } as LogAttributes);

    const alertState: AlertState | null = await AlertStateService.findOneBy({
      query: {
        _id: createdItem.alertStateId.toString()!,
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
      await AlertStateService.isAcknowledgedAlertState({
        projectId: createdItem.projectId!,
        alertStateId: createdItem.alertStateId,
      });

    /*
     * The state's name is plain text, placed into the feed item's Markdown
     * (posted to Slack and Teams too) as text (mdText), so it reads as typed.
     */
    const stateName: string = alertState?.name || "";
    const stateEmoji: string = StateChangeFeedEmoji.get({
      isResolved: isResolvedState,
      isAcknowledged: isAcknowledged,
      isCreatedState: Boolean(alertState?.isCreatedState),
    });

    const episode: AlertEpisode | null = await AlertEpisodeService.findOneById({
      id: createdItem.alertEpisodeId,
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
    const previousAlertStateId: ObjectID | undefined =
      onCreate.carryForward.statusTimelineBeforeThisStatus?.alertStateId;
    const wasResolved: boolean = previousAlertStateId
      ? await AlertStateService.isResolvedAlertState({
          projectId: createdItem.projectId!,
          alertStateId: previousAlertStateId,
        })
      : false;

    await AlertEpisodeFeedService.createAlertEpisodeFeedItem({
      alertEpisodeId: createdItem.alertEpisodeId!,
      projectId: createdItem.projectId!,
      alertEpisodeFeedEventType: AlertEpisodeFeedEventType.EpisodeStateChanged,
      displayColor: alertState?.color,
      feedInfoInMarkdown: this.getStateChangeFeedInfo({
        stateEmoji: stateEmoji,
        episodeDisplayNumber: episodeDisplayNumber,
        stateName: stateName,
        alertsMoved: alertsMoved.count,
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

    if (clearedFlapping) {
      await AlertEpisodeFeedService.createAlertEpisodeFeedItem({
        alertEpisodeId: createdItem.alertEpisodeId!,
        projectId: createdItem.projectId!,
        alertEpisodeFeedEventType: AlertEpisodeFeedEventType.EpisodeUpdated,
        displayColor: Green500,
        feedInfoInMarkdown:
          mdText`✅ **Flapping stabilized** — Episode ${episodeDisplayNumber} resolved and is no longer flapping.`.toString(),
      });
    }

    /*
     * The channels its alerts' rules name that do not hear of the episode -
     * #alerts, with no episode rule - told once of the alerts it moved
     * (#12717). In the background: it never delays or fails the change.
     */
    if (alertsMoved.together.length > 0 && createdItem.projectId) {
      this.tellAlertsSharedChannelsInBackground({
        projectId: createdItem.projectId,
        episodeId: createdItem.alertEpisodeId,
        alertStateId: createdItem.alertStateId,
        alerts: alertsMoved.together,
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
      createdItem.alertEpisodeId
    ) {
      WorkspaceRecordAnnouncementCard.refreshInBackground({
        projectId: createdItem.projectId,
        recordType: WorkspaceLiveMessageAnnouncementRecordType.AlertEpisode,
        recordId: createdItem.alertEpisodeId,
        stateName: stateName,
        stateEmoji: stateEmoji,
        isAcknowledged: isAcknowledged,
        isResolved: isResolvedState,
      });

      // And what its channels' topic says (WorkspaceChannelTopic, #13788).
      WorkspaceChannelTopic.refreshInBackground({
        recordType: WorkspaceLiveMessageAnnouncementRecordType.AlertEpisode,
        recordId: createdItem.alertEpisodeId,
      });
    }

    /*
     * The private notes that came with the change, which onBeforeCreate built
     * and made sure may be posted: posted now, after the change, at the time
     * the change was saved with, as the person who changed the state.
     */
    await StateChangeNote.postPrivateNotes({
      notes: onCreate.carryForward.privateNotesToPost,
      noteService: AlertEpisodeInternalNoteService,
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
        kind: "alert episode",
        recordId: createdItem.alertEpisodeId,
        projectId: createdItem.projectId,
        stateId: createdItem.alertStateId,
        previousStateId:
          onCreate.carryForward.statusTimelineBeforeThisStatus?.alertStateId,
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
     * the episode is resolved are archived, as an alert's are. The rule form
     * offered it for episodes, and nothing archived them.
     */
    if (isResolvedState && !createdItem.endsAt && createdItem.projectId) {
      WorkspaceNotificationRuleService.archiveWorkspaceChannels({
        projectId: createdItem.projectId,
        notificationFor: {
          alertEpisodeId: createdItem.alertEpisodeId,
        },
        sendMessageBeforeArchiving: {
          _type: "WorkspacePayloadMarkdown",
          text: mdText`**[Episode ${episodeDisplayNumber}](${(
            await AlertEpisodeService.getEpisodeLinkInDashboard(
              createdItem.projectId,
              createdItem.alertEpisodeId!,
            )
          ).toString()})** is resolved. Archiving channel.`.toString(),
        },
      }).catch((error: Error) => {
        logger.error(`Error while archiving workspace channels:`, {
          projectId: createdItem.projectId?.toString(),
          alertEpisodeId: createdItem.alertEpisodeId?.toString(),
        } as LogAttributes);
        logger.error(error, {
          projectId: createdItem.projectId?.toString(),
          alertEpisodeId: createdItem.alertEpisodeId?.toString(),
        } as LogAttributes);
      });
    }

    return createdItem;
  }

  /*
   * The channels the episode's alerts' rules name that do not hear the
   * episode's own change - which counts the alerts - told of the alerts it
   * moved together (AlertStatesChange.tellSharedChannels, #12717). In the
   * background, after the change is saved and posted: it never delays or
   * fails it, and what fails is logged.
   */
  private tellAlertsSharedChannelsInBackground(data: {
    projectId: ObjectID;
    episodeId: ObjectID;
    alertStateId: ObjectID;
    alerts: Array<AlertMovedTogether>;
    episodeDisplayNumber: string;
    // Whether the episode's change is posted, and as which updates.
    isPosted: boolean;
    updateKinds: Array<NotificationRuleUpdateKind>;
  }): void {
    const tell: () => Promise<void> = async (): Promise<void> => {
      await AlertStatesChange.tellSharedChannels({
        projectId: data.projectId,
        alertStateId: data.alertStateId,
        alerts: data.alerts,
        movedWith: {
          notificationFor: { alertEpisodeId: data.episodeId },
          displayName: `Episode ${data.episodeDisplayNumber}`,
          link: (
            await AlertEpisodeService.getEpisodeLinkInDashboard(
              data.projectId,
              data.episodeId,
            )
          ).toString(),
          postedAs: data.isPosted ? { updateKinds: data.updateKinds } : null,
        },
      });
    };

    tell().catch((error: Error) => {
      logger.error(
        `Could not tell the channels that hear of the alerts episode ${data.episodeId.toString()} moved: ${error}`,
        {
          projectId: data.projectId.toString(),
          alertEpisodeId: data.episodeId.toString(),
        } as LogAttributes,
      );
    });
  }

  /*
   * An episode's state change, as its feed and its channels read it: the
   * state it moved into and - when it moved any - how many of its alerts
   * moved with it (#12682). A channel that hears of the episode and of its
   * alerts hears of them all in this one line: each alert's move is posted
   * only to its own channels (AlertStatesChange).
   *
   *   ✅ Changed **Episode #12 State** to **Resolved**. **1000 alerts** in
   *   it moved to **Resolved** too.
   */
  public getStateChangeFeedInfo(data: {
    stateEmoji: string;
    episodeDisplayNumber: string;
    stateName: string;
    alertsMoved: number;
  }): string {
    const change: MarkdownText = mdText`${data.stateEmoji} Changed **Episode ${data.episodeDisplayNumber} State** to **${data.stateName}**`;

    if (data.alertsMoved <= 0) {
      return change.toString();
    }

    return mdText`${change}. **${data.alertsMoved} ${
      data.alertsMoved === 1 ? "alert" : "alerts"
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
    onCreate?: OnCreate<AlertEpisodeStateTimeline> | undefined,
  ): Promise<Exception> {
    await StateChangeLock.giveBackFor(onCreate, {
      projectId: onCreate?.createBy.data.projectId?.toString(),
      alertEpisodeId: onCreate?.createBy.data.alertEpisodeId?.toString(),
    } as LogAttributes);

    return error;
  }

  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<AlertEpisodeStateTimeline>,
  ): Promise<OnDelete<AlertEpisodeStateTimeline>> {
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
      row: AlertEpisodeStateTimeline | null;
      deletesMore: boolean;
    } = await this.findOneRowAndHoldDeleteToIt(deleteBy, {
      alertEpisodeId: true,
      startsAt: true,
      endsAt: true,
    });

    if (toBeDeleted.deletesMore) {
      return { deleteBy, carryForward: null };
    }

    if (toBeDeleted.row) {
      const episodeStateTimelineToBeDeleted: AlertEpisodeStateTimeline | null =
        toBeDeleted.row;

      const episodeId: ObjectID | undefined =
        episodeStateTimelineToBeDeleted?.alertEpisodeId;

      if (episodeId) {
        const episodeStateTimeline: PositiveNumber = await this.countBy({
          query: {
            alertEpisodeId: episodeId,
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
            ONLY_STATE_DELETE_MESSAGES[StateTimelineRecord.AlertEpisode],
          );
        }

        // Handle timeline adjustments
        const stateBeforeThis: AlertEpisodeStateTimeline | null =
          await this.findOneBy({
            query: {
              _id: QueryHelper.notEquals(
                episodeStateTimelineToBeDeleted.id!.toString(),
              ),
              alertEpisodeId: episodeId,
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
              alertStateId: true,
              startsAt: true,
              endsAt: true,
            },
          });

        const stateAfterThis: AlertEpisodeStateTimeline | null =
          await this.findOneBy({
            query: {
              alertEpisodeId: episodeId,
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
              alertStateId: true,
              startsAt: true,
              endsAt: true,
            },
          });

        if (!stateBeforeThis) {
          // This is the first state, no need to update previous state.
          logger.debug("This is the first state.", {
            alertEpisodeId: episodeId?.toString(),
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
            alertEpisodeId: episodeId?.toString(),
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
            alertEpisodeId: episodeId?.toString(),
          } as LogAttributes);
        }
      }

      return { deleteBy, carryForward: episodeId };
    }

    return { deleteBy, carryForward: null };
  }

  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<AlertEpisodeStateTimeline>,
    _itemIdsBeforeDelete: ObjectID[],
  ): Promise<OnDelete<AlertEpisodeStateTimeline>> {
    if (onDelete.carryForward) {
      const episodeId: ObjectID = onDelete.carryForward as ObjectID;

      // Get last status of this episode.
      const episodeStateTimeline: AlertEpisodeStateTimeline | null =
        await this.findOneBy({
          query: {
            alertEpisodeId: episodeId,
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
            alertStateId: true,
            startsAt: true,
          },
        });

      if (
        episodeStateTimeline &&
        episodeStateTimeline.alertStateId &&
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
          await AlertStateService.isResolvedAlertState({
            projectId: episodeStateTimeline.projectId,
            alertStateId: episodeStateTimeline.alertStateId,
          });

        const updateData: {
          currentAlertStateId: ObjectID;
          resolvedAt?: Date | null;
        } = {
          currentAlertStateId: episodeStateTimeline.alertStateId,
        };

        if (!isResolved) {
          updateData.resolvedAt = null;
        } else {
          const episode: AlertEpisode | null =
            await AlertEpisodeService.findOneById({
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

        await AlertEpisodeService.updateOneBy({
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
