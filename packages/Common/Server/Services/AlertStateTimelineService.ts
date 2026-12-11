import ProjectMilestoneService from "./ProjectMilestoneService";
import ActivationMilestone from "../../Types/Analytics/ActivationMilestone";
import { WorkspaceLiveMessageAnnouncementRecordType } from "../../Types/Workspace/WorkspaceLiveMessageKey";
import WorkspaceRecordAnnouncementCard from "../Utils/Workspace/LiveMessages/WorkspaceRecordAnnouncementCard";
import WorkspaceChannelTopic from "../Utils/Workspace/WorkspaceChannelTopic";
import FormFollowUp from "../Utils/Form/FormFollowUp";
import FormTargetType from "../../Types/Form/FormTargetType";
import CreateBy from "../Types/Database/CreateBy";
import AlertMeasurementValueService from "./AlertMeasurementValueService";
import DeleteBy from "../Types/Database/DeleteBy";
import { OnCreate, OnDelete, OnFind, OnUpdate } from "../Types/Database/Hooks";
import QueryHelper from "../Types/Database/QueryHelper";
import UpdateBy from "../Types/Database/UpdateBy";
import ProjectReferencesService from "./ProjectReferencesService";
import AlertService from "./AlertService";
import AlertStateService from "./AlertStateService";
import IncidentAlertService from "./IncidentAlertService";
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
import PositiveNumber from "../../Types/PositiveNumber";
import AlertState from "../../Models/DatabaseModels/AlertState";
import AlertStateTimeline from "../../Models/DatabaseModels/AlertStateTimeline";
import { IsBillingEnabled } from "../EnvironmentConfig";
import StateTimelineRowsKept from "../Utils/Database/StateTimelineRowsKept";
import { JSONObject } from "../../Types/JSON";
import AlertInternalNote from "../../Models/DatabaseModels/AlertInternalNote";
import AlertInternalNoteService from "./AlertInternalNoteService";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import ProjectScopedReferenceValidator from "../Utils/Database/ProjectScopedReferenceValidator";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import logger, { LogAttributes } from "../Utils/Logger";
import AlertFeedService from "./AlertFeedService";
import WorkspaceStateChangePosting from "../Utils/Workspace/WorkspaceStateChangePosting";
import NotificationRuleUpdates from "../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import { AlertFeedEventType } from "../../Models/DatabaseModels/AlertFeed";
import WorkspaceNotificationRuleService from "./WorkspaceNotificationRuleService";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import { SemaphoreMutex } from "../Infrastructure/Semaphore";
import StateChangeLock from "../Utils/StateChangeLock";
import StateChangeFollowOn from "../Utils/StateChangeFollowOn";
import Exception from "../../Types/Exception/Exception";
import StateChangeNote from "../Utils/StateChangeNote";
import StateChangeRootCause from "../Utils/StateChangeRootCause";
import InvestigationGrader from "../Utils/AI/SRE/InvestigationGrader";
import Alert from "../../Models/DatabaseModels/Alert";
import StateChangeFeedEmoji from "../Utils/StateChangeFeedEmoji";
import RecordStateChangeFollowUp from "../Utils/RecordCreatedFollowUp/RecordStateChangeFollowUp";
import StateChangePostJSON, {
  StateChangePost,
} from "../Utils/RecordCreatedFollowUp/StateChangePost";
import { CreatedRecordType } from "../Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import FeedMarkdown, { mdText } from "../../Utils/Markdown/FeedMarkdown";
import StateMoveCheck from "../Utils/StateMoveCheck";
import EpisodeAutoAcknowledge from "../Utils/Episode/EpisodeAutoAcknowledge";
import { STATE_CHANGED_BY_EPISODE } from "../../Utils/Monitor/StatusChangeNotes";
import { StateMoveRecord, StateMoveState } from "../../Utils/StateMove";
import OnCallAcknowledgementTimeout from "../Utils/OnCall/OnCallAcknowledgementTimeout";
import FindBy from "../Types/Database/FindBy";
import { WorkflowEventOfRow } from "./DatabaseService";
import CountBy from "../Types/Database/CountBy";
import { applyAlertRelatedRecordPrivacyFilter } from "../Utils/Alert/AlertPrivacyFilter";
import StateChangeLogScreenshots from "../../Utils/Monitor/StateChangeLogScreenshots";

export class Service extends ProjectReferencesService<AlertStateTimeline> {
  // countBy rewrites the query as onBeforeFind does: list and count run at once.
  public override supportsParallelListCount: boolean = true;

  public constructor() {
    super(AlertStateTimeline);
    if (IsBillingEnabled) {
      this.hardDeleteItemsOlderThanInDays("createdAt", 3 * 365); // 3 years
    }

    /*
     * A delete by query - a workflow's Delete Many, a retention purge,
     * the purge above - never takes an alert's current state. One entry
     * deleted by its id is onBeforeDelete's to judge.
     */
    this.keepRowsOnDeleteByQuery(
      StateTimelineRowsKept.forTable("AlertStateTimeline"),
    );
  }

  /*
   * The state timeline of a private alert are read only by those who see the
   * alert: its owners - the people named on it and the members of the
   * teams named on it - and the project's owners and admins
   * (applyAlertRelatedRecordPrivacyFilter), as every other part of one is
   * (PrivateRecordParts.test). Changing or deleting them follows
   * the private record rule (PrivateRecordPermission).
   */
  @CaptureSpan()
  protected override async onBeforeFind(
    findBy: FindBy<AlertStateTimeline>,
  ): Promise<OnFind<AlertStateTimeline>> {
    findBy.query = applyAlertRelatedRecordPrivacyFilter(
      findBy.query,
      findBy.props,
    );
    return { findBy, carryForward: null };
  }

  @CaptureSpan()
  public override async countBy(
    countBy: CountBy<AlertStateTimeline>,
  ): Promise<PositiveNumber> {
    countBy.query = applyAlertRelatedRecordPrivacyFilter(
      countBy.query,
      countBy.props,
    );
    return super.countBy(countBy);
  }

  /*
   * The project's resolved state, which resolving an alert moves it into:
   * the first from the top flagged resolved.
   */
  @CaptureSpan()
  public async getResolvedStateIdForProject(
    projectId: ObjectID,
  ): Promise<ObjectID> {
    let resolvedState: AlertState | null = null;

    try {
      resolvedState = await AlertStateService.getResolvedAlertState({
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
    createBy: CreateBy<AlertStateTimeline>,
  ): Promise<OnCreate<AlertStateTimeline>> {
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

    if (!createBy.data.alertId) {
      throw new BadDataException("alertId is null");
    }

    let mutex: SemaphoreMutex | null = null;

    try {
      if (!createBy.data.startsAt) {
        createBy.data.startsAt = OneUptimeDate.getCurrentDate();
      }

      /*
       * The private note that comes with the change, if any - under
       * `privateNote`, or the older `internalNote` (a blank one is none). It
       * is posted once the change is saved (onCreateSuccess), as the person
       * changing the state, so that it comes after the change in the alert's
       * feed and a change that fails leaves no note behind. Whether they may
       * post it is asked now, before the change takes its lock or reads the
       * timeline, with the check the note's own create runs: a change whose
       * note they may not post is refused whole, with one plain message,
       * rather than saved and then answered with an error (StateChangeNote).
       */
      const privateNotesToPost: Array<AlertInternalNote> =
        StateChangeNote.preparePrivateNotes({
          noteModelType: AlertInternalNote,
          stateChange: createBy.data,
          eventColumn: "alertId",
          miscDataProps: createBy.miscDataProps as JSONObject | undefined,
          props: createBy.props,
          noteKeys: [
            StateChangeNote.legacyAlertInternalNoteKey,
            StateChangeNote.privateNoteKey,
          ],
        });

      /*
       * The root cause that comes with the change, if any - the Resolve
       * dialog's "Add the root cause", under writtenRootCause (#7765). It
       * becomes the alert's root cause once the change is saved, written as
       * the person changing the state, and whether they may write it is
       * asked now, with the alert's own update check: a change whose root
       * cause they may not write is refused whole (StateChangeRootCause).
       */
      const writtenRootCause: string | undefined =
        StateChangeRootCause.getRootCause(
          createBy.miscDataProps as JSONObject | undefined,
        );

      if (writtenRootCause) {
        await StateChangeRootCause.assertCallerMayWrite({
          modelType: Alert,
          recordId: createBy.data.alertId,
          rootCause: writtenRootCause,
          props: createBy.props,
        });
      }

      // The alert's lock: given back in onCreateSuccess or onCreateError.
      mutex = await StateChangeLock.take({
        namespace: "AlertStateTimeline.create",
        eventId: createBy.data.alertId,
        logAttributes: {
          projectId: createBy.data.projectId?.toString(),
          alertId: createBy.data.alertId?.toString(),
        } as LogAttributes,
      });

      // Who made the change, under either name of it: see CreatedByUser.
      const changedByUserId: ObjectID | null = CreatedByUser.getId(
        createBy.data,
        createBy.props,
      );

      if (changedByUserId && !createBy.data.rootCause) {
        createBy.data.rootCause =
          mdText`Alert state created by ${await UserService.getUserMarkdownString(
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

      /*
       * Same guard, same reason, as MonitorStatusTimelineService: an id that
       * exists nowhere (or belongs to another project) used to reach Postgres
       * and come back as a raw foreign key violation. The ordering check below
       * does look the state up, but only when there IS a preceding row with an
       * order, so the first timeline row for an alert went through unchecked.
       */
      await ProjectScopedReferenceValidator.validateReferencesBelongToProject({
        projectId: createBy.props.tenantId || createBy.data.projectId,
        subject: "alert state timeline",
        references: [
          {
            modelName: "Alert State",
            id: alertStateId,
            service: AlertStateService,
          },
        ],
      });

      const stateBeforeThis: AlertStateTimeline | null = await this.findOneBy({
        query: {
          alertId: createBy.data.alertId,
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

      logger.debug("State Before this");
      logger.debug(stateBeforeThis);

      // If this is the first state, then do not notify the owner.
      if (!stateBeforeThis) {
        // since this is the first status, do not notify the owner.
        createBy.data.isOwnerNotified = true;
      }

      const stateAfterThis: AlertStateTimeline | null = await this.findOneBy({
        query: {
          alertId: createBy.data.alertId,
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
       * Where the alert may move, by the one rule every state timeline asks
       * (Common/Utils/StateMove): not into the state it is in, not back up
       * the project's list of states, and not into the state of the row
       * after a back-dated one.
       */
      await StateMoveCheck.assertTimelineRowAllowed({
        record: StateMoveRecord.Alert,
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
      });

      // compute ends at. It's the start of the next status.
      if (stateAfterThis && stateAfterThis.startsAt) {
        createBy.data.endsAt = stateAfterThis.startsAt;
      }

      logger.debug("State After this");
      logger.debug(stateAfterThis);

      return {
        createBy,
        carryForward: {
          statusTimelineBeforeThisStatus: stateBeforeThis || null,
          statusTimelineAfterThisStatus: stateAfterThis || null,
          privateNotesToPost: privateNotesToPost,
          writtenRootCause: writtenRootCause,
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
        alertId: createBy.data.alertId?.toString(),
      } as LogAttributes);

      throw error;
    }
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    onCreate: OnCreate<AlertStateTimeline>,
    createdItem: AlertStateTimeline,
  ): Promise<AlertStateTimeline> {
    if (!createdItem.alertId) {
      throw new BadDataException("alertId is null");
    }

    if (!createdItem.alertStateId) {
      throw new BadDataException("alertStateId is null");
    }

    logger.debug("Status Timeline Before this");
    logger.debug(onCreate.carryForward.statusTimelineBeforeThisStatus);

    logger.debug("Status Timeline After this");
    logger.debug(onCreate.carryForward.statusTimelineAfterThisStatus);

    logger.debug("Created Item");
    logger.debug(createdItem);

    /*
     * now there are three cases.
     * 1. This is the first status OR there's no status after this.
     *
     * Moving a neighbour is an update of this table, and that update's own
     * hook (onUpdateSuccess) refreshes the alert's metrics and measurements -
     * once the new row and the neighbour are both saved, which is all they
     * read of the change. A change that moved one does not refresh them a
     * second time below.
     */
    const movedANeighbour: boolean = Boolean(
      onCreate.carryForward.statusTimelineBeforeThisStatus,
    );

    if (!onCreate.carryForward.statusTimelineBeforeThisStatus) {
      // This is the first status, no need to update previous status.
      logger.debug("This is the first status.");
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
      logger.debug("This is the last status.");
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
      logger.debug("This status is in the middle.");
    }

    /*
     * The alert's current state follows its timeline, as OneUptime's own
     * write: the permission to create the change is the permission to change
     * the alert's state (StateChangeFollowOn).
     */
    if (!createdItem.endsAt) {
      await AlertService.updateOneBy({
        query: {
          _id: createdItem.alertId?.toString(),
        },
        data: {
          currentAlertStateId: createdItem.alertStateId,
        },
        props: StateChangeFollowOn.getEventWriteProps(onCreate.createBy.props),
      });
    }

    await StateChangeLock.giveBackFor(onCreate, {
      projectId: createdItem.projectId?.toString(),
      alertId: createdItem.alertId?.toString(),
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

    // Resolved by the one rule (Common/Utils/ResolvedState).
    const isResolvedState: boolean =
      await AlertStateService.isResolvedAlertState({
        projectId: createdItem.projectId!,
        alertStateId: createdItem.alertStateId,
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
     * The project's first incident or alert a person answered (issue
     * #6830): acknowledged by the rule above, on a row a person made. Not a
     * monitor, a workflow or a linked incident carrying its state over.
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
     * The state's name is plain text, placed into the feed item's Markdown
     * (posted to Slack and Teams too) as text (mdText), so it reads as typed.
     */
    const stateName: string = alertState?.name || "";
    const stateEmoji: string = StateChangeFeedEmoji.get({
      isResolved: isResolvedState,
      isAcknowledged: isAcknowledged,
      isCreatedState: Boolean(alertState?.isCreatedState),
    });

    const alertNumberResult: {
      number: number | null;
      numberWithPrefix: string | null;
    } = await AlertService.getAlertNumber({
      alertId: createdItem.alertId,
    });

    // Whether the alert was resolved or acknowledged in the state before this one.
    const previousAlertStateId: ObjectID | undefined =
      onCreate.carryForward.statusTimelineBeforeThisStatus?.alertStateId;
    const wasResolved: boolean = previousAlertStateId
      ? await AlertStateService.isResolvedAlertState({
          projectId: createdItem.projectId!,
          alertStateId: previousAlertStateId,
        })
      : false;
    const wasAcknowledged: boolean = previousAlertStateId
      ? await AlertStateService.isAcknowledgedAlertState({
          projectId: createdItem.projectId!,
          alertStateId: previousAlertStateId,
        })
      : false;

    const projectId: ObjectID = createdItem.projectId!;
    const alertId: ObjectID = createdItem.alertId!;

    const alertNumberDisplay: string =
      this.getAlertNumberDisplay(alertNumberResult);
    const alertLink: string = (
      await AlertService.getAlertLinkInDashboard(projectId, alertId)
    ).toString();

    // The alert's last state archives its channels.
    const isLastAlertState: boolean = await this.isLastAlertState({
      projectId: projectId,
      alertStateId: createdItem.alertStateId,
    });

    /*
     * What the change posts (StateChangePost): its feed entry, which the
     * project's rules post to Slack, Microsoft Teams and Mattermost, and -
     * for the alert's last state - the message its channels get before
     * they are archived.
     */
    const stateChangePost: StateChangePost = {
      ...this.getStateChangeFeedText({
        stateEmoji: stateEmoji,
        alertNumberDisplay: alertNumberDisplay,
        alertLink: alertLink,
        stateName: stateName,
        rootCause: createdItem.rootCause,
      }),
      displayColor: alertState?.color,
      userId: createdItem.createdByUserId || onCreate.createBy.props.userId,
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
          isResolved: isResolvedState,
          wasResolved: wasResolved,
        }),
      ],
      archiveMessageInMarkdown: isLastAlertState
        ? this.getArchiveMessage({
            alertNumberDisplay: alertNumberDisplay,
            alertLink: alertLink,
          })
        : undefined,
    };

    /*
     * Made while a monitor's result is evaluated, the monitor's evaluation
     * lock is still held: what the change posts waits in the alert's line
     * for its follow-up job (RecordStateChangeFollowUp), so the monitor's
     * next result need not wait for Slack or Teams (#12321). So does a
     * change made elsewhere while that line has some waiting, to stay in
     * order behind them. Otherwise - or when Valkey or the queue cannot
     * take it - it is posted here, as it always was.
     */
    const isPostQueued: boolean = createdItem.id
      ? await RecordStateChangeFollowUp.queue({
          recordType: CreatedRecordType.Alert,
          recordId: alertId,
          projectId: projectId,
          stateChangeId: createdItem.id,
          startsAt: createdItem.startsAt,
          postsToWorkspace: stateChangePost.sendWorkspaceNotification,
          post: StateChangePostJSON.toJSON(stateChangePost),
        })
      : false;

    if (!isPostQueued) {
      await AlertFeedService.createAlertFeedItem(
        this.getStateChangeFeedItem({
          alertId: alertId,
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
      createdItem.alertId
    ) {
      WorkspaceRecordAnnouncementCard.refreshInBackground({
        projectId: createdItem.projectId,
        recordType: WorkspaceLiveMessageAnnouncementRecordType.Alert,
        recordId: createdItem.alertId,
        stateName: stateName,
        stateEmoji: stateEmoji,
        isAcknowledged: isAcknowledged,
        isResolved: isResolvedState,
      });

      // And what its channels' topic says (WorkspaceChannelTopic, #13788).
      WorkspaceChannelTopic.refreshInBackground({
        recordType: WorkspaceLiveMessageAnnouncementRecordType.Alert,
        recordId: createdItem.alertId,
      });

      /*
       * The people following the request a form submission created this
       * alert from are emailed its new state (FormFollowUp), for the same
       * move of its current state - never its first state.
       */
      FormFollowUp.tellOfStateChangeInBackground({
        recordType: FormTargetType.Alert,
        recordId: createdItem.alertId,
        projectId: createdItem.projectId,
        stateId: createdItem.alertStateId,
      });
    }

    /*
     * The private notes that came with the change, which onBeforeCreate built
     * and made sure may be posted: posted now, after the change, at the time
     * the change was saved with, as the person who changed the state.
     */
    await StateChangeNote.postPrivateNotes({
      notes: onCreate.carryForward.privateNotesToPost,
      noteService: AlertInternalNoteService,
      savedStateChange: createdItem,
      props: onCreate.createBy.props,
    });

    /*
     * The root cause that came with the change (#7765): the alert's own now,
     * written as the person who changed the state, so the alert's feed says
     * who changed its root cause, as for any edit of it. Never fails the
     * change, which is saved (StateChangeRootCause.save).
     */
    const writtenRootCause: string | undefined =
      onCreate.carryForward.writtenRootCause;
    const isRootCauseWritten: boolean = writtenRootCause
      ? await StateChangeRootCause.save({
          write: (): Promise<unknown> => {
            return AlertService.updateOneById({
              id: alertId,
              data: {
                rootCause: writtenRootCause,
              },
              props: onCreate.createBy.props,
            });
          },
          logAttributes: {
            projectId: projectId.toString(),
            alertId: alertId.toString(),
          } as LogAttributes,
        })
      : false;

    /*
     * This change resolves the alert: it moves the alert's current state -
     * not a row dated before it - from a state that is not resolved into
     * one that is. OneUptime AI's investigation of it is graded against the
     * root cause people wrote (InvestigationGrader), as an incident's is:
     * fire-and-forget, never blocking or failing the resolve.
     */
    if (!createdItem.endsAt && isResolvedState && !wasResolved) {
      InvestigationGrader.gradeInvestigationOnResolve({
        alertId: alertId,
        projectId: projectId,
        writtenRootCause: isRootCauseWritten ? writtenRootCause : undefined,
      }).catch((error: Error) => {
        logger.error(`AI investigation grading failed on resolve:`, {
          projectId: projectId.toString(),
          alertId: alertId.toString(),
        } as LogAttributes);
        logger.error(error, {
          projectId: projectId.toString(),
          alertId: alertId.toString(),
        } as LogAttributes);
      });

      /*
       * Opt-in reverse sync (Project.resolveIncidentWhenAllLinkedAlertsResolved):
       * when all alerts linked to an open incident are resolved, resolve the
       * incident automatically. Off by default; fire-and-forget.
       */
      IncidentAlertService.resolveLinkedIncidentsIfAllAlertsResolved({
        projectId: projectId,
        alertId: alertId,
      }).catch((error: Error) => {
        logger.error(
          `Resolving linked incidents after alert resolved failed: ${error}`,
          {
            projectId: projectId.toString(),
            alertId: alertId.toString(),
          } as LogAttributes,
        );
      });
    }

    /*
     * Roll up acknowledgement to any open alert episodes containing this alert
     * (#13511): once every alert in an episode is acknowledged (or resolved),
     * acknowledge the episode immediately so its on-call policy stops paging.
     * Skipped when this change came from an episode cascade to avoid redundant
     * work and lock-order inversion. Fire-and-forget: never blocks or fails
     * the alert state change.
     */
    if (
      !createdItem.endsAt &&
      isAcknowledged &&
      !wasAcknowledged &&
      createdItem.rootCause !== STATE_CHANGED_BY_EPISODE
    ) {
      EpisodeAutoAcknowledge.acknowledgeAlertEpisodesIfAllAlertsAcknowledged({
        projectId: projectId,
        alertIds: [alertId],
      }).catch((error: Error) => {
        logger.error(
          `Auto-acknowledging alert episodes after alert acknowledged failed: ${error}`,
          {
            projectId: projectId.toString(),
            alertId: alertId.toString(),
          } as LogAttributes,
        );
      });
    }

    /*
     * An on-call policy that pages again when an acknowledged alert is not
     * resolved in time: its clock starts at a new acknowledgement and stops
     * at a resolve (OnCallAcknowledgementTimeout). The alert's current state
     * only - a back-dated row changes neither. Never throws.
     */
    if (!createdItem.endsAt) {
      await OnCallAcknowledgementTimeout.onRecordStateChanged({
        kind: "alert",
        recordId: createdItem.alertId,
        projectId: createdItem.projectId!,
        stateId: createdItem.alertStateId,
        previousStateId:
          onCreate.carryForward.statusTimelineBeforeThisStatus?.alertStateId,
        /*
         * Who changed it: a person paged about the alert by a page a person
         * asked for who acknowledges it answers their page
         * (OnCallPersonPageAnswer).
         */
        changedByUserId:
          createdItem.createdByUserId || onCreate.createBy.props.userId,
      });
    }

    /*
     * A new timeline row moves every anchor that resolves against it, so the
     * metrics and the derived measurements have to be worked out again -
     * here for an alert's first row, and by the neighbour's update above for
     * every other (movedANeighbour). Fire-and-forget: the state change itself
     * is the user-visible write and must not fail because a derived number
     * could not be recalculated.
     */
    if (!movedANeighbour) {
      AlertService.refreshAlertMetrics({
        alertId: createdItem.alertId,
      }).catch((error: Error) => {
        logger.error(
          "Error while refreshing alert metrics after alert state timeline creation",
          {
            projectId: createdItem.projectId?.toString(),
            alertId: createdItem.alertId?.toString(),
          } as LogAttributes,
        );
        logger.error(error, {
          projectId: createdItem.projectId?.toString(),
          alertId: createdItem.alertId?.toString(),
        } as LogAttributes);
      });

      AlertMeasurementValueService.recomputeForAlert({
        alertId: createdItem.alertId!,
      }).catch((error: Error) => {
        logger.error(`Error while recomputing alert measurements:`, {
          alertId: createdItem.alertId?.toString(),
        } as LogAttributes);
        logger.error(error);
      });
    }

    /*
     * The alert's last state archives its channels, once the change was
     * posted in them: here, or by the alert's follow-up job right after it
     * posts the change, when the post waits in its line
     * (postWaitingStateChange).
     */
    if (stateChangePost.archiveMessageInMarkdown && !isPostQueued) {
      void this.archiveChannels({
        projectId: projectId,
        alertId: alertId,
        messageInMarkdown: stateChangePost.archiveMessageInMarkdown,
      });
    }

    return createdItem;
  }

  /*
   * Posts a state change that waited in its alert's line
   * (RecordStateChangeFollowUp, #12321) as it would have been posted where
   * it was made: its feed entry, filed when the change was made, then - for
   * the alert's last state - the message its channels get, and their
   * archive. The alert's follow-up job calls it, one state change at a
   * time, earliest first.
   */
  @CaptureSpan()
  public async postWaitingStateChange(data: {
    alertId: ObjectID;
    projectId: ObjectID;
    post: JSONObject;
  }): Promise<void> {
    const post: StateChangePost | null = StateChangePostJSON.fromJSON(
      data.post,
    );

    if (!post) {
      logger.error(
        `Alert ${data.alertId.toString()}: a state change waiting to be posted does not say what to post, so it is not posted.`,
        {
          projectId: data.projectId.toString(),
          alertId: data.alertId.toString(),
        } as LogAttributes,
      );
      return;
    }

    await AlertFeedService.createAlertFeedItem(
      this.getStateChangeFeedItem({
        alertId: data.alertId,
        projectId: data.projectId,
        post: post,
        isPostedLater: true,
      }),
    );

    if (post.archiveMessageInMarkdown) {
      await this.archiveChannels({
        projectId: data.projectId,
        alertId: data.alertId,
        messageInMarkdown: post.archiveMessageInMarkdown,
      });
    }
  }

  /*
   * The feed entry a state change posts. Posted later by the alert's
   * follow-up job, it is filed when the change was made.
   */
  private getStateChangeFeedItem(data: {
    alertId: ObjectID;
    projectId: ObjectID;
    post: StateChangePost;
    isPostedLater: boolean;
  }): Parameters<typeof AlertFeedService.createAlertFeedItem>[0] {
    return {
      alertId: data.alertId,
      projectId: data.projectId,
      alertFeedEventType: AlertFeedEventType.AlertStateChanged,
      displayColor: data.post.displayColor,
      feedInfoInMarkdown: data.post.feedInfoInMarkdown,
      moreInformationInMarkdown: data.post.moreInformationInMarkdown,
      userId: data.post.userId,
      ...(data.isPostedLater ? { postedAt: data.post.postedAt } : {}),
      workspaceNotification: {
        sendWorkspaceNotification: data.post.sendWorkspaceNotification,
        leadWithAuthor: true,
        updateKinds: data.post.updateKinds,
      },
    };
  }

  /*
   * How a state change names its alert: its number with the project's
   * prefix, or "#" and its number.
   */
  public getAlertNumberDisplay(alertNumber: {
    number: number | null;
    numberWithPrefix: string | null;
  }): string {
    return alertNumber.numberWithPrefix || "#" + alertNumber.number;
  }

  /*
   * A state change's feed entry, as the alert's feed shows it and Slack and
   * Microsoft Teams are posted it: the alert moved into its new state, and
   * why. The one wording for an alert moved on its own (onCreateSuccess)
   * and for alerts moved together (AlertStatesChange).
   */
  public getStateChangeFeedText(data: {
    stateEmoji: string;
    alertNumberDisplay: string;
    alertLink: string;
    stateName: string;
    rootCause: string | undefined;
  }): {
    feedInfoInMarkdown: string;
    moreInformationInMarkdown: string | undefined;
  } {
    return {
      feedInfoInMarkdown:
        mdText`${data.stateEmoji} Changed **[Alert ${data.alertNumberDisplay}](${data.alertLink}) State** to **${data.stateName}**`.toString(),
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

  // What the alert's own channels are told at its last state, before they are archived.
  public getArchiveMessage(data: {
    alertNumberDisplay: string;
    alertLink: string;
  }): string {
    return mdText`**[Alert ${data.alertNumberDisplay}](${data.alertLink})** is resolved. Archiving channel.`.toString();
  }

  /*
   * ROWS OF MANY ALERTS' TIMELINES, WRITTEN AT ONCE BY ONEUPTIME
   * (AlertStatesChange, #12329): one INSERT for every few hundred, and each
   * row's On Create workflow event, as a create of one posts it. Their
   * hooks do not run - AlertStatesChange does for the whole set what they
   * would do for each, under each alert's own lock - so nothing else may
   * call this.
   */
  @CaptureSpan()
  public async createRowsOfStatesChange(
    rows: Array<AlertStateTimeline>,
  ): Promise<Array<AlertStateTimeline>> {
    const created: Array<AlertStateTimeline> = await this.createMany({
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
   * Archives the alert's channels, posting `messageInMarkdown` in them
   * first. Never throws: a failure is logged.
   */
  private async archiveChannels(data: {
    projectId: ObjectID;
    alertId: ObjectID;
    messageInMarkdown: string;
  }): Promise<void> {
    try {
      await WorkspaceNotificationRuleService.archiveWorkspaceChannels({
        projectId: data.projectId,
        notificationFor: {
          alertId: data.alertId,
        },
        sendMessageBeforeArchiving: {
          _type: "WorkspacePayloadMarkdown",
          text: data.messageInMarkdown,
        },
      });
    } catch (error) {
      logger.error(`Error while archiving workspace channels:`, {
        projectId: data.projectId.toString(),
        alertId: data.alertId.toString(),
      } as LogAttributes);
      logger.error(
        error as Error,
        {
          projectId: data.projectId.toString(),
          alertId: data.alertId.toString(),
        } as LogAttributes,
      );
    }
  }

  /*
   * A change refused or failed once onBeforeCreate took the alert's lock -
   * by a check DatabaseService.create runs after the hook, at the INSERT,
   * or in onCreateSuccess before it gave the lock back - gives it back
   * here (StateChangeLock). Left held, every later change to the alert
   * would wait out the lock and then go ahead without it.
   */
  @CaptureSpan()
  protected override async onCreateError(
    error: Exception,
    onCreate?: OnCreate<AlertStateTimeline> | undefined,
  ): Promise<Exception> {
    await StateChangeLock.giveBackFor(onCreate, {
      projectId: onCreate?.createBy.data.projectId?.toString(),
      alertId: onCreate?.createBy.data.alertId?.toString(),
    } as LogAttributes);

    return error;
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<AlertStateTimeline>,
  ): Promise<OnUpdate<AlertStateTimeline>> {
    await super.onBeforeUpdate(updateBy);

    const alertIds: Array<ObjectID> =
      await this.getAlertIdsForTimelineQuery(updateBy);

    return {
      updateBy,
      carryForward: alertIds,
    };
  }

  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<AlertStateTimeline>,
    updatedItemIds: ObjectID[],
  ): Promise<OnUpdate<AlertStateTimeline>> {
    const alertIds: Array<ObjectID> = [
      ...(Array.isArray(onUpdate.carryForward)
        ? (onUpdate.carryForward as Array<ObjectID>)
        : []),
    ];

    if (updatedItemIds.length > 0) {
      const updatedTimelines: Array<AlertStateTimeline> = await this.findBy({
        query: {
          _id: QueryHelper.any(updatedItemIds),
        },
        select: {
          alertId: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
          ignoreHooks: true,
        },
      });

      alertIds.push(...this.getAlertIdsFromTimelines(updatedTimelines));
    }

    this.refreshAlertMetricsForAlertIds(alertIds);
    this.recomputeMeasurementsForAlertIds(alertIds);

    return onUpdate;
  }

  private async getAlertIdsForTimelineQuery(
    updateBy: UpdateBy<AlertStateTimeline>,
  ): Promise<Array<ObjectID>> {
    const timelines: Array<AlertStateTimeline> =
      await this.findRowsAndHoldUpdateToThem(updateBy, {
        alertId: true,
      });

    return this.getAlertIdsFromTimelines(timelines);
  }

  private getAlertIdsFromTimelines(
    timelines: Array<AlertStateTimeline>,
  ): Array<ObjectID> {
    const alertIds: Map<string, ObjectID> = new Map<string, ObjectID>();

    for (const timeline of timelines) {
      if (timeline.alertId) {
        alertIds.set(timeline.alertId.toString(), timeline.alertId);
      }
    }

    return Array.from(alertIds.values());
  }

  /*
   * Recomputes measurements for each affected entity exactly once. The
   * caller may hand the same id in twice -- an update can match the same
   * row before and after -- and a recompute is a whole-entity operation.
   */
  private recomputeMeasurementsForAlertIds(ids: Array<ObjectID>): void {
    const uniqueIds: Map<string, ObjectID> = new Map<string, ObjectID>();

    for (const id of ids) {
      uniqueIds.set(id.toString(), id);
    }

    for (const id of uniqueIds.values()) {
      AlertMeasurementValueService.recomputeForAlert({ alertId: id }).catch(
        (error: Error) => {
          logger.error(`Error while recomputing alert measurements:`, {
            alertId: id.toString(),
          } as LogAttributes);
          logger.error(error);
        },
      );
    }
  }

  /*
   * Refreshes the metrics of each affected alert once. Its measurements are
   * recomputed beside it, by recomputeMeasurementsForAlertIds - this used to
   * recompute them as well, so every update recomputed them twice.
   */
  private refreshAlertMetricsForAlertIds(alertIds: Array<ObjectID>): void {
    const uniqueAlertIds: Map<string, ObjectID> = new Map<string, ObjectID>();

    for (const alertId of alertIds) {
      uniqueAlertIds.set(alertId.toString(), alertId);
    }

    for (const alertId of uniqueAlertIds.values()) {
      AlertService.refreshAlertMetrics({
        alertId: alertId,
      }).catch((error: Error) => {
        logger.error(
          "Error while refreshing alert metrics after alert state timeline update",
          {
            alertId: alertId.toString(),
          } as LogAttributes,
        );
        logger.error(error, {
          alertId: alertId.toString(),
        } as LogAttributes);
      });
    }
  }

  private async isLastAlertState(data: {
    projectId: ObjectID;
    alertStateId: ObjectID;
  }): Promise<boolean> {
    // find all the states for this project and sort it by order. Then, check if this is the last state.
    const alertStates: AlertState[] = await AlertStateService.findBy({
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

    const alertState: AlertState | null =
      alertStates.find((alertState: AlertState) => {
        return alertState.id?.toString() === data.alertStateId.toString();
      }) || null;

    if (!alertState) {
      throw new BadDataException("Alert state not found.");
    }

    const lastAlertState: AlertState | undefined =
      alertStates[alertStates.length - 1];

    if (lastAlertState && lastAlertState.id) {
      return lastAlertState.id.toString() === alertState.id?.toString();
    }

    return false;
  }

  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<AlertStateTimeline>,
  ): Promise<OnDelete<AlertStateTimeline>> {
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
      row: AlertStateTimeline | null;
      deletesMore: boolean;
    } = await this.findOneRowAndHoldDeleteToIt(deleteBy, {
      alertId: true,
      startsAt: true,
      endsAt: true,
    });

    if (toBeDeleted.deletesMore) {
      return { deleteBy, carryForward: null };
    }

    if (toBeDeleted.row) {
      const alertStateTimelineToBeDeleted: AlertStateTimeline | null =
        toBeDeleted.row;

      const alertId: ObjectID | undefined =
        alertStateTimelineToBeDeleted?.alertId;

      if (alertId) {
        const alertStateTimeline: PositiveNumber = await this.countBy({
          query: {
            alertId: alertId,
          },
          props: {
            isRoot: true,
          },
        });

        if (!alertStateTimelineToBeDeleted) {
          throw new BadDataException("Alert state timeline not found.");
        }

        if (alertStateTimeline.isOne()) {
          throw new BadDataException(
            ONLY_STATE_DELETE_MESSAGES[StateTimelineRecord.Alert],
          );
        }

        /*
         * There are three cases.
         * 1. This is the first state.
         * 2. This is the last state.
         * 3. This is in the middle.
         */

        const stateBeforeThis: AlertStateTimeline | null = await this.findOneBy(
          {
            query: {
              _id: QueryHelper.notEquals(
                alertStateTimelineToBeDeleted.id!.toString(),
              ),
              alertId: alertId,
              startsAt: QueryHelper.lessThanEqualTo(
                alertStateTimelineToBeDeleted.startsAt!,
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
          },
        );

        const stateAfterThis: AlertStateTimeline | null = await this.findOneBy({
          query: {
            alertId: alertId,
            startsAt: QueryHelper.greaterThan(
              alertStateTimelineToBeDeleted.startsAt!,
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
          logger.debug("This is the first state.");
        } else if (!stateAfterThis) {
          /*
           * This is the last state.
           * Update the previous state to end at the end of this state.
           */
          await this.updateOneById({
            id: stateBeforeThis.id!,
            data: {
              endsAt: alertStateTimelineToBeDeleted.endsAt!,
            },
            props: {
              isRoot: true,
              /*
               * Its own hooks would work out the alert's metrics and
               * measurements now, with the entry still there: the delete
               * works them out once it is gone (onDeleteSuccess).
               */
              ignoreHooks: true,
            },
          });
          logger.debug("This is the last state.");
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
          logger.debug("This state is in the middle.");
        }
      }

      return { deleteBy, carryForward: alertId };
    }

    return { deleteBy, carryForward: null };
  }

  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<AlertStateTimeline>,
    _itemIdsBeforeDelete: ObjectID[],
  ): Promise<OnDelete<AlertStateTimeline>> {
    if (onDelete.carryForward) {
      // this is alertId.
      const alertId: ObjectID = onDelete.carryForward as ObjectID;

      // get last status of this alert.
      const alertStateTimeline: AlertStateTimeline | null =
        await this.findOneBy({
          query: {
            alertId: alertId,
          },
          sort: {
            startsAt: SortOrder.Descending,
          },
          props: {
            isRoot: true,
          },
          select: {
            _id: true,
            alertStateId: true,
          },
        });

      if (alertStateTimeline && alertStateTimeline.alertStateId) {
        await AlertService.updateOneBy({
          query: {
            _id: alertId.toString(),
          },
          data: {
            currentAlertStateId: alertStateTimeline.alertStateId,
          },
          props: {
            isRoot: true,
          },
        });
      }

      AlertService.refreshAlertMetrics({
        alertId: alertId,
      }).catch((error: Error) => {
        logger.error(
          "Error while refreshing alert metrics after alert state timeline deletion",
          {
            alertId: alertId?.toString(),
          } as LogAttributes,
        );
        logger.error(error, {
          alertId: alertId?.toString(),
        } as LogAttributes);
      });

      /*
       * A deleted entry removes the point some measurement anchors resolved
       * to - time to acknowledge, time to resolve. Worked out once, from
       * what is left: the neighbour that closed the gap was moved without
       * its hooks (onBeforeDelete), and deleting the first entry moves none.
       */
      this.recomputeMeasurementsForAlertIds([alertId]);
    }

    return onDelete;
  }
}

export default new Service();
